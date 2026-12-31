#!/usr/bin/env python3
"""Run one local validation tree in a verified Linux user-service memory boundary."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import signal
import stat
import subprocess
import sys
import tempfile
import time
import uuid

MIB = 1024 * 1024
# Each validation slot owns one systemd user unit.
SLOT_UNITS = ("critx-validation.service", "critx-validation-2.service")
UNIT = SLOT_UNITS[0]
MAX_MEMORY_MIB = 16384
RESERVE_MIB = 256
MAX_LOCKED_BYTES = 64 * MIB
CANCELLATION_POLICY = "inode-bound-cgroup-fd/1"
ADMISSION_FORMAT = "critx.guard-admission/2"
ADMISSION_REASONS = frozenset(("boundary_refused", "memory_unavailable",
                              "executable_unavailable", "dispatch_unavailable",
                              "validation_service_unavailable", "dispatch_not_admitted"))
UNIT_FIELDS = frozenset(("Description", "LoadState", "ActiveState", "SubState", "InvocationID", "ControlGroup"))
SCOPE_FIELDS = frozenset(("machine_id", "boot_id", "invocation_id", "cgroup", "device", "inode"))
BOOT_ID = r"[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}"
ENVIRONMENT_KEYS = (
    "HOME", "PATH", "LANG", "LC_ALL", "TMPDIR", "CARGO_HOME", "RUSTUP_HOME",
    "CARGO_TARGET_DIR", "CARGO_BUILD_BUILD_DIR", "DISPLAY", "WAYLAND_DISPLAY",
    "XAUTHORITY", "XDG_RUNTIME_DIR", "CARGO_NET_OFFLINE",
)
BUILD_ENVIRONMENT = {
    "CARGO_BUILD_JOBS": "8", "RUST_TEST_THREADS": "4", "RAYON_NUM_THREADS": "8",
    "TOKIO_WORKER_THREADS": "4",
    "CMAKE_BUILD_PARALLEL_LEVEL": "8", "MAKEFLAGS": "-j8",
    "CARGO_PROFILE_DEV_DEBUG": "0", "CARGO_PROFILE_TEST_DEBUG": "0",
    # A pre-existing cache daemon can launch compilers outside this cgroup.
    "RUSTC_WRAPPER": "", "RUSTC_WORKSPACE_WRAPPER": "",
    "RUSTUP_AUTO_INSTALL": "0", "RUSTUP_NO_UPDATE_CHECK": "1",
    # A validated tree stays as checked out: product scripts run by tests write no __pycache__ into it.
    "PYTHONDONTWRITEBYTECODE": "1",
}


def memory_available(source):
    values = [line.split() for line in source.splitlines() if line.startswith("MemAvailable:")]
    if len(values) != 1 or len(values[0]) != 3 or values[0][2] != "kB" or not values[0][1].isdigit():
        raise ValueError("MemAvailable is unavailable or malformed; validation refused")
    return int(values[0][1]) * 1024


class Unavailable(ValueError):
    """A transient admission refusal (slot or memory unavailable) that a waiting guard retries."""


DEFAULT_WAIT_SECONDS = 1800
WAIT_POLL_SECONDS = 15


def require_headroom(available, maximum, occupied=0, *, reserve_mib=RESERVE_MIB):
    """Available RAM must cover the job's ceiling, the selected reserve and what the jobs already running
    in other slots may still claim (their ceilings less what they use), so all slots together stay bounded."""
    if available < maximum + reserve_mib * MIB + occupied:
        raise Unavailable("Insufficient available RAM for the job ceiling and selected reserve; lower --memory-mib or --reserve-mib; no job started")


def slot_headroom(unit):
    """What the job in one slot may still claim: its MemoryMax less its MemoryCurrent; 0 for a free slot."""
    observed = subprocess.run(
        ["/usr/bin/systemctl", "--user", "show", unit, "--property=LoadState",
         "--property=MemoryMax", "--property=MemoryCurrent"],
        stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
        text=True, timeout=10, env=manager_environment())
    if observed.returncode not in (0, 1) or len(observed.stdout) > 4096:
        raise ValueError("Validation slot memory is unobservable; no job started")
    value = dict(line.partition("=")[::2] for line in observed.stdout.splitlines() if "=" in line)
    if value.get("LoadState") == "not-found":
        return 0
    ceiling, current = value.get("MemoryMax", ""), value.get("MemoryCurrent", "")
    if not ceiling.isdigit():
        raise ValueError("A running validation slot has no memory ceiling; no job started")
    used = int(current) if current.isdigit() else 0
    return max(0, int(ceiling) - used)


def occupied_headroom(units):
    return sum(slot_headroom(unit) for unit in units)


def selected_environment(environment):
    selected = {key: environment[key] for key in ENVIRONMENT_KEYS if key in environment}
    selected.update(BUILD_ENVIRONMENT)
    return selected


def manager_environment():
    # Transport children intentionally have no session environment. Derive the
    # local user bus from account custody, never from candidate-supplied DBus.
    uid = os.getuid()
    runtime = Path("/run/user") / str(uid)
    for parent in (runtime, *runtime.parents):
        info = parent.lstat()
        if (not stat.S_ISDIR(info.st_mode) or info.st_uid not in (0, uid)
                or info.st_mode & 0o022):
            raise ValueError("Unsafe user-manager runtime ancestry")
        if parent == runtime and (info.st_uid != uid or info.st_mode & 0o077):
            raise ValueError("User-manager runtime directory is not private to this account")
    bus = (runtime / "bus").lstat()
    if not stat.S_ISSOCK(bus.st_mode) or bus.st_uid != uid:
        raise ValueError("Native account user-manager socket unavailable")
    return {"PATH": "/usr/bin:/bin", "LC_ALL": "C", "XDG_RUNTIME_DIR": str(runtime)}


def _private_record_path(value):
    path = Path(value)
    if not path.is_absolute() or ".." in path.parts or any(ord(c) < 32 for c in str(path)):
        raise ValueError("Admission record needs a safe absolute owned path")
    for parent in (path, *path.parents):
        try:
            info = parent.lstat()
        except FileNotFoundError:
            continue
        if stat.S_ISLNK(info.st_mode) or info.st_uid not in (0, os.getuid()):
            raise ValueError("Admission record custody is unsafe")
        if stat.S_ISREG(info.st_mode) and info.st_nlink != 1:
            raise ValueError("Hard-linked admission record refused")
        if info.st_mode & 0o022 and not (stat.S_ISDIR(info.st_mode) and info.st_uid == 0 and info.st_mode & stat.S_ISVTX):
            raise ValueError("Writable admission record ancestry refused")
    if not path.parent.is_dir():
        raise ValueError("Admission record parent must already exist")
    parent = path.parent.stat()
    if parent.st_uid != os.getuid() or parent.st_mode & 0o077:
        raise ValueError("Admission record parent must be private to the current account")
    return path


def _record(path):
    path = _private_record_path(path)
    info = path.stat()
    if not stat.S_ISREG(info.st_mode) or info.st_uid != os.getuid() or info.st_mode & 0o077 or info.st_size > 16384:
        raise ValueError("Unsafe or over-bound admission record")
    def unique(items):
        value = {}
        for key, item in items:
            if key in value:
                raise ValueError("Duplicate admission record key")
            value[key] = item
        return value
    return json.loads(path.read_text(encoding="utf-8"), object_pairs_hook=unique,
                      parse_constant=lambda _: (_ for _ in ()).throw(ValueError("Non-finite admission record")))


def validate_admission(value, *, memory_mib=None, seconds=None):
    fields = {"format", "guard_id", "state", "candidate_started", "reason", "memory_mib",
              "seconds", "unit", "description", "scope"}
    if not isinstance(value, dict) or set(value) != fields or value["format"] != ADMISSION_FORMAT:
        raise ValueError("Malformed guard admission record")
    guard_id = value["guard_id"]
    if not isinstance(guard_id, str) or not re.fullmatch("[0-9a-f]{32}", guard_id):
        raise ValueError("Malformed guard identity")
    if value["unit"] not in SLOT_UNITS or value["description"] != "critx-validation-" + guard_id:
        raise ValueError("Guard unit ownership differs")
    for key, expected, low, high in (("memory_mib", memory_mib, 64, MAX_MEMORY_MIB), ("seconds", seconds, 1, 3600)):
        if type(value[key]) is not int or not low <= value[key] <= high or expected is not None and value[key] != expected:
            raise ValueError("Guard native limits differ")
    state, reason = value["state"], value["reason"]
    if not isinstance(state, str) or state not in {"preparing", "dispatching", "admitted", "blocked"}:
        raise ValueError("Unknown guard admission state")
    if state == "blocked":
        if not isinstance(reason, str) or reason not in ADMISSION_REASONS:
            raise ValueError("Unknown guard refusal reason")
    elif reason is not None:
        raise ValueError("Only a refused guard carries a refusal reason")
    if value["candidate_started"] is not (False if state in {"preparing", "blocked"} else None):
        raise ValueError("Guard admission does not establish command execution")
    scope = value["scope"]
    if state != "admitted":
        if scope is not None:
            raise ValueError("Unadmitted guard cannot bind an execution scope")
    else:
        if not isinstance(scope, dict) or set(scope) != SCOPE_FIELDS:
            raise ValueError("Admitted guard lacks its exact native scope")
        for key in ("machine_id", "invocation_id"):
            if not isinstance(scope[key], str) or not re.fullmatch("[0-9a-f]{32}", scope[key]):
                raise ValueError("Malformed native scope identity")
        if not isinstance(scope["boot_id"], str) or not re.fullmatch(BOOT_ID, scope["boot_id"]):
            raise ValueError("Malformed native boot identity")
        path = scope["cgroup"]
        if (not isinstance(path, str) or not path.startswith("/sys/fs/cgroup/") or not path.endswith("/" + value["unit"])
                or any(part in ("", ".", "..") for part in path.split("/")[1:]) or any(ord(c) < 32 for c in path)):
            raise ValueError("Native cgroup path escaped the fixed guard")
        if any(type(scope[key]) is not int or scope[key] < 0 for key in ("device", "inode")):
            raise ValueError("Malformed native cgroup identity")
    return value


def _write_record(path, value, *, create):
    path = _private_record_path(path)
    raw = (json.dumps(value, sort_keys=True, separators=(",", ":")) + "\n").encode()
    if len(raw) > 16384:
        raise ValueError("Guard record exceeds its byte bound")
    fd, name = tempfile.mkstemp(prefix=".guard-receipt-", dir=path.parent)
    try:
        with os.fdopen(fd, "wb") as stream:
            stream.write(raw)
            stream.flush()
            os.fsync(stream.fileno())
        if create:
            os.link(name, path)
            os.unlink(name)
        else:
            _private_record_path(path)
            os.replace(name, path)
        directory = os.open(path.parent, os.O_RDONLY | os.O_DIRECTORY)
        try:
            os.fsync(directory)
        finally:
            os.close(directory)
    finally:
        if os.path.exists(name):
            os.unlink(name)


def admission_receipt(args, state, reason=None, *, create=False, scope=None):
    if args.admission_receipt is None:
        return
    path = _private_record_path(args.admission_receipt)
    if create:
        if path.exists():
            raise ValueError("Admission receipt already exists; it is never adopted or overwritten")
    else:
        previous = validate_admission(_record(path), memory_mib=args.memory_mib, seconds=args.seconds)
        if previous["guard_id"] != args.receipt_token:
            raise ValueError("Admission receipt belongs to a different guard invocation")
    value = validate_admission({
        "format": ADMISSION_FORMAT, "guard_id": args.receipt_token, "state": state,
        "candidate_started": False if state in ("preparing", "blocked") else None,
        "reason": reason, "memory_mib": args.memory_mib, "seconds": args.seconds,
        "unit": getattr(args, "unit", None) or UNIT, "description": "critx-validation-" + args.receipt_token, "scope": scope})
    _write_record(path, value, create=create)


def host_identity():
    machine = Path("/etc/machine-id").read_text().strip()
    boot = Path("/proc/sys/kernel/random/boot_id").read_text().strip()
    if not re.fullmatch("[0-9a-f]{32}", machine) or not re.fullmatch(BOOT_ID, boot):
        raise ValueError("Native host identity unavailable")
    return {"machine_id": machine, "boot_id": boot}


def capture_scope(group):
    identity = host_identity()
    invocation = os.environ.get("INVOCATION_ID", "")
    if not re.fullmatch("[0-9a-f]{32}", invocation):
        raise ValueError("Native systemd invocation identity unavailable")
    info = group.stat()
    if not (group / "cgroup.kill").is_file() or not os.access(group / "cgroup.kill", os.W_OK):
        raise ValueError("Owned cgroup termination capability is unavailable")
    return {**identity, "invocation_id": invocation, "cgroup": str(group),
            "device": info.st_dev, "inode": info.st_ino}


def terminate_scope(admission):
    """Kill through an inode-bound directory FD, never a reused systemd unit name."""
    validate_admission(admission)
    scope = admission["scope"]
    if scope is None:
        return False
    identity = host_identity()
    if any(identity[key] != scope[key] for key in ("machine_id", "boot_id")):
        raise ValueError("Cancellation scope belongs to another host or boot")
    try:
        directory = os.open(scope["cgroup"], os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
    except FileNotFoundError:
        return False
    try:
        info = os.fstat(directory)
        if (info.st_dev, info.st_ino) != (scope["device"], scope["inode"]):
            raise ValueError("Cancellation scope was replaced; no unrelated group is stopped")
        descriptor = os.open("cgroup.kill", os.O_WRONLY | os.O_NOFOLLOW, dir_fd=directory)
        try:
            os.write(descriptor, b"1")
        finally:
            os.close(descriptor)
    finally:
        os.close(directory)
    return True


def validate_unit_observation(value):
    if (not isinstance(value, dict) or set(value) != UNIT_FIELDS
            or any(not isinstance(item, str) or len(item) > 4096 for item in value.values())):
        raise ValueError("Malformed native unit observation")
    if value["LoadState"] not in {"loaded", "not-found", "error", "masked", "stub", "merged", "bad-setting"}:
        raise ValueError("Unknown native unit load state")
    if value["ActiveState"] not in {"active", "inactive", "failed", "activating", "deactivating", "reloading", "maintenance", "refreshing"}:
        raise ValueError("Unknown native unit active state")
    if value["InvocationID"] and not re.fullmatch("[0-9a-f]{32}", value["InvocationID"]):
        raise ValueError("Malformed native unit invocation identity")
    return value


def unit_observation(unit=UNIT):
    result = subprocess.run(
        ["/usr/bin/systemctl", "--user", "show", unit, *("--property=" + key for key in sorted(UNIT_FIELDS))],
        stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
        text=True, timeout=10, env=manager_environment())
    if result.returncode not in (0, 1) or len(result.stdout) > 16384:
        raise ValueError("Native unit observation unavailable")
    value = {}
    for line in result.stdout.splitlines():
        key, separator, item = line.partition("=")
        if not separator or key in value or key not in UNIT_FIELDS:
            raise ValueError("Malformed native unit observation")
        value[key] = item
    return validate_unit_observation(value)


def lifetime_observation(admission):
    validate_admission(admission)
    try:
        unit = unit_observation(admission["unit"])
    except (OSError, ValueError, subprocess.TimeoutExpired):
        unit = None
    scope = admission["scope"]
    observed = None
    if scope is not None:
        observed = {"state": "unavailable", "machine_id": None, "boot_id": None,
                    "device": None, "inode": None, "populated": None}
        try:
            observed.update(host_identity())
            if observed["machine_id"] != scope["machine_id"]:
                observed["state"] = "foreign_host"
            elif observed["boot_id"] != scope["boot_id"]:
                observed["state"] = "boot_changed"
            else:
                group = Path(scope["cgroup"])
                try:
                    info = group.lstat()
                except FileNotFoundError:
                    observed["state"] = "absent"
                else:
                    if not stat.S_ISDIR(info.st_mode):
                        raise ValueError("Native scope path is no longer a directory")
                    observed.update(device=info.st_dev, inode=info.st_ino)
                    if (info.st_dev, info.st_ino) != (scope["device"], scope["inode"]):
                        observed["state"] = "replaced"
                    else:
                        lines = (group / "cgroup.events").read_text().splitlines()
                        values = [line.split()[1] for line in lines if line.startswith("populated ")]
                        if len(values) != 1 or values[0] not in ("0", "1"):
                            raise ValueError("Native cgroup population is unobservable")
                        observed.update(state="same", populated=int(values[0]))
        except (OSError, ValueError, IndexError):
            observed["state"] = "unavailable"
    return {"unit": unit, "scope": observed}


def quiescence_decision(admission, observations):
    """Interpret bounded native observations, never candidate output or PID absence."""
    validate_admission(admission)
    if not isinstance(observations, dict) or set(observations) != {"unit", "scope"}:
        raise ValueError("Malformed guard lifetime observations")
    unit, observed = observations["unit"], observations["scope"]
    if unit is not None:
        validate_unit_observation(unit)
    scope = admission["scope"]
    if scope is None:
        if observed is not None:
            raise ValueError("Unadmitted guard cannot have a scope observation")
        if admission["state"] == "blocked":
            return True, "not_started"
        if unit is None:
            return False, "native_observation_unavailable"
        if (unit["LoadState"] == "not-found" or unit["Description"] != admission["description"]
                or unit["ActiveState"] in ("inactive", "failed")):
            return True, "dispatch_not_admitted"
        return False, "unit_still_active"
    if not isinstance(observed, dict) or set(observed) != {"state", "machine_id", "boot_id", "device", "inode", "populated"}:
        raise ValueError("Malformed guard scope observation")
    state = observed["state"]
    if not isinstance(state, str) or state not in {"unavailable", "foreign_host", "boot_changed", "absent", "replaced", "same"}:
        raise ValueError("Unknown guard scope observation")
    for key, pattern in (("machine_id", "[0-9a-f]{32}"), ("boot_id", BOOT_ID)):
        item = observed[key]
        if item is not None and (not isinstance(item, str) or not re.fullmatch(pattern, item)):
            raise ValueError("Malformed observed host identity")
        if state != "unavailable" and item is None:
            raise ValueError("Observed scope lacks its native host identity")
    for key in ("device", "inode"):
        if observed[key] is not None and (type(observed[key]) is not int or observed[key] < 0):
            raise ValueError("Malformed observed cgroup identity")
    if observed["populated"] is not None and (type(observed["populated"]) is not int or observed["populated"] not in (0, 1)):
        raise ValueError("Malformed observed cgroup population")
    if state in {"absent", "boot_changed", "foreign_host"} and any(observed[key] is not None for key in ("device", "inode", "populated")):
        raise ValueError("Retired/foreign scope observation has contradictory population fields")
    if state in {"same", "replaced"} and any(observed[key] is None for key in ("device", "inode")):
        raise ValueError("Observed cgroup identity is incomplete")
    if observed["machine_id"] != scope["machine_id"]:
        return False, "native_observation_unavailable"
    if state == "boot_changed" and observed["boot_id"] and observed["boot_id"] != scope["boot_id"]:
        return True, "original_boot_ended"
    if observed["boot_id"] != scope["boot_id"] or unit is None or state == "unavailable":
        return False, "native_observation_unavailable"
    if unit["InvocationID"] == scope["invocation_id"] and unit["ActiveState"] not in ("inactive", "failed"):
        return False, "unit_still_active"
    if state == "absent":
        return True, "original_scope_retired"
    if state == "replaced" and (observed["device"], observed["inode"]) != (scope["device"], scope["inode"]):
        return True, "original_scope_retired"
    if (state == "same" and (observed["device"], observed["inode"]) == (scope["device"], scope["inode"])
            and type(observed["populated"]) is int and observed["populated"] == 0):
        return True, "original_scope_empty"
    return False, "native_scope_unproven"


def completion_path(admission_path):
    return Path(str(admission_path) + ".completion.json")


def validate_completion(value, admission, admission_sha256):
    fields = {"format", "guard_id", "admission_sha256", "wrapper_exit_code", "quiescent", "reason", "observations"}
    if (not isinstance(value, dict) or set(value) != fields or value["format"] != "critx.guard-completion/1"
            or value["guard_id"] != admission["guard_id"] or value["admission_sha256"] != admission_sha256
            or type(value["wrapper_exit_code"]) is not int or not -255 <= value["wrapper_exit_code"] <= 255):
        raise ValueError("Guard completion binding differs")
    quiescent, reason = quiescence_decision(admission, value["observations"])
    if value["quiescent"] is not quiescent or value["reason"] != reason:
        raise ValueError("Guard completion overstates its native observations")
    return value


def finish_guard(args, description, result, *, settling=False):
    admission = validate_admission(_record(args.admission_receipt), memory_mib=args.memory_mib, seconds=args.seconds)
    if admission["guard_id"] != args.receipt_token or admission["description"] != description:
        raise ValueError("Guard completion no longer belongs to its original invocation")
    observations = lifetime_observation(admission)
    quiescent, reason = quiescence_decision(admission, observations)
    deadline = time.monotonic() + 5
    while settling and not quiescent and time.monotonic() < deadline:
        try:
            terminate_scope(admission)
        except (OSError, ValueError):
            pass
        time.sleep(0.05)
        admission = validate_admission(_record(args.admission_receipt), memory_mib=args.memory_mib, seconds=args.seconds)
        if admission["guard_id"] != args.receipt_token or admission["description"] != description:
            raise ValueError("Guard identity changed during cancellation reconciliation")
        observations = lifetime_observation(admission)
        quiescent, reason = quiescence_decision(admission, observations)
    if quiescent and admission["state"] in ("preparing", "dispatching"):
        admission_receipt(args, "blocked", "dispatch_not_admitted")
        admission = validate_admission(_record(args.admission_receipt))
        quiescent, reason = quiescence_decision(admission, observations)
    pin = "sha256:" + hashlib.sha256(Path(args.admission_receipt).read_bytes()).hexdigest()
    value = validate_completion({"format": "critx.guard-completion/1", "guard_id": admission["guard_id"],
        "admission_sha256": pin, "wrapper_exit_code": result, "quiescent": quiescent,
        "reason": reason, "observations": observations}, admission, pin)
    _write_record(completion_path(args.admission_receipt), value, create=True)
    return result if quiescent else 125


def cgroup_directory(unit=UNIT):
    entries = [line[3:] for line in Path("/proc/self/cgroup").read_text().splitlines() if line.startswith("0::")]
    if len(entries) != 1 or not entries[0].endswith("/" + unit):
        raise ValueError("Validation must run in its own expected cgroup-v2 user service")
    relative = Path(entries[0].removeprefix("/"))
    if ".." in relative.parts:
        raise ValueError("Invalid cgroup path")
    return Path("/sys/fs/cgroup") / relative


def verify_boundary(maximum, unit, reserve_mib):
    import resource
    group = cgroup_directory(unit)
    expected = {
        "memory.max": maximum,
        "memory.high": maximum * 3 // 4,
        "memory.swap.max": 0,
        "memory.oom.group": 1,
        "pids.max": 256,
    }
    for name, value in expected.items():
        if (group / name).read_text().strip() != str(value):
            raise ValueError(f"Required cgroup control {name} was not applied; no workload executed")
    locked = resource.getrlimit(resource.RLIMIT_MEMLOCK)
    if any(value == resource.RLIM_INFINITY or value > MAX_LOCKED_BYTES for value in locked):
        raise ValueError("Locked-memory ceiling was not applied; no workload executed")
    # Two jobs admitted at the same moment both pass the check before launch; inside, a slot counts what the
    # jobs of the slots before it may still claim, so the later slot yields and the total stays bounded.
    earlier = SLOT_UNITS[:SLOT_UNITS.index(unit)]
    require_headroom(memory_available(Path("/proc/meminfo").read_text()), maximum, occupied_headroom(earlier), reserve_mib=reserve_mib)
    slot = SLOT_UNITS.index(unit) + 1
    print(f"critx-validate: verified {group}; memory={maximum // MIB} MiB, swap=0, locked<=64 MiB, slot {slot} of {len(SLOT_UNITS)}", file=sys.stderr, flush=True)
    return group


def arguments(argv):
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument("--memory-mib", type=int, default=8192,
                        help="Job ceiling in MiB (default: %(default)s; range 64..16384)")
    parser.add_argument("--reserve-mib", type=int, default=RESERVE_MIB, help="Available RAM to leave outside job ceilings (default: %(default)s MiB)")
    parser.add_argument("--seconds", type=int, default=1800, help="Finite whole-job deadline, 1..3600 seconds")
    parser.add_argument("--wait-seconds", type=int, default=None,
                        help="Wait up to this long (0..14400) for a free slot and memory headroom "
                             f"before declining. Default {DEFAULT_WAIT_SECONDS} s; 0 when an explicit --admission-receipt "
                             "is supplied.")
    parser.add_argument("--inside", action="store_true", help=argparse.SUPPRESS)
    parser.add_argument("--admission-receipt", type=Path, help="New absolute private receipt; records native admission separately from candidate output")
    parser.add_argument("--receipt-token", help=argparse.SUPPRESS)
    parser.add_argument("--slot-unit", help=argparse.SUPPRESS)
    parser.add_argument("command", nargs=argparse.REMAINDER)
    args = parser.parse_args(argv)
    if args.command[:1] == ["--"]:
        args.command.pop(0)
    if not 64 <= args.memory_mib <= MAX_MEMORY_MIB or not 1 <= args.seconds <= 3600:
        parser.error("memory must be 64..16384 MiB and deadline 1..3600 seconds")
    if args.reserve_mib < 0:
        parser.error("reserve must be non-negative")
    if not args.command:
        parser.error("Supply an explicit command after --")
    if args.receipt_token is not None and (not args.inside or len(args.receipt_token) != 32 or any(c not in "0123456789abcdef" for c in args.receipt_token)):
        parser.error("receipt token is reserved for the matching native inside invocation")
    if args.inside and (args.admission_receipt is None or args.receipt_token is None):
        parser.error("inside execution needs its original guard receipt and identity")
    if args.slot_unit is not None and (not args.inside or args.slot_unit not in SLOT_UNITS):
        parser.error("the slot unit is reserved for the matching native inside invocation")
    if args.wait_seconds is None:
        args.wait_seconds = 0 if args.inside or args.admission_receipt is not None else DEFAULT_WAIT_SECONDS
    if not 0 <= args.wait_seconds <= 14400:
        parser.error("wait must be 0..14400 seconds")
    # An inside invocation without --slot-unit uses the first slot.
    args.unit = args.slot_unit or UNIT
    return args


def require_idle_unit(unit=UNIT):
    try:
        observed = subprocess.run(
            ["/usr/bin/systemctl", "--user", "show", unit, "--property=LoadState", "--value"],
            stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True, timeout=10,
            env=manager_environment())
    except subprocess.TimeoutExpired as error:
        raise ValueError("Validation-service availability check timed out; no job started") from error
    if observed.returncode not in (0, 1) or not observed.stdout.strip():
        raise ValueError("Cannot establish validation-service availability; no job started")
    if observed.stdout.strip() != "not-found":
        raise BlockingIOError("Validation service already loaded or has a fragment file; no job started")


def select_slot():
    """The first free slot, or BlockingIOError with the message callers already recognise when every slot is
    taken. A slot is free while its unit is not loaded; systemd-run's unit name remains the atomic lock."""
    for unit in SLOT_UNITS:
        try:
            require_idle_unit(unit)
        except BlockingIOError:
            continue
        return unit
    raise BlockingIOError("Validation service already loaded or has a fragment file; no job started")


