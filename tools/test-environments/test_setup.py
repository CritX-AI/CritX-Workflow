"""Isolated setup safety tests; no network, installers, services or user-key changes."""
import base64
import io
import json
import os
from pathlib import Path
import struct
import subprocess
import sys
import tarfile
import tempfile
import tomllib
import unittest
import zipfile

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import environment_core as core
import setup as wizard
import environment_tools as tools


class WindowsAclPolicy(unittest.TestCase):
    me = "S-1-5-21-1-2-3-1000"
    other = "S-1-1-0"
    installer = "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464"

    def check(self, *aces, owner=me, present=True, directory=True, private=False, own=False):
        core._check_windows_acl(owner, present, aces, self.me, directory, private, own=own)

    def test_owner_and_dacl_are_required(self):
        self.check()
        with self.assertRaises(core.SetupError):
            self.check(present=False)
        with self.assertRaises(core.SetupError):
            self.check(owner=self.other)
        self.check((1, 0, 0x10000000, self.other), private=True)
        with self.assertRaises(core.SetupError):
            self.check((9, 8, 0, self.me))

    def test_owner_rights_follow_the_checked_owner(self):
        grant = (0, 0, 0x10000000, "S-1-3-4")
        for owner in (self.me, "S-1-5-18", "S-1-5-32-544"):
            self.check(grant, owner=owner, private=True)
        self.check(grant, owner=self.installer)
        with self.assertRaises(core.SetupError):
            self.check(grant, owner=self.installer, private=True)

    def test_private_tool_root_requires_current_owner(self):
        for sid in (self.me, "S-1-3-4"):
            grant = (0, 0, 0x10000000, sid)
            self.check(grant, owner=self.me, private=True, own=True)
            for owner in ("S-1-5-18", "S-1-5-32-544", self.installer):
                with self.subTest(owner=owner, sid=sid), self.assertRaises(core.SetupError):
                    self.check(grant, owner=owner, private=True, own=True)

    def test_only_inherit_only_creator_is_private(self):
        self.check((0, 8, 0x40000000, "S-1-3-0"), private=True)
        with self.assertRaises(core.SetupError):
            self.check((0, 0, 1, "S-1-3-0"), private=True)
        self.check((0, 8, 0x40000000, self.other))
        with self.assertRaises(core.SetupError):
            self.check((0, 8, 1, self.other), private=True)

    def test_writable_ancestry_and_file_writes(self):
        for mask in (0x10000000, 0x40000000, 0x10000, 0x40000, 0x80000, 0x40):
            with self.subTest(mask=mask), self.assertRaises(core.SetupError):
                self.check((0, 0, mask, self.other))
        for mask in (0x2, 0x4, 0x10, 0x100):
            self.check((0, 0, mask, self.other))
            with self.subTest(mask=mask), self.assertRaises(core.SetupError):
                self.check((0, 0, mask, self.other), directory=False)


