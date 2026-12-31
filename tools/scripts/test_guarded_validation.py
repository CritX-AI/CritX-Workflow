"""Finite policy checks; real cgroup enforcement is a separate native smoke."""
from copy import deepcopy
import importlib.util
import json
import os
from pathlib import Path
import sys
import stat
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch

spec = importlib.util.spec_from_file_location("guarded_validation", Path(__file__).with_name("guarded-validation.py"))
guard = importlib.util.module_from_spec(spec)
spec.loader.exec_module(guard)


class ValidationPolicy(unittest.TestCase):
    @staticmethod
    def scope():
        return {"machine_id": "a" * 32, "boot_id": "11111111-1111-1111-1111-111111111111",
                "invocation_id": "b" * 32, "cgroup": "/sys/fs/cgroup/test/" + guard.UNIT,
                "device": 1, "inode": 2}

    @staticmethod
    def unit(*, active=False, description="other-invocation"):
        return {"Description": description, "LoadState": "loaded" if active else "not-found",
                "ActiveState": "active" if active else "inactive", "SubState": "running" if active else "dead",
                "InvocationID": "b" * 32 if active else "", "ControlGroup": "/test/" + guard.UNIT if active else ""}

    def test_unknown_or_ambiguous_available_memory_refuses(self):
        for text in ("", "MemAvailable: max kB\n", "MemAvailable: 9 MB\n",
                     "MemAvailable: 8 kB\nMemAvailable: 9 kB\n", "MemAvailable: -1 kB\n"):
            with self.assertRaises(ValueError):
                guard.memory_available(text)
        self.assertEqual(guard.memory_available("MemTotal: 100 kB\nMemAvailable: 9 kB\n"), 9 * 1024)

    def test_job_cannot_consume_selected_reserve(self):
        maximum = 64 * guard.MIB
        reserve = guard.arguments(["--reserve-mib", "32", "--", "true"]).reserve_mib
        boundary = maximum + reserve * guard.MIB
        guard.require_headroom(boundary, maximum, reserve_mib=reserve)
        with self.assertRaises(ValueError):
            guard.require_headroom(boundary - 1, maximum, reserve_mib=reserve)

    def test_selected_reserve_at_admission_and_inside_service(self):
        args = guard.arguments(["--reserve-mib", "4096", "--", "true"])
        self.assertEqual(args.memory_mib, 8192)
        maximum = args.memory_mib * guard.MIB
        with patch.object(guard, "select_slot", return_value=guard.UNIT), \
             patch.object(guard, "occupied_headroom", return_value=0), \
             patch.object(guard, "memory_available", return_value=maximum + 256 * guard.MIB):
            with self.assertRaisesRegex(guard.Unavailable, "--memory-mib or --reserve-mib"):
                guard.admit(args, maximum)
            guard.admit(guard.arguments(["--", "true"]), maximum)
        with patch.object(guard, "admit"), patch.object(guard, "manager_environment", return_value={"XDG_RUNTIME_DIR": "/test"}), \
             patch.object(guard.subprocess, "Popen", side_effect=OSError("test launch")) as launch, \
             self.assertRaisesRegex(OSError, "test launch"):
            guard.main(["--reserve-mib", "4096", "--", "true"])
        command = launch.call_args.args[0]
        inside = guard.arguments(command[command.index("--inside"):])
        with patch.object(guard, "verify_boundary", side_effect=ValueError("test boundary")) as verify, \
             patch.object(guard, "admission_receipt"), self.assertRaisesRegex(ValueError, "test boundary"):
            guard._run_guard(inside)
        verify.assert_called_once_with(maximum, guard.UNIT, 4096)

    def test_negative_reserve_is_usage_error(self):
        with patch("sys.stderr"), self.assertRaises(SystemExit) as error:
            guard.arguments(["--reserve-mib", "-1", "--", "true"])
        self.assertEqual(error.exception.code, 2)

    def test_cache_daemon_and_credential_environment_do_not_escape_job_policy(self):
        selected = guard.selected_environment({"PATH": "/usr/bin", "HOME": "/home/test",
            "RUSTC_WRAPPER": "/daemon/client", "RUSTC_WORKSPACE_WRAPPER": "/other/client",
            "CARGO_BUILD_JOBS": "64", "RUST_TEST_THREADS": "64", "MISTRAL_API_KEY": "private",
            "LD_PRELOAD": "/unselected/loader", "DBUS_SESSION_BUS_ADDRESS": "private-session"})
        self.assertEqual(selected["RUSTC_WRAPPER"], "")
        self.assertEqual(selected["RUSTC_WORKSPACE_WRAPPER"], "")
        for key in ("MISTRAL_API_KEY", "LD_PRELOAD", "DBUS_SESSION_BUS_ADDRESS"):
            self.assertNotIn(key, selected)
        self.assertEqual(selected["PATH"], "/usr/bin")
        self.assertEqual(selected["HOME"], "/home/test")

    def test_rustup_cannot_install_or_check_updates_inside_validation(self):
        selected = guard.selected_environment({"RUSTUP_AUTO_INSTALL": "1", "RUSTUP_NO_UPDATE_CHECK": "0", "CARGO_NET_OFFLINE": "true"})
        self.assertEqual(selected["RUSTUP_AUTO_INSTALL"], "0")
        self.assertEqual(selected["RUSTUP_NO_UPDATE_CHECK"], "1")
        self.assertEqual(selected["CARGO_NET_OFFLINE"], "true")

    def test_receipt_is_exclusive_and_updates_only_its_original_guard(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory).resolve() / "receipt.json"
            args = SimpleNamespace(admission_receipt=path, receipt_token="1" * 32, memory_mib=8192, seconds=1800)
            guard.admission_receipt(args, "preparing", create=True)
            with self.assertRaises(ValueError):
                guard.admission_receipt(args, "preparing", create=True)
            wrong = deepcopy(args)
            wrong.receipt_token = "2" * 32
            before = path.read_bytes()
            with self.assertRaises(ValueError):
                guard.admission_receipt(wrong, "admitted")
            self.assertEqual(path.read_bytes(), before)
            guard.admission_receipt(args, "admitted", scope=self.scope())
            record = json.loads(path.read_text())
            self.assertEqual(record["state"], "admitted")
            self.assertIsNone(record["candidate_started"])

    def test_resource_refusal_receipt_cannot_be_confused_with_candidate_output(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory).resolve()
            path = root / "receipt.json"
            with patch.object(guard, "require_idle_unit"), patch.object(guard, "memory_available", return_value=0), patch.object(guard.subprocess, "Popen") as launch:
                with self.assertRaises(ValueError):
                    guard.main(["--memory-mib", "8192", "--admission-receipt", str(path), "--", sys.executable, "-c", "print('admitted')"])
            launch.assert_not_called()
            record = json.loads(path.read_text())
            self.assertEqual(record["state"], "blocked")
            self.assertIs(record["candidate_started"], False)
            self.assertEqual(record["reason"], "memory_unavailable")

    def test_busy_or_unobservable_service_never_admits_dispatch(self):
        for code, output, failure in ((0, "loaded\n", BlockingIOError),
                                      (1, "", ValueError), (2, "not-found\n", ValueError)):
            with self.subTest(code=code, output=output), patch.object(
                guard.subprocess, "run", return_value=SimpleNamespace(returncode=code, stdout=output)
            ), patch.object(guard, "manager_environment", return_value={}), self.assertRaises(failure):
                guard.require_idle_unit()

    def test_a_free_second_slot_admits_while_the_first_is_taken(self):
        states = {guard.SLOT_UNITS[0]: "loaded\n", guard.SLOT_UNITS[1]: "not-found\n"}
        def show(command, **_):
            return SimpleNamespace(returncode=0, stdout=states[command[3]])
        with patch.object(guard.subprocess, "run", side_effect=show), patch.object(guard, "manager_environment", return_value={}):
            self.assertEqual(guard.select_slot(), guard.SLOT_UNITS[1])
            states[guard.SLOT_UNITS[0]] = "not-found\n"
            self.assertEqual(guard.select_slot(), guard.SLOT_UNITS[0])

    def test_every_slot_taken_declines_with_the_message_callers_recognise(self):
        with patch.object(guard.subprocess, "run", return_value=SimpleNamespace(returncode=0, stdout="loaded\n")), \
                patch.object(guard, "manager_environment", return_value={}):
            with self.assertRaises(BlockingIOError) as raised:
                guard.select_slot()
        self.assertIn("already loaded or has a fragment file", str(raised.exception))

    def test_waiting_guard_retries_a_busy_admission_until_it_is_free(self):
        args = guard.arguments(["--memory-mib", "64", "--wait-seconds", "60", "--", "true"])
        attempts = []
        def admit(_args, _maximum):
            attempts.append(1)
            if len(attempts) < 3:
                raise BlockingIOError("Validation service already loaded or has a fragment file; no job started")
        clock = iter(range(0, 1000, 15))
        with patch.object(guard, "admit", side_effect=admit), patch.object(guard.time, "sleep"), \
                patch.object(guard.time, "monotonic", side_effect=lambda: next(clock)), \
                patch.object(guard.shutil, "which", return_value=None):
            with self.assertRaises(ValueError) as raised:
                guard._run_guard(args)
        self.assertEqual(len(attempts), 3)
        self.assertIn("executable is unavailable", str(raised.exception))

    def test_waiting_guard_declines_with_the_recognised_message_after_its_deadline(self):
        args = guard.arguments(["--memory-mib", "64", "--wait-seconds", "30", "--", "true"])
        clock = iter(range(0, 1000, 10))
        with patch.object(guard, "admit", side_effect=guard.Unavailable("Insufficient available RAM for the job ceiling and selected reserve; no job started")), \
                patch.object(guard.time, "sleep") as sleep, patch.object(guard.time, "monotonic", side_effect=lambda: next(clock)):
            with self.assertRaises(ValueError) as raised:
                guard._run_guard(args)
        self.assertIn("Insufficient available RAM", str(raised.exception))
        self.assertLessEqual(sleep.call_count, 2)

    def test_malformed_state_never_waits(self):
        args = guard.arguments(["--memory-mib", "64", "--wait-seconds", "600", "--", "true"])
        with patch.object(guard, "admit", side_effect=ValueError("MemAvailable is unavailable or malformed; validation refused")), \
                patch.object(guard.time, "sleep") as sleep:
            with self.assertRaises(ValueError):
                guard._run_guard(args)
        sleep.assert_not_called()

    def test_controller_receipts_keep_immediate_refusal_and_others_wait_by_default(self):
        self.assertEqual(guard.arguments(["--", "true"]).wait_seconds, guard.DEFAULT_WAIT_SECONDS)
        self.assertEqual(guard.arguments(["--admission-receipt", "/x/a.json", "--", "true"]).wait_seconds, 0)
        self.assertEqual(guard.arguments(["--admission-receipt", "/x/a.json", "--wait-seconds", "90", "--", "true"]).wait_seconds, 90)

    def test_running_slots_reserve_what_they_may_still_claim(self):
        output = "LoadState=loaded\nMemoryMax=%d\nMemoryCurrent=%d\n" % (8192 * guard.MIB, 1024 * guard.MIB)
        with patch.object(guard.subprocess, "run", return_value=SimpleNamespace(returncode=0, stdout=output)), \
                patch.object(guard, "manager_environment", return_value={}):
            occupied = guard.occupied_headroom([guard.SLOT_UNITS[0]])
        self.assertEqual(occupied, 7168 * guard.MIB)
        maximum = 8192 * guard.MIB
        boundary = maximum + guard.RESERVE_MIB * guard.MIB + occupied
        guard.require_headroom(boundary, maximum, occupied)
        with self.assertRaises(ValueError):
            guard.require_headroom(boundary - 1, maximum, occupied)
        free = SimpleNamespace(returncode=0, stdout="LoadState=not-found\nMemoryMax=infinity\n")
        with patch.object(guard.subprocess, "run", return_value=free), patch.object(guard, "manager_environment", return_value={}):
            self.assertEqual(guard.slot_headroom(guard.SLOT_UNITS[1]), 0)
        unbounded = SimpleNamespace(returncode=0, stdout="LoadState=loaded\nMemoryMax=infinity\nMemoryCurrent=0\n")
        with patch.object(guard.subprocess, "run", return_value=unbounded), patch.object(guard, "manager_environment", return_value={}), \
                self.assertRaises(ValueError):
            guard.slot_headroom(guard.SLOT_UNITS[1])

    def test_receipts_bind_their_own_slot_and_no_other_unit(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "admission.json"
            args = SimpleNamespace(admission_receipt=path, receipt_token="1" * 32, memory_mib=8192, seconds=1800,
                                   unit=guard.SLOT_UNITS[1])
            guard.admission_receipt(args, "preparing", create=True)
            self.assertEqual(guard.validate_admission(json.loads(path.read_text()))["unit"], guard.SLOT_UNITS[1])
        scope = {**self.scope(), "cgroup": "/sys/fs/cgroup/test/" + guard.SLOT_UNITS[1]}
        base = {"format": guard.ADMISSION_FORMAT, "guard_id": "1" * 32, "state": "admitted", "candidate_started": None,
                "reason": None, "memory_mib": 8192, "seconds": 1800, "unit": guard.SLOT_UNITS[1],
                "description": "critx-validation-" + "1" * 32, "scope": scope}
        guard.validate_admission(base)
        for change in ({"unit": "critx-validation-3.service"},
                       {"scope": {**scope, "cgroup": "/sys/fs/cgroup/test/" + guard.SLOT_UNITS[0]}}):
            with self.subTest(change=change), self.assertRaises(ValueError):
                guard.validate_admission({**base, **change})

    def test_only_the_inside_invocation_names_its_slot(self):
        receipt = ["--admission-receipt", "/nonexistent/receipt.json", "--receipt-token", "a" * 32]
        self.assertEqual(guard.arguments(["--inside", *receipt, "--slot-unit", guard.SLOT_UNITS[1], "--", "true"]).unit,
                         guard.SLOT_UNITS[1])
        self.assertEqual(guard.arguments(["--inside", *receipt, "--", "true"]).unit, guard.SLOT_UNITS[0])
        for argv in (["--slot-unit", guard.SLOT_UNITS[1], "--", "true"],
                     ["--inside", *receipt, "--slot-unit", "critx-validation-3.service", "--", "true"]):
            with self.subTest(argv=argv), patch("sys.stderr"), self.assertRaises(SystemExit):
                guard.arguments(argv)

    def test_a_job_verifies_the_cgroup_of_its_own_slot(self):
        text = "0::/user.slice/app.slice/" + guard.SLOT_UNITS[1] + "\n"
        with patch.object(guard.Path, "read_text", return_value=text):
            self.assertTrue(str(guard.cgroup_directory(guard.SLOT_UNITS[1])).endswith(guard.SLOT_UNITS[1]))
            with self.assertRaises(ValueError):
                guard.cgroup_directory(guard.SLOT_UNITS[0])

    def test_manager_uses_private_native_bus_not_candidate_environment(self):
        uid = os.getuid()
        runtime = Path("/run/user") / str(uid)
        def native_info(path):
            return SimpleNamespace(st_uid=uid if path in (runtime, runtime / "bus") else 0,
                st_mode=(stat.S_IFSOCK | 0o666) if path.name == "bus" else
                        stat.S_IFDIR | (0o700 if path == runtime else 0o755))
        with patch.dict(os.environ, {"XDG_RUNTIME_DIR": "/candidate", "DBUS_SESSION_BUS_ADDRESS": "tcp:foreign"}), \
                patch.object(guard.Path, "lstat", autospec=True, side_effect=native_info):
            observed = guard.manager_environment()
            self.assertEqual(observed, {"PATH": "/usr/bin:/bin", "LC_ALL": "C", "XDG_RUNTIME_DIR": str(runtime)})
        for bad in (runtime, runtime / "bus"):
            def unsafe_info(path):
                return SimpleNamespace(st_uid=uid, st_mode=stat.S_IFLNK | 0o777) if path == bad else native_info(path)
            with self.subTest(path=bad), patch.object(guard.Path, "lstat", autospec=True, side_effect=unsafe_info):
                with self.assertRaises(ValueError):
                    guard.manager_environment()

    def test_dispatch_race_uses_native_ownership_not_stderr(self):
        for owns_live_unit in (False, True):
            with self.subTest(owns_live_unit=owns_live_unit), tempfile.TemporaryDirectory() as directory:
                path = Path(directory) / "admission.json"
                args = SimpleNamespace(admission_receipt=path, receipt_token="1" * 32, memory_mib=8192, seconds=1800)
                guard.admission_receipt(args, "preparing", create=True)
                guard.admission_receipt(args, "dispatching")
                description = "critx-validation-" + args.receipt_token
                observed = {"unit": self.unit(active=True, description=description if owns_live_unit else "foreign-guard"), "scope": None}
                with patch.object(guard, "lifetime_observation", return_value=observed):
                    code = guard.finish_guard(args, description, 1)
                admission = guard.validate_admission(json.loads(path.read_text()))
                self.assertEqual(admission["state"], "dispatching" if owns_live_unit else "blocked")
                completion = json.loads(guard.completion_path(path).read_text())
                self.assertIs(completion["quiescent"], not owns_live_unit)
                self.assertEqual(code, 125 if owns_live_unit else 1)

    def test_admitted_wrapper_exit_cannot_hide_a_live_scope(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "admission.json"
            args = SimpleNamespace(admission_receipt=path, receipt_token="1" * 32, memory_mib=8192, seconds=1800)
            guard.admission_receipt(args, "preparing", create=True)
            guard.admission_receipt(args, "admitted", scope=self.scope())
            admission = json.loads(path.read_text())
            scope = {key: admission["scope"][key] for key in ("machine_id", "boot_id", "device", "inode")}
            observed = {"unit": self.unit(active=True), "scope": {**scope, "state": "same", "populated": 1}}
            self.assertFalse(guard.quiescence_decision(admission, observed)[0])
            observed["scope"]["populated"] = 0
            self.assertFalse(guard.quiescence_decision(admission, observed)[0])
            observed["unit"] = self.unit()
            self.assertTrue(guard.quiescence_decision(admission, observed)[0])
            observed["scope"].update(state="replaced", device=None, inode=None, populated=None)
            with self.assertRaises(ValueError):
                guard.quiescence_decision(admission, observed)
            observed["scope"].update(state="boot_changed", boot_id=["not-a-boot-id"])
            with self.assertRaises(ValueError):
                guard.quiescence_decision(admission, observed)

    def test_guard_completion_cannot_be_rebound_to_another_invocation(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "admission.json"
            args = SimpleNamespace(admission_receipt=path, receipt_token="1" * 32, memory_mib=8192, seconds=1800)
            guard.admission_receipt(args, "preparing", create=True)
            before = path.read_bytes()
            with self.assertRaises(ValueError):
                guard.finish_guard(args, "critx-validation-" + "2" * 32, 0)
            self.assertEqual(path.read_bytes(), before)
            self.assertFalse(guard.completion_path(path).exists())

    def test_cancellation_cannot_follow_a_reused_scope_path(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            original = root / "original"
            original.mkdir()
            (original / "cgroup.kill").write_bytes(b"old")
            info = original.stat()
            scope = {**self.scope(), "device": info.st_dev, "inode": info.st_ino}
            path = root / "admission.json"
            args = SimpleNamespace(admission_receipt=path, receipt_token="1" * 32, memory_mib=8192, seconds=1800)
            guard.admission_receipt(args, "preparing", create=True)
            guard.admission_receipt(args, "admitted", scope=scope)
            admission = json.loads(path.read_text())
            open_file = os.open
            def replace_after_open(name, flags, *args, **kwargs):
                if name == scope["cgroup"]:
                    descriptor = open_file(original, flags)
                    original.rename(root / "retired")
                    original.mkdir()
                    (original / "cgroup.kill").write_bytes(b"unrelated")
                    return descriptor
                return open_file(name, flags, *args, **kwargs)
            with patch.object(guard, "host_identity", return_value={key: scope[key] for key in ("machine_id", "boot_id")}), \
                    patch.object(guard.os, "open", side_effect=replace_after_open):
                self.assertTrue(guard.terminate_scope(admission))
            self.assertEqual((original / "cgroup.kill").read_bytes(), b"unrelated")
            self.assertEqual((root / "retired/cgroup.kill").read_bytes()[:1], b"1")

    def test_linked_admission_receipt_cannot_overwrite_another_file(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory).resolve()
            original = root / "keep"
            original.write_bytes(b"original")
            linked = root / "receipt"
            linked.symlink_to(original)
            args = SimpleNamespace(admission_receipt=linked, receipt_token="1" * 32, memory_mib=8192, seconds=1800)
            with self.assertRaises(ValueError):
                guard.admission_receipt(args, "preparing", create=True)
            self.assertEqual(original.read_bytes(), b"original")


if __name__ == "__main__":
    unittest.main()
