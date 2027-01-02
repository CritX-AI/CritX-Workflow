"""Offline controller tests. No validation tools, SSH, or containers are started."""
import base64
import contextlib
import hashlib
import io
import json
import os
from pathlib import Path
import re
import runpy
import shlex
import shutil
import subprocess
import sys
import tarfile
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import Mock, patch

C = runpy.run_path(str(Path(__file__).with_name("orchestrate-x64-campaign.py")))
OBSERVED = dict(required=True, criterion="test-member", outcome="pass", reason="observed_pass")
IGNORED = dict(required=True, criterion="test-member", outcome="unknown", reason="ignored")
GUARD_API = dict(validate_admission=lambda row, **kw: row,
                 completion_path=lambda p: p.with_name(p.name + ".completion.json"),
                 validate_completion=lambda row, *a: row)


def examination(*rows):
    return dict(format="critx.examination/1", obligations=list(rows))


def rejected_examinations():
    yield "no observed pass", examination(IGNORED, dict(OBSERVED, required=False), dict(OBSERVED, criterion="output"))
    yield "no ignored test", examination(OBSERVED, dict(IGNORED, required=False))
    yield "other criterion", examination(OBSERVED, IGNORED, dict(IGNORED, criterion="environment"))
    for reason in ("skipped", "filtered_out", "missing_result", "undiscovered_result"):
        yield reason, examination(OBSERVED, IGNORED, dict(IGNORED, reason=reason))
    yield "failure", examination(OBSERVED, IGNORED, dict(IGNORED, outcome="fail", reason="observed_fail"))
    yield "wrong format", dict(examination(OBSERVED, IGNORED), format="other")
    yield "empty", examination()
    yield "invalid row", examination(OBSERVED, IGNORED, None)
    yield "missing required", examination(OBSERVED, IGNORED, dict(outcome="fail"))
    yield "integer required", examination(OBSERVED, IGNORED, dict(IGNORED, required=0))
    yield "integer required pass", examination(IGNORED, dict(OBSERVED, required=1))


def cert_result(code, exam):
    def run(command, *, stdout, **kwargs):
        stdout.write(json.dumps(exam).encode())
        return SimpleNamespace(returncode=code)
    return run


def guard_pair(folder, label, code=0, settled=True):
    admission = folder / (label + ".guard.json")
    completion = GUARD_API["completion_path"](admission)
    C["write_json"](admission, dict(state="admitted"))
    C["write_json"](completion, dict(quiescent=settled, wrapper_exit_code=code))
    return admission, completion


def payload(command):
    return base64.b64decode(re.search(r"b64decode\('([^']+)'\)", command)[1], validate=True).decode()


def posix_program(argv):
    return payload(shlex.split(argv[-1])[-1])