class SetupBoundaries(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory(prefix="critx-setup-test-")
        self.addCleanup(self.temporary.cleanup)
        self.base = Path(self.temporary.name).resolve()
        self.ctx = core.Context(core.default_profile(str(self.base / "environment")), HERE / "setup.py")

    def test_rust_catalog_matches_checkout_toolchain(self):
        pin = tomllib.loads((HERE.parents[1] / "rust-toolchain.toml").read_text(encoding="utf-8"))
        self.assertEqual(tools.catalog(self.ctx)["versions"]["rust"], pin["toolchain"]["channel"])

    def test_older_managed_rust_needs_a_fresh_root(self):
        old = "1.100.0"
        rustc = self.ctx.root / "rustup" / ("rustc.exe" if os.name == "nt" else "rustc")
        core.private_directory(rustc.parent)
        rustc.write_bytes(b"recorded compiler")
        self.ctx.approved = True
        tools.bind(self.ctx, "rust", rustc, old, {})
        self.ctx.approved = False
        rust = next(step for step in tools.steps(self.ctx) if step.key == "rust")
        probe = wizard.probe_step(self.ctx, rust)
        self.assertEqual(probe["status"], "blocked")
        self.assertIn(f"managed Rust {old}", probe["detail"])
        self.assertIn(f"requires Rust {tools.catalog(self.ctx)['versions']['rust']}", probe["detail"])
        self.assertIn("fresh absolute environment root", probe["detail"])
        self.assertIn("setup-windows.ps1 -Root" if os.name == "nt" else "wizard --root", probe["detail"])
        with self.assertRaisesRegex(core.SetupError, "fresh absolute environment root"):
            wizard.perform(self.ctx, rust, [])
        self.assertEqual(self.ctx.commands, [])

    def test_vm_and_remote_selections_are_optional_and_explicit(self):
        profile = core.default_profile()
        self.assertTrue(all(not profile[k] for k in ("winboat_container", "winboat_storage", "windows_host", "mac_host")))
        selected = dict(profile, winboat_container="example-vm", winboat_storage="/example/disk", windows_host="vm.example", windows_port=3022)
        self.assertEqual(core.validate_profile(selected), selected)

    def test_recipe_cannot_smuggle_approval_or_shell_options(self):
        bad = dict(self.ctx.profile, approved=True)
        with self.assertRaises(core.SetupError):
            core.validate_profile(bad)
        for field, value in (("mac_host", "-oProxyCommand=touch"), ("mac_user", "-root"), ("ssh_source_cidr", "0.0.0.0/0"), ("sources_root", None), ("windows_port", True)):
            with self.subTest(field=field), self.assertRaises(core.SetupError):
                core.validate_profile(dict(self.ctx.profile, **{field: value}))
        with self.assertRaises(core.SetupError):
            core.strict_json(b'{"root":"a","root":"b"}')

    def test_unapproved_command_and_write_do_not_execute(self):
        output = self.base / "not-created"
        with self.assertRaises(core.SetupError):
            self.ctx.change([sys.executable, "-c", "from pathlib import Path; Path(__import__('sys').argv[1]).write_text('bad')", str(output)])
        self.assertFalse(output.exists())
        with self.assertRaises(core.SetupError):
            self.ctx.write_private(self.ctx.root / "state", "bad")
        self.assertFalse(self.ctx.root.exists())

    def test_argument_vector_is_not_a_shell(self):
        marker = self.base / "shell-was-used"
        payload = "; touch " + str(marker)
        result = self.ctx.run([sys.executable, "-I", "-c", "import sys; print(sys.argv[1])", payload])
        self.assertEqual(result.stdout.strip(), payload)
        self.assertFalse(marker.exists())

    @unittest.skipUnless(sys.platform == "win32", "Windows PowerShell native command resolution")
    def test_windows_probe_runs_native_exe_without_ambient_pathext(self):
        import windows_backend
        self.ctx.env.pop("PATHEXT", None)
        result = windows_backend._query(self.ctx, r"""
$login = & (Join-Path $env:SystemRoot 'System32\whoami.exe')
@{ exit_code = $LASTEXITCODE; current_account = ($login -ieq [Security.Principal.WindowsIdentity]::GetCurrent().Name) } | ConvertTo-Json -Compress
""")
        self.assertEqual(result, {"exit_code": 0, "current_account": True})

    def test_probe_output_is_bounded(self):
        with self.assertRaises(core.SetupError):
            self.ctx.run([sys.executable, "-I", "-c", "import sys; sys.stdout.write('x' * (2 * 1024 * 1024))"], timeout=5)
        self.assertLessEqual(self.ctx.commands[-1]["stdout_bytes"], core.MAX_BYTES)

    def test_deadline_does_not_report_success(self):
        with self.assertRaises(core.SetupError):
            self.ctx.run([sys.executable, "-I", "-c", "import time; time.sleep(5)"], timeout=0.1)
        self.assertIsNotNone(self.ctx.commands[-1]["failure"])
        self.assertIsNotNone(self.ctx.commands[-1]["exit"])

    @unittest.skipIf(os.name == "nt", "POSIX symlink/hardlink custody case")
    def test_linked_outputs_do_not_overwrite_unrelated_files(self):
        target = self.base / "keep"
        target.write_text("original")
        linked = self.base / "linked"
        linked.symlink_to(target)
        with self.assertRaises(core.SetupError):
            core.write_private_file(linked, "replacement", replace=True)
        linked.unlink()
        os.link(target, linked)
        with self.assertRaises(core.SetupError):
            core.write_private_file(linked, "replacement", replace=True)
        self.assertEqual(target.read_text(), "original")

    def test_unrecognized_root_and_repeated_export_are_refused(self):
        self.ctx.root.mkdir(mode=0o700)
        keep = self.ctx.root / "unrelated"
        keep.write_text("keep")
        with self.assertRaises(core.SetupError):
            wizard.prepare_root(self.ctx)
        self.assertEqual(keep.read_text(), "keep")
        report = self.base / "report"
        report.mkdir(mode=0o700)
        with self.assertRaises(core.SetupError):
            wizard.export(self.ctx, {}, report)

    def test_actual_state_drives_resume_and_interrupt_retains_lock(self):
        marker = self.ctx.root / "marker"
        step = core.Step("fixture", "Isolated file fixture", "Own test directory only",
                         lambda c: core.Probe("ready" if marker.exists() else "missing", "File observation"),
                         lambda c: c.write_private(marker, "complete"))
        results = []
        wizard.perform(self.ctx, step, results)
        inode = marker.stat().st_ino
        wizard.perform(self.ctx, step, results)
        self.assertEqual([r["result"] for r in results], ["ready", "already_ready"])
        self.assertEqual(marker.stat().st_ino, inode)
        self.assertFalse((self.ctx.root / ".wizard-lock").exists())
        def interrupted(c):
            raise KeyboardInterrupt()
        step = core.Step("interrupted", "Interrupt fixture", "No native mutation", lambda c: core.Probe("missing", "not complete"), interrupted)
        with self.assertRaises(KeyboardInterrupt):
            wizard.perform(self.ctx, step, results)
        self.assertTrue((self.ctx.root / ".wizard-lock/owner.json").is_file())
        self.assertEqual(results[-1]["result"], "interrupted_uncertain")

    def test_archive_link_duplicate_and_traversal_are_not_installed(self):
        for kind in ("symlink", "duplicate", "traversal"):
            archive = self.base / (kind + ".tar")
            with tarfile.open(archive, "w") as bundle:
                if kind == "symlink":
                    entry = tarfile.TarInfo("cargo-nextest")
                    entry.type = tarfile.SYMTYPE
                    entry.linkname = str(self.base / "outside")
                    bundle.addfile(entry)
                else:
                    for _ in range(2 if kind == "duplicate" else 1):
                        entry = tarfile.TarInfo("../cargo-nextest" if kind == "traversal" else "cargo-nextest")
                        entry.size = 7
                        bundle.addfile(entry, io.BytesIO(b"payload"))
            destination = self.base / (kind + "-installed")
            with self.subTest(kind=kind), self.assertRaises(core.SetupError):
                tools.extract_executable(archive, "cargo-nextest", destination)
            self.assertFalse(destination.exists())

    def runtime_archive(self, kind, count, *, duplicate=False):
        archive = self.base / ("runtime." + kind)
        member = "runtime/bin/node"
        payload = b"selected executable fixture"
        opener = tarfile.open if kind == "tar" else zipfile.ZipFile
        with opener(archive, "w") as bundle:
            for index in range(count):
                selected = index == 0 or (duplicate and index == count - 1)
                name = member if selected else f"runtime/include/header-{index}.h"
                data = payload if selected else b""
                if kind == "tar":
                    item = tarfile.TarInfo(name)
                    item.size = len(data)
                    bundle.addfile(item, io.BytesIO(data))
                else:
                    bundle.writestr(name, data)
        return archive, member, payload

    def test_archive_full_runtime_copies_only_the_pinned_executable(self):
        # Actual Node 24.22.1 Linux distribution population, above the old cap.
        for kind in ("tar", "zip"):
            with self.subTest(kind=kind):
                archive, member, payload = self.runtime_archive(kind, 5888)
                destination = self.base / ("selected-" + kind)
                tools.extract_executable(archive, member, destination)
                self.assertEqual(destination.read_bytes(), payload)
                self.assertFalse((self.base / "runtime").exists())

    def test_archive_late_duplicate_is_not_hidden_by_an_early_match(self):
        for kind in ("tar", "zip"):
            with self.subTest(kind=kind):
                archive, member, _ = self.runtime_archive(kind, 5888, duplicate=True)
                destination = self.base / ("duplicate-" + kind)
                with self.assertRaises(core.SetupError):
                    tools.extract_executable(archive, member, destination)
                self.assertFalse(destination.exists())

    def test_archive_member_population_remains_bounded_before_copying(self):
        for kind in ("tar", "zip"):
            with self.subTest(kind=kind):
                archive, member, _ = self.runtime_archive(kind, tools.MAX_ARCHIVE_MEMBERS + 1)
                destination = self.base / ("over-limit-" + kind)
                with self.assertRaises(core.SetupError):
                    tools.extract_executable(archive, member, destination)
                self.assertFalse(destination.exists())

    def test_changed_executable_is_rejected_before_probe(self):
        wizard.prepare_root(self.ctx)
        executable = self.ctx.root / "tool"
        executable.write_text("original")
        record = {"format": "critx.setup-tool-bindings/1", "tools": {"node": {"path": str(executable), "version": "24.22.1", "sha256": core.sha256(executable)}}}
        core.write_private_file(self.ctx.root / "tool-bindings.json", json.dumps(record))
        executable.write_text("changed")
        with self.assertRaises(core.SetupError):
            tools.version_probe(self.ctx, "node", "24.22.1")
        self.assertEqual(self.ctx.commands, [])

    @unittest.skipIf(os.name == "nt", "Own-user isolated HOME fixture is a POSIX case")
    def test_restricted_key_is_not_silently_widened(self):
        body = struct.pack(">I", 11) + b"ssh-ed25519" + struct.pack(">I", 32) + bytes(range(32))
        key = "ssh-ed25519 " + base64.b64encode(body).decode() + " test"
        home = self.base / "home"
        ssh = home / ".ssh"
        ssh.mkdir(parents=True, mode=0o700)
        home.chmod(0o700)
        destination = ssh / "authorized_keys"
        original = 'restrict ' + key + '\n'
        destination.write_text(original)
        destination.chmod(0o600)
        script = "import sys; sys.path.insert(0,sys.argv[1]); from environment_core import *; p=default_profile(str(Path.home()/'tools')); p['ssh_public_key']=sys.argv[2]; c=Context(p); c.approved=True; c.add_public_key(Path.home()/'.ssh'/'authorized_keys')"
        env = dict(os.environ, HOME=str(home))
        result = subprocess.run([sys.executable, "-I", "-c", script, str(HERE), key], env=env, capture_output=True, text=True)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("restrictions", result.stderr)
        self.assertEqual(destination.read_text(), original)

    def test_report_escapes_untrusted_diagnostics(self):
        payload = '<script>location="https://outside.invalid"</script>'
        record = {"format": "critx.setup-observation/3", "profile": {"role": "orchestrator"}, "observed_at": "now", "metrics": {"value": payload}, "checks": [{"group": "local", "label": payload, "status": "missing", "detail": payload, "metrics": {}, "impact": payload, "required": True}], "actions": []}
        rendered = wizard.html_report(record)
        self.assertNotIn("<script>", rendered)
        self.assertIn("&lt;script&gt;", rendered)
        self.assertIn("0/1", rendered)


    @unittest.skipIf(os.name == "nt", "POSIX fixture; native Windows reparse checks need on-target proof")
    def test_installer_destinations_are_checked_before_vendor_launch(self):
        wizard.prepare_root(self.ctx)
        outside = self.base / "outside"
        outside.mkdir(mode=0o700)
        (self.ctx.root / "python").symlink_to(outside, target_is_directory=True)
        self.ctx.approved = True
        with self.assertRaises(core.SetupError):
            tools.install_python(self.ctx)
        self.assertEqual(list(outside.iterdir()), [])
        self.assertEqual(self.ctx.commands, [])
        (self.ctx.root / "python").unlink()
        (self.ctx.root / "rustup").mkdir(mode=0o700)
        (self.ctx.root / "rustup/toolchains").symlink_to(outside, target_is_directory=True)
        with self.assertRaises(core.SetupError):
            tools.install_rust(self.ctx)
        self.assertEqual(list(outside.iterdir()), [])
        self.assertEqual(self.ctx.commands, [])

    def test_launcher_identity_rejects_changed_interpreter_before_execution(self):
        wizard.prepare_root(self.ctx)
        (self.ctx.root / "bin").mkdir(mode=0o700)
        (self.ctx.root / "python").mkdir(mode=0o700)
        uv = self.ctx.root / "bin" / ("uv.exe" if os.name == "nt" else "uv")
        python = self.ctx.root / "python" / "python-fixture"
        uv.write_bytes(b"fixture manager; never executed")
        python.write_bytes(b"fixture interpreter; never executed")
        self.ctx.approved = True
        tools.write_launcher(self.ctx, uv, python)
        self.assertEqual(tools.launcher_record(self.ctx)["python"], python)
        python.write_bytes(b"changed interpreter; must not execute")
        with self.assertRaises(core.SetupError):
            tools.python_probe(self.ctx)
        self.assertEqual(self.ctx.commands, [])


if __name__ == "__main__":
    unittest.main()
