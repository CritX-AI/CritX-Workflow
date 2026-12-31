"""Isolated Mac fixtures; never invoke native installers, services or the network."""
import base64
import os
from pathlib import Path
import stat
import struct
import subprocess
import sys
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import Mock, patch

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import environment_core as core
import macos_backend as mac


def result(stdout="", code=0):
    return subprocess.CompletedProcess([], code, stdout, "")


def key(seed=0):
    body = struct.pack(">I", 11) + b"ssh-ed25519" + struct.pack(">I", 32) + bytes((n + seed) % 256 for n in range(32))
    return "ssh-ed25519 " + base64.b64encode(body).decode() + " controller"


class NativeMacObservations(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory(prefix="critx-macos-probes-")
        self.addCleanup(self.temporary.cleanup)
        self.base = Path(self.temporary.name).resolve()
        self.ctx = SimpleNamespace(root=self.base, profile={}, run=Mock(), note=Mock(), change=Mock())
        native = patch.object(mac, "_is_macos", return_value=True)
        native.start()
        self.addCleanup(native.stop)


    def test_native_arm_and_translated_process_are_distinct(self):
        self.ctx.run.side_effect = [
            result("ProductName:\tmacOS\nProductVersion:\t27.0.1\nBuildVersion:\t26A434\n"),
            result("hw.machine: x86_64\nhw.cputype: 16777228\nhw.optional.arm64: 1\n"
                   "sysctl.proc_translated: 1\nhw.physicalcpu: 8\nhw.logicalcpu: 8\nhw.memsize: 17179869184\n", 1),
        ]
        with patch.object(mac.platform, "machine", return_value="x86_64"):
            probe = mac._platform_probe(self.ctx)
        self.assertEqual(probe.status, "warning")
        self.assertEqual(probe.metrics["native_architecture"], "arm64")
        self.assertTrue(probe.metrics["rosetta_translated"])
        self.assertEqual(probe.metrics["memory_total_bytes"], 16 * 2**30)
        self.assertEqual(probe.metrics["os_build"], "26A434")

    def test_unknown_cpu_does_not_use_process_architecture_as_native(self):
        self.ctx.run.side_effect = [result("ProductVersion: 27.0.1\n"), result("", 1)]
        with patch.object(mac.platform, "machine", return_value="x86_64"):
            probe = mac._platform_probe(self.ctx)
        self.assertEqual(probe.status, "unknown")
        self.assertNotIn("native_architecture", probe.metrics)

    def test_vm_stat_keeps_page_bytes_and_free_pages_honest(self):
        self.ctx.run.return_value = result("Mach Virtual Memory Statistics: (page size of 16384 bytes)\n"
                                           "Pages free: 10.\nPages inactive: 100.\n"
                                           "Pages speculative: 2.\nPages wired down: 7.\n")
        usage = SimpleNamespace(total=100 * 2**30, free=50 * 2**30)
        with patch.object(mac.shutil, "disk_usage", return_value=usage):
            observed = mac._resources(self.ctx)
        self.assertEqual(observed["memory_page_bytes"], 16384)
        self.assertEqual(observed["memory_free_bytes"], 10 * 16384)
        self.assertEqual(observed["memory_inactive_bytes"], 100 * 16384)
        self.assertNotIn("memory_available_bytes", observed)

    def test_capacity_does_not_invent_missing_free_memory(self):
        observed = {"memory_total_bytes": 16 * 2**30, "disk_free_bytes": 50 * 2**30,
                    "cpu_physical_cores": 8, "cpu_logical_threads": 8}
        with patch.object(mac, "metrics", return_value=observed):
            probe = mac._capacity_probe(self.ctx)
        self.assertEqual(probe.status, "unknown")
        self.assertIn("memory_free_bytes", probe.detail)

    def test_capacity_still_warns_about_requested_budget(self):
        observed = {"memory_total_bytes": 4 * 2**30, "memory_free_bytes": 2**30,
                    "disk_free_bytes": 2**30, "cpu_physical_cores": 1, "cpu_logical_threads": 1}
        with patch.object(mac, "metrics", return_value=observed):
            probe = mac._capacity_probe(self.ctx)
        self.assertEqual(probe.status, "warning")

    def test_missing_clt_offers_executable_gui_instructions(self):
        self.ctx.run.return_value = result("", 1)
        probe = mac._developer_probe(self.ctx)
        self.assertEqual(probe.status, "missing")
        self.assertIn("/usr/bin/xcode-select --install", probe.detail)
        self.ctx.change.assert_not_called()

    def developer_fixture(self):
        developer = self.base / "Developer"
        sdk = self.base / "MacOSX.sdk"
        clang = self.base / "clang"
        developer.mkdir()
        sdk.mkdir()
        clang.write_text("fixture, never executed")
        clang.chmod(0o700)
        return developer, sdk, clang

    def test_full_xcode_without_clt_receipt_can_be_observed_ready(self):
        developer, sdk, clang = self.developer_fixture()
        self.ctx.run.side_effect = [result(str(developer)), result("", 1), result(str(sdk)),
                                   result("27.0"), result(str(clang)),
                                   result("Apple clang version 18.0.0\nTarget: arm64-apple-darwin\n")]
        probe = mac._developer_probe(self.ctx)
        self.assertEqual(probe.status, "ready")
        self.assertFalse(probe.metrics["clt_receipt_present"])

    def test_receipt_alone_does_not_establish_sdk_readiness(self):
        developer, _, _ = self.developer_fixture()
        self.ctx.run.side_effect = [result(str(developer)), result("version: 27.0\n"), result("", 1)]
        probe = mac._developer_probe(self.ctx)
        self.assertEqual(probe.status, "missing")
        self.assertIn("/usr/bin/open -a Xcode", probe.detail)


    def test_loaded_service_alone_is_not_remote_login_readiness(self):
        self.ctx.run.side_effect = [result("", 1), result("{}"), result("loaded")]
        probe = mac._remote_login_probe(self.ctx)
        self.assertEqual(probe.status, "unknown")
        self.assertIn("System Settings > General > Sharing > Remote Login", probe.detail)

    def test_remote_login_ready_offers_public_host_fingerprint_handoff(self):
        self.ctx.run.side_effect = [result("Remote Login: On\n"), result("{}"), result("loaded")]
        probe = mac._remote_login_probe(self.ctx)
        self.assertEqual(probe.status, "ready")
        self.assertIn("ssh_host_ed25519_key.pub -E sha256", probe.detail)


@unittest.skipIf(os.name == "nt", "Mac SSH custody uses POSIX descriptor and mode checks")
class MacKeyAdmission(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory(prefix="critx-macos-keys-")
        self.addCleanup(self.temporary.cleanup)
        self.base = Path(self.temporary.name).resolve()
        self.home = self.base / "home"
        self.home.mkdir(mode=0o700)
        self.ssh = self.home / ".ssh"
        self.path = self.ssh / "authorized_keys"
        self.account = SimpleNamespace(pw_uid=os.getuid(), pw_name="fixture", pw_dir=str(self.home))
        for mock in (patch.dict(os.environ, HOME=str(self.home)),
                     patch.object(mac, "_is_macos", return_value=True),
                     patch.object(mac, "_own_account", return_value=self.account)):
            mock.start()
            self.addCleanup(mock.stop)
        profile = core.default_profile(str(self.base / "tools"))
        profile["ssh_public_key"] = key()
        self.ctx = core.Context(profile)
        self.ctx.note = Mock()
        self.ctx.approved = True

    def existing(self, content, ssh_mode=0o755, key_mode=0o644):
        self.ssh.mkdir(mode=ssh_mode)
        self.ssh.chmod(ssh_mode)
        self.path.write_text(content)
        self.path.chmod(key_mode)

    def test_owned_public_modes_are_observable_without_mutation(self):
        original = key() + "\n"
        self.existing(original)
        self.assertEqual(mac._key_probe(self.ctx).status, "ready")
        self.assertEqual(stat.S_IMODE(self.ssh.stat().st_mode), 0o755)
        self.assertEqual(stat.S_IMODE(self.path.stat().st_mode), 0o644)
        self.assertEqual(self.path.read_text(), original)

    def test_approved_addition_tightens_public_modes_and_preserves_entries(self):
        original = '# retained\nfrom="192.0.2.1",restrict ' + key(1)
        self.existing(original)
        mac._add_key(self.ctx)
        self.assertEqual(self.path.read_text(), original + "\n" + key() + "\n")
        self.assertEqual(stat.S_IMODE(self.ssh.stat().st_mode), 0o700)
        self.assertEqual(stat.S_IMODE(self.path.stat().st_mode), 0o600)
        mac._add_key(self.ctx)
        self.assertEqual(self.path.read_text(), original + "\n" + key() + "\n")

    def test_unapproved_action_does_not_tighten_or_add(self):
        self.existing(key(1) + "\n")
        self.ctx.approved = False
        with self.assertRaisesRegex(core.SetupError, "approval"):
            mac._add_key(self.ctx)
        self.assertEqual(stat.S_IMODE(self.ssh.stat().st_mode), 0o755)
        self.assertEqual(stat.S_IMODE(self.path.stat().st_mode), 0o644)
        self.assertEqual(self.path.read_text(), key(1) + "\n")

    def test_restricted_selected_key_is_not_widened_or_repermissioned(self):
        original = 'command="echo limited access",restrict ' + key() + "\n"
        self.existing(original)
        self.assertEqual(mac._key_probe(self.ctx).status, "blocked")
        with self.assertRaisesRegex(core.SetupError, "restrictions"):
            mac._add_key(self.ctx)
        self.assertEqual(self.path.read_text(), original)
        self.assertEqual(stat.S_IMODE(self.ssh.stat().st_mode), 0o755)
        self.assertEqual(stat.S_IMODE(self.path.stat().st_mode), 0o644)

    def test_absent_files_are_created_only_after_approval(self):
        self.assertEqual(mac._key_probe(self.ctx).status, "missing")
        self.assertFalse(self.ssh.exists())
        mac._add_key(self.ctx)
        self.assertEqual(self.path.read_text(), key() + "\n")
        self.assertEqual(stat.S_IMODE(self.ssh.stat().st_mode), 0o700)
        self.assertEqual(stat.S_IMODE(self.path.stat().st_mode), 0o600)

    def test_no_selected_key_cannot_create_authorized_keys(self):
        self.ctx.profile["ssh_public_key"] = ""
        self.assertEqual(mac._key_probe(self.ctx).status, "missing")
        with self.assertRaises(core.SetupError):
            mac._add_key(self.ctx)
        self.assertFalse(self.ssh.exists())

    def test_symlink_and_hardlink_authorized_keys_are_refused(self):
        self.ssh.mkdir(mode=0o755)
        target = self.home / "unrelated"
        target.write_text(key(1) + "\n")
        target.chmod(0o644)
        for kind in ("symlink", "hardlink"):
            with self.subTest(kind=kind):
                if kind == "symlink":
                    self.path.symlink_to(target)
                else:
                    os.link(target, self.path)
                try:
                    with self.assertRaises(core.SetupError):
                        mac._add_key(self.ctx)
                    self.assertEqual(target.read_text(), key(1) + "\n")
                    self.assertEqual(stat.S_IMODE(target.stat().st_mode), 0o644)
                    self.assertEqual(stat.S_IMODE(self.ssh.stat().st_mode), 0o755)
                finally:
                    self.path.unlink()

    def test_group_write_permission_is_refused_before_tightening(self):
        self.existing(key(1) + "\n", key_mode=0o664)
        with self.assertRaises(core.SetupError):
            mac._add_key(self.ctx)
        self.assertEqual(stat.S_IMODE(self.ssh.stat().st_mode), 0o755)
        self.assertEqual(stat.S_IMODE(self.path.stat().st_mode), 0o664)
        self.assertEqual(self.path.read_text(), key(1) + "\n")

    def test_wrong_owner_metadata_is_refused(self):
        self.existing(key(1) + "\n")
        info = list(self.path.stat())
        info[4] = self.account.pw_uid + 1
        with self.assertRaisesRegex(core.SetupError, "owned"):
            mac._checked_metadata(os.stat_result(info), self.path, self.account.pw_uid, False)

    def test_mismatched_home_is_refused_before_mutation(self):
        self.existing(key(1) + "\n")
        with patch.dict(os.environ, HOME=str(self.base / "different")):
            with self.assertRaisesRegex(core.SetupError, "HOME"):
                mac._add_key(self.ctx)
        self.assertEqual(stat.S_IMODE(self.ssh.stat().st_mode), 0o755)

    def test_remote_login_uses_prompt_visible_native_admin_path(self):
        with patch.object(mac.os, "geteuid", return_value=501), \
             patch.object(core.sys.stdin, "isatty", return_value=True), \
             patch.object(core.sys.stdout, "isatty", return_value=True), \
             patch.object(core.subprocess, "run", return_value=result()) as native:
            mac._enable_remote_login(self.ctx)
        native.assert_called_once_with(
            ["/usr/bin/sudo", "--", "/usr/sbin/systemsetup", "-setremotelogin", "on"],
            env=self.ctx.env, timeout=180, check=False)
        record = self.ctx.commands[-1]
        self.assertTrue(record["interactive"])
        self.assertNotIn("stdout", record)
        self.assertNotIn("argv", record)

    def test_remote_login_nonterminal_does_not_launch_admin_command(self):
        with patch.object(core.sys.stdin, "isatty", return_value=False), \
             patch.object(core.subprocess, "run") as native:
            with self.assertRaisesRegex(core.SetupError, "interactive terminal"):
                mac._enable_remote_login(self.ctx)
        native.assert_not_called()


if __name__ == "__main__":
    unittest.main()