class Campaign(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name).resolve()
        self.cfg = C["read_config"]()

    def test_plans_match_catalog_without_starting_processes(self):
        for mode, seconds, count in (("preflight", 0, 0), ("rehearsal", 10, 6), ("release", 3600, 26)):
            out = io.StringIO()
            with contextlib.redirect_stdout(out), patch.object(subprocess, "run", side_effect=AssertionError):
                C["main"](["--dry-run", "--mode", mode, "--mac-host", "vm.local", "--mac-user", "runner"])
            plan = json.loads(out.getvalue())
            self.assertEqual(plan["controller"], "")
            self.assertEqual(len(plan["repositories"]), 6)
            self.assertEqual(plan["fuzz_seconds"], seconds)
            self.assertFalse(plan["fuzz_seconds_overridden"])
            self.assertIs(plan["force_runner_bootstrap"], False)
            self.assertEqual(len(plan["stages"]), 4)
            self.assertEqual(len(plan["stages"][C["LINUX"]]["gates"]), 19 if count else 0)
            for stage in plan["stages"].values():
                self.assertEqual(len(stage["suites"]), count)
        self.cfg["suites"]["portable"].remove("foundation")
        with self.assertRaises(ValueError):
            C["make_plan"](self.cfg, "release")

    def test_select_stage_and_suite_subsets(self):
        argv = ["--mode", "release", "--dry-run"]
        for options in ([], ["--stages", "linux-x64"], ["--keep-build-cache"],
                        ["--suites", "regen-node"], ["--stages", "container-x64,linux-x64", "--suites", "foundation"]):
            out = io.StringIO()
            with contextlib.redirect_stdout(out), patch.object(subprocess, "run", side_effect=AssertionError):
                C["main"](argv + options)
            plan = json.loads(out.getvalue())
            self.assertEqual(list(plan["stages"]), plan["selected_stages"])
            self.assertEqual(plan["incremental"], bool(options))
            self.assertFalse(plan["release_authorized"])
            self.assertEqual(plan["keep_build_cache"], "--keep-build-cache" in options)
            if "--stages" in options:
                self.assertEqual(set(plan["stages"]), set(options[1].split(",")))
            for name, stage in plan["stages"].items():
                self.assertEqual(list(stage["suites"]), plan["selected_suites"])
                self.assertEqual(stage["pending_suites"], plan["executed_suites"][name])
                if "--suites" in options:
                    self.assertEqual(list(stage["suites"]), [options[-1]])
                    self.assertEqual(stage["gates"], [])
        for flag, values in (("--stages", ("", "linux-x64,", "macos-arm64", "linux-x64,linux-x64")),
                             ("--suites", ("missing", " ,foundation", "foundation,foundation", ""))):
            for value in values:
                with self.subTest(value=value), self.assertRaisesRegex(ValueError, flag):
                    C["main"](argv + [flag, value])

    def test_stage_build_cache_and_disposable_attempts(self):
        work = self.root / "state/run/linux-x64"
        work.mkdir(parents=True)
        configure = C["configure_build"]
        with patch.dict(os.environ, CARGO_BUILD_BUILD_DIR="inherited"):
            self.assertEqual(configure(C["LINUX"], work, {}), [])
            self.assertNotIn("CARGO_BUILD_BUILD_DIR", os.environ)
            self.assertEqual(os.environ["CARGO_TARGET_DIR"], str(work / "build"))
            self.assertEqual(os.environ["CARGO_NET_OFFLINE"], "true")
            cache = self.root / "state/build-cache/container-x64"
            plan = dict(keep_build_cache=True, image_id="image")
            with patch.object(subprocess, "run") as call, patch.dict(configure.__globals__, digest=lambda p: "ok"):
                C["local_stage"](C["CONTAINER"], plan, work, "sha")
            self.assertTrue(cache.is_dir())
            self.assertIn(f"{cache}:/cache:rw", call.call_args.args[0])
            for name in (C["CONTAINER"], C["ARM_CONTAINER"]):
                self.assertEqual(C["build_path"](name, work, plan), Path("/cache"))
                # Stand in for the writable /cache mount on the test host.
                mount = self.root / "state/build-cache" / name
                with self.subTest(name=name), patch.dict(configure.__globals__, build_path=lambda *args: mount):
                    self.assertEqual(configure(name, work, plan), ["--scratch", str(mount)])
                    self.assertEqual(C["read_toml"](mount / ".cargo/config.toml")["build"]["build-dir"], "build-dir")

    def test_windows_workers_keep_scratch_in_build_cache(self):
        configure = C["configure_build"]
        windows = SimpleNamespace(name="nt", environ=os.environ)
        with patch.dict(os.environ), patch.dict(configure.__globals__, os=windows):
            for name in (C["WINDOWS"], C["ARM_WINDOWS"]):
                target = self.root / f"build-cache-{name}"
                with self.subTest(name=name):
                    self.assertEqual(configure(name, self.root / "job", dict(keep_build_cache=True)),
                                     ["--scratch", str(target)])
                    self.assertEqual(C["read_toml"](target / ".cargo/config.toml")["build"]["build-dir"], "build-dir")

    @unittest.skipIf(os.name == "nt", "POSIX runner scratch")
    def test_posix_cached_build_uses_temporary_scratch_outside_home(self):
        home = self.root / 'test "home"'
        work = home / "state/run/job"
        work.mkdir(parents=True)
        for name, target in ((C["LINUX"], home / "state/build-cache/linux-x64"),
                             (C["MAC"], work.parent / "build-cache-macos-arm64"),
                             (C["ARM_LINUX"], work.parent / "build-cache-linux-arm64")):
            build_dir = (target / "build-dir").resolve()
            for tmp, base in ((self.root, self.root), (home / "state", Path("/tmp").resolve())):
                with self.subTest(name=name, tmp=tmp), patch.dict(os.environ, HOME=str(home), TMPDIR=str(tmp)), \
                        patch.object(tempfile, "tempdir", None):
                    with contextlib.ExitStack() as stack:
                        flag, path = C["configure_build"](name, work, dict(keep_build_cache=True), stack)
                        scratch = Path(path).resolve()
                        self.assertEqual(flag, "--scratch")
                        self.assertEqual(scratch.parent, base)
                        self.assertFalse(scratch.is_relative_to(Path.home().resolve()))
                        self.assertEqual(os.environ["CARGO_NET_OFFLINE"], "true")
                        self.assertEqual(os.environ["CARGO_TARGET_DIR"], str(target))
                        self.assertEqual(os.environ["CARGO_BUILD_BUILD_DIR"], str(build_dir))
                        config = C["read_toml"](scratch / ".cargo/config.toml")
                        self.assertEqual(config["build"]["build-dir"], build_dir.as_posix())
                    self.assertFalse(scratch.exists())
                    self.assertTrue(build_dir.is_dir())

    @unittest.skipIf(os.name == "nt", "POSIX runner scratch")
    def test_posix_cached_build_refuses_fallback_inside_home(self):
        with patch.dict(os.environ, HOME="/tmp"), patch.object(tempfile, "gettempdir", return_value="/tmp"), \
                contextlib.ExitStack() as stack, self.assertRaisesRegex(ValueError, "outside home"):
            C["configure_build"](C["MAC"], self.root / "job", dict(keep_build_cache=True), stack)

    def test_explicit_fuzz_budget_is_recorded_even_when_equal_to_default(self):
        for mode, seconds in (("rehearsal", 10), ("release", 1)):
            out = io.StringIO()
            with contextlib.redirect_stdout(out):
                C["main"](["--dry-run", "--mode", mode, "--fuzz-seconds", str(seconds)])
            plan = json.loads(out.getvalue())
            self.assertEqual(plan["fuzz_seconds"], seconds)
            self.assertIs(plan["fuzz_seconds_overridden"], True)
            self.assertFalse(plan["release_authorized"])
        for mode, seconds in (("preflight", 1), ("release", 0), ("rehearsal", -1)):
            with self.subTest(mode=mode), self.assertRaisesRegex(ValueError, "--fuzz-seconds"):
                C["main"](["--dry-run", "--mode", mode, "--fuzz-seconds", str(seconds)])

    def test_controller_pin_is_optional_but_cachyos_is_required(self):
        args = SimpleNamespace(controller="", winboat_container=None, winboat_storage=str(self.root),
                               mac_host=None, identity=None)
        plan = C["make_plan"](self.cfg, "preflight")
        with patch.object(shutil, "which", return_value="/tools/found"), patch.dict(os.environ, clear=True), \
                patch.object(sys, "platform", "linux"), patch.object(os, "getuid", return_value=1000, create=True), \
                patch.object(C["platform"], "machine", return_value="x86_64"), \
                patch.object(C["platform"], "freedesktop_os_release", return_value={}) as release, \
                patch.object(C["platform"], "node", return_value="Lab.example.test") as node, \
                patch.object(subprocess, "run", side_effect=RuntimeError("doctor reached")):
            with self.assertRaisesRegex(ValueError, "expected CachyOS"):
                C["preflight"](args, self.cfg, plan, self.root)
            release.return_value = {"ID": "cachyos"}
            with self.assertRaisesRegex(RuntimeError, "doctor reached"):
                C["preflight"](args, self.cfg, plan, self.root)
            node.assert_not_called()
            self.cfg["controller"] = "other"
            with self.assertRaisesRegex(ValueError, "controller hostname"):
                C["preflight"](args, self.cfg, plan, self.root)
            os.environ["CRITX_CAMPAIGN_CONTROLLER"] = " lab "
            for pin in ("", "LAB"):
                args.controller = pin
                (self.root / "doctor.log").unlink()
                with self.assertRaisesRegex(RuntimeError, "doctor reached"):
                    C["preflight"](args, self.cfg, plan, self.root)
                os.environ["CRITX_CAMPAIGN_CONTROLLER"] = "other"
            self.assertNotIn("Lab.example.test", json.dumps(plan))

    def test_release_preflight_refuses_missing_tools_before_dispatch(self):
        plan = C["make_plan"](self.cfg, "release")
        with patch.object(subprocess, "run", side_effect=AssertionError), patch.dict(os.environ, clear=True):
            for missing in ("critx-workflow", "critx-runners", "codium", "lake", "lean", "cargo-kani",
                            "cargo-deny", "cargo-fuzz", "wasm-bindgen", "node", "chromium", "firefox"):
                with patch.object(shutil, "which", side_effect=lambda name: name != missing):
                    with self.assertRaisesRegex(ValueError, missing):
                        C["preflight"](None, self.cfg, plan, self.root)
            with patch.object(shutil, "which", return_value="/tools/found"):
                with self.assertRaisesRegex(ValueError, "PLAYWRIGHT_MODULE"):
                    C["preflight"](None, self.cfg, plan, self.root)
                module = self.root / "index.mjs"
                module.touch()
                os.environ["PLAYWRIGHT_MODULE"] = str(module)
                C["write_json"](self.root / "package.json", dict(name="playwright-core", version="1.0"))
                with self.assertRaisesRegex(ValueError, "1.62.1"):
                    C["preflight"](None, self.cfg, plan, self.root)
                C["write_json"](self.root / "package.json", dict(name="playwright-core", version="1.62.1"))
                self.assertEqual(C["release_tools"](), str(module))

    def write_jobs(self, foundation):
        jobs = foundation / "crates/critx-wire/proofs/results/jobs.tsv"
        jobs.parent.mkdir(parents=True)
        jobs.write_text("workspace\tstem\tfilter\twall_limit\tmemory_mib\n"
                        "wire\tdecode\tdecode_\t1800\t8192\n"
                        "wire\tencode-1\tencode_\t3600\t4096\n", encoding="utf-8")

    def test_wire_proofs_guard_each_stem_with_its_own_limits(self):
        foundation = self.root / "critx-foundation"
        self.write_jobs(foundation)
        output = self.root / "receipts"
        output.mkdir()
        guard = self.root / "guard.py"
        run = C["worker_runner"](C["LINUX"], guard, output, self.cfg)
        calls = []

        def guarded(script, receipt, command, cwd, stream, seconds, memory, *, allowed_codes):
            self.assertEqual(allowed_codes, (0,))
            calls.append((script, receipt, command, cwd, Path(stream.name), seconds, memory))
            return 0

        with patch.dict(run.__globals__, guarded=guarded):
            C["wire_proofs"](foundation, output, run)
        self.assertEqual(calls, [
            (guard, output / f"kani-wire-{stem}.guard.json",
             [sys.executable, "-B", "crates/critx-wire/proofs/run-kani.py", str(output / "kani-wire"), "--stem", stem],
             foundation, output / f"kani-wire-{stem}.log", seconds, memory)
            for stem, seconds, memory in (("decode", 1800, 8192), ("encode-1", 3600, 4096))])

    def test_wire_jobs_refuse_incomplete_or_invalid_selections(self):
        jobs = self.root / "jobs.tsv"
        header = "stem\twall_limit\tmemory_mib\n"
        valid = "decode\t1800\t8192\n"
        for data in ("stem\twall_limit\ndecode\t1800\n", header, header + "\t1800\t8192\n",
                     header + valid * 2, header + valid + "other\t3601\t8192\n", header + "bad\t1800\t0\n"):
            with self.subTest(data=data), self.assertRaises(ValueError):
                jobs.write_text(data, encoding="utf-8")
                C["wire_jobs"](jobs)

    def test_host_compat_requires_success_for_every_receipt(self):
        def run(label, cwd, command):
            if label == "host-theme-argent":
                argent = Path(cwd) / "themes/argent/generated"
                for variant, payload in payloads:
                    (argent / variant).mkdir(parents=True, exist_ok=True)
                    C["write_json"](argent / variant / "vscodium.json", payload)

        bad_cases = (
            (),
            (("dark", {"colors": {"editor.background": "#0d1219"}}),),
            (("dark", {"colors": {}}), ("light", {"colors": {"editor.background": "#f5f7fa"}})),
            (("dark", {"name": "no-colors"}), ("light", {"colors": {"editor.background": "#f5f7fa"}})),
        )
        for index, payloads in enumerate(bad_cases):
            src = self.root / f"src-{index}"
            out = self.root / f"out-{index}"
            out.mkdir(parents=True, exist_ok=True)
            with self.subTest(payloads=payloads), self.assertRaisesRegex(ValueError, "VSCodium"):
                C["host_compat"](src, out, run)

    def gate_plan(self):
        wf = self.root / "critx-workflow"
        (wf / "fuzz/corpus/reader").mkdir(parents=True)
        (wf / "fuzz/Cargo.toml").write_text("[dependencies]\ncritx-review='1'")
        (wf / "ci").mkdir()
        (wf / "ci/check_trace.py").touch()
        (wf / "assurance-case.json").touch()
        self.write_jobs(self.root / "critx-foundation")
        plan = C["make_plan"](self.cfg, "release")
        guard = C["HERE"].parents[1] / self.cfg["targets"][C["LINUX"]]["guard"]
        old = dict(plan, config=self.cfg, guard_sha256=C["digest"](guard))
        plan.update(reused_gates=[], repo_graph_impact=dict(changed_by_repo={r: [] for r in C["REPOS"]},
                    affected_packages=[], repo_packages={repo: [repo] for repo in C["RUST_REPOS"]}))
        return old, plan

    def test_gate_invalidation_by_sibling_package_path_and_fuzz_budget(self):
        old, plan = self.gate_plan()
        impact = plan["repo_graph_impact"]
        jobs = {"decode": (1800, 8192)}

        def reusable():
            return {key for group in C["gate_units"](self.root, self.cfg, plan, old, jobs) for key in group}

        initial = reusable()
        self.assertIn("gsn-completeness-critx-workflow", initial)
        for repo, path, packages, invalidated, preserved in (
                ("critx-foundation", "crates/critx-wire/src/lib.rs", ["critx-wire", "critx-protocol", "critx-workflow"],
                 {"kani-wire-decode", "kani-protocol", "miri-critx-wire", "fuzz", "add-bundle", "lean-build",
                  "clippy-critx-workflow", "cargo-deny-critx-workflow"}, "rustfmt-critx-workflow"),
                ("critx-foundation", "crates/critx-wire/proofs/test", [],
                 {"kani-wire-decode", "kani-protocol", "lean-conformance"}, "kani-regen-route"),
                ("ReGen", "proofs/lean/check.py", [], {"regen-cli", "lean-regen-agreement"}, "host-theme-argent"),
                ("ReGen", "extensions/regen-inspector/src/lib.rs", [], {"inspector"}, "manual"),
                ("ReGen", "Cargo.lock", ["regen-cli", "regen-formats"],
                 {"host-theme-argent", "regen-cli", "kani-regen-route", "fuzz"}, "inspector"),
                ("critx-workflow", "docs/manual", [], {"trace-critx-workflow", "gsn-completeness-critx-workflow",
                 "manual", "chromium-firefox", "rustfmt-critx-workflow"}, "fuzz"),
                ("critx-workflow", "glossary.json", [], {"manual", "chromium-firefox"}, "fuzz"),
                ("critx-workflow", "examples/projects/corpus/arg.json", [], {"manual", "chromium-firefox"}, "fuzz"),
                ("critx-workflow", "crates/critx-review/src/lib.rs", ["critx-review"], {"fuzz"}, "inspector"),
                ("critx-workflow", C["CATALOG"] + "cases/changed.toml", [],
                 {"host-compat-plugins-pi", "host-compat-plugins-omp"}, "host-theme-argent"),
                ("critx-integrations", "plugins/pi/adapter", [], {"host-compat-plugins-pi"}, "host-compat-plugins-omp"),
                ("critx-integrations", "themes/argent/config", [], {"host-theme-argent"}, "regen-cli")):
            with self.subTest(path=path):
                impact["changed_by_repo"][repo] = [path]
                impact["affected_packages"] = packages
                result = reusable()
                self.assertTrue(invalidated <= initial - result)
                self.assertIn(preserved, result)
                impact["changed_by_repo"][repo] = []
        impact["affected_packages"] = []
        plan["fuzz_seconds"] = 7
        self.assertEqual(initial - reusable(), {"fuzz"})

    def test_gate_recovery_requires_settled_pairs_complete_groups_and_outputs(self):
        old, plan = self.gate_plan()
        prev = self.root / "prev"
        base = prev / C["LINUX"] / "receipts"
        base.mkdir(parents=True)
        output = self.root / "receipts"

        def passed(label, code=0, settled=True):
            (base / (label + ".log")).touch()
            guard_pair(base, label, code, settled)

        for label in ("rustfmt-ReGen", "trace-index-critx-workflow", "kani-wire-decode", "add-bundle",
                      "manual", "regen-cli", "lean-regen-agreement", "lean-build", "lean-audit",
                      "lean-conformance", "lean-rust-agreement"):
            passed(label)
        passed("clippy-ReGen", code=1)
        passed("cargo-deny-ReGen", settled=False)
        (base / "kani-wire/log").mkdir(parents=True)
        (base / "kani-wire/log/decode.log").write_bytes(b"ok")
        (base / "kani-wire/log/decode.json").write_bytes(b"{}")
        (base / "cases.tsv").write_bytes(b"conformance")
        (base / "fuzz.log").touch()
        C["write_json"](base / "fuzz-reader.json", dict(target="reader", completed=True, seconds=3600, runs=42))
        for index in range(5):
            passed(f"fuzz-{index:032x}")
        with contextlib.redirect_stderr(io.StringIO()):
            C["recover_gates"](prev, self.root, output, self.cfg, plan, dict(old, mode="rehearsal"), GUARD_API, None)
            self.assertEqual(plan["reused_gates"], [])
            self.assertFalse(output.exists())
            C["recover_gates"](prev, self.root, output, self.cfg, plan, old, GUARD_API, None)
        self.assertEqual(set(plan["reused_gates"]), {"rustfmt-ReGen", "kani-wire-decode", "lean-regen-agreement",
                         "lean-build", "lean-audit", "lean-conformance", "lean-rust-agreement", "fuzz"})
        for key in ("cases.tsv", "kani-wire/log/decode.json", "fuzz-reader.json",
                    "rustfmt-ReGen.guard.json.completion.json"):
            self.assertEqual((output / key).read_bytes(), (base / key).read_bytes())
        for label in ("clippy-ReGen", "cargo-deny-ReGen", "trace-index-critx-workflow", "add-bundle",
                      "manual", "regen-cli"):
            self.assertFalse((output / (label + ".log")).exists())

    def test_release_commands_use_snapshot_proofs_and_inspector(self):
        src = self.root / "inputs"
        wf = src / C["WORKFLOW"]
        regen = src / "ReGen"
        foundation = src / "critx-foundation"
        self.write_jobs(foundation)
        output = self.root / "receipts"
        for repo in (wf, regen, foundation):
            (repo / "ci").mkdir(parents=True)
            (repo / "ci/check_trace.py").touch()
            (repo / "assurance-case.json").touch()
            (repo / "Cargo.toml").touch()
        (output / "workflow-combined").mkdir(parents=True)
        (output / "workflow-combined/junit.xml").touch()
        (wf / "fuzz/corpus/reader").mkdir(parents=True)
        fuzz = self.root / "fuzz/reader"
        fuzz.mkdir(parents=True)
        C["write_json"](fuzz / "result.json", dict(completed=True, runs=42, seconds=3600))
        commands = {}
        packages = self.root / "packages"
        reviewer = self.root / "reviewer"
        firefox = "regen-dev-inspector-firefox-2.2.0.zip"

        def run(label, cwd, command, **options):
            self.assertNotIn(label, commands)
            commands[label] = (cwd, command, options)
            if label == "lean-conformance":
                Path(command[-1]).write_bytes(b"cases")
            if label == "inspector-package":
                packages.mkdir()
                for name in ("critx.regen-2.2.0.vsix", "regen-dev-inspector-chromium-2.2.0.zip",
                             firefox, "regen-dev-inspector-firefox-2.2.0-source.zip"):
                    (packages / name).write_bytes(b"package")
            if label == "vscodium":
                (output / "vscodium.log").write_bytes(b"critx.regen\n")
            if label == "firefox-source":
                reviewer.mkdir()
                (reviewer / "build.py").touch()
                (reviewer / "SHA256SUMS").touch()
            if label == "firefox-rebuild":
                (reviewer / firefox).write_bytes(b"package")
            if label == "host-theme-argent":
                argent = Path(cwd) / "themes/argent/generated"
                for variant in ("dark", "light"):
                    (argent / variant).mkdir(parents=True, exist_ok=True)
                    C["write_json"](argent / variant / "vscodium.json", {"colors": {"editor.background": "#0d1219"}})

        with patch.object(subprocess, "run") as fuzz_run, patch.object(shutil, "which", return_value="/bin/cert"), \
                patch.dict(C["gates"].__globals__, release_tools=lambda: "/tools/index.mjs"):
            C["gates"](src, output, self.cfg, C["make_plan"](self.cfg, "release", fuzz_seconds=7), run)
            fuzz_run.assert_called_once()
            fuzz_args = fuzz_run.call_args.args[0]
            self.assertIn("fuzz/run.py", fuzz_args)
            self.assertNotIn("--config", fuzz_args)
            self.assertEqual(fuzz_args[fuzz_args.index("--seconds") + 1], "7")
        for repo in (wf, regen, foundation):
            self.assertEqual(commands["trace-" + repo.name][0], repo)
            self.assertIn("case", commands["gsn-completeness-" + repo.name][1])
            self.assertEqual(commands["cargo-deny-" + repo.name][1][:5],
                             ["cargo", "deny", "--locked", "--offline", "check"])
        self.assertNotIn("--config", commands["clippy-" + wf.name][1])
        self.assertFalse((wf / ".cargo/config.toml").exists())
        self.assertIn(f"CRITX_CERT_BIN={Path('/bin/cert').resolve()}", commands["add-bundle"][1])
        self.assertIn("add_loop", commands["add-bundle"][1])
        self.assertTrue(commands["add-bundle"][2]["nonempty"])
        self.assertEqual([name for name in commands if name.startswith("kani-wire")],
                         ["kani-wire-decode", "kani-wire-encode-1"])
        self.assertEqual(commands["kani-regen-route"][1],
                         ["cargo", "kani", "-p", "regen-formats", "--harness", "route::formal"])
        self.assertIn("Audit.lean", commands["lean-audit"][1])
        self.assertIn("Conformance.lean", " ".join(commands["lean-conformance"][1]))
        self.assertEqual(commands["lean-rust-agreement"][1][-3:],
                         ["crates/critx-wire/proofs/agreement/Cargo.toml", "--", str(output / "cases.tsv")])
        self.assertEqual(commands["lean-regen-agreement"][1][-3:],
                         ["proofs/lean/check.py", "--regen", str(self.root / "build/release/regen")])
        self.assertEqual(commands["inspector-package"][0], regen)
        self.assertIn("extensions/regen-inspector/package.py", commands["inspector-package"][1])
        self.assertIn("extensions/regen-inspector/Cargo.toml", commands["inspector-test"][1])
        self.assertIn("extensions/regen-inspector/test/pairing.test.js", commands["vsix-pairing"][1])
        self.assertIn(str(packages / "critx.regen-2.2.0.vsix"), commands["vscodium-install"][1])
        for label in ("vscodium-install", "vscodium"):
            self.assertIn("--user-data-dir", commands[label][1])
            self.assertIn("--extensions-dir", commands[label][1])
        self.assertEqual(commands["firefox-checksums"][1], ["sha256sum", "--check", "SHA256SUMS"])
        self.assertEqual(commands["firefox-compare"][1], ["cmp", str(reviewer / firefox), str(packages / firefox)])
        units = ("plugins/agy", "plugins/claude-code", "plugins/codex", "plugins/herdr", "plugins/vibe",
                 "plugins/omp", "plugins/pi")
        catalog = str(wf / "crates/critx-runners/catalog/cases")
        compat = [sys.executable, "-B", "ci/compat"]
        checks = [(cwd, command) for cwd, command, _ in commands.values() if command[:3] == compat]
        self.assertEqual(checks, [
            (src / "critx-integrations", [*compat, unit, "--catalog", catalog, "--validate"]) for unit in units
        ])
        self.assertIn("themes/argent", commands["host-theme-argent"][1])
        self.assertIn("--browsers", commands["chromium-firefox"][1])
        plan = C["make_plan"](self.cfg, "release")
        (wf / "ci/cargo-siblings.toml").write_text("[patch.crates-io]")
        plan["reused_gates"] = ["inspector", "fuzz", *(s for s in commands if s != "kani-wire-encode-1")]
        commands.clear()
        with patch.object(subprocess, "run", side_effect=AssertionError), patch.object(shutil, "which", return_value="/bin/cert"):
            C["gates"](src, output, self.cfg, plan, run)
        self.assertEqual(list(commands), ["kani-wire-encode-1"])
        self.assertEqual((wf / ".cargo/config.toml").read_bytes(), (wf / "ci/cargo-siblings.toml").read_bytes())

    def test_arm_plan_and_both_aliases(self):
        out = io.StringIO()
        with contextlib.redirect_stdout(out), patch.object(subprocess, "run", side_effect=AssertionError):
            C["main"](["--dry-run", "--mode", "release", "--mac-host", "mac.local", "--mac-user", "runner",
                       "--windows-host-key-alias", "localhost", "--mac-host-key-alias", "enrolled.mac",
                       "--arm64-parallels", "--container-arm64", "--bootstrap-remote-runner", "--manage-winboat"])
        plan = json.loads(out.getvalue())
        stages = plan["stages"]
        self.assertEqual(len(stages), 7)
        self.assertEqual(len({s["triple"] for s in stages.values()}), 5)
        self.assertEqual(len({s["catalog_sha256"] for s in stages.values()}), 1)
        self.assertTrue(plan["manage_winboat"] and plan["bootstrap_remote_runner"])
        for name, alias in ((C["WINDOWS"], "localhost"), (C["MAC"], "enrolled.mac"),
                            (C["ARM_WINDOWS"], "enrolled.mac"), (C["ARM_LINUX"], "enrolled.mac")):
            self.assertEqual(len(stages[name]["suites"]), 26)
            argv = C["route"](plan["targets"][name], C["remote_code"](name), None)
            self.assertIn(f"HostKeyAlias={alias}", argv)
            self.assertIn("StrictHostKeyChecking=yes", argv)
            if name in C["GUESTS"]:
                code = posix_program(argv)
                compile(code, "<guest>", "exec")
                self.assertIn("/usr/local/bin/prlctl", code)
                self.assertIn("guests.json", code)
                self.assertIn("StrictHostKeyChecking=yes", code)
        for alias in ("", "a b", "a%h", "-o", "one\ntwo"):
            with self.assertRaises(ValueError):
                C["host_key_alias"](alias)
        with self.assertRaisesRegex(ValueError, "Mac host"):
            C["make_plan"](self.cfg, "release", parallels=True)

    def test_winboat_restores_only_owned_start_even_on_timeout(self):
        target = self.cfg["targets"][C["WINDOWS"]]
        for initial in (b"running", b"exited"):
            calls = []
            def capture(argv, **kwargs):
                calls.append(argv[1])
                return initial
            with patch.dict(C["winboat"].__wrapped__.__globals__, capture=capture,
                            ready=lambda cmd: self.fail("SSH timeout")):
                with self.assertRaisesRegex(AssertionError, "SSH timeout"):
                    with C["winboat"](target, None, True):
                        self.fail("guest was not admitted")
                with C["winboat"](target, None, False):
                    pass
            self.assertEqual(calls, ["inspect", "start", "stop"] if initial == b"exited" else ["inspect"])

    def test_parallels_restores_suspended_guests_after_partial_failure(self):
        targets = self.cfg["targets"]
        calls = []
        def state(mac, identity, guest, action, known_hosts):
            self.assertEqual((identity, known_hosts), ("mac.key", "mac.hosts"))
            calls.append((guest, action))
            return "suspended" if guest == "linux" else "running"
        with patch.dict(C["parallels"].__wrapped__.__globals__, vm_state=state, ready=lambda cmd: None, route=lambda *a: a):
            with self.assertRaisesRegex(ValueError, "dispatch"):
                with C["parallels"](targets, "mac.key", True, "mac.hosts"):
                    raise ValueError("dispatch")
        self.assertEqual(calls, [("linux", "status"), ("linux", "resume"), ("windows", "status"),
                                 ("linux", "suspend")])

    def test_vm_state_resolves_a_string_registration_on_the_mac(self):
        mac = dict(self.cfg["targets"][C["MAC"]], host="mac.test", user="runner")
        path = self.root / ".local/share/critx-test/guests.json"
        path.parent.mkdir(parents=True)
        C["write_json"](path, {"guests": {"linux": "Test VM"}})

        def capture(argv, **kwargs):
            self.assertIn("mac.key", argv)
            self.assertIn("UserKnownHostsFile=mac.hosts", argv)
            output = io.StringIO()
            with contextlib.redirect_stdout(output):
                exec(posix_program(argv), {})
            return output.getvalue().encode()

        with patch.object(sys, "platform", "darwin"), patch.object(Path, "home", return_value=self.root), \
                patch.object(os, "getuid", return_value=1000, create=True), \
                patch.object(subprocess, "check_output", return_value="VM is suspended.") as prlctl, \
                patch.dict(C["vm_state"].__globals__, capture=capture):
            self.assertEqual(C["vm_state"](mac, "mac.key", "linux", "status", "mac.hosts"), "suspended")
            self.assertEqual(prlctl.call_args.args[0], ["/usr/local/bin/prlctl", "status", "Test VM"])

    def guest_route(self, name, row, program, *, changes=None):
        mac = dict(self.cfg["targets"][C["MAC"]], host="mac.test", user="runner")
        target = dict(self.cfg["targets"][name], via=mac)
        command = C["route"](target, program, "mac.key", "mac.hosts")
        return self.dispatch_guest(name, row, command, changes)

    def dispatch_guest(self, name, row, command, changes=None):
        guest = self.cfg["targets"][name]["guest"]
        path = self.root / ".local/share/critx-test/guests.json"
        path.parent.mkdir(parents=True, exist_ok=True)
        C["write_json"](path, {guest: row})
        self.assertIn("mac.key", command)
        self.assertIn("UserKnownHostsFile=mac.hosts", command)
        info = {"State": "running", "BIOS type": "efi-arm64", "GuestTools": {"state": "installed"},
                "Host Shared Folders": {"enabled": False}, "Shared Profile": {"enabled": False},
                "Host defined sharing": "Off", **(changes or {})}

        def show(argv, stdout, stdin, **kwargs):
            vm = row if isinstance(row, str) else row["uuid"]
            self.assertEqual(argv, ["/usr/local/bin/prlctl", "list", "-i", "-j", vm])
            self.assertEqual(stdin, subprocess.DEVNULL)
            stdout.write(json.dumps([info]).encode())

        with patch.object(sys, "platform", "darwin"), patch.object(Path, "home", return_value=self.root), \
                patch.object(os, "getuid", return_value=1000, create=True), \
                patch.object(subprocess, "run", side_effect=show) as probe, patch.object(os, "execvp") as execute:
            exec(posix_program(command), {})
            self.assertEqual(probe.call_count, int(not isinstance(row, dict) or "host" not in row))
            execute.assert_called_once()
            binary, argv = execute.call_args.args
            self.assertEqual(binary, argv[0])
            return argv

    def test_string_uuid_linux_uses_runuser_and_one_quoted_loader(self):
        vm = "aaaaaaaa-1111-2222-3333-444444444444"
        program = "import sys; sys.stdout.buffer.write(sys.stdin.buffer.read())"
        argv = self.guest_route(C["ARM_LINUX"], vm, program)
        self.assertEqual(argv[:-1], ["/usr/local/bin/prlctl", "exec", vm, "/usr/sbin/runuser", "-u", "critx-test",
                                    "--", "/usr/bin/python3", "-I", "-B", "-c"])
        args = shlex.split(" ".join(argv[3:]))
        self.assertEqual(args[:-1], argv[3:-1])
        with patch.object(os.path, "isfile", return_value=False), patch.object(os, "execvpe") as launch:
            exec(args[-1], {})
            binary, command, env = launch.call_args.args
            self.assertEqual(binary, "python3")
            self.assertEqual(command[:4], ["python3", "-I", "-B", "-c"])
            self.assertEqual(payload(command[-1]), program)
            self.assertEqual(env["HOME"], "/home/critx-test")
            self.assertTrue(env["PATH"].startswith(env["HOME"] + "/.local/share/critx-test-env/bin:"))
            self.assertEqual(env["RUSTUP_TOOLCHAIN"], "1.100.1")
        if sys.platform == "linux":
            # Emulate prlctl's bash -c argument joining with a disposable activation script.
            env_root = self.root / ".local/share/critx-test-env"
            env_root.mkdir()
            (env_root / "activate.sh").write_text("export RUSTUP_TOOLCHAIN=fixture\n", encoding="utf-8")
            shell = " ".join(argv[7:]).replace("/home/critx-test", str(self.root))
            data = bytes(range(256)) * 256
            result = subprocess.run(["/bin/bash", "-c", shell], input=data, capture_output=True, check=True, timeout=10)
            self.assertEqual(result.stdout, data)

    def test_parallels_windows_uuid_and_dictionary_without_host_use_native_arm64(self):
        vm = "{bbbbbbbb-1111-2222-3333-444444444444}"
        for row in (vm, {"uuid": vm}):
            program = C["remote_code"](C["ARM_WINDOWS"]) + "print('admitted')"
            argv = self.guest_route(C["ARM_WINDOWS"], row, program)
            source = self.parallels_windows_program(vm, argv)
            self.assertIn("VC.Tools.ARM64", source)
            self.assertIn("CARGO_TARGET_AARCH64_PC_WINDOWS_MSVC_LINKER", source)
            self.assertTrue(source.endswith("\n" + program))

    def test_parallels_ssh_registration_keeps_strict_second_hop(self):
        key = self.root / "guest.key"
        key.touch()
        row = dict(vm="Guest (Linux)", host="linux.test", user="runner", port=2222,
                   identity=str(key), host_key_alias="guest.local")
        argv = self.guest_route(C["ARM_LINUX"], row, "print('admitted')")
        self.assertEqual(argv[0], "ssh")
        for option in ("HostKeyAlias=guest.local", "StrictHostKeyChecking=yes", "ForwardAgent=no", "IdentitiesOnly=yes",
                       str(key), "2222", "runner@linux.test"):
            self.assertIn(option, argv)
        self.assertNotIn("mac.key", argv)
        self.assertNotIn("UserKnownHostsFile=mac.hosts", argv)
        self.assertEqual(posix_program(argv), "print('admitted')")

    def test_prlctl_refuses_unsafe_state_and_malformed_registrations(self):
        for changes in ({"State": "suspended"}, {"BIOS type": "efi"}, {"GuestTools": {"state": "missing"}},
                        {"Host Shared Folders": {"enabled": True}}, {"Shared Profile": {"enabled": True}},
                        {"Shared Profile": {}}, {"Host defined sharing": "On"}):
            with self.subTest(changes=changes), self.assertRaises(ValueError):
                self.guest_route(C["ARM_LINUX"], "Linux", "pass", changes=changes)
        for row in (None, [], {"vm": 1}, "", "--help", "guest; touch file"):
            with self.subTest(row=row), self.assertRaises(SystemExit):
                self.guest_route(C["ARM_LINUX"], row, "pass")

    def test_bootstrap_runner_replaces_stale_catalog_and_honors_force(self):
        name = C["MAC"]
        plan = C["make_plan"](self.cfg, "rehearsal", mac=True)
        stage = plan["stages"][name]
        wf = self.root / C["WORKFLOW"]
        shutil.copytree(Path(__file__).resolve().parents[2] / C["CATALOG"], wf / C["CATALOG"])
        overlay = wf / "ci/cargo-siblings.toml"
        overlay.parent.mkdir()
        for stale, force, impact in ((False, False, {}), (True, False, {}), (False, True, {}),
                                     (False, False, dict(affected_packages=["critx-runners"])),
                                     (False, False, dict(changed_by_repo={"critx-workflow": [C["CATALOG"] + "nextest.toml"]}))):
            builds = []
            def capabilities(argv, *args, **kwargs):
                pin = "old" if stale and argv[0] == C["RUNNER"] else stage["catalog_sha256"]
                return json.dumps(dict(exit=0, detail=dict(host=stage["triple"], catalog_sha256=pin)))
            if force:
                overlay.touch()
            else:
                overlay.unlink(missing_ok=True)
            plan["bootstrap_remote_runner"] = force
            plan["repo_graph_impact"] = impact
            with patch.dict(C["select_runner"].__globals__, capture=capabilities):
                binary = C["select_runner"](name, plan, wf, self.root,
                                            lambda label, cwd, command: builds.append(command))
            self.assertEqual(len(builds), int(stale or force or bool(impact)))
            if builds:
                config = ["--config", "ci/cargo-siblings.toml"] if force else []
                self.assertEqual(builds[0], ["cargo", "build", "--release", "--locked", "--offline",
                                             *config, "-p", C["RUNNER"], "--bin", C["RUNNER"]])
                self.assertTrue(Path(binary).is_absolute())

    def test_restricted_transports(self):
        win = self.cfg["targets"][C["WINDOWS"]]
        argv = C["ssh"](win, C["remote_code"](C["WINDOWS"]))
        self.assertIn("StrictHostKeyChecking=yes", argv)
        self.assertIn("runner@127.0.0.1", argv)
        self.assertIn("2222", argv)
        with self.assertRaises(ValueError):
            C["ssh"](dict(win, user="-oProxyCommand=example"), "pass")
        flags = C["podman"]("image", self.root)
        for option in ("--read-only", "--network=none", "--userns=keep-id", "--pull=never"):
            self.assertIn(option, flags)

    def windows_loader(self, command):
        self.assertEqual(command[:-1], ["powershell.exe", "-NoProfile", "-NonInteractive", "-ExecutionPolicy",
                                        "Bypass", "-EncodedCommand"])
        self.assertLessEqual(len(" ".join(command)), 3500)
        script = base64.b64decode(command[-1], validate=True).decode("utf-16le")
        setup, launch = script.rsplit("\n", 1)
        for token in ("$ErrorActionPreference='Stop'", "$ProgressPreference='SilentlyContinue'",
                      r'$a="$env:LOCALAPPDATA\CritX\test-env\activate.ps1"', "if(Test-Path -LiteralPath $a){. $a}",
                      "$env:RUSTUP_TOOLCHAIN='1.100.1'"):
            self.assertIn(token, setup)
        self.assertLess(setup.index(". $a"), setup.index("RUSTUP_TOOLCHAIN"))
        self.assertNotIn("$input", script.lower())
        match = re.fullmatch(r'& python.exe -I -B -c "([^"]+)";exit \$LASTEXITCODE', launch)
        self.assertIsNotNone(match)
        return match[1]

    def windows_program(self, command):
        # Run the actual decoder and intercept only the final exec of the guest program.
        sources = []
        exec(self.windows_loader(command), {"exec": sources.append})
        source, = sources
        compile(source, "<windows>", "exec")
        return source.decode("utf-8")

    def parallels_windows_program(self, vm, argv):
        self.assertEqual(argv[:4], ["/usr/local/bin/prlctl", "exec", vm, "--current-user"])
        self.assertLessEqual(len(" ".join(argv)), 3500)
        return self.windows_program(argv[4:])

    def test_windows_argv_refuses_oversized_commands(self):
        triple = self.cfg["targets"][C["ARM_WINDOWS"]]["triple"]
        with self.assertRaisesRegex(ValueError, "Windows command exceeds Parallels exec limit"):
            C["windows_argv"](triple, "#" + hashlib.shake_256(b"oversized").hexdigest(900))

    def test_windows_account_admission(self):
        user = '"LAB\\runner","S-1-5-21-1-2-3-1000"\n'
        groups = '"BUILTIN\\Users","Alias","S-1-5-32-545","Mandatory group, Enabled group"\n'
        admin = '"BUILTIN\\Administrators","Alias","S-1-5-32-544",'
        deny = admin + '"Group used for deny only"\n'
        enabled = admin + '"Mandatory group, Enabled by default, Enabled group"\n'
        version = SimpleNamespace(product_type=1, build=22000)
        for name, arch in ((C["WINDOWS"], "AMD64"), (C["ARM_WINDOWS"], "ARM64")):
            program = C["remote_code"](name) + "print('admitted')"
            loader = self.windows_loader(C["windows_argv"](self.cfg["targets"][name]["triple"], program))
            refuse = "standard Windows 11 account"
            for label, identity, extra, elevated, error in (
                    ("ordinary", user, "", 0, None),
                    ("deny only", user, deny, 0, None if name == C["ARM_WINDOWS"] else refuse),
                    ("enabled", user, enabled, 0, refuse),
                    ("both flags", user, admin + '"Group used for deny only, Enabled group"\n', 0, refuse),
                    ("both rows", user, deny + enabled, 0, refuse),
                    ("unknown", user, admin + '"Mandatory group"\n', 0, refuse),
                    ("elevated", user, "", 1, refuse),
                    ("SYSTEM", '"NT AUTHORITY\\SYSTEM","S-1-5-18"\n', "", 0, refuse),
                    ("defaultuser0", user.replace("runner", "DefaultUser0"), "", 0, refuse),
                    ("truncated group", user, admin.rstrip(","), 0, "Invalid whoami output"),
                    ("multiple users", user + user, "", 0, "Invalid whoami output")):
                with self.subTest(target=name, token=label), patch.object(sys, "platform", "win32"), \
                        patch.object(C["platform"], "machine", return_value=arch), \
                        patch.object(sys, "getwindowsversion", return_value=version, create=True), \
                        patch("ctypes.windll", create=True) as dll, patch.object(shutil, "which", return_value="tool"), \
                        patch.dict(os.environ, {"LOCALAPPDATA": str(self.root), "ProgramFiles(x86)": ""}), \
                        patch.object(subprocess, "check_output", side_effect=[identity, groups + extra]) as query:
                    dll.shell32.IsUserAnAdmin.return_value = elevated
                    if error:
                        with self.assertRaisesRegex(SystemExit, error):
                            exec(loader, {})
                    else:
                        with contextlib.redirect_stdout(io.StringIO()) as out:
                            exec(loader, {})
                        self.assertEqual(out.getvalue(), "admitted\n")
                        for option in ("/user", "/groups"):
                            query.assert_any_call(["whoami.exe", option, "/fo", "csv", "/nh"],
                                                  stdin=subprocess.DEVNULL, timeout=15, text=True)

    def test_windows_missing_discovery_preserves_path_but_vswhere_failure_stops_launch(self):
        triple = self.cfg["targets"][C["ARM_WINDOWS"]]["triple"]
        loader = self.windows_loader(C["windows_argv"](triple, "path = os.environ['PATH']"))
        vs = self.root / "Microsoft Visual Studio/Installer/vswhere.exe"
        registry = Mock()
        registry.OpenKey.return_value = contextlib.nullcontext()
        registry.QueryValueEx.side_effect = FileNotFoundError
        with patch.dict(sys.modules, winreg=registry), patch.object(subprocess, "check_output") as query, \
                patch.dict(os.environ, {"ProgramFiles(x86)": str(self.root), "PATH": "activated"}):
            for missing in ("vswhere", "KitsRoot10"):
                if missing == "KitsRoot10":
                    vs.parent.mkdir(parents=True)
                    vs.touch()
                namespace = {}
                exec(loader, namespace)
                self.assertEqual(namespace["path"], "activated")
                query.assert_not_called()
            registry.QueryValueEx.side_effect = None
            registry.QueryValueEx.return_value = (str(self.root), 1)
            query.side_effect = subprocess.CalledProcessError(1, str(vs))
            with self.assertRaises(subprocess.CalledProcessError):
                exec(loader, {})

    def test_windows_native_tools_and_binary_handles(self):
        vs = self.root / "Microsoft Visual Studio/Installer/vswhere.exe"
        vs.parent.mkdir(parents=True)
        vs.touch()
        install = self.root / "Visual Studio"
        kits = self.root / "Windows Kits"
        registry = Mock()
        key = object()
        registry.OpenKey.return_value = contextlib.nullcontext(key)
        registry.QueryValueEx.return_value = (str(kits) + os.sep, 1)
        version = "10.0.22621.0"
        data = bytes(range(256)) * 256
        program = "import sys; sys.stdout.buffer.write(sys.stdin.buffer.read())"
        for name, arch, component, cargo in ((C["ARM_WINDOWS"], "arm64", "ARM64", "AARCH64"),
                                             (C["WINDOWS"], "x64", "x86.x64", "X86_64")):
            triple = self.cfg["targets"][name]["triple"]
            loader = self.windows_loader(C["windows_argv"](triple, program))
            vc = install / "VC/Tools/MSVC/14.42"
            vc_bin = vc / "bin" / ("Host" + arch) / arch
            inc = kits / "Include" / version
            sdk_bin = kits / "bin" / version / arch
            lib = kits / "Lib" / version
            # A newer incomplete compiler or SDK must not win discovery.
            for path in (vc_bin / "cl.exe", vc_bin / "link.exe", vc / "include/vcruntime.h",
                         vc / "lib" / arch / "libcmt.lib",
                         inc / "um/Windows.h", inc / "ucrt/stdio.h", inc / "shared/sdkddkver.h", sdk_bin / "rc.exe",
                         lib / "um" / arch / "kernel32.lib", lib / "ucrt" / arch / "ucrt.lib",
                         vc.parent / "14.43/bin" / ("Host" + arch) / arch / "cl.exe",
                         inc.parent / "10.0.26100.0/um/Windows.h"):
                path.parent.mkdir(parents=True, exist_ok=True)
                path.touch()
            response = json.dumps([dict(installationPath=str(install))]).encode()
            output = io.BytesIO()
            with self.subTest(arch=arch), patch.dict(sys.modules, winreg=registry), \
                    patch.dict(os.environ, {"ProgramFiles(x86)": str(self.root), "PATH": "activated"}), \
                    patch.object(subprocess, "check_output", return_value=response) as query, \
                    patch.object(sys, "stdin", SimpleNamespace(buffer=io.BytesIO(data))), \
                    patch.object(sys, "stdout", SimpleNamespace(buffer=output)):
                exec(loader, {})
                self.assertEqual(output.getvalue(), data)
                registry.OpenKey.assert_called_with(registry.HKEY_LOCAL_MACHINE,
                                                    r"SOFTWARE\Microsoft\Windows Kits\Installed Roots")
                registry.QueryValueEx.assert_called_with(key, "KitsRoot10")
                query.assert_called_once_with([vs, "-products", "*", "-requires",
                                               "Microsoft.VisualStudio.Component.VC.Tools." + component,
                                               "-format", "json", "-utf8"], stdin=subprocess.DEVNULL, timeout=15)
                self.assertEqual(os.environ["PATH"], f"{vc_bin};{sdk_bin};activated")
                includes = [vc / "include", inc / "ucrt", inc / "shared", inc / "um", inc / "winrt"]
                self.assertEqual(os.environ["INCLUDE"], ";".join(map(str, includes)))
                libs = [vc / "lib" / arch, lib / "ucrt" / arch, lib / "um" / arch]
                self.assertEqual(os.environ["LIB"], ";".join(map(str, libs)))
                self.assertEqual(os.environ["LIBPATH"], os.environ["LIB"])
                self.assertEqual(os.environ["VCToolsInstallDir"], str(vc) + "\\")
                self.assertEqual(os.environ["WindowsSdkDir"], str(kits) + os.sep)
                self.assertEqual(os.environ["WindowsSDKVersion"], version + "\\")
                self.assertEqual(os.environ["UCRTVersion"], version)
                self.assertEqual(os.environ[f"CARGO_TARGET_{cargo}_PC_WINDOWS_MSVC_LINKER"], str(vc_bin / "link.exe"))

    def test_cached_stage_transfers_fit_both_transports(self):
        data = bytes(range(256)) * 10
        sha = hashlib.sha256(data).hexdigest()
        vm = "{bbbbbbbb-1111-2222-3333-444444444444}"
        for name in C["GUESTS"]:
            self.cfg["targets"][name]["via"] = dict(self.cfg["targets"][C["MAC"]], host="mac.test", user="runner")

        def dispatch(argv, stdin=None, stdout=None, **options):
            if name == C["ARM_WINDOWS"]:
                code = self.parallels_windows_program(vm, self.dispatch_guest(name, vm, argv))
            elif name in (C["ARM_LINUX"], C["ARM_CONTAINER"]):
                command = self.dispatch_guest(name, vm, argv)
                self.assertLessEqual(len(" ".join(command)), 3500)
                code = posix_program(command)
            else:
                self.assertIn("UserKnownHostsFile=win.hosts", argv)
                self.assertIn("win.key", argv)
                code = self.windows_program(argv[-1].split())
            programs.append(code)
            if "print(hashlib.file_digest" in code:
                stdout.write(f"{sha} {len(data)}\n".encode())
            elif "sys.stdout.buffer" in code:
                stdout.write(data)
            elif "inputs.tgz" in code:
                self.assertEqual(stdin.read(), data)

        self.cfg["keep_build_cache"] = True
        for name in (C["WINDOWS"], *C["GUESTS"]):
            endpoint = "win" if name == C["WINDOWS"] else "mac"
            work = self.root / name
            work.mkdir()
            (work / "inputs.tgz").write_bytes(data)
            programs = []
            with self.subTest(name=name), patch.object(subprocess, "run", dispatch):
                result = C["remote_stage"](name, self.cfg, work, sha, endpoint + ".key", endpoint + ".hosts")
                self.assertEqual(result, sha)
                self.assertEqual(len(programs), 5)
                self.assertIn("sys.stdin.buffer", programs[1])
                if name == C["ARM_CONTAINER"]:
                    self.assertIn("GUEST_CACHE:/cache:rw", programs[2])
                self.assertIn("sys.stdout.buffer", programs[3])
                self.assertEqual((work / "evidence.tgz").read_bytes(), data)

    @unittest.skipIf(os.name == "nt", "uses a POSIX shell")
    def test_posix_ssh_activation_and_shell_round_trip(self):
        activate = self.root / ".local/share/critx-test-env/activate.sh"
        activate.parent.mkdir(parents=True)
        activate.write_text('export PATH="$HOME/pinned/bin:$PATH"\nexport RUSTUP_TOOLCHAIN=fixture\n', encoding="utf-8")
        program = """import os, sys
print(os.environ["RUSTUP_TOOLCHAIN"], os.environ["PATH"], sep="\\n", file=sys.stderr)
sys.stdout.buffer.write(sys.stdin.buffer.read())
"""
        mac = dict(self.cfg["targets"][C["MAC"]], host="mac.test", user="runner")
        guest = dict(vm="Guest (Linux)", host="linux.test", user="runner")
        linux = self.guest_route(C["ARM_LINUX"], guest, program)
        prefix = [str(self.root / path) for path in
                  ("pinned/bin", ".local/bin", ".local/share/critx-test/bin", ".cargo/bin")]
        env = dict(os.environ, HOME=str(self.root), PATH=str(Path(sys.executable).parent))
        data = bytes(range(256)) * 256
        for argv, extra in ((C["ssh"](mac, program), ["/opt/homebrew/bin"]), (linux, [])):
            with self.subTest(endpoint=argv[-2]):
                self.assertEqual(shlex.split(argv[-1])[:2], ["/bin/sh", "-c"])
                self.assertEqual(posix_program(argv), program)
                result = subprocess.run(["/bin/sh", "-c", argv[-1]], input=data, capture_output=True, check=True,
                                        env=env, timeout=10)
                self.assertEqual(result.stderr.decode().splitlines(),
                                 ["1.100.1", ":".join([*prefix, *extra, env["PATH"]])])
                self.assertEqual(result.stdout, data)

    def test_doctor_checks_each_enrollment_and_combines_shared_options(self):
        args = SimpleNamespace(mac_host="mac.test", mac_user="runner", winboat_container=None, winboat_storage=None,
                               identity=Path("default.key"), mac_identity=Path("mac.key"),
                               mac_known_hosts=Path("mac.hosts"), windows_known_hosts=Path("windows.hosts"))
        calls = []

        def check(argv, env, stdout, **kwargs):
            endpoint = argv[argv.index("--remote-target") + 1]
            key = argv[argv.index("--ssh-identity-file") + 1]
            calls.append((endpoint, key))
            if env:
                launcher = Path(env["PATH"].split(os.pathsep)[0]) / "ssh"
                command = shlex.split(launcher.read_text(encoding="utf-8").splitlines()[1])
                self.assertEqual(command[1:], ["/bin/ssh", "-o", f"UserKnownHostsFile={endpoint}.hosts", "$@"])
            stdout.write(endpoint.encode() + b"\n")

        with patch.object(shutil, "which", return_value="/bin/ssh"), patch.object(subprocess, "run", check):
            C["doctor"](args, self.cfg["targets"], self.root)
            self.assertEqual(calls, [("windows", "default.key"), ("mac", "mac.key")])
            self.assertEqual((self.root / "doctor.log").read_bytes(), b"windows\nmac\n")
            self.assertEqual(list(self.root.iterdir()), [self.root / "doctor.log"])
            args.mac_identity = args.mac_known_hosts = args.windows_known_hosts = None
            (self.root / "doctor.log").unlink()
            C["doctor"](args, self.cfg["targets"], self.root)
            self.assertEqual(calls[2:], [("both", "default.key")])

    @unittest.skipIf(os.name == "nt", "flock is a controller primitive")
    def test_campaign_keeps_ssh_options_private_and_records_fuzz_budget(self):
        def preflight(args, cfg, plan, run):
            for name in (C["WINDOWS"], C["MAC"], C["ARM_LINUX"], C["ARM_WINDOWS"]):
                endpoint = "windows" if name == C["WINDOWS"] else "mac"
                argv = C["route"](plan["targets"][name], "pass", **C["ssh_options"](args, name))
                self.assertIn("IdentitiesOnly=yes", argv)
                self.assertEqual(argv[argv.index("-i") + 1], endpoint + ".key")
                self.assertIn("UserKnownHostsFile=" + endpoint + ".hosts", argv)
            plan.update(commits={}, image_id="image")
            for key in ("guard.json", "guard.json.completion.json"):
                (run / key).touch()

        def dispatch(name, plan, work, sha, **options):
            if name not in (C["LINUX"], C["CONTAINER"]):
                endpoint = "windows" if name == C["WINDOWS"] else "mac"
                self.assertEqual(options, dict(identity=Path(endpoint + ".key"), known_hosts=Path(endpoint + ".hosts")))
            return C["pack"](work / "evidence.tgz", [("receipt", work.parent / "campaign.json")])

        def reconcile(stage_dir, name, plan, sha, ignored_out):
            if name == C["LINUX"]:
                ignored_out["foundation"] = 2
            return 1

        args = ["--mode", "rehearsal", "--state", str(self.root / "state"), "--root", str(self.root),
                "--fuzz-seconds", "3", "--no-bundle-cargo-cache", "--mac-host", "mac.test", "--mac-user", "runner",
                "--arm64-parallels", "--identity", "fallback.key", "--windows-identity", "windows.key",
                "--mac-identity", "mac.key", "--windows-known-hosts", "windows.hosts", "--mac-known-hosts", "mac.hosts"]
        with patch.dict(C["campaign"].__globals__, preflight=preflight, commits=lambda root: {}, tracked=lambda root: [],
                        parallels=lambda *a, **k: contextlib.nullcontext(), local_stage=dispatch, remote_stage=dispatch,
                        reconcile=reconcile), patch.object(os, "umask"), contextlib.redirect_stdout(io.StringIO()):
            C["main"](args)
        run = next(p for p in (self.root / "state").iterdir() if p.is_dir())
        for folder in (run, run / "bundle"):
            for key in ("campaign.json", "summary.json"):
                record = C["load_json"](folder / key)
                self.assertEqual(record["fuzz_seconds"], 3)
                self.assertIs(record["fuzz_seconds_overridden"], True)
                self.assertIs(record["incremental"], False)
                self.assertFalse(record["release_authorized"])
                self.assertIsNone(record["reused_from"])
                self.assertEqual(record["executed_suites"][C["LINUX"]], record["selected_suites"])
                self.assertNotRegex(json.dumps(record), r"\.(key|hosts)\b")
                if key == "summary.json":
                    for name, stage in record["stages"].items():
                        self.assertEqual(stage["ignored_tests"], {"foundation": 2} if name == C["LINUX"] else {})
            self.assertFalse(C["load_json"](folder / "campaign.json")["bundle_cargo_cache"])

    @unittest.skipIf(os.name == "nt", "flock is a controller primitive")
    def test_private_single_controller(self):
        state = self.root / "state"
        with C["locked_state"](state):
            self.assertEqual(state.stat().st_mode & 0o777, 0o700)
            with self.assertRaises(BlockingIOError), C["locked_state"](state):
                self.fail("concurrent controller admitted")

    def test_case_exact_pins_and_tracked_bytes(self):
        for repo in C["REPOS"]:
            folder = self.root / repo
            folder.mkdir()
            (folder / "test.rs").write_text("current", encoding="utf-8")
        files = b"test.rs\0.critx/work/secret\0.git/config\0.omp/state\0x/.ssh/id\0.Codex/log\0"
        with patch.dict(C["tracked"].__globals__, capture=lambda *a, **k: files):
            members = list(C["tracked"](self.root))
        self.assertEqual(len(members), 6)
        tar = self.root / "in.tgz"
        sha = C["pack"](tar, members)
        with self.assertRaises(ValueError):
            C["unpack"](tar, "0" * 64, self.root / "bad")
        C["unpack"](tar, sha, self.root / "ok")
        self.assertEqual((self.root / "ok/ReGen/test.rs").read_bytes(), b"current")
        (self.root / "ReGen").rename(self.root / "other")
        (self.root / "other").rename(self.root / "regen")
        with self.assertRaisesRegex(ValueError, "exact sibling ReGen"):
            C["commits"](self.root)

    def impact_inputs(self, mode="release"):
        wf = self.root / C["WORKFLOW"]
        catalog = wf / C["CATALOG"]
        for group in ("suites", "tools", "presets", "cases"):
            shutil.copytree(Path(__file__).resolve().parents[2] / C["CATALOG"] / group, catalog / group)
        (catalog / "nextest.toml").touch()
        (wf / "fuzz").mkdir()
        (wf / "fuzz/Cargo.toml").write_text("[dependencies]\ncritx-runners='1'")
        for repo, members in (
                ("critx-foundation", {"critx-wire": "", "critx-protocol": "[dependencies]\ncritx-wire='1'"}),
                ("ReGen", {"regen-core": "[dev-dependencies]\ncritx-protocol='1'",
                           "regen-formats": "[dependencies]\nregen-core='1'", "regen-state": "",
                           "regen-render": "", "regen-cli": "", "regen-site-images": ""}),
                ("critx-workflow", {"critx-workflow": "[build-dependencies]\ncritx-cert='1'\n"
                                    "[dependencies]\ncritx-regen='1'\ncritx-runners='1'",
                                    "critx-duroxide": "[dependencies]\ncritx-runners='1'",
                                    "critx-dash": "[dependencies]\ncritx-duroxide='1'",
                                    "critx-runners": "[dependencies]\ncritx-state='1'\ncritx-protocol='1'",
                                    "critx-review": "", "critx-regen": "", "critx-state": ""})):
            base = self.root / repo
            names = []
            for package, deps in members.items():
                member = "providers/site-images" if package == "regen-site-images" else "crates/" + package
                names.append(member)
                folder = base / member
                folder.mkdir(parents=True, exist_ok=True)
                (folder / "Cargo.toml").write_text(f"[package]\nname='{package}'\n{deps}")
            (base / "Cargo.toml").write_text("[workspace]\nmembers=" + json.dumps(names))
        cert = self.root / "critx-cert"
        cert.mkdir()
        (cert / "Cargo.toml").write_text("[package]\nname='critx-cert'\n[workspace.dependencies]\n"
                                         "formats={package='regen-formats',version='1'}\n"
                                         "[target.'cfg(unix)'.dependencies]\nformats.workspace=true\n")
        prev = self.root / "old"
        prev.mkdir()
        C["write_json"](prev / "campaign.json", C["make_plan"](self.cfg, mode, workflow=wf))
        (wf / "crates/critx-review/data").write_bytes(b"fixture")

        def tracked(root):
            return [(p.relative_to(root).as_posix(), p) for repo in C["REPOS"]
                    for p in (root / repo).rglob("*") if p.is_file()]

        C["pack"](prev / "inputs.tgz", [("campaign.json", prev / "campaign.json"), *tracked(self.root)])
        self.enterContext(patch.dict(C["compute_impact"].__globals__, tracked=tracked))
        return prev

    def test_impact_cargo_closure_overlays_and_graph_fallback(self):
        prev = self.impact_inputs()
        for repo, rel, reported, expected, suites in (
                ("critx-workflow", "tools/test-environments/orchestrate-x64-campaign.py", [], set(), set()),
                ("critx-workflow", "crates/critx-workflow/src/delegate/table.rs", ["pkg:critx-workflow"],
                 {"critx-workflow"}, {"workflow-combined", "workflow-cli", "workflow-library", "workflow-mcp",
                                      "workflow-default-build", "workflow-node"}),
                ("critx-foundation", "crates/critx-wire/src/lib.rs", ["pkg:critx-wire"],
                 {"critx-wire", "critx-protocol", "regen-core", "regen-formats", "critx-cert", "critx-workflow",
                  "critx-runners", "critx-duroxide", "critx-dash"},
                 None)):
            path = self.root / repo / rel
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(b"new")
            capture = Mock(side_effect=[b"{}", json.dumps(dict(result=dict(affected_packages=reported)))])
            with self.subTest(rel=rel), patch.dict(C["compute_impact"].__globals__, capture=capture):
                result = C["compute_impact"](prev, self.root)
                first, second = [call.args[0] for call in capture.call_args_list]
                self.assertEqual(first[:5], ["critx-workflow", "repo-graph", "--root", str(self.root / repo), "--overlay"])
                self.assertEqual(first[-1], "build")
                self.assertEqual(second, first[:-1] + ["impact", "--changed", rel, "--json"])
                self.assertFalse(Path(first[5]).exists())
                self.assertEqual(result["changed_by_repo"][repo], [rel])
                self.assertEqual(set(result["affected_packages"]), expected)
                if suites is not None:
                    self.assertFalse(result["runner_binary_affected"])
                    self.assertEqual(set(result["affected_suites"]), suites)
                else:
                    self.assertTrue(result["runner_binary_affected"])
                    self.assertEqual(len(result["affected_suites"]), 26)
            path.unlink()
        with patch.dict(C["compute_impact"].__globals__, capture=Mock(side_effect=OSError)):
            path.touch()
            result = C["compute_impact"](prev, self.root)
            self.assertEqual(result["fallback_repos"], ["critx-foundation"])
            self.assertIn("critx-workflow", result["affected_packages"])

    def test_impact_catalog_helpers_cases_and_removed_fixtures(self):
        prev = self.impact_inputs()
        wf = self.root / C["WORKFLOW"]
        catalog = wf / C["CATALOG"]
        for rel, yes, no in (("suites/foundation.toml", "foundation", "mapping-render"),
                             ("tools/diagram-smoke.toml", "regen-default", "regen-minimal"),
                             ("tools/node-checks.py", "regen-node", "regen-python"),
                             ("tools/required-tests-passed.policy.json", "cert-cli", "regen-node"),
                             ("cases/test.toml", "workflow-node", "foundation"),
                             ("nextest.toml", "foundation", None)):
            path = catalog / rel
            saved = path.read_bytes() if path.exists() else None
            path.write_bytes((saved or b"") + b"\n")
            result = C["compute_impact"](prev, self.root)
            self.assertEqual(result["affected_packages"], [])
            self.assertEqual(result["runner_binary_affected"], rel == "nextest.toml")
            self.assertTrue({"workflow-runner", "workflow-default-build"} <= set(result["affected_suites"]))
            self.assertIn(yes, result["affected_suites"])
            if no:
                self.assertNotIn(no, result["affected_suites"])
            else:
                self.assertEqual(len(result["affected_suites"]), 26)
            if saved is None:
                path.unlink()
            else:
                path.write_bytes(saved)
        (wf / "crates/critx-review/data").unlink()
        (self.root / "ReGen/docs").mkdir()
        (self.root / "ReGen/docs/input.md").touch()
        current = {}
        result = C["compute_impact"](prev, self.root, current=current)
        self.assertEqual(result["affected_packages"], ["critx-review", "regen-cli", "regen-render"])
        self.assertIn("review-base", result["affected_suites"])
        self.assertIn("regen-default", result["affected_suites"])
        self.assertIn("regen-minimal", result["affected_suites"])
        (wf / "Cargo.lock").touch()
        with self.assertRaisesRegex(ValueError, "changed after impact"):
            list(C["campaign_inputs"](self.root, prev / "campaign.json", False, current))
        self.assertEqual(len(C["compute_impact"](prev, self.root)["affected_suites"]), 26)
        C["write_json"](prev / "summary.json", dict(inputs_sha256="0" * 64))
        with self.assertRaisesRegex(ValueError, "previous input digest"):
            C["compute_impact"](prev, self.root)
        C["write_json"](prev / "summary.json", dict(inputs_sha256=C["digest"](prev / "inputs.tgz")))
        (wf / "crates/critx-runners/Cargo.toml").unlink()
        with self.assertRaisesRegex(ValueError, "incomplete tracked"):
            C["compute_impact"](prev, self.root)
        (prev / "campaign.json").write_text("different")
        with self.assertRaisesRegex(ValueError, "previous campaign"):
            C["compute_impact"](prev, self.root)

    def reusable_units(self, impact):
        plan = dict(repo_graph_impact=impact, fuzz_seconds=3600)
        old = dict(config=self.cfg, fuzz_seconds=3600)
        return set(C["gate_units"](self.root, self.cfg, plan, old, {}))

    def test_impact_runner_tests_rerun_consumers_without_forcing_bootstrap(self):
        prev = self.impact_inputs()
        tests = self.root / C["WORKFLOW"] / "crates/critx-runners/tests"
        for rel in ("candidate.rs", "python_guards.py", "support/mod.rs"):
            path = tests / rel
            path.parent.mkdir(parents=True, exist_ok=True)
            path.touch()
            with self.subTest(rel=rel), patch.dict(C["compute_impact"].__globals__, graph_packages=lambda *a: set()):
                impact = C["compute_impact"](prev, self.root)
                self.assertFalse(impact["runner_binary_affected"])
                self.assertFalse(C["runner_inputs_changed"](impact))
                self.assertEqual(set(impact["affected_packages"]),
                                 {"critx-runners", "critx-duroxide", "critx-dash", "critx-workflow"})
                self.assertEqual(set(impact["affected_suites"]),
                                 {"workflow-cli", "workflow-combined", "workflow-default-build", "workflow-durable",
                                  "workflow-library", "workflow-mcp", "workflow-node", "workflow-runner"})
                units = self.reusable_units(impact)
                for gate in ("clippy-critx-workflow", "add-bundle", "fuzz"):
                    self.assertNotIn((gate,), units)
            path.unlink()

    def test_impact_runner_tests_do_not_mask_binary_inputs(self):
        prev = self.impact_inputs()
        wf = self.root / C["WORKFLOW"]
        tests = wf / "crates/critx-runners/tests"
        tests.mkdir()
        (tests / "candidate.rs").touch()

        def graph(repo, paths, workflow_bin):
            return {C["RUNNER"]} if any(p.endswith("candidate.rs") or p == "ci/runner.py" for p in paths) else set()

        for rel in ("crates/critx-runners/src/lib.rs", "crates/critx-runners/build.rs",
                    "crates/critx-runners/Cargo.toml", "crates/critx-state/src/lib.rs", "ci/runner.py", "ci/other.py"):
            path = wf / rel
            path.parent.mkdir(parents=True, exist_ok=True)
            saved = path.read_bytes() if path.exists() else None
            path.write_bytes((saved or b"") + b"\n")
            with self.subTest(rel=rel), patch.dict(C["compute_impact"].__globals__, graph_packages=graph):
                plan = C["make_plan"](self.cfg, "release", workflow=wf)
                C["select_plan"](plan, SimpleNamespace(stages=C["LINUX"], suites=None, keep_build_cache=False,
                                                       resume_from=prev.name))
                C["plan_resume"](prev, self.root, self.root, self.cfg, plan)
                impact = plan["repo_graph_impact"]
                binary_changed = rel != "ci/other.py"
                self.assertIs(impact["runner_binary_affected"], binary_changed)
                self.assertIs(plan["force_runner_bootstrap"], binary_changed)
                self.assertEqual(len(impact["affected_suites"]), 26 if binary_changed else 8)
            if saved is None:
                path.unlink()
            else:
                path.write_bytes(saved)

    def test_impact_catalog_data_invalidates_workflow_consumers_and_fuzz(self):
        prev = self.impact_inputs()
        catalog = self.root / C["WORKFLOW"] / C["CATALOG"]
        for rel in ("tools/kani.toml", "tools/lint-ratchet.policy.json", "presets/verify.toml"):
            path = catalog / rel
            saved = path.read_bytes()
            path.write_bytes(saved + b"\n")
            with self.subTest(rel=rel):
                impact = C["compute_impact"](prev, self.root)
                self.assertEqual(impact["affected_packages"], [])
                self.assertEqual(set(impact["affected_suites"]),
                                 {"workflow-cli", "workflow-combined", "workflow-default-build", "workflow-library",
                                  "workflow-mcp", "workflow-node", "workflow-runner"})
                self.assertNotIn(("fuzz",), self.reusable_units(impact))
            path.write_bytes(saved)

    def test_impact_compiled_catalog_source_invalidates_runner_and_fuzz(self):
        prev = self.impact_inputs()
        source = self.root / C["WORKFLOW"] / C["CATALOG"] / "tools/json-scan.rs"
        source.write_bytes(source.read_bytes() + b"\n")
        with patch.dict(C["compute_impact"].__globals__, graph_packages=lambda *a: set()):
            impact = C["compute_impact"](prev, self.root)
        self.assertEqual(set(impact["affected_packages"]),
                         {"critx-runners", "critx-duroxide", "critx-dash", "critx-workflow"})
        self.assertTrue(impact["runner_binary_affected"])
        self.assertEqual(len(impact["affected_suites"]), 26)
        self.assertNotIn(("fuzz",), self.reusable_units(impact))

    def test_impact_embedded_inputs_include_consumers_outside_the_owning_crate(self):
        prev = self.impact_inputs()
        wf = C["WORKFLOW"]
        manual = {"critx-regen", wf}
        render = {"regen-render", "regen-cli"}
        formats = {"regen-formats", "critx-cert", wf}
        for repo, rel, packages in (
                (wf, "glossary.json", manual), (wf, "docs/page.md", manual),
                (wf, "examples/projects/corpus/arg.json", manual), (wf, "skills/critx/SKILL.md", {wf}),
                (wf, "crates/critx-workflow/tests/fixtures/release-description/suite.json", {wf, "critx-dash"}),
                (wf, "crates/critx-review/tests/fixtures/review-r1.json",
                 {"critx-review", "critx-state", "critx-runners", "critx-duroxide", "critx-dash", wf}),
                (wf, "fuzz/corpus/report_paths/seed", {"critx-runners", "critx-duroxide", "critx-dash", wf}),
                ("ReGen", "crates/regen-cli/starters/site/page.html", render),
                ("ReGen", "crates/regen-state/contracts/architecture.json", {"regen-state", "regen-render"}),
                ("ReGen", "docs/manual.md", render), ("ReGen", "libraries/t/page.html", render),
                ("ReGen", "providers/site-images/contracts/jpeg.profile.txt", {"regen-site-images", "regen-cli"}),
                ("ReGen", "examples/project/data.json", render | formats | {"regen-core", "regen-state"}),
                ("ReGen", "skills/regen/SKILL.md", {"regen-cli"}),
                ("ReGen", "scripts/fixtures/seed.zip", formats | {"regen-core"}),
                ("ReGen", "fuzz/corpus/seed", formats),
                ("critx-cert", "assurance-case.json", {"critx-cert", wf}),
                ("critx-cert", "ci/lint-sites.toml", {"critx-cert", wf})):
            path = self.root / repo / rel
            path.parent.mkdir(parents=True, exist_ok=True)
            path.touch()
            with self.subTest(repo=repo, rel=rel), patch.dict(C["compute_impact"].__globals__,
                                                             graph_packages=lambda *a: set()):
                impact = C["compute_impact"](prev, self.root)
                self.assertEqual(set(impact["affected_packages"]), packages)
                self.assertEqual(impact["runner_binary_affected"], C["RUNNER"] in packages)
                if packages == manual:
                    self.assertTrue({"mapping-library", "mapping-render", "workflow-cli"}
                                    <= set(impact["affected_suites"]))
                    self.assertNotIn(("manual", "chromium-firefox"), self.reusable_units(impact))
            path.unlink()

    def test_impact_sibling_guidelines_reaches_protocol_and_workflow_consumers(self):
        prev = self.impact_inputs()
        guidelines = self.root / "critx-guidelines"
        guidelines.mkdir()
        (guidelines / "verification.json").touch()
        impact = C["compute_impact"](prev, self.root)
        self.assertEqual(set(impact["affected_packages"]),
                         {"critx-protocol", "regen-core", "regen-formats", "critx-cert", C["WORKFLOW"],
                          "critx-runners", "critx-duroxide", "critx-dash"})
        self.assertTrue({"foundation", "regen-default", "cert-combined", "workflow-cli"}
                        <= set(impact["affected_suites"]))
        self.assertNotIn(("fuzz",), self.reusable_units(impact))

    def test_impact_unknown_files_and_workspace_locks_select_all_members(self):
        prev = self.impact_inputs()
        (self.root / C["WORKFLOW"] / "crates/critx-review/data").write_bytes(b"also changed")
        for repo in C["RUST_REPOS"]:
            for rel in ("UNMAPPED.txt", "CHANGELOG.md.bak", "critx-guidelines.lock", "ci/cargo-siblings.toml"):
                path = self.root / repo / rel
                path.parent.mkdir(parents=True, exist_ok=True)
                path.touch()
                with self.subTest(repo=repo, rel=rel):
                    impact = C["compute_impact"](prev, self.root)
                    self.assertTrue(set(impact["repo_packages"][repo]) <= set(impact["affected_packages"]))
                    if rel in ("critx-guidelines.lock", "ci/cargo-siblings.toml"):
                        self.assertEqual(impact["fallback_repos"], [])
                    elif repo != "critx-cert":
                        self.assertEqual(impact["fallback_repos"], [repo])
                    if repo == C["WORKFLOW"]:
                        self.assertIn(C["RUNNER"], impact["affected_packages"])
                        self.assertTrue(impact["runner_binary_affected"])
                        self.assertEqual(len(impact["affected_suites"]), 26)
                        self.assertNotIn(("add-bundle",), self.reusable_units(impact))
                path.unlink()

    def test_impact_controller_and_case_preserve_native_suites(self):
        prev = self.impact_inputs()
        wf = self.root / C["WORKFLOW"]
        (wf / "assurance-case.json").touch()
        (wf / "tools/test-environments").mkdir(parents=True)
        for name in ("orchestrate-x64-campaign.py", "test_orchestrate_x64.py", "X64-CAMPAIGN.md"):
            (wf / "tools/test-environments" / name).touch()
        with patch.dict(C["compute_impact"].__globals__, graph_packages=lambda *a: set()):
            impact = C["compute_impact"](prev, self.root)
        self.assertEqual(impact["affected_packages"], [])
        self.assertEqual(impact["affected_suites"], [])
        self.assertNotIn(("gsn-completeness-critx-workflow",), self.reusable_units(impact))

    def test_impact_gate_only_inputs_leave_packages_reusable(self):
        prev = self.impact_inputs()
        for repo, paths in (("critx-foundation", ("fuzz/seeds", "ci/checks.sh")),
                            ("critx-cert", ("CHANGELOG.md", ".github/workflows/test.yml")),
                            ("ReGen", ("extensions/regen-inspector/src/check.js", "proofs/lean/check.py",
                                       "scripts/check.py", "fuzz/Cargo.toml")),
                            (C["WORKFLOW"], ("fuzz/src/main.rs", ".githooks/pre-commit"))):
            for rel in paths:
                path = self.root / repo / rel
                path.parent.mkdir(parents=True, exist_ok=True)
                path.touch()
        with patch.dict(C["compute_impact"].__globals__, graph_packages=lambda *a: set()):
            impact = C["compute_impact"](prev, self.root)
        self.assertEqual(impact["affected_packages"], [])
        self.assertIn("regen-minimal", impact["affected_suites"])
        units = self.reusable_units(impact)
        self.assertNotIn(("inspector",), units)
        self.assertNotIn(("fuzz",), units)

    def test_resume_cross_mode_keeps_rehearsal_suites_pending_for_release(self):
        prev = self.impact_inputs(mode="rehearsal")
        name, wf = C["CONTAINER"], self.root / C["WORKFLOW"]
        old = C["load_json"](prev / "campaign.json")
        self.suite_records(prev / name, old["stages"][name], "foundation")
        plan = C["make_plan"](self.cfg, "release", workflow=wf)
        C["select_plan"](plan, SimpleNamespace(stages=name, suites="foundation", keep_build_cache=False,
                                               resume_from=prev.name))
        with patch.object(subprocess, "run", cert_result(0, {})):
            C["plan_resume"](prev, self.root, self.root, self.cfg, plan)
        self.assertEqual(plan["reused_suites"][name], [])
        self.assertEqual(plan["stages"][name]["pending_suites"], ["foundation"])

    def test_chained_resume_keeps_bootstrap_after_runner_input_changes(self):
        first = self.impact_inputs()
        name, wf = C["LINUX"], self.root / C["WORKFLOW"]

        def resume(prev, run):
            run.mkdir()
            plan = C["make_plan"](self.cfg, "release", workflow=wf)
            C["select_plan"](plan, SimpleNamespace(stages=name, suites="foundation", keep_build_cache=False,
                                                   resume_from=prev.name))
            current = C["plan_resume"](prev, self.root, run, self.cfg, plan)
            C["write_json"](run / "campaign.json", plan)
            C["pack"](run / "inputs.tgz", C["campaign_inputs"](self.root, run / "campaign.json", False, current))
            return plan

        for rel in ("critx-guidelines.lock", C["CATALOG"] + "nextest.toml"):
            path = wf / rel
            path.write_bytes(b"changed")
            with self.subTest(rel=rel), tempfile.TemporaryDirectory(dir=self.root) as scratch:
                second = Path(scratch) / "second"
                self.assertIs(resume(first, second)["force_runner_bootstrap"], True)
                plan = resume(second, Path(scratch) / "third")
                self.assertFalse(any(plan["repo_graph_impact"]["changed_by_repo"].values()))
                self.assertIs(plan["force_runner_bootstrap"], True)
                stage = plan["stages"][name]
                capabilities = dict(host=stage["triple"], catalog_sha256=stage["catalog_sha256"])
                capture = Mock(return_value=json.dumps(dict(exit=0, detail=capabilities)))
                build = Mock()
                with patch.dict(C["select_runner"].__globals__, capture=capture):
                    binary = C["select_runner"](name, plan, wf, self.root, build)
                build.assert_called_once()
                self.assertEqual(build.call_args.args[0], "bootstrap-runner")
                self.assertNotEqual(binary, C["RUNNER"])
            path.unlink()

    def test_campaign_packs_only_locked_registry_inputs_across_workspaces(self):
        registry = "index.crates.io-test"
        homes = [self.root / name for name in ("selected", ".cargo", ".local/share/critx-test-env/cargo")]
        plan = self.root / "campaign.json"
        C["write_json"](plan, {})
        members = {"campaign.json": plan}
        keys = {}
        locks = []
        packages = [("a", "1/a"), ("ab", "2/ab"), ("abc", "3/a/abc"),
                    ("crate-name", "cr/at/crate-name"), ("crate-name", "cr/at/crate-name")]
        for i, repo in enumerate(sorted(C["REPOS"])):
            lock = self.root / repo / ("nested/Cargo.lock" if i else "Cargo.lock")
            lock.parent.mkdir(parents=True)
            locks.append(lock)
            keys[self.root / repo] = lock.relative_to(self.root / repo).as_posix().encode() + b"\0"
            members[lock.relative_to(self.root).as_posix()] = lock
            lock.write_text('[[package]]\nname="local"\nversion="1.0.0"\n', encoding="utf-8")
        for i, (name, sparse) in enumerate(packages):
            root = homes[i % 3] / "registry"
            version = f"1.0.{i}+build"
            archive = root / "cache" / registry / f"{name}-{version}.crate"
            index = root / "index" / registry / ".cache" / sparse
            config = root / "index" / registry / "config.json"
            for path in (archive, index, config):
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_bytes(path.name.encode())
                members["cargo-home/registry/" + path.relative_to(root).as_posix()] = path
            row = (f'[[package]]\nname="{name}"\nversion="{version}"\n'
                   f'source="registry+https://example.invalid"\nchecksum="{C["digest"](archive)}"\n')
            with locks[i].open("a", encoding="utf-8") as lock:
                lock.write(row)
        locks[-1].write_text(row, encoding="utf-8")
        (archive.parent / "unlocked-1.0.0.crate").touch()
        (homes[0] / "credentials.toml").touch()
        (homes[0] / "config.toml").touch()
        decoy = self.root / "ReGen/NotCargo.lock"
        decoy.write_text("invalid", encoding="utf-8")
        keys[decoy.parent] += b"NotCargo.lock\0"
        members["ReGen/NotCargo.lock"] = decoy
        (self.root / "ReGen/untracked/Cargo.lock").parent.mkdir()
        (self.root / "ReGen/untracked/Cargo.lock").write_text("invalid", encoding="utf-8")
        with patch.dict(os.environ, CARGO_HOME=str(homes[0])), patch.object(Path, "home", return_value=self.root), \
                patch.dict(C["tracked"].__globals__, capture=lambda argv, cwd, **kw: keys[cwd]):
            inputs = self.root / "inputs.tgz"
            sha = C["pack"](inputs, C["campaign_inputs"](self.root, plan, True))
            src = self.root / "inputs"
            C["unpack"](inputs, sha, src)
            self.assertEqual({key: path.read_bytes() for key, path in C["tree"](src)},
                             {key: path.read_bytes() for key, path in members.items()})
            archive.write_bytes(b"corrupt")
            with self.assertRaisesRegex(ValueError, "checksum mismatch"):
                list(C["campaign_inputs"](self.root, plan, True))
            archive.unlink()
            with self.assertRaisesRegex(ValueError, "missing offline Cargo archive"):
                list(C["campaign_inputs"](self.root, plan, True))
            without = dict(C["campaign_inputs"](self.root, plan, False))
            self.assertEqual(set(without), {key for key in members if not key.startswith("cargo-home/")})

    def test_cache_uses_one_registry_for_all_archives_and_indexes(self):
        current = "index.crates.io-1949cf8c6b5b557f"
        legacy = "index.crates.io-6f17d22bba15001f"
        selected = self.root / "selected"
        packages = {}
        active = self.root / ".cargo/registry"
        for root, registry, names in ((selected / "registry", legacy, ["a"]), (active, current, ["a", "b"])):
            cache = root / "cache" / registry
            index = root / "index" / registry
            cache.mkdir(parents=True)
            (index / ".cache/1").mkdir(parents=True)
            (index / "config.json").write_bytes(b"{}")
            for name in names:
                crate = cache / f"{name}-1.0.0.crate"
                crate.write_bytes(name.encode())
                packages[name, "1.0.0"] = C["digest"](crate)
                (index / ".cache/1" / name).write_bytes(name.encode())
        with patch.object(Path, "home", return_value=self.root), patch.dict(os.environ, CARGO_HOME=str(selected)):
            members = dict(C["cargo_cache"](packages))
            self.assertEqual(len(members), 5)
            self.assertEqual({key.split("/")[3] for key in members}, {current})
            for path, kind in ((active / "index" / current / ".cache/1/a", "index"),
                               (active / "cache" / current / "a-1.0.0.crate", "archive")):
                path.unlink()
                with self.subTest(kind=kind), self.assertRaisesRegex(ValueError, f"missing offline Cargo {kind}"):
                    list(C["cargo_cache"](packages))
                path.write_bytes(b"a")

    def test_cache_refuses_incomplete_index_and_unsafe_or_conflicting_lock_entries(self):
        lock = self.root / "Cargo.lock"
        crate = self.root / ".cargo/registry/cache/index.crates.io-test/pkg-1.0.0.crate"
        crate.parent.mkdir(parents=True)
        crate.write_bytes(b"crate")
        row = ('[[package]]\nname="pkg"\nversion="1.0.0"\nsource="registry+example"\n'
               f'checksum="{C["digest"](crate)}"\n')
        with patch.object(Path, "home", return_value=self.root), patch.dict(os.environ, CARGO_HOME=""), \
                patch.dict(C["campaign_inputs"].__globals__, tracked=lambda root: [("Cargo.lock", lock)]):
            for data, error in ((row, "missing offline Cargo index"),
                                (row.replace("pkg", "../pkg"), "invalid registry"),
                                (row.replace("1.0.0", "1/escape"), "invalid registry"),
                                (row.split("checksum")[0], "invalid registry"),
                                (row + row.replace(C["digest"](crate), "0" * 64), "conflicting Cargo.lock")):
                lock.write_text(data, encoding="utf-8")
                with self.subTest(error=error), self.assertRaisesRegex(ValueError, error):
                    list(C["campaign_inputs"](self.root, self.root / "campaign.json", True))

    def run_bundled_worker(self, name, cargo_home, path):
        guard = self.root / "guard"
        guard.touch()
        plan = self.root / "campaign.json"
        stage = dict(triple=self.cfg["targets"][name]["triple"], suites={})
        C["write_json"](plan, dict(config=self.cfg, mode="rehearsal", stages={name: stage},
                                   guard_sha256=C["digest"](guard)))
        sha = C["pack"](self.root / "inputs.tgz", [("campaign.json", plan), ("cargo-home/registry/file", guard),
                         ("critx-workflow/" + self.cfg["targets"][C["LINUX"]]["guard"], guard)])
        env = dict(CARGO_HOME=cargo_home, RUSTUP_HOME="toolchains", PATH=os.pathsep.join(path))
        with contextlib.chdir(self.root), patch.dict(os.environ, env), patch.object(Path, "home", return_value=self.root), \
                patch.dict(C["worker"].__globals__, capture=lambda *args: f"host: {stage['triple']}".encode(),
                           select_runner=lambda *args: "runner", gates=lambda *args: None):
            C["worker"](name, sha)
            self.assertEqual(os.environ["CARGO_HOME"], str(self.root / "inputs/cargo-home"))
            self.assertEqual(os.environ["CARGO_NET_OFFLINE"], "true")
            self.assertEqual(os.environ["RUSTUP_HOME"], "toolchains")
            return os.environ["PATH"].split(os.pathsep)

    def test_worker_keeps_host_tools_when_switching_to_bundled_cargo_home(self):
        path = ["vcBin", "sdkBin", "bin", "commands"]
        original = self.root / "original"
        for name in (C["WINDOWS"], C["ARM_WINDOWS"]):
            discover = Mock()
            with self.subTest(target=name), patch.object(self, "root", self.root / name), \
                    patch.dict(C["worker"].__globals__, msvc=discover):
                self.root.mkdir()
                self.assertEqual(self.run_bundled_worker(name, str(original), path), [*path, str(original / "bin")])
                discover.assert_called_once_with(*C["msvc_args"](self.cfg["targets"][name]["triple"]))

    def test_worker_falls_back_to_default_cargo_bin_for_empty_home(self):
        self.assertEqual(self.run_bundled_worker(C["CONTAINER"], "", ["tools"]),
                         ["tools", str(self.root / ".cargo/bin")])

    def test_linux_worker_keeps_offline_advisories_and_existing_cargo_bin(self):
        original = self.root / "original"
        for home, directory in ((original, "advisory-dbs"), (self.root / ".cargo", "advisory-db")):
            db = home / directory
            (db / "crates").mkdir(parents=True)
            (db / "crates/entry").write_bytes(directory.encode())
            (db / "db.lock").touch()
        path = ["bin", str(original / "bin"), "tools"]
        actual = self.run_bundled_worker(C["LINUX"], str(original), path)
        bundled = self.root / "inputs/cargo-home"
        for directory in ("advisory-dbs", "advisory-db"):
            self.assertEqual((bundled / directory / "crates/entry").read_bytes(), directory.encode())
            self.assertFalse((bundled / directory / "db.lock").exists())
        self.assertEqual(actual, path)

    def test_archive_refuses_links_aliases_and_traversal(self):
        for index, names in enumerate([("../escape",), ("x", "X"), ("file",), ("c:/drive",), ("x/.ssh/key",)]):
            path = self.root / f"{index}.tgz"
            with tarfile.open(path, "w:gz") as archive:
                for name in names:
                    entry = tarfile.TarInfo(name)
                    if name == "file":
                        entry.type = tarfile.SYMTYPE
                        entry.linkname = "outside"
                    archive.addfile(entry)
            with self.assertRaises(ValueError):
                C["unpack"](path, C["digest"](path), self.root / str(index))

    def test_worker_runner_requires_allowed_exit_and_settled_guard(self):
        completion = dict(quiescent=True, wrapper_exit_code=2)
        api = dict(validate_admission=lambda *a, **kw: dict(state="admitted"), completion_path=lambda p: p,
                   validate_completion=lambda *a: completion)

        def execute(command, **kwargs):
            if "--admission-receipt" in command:
                C["write_json"](Path(command[command.index("--admission-receipt") + 1]), {})
            return SimpleNamespace(returncode=2)

        with patch.object(subprocess, "run", execute), patch.object(runpy, "run_path", return_value=api):
            linux = C["worker_runner"](C["LINUX"], self.root / "guard", self.root, self.cfg)
            container = C["worker_runner"](C["CONTAINER"], None, self.root, self.cfg)
            for name, run in (("linux", linux), ("container", container)):
                self.assertEqual(run(name, self.root, ["runner"], allowed_codes=(0, 2)), 2)
                with self.assertRaises(ValueError):
                    run(name + "-gate", self.root, ["gate"])
            for settled, code in ((False, 2), (True, 0)):
                completion.update(quiescent=settled, wrapper_exit_code=code)
                with self.assertRaisesRegex(ValueError, "guarded command"):
                    linux(f"guard-{code}", self.root, ["runner"], allowed_codes=(0, 2))

    def write_suite_attempt(self, exam, attempt="a1"):
        for role in ("discover", "test"):
            C["write_json"](self.root / f"{attempt}-{role}.json", dict(format="critx.run/1", outcome="completed"))
        C["write_json"](self.root / f"{attempt}-discover-check.json", dict(exit=0, outcome="pass", detail={}))
        detail = dict(recorded_failing_tests=[], unlisted_suites=[], limitation=None, examination=exam)
        C["write_json"](self.root / f"{attempt}-test-check.json", dict(exit=2, outcome="unknown", detail=detail))

    def test_suite_exit_checks_only_the_final_attempt(self):
        verify = C["verify_suite_exit"]
        stages = ["discover", "test"]
        verify(self.root, "foundation", stages, 0)
        self.write_suite_attempt(examination(IGNORED))
        self.write_suite_attempt(examination(OBSERVED, IGNORED), "a2")
        verify(self.root, "foundation", stages, 2)
        for code, roles in ((1, stages), (2, ["discover"]), (124, stages)):
            with self.subTest(code=code, roles=roles), self.assertRaisesRegex(ValueError, "runner exited"):
                verify(self.root, "foundation", roles, code)
        self.write_suite_attempt(examination(OBSERVED, IGNORED), "a3")
        (self.root / "a3-test-check.json").unlink()
        with self.assertRaises(FileNotFoundError):
            verify(self.root, "foundation", stages, 2)
        self.write_suite_attempt(examination(OBSERVED, IGNORED), "a4")
        with self.assertRaisesRegex(ValueError, "invalid runner attempts"):
            verify(self.root, "foundation", stages, 2)

    def test_suite_exit_rejects_other_obligations(self):
        for reason, exam in rejected_examinations():
            self.write_suite_attempt(exam)
            with self.subTest(reason=reason), self.assertRaises(ValueError):
                C["verify_suite_exit"](self.root, "foundation", ["discover", "test"], 2)

    def test_suite_exit_rejects_incomplete_or_refused_stages(self):
        for record, changes in (
            ("test", dict(outcome="timeout")),
            ("discover-check", dict(exit=2, outcome="unknown")),
            ("discover-check", dict(detail={"error": "refused"})),
            ("test-check", dict(exit=1, outcome="fail")),
            ("test-check", dict(exit=0, outcome="pass")),
            ("test-check", dict(detail={"refusals": ["missing input"]})),
            ("test-check", dict(detail={"limitation": "unreadable list"})),
            ("test-check", dict(detail={"unlisted_suites": ["binary"]})),
            ("test-check", dict(detail={"recorded_failing_tests": ["failed"]})),
        ):
            self.write_suite_attempt(examination(OBSERVED, IGNORED))
            path = self.root / f"a1-{record}.json"
            data = C["load_json"](path)
            if "detail" in changes:
                data["detail"].update(changes["detail"])
            else:
                data.update(changes)
            C["write_json"](path, data)
            with self.subTest(record=record, changes=changes), self.assertRaises(ValueError):
                C["verify_suite_exit"](self.root, "foundation", ["discover", "test"], 2)

    def suite_records(self, work, stage, suite, *, keep_attempt=False):
        source = work / ("attempt-" + suite)
        source.mkdir(parents=True)
        stages = stage["suites"][suite]
        cell = suite + "-test-cell"
        C["write_json"](source / "matrix.json", dict(catalog_sha256=stage["catalog_sha256"],
                        target=stage["triple"], suite=dict(id=suite, stages=stages), cell_id=cell))
        for role in stages:
            rid = "a1-" + role
            outputs = []
            if role in C["REPORTS"]:
                (source / rid).mkdir()
                report = source / rid / "report"
                report.write_bytes(b"fixture")
                outputs.append(dict(key=rid + "/report", byte_len=7, sha256=C["digest"](report)))
            C["write_json"](source / f"{rid}.json", dict(format="critx.run/1", id=rid, stage_id=role,
                            outcome="completed", target=stage["triple"], cell_id=cell, outputs=outputs))
            C["write_json"](source / f"{rid}-check.json", dict(exit=0, outcome="pass", detail={}))
        receipts = work / "receipts"
        receipts.mkdir(exist_ok=True)
        (receipts / f"{suite}.log").touch()
        if keep_attempt:
            return source
        C["runner_receipts"](source, suite, stages, receipts / suite, stage)
        shutil.rmtree(source)
        return receipts / suite

    def test_resume_partial_receipts_and_final_attempt_must_pass(self):
        name = C["LINUX"]
        prev = self.root / "previous"
        old = C["make_plan"](self.cfg, "release")
        old["guard_sha256"] = C["digest"](C["HERE"].parents[1] / self.cfg["targets"][name]["guard"])
        stage = old["stages"][name]
        receipt = self.suite_records(prev / name, stage, "foundation")
        attempt = self.suite_records(prev / name, stage, "regen-default", keep_attempt=True)
        pair = guard_pair(receipt.parent, "foundation")
        guard_pair(receipt.parent, "regen-default", code=2)
        exam = examination(OBSERVED, IGNORED)
        C["write_json"](attempt / "a1-test-check.json", dict(exit=2, outcome="unknown",
                        detail=dict(examination=exam, recorded_failing_tests=[], unlisted_suites=[])))
        output = self.root / "output"

        def recover(suite, code=0):
            with patch.object(subprocess, "run", cert_result(code, exam)):
                return C["recover_suite"](prev, name, suite, stage, old, output, self.cfg, GUARD_API, None)

        self.assertTrue(recover("foundation"))
        for path in pair:
            self.assertEqual((output / path.name).read_bytes(), path.read_bytes())
        self.assertTrue(recover("regen-default", 1))
        self.assertFalse(recover("mapping-render"))
        self.assertFalse((receipt / "cert.log").exists())
        self.assertTrue((output / "regen-default.log").is_file())
        self.assertEqual((output / "regen-default/junit.xml").read_bytes(), b"fixture")
        shutil.rmtree(output)
        with self.assertRaisesRegex(ValueError, "critx-cert refused"):
            recover("foundation", 2)
        with (receipt / "a1-test.json").open("ab") as record:
            record.write(b" ")
        with self.assertRaisesRegex(ValueError, "binding differs"):
            recover("foundation")
        (attempt / "a2-build-inputs.json").write_text("{}")
        with self.assertRaises(FileNotFoundError):
            recover("regen-default")
        (attempt / "a2-build-inputs.json").unlink()
        (attempt / "a1-diagram-smoke-check.json").unlink()
        with self.assertRaises(FileNotFoundError):
            recover("regen-default")
        self.assertFalse(output.exists())

    def test_linux_resume_requires_matching_guard_and_both_settled_receipts(self):
        name, suite = C["LINUX"], "workflow-node"
        prev, output = self.root / "previous", self.root / "output"
        old = C["make_plan"](self.cfg, "release")
        stage = old["stages"][name]
        receipts = self.suite_records(prev / name, stage, suite).parent
        args = (prev, name, suite, stage, old, output, self.cfg, GUARD_API, None)
        pin = C["digest"](C["HERE"].parents[1] / self.cfg["targets"][name]["guard"])
        old["guard_sha256"] = pin
        for missing in ((0, 1), (0,), (1,)):
            pair = guard_pair(receipts, suite)
            for index in missing:
                pair[index].unlink()
            with self.subTest(missing=missing), self.assertRaises(FileNotFoundError):
                C["recover_suite"](*args)
        guard_pair(receipts, suite, settled=False)
        with self.assertRaisesRegex(ValueError, "did not settle"):
            C["recover_suite"](*args)
        guard_pair(receipts, suite, code=1)
        with self.assertRaisesRegex(ValueError, "runner exited"):
            C["recover_suite"](*args)
        guard_pair(receipts, suite)
        for bad_pin in (None, "0" * 64):
            old["guard_sha256"] = bad_pin
            with self.subTest(pin=bad_pin), self.assertRaisesRegex(ValueError, "guard"):
                C["recover_suite"](*args)
        self.assertFalse(output.exists())
        old["guard_sha256"] = pin
        self.assertTrue(C["recover_suite"](*args))

    def test_worker_executes_only_pending_suites_and_cleans_up_scratch(self):
        name = C["LINUX"]
        work = self.root / "state/run" / name
        plan = C["make_plan"](self.cfg, "release")
        stage = plan["stages"][name]
        stage.update(suites={s: stage["suites"][s] for s in ("foundation", "regen-node")},
                     pending_suites=["regen-node"], gates=[])
        self.suite_records(work, stage, "foundation")
        guard = self.root / "guard"
        guard.touch()
        plan.update(keep_build_cache=True, config=self.cfg, guard_sha256=C["digest"](guard))
        C["write_json"](self.root / "campaign.json", plan)
        key = "critx-workflow/" + C["CATALOG"] + "suites/regen-node.toml"
        sha = C["pack"](work / "inputs.tgz", [("campaign.json", self.root / "campaign.json"),
                         ("critx-workflow/" + self.cfg["targets"][name]["guard"], guard),
                         (key, C["HERE"].parents[1] / C["CATALOG"] / "suites/regen-node.toml")])
        target = self.root / "state/build-cache" / name
        scratches = []

        def run(suite, cwd, args, **kwargs):
            self.assertEqual(suite, "regen-node")
            self.assertEqual(os.environ["CARGO_TARGET_DIR"], str(target))
            scratch = Path(args[args.index("--scratch") + 1])
            self.assertTrue((scratch / ".cargo/config.toml").is_file())
            scratches.append(scratch)
            self.suite_records(work, stage, suite, keep_attempt=True)
            return 0

        with contextlib.chdir(work), patch.dict(os.environ), patch.dict(C["worker"].__globals__,
                capture=lambda *a: f"host: {stage['triple']}".encode(), select_runner=lambda *a: "runner",
                worker_runner=lambda *a: run, gates=Mock(side_effect=AssertionError)):
            C["worker"](name, sha)
        scratch, = scratches
        if os.name != "nt":
            self.assertFalse(scratch.exists())
        self.assertTrue((target / "build-dir").is_dir())
        C["unpack"](work / "evidence.tgz", C["digest"](work / "evidence.tgz"), self.root / "returned")
        with patch.object(subprocess, "run", cert_result(0, {})):
            self.assertEqual(C["reconcile"](self.root / "returned", name, plan, sha), 1)

    def test_resume_filters_incomplete_and_failed_non_nextest_suites(self):
        name = C["CONTAINER"]
        stage = C["make_plan"](self.cfg, "release")["stages"][name]
        prev, output = self.root / "previous", self.root / "output"
        folder = self.suite_records(prev / name, stage, "regen-node", keep_attempt=True)
        check = folder / "a1-node-checks-check.json"
        args = (prev, name, "regen-node", stage, dict(stages={name: stage}), output, self.cfg, None, None)
        for row in (dict(exit=1, outcome="fail", detail={}), dict(exit=0, outcome="pass", detail={"error": "bad"})):
            C["write_json"](check, row)
            with self.assertRaises(ValueError):
                C["recover_suite"](*args)
        C["write_json"](check, dict(exit=0, outcome="pass", detail={}))
        matrix = C["load_json"](folder / "matrix.json")
        for overrides in (dict(target="other"), dict(catalog_sha256="unrelated")):
            C["write_json"](folder / "matrix.json", dict(matrix, **overrides))
            with self.assertRaises(ValueError):
                C["recover_suite"](*args)
        C["write_json"](folder / "matrix.json", matrix)
        with patch.object(subprocess, "run", side_effect=AssertionError):
            self.assertTrue(C["recover_suite"](*args))
            stage["suites"] = {"regen-node": stage["suites"]["regen-node"]}
            plan = dict(mode="release", stages={name: stage})
            C["write_json"](output / "stage.json", dict(name=name, mode="release", inputs_sha256="abc", **stage))
            self.assertEqual(C["reconcile"](output, name, plan, "abc"), 0)

    @unittest.skipIf(os.name == "nt", "flock is a controller primitive")
    def test_resume_remote_skips_transfer_and_merges_only_pending_suites(self):
        state = self.root / "state"
        state.mkdir()
        prev = self.impact_inputs().rename(state / "20000101T000000Z-first")
        name = C["WINDOWS"]
        wf = self.root / "critx-workflow"
        case = wf / C["CATALOG"] / "cases/unused.toml"
        case.touch()
        old = C["make_plan"](self.cfg, "release", workflow=wf)
        self.suite_records(prev / name, old["stages"][name], "foundation")
        C["write_json"](prev / "campaign.json", old)
        (prev / "inputs.tgz").unlink()
        C["pack"](prev / "inputs.tgz", C["campaign_inputs"](self.root, prev / "campaign.json", False))
        case.unlink()
        self.assertEqual(C["previous_run"](state, self.root, prev.name), prev)
        self.assertEqual(C["previous_run"](state, self.root, str(prev)), prev)
        for bad in (str(self.root), "missing", "../old"):
            with self.assertRaises(ValueError):
                C["previous_run"](state, self.root, bad)

        def preflight(args, cfg, plan, run):
            plan.update(commits={}, image_id=None)
            for key in ("guard.json", "guard.json.completion.json"):
                (run / key).touch()

        def dispatch(name, plan, work, sha, **options):
            stage = plan["stages"][name]
            self.assertEqual(stage["pending_suites"], ["regen-node"])
            remote = work / "guest"
            self.suite_records(remote, stage, "regen-node")
            result = C["finish_stage"](remote, name, plan, sha)
            (remote / "evidence.tgz").rename(work / "evidence.tgz")
            return result

        args = ["--mode", "release", "--root", str(self.root), "--state", str(state), "--resume-from", "latest",
                "--keep-build-cache", "--no-bundle-cargo-cache", "--stages", name, "--suites"]
        remote = Mock(side_effect=dispatch)
        boat = Mock(side_effect=lambda *a, **k: contextlib.nullcontext())
        with patch.dict(C["campaign"].__globals__, preflight=preflight, commits=lambda r: {}, remote_stage=remote,
                        winboat=boat), patch.object(os, "umask"), contextlib.redirect_stdout(io.StringIO()), \
                patch.object(subprocess, "run", cert_result(0, {})):
            for suites, pending in (("foundation", []), ("foundation,regen-node", ["regen-node"])):
                C["main"]([*args, suites])
                self.assertEqual(remote.call_count, len(pending))
                self.assertEqual(boat.call_count, len(pending))
                run = C["previous_run"](state, self.root, "latest")
                for key in ("campaign.json", "summary.json"):
                    record = C["load_json"](run / key)
                    self.assertTrue(record["incremental"])
                    self.assertFalse(record["release_authorized"])
                    self.assertEqual(record["selected_stages"], [name])
                    self.assertEqual(record["selected_suites"], suites.split(","))
                    self.assertEqual(record["reused_suites"][name], ["foundation"])
                    self.assertEqual(record["executed_suites"][name], pending)
                    self.assertEqual(record["reused_from"], prev.name)
                    self.assertIn("affected_packages", record["repo_graph_impact"])
                    self.assertEqual(record["reused_gates"], [])
                self.assertEqual(record["status"], "incremental_passed")
                self.assertEqual(C["digest"](run / name / "evidence.tgz"), record["stages"][name]["evidence_sha256"])
                self.assertEqual(C["load_json"](run / "bundle" / name / "foundation/matrix.json")["catalog_sha256"],
                                 old["stages"][name]["catalog_sha256"])
                prev = run

    def stage_bundle(self):
        name = C["WINDOWS"]
        stage = dict(triple="x86_64-pc-windows-msvc", suites={"foundation": ["discover", "test"]},
                     gates=["native-portable"])
        plan = dict(mode="rehearsal", stages={name: stage})
        bundle = self.root / "bundle"
        bundle.mkdir()
        src = self.root / "runner"
        for role in ("discover", "test"):
            rid = "a1-" + role
            (src / rid).mkdir(parents=True)
            file = src / rid / "report"
            if role == "discover":
                (src / rid / "local-discovery.json").write_bytes(b"unbound raw output")
            file.write_bytes(b"fixture")
            C["write_json"](src / (rid + ".json"), dict(
                format="critx.run/1", id=rid, stage_id=role, outcome="completed", target=stage["triple"],
                cell_id="foundation-1-x86_64-pc-windows-msvc-example",
                outputs=[dict(key=rid + "/report", byte_len=7, sha256=C["digest"](file))]))
        C["runner_receipts"](src, "foundation", stage["suites"]["foundation"], bundle / "foundation")
        C["write_json"](bundle / "stage.json", dict(name=name, mode=plan["mode"], inputs_sha256="pin", **stage))
        return bundle, name, plan

    def test_reconcile_counts_required_ignored_tests(self):
        bundle, name, plan = self.stage_bundle()
        exam = examination(OBSERVED, IGNORED, IGNORED, dict(IGNORED, required=False),
                           dict(IGNORED, required=False, reason="skipped"))
        ignored = {}
        with patch.object(subprocess, "run", cert_result(1, exam)):
            self.assertEqual(C["reconcile"](bundle, name, plan, "pin", ignored), 1)
        self.assertEqual(ignored, {"foundation": 2})
        self.assertEqual(C["load_json"](bundle / "foundation/cert.log"), exam)

    def test_reconcile_rejects_refusal_and_other_obligations(self):
        bundle, name, plan = self.stage_bundle()
        cases = [("refusal", 2, examination(OBSERVED, IGNORED)), ("timeout", 124, examination(OBSERVED, IGNORED))]
        cases.extend((reason, 1, exam) for reason, exam in rejected_examinations())
        for reason, code, exam in cases:
            ignored = {}
            with self.subTest(reason=reason), patch.object(subprocess, "run", cert_result(code, exam)):
                with self.assertRaises(ValueError):
                    C["reconcile"](bundle, name, plan, "pin", ignored)
                self.assertEqual(ignored, {})
            (bundle / "foundation/cert.log").unlink()

    def test_stage_reconciles_exact_reports_before_inventory(self):
        bundle, name, plan = self.stage_bundle()
        stage = plan["stages"][name]
        src = self.root / "runner"
        with patch.object(subprocess, "run", return_value=SimpleNamespace(returncode=0)) as call:
            with self.assertRaises(ValueError):
                C["reconcile"](bundle, name, plan, "stale")
            call.assert_not_called()
            self.assertEqual(C["reconcile"](bundle, name, plan, "pin"), 1)
            self.assertEqual(call.call_args.args[0], ["critx-cert", "test", "junit.xml", "--reader", "nextest-junit",
                                                      "--discovery", "discovery.json", "--format", "json"])
            self.assertNotIn("check", call.call_args.kwargs)
            for filename in ("discovery.json", "junit.xml"):
                report = bundle / "foundation" / filename
                self.assertEqual(report.read_bytes(), b"fixture")
                report.write_bytes(b"changed")
                with self.assertRaisesRegex(ValueError, "binding differs"):
                    C["reconcile"](bundle, name, plan, "pin")
                report.write_bytes(b"fixture")
            call.assert_called_once()
        stage_record = bundle / "foundation/a1-test.json"
        saved = stage_record.read_bytes()
        for data in (saved + b" ", saved.replace(b"completed", b"disrupted")):
            stage_record.write_bytes(data)
            with self.assertRaisesRegex(ValueError, "stage record binding"):
                C["reconcile"](bundle, name, plan, "pin")
        stage_record.write_bytes(saved.replace(stage["triple"].encode(), b"aarch64-pc-windows-msvc"))
        manifest = bundle / "foundation/records.json"
        pins = manifest.read_bytes()
        C["write_json"](manifest, C["record_bindings"](manifest.parent))
        with self.assertRaisesRegex(ValueError, "stage identity"):
            C["reconcile"](bundle, name, plan, "pin")
        stage_record.write_bytes(saved)
        manifest.write_bytes(pins)
        (src / "a1-discover/report").write_bytes(b"changed")
        with self.assertRaisesRegex(ValueError, "binding differs"):
            C["runner_receipts"](src, "foundation", stage["suites"]["foundation"], self.root / "substitution")
        seal = C["seal"](bundle)
        self.assertEqual(seal, C["digest"](bundle / "inventory.json"))
        inventory = C["load_json"](bundle / "inventory.json")
        self.assertEqual(inventory["format"], "critx.inventory/1")
        for entry in inventory["entries"]:
            self.assertEqual(entry["sha256"], C["digest"](bundle / entry["key"]))


if __name__ == "__main__":
    unittest.main()
