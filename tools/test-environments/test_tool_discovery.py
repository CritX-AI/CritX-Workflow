"""Fixture-only discovery tests: no native commands, managers, installers or network."""
import copy
import hashlib
import json
import os
from pathlib import Path
import struct
import subprocess
import sys
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import Mock, patch

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import tool_discovery as discovery
from environment_core import SetupError, check_path


def elf(arch="x86_64"):
    data = bytearray(64)
    data[:7] = b"\x7fELF\x02\x01\x01"
    struct.pack_into("<HHI", data, 16, 3, 62 if arch == "x86_64" else 183, 1)
    return bytes(data)


def macho(arch="x86_64"):
    data = bytearray(64)
    struct.pack_into("<IIII", data, 0, 0xfeedfacf, 0x1000007 if arch == "x86_64" else 0x100000c, 0, 2)
    return bytes(data)


def pe(arch="x86_64"):
    data = bytearray(128)
    data[:2] = b"MZ"
    struct.pack_into("<I", data, 60, 64)
    data[64:68] = b"PE\0\0"
    struct.pack_into("<H", data, 68, 0x8664 if arch == "x86_64" else 0xaa64)
    struct.pack_into("<H", data, 86, 2)
    struct.pack_into("<H", data, 88, 0x20b)
    return bytes(data)


class WindowsCustody(unittest.TestCase):
    @unittest.skipUnless(os.name == "nt" and sys.version_info >= (3, 13), "Windows private-directory ACL fixture")
    def test_private_directory_owner_rights_map_to_the_checked_owner(self):
        with tempfile.TemporaryDirectory() as temporary:
            path = Path(temporary) / "cargo"
            path.mkdir(mode=0o700)
            discovery._windows_custody(path)


