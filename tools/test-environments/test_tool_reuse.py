"""Tool-reference adoption boundaries; isolated files, no installers or network."""
from contextlib import ExitStack
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import environment_core as core
import tool_discovery
import environment_tools as tools


@unittest.skipIf(os.name == "nt", "POSIX isolated custody fixture; no Windows ACL emulation")
class ToolReuse(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory(prefix="critx-tool-reuse-")
        self.addCleanup(self.temporary.cleanup)
        self.base = Path(self.temporary.name).resolve()
        self.ctx = core.Context(core.default_profile(str(self.base / "private")), HERE / "setup.py")
        self.external = self.base / "external tools"
        self.external.mkdir(mode=0o700)
        (self.external / "config").write_text("existing manager configuration\n")
        (self.external / "cache").mkdir(mode=0o700)
        (self.external / "cache/keep").write_bytes(b"existing cache")
        self.stack = ExitStack()
        self.addCleanup(self.stack.close)
        self.run = self.stack.enter_context(patch.object(self.ctx, "run", side_effect=AssertionError("unexpected execution")))
        self.change = self.stack.enter_context(patch.object(self.ctx, "change", side_effect=AssertionError("unexpected installer")))
        self.native_discover = tool_discovery.discover
        self.discover = self.stack.enter_context(patch.object(tool_discovery, "discover", return_value=self.result(None)))
        self.actions = {step.key: step for step in tools.steps(self.ctx)}

    def executable(self, path):
        core.private_directory(path.parent)
        shutil.copyfile(Path(sys.executable).resolve(), path)
        path.chmod(0o700)
        return path

    def candidate(self, name):
        path = self.executable(self.external / name)
        return {"path": str(path), "sha256": core.sha256(path),
                "version": tools.catalog(self.ctx)["versions"][name], "platform": core.platform_key(),
                "source": "isolated existing installation", "launch_dir": str(self.external),
                "environment": {}, "companions": {}}

    def rust_candidate(self):
        catalog = tools.catalog(self.ctx)
        target = catalog["platforms"][core.platform_key()]["target"]
        selector = "stable-" + target
        cargo = self.external / "original cargo"
        rustup = self.external / "original rustup"
        root = rustup / "toolchains" / selector
        rustc = self.executable(root / "bin/rustc")
        companions = {}
        for name in ("cargo", "rustfmt", "cargo-fmt", "clippy-driver", "cargo-clippy"):
            path = self.executable(root / "bin" / name)
            companions[name] = {"path": str(path), "sha256": core.sha256(path)}
        manager = self.executable(cargo / "bin/rustup")
        launcher = cargo / "bin/cargo"
        os.link(manager, launcher)
        companions["rustup"] = {"path": str(manager), "sha256": core.sha256(manager)}
        companions["cargo_launcher"] = {"path": str(launcher), "sha256": core.sha256(launcher)}
        components = root / "lib/rustlib/components"
        components.parent.mkdir(parents=True, mode=0o700)
        components.write_text("\n".join(("rustc", "cargo", "rust-std-" + target, "rustfmt-preview", "clippy-preview")) + "\n")
        std = root / "lib/rustlib" / target / "lib/libstd-fixture.rlib"
        std.parent.mkdir(parents=True, mode=0o700)
        std.write_bytes(b"!<arch>\nfixture")
        for name, path in (("components", components), ("rust-std", std)):
            companions[name] = {"path": str(path), "sha256": core.sha256(path)}
        return {"path": str(rustc), "sha256": core.sha256(rustc), "version": catalog["versions"]["rust"],
                "platform": core.platform_key(), "source": "isolated existing rustup toolchain",
                "launch_dir": str(cargo / "bin"),
                "environment": {"CARGO_HOME": str(cargo), "RUSTUP_HOME": str(rustup), "RUSTUP_TOOLCHAIN": selector},
                "companions": companions}

    def result(self, candidate, observed=None):
        return {"candidate": candidate, "observed": observed or [], "bounded": {"max_candidates": 24}}

    def snapshot(self):
        return {str(path.relative_to(self.external)): (path.read_bytes(), path.stat().st_mode)
                for path in self.external.rglob("*") if path.is_file()}

    def offer(self, name, candidate):
        self.discover.return_value = self.result(candidate)
        return self.actions[name].probe(self.ctx)

    def adopt(self, name, candidate):
        self.offer(name, candidate)
        self.ctx.approved = True
        self.actions[name].apply(self.ctx)
        self.ctx.approved = False

    def legacy(self, name="node"):
        path = self.executable(self.ctx.root / "bin" / name)
        record = {"path": str(path), "version": tools.catalog(self.ctx)["versions"][name],
                  "sha256": core.sha256(path), "source": {"vendor": "original managed provenance"}}
        core.write_private_file(self.ctx.root / "tool-bindings.json", json.dumps({"format": "critx.setup-tool-bindings/1", "tools": {name: record}}))
        return path, record

    def test_probe_and_unapproved_adoption_do_not_write_or_execute(self):
        for name in ("uv", "python", "rust", "nextest", "node"):
            with self.subTest(name=name):
                candidate = self.rust_candidate() if name == "rust" else self.candidate(name)
                before = self.snapshot()
                outcome = self.offer(name, candidate)
                self.assertEqual(outcome.status, "available")
                self.assertIn(candidate["path"], outcome.proposal)
                self.assertIn("private reference only", outcome.proposal)
                self.assertIsNone(tools.selected(self.ctx, name))
                self.assertIsNone(tools.selection(self.ctx, name))
                with self.assertRaises(core.SetupError):
                    self.actions[name].apply(self.ctx)
                self.assertFalse(self.ctx.root.exists())
                self.assertEqual(before, self.snapshot())
        self.run.assert_not_called()
        self.change.assert_not_called()

    def test_approved_adoption_writes_only_private_versioned_reference(self):
        candidate = self.candidate("node")
        before = self.snapshot()
        self.adopt("node", candidate)
        record = core.strict_json((self.ctx.root / "tool-bindings.json").read_bytes())
        self.assertEqual(record, {"format": "critx.setup-tool-bindings/2", "tools": {"node": {"origin": "external", "reference": candidate}}})
        self.assertEqual(tools.selection(self.ctx, "node"), candidate)
        self.assertEqual(tools.selected(self.ctx, "node"), Path(candidate["path"]))
        self.assertEqual(self.actions["node"].probe(self.ctx).status, "ready")
        self.assertEqual(list(self.ctx.root.iterdir()), [self.ctx.root / "tool-bindings.json"])
        self.assertEqual(before, self.snapshot())
        self.assertEqual((self.ctx.root / "tool-bindings.json").stat().st_mode & 0o777, 0o600)
        self.run.assert_not_called()
        self.change.assert_not_called()

    def test_candidate_drift_refuses_without_installing_or_binding(self):
        candidate = self.candidate("uv")
        self.offer("uv", candidate)
        with Path(candidate["path"]).open("ab") as stream:
            stream.write(b"changed after approval prompt")
        self.ctx.approved = True
        with patch.object(tools, "install_asset") as install, self.assertRaises(core.SetupError):
            self.actions["uv"].apply(self.ctx)
        install.assert_not_called()
        self.assertFalse(self.ctx.root.exists())
        self.discover.assert_called_once_with(self.ctx, "uv")

    def test_mutating_report_candidate_cannot_change_approved_reference(self):
        candidate = self.candidate("node")
        outcome = self.offer("node", candidate)
        outcome.metrics["candidate"]["path"] = str(self.external / "different")
        outcome.metrics["discovery"]["candidate"]["version"] = "0.0.0"
        self.ctx.approved = True
        self.actions["node"].apply(self.ctx)
        self.assertEqual(tools.selection(self.ctx, "node"), candidate)

    def test_admitted_drift_is_not_replaced_by_new_discovery(self):
        candidate = self.candidate("node")
        self.adopt("node", candidate)
        binding = (self.ctx.root / "tool-bindings.json").read_bytes()
        with Path(candidate["path"]).open("ab") as stream:
            stream.write(b"changed after admission")
        self.discover.reset_mock()
        self.ctx.approved = True
        with patch.object(tools, "install_asset") as install:
            for operation in (self.actions["node"].probe, self.actions["node"].apply):
                with self.assertRaises(core.SetupError):
                    operation(self.ctx)
        install.assert_not_called()
        self.discover.assert_not_called()
        self.assertEqual((self.ctx.root / "tool-bindings.json").read_bytes(), binding)

    def test_absence_and_version_mismatch_use_only_approved_asset_installer(self):
        for name, filename in (("uv", "uv"), ("nextest", "cargo-nextest"), ("node", "node")):
            for status in ("absent", "mismatch"):
                with self.subTest(name=name, status=status):
                    self.ctx._tool_reuse = {}
                    observed = [] if status == "absent" else [{"path": str(self.external / name), "status": "mismatch", "version": "0.0.1"}]
                    self.discover.return_value = self.result(None, observed)
                    with patch.object(tools, "install_asset") as install:
                        self.ctx.approved = False
                        outcome = self.actions[name].probe(self.ctx)
                        self.assertEqual(outcome.status, "missing")
                        self.assertEqual(outcome.metrics["discovery"]["observed"], observed)
                        with self.assertRaises(core.SetupError):
                            self.actions[name].apply(self.ctx)
                        install.assert_not_called()
                        self.ctx.approved = True
                        self.actions[name].apply(self.ctx)
                        install.assert_called_once_with(self.ctx, name, filename)
        self.assertFalse(self.ctx.root.exists())

    def test_absent_python_and_rust_use_their_original_installers_after_approval(self):
        for name, installer in (("python", "install_python"), ("rust", "install_rust")):
            with self.subTest(name=name), patch.object(tools, installer) as install:
                self.ctx.approved = False
                self.assertEqual(self.actions[name].probe(self.ctx).status, "missing")
                with self.assertRaises(core.SetupError):
                    self.actions[name].apply(self.ctx)
                install.assert_not_called()
                self.ctx.approved = True
                self.actions[name].apply(self.ctx)
                install.assert_called_once_with(self.ctx)

    def test_managed_only_skips_discovery_and_uses_private_installer(self):
        self.ctx.managed_only = True
        self.discover.return_value = self.result(self.candidate("node"))
        self.assertEqual(self.actions["node"].probe(self.ctx).status, "missing")
        self.ctx.approved = True
        with patch.object(tools, "install_asset") as install:
            self.actions["node"].apply(self.ctx)
        install.assert_called_once_with(self.ctx, "node", "node")
        self.discover.assert_not_called()

    def test_managed_only_refuses_any_external_bound_root_without_replacement(self):
        self.adopt("node", self.candidate("node"))
        binding = (self.ctx.root / "tool-bindings.json").read_bytes()
        self.ctx.managed_only = True
        self.ctx.approved = True
        with patch.object(tools, "install_asset") as install:
            for operation in (lambda c: tools.selected(c, "uv"), self.actions["node"].probe, self.actions["node"].apply):
                with self.assertRaisesRegex(core.SetupError, "separate private root"):
                    operation(self.ctx)
        install.assert_not_called()
        self.assertEqual((self.ctx.root / "tool-bindings.json").read_bytes(), binding)

    def test_native_discovery_and_probing_preserve_external_files(self):
        candidate = self.candidate("node")
        before = self.snapshot()
        self.discover.side_effect = self.native_discover
        self.run.side_effect = lambda argv, **kwargs: subprocess.CompletedProcess(argv, 0, "v24.22.1\n", "")
        with patch.object(tool_discovery, "_locations", return_value=iter([(Path(candidate["path"]), "isolated installed command")])):
            outcome = self.actions["node"].probe(self.ctx)
        self.assertEqual(outcome.status, "available")
        self.assertFalse(self.ctx.root.exists())
        self.assertEqual(before, self.snapshot())
        self.change.assert_not_called()
        self.run.assert_called_once()

    def test_existing_managed_tool_is_preferred_over_external_discovery(self):
        path, _ = self.legacy()
        self.discover.return_value = self.result(self.candidate("node"))
        self.run.side_effect = lambda argv, **kwargs: subprocess.CompletedProcess(argv, 0, "v24.22.1\n", "")
        outcome = self.actions["node"].probe(self.ctx)
        self.assertEqual(outcome.status, "ready")
        self.assertEqual(outcome.metrics["path"], str(path))
        self.discover.assert_not_called()

    def test_wrong_managed_version_is_blocked_not_replaced_by_discovery(self):
        self.legacy()
        self.discover.return_value = self.result(self.candidate("node"))
        self.run.side_effect = lambda argv, **kwargs: subprocess.CompletedProcess(argv, 0, "v0.0.1\n", "")
        self.assertEqual(self.actions["node"].probe(self.ctx).status, "blocked")
        self.discover.assert_not_called()

    def test_managed_rustup_without_a_compiler_still_offers_existing_rust(self):
        manager, _ = self.legacy("rustup")
        candidate = self.rust_candidate()
        before = self.snapshot()
        self.discover.return_value = self.result(candidate)
        self.run.side_effect = lambda argv, **kwargs: subprocess.CompletedProcess(argv, 1, "", "not installed")
        outcome = self.actions["rust"].probe(self.ctx)
        self.assertEqual(outcome.status, "available")
        self.run.assert_called_once_with([str(manager), "which", "--toolchain", candidate["version"], "rustc"])
        self.ctx.approved = True
        self.actions["rust"].apply(self.ctx)
        self.assertEqual(tools.selection(self.ctx, "rust"), candidate)
        self.assertEqual(tools.selected(self.ctx, "rustup"), manager)
        self.assertEqual(before, self.snapshot())
        self.change.assert_not_called()

    def test_legacy_managed_binding_cannot_escape_the_private_root(self):
        _, record = self.legacy()
        outside = self.executable(self.external / "outside")
        record["path"] = str(outside)
        record["sha256"] = core.sha256(outside)
        core.write_private_file(self.ctx.root / "tool-bindings.json",
                                json.dumps({"format": "critx.setup-tool-bindings/1", "tools": {"node": record}}),
                                replace=True)
        with self.assertRaises(core.SetupError):
            tools.selected(self.ctx, "node")
        self.discover.assert_not_called()
        self.run.assert_not_called()

    def test_legacy_binding_remains_managed_and_is_not_migrated_by_reading(self):
        path, original = self.legacy()
        before = (self.ctx.root / "tool-bindings.json").read_bytes()
        self.assertEqual(tools.selected(self.ctx, "node"), path)
        self.assertIsNone(tools.selection(self.ctx, "node"))
        self.assertEqual(tools.bindings(self.ctx)["node"], dict(original, origin="managed"))
        self.assertEqual((self.ctx.root / "tool-bindings.json").read_bytes(), before)
        self.discover.assert_not_called()

    def test_approved_write_upgrades_legacy_record_without_reinterpreting_it(self):
        path, original = self.legacy()
        self.adopt("uv", self.candidate("uv"))
        record = core.strict_json((self.ctx.root / "tool-bindings.json").read_bytes())
        self.assertEqual(record["format"], "critx.setup-tool-bindings/2")
        self.assertEqual(record["tools"]["node"], dict(original, origin="managed"))
        self.assertEqual(tools.selected(self.ctx, "node"), path)
        self.assertIsNone(tools.selection(self.ctx, "node"))

    def test_changed_legacy_binding_refuses_before_discovery_or_execution(self):
        path, _ = self.legacy()
        with path.open("ab") as stream:
            stream.write(b"drift")
        self.ctx.approved = True
        with patch.object(tools, "install_asset") as install:
            for operation in (self.actions["node"].probe, self.actions["node"].apply):
                with self.assertRaises(core.SetupError):
                    operation(self.ctx)
        install.assert_not_called()
        self.discover.assert_not_called()
        self.run.assert_not_called()

    def test_legacy_link_replacement_is_refused_even_when_bytes_match(self):
        path, _ = self.legacy()
        target = self.executable(self.external / "same bytes")
        path.unlink()
        path.symlink_to(target)
        with self.assertRaises(core.SetupError):
            tools.selected(self.ctx, "node")
        self.run.assert_not_called()

    def test_existing_rust_bundle_preserves_homes_selector_and_cache(self):
        candidate = self.rust_candidate()
        before = self.snapshot()
        private_env = dict(self.ctx.env)
        self.adopt("rust", candidate)
        self.assertEqual(tools.selection(self.ctx, "rust"), candidate)
        self.assertEqual(self.actions["rust"].probe(self.ctx).status, "ready")
        self.assertEqual(self.ctx.env, private_env)
        self.assertEqual(before, self.snapshot())
        self.ctx.approved = True
        with self.assertRaises(core.SetupError):
            tools.install_rust(self.ctx)
        self.assertEqual(before, self.snapshot())
        self.assertFalse((self.ctx.root / "rustup").exists())
        self.change.assert_not_called()
        self.run.assert_not_called()

    def test_rust_companion_drift_refuses_cached_adoption(self):
        candidate = self.rust_candidate()
        self.offer("rust", candidate)
        with Path(candidate["companions"]["cargo"]["path"]).open("ab") as stream:
            stream.write(b"changed companion")
        self.ctx.approved = True
        with patch.object(tools, "install_rust") as install, self.assertRaises(core.SetupError):
            self.actions["rust"].apply(self.ctx)
        install.assert_not_called()
        self.assertFalse(self.ctx.root.exists())

    def test_external_uv_installs_only_private_python_and_emits_mixed_v2_launcher(self):
        candidate = self.candidate("uv")
        self.adopt("uv", candidate)
        before = self.snapshot()
        python = self.ctx.root / "python/distribution/bin/python3"
        def install(argv, **kwargs):
            self.assertTrue(self.ctx.approved)
            self.assertEqual(argv, [candidate["path"], "python", "install", "3.14.0", "--no-bin"])
            self.assertEqual(self.ctx.env["UV_PYTHON_INSTALL_DIR"], str(self.ctx.root / "python"))
            self.assertEqual(self.ctx.env["UV_CACHE_DIR"], str(self.ctx.root / "cache/uv"))
            self.assertEqual(kwargs["env"], {"UV_PYTHON_DOWNLOADS": "manual", "UV_NO_CONFIG": "1"})
            self.executable(python)
        def probe(argv, **kwargs):
            if argv == [candidate["path"], "python", "find", "--managed-python", "--offline", "3.14.0"]:
                return subprocess.CompletedProcess(argv, 0, str(python) + "\n", "")
            self.assertEqual(argv, [str(python), "--version"])
            return subprocess.CompletedProcess(argv, 0, "Python 3.14.0\n", "")
        self.change.side_effect = install
        self.run.side_effect = probe
        self.discover.return_value = self.result(None, [{"path": str(self.external / "python3"), "source": "fixture", "status": "mismatch", "version": "3.13.0", "expected_version": "3.14.0"}])
        self.assertEqual(self.actions["python"].probe(self.ctx).status, "missing")
        self.change.assert_not_called()
        self.ctx.approved = True
        self.actions["python"].apply(self.ctx)
        fields = (self.ctx.root / "launcher.tsv").read_text().rstrip("\n").split("\t")
        self.assertEqual(fields, ["critx.setup-launcher/2", core.platform_key(), candidate["sha256"], core.sha256(python), candidate["path"], str(python)])
        self.assertEqual(tools.launcher_record(self.ctx), {"uv": Path(candidate["path"]), "python": python})
        self.assertEqual(tools.selected(self.ctx, "python"), python)
        self.assertIsNone(tools.selection(self.ctx, "python"))
        self.assertEqual(tools.bindings(self.ctx)["python"]["origin"], "managed")
        self.assertEqual(before, self.snapshot())
        self.change.assert_called_once()
        self.run.reset_mock()
        with python.open("ab") as stream:
            stream.write(b"changed interpreter")
        with self.assertRaises(core.SetupError):
            tools.launcher_record(self.ctx)
        self.run.assert_not_called()

    def test_external_python_and_private_uv_can_share_v2_launcher(self):
        uv, _ = self.legacy("uv")
        python = self.candidate("python")
        self.adopt("python", python)
        self.ctx.approved = True
        tools.write_launcher(self.ctx, uv, Path(python["path"]))
        self.assertTrue((self.ctx.root / "launcher.tsv").read_text().startswith("critx.setup-launcher/2\t"))
        self.assertEqual(tools.launcher_record(self.ctx), {"uv": uv, "python": Path(python["path"])})

    def test_all_private_launcher_keeps_v1_archive_and_confined_path_semantics(self):
        uv = self.executable(self.ctx.root / "bin/uv")
        python = self.executable(self.ctx.root / "python/distribution/bin/python3")
        with self.assertRaises(core.SetupError):
            tools.write_launcher(self.ctx, uv, python)
        self.assertFalse((self.ctx.root / "launcher.tsv").exists())
        self.ctx.approved = True
        tools.write_launcher(self.ctx, uv, python)
        fields = (self.ctx.root / "launcher.tsv").read_text().rstrip("\n").split("\t")
        self.assertEqual(fields, ["critx.setup-launcher/1", core.platform_key(), core.sha256(uv), tools.catalog(self.ctx)["platforms"][core.platform_key()]["uv"]["sha256"], core.sha256(python), "python/distribution/bin/python3"])
        self.assertEqual(tools.launcher_record(self.ctx), {"uv": uv, "python": python})
        before = (self.ctx.root / "launcher.tsv").read_bytes()
        with uv.open("ab") as stream:
            stream.write(b"changed uv")
        with self.assertRaises(core.SetupError):
            tools.launcher_record(self.ctx)
        with self.assertRaises(core.SetupError):
            tools.write_launcher(self.ctx, uv, python)
        self.assertEqual((self.ctx.root / "launcher.tsv").read_bytes(), before)

    def test_v2_launcher_cannot_redirect_to_an_unadmitted_external_path(self):
        uv = self.candidate("uv")
        self.adopt("uv", uv)
        python = self.executable(self.ctx.root / "python/python3")
        self.ctx.approved = True
        tools.write_launcher(self.ctx, Path(uv["path"]), python)
        replacement = self.executable(self.external / "unadmitted-python")
        fields = ["critx.setup-launcher/2", core.platform_key(), uv["sha256"], core.sha256(replacement), uv["path"], str(replacement)]
        core.write_private_file(self.ctx.root / "launcher.tsv", "\t".join(fields) + "\n", replace=True)
        with self.assertRaises(core.SetupError):
            tools.launcher_record(self.ctx)
        self.run.assert_not_called()

    def test_existing_launcher_is_never_silently_replaced(self):
        uv = self.candidate("uv")
        self.adopt("uv", uv)
        python = self.executable(self.ctx.root / "python/first")
        second = self.executable(self.ctx.root / "python/second")
        self.ctx.approved = True
        tools.write_launcher(self.ctx, Path(uv["path"]), python)
        before = (self.ctx.root / "launcher.tsv").read_bytes()
        with self.assertRaises(core.SetupError):
            tools.write_launcher(self.ctx, Path(uv["path"]), second)
        self.assertEqual((self.ctx.root / "launcher.tsv").read_bytes(), before)


if __name__ == "__main__":
    unittest.main()