def admit(args, maximum):
    """One admission attempt: a free slot, then memory headroom. Records a refusal receipt
    each time (the receipt stays `blocked` only if the guard finally declines)."""
    try:
        args.unit = select_slot()
    except BlockingIOError:
        admission_receipt(args, "blocked", "validation_service_unavailable")
        raise
    except (OSError, ValueError, subprocess.TimeoutExpired):
        admission_receipt(args, "blocked", "dispatch_unavailable")
        raise
    try:
        available = memory_available(Path("/proc/meminfo").read_text())
        # The job's own ceiling and the reserve first; only then what the other slots may still claim.
        require_headroom(available, maximum, reserve_mib=args.reserve_mib)
        require_headroom(available, maximum, occupied_headroom(unit for unit in SLOT_UNITS if unit != args.unit), reserve_mib=args.reserve_mib)
    except (OSError, ValueError, subprocess.TimeoutExpired):
        admission_receipt(args, "blocked", "memory_unavailable")
        raise


def _run_guard(args):
    if args.admission_receipt is not None and not args.inside:
        args.receipt_token = uuid.uuid4().hex
        admission_receipt(args, "preparing", create=True)
    maximum = args.memory_mib * MIB
    if args.inside:
        try:
            group = verify_boundary(maximum, args.unit, args.reserve_mib)
            scope = capture_scope(group)
        except (OSError, ValueError):
            admission_receipt(args, "blocked", "boundary_refused")
            raise
        admission_receipt(args, "admitted", scope=scope)
        os.execvpe(args.command[0], args.command, selected_environment(os.environ))
    deadline = time.monotonic() + args.wait_seconds
    announced = None
    while True:
        try:
            admit(args, maximum)
            break
        except (BlockingIOError, Unavailable) as error:
            # A busy slot or short memory is transient: wait (bounded) instead of
            # handing every caller its own retry loop. Anything else declines at once.
            if time.monotonic() + WAIT_POLL_SECONDS > deadline:
                raise
            if announced != str(error):
                announced = str(error)
                remaining = int(deadline - time.monotonic())
                print(f"critx-validate: waiting (up to {remaining} s): {error}", file=sys.stderr, flush=True)
            time.sleep(WAIT_POLL_SECONDS)
    executable = shutil.which(args.command[0])
    if executable is None:
        admission_receipt(args, "blocked", "executable_unavailable")
        raise ValueError("Selected validation executable is unavailable")
    cwd = str(Path.cwd().resolve())
    environment = selected_environment(os.environ)
    manager = manager_environment()
    environment["XDG_RUNTIME_DIR"] = manager["XDG_RUNTIME_DIR"]
    description = "critx-validation-" + (args.receipt_token or uuid.uuid4().hex)
    command = ["/usr/bin/systemd-run", "--user", f"--unit={args.unit}", "--wait", "--pipe", "--collect",
               "--service-type=exec", f"--working-directory={cwd}", f"--description={description}",
               "--property=MemoryAccounting=yes", f"--property=MemoryHigh={maximum * 3 // 4}",
               f"--property=MemoryMax={maximum}", "--property=MemorySwapMax=0",
               "--property=TasksMax=256", f"--property=LimitMEMLOCK={MAX_LOCKED_BYTES}",
               "--property=LimitCORE=0", "--property=OOMPolicy=kill", "--property=KillMode=control-group",
               "--property=TimeoutStopSec=5s", f"--property=RuntimeMaxSec={args.seconds}s",
               "--property=NoNewPrivileges=yes"]
    command.extend(f"--setenv={key}={value}" for key, value in environment.items())
    command.extend([sys.executable, "-I", "-B", "-S", str(Path(__file__).resolve()), "--inside",
                    "--memory-mib", str(args.memory_mib), "--reserve-mib", str(args.reserve_mib), "--seconds", str(args.seconds), "--slot-unit", args.unit])
    if args.admission_receipt is not None:
        command.extend(["--admission-receipt", str(args.admission_receipt), "--receipt-token", args.receipt_token])
    command.extend(["--", executable, *args.command[1:]])
    print(f"critx-validate: starting validation slot {SLOT_UNITS.index(args.unit) + 1} of {len(SLOT_UNITS)}; "
          f"admission waits up to {args.wait_seconds} s when busy", file=sys.stderr, flush=True)
    # Each slot's fixed systemd unit name is an account-wide atomic lock.
    # Do not stop an existing unit when another caller loses admission.
    admission_receipt(args, "dispatching")
    try:
        child = subprocess.Popen(command, env=manager)
    except OSError:
        admission_receipt(args, "blocked", "dispatch_unavailable")
        raise
    previous = {}
    interrupted_signal = None
    def interrupted(signum, _frame):
        nonlocal interrupted_signal
        interrupted_signal = signum
        try:
            admission = validate_admission(_record(args.admission_receipt), memory_mib=args.memory_mib, seconds=args.seconds)
            if admission["guard_id"] != args.receipt_token:
                raise ValueError("Cancellation receipt belongs to another invocation")
            stopped = terminate_scope(admission)
        except (OSError, ValueError) as error:
            print(f"critx-validate: owned scope cancellation remains unproven: {error}", file=sys.stderr)
            stopped = False
        if not stopped:
            child.send_signal(signum)
    for signum in (signal.SIGINT, signal.SIGTERM):
        previous[signum] = signal.signal(signum, interrupted)
    try:
        result = child.wait()
        result = 128 + interrupted_signal if interrupted_signal is not None else 128 - result if result < 0 else result
        return finish_guard(args, description, result, settling=interrupted_signal is not None)
    finally:
        for signum, handler in previous.items():
            signal.signal(signum, handler)