class NativeDiscovery(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory(prefix="critx-discovery-")
        self.addCleanup(temporary.cleanup)
        self.base = Path(temporary.name).resolve()
        self.here = self.base / "source/test-environments"
        self.here.mkdir(parents=True)
        self.home = self.base / "home"
        self.home.mkdir()
        self.bin = self.base / "installed/bin"
        self.bin.mkdir(parents=True)
        self.target = "x86_64-unknown-linux-gnu"
        self.versions = {"uv": "0.13.8", "python": "3.14.0", "rust": "1.100.0", "nextest": "0.9.143", "node": "24.22.1"}
        (self.here / "catalog.json").write_text(json.dumps({"format": "critx.setup-catalog/1", "versions": self.versions,
                                                          "platforms": {"linux-x86_64": {"target": self.target}}}))
        self.ctx = SimpleNamespace(here=self.here, root=self.base / "private", system="linux", profile={},
                                   host_env={"HOME": str(self.home), "PATH": str(self.bin),
                                             "CARGO_HOME": str(self.home / ".cargo"), "RUSTUP_HOME": str(self.home / ".rustup")})
        self.ctx.run = Mock(side_effect=self.probe_command)
        self.replies = {}
        self.platform = patch.object(discovery, "platform_key", return_value="linux-x86_64")
        self.platform.start()
        self.addCleanup(self.platform.stop)
        # Foreign-platform fixtures do not inspect this test machine's Windows ACLs.
        if os.name == "nt":
            acl = patch.object(discovery, "_windows_custody")
            acl.start()
            self.addCleanup(acl.stop)

    def file(self, path, content=None):
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(elf() if content is None else content)
        path.chmod(0o755)
        return path

    def probe_command(self, argv, *, timeout, env):
        self.assertEqual(timeout, discovery.PROBE_TIMEOUT)
        self.assertEqual(env["RUSTUP_AUTO_INSTALL"], "0")
        self.assertEqual(env["UV_PYTHON_DOWNLOADS"], "never")
        self.assertNotEqual(Path(argv[0]).name, "cargo")
        self.assertNotIn(Path(argv[0]).name, ("rustup", "mise", "asdf"))
        reply = self.replies.get(str(argv[0]), "")
        return subprocess.CompletedProcess(argv, 0, reply, "")

    def rust(self, selector=None, version="1.100.0", host=None):
        selector = selector or self.versions["rust"] + "-" + self.target
        root = Path(self.ctx.host_env["RUSTUP_HOME"]) / "toolchains" / selector
        rustc = self.file(root / "bin/rustc")
        for name in discovery.RUST_BINARIES:
            self.file(root / "bin" / name)
        cargo_bin = Path(self.ctx.host_env["CARGO_HOME"]) / "bin"
        manager = self.file(cargo_bin / "rustup", elf() + b"rustup-manager")
        launcher = cargo_bin / "cargo"
        if not launcher.exists():
            os.link(manager, launcher)
        manifest = root / "lib/rustlib/components"
        manifest.parent.mkdir(parents=True, exist_ok=True)
        manifest.write_text("\n".join(name + "-" + self.target for name in ("rustc", "cargo", "rustfmt-preview", "clippy-preview", "rust-std")) + "\n")
        self.file(root / "lib/rustlib" / self.target / "lib/libstd-fixture.rlib", b"!<arch>\nfixture std")
        self.replies[str(rustc)] = "rustc %s (fixture 2026-01-01)\nhost: %s\nrelease: %s\n" % (version, host or self.target, version)
        return root

    def test_native_formats_admit_only_native_architecture(self):
        for system, make in (("linux", elf), ("macos", macho), ("windows", pe)):
            for arch in ("x86_64", "aarch64"):
                path = self.file(self.bin / (system + arch), make(arch))
                with self.subTest(system=system, arch=arch):
                    discovery._native(path, system + "-" + arch)
                    other = "aarch64" if arch == "x86_64" else "x86_64"
                    with self.assertRaises(SetupError):
                        discovery._native(path, system + "-" + other)
                    with self.assertRaises(SetupError):
                        discovery._native(path, ("windows" if system != "windows" else "linux") + "-" + arch)

    def test_universal_macho_checks_native_slice_not_just_table(self):
        arm = macho("aarch64")
        x64 = macho()
        header = struct.pack(">II", 0xcafebabe, 2)
        header += struct.pack(">IIIII", 0x100000c, 0, 64, len(arm), 0)
        header += struct.pack(">IIIII", 0x1000007, 0, 128, len(x64), 0)
        data = header.ljust(64, b"\0") + arm + x64
        path = self.file(self.bin / "universal", data)
        discovery._native(path, "macos-x86_64")
        discovery._native(path, "macos-aarch64")
        self.file(path, data[:128] + arm)
        with self.assertRaises(SetupError):
            discovery._native(path, "macos-x86_64")

    def test_scripts_malformed_headers_and_wrong_arch_never_execute(self):
        for content in (b"#!/bin/sh\necho uv 0.13.8\n", b"MZ", elf("aarch64"), b"\0" * 64):
            with self.subTest(content=content[:8]):
                self.ctx.__dict__.pop("_tool_discovery_cache", None)
                self.file(self.bin / "uv", content)
                result = discovery.discover(self.ctx, "uv")
                self.assertIsNone(result["candidate"])
                self.assertEqual(result["observed"][0]["status"], "refused")
        self.ctx.run.assert_not_called()

    def test_matching_version_candidate_is_cached_and_revalidation_never_executes(self):
        path = self.file(self.bin / "uv")
        self.replies[str(path)] = "uv 0.13.8 (fixture)\n"
        first = discovery.discover(self.ctx, "uv")
        self.assertEqual(set(first), {"candidate", "observed", "bounded"})
        candidate = copy.deepcopy(first["candidate"])
        self.assertEqual(set(candidate), discovery.FIELDS)
        self.assertEqual(candidate["sha256"], hashlib.sha256(path.read_bytes()).hexdigest())
        self.assertEqual(discovery.validate(self.ctx, "uv", candidate), path)
        first["candidate"]["version"] = "modified result"
        self.assertEqual(discovery.discover(self.ctx, "uv")["candidate"], candidate)
        self.assertEqual(self.ctx.run.call_count, 1)
        self.file(path, elf() + b"changed")
        with self.assertRaisesRegex(SetupError, "changed"):
            discovery.validate(self.ctx, "uv", candidate)
        self.assertEqual(self.ctx.run.call_count, 1)

    def test_mismatches_remain_visible_and_do_not_match_prefixes(self):
        path = self.file(self.bin / "uv")
        for output in ("uv 0.13.80", "uv 0.13.8-dev", "uv 0.13.9"):
            self.ctx.__dict__.pop("_tool_discovery_cache", None)
            self.replies[str(path)] = output
            result = discovery.discover(self.ctx, "uv")
            self.assertIsNone(result["candidate"])
            self.assertEqual(result["observed"][0]["status"], "mismatch")
            self.assertEqual(result["observed"][0]["expected_version"], "0.13.8")

    def test_python_uses_isolated_version_probe(self):
        path = self.file(self.bin / "python3.14")
        self.replies[str(path)] = "Python 3.14.0\n"
        result = discovery.discover(self.ctx, "python")
        self.assertEqual(result["candidate"]["path"], str(path))
        self.assertEqual(self.ctx.run.call_args.args[0], [str(path), "-I", "-S", "--version"])

    def test_native_node_and_nextest_exact_versions(self):
        for name, executable, output in (("node", "node", "v24.22.1"), ("nextest", "cargo-nextest", "cargo-nextest 0.9.143 (fixture)")):
            path = self.file(self.bin / executable)
            self.replies[str(path)] = output
            self.assertEqual(discovery.discover(self.ctx, name)["candidate"]["version"], self.versions[name])

    def test_no_match_and_probe_failure_are_cached(self):
        self.file(self.bin / "uv")
        self.ctx.run.side_effect = SetupError("deadline exceeded")
        first = discovery.discover(self.ctx, "uv")
        self.assertIsNone(first["candidate"])
        self.assertIn("deadline", first["observed"][0]["reason"])
        self.assertEqual(discovery.discover(self.ctx, "uv"), first)
        self.ctx.run.assert_called_once()

    @unittest.skipIf(os.name == "nt", "POSIX setup-root and Rust launcher link custody")
    def test_managed_rust_admits_only_the_selected_private_layout(self):
        self.ctx.root.mkdir(mode=0o700)
        cargo_home = self.ctx.root / "cargo"
        self.ctx.host_env.update(CARGO_HOME=str(cargo_home), RUSTUP_HOME=str(self.ctx.root / "rustup"))
        compiler = self.rust() / "bin/rustc"
        manager = cargo_home / "bin/rustup"
        launcher = manager.with_name("cargo")
        launcher.unlink()
        launcher.symlink_to(manager.name)

        admit = lambda manager_path=manager: discovery.managed_rust_layout(self.ctx, compiler, manager_path, self.target)
        environment, companions = admit()
        self.assertEqual(environment["RUSTUP_TOOLCHAIN"], self.versions["rust"] + "-" + self.target)
        self.assertEqual(companions["cargo"]["path"], str(compiler.with_name("cargo")))
        self.assertEqual(companions["cargo_launcher"], companions["rustup"])
        with self.assertRaisesRegex(SetupError, "unbound private-root"):
            discovery._fingerprint(self.ctx, compiler, "linux-x86_64")
        with self.assertRaisesRegex(SetupError, "manager differs"):
            admit(self.bin / "other-rustup")
        self.ctx.profile["sources_root"] = str(self.ctx.root)
        with self.assertRaisesRegex(SetupError, "Source-tree"):
            admit()
        self.ctx.profile.clear()

        outside = self.file(self.bin / "rustup", manager.read_bytes())
        for target in (outside, self.ctx.root / "../installed/bin/rustup"):
            launcher.unlink()
            launcher.symlink_to(target)
            with self.assertRaisesRegex(SetupError, "link escaped"):
                admit()
        self.ctx.run.assert_not_called()

    @unittest.skipIf(os.name == "nt", "POSIX custody semantics")
    def test_readonly_symlinks_and_hardlinks_allowed_but_write_destination_refuses(self):
        real = self.file(self.base / "vendor/uv")
        linked = self.bin / "uv"
        linked.symlink_to(real)
        self.replies[str(real)] = "uv 0.13.8"
        candidate = discovery.discover(self.ctx, "uv")["candidate"]
        self.assertEqual(candidate["path"], str(real))
        self.assertEqual(candidate["launch_dir"], str(self.bin))
        with self.assertRaises(SetupError):
            check_path(linked)
        linked.unlink()
        os.link(real, linked)
        self.ctx.__dict__.pop("_tool_discovery_cache", None)
        self.replies[str(linked)] = "uv 0.13.8"
        self.assertIsNotNone(discovery.discover(self.ctx, "uv")["candidate"])
        with self.assertRaises(SetupError):
            check_path(linked)

    @unittest.skipIf(os.name == "nt", "POSIX custody semantics")
    def test_unsafe_modes_source_trees_special_files_and_link_ancestry_refuse(self):
        path = self.file(self.bin / "uv")
        for mode in (0o777, 0o4755, 0o2755):
            path.chmod(mode)
            with self.subTest(mode=oct(mode)), self.assertRaises(SetupError):
                if mode & 0o6000 and not path.lstat().st_mode & 0o6000:
                    # Some sandboxes strip set-ID bits on chmod. Supply only those
                    # bits at the leaf and keep the real ancestry and file type.
                    lstat = Path.lstat

                    def with_set_id(candidate):
                        info = lstat(candidate)
                        if candidate != path:
                            return info
                        return os.stat_result((info.st_mode | (mode & 0o6000), *info[1:]))

                    with patch.object(Path, "lstat", with_set_id):
                        discovery._fingerprint(self.ctx, path, "linux-x86_64")
                else:
                    discovery._fingerprint(self.ctx, path, "linux-x86_64")
        path.chmod(0o755)
        self.bin.chmod(0o777)
        with self.assertRaises(SetupError):
            discovery._fingerprint(self.ctx, path, "linux-x86_64")
        self.bin.chmod(0o755)
        source_binary = self.file(self.here.parent / "target/uv")
        with self.assertRaises(SetupError):
            discovery._fingerprint(self.ctx, source_binary, "linux-x86_64")
        self.ctx.profile["sources_root"] = str(self.base / "checkout")
        checkout = self.file(self.base / "checkout/bin/uv")
        with self.assertRaises(SetupError):
            discovery._fingerprint(self.ctx, checkout, "linux-x86_64")
        fifo = self.bin / "fifo"
        os.mkfifo(fifo)
        with self.assertRaises(SetupError):
            discovery._fingerprint(self.ctx, fifo, "linux-x86_64")
        unsafe = self.base / "unsafe"
        target = self.file(unsafe / "safe/uv")
        unsafe.chmod(0o777)
        alias = self.bin / "alias"
        alias.symlink_to(target)
        with self.assertRaises(SetupError):
            discovery._fingerprint(self.ctx, alias, "linux-x86_64")

    def test_mise_installed_native_version_precedes_dispatch_shim(self):
        installed = self.file(self.home / ".local/share/mise/installs/uv/0.13.8/uv")
        shim = self.file(self.home / ".local/share/mise/shims/uv")
        self.ctx.host_env["PATH"] = str(shim.parent)
        self.replies[str(installed)] = "uv 0.13.8"
        self.assertEqual(discovery.discover(self.ctx, "uv")["candidate"]["path"], str(installed))
        installed.unlink()
        self.ctx.__dict__.pop("_tool_discovery_cache", None)
        result = discovery.discover(self.ctx, "uv")
        self.assertIsNone(result["candidate"])
        self.assertIn("dispatch", result["observed"][0]["reason"])
        self.assertEqual(self.ctx.run.call_count, 1)

    def test_mise_native_binary_directory_respects_custom_install_root(self):
        installs = self.base / "custom installs"
        self.ctx.host_env["MISE_INSTALLS_DIR"] = str(installs)
        installed = self.file(installs / "uv/0.13.8/.mise-bins/uv")
        shim = self.file(self.home / ".local/share/mise/shims/uv")
        self.ctx.host_env["PATH"] = str(shim.parent)
        self.replies[str(installed)] = "uv 0.13.8"
        result = discovery.discover(self.ctx, "uv")
        self.assertEqual(result["candidate"]["path"], str(installed))
        self.assertNotIn(str(shim), [call.args[0][0] for call in self.ctx.run.call_args_list])

    def test_windowsapps_and_asdf_dispatchers_are_not_executed(self):
        for parent in (self.base / "WindowsApps", self.home / ".asdf/shims"):
            self.ctx.__dict__.pop("_tool_discovery_cache", None)
            path = self.file(parent / "uv")
            self.ctx.host_env["PATH"] = str(parent)
            result = discovery.discover(self.ctx, "uv")
            self.assertIsNone(result["candidate"])
            self.assertIn("dispatch", result["observed"][0]["reason"])
        self.ctx.run.assert_not_called()

    def test_candidate_path_and_directory_bounds_are_reported(self):
        directories = []
        for number in range(discovery.MAX_PATH_DIRS + 2):
            directory = self.base / ("candidate-%02d" % number)
            path = self.file(directory / "uv")
            self.replies[str(path)] = "uv 0.1.0"
            directories.append(str(directory))
        self.ctx.host_env["PATH"] = os.pathsep.join(directories)
        result = discovery.discover(self.ctx, "uv")
        self.assertIsNone(result["candidate"])
        self.assertTrue(result["bounded"]["path_directories_truncated"])
        self.assertTrue(result["bounded"]["candidates_truncated"])
        self.assertEqual(self.ctx.run.call_count, discovery.MAX_CANDIDATES)
        self.assertEqual(result["bounded"]["candidates_examined"], discovery.MAX_CANDIDATES)
        listing = self.base / "versions"
        for number in range(discovery.MAX_DIRECTORY_ENTRIES + 2):
            (listing / str(number)).mkdir(parents=True)
        bounded = {}
        self.assertEqual(len(discovery._entries(listing, bounded)), discovery.MAX_DIRECTORY_ENTRIES)
        self.assertTrue(bounded["directory_entries_truncated"])

    def test_homebrew_and_windows_normal_locations_are_finite(self):
        bounded = {}
        self.ctx.system = "macos"
        with patch.object(discovery, "_entries", return_value=[]):
            mac = list(discovery._locations(self.ctx, "python", "3.14.0", bounded))
        self.assertTrue(any(path.as_posix().startswith("/opt/homebrew/opt/python@3.14/libexec/bin/") for path, _ in mac))
        self.ctx.system = "windows"
        self.ctx.host_env.update(LOCALAPPDATA=str(self.base / "AppData"), ProgramFiles=str(self.base / "ProgramFiles"))
        windows = list(discovery._locations(self.ctx, "python", "3.14.0", {}))
        self.assertIn(self.base / "AppData/Programs/Python/Python314/python.exe", [path for path, _ in windows])
        self.assertLess(len(windows), 100)

    def test_validation_rejects_open_shapes_and_changed_platform_version(self):
        path = self.file(self.bin / "uv")
        self.replies[str(path)] = "uv 0.13.8"
        candidate = discovery.discover(self.ctx, "uv")["candidate"]
        bad = [dict(candidate, extra=True), dict(candidate, version="0.13.80"), dict(candidate, platform="linux-aarch64"),
               dict(candidate, sha256="not-a-hash"), dict(candidate, environment={"RUSTUP_HOME": "/other"}),
               dict(candidate, path=str(self.bin / "../bin/uv")), dict(candidate, source="unsafe\norigin")]
        for item in bad:
            with self.subTest(item=item), self.assertRaises(SetupError):
                discovery.validate(self.ctx, "uv", item)
        self.assertEqual(self.ctx.run.call_count, 1)

    def test_rust_binds_installed_selector_homes_all_companions_and_std(self):
        root = self.rust()
        result = discovery.discover(self.ctx, "rust")
        candidate = result["candidate"]
        self.assertIsNotNone(candidate, result)
        self.assertEqual(candidate["path"], str(root / "bin/rustc"))
        self.assertEqual(candidate["environment"]["RUSTUP_TOOLCHAIN"], root.name)
        self.assertEqual(candidate["environment"]["CARGO_HOME"], self.ctx.host_env["CARGO_HOME"])
        self.assertEqual(set(candidate["companions"]), discovery.RUST_COMPANIONS)
        self.assertEqual(candidate["launch_dir"], str(Path(self.ctx.host_env["CARGO_HOME"]) / "bin"))
        before = {name: Path(record["path"]).read_bytes() for name, record in candidate["companions"].items()}
        self.assertEqual(discovery.validate(self.ctx, "rust", candidate), root / "bin/rustc")
        self.assertEqual(before, {name: Path(record["path"]).read_bytes() for name, record in candidate["companions"].items()})
        self.ctx.run.assert_called_once()
        self.assertEqual(self.ctx.run.call_args.args[0][1:], ["-Vv"])

    def test_rust_prefers_version_selector_and_can_reuse_matching_stable(self):
        stable = self.rust("stable-" + self.target)
        exact = self.rust()
        result = discovery.discover(self.ctx, "rust")
        self.assertEqual(result["candidate"]["environment"]["RUSTUP_TOOLCHAIN"], exact.name)
        (exact / "bin/rustc").unlink()
        self.ctx.__dict__.pop("_tool_discovery_cache", None)
        result = discovery.discover(self.ctx, "rust")
        self.assertEqual(result["candidate"]["environment"]["RUSTUP_TOOLCHAIN"], stable.name)

    def test_rust_stable_is_not_assumed_to_be_the_pin_or_native_host(self):
        root = self.rust("stable-" + self.target, version="1.99.0")
        result = discovery.discover(self.ctx, "rust")
        self.assertIsNone(result["candidate"])
        self.assertEqual(result["observed"][0]["status"], "mismatch")
        self.assertEqual(result["observed"][0]["version"], "1.99.0")
        self.ctx.__dict__.pop("_tool_discovery_cache", None)
        self.replies[str(root / "bin/rustc")] = "rustc 1.100.0 (fixture date)\nrelease: 1.100.0\nhost: aarch64-unknown-linux-gnu\n"
        self.assertIsNone(discovery.discover(self.ctx, "rust")["candidate"])

    def test_rust_missing_components_or_companion_refuse_without_execution(self):
        root = self.rust()
        (root / "bin/clippy-driver").unlink()
        result = discovery.discover(self.ctx, "rust")
        self.assertIsNone(result["candidate"])
        self.assertEqual(result["observed"][0]["status"], "refused")
        self.ctx.run.assert_not_called()
        self.file(root / "bin/clippy-driver")
        (root / "lib/rustlib/components").write_text("rustc\ncargo\n")
        self.ctx.__dict__.pop("_tool_discovery_cache", None)
        self.assertIsNone(discovery.discover(self.ctx, "rust")["candidate"])
        self.ctx.run.assert_not_called()

    def test_rust_persisted_companion_launcher_std_and_homes_are_exact(self):
        root = self.rust()
        candidate = discovery.discover(self.ctx, "rust")["candidate"]
        for key in ("cargo", "rustfmt", "cargo-fmt", "clippy-driver", "cargo-clippy", "rustup", "cargo_launcher", "components", "rust-std"):
            item = copy.deepcopy(candidate)
            item["companions"][key]["sha256"] = "0" * 64
            with self.subTest(companion=key), self.assertRaises(SetupError):
                discovery.validate(self.ctx, "rust", item)
        for field, value in (("CARGO_HOME", str(self.base / "other-cargo")), ("RUSTUP_HOME", str(self.base / "other-rustup")), ("RUSTUP_TOOLCHAIN", "nightly")):
            item = copy.deepcopy(candidate)
            item["environment"][field] = value
            with self.subTest(field=field), self.assertRaises((SetupError, OSError)):
                discovery.validate(self.ctx, "rust", item)
        self.file(root / "lib/rustlib" / self.target / "lib/libstd-fixture.rlib", b"!<arch>\nchanged std")
        with self.assertRaises(SetupError):
            discovery.validate(self.ctx, "rust", candidate)
        self.ctx.run.assert_called_once()

    def test_rust_fake_cargo_launcher_does_not_execute_compiler(self):
        self.rust()
        launcher = Path(self.ctx.host_env["CARGO_HOME"]) / "bin/cargo"
        launcher.unlink()
        self.file(launcher, elf() + b"not rustup")
        result = discovery.discover(self.ctx, "rust")
        self.assertIsNone(result["candidate"])
        self.assertIn("Cargo launcher", result["observed"][0]["reason"])
        self.ctx.run.assert_not_called()

    def test_validation_does_not_spawn_or_write(self):
        path = self.file(self.bin / "uv")
        self.replies[str(path)] = "uv 0.13.8"
        candidate = discovery.discover(self.ctx, "uv")["candidate"]
        with patch("subprocess.Popen", side_effect=AssertionError("spawn forbidden")), \
                patch("subprocess.run", side_effect=AssertionError("spawn forbidden")), \
                patch.object(Path, "write_bytes", side_effect=AssertionError("write forbidden")), \
                patch.object(Path, "write_text", side_effect=AssertionError("write forbidden")):
            self.assertEqual(discovery.validate(self.ctx, "uv", candidate), path)
        self.ctx.run.assert_called_once()

    @unittest.skipIf(os.name == "nt", "POSIX symlink fixture")
    def test_rust_companion_cannot_escape_installed_root_through_symlink(self):
        root = self.rust()
        external = self.file(self.base / "other/clippy-driver")
        companion = root / "bin/clippy-driver"
        companion.unlink()
        companion.symlink_to(external)
        result = discovery.discover(self.ctx, "rust")
        self.assertIsNone(result["candidate"])
        self.assertIn("escaped", result["observed"][0]["reason"])
        self.ctx.run.assert_not_called()

    def test_other_git_source_trees_are_not_native_tool_installations(self):
        checkout = self.base / "unconfigured-checkout"
        (checkout / ".git").mkdir(parents=True)
        path = self.file(checkout / "bin/uv")
        self.ctx.host_env["PATH"] = str(path.parent)
        result = discovery.discover(self.ctx, "uv")
        self.assertIsNone(result["candidate"])
        self.assertIn("Source-tree", result["observed"][0]["reason"])
        self.ctx.run.assert_not_called()


if __name__ == "__main__":
    unittest.main()