def main(argv=None):
    args = arguments(sys.argv[1:] if argv is None else argv)
    if sys.platform != "linux" or os.geteuid() == 0:
        raise ValueError("Use an ordinary Linux account with an available systemd user manager")
    temporary = None
    if not args.inside and args.admission_receipt is None:
        temporary = Path(tempfile.mkdtemp(prefix="critx-validation-"))
        args.admission_receipt = temporary / "admission.json"
    try:
        return _run_guard(args)
    finally:
        if temporary is not None:
            quiescent = False
            try:
                admission = validate_admission(_record(args.admission_receipt))
                quiescent = admission["state"] == "blocked"
                completed = completion_path(args.admission_receipt)
                if completed.exists():
                    pin = "sha256:" + hashlib.sha256(args.admission_receipt.read_bytes()).hexdigest()
                    quiescent = validate_completion(_record(completed), admission, pin)["quiescent"]
            except (OSError, ValueError):
                pass
            if quiescent:
                shutil.rmtree(temporary)
            else:
                print(f"critx-validate: unproven lifetime; guard receipts retained at {temporary}", file=sys.stderr)


if __name__ == "__main__":
    try:
        sys.exit(main())
    except (OSError, ValueError) as error:
        print(f"critx-validate: {error}", file=sys.stderr)
        sys.exit(2)
