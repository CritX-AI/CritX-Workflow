"""Shared setup mechanics. A recipe is data, never permission to execute."""
from __future__ import annotations

import base64
import hashlib
import ipaddress
import json
import os
from pathlib import Path
import platform
import re
import shutil
import signal
import stat
import struct
import subprocess
import sys
import tempfile
import threading
import time
from dataclasses import dataclass
from functools import lru_cache
from typing import Callable

MAX_BYTES = 1024 * 1024
FORMAT = "critx.test-environment/1"
STATUSES = {"ready", "available", "missing", "blocked", "warning", "unknown"}


class SetupError(ValueError):
    """A bounded, operator-facing refusal, not a hidden fallback."""


@dataclass
class Probe:
    status: str
    detail: str
    metrics: dict | None = None
    proposal: str | None = None

    def __post_init__(self):
        if self.status not in STATUSES:
            raise SetupError("Unknown diagnostic status")
        if self.metrics is None:
            self.metrics = {}


@dataclass
class Step:
    key: str
    label: str
    impact: str
    probe: Callable
    apply: Callable | None = None
    required: bool = True
    group: str = "local"
    dependencies: tuple[str, ...] = ()


def strict_json(raw):
    def pairs(items):
        result = {}
        for key, value in items:
            if key in result:
                raise SetupError("Duplicate JSON member")
            result[key] = value
        return result
    if len(raw) > MAX_BYTES:
        raise SetupError("JSON exceeds 1 MiB")
    try:
        return json.loads(raw, object_pairs_hook=pairs,
                          parse_constant=lambda _: (_ for _ in ()).throw(SetupError("Nonfinite JSON value")))
    except (UnicodeError, json.JSONDecodeError) as error:
        raise SetupError("Invalid UTF-8 JSON") from error


def sha256(path):
    with Path(path).open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def system_name():
    system = {"Linux": "linux", "Darwin": "macos", "Windows": "windows"}.get(platform.system())
    if system is None:
        raise SetupError("Only native Linux, Windows and macOS are supported")
    return system


def platform_key():
    machine = platform.machine().lower()
    arch = {"amd64": "x86_64", "x86_64": "x86_64", "arm64": "aarch64", "aarch64": "aarch64"}.get(machine)
    if arch is None:
        raise SetupError("Only x86-64 and ARM64 userlands are supported")
    return system_name() + "-" + arch


def absolute(value):
    if not isinstance(value, str) or not value or any(ord(c) < 32 or ord(c) == 127 for c in value):
        raise SetupError("An absolute path without control characters is required")
    path = Path(value).expanduser()
    if not path.is_absolute() or ".." in path.parts:
        raise SetupError("An absolute path without traversal is required")
    if os.name == "nt" and not re.match(r"^[A-Za-z]:[\\/]", str(path)):
        raise SetupError("Use a local Windows drive path, not a UNC/network or device path")
    return path


@lru_cache(maxsize=1)
def _windows_security_reader():
    import ctypes
    from ctypes import wintypes
    read = ctypes.WinDLL("advapi32", use_last_error=True).GetFileSecurityW
    read.argtypes = (wintypes.LPCWSTR, wintypes.DWORD, ctypes.c_void_p, wintypes.DWORD, ctypes.POINTER(wintypes.DWORD))
    read.restype = wintypes.BOOL
    return read


def _windows_descriptor(path):
    import ctypes
    from ctypes import wintypes
    needed = wintypes.DWORD()
    buffer = ctypes.create_string_buffer(2048)
    read = _windows_security_reader()
    # Read owner, group and DACL, not the audit SACL (which needs elevation).
    if not read(str(path), 7, buffer, len(buffer), ctypes.byref(needed)):
        if ctypes.get_last_error() != 122 or not len(buffer) < needed.value <= 131072:
            raise SetupError("Windows ownership/DACL is unavailable: " + str(path))
        buffer = ctypes.create_string_buffer(needed.value)
        if not read(str(path), 7, buffer, len(buffer), ctypes.byref(needed)):
            raise SetupError("Windows ownership/DACL changed or is unreadable: " + str(path))
    return buffer[:needed.value]


_CUSTODY_ERROR = "Windows ownership/ACL custody could not be established; inspect the selected path before setup"


def _check_windows_acl(owner, dacl_present, aces, me, directory, private, *, own=False):
    custodians = {me, "S-1-5-18", "S-1-5-32-544"}
    trusted = custodians | {"S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464"}
    if not dacl_present or owner not in trusted or (own and owner != me):
        raise SetupError(_CUSTODY_ERROR)
    # Generic writes, deletion (including children), changing the DACL or taking ownership.
    unsafe = 0x10000000 | 0x40000000 | 0x10000 | 0x40000 | 0x80000 | 0x40
    if not directory:
        unsafe |= 0x2 | 0x4 | 0x10 | 0x100  # FileSystemRights.Write
    for kind, flags, mask, sid in aces:
        if kind == 1:  # ACCESS_DENIED_ACE
            continue
        if kind != 0:
            raise SetupError(_CUSTODY_ERROR)
        if sid == "S-1-3-4":  # OWNER RIGHTS
            sid = owner
        inherit_only = bool(flags & 0x08)
        creator = sid == "S-1-3-0" and inherit_only
        if private and not creator and sid not in custodians:
            raise SetupError(_CUSTODY_ERROR)
        if not inherit_only and mask & unsafe and sid not in trusted:
            raise SetupError(_CUSTODY_ERROR)


@lru_cache(maxsize=256)
def _verify_windows_descriptor(descriptor, directory, private, *, own=False):
    # Cache only exact GetFileSecurityW bytes. Each access still reads the current node.
    import ctypes
    from ctypes import wintypes as w

    def require(ok):
        if not ok:
            raise SetupError(_CUSTODY_ERROR)

    # SECURITY_DESCRIPTOR_RELATIVE has a 20-byte header. Bound its offsets before
    # passing it to Win32, whose validation API does not take a buffer length.
    require(20 <= len(descriptor) <= 131072)
    control, owner_offset, group, sacl, dacl_offset = struct.unpack_from("<HIIII", descriptor, 2)
    require(control & 0x8000 and owner_offset and not sacl)
    for offset in (owner_offset, group):
        if offset:
            require(20 <= offset <= len(descriptor) - 8)
            require(offset + 8 + 4 * descriptor[offset + 1] <= len(descriptor))
    require(20 <= dacl_offset <= len(descriptor) - 8)
    size, count = struct.unpack_from("<HH", descriptor, dacl_offset + 2)
    require(8 + 4 * count <= size <= len(descriptor) - dacl_offset)

    pointer = ctypes.c_void_p
    out = ctypes.POINTER(pointer)
    flag = ctypes.POINTER(w.BOOL)
    ref = ctypes.byref
    try:
        api = ctypes.WinDLL("advapi32", use_last_error=True)
        kernel = ctypes.WinDLL("kernel32", use_last_error=True)
        api.IsValidSecurityDescriptor.argtypes = [pointer]
        api.GetSecurityDescriptorOwner.argtypes = [pointer, out, flag]
        api.GetSecurityDescriptorDacl.argtypes = [pointer, flag, out, flag]
        api.GetAce.argtypes = [pointer, w.DWORD, out]
        api.ConvertSidToStringSidW.argtypes = [pointer, ctypes.POINTER(w.LPWSTR)]
        api.OpenProcessToken.argtypes = [w.HANDLE, w.DWORD, ctypes.POINTER(w.HANDLE)]
        api.GetTokenInformation.argtypes = [w.HANDLE, w.DWORD, pointer, w.DWORD, ctypes.POINTER(w.DWORD)]
        kernel.GetCurrentProcess.restype = w.HANDLE
        kernel.LocalFree.argtypes = [pointer]
        kernel.LocalFree.restype = pointer
        kernel.CloseHandle.argtypes = [w.HANDLE]

        def sid_text(sid):
            text = w.LPWSTR()
            require(sid and api.ConvertSidToStringSidW(sid, ref(text)))
            try:
                require(text.value)
                return text.value
            finally:
                require(not kernel.LocalFree(ctypes.cast(text, pointer)))

        data = ctypes.create_string_buffer(descriptor)
        require(api.IsValidSecurityDescriptor(data))
        owner, dacl = pointer(), pointer()
        present, defaulted = w.BOOL(), w.BOOL()
        require(api.GetSecurityDescriptorOwner(data, ref(owner), ref(defaulted)))
        require(api.GetSecurityDescriptorDacl(data, ref(present), ref(dacl), ref(defaulted)))
        require(present.value and dacl.value)
        owner_sid = sid_text(owner)

        token = w.HANDLE()
        require(api.OpenProcessToken(kernel.GetCurrentProcess(), 8, ref(token)))  # TOKEN_QUERY
        try:
            # TOKEN_USER contains SID_AND_ATTRIBUTES followed by a SID of at most 68 bytes.
            user = ctypes.create_string_buffer(2 * ctypes.sizeof(pointer) + 68)
            length = w.DWORD()
            require(api.GetTokenInformation(token, 1, user, len(user), ref(length)))
            me = sid_text(pointer.from_buffer(user))
        finally:
            require(kernel.CloseHandle(token))

        def entries():
            for index in range(count):
                ace = pointer()
                require(api.GetAce(dacl, index, ref(ace)) and ace.value)
                offset = ace.value - ctypes.addressof(data)
                require(dacl_offset + 8 <= offset <= dacl_offset + size - 4)
                kind, flags, length = struct.unpack_from("<BBH", descriptor, offset)
                require(4 <= length <= dacl_offset + size - offset)
                if kind != 0:  # Only an allow ACE needs a mask and SID.
                    yield kind, flags, 0, None
                    continue
                require(length >= 16 and 16 + 4 * descriptor[offset + 9] <= length)
                mask = struct.unpack_from("<I", descriptor, offset + 4)[0]
                yield kind, flags, mask, sid_text(pointer(ace.value + 8))

        _check_windows_acl(owner_sid, bool(present.value), entries(), me, directory, private, own=own)
    except (OSError, AttributeError, ctypes.ArgumentError) as error:
        raise SetupError(_CUSTODY_ERROR) from error


def check_windows_node(path, *, directory, private=False, own=False):
    _verify_windows_descriptor(_windows_descriptor(path), directory, private, own=own)


def windows_custody(path, *, private=False, own=False):
    if os.name != "nt":
        return
    path = Path(path)
    for node in (path, *path.parents):
        try:
            info = node.lstat()
        except FileNotFoundError:
            continue
        if stat.S_ISLNK(info.st_mode) or getattr(info, "st_file_attributes", 0) & 0x400:
            raise SetupError("Reparse-point custody refused")
        check_windows_node(node, directory=stat.S_ISDIR(info.st_mode),
                           private=private and node == path, own=own and node == path)


def check_path(path):
    """Reject links and writable ancestry; allow the standard sticky temporary parent."""
    path = absolute(str(path))
    for part in [path, *path.parents]:
        try:
            info = part.lstat()
        except FileNotFoundError:
            continue
        if stat.S_ISLNK(info.st_mode) or getattr(info, "st_file_attributes", 0) & 0x400:
            raise SetupError("Symlink/reparse-point destination or ancestry refused")
        if stat.S_ISREG(info.st_mode) and info.st_nlink != 1:
            raise SetupError("Hard-linked destination refused")
        if os.name != "nt":
            if info.st_uid not in (0, os.getuid()):
                raise SetupError("Destination ancestry has a different owner")
            if info.st_mode & 0o022 and not (stat.S_ISDIR(info.st_mode) and info.st_mode & stat.S_ISVTX):
                raise SetupError("Destination ancestry is writable by another account")
    windows_custody(path)
    return path


def private_directory(path, *, own=False):
    path = check_path(path)
    missing = []
    parent = path
    while not parent.exists():
        missing.append(parent)
        parent = parent.parent
    for item in reversed(missing):
        item.mkdir(mode=0o700)
    check_path(path)
    if not path.is_dir():
        raise SetupError("Private directory path is not a directory")
    if os.name != "nt":
        info = path.stat()
        if info.st_uid != os.getuid() or info.st_mode & 0o077:
            raise SetupError("Existing setup directory must be owned by you and mode 0700")
    windows_custody(path, private=True, own=own)
    return path


def write_private_file(path, content, *, replace=False):
    path = check_path(path)
    private_directory(path.parent)
    raw = content.encode("utf-8") if isinstance(content, str) else content
    if len(raw) > MAX_BYTES:
        raise SetupError("Private record exceeds 1 MiB")
    if not replace:
        flags = os.O_WRONLY | os.O_CREAT | os.O_EXCL | getattr(os, "O_NOFOLLOW", 0)
        fd = os.open(path, flags, 0o600)
        with os.fdopen(fd, "wb") as stream:
            stream.write(raw)
            stream.flush()
            os.fsync(stream.fileno())
        return
    check_path(path)
    fd, temporary = tempfile.mkstemp(prefix=".setup-", dir=path.parent)
    try:
        with os.fdopen(fd, "wb") as stream:
            stream.write(raw)
            stream.flush()
            os.fsync(stream.fileno())
        check_path(path)
        os.replace(temporary, path)
    finally:
        if os.path.exists(temporary):
            os.unlink(temporary)


def public_key(value):
    if not value:
        return ""
    if not isinstance(value, str) or len(value) > 16384 or any(ord(c) < 32 or ord(c) == 127 for c in value):
        raise SetupError("Supply one public SSH key line, never a private key or key options")
    fields = value.strip().split()
    if len(fields) < 2 or fields[0] not in {"ssh-ed25519", "ssh-rsa", "ecdsa-sha2-nistp256"}:
        raise SetupError("Expected an ed25519, RSA or nistp256 public key without authorized-key options")
    try:
        raw = base64.b64decode(fields[1], validate=True)
        size = struct.unpack(">I", raw[:4])[0]
        algorithm = raw[4:4 + size].decode("ascii")
    except (ValueError, UnicodeError, struct.error) as error:
        raise SetupError("Invalid public key encoding") from error
    if algorithm != fields[0] or len(raw) < 4 + size + 4:
        raise SetupError("Public key algorithm/body mismatch")
    if algorithm == "ssh-ed25519" and (len(raw) != 51 or raw[15:19] != b"\x00\x00\x00\x20"):
        raise SetupError("Invalid ed25519 public key length")
    return " ".join(fields)


def default_profile(root=None):
    system = system_name()
    base = Path(os.environ.get("LOCALAPPDATA", str(Path.home()))) / "CritX" / "test-env" if system == "windows" else Path.home() / ".local/share/critx-test-env"
    return {"format": FORMAT, "role": {"linux": "orchestrator", "windows": "windows-runner", "macos": "macos-runner"}[system],
            "root": str(absolute(root) if root else base), "sources_root": "", "ssh_public_key": "", "ssh_source_cidr": "",
            "mac_host": "", "mac_user": "", "windows_host": "", "windows_user": "", "windows_port": 22,
            "winboat_container": "", "winboat_storage": "", "min_free_gib": 30, "memory_mib": 8192, "test_threads": 2}


def validate_profile(value):
    defaults = default_profile()
    if not isinstance(value, dict) or set(value) != set(defaults) or value.get("format") != FORMAT:
        raise SetupError("Recipe must contain exactly the supported critx.test-environment/1 fields")
    for key, default in defaults.items():
        if isinstance(default, str) and not isinstance(value[key], str):
            raise SetupError(f"{key} must be a string")
    if value["role"] != defaults["role"]:
        raise SetupError("Recipe role does not match this native operating system")
    absolute(value["root"])
    if value["sources_root"]:
        absolute(value["sources_root"])
    for key in ("mac_host", "windows_host"):
        if not value[key]:
            continue
        if not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9.:-]{0,252}", value[key]):
            raise SetupError("Remote hosts must be plain hostnames or IP addresses, not SSH options or URLs")
    for key in ("mac_user", "windows_user", "winboat_container"):
        if not isinstance(value[key], str) or not re.fullmatch(r"[A-Za-z0-9_.-]{0,64}", value[key]) or value[key].startswith("-"):
            raise SetupError("Invalid account/container name")
    if value["winboat_storage"] and (not value["winboat_storage"].startswith("/") or any(ord(c) < 32 for c in value["winboat_storage"])):
        raise SetupError("WinBoat storage must be an absolute Linux path")
    public_key(value["ssh_public_key"])
    if value["ssh_source_cidr"]:
        try:
            network = ipaddress.ip_network(value["ssh_source_cidr"], strict=True)
        except ValueError as error:
            raise SetupError("SSH source must be an explicit canonical CIDR") from error
        if network.prefixlen == 0:
            raise SetupError("An all-addresses SSH firewall rule is not admitted")
    for key, low, high in (("windows_port", 1, 65535), ("min_free_gib", 1, 4096), ("memory_mib", 1024, 16384), ("test_threads", 1, 16)):
        if type(value[key]) is not int or not low <= value[key] <= high:
            raise SetupError(f"{key} must be an integer between {low} and {high}")
    return value


def terminal_text(text):
    return "".join(c for c in str(text) if c in "\n\t" or (ord(c) >= 32 and not 127 <= ord(c) <= 159))


class Context:
    def __init__(self, profile, here=None):
        self.profile = validate_profile(profile)
        self.root = check_path(absolute(profile["root"]))
        self.here = Path(here or __file__).resolve().parent
        self.system = system_name()
        self.approved = False
        self.commands = []
        self.managed_only = False
        keys = ("HOME", "USERPROFILE", "LOCALAPPDATA", "APPDATA", "PATH", "SystemRoot", "SYSTEMROOT", "WINDIR", "COMSPEC", "TEMP", "TMP", "TMPDIR", "LANG", "LC_ALL", "ProgramFiles", "ProgramFiles(x86)", "ProgramData", "USER", "USERNAME", "SSH_AUTH_SOCK", "XDG_RUNTIME_DIR", "DBUS_SESSION_BUS_ADDRESS")
        self.env = {k: os.environ[k] for k in keys if k in os.environ}
        self.host_env = dict(self.env)
        for key in ("MISE_DATA_DIR", "MISE_INSTALLS_DIR", "ASDF_DATA_DIR"):
            if key in os.environ:
                self.host_env[key] = os.environ[key]
        self.host_env.update({"CARGO_HOME": os.environ.get("CARGO_HOME", str(Path.home() / ".cargo")),
                              "RUSTUP_HOME": os.environ.get("RUSTUP_HOME", str(Path.home() / ".rustup")),
                              "RUSTUP_AUTO_INSTALL": "0", "RUSTUP_NO_UPDATE_CHECK": "1"})
        self.env.update({"CARGO_HOME": str(self.root / "cargo"), "RUSTUP_HOME": str(self.root / "rustup"),
                         "UV_PYTHON_INSTALL_DIR": str(self.root / "python"), "UV_CACHE_DIR": str(self.root / "cache/uv"),
                         "UV_PYTHON_DOWNLOADS": "never", "UV_NO_CONFIG": "1", "CARGO_BUILD_JOBS": "4", "RAYON_NUM_THREADS": "4", "TOKIO_WORKER_THREADS": "4"})
        # A recipe-selected root must not inject unadmitted executables into native probes.
        # Managed tools are invoked by their individually checked absolute paths.

    def note(self, text):
        print(terminal_text(text), file=sys.stderr, flush=True)

    def which(self, name):
        return shutil.which(name, path=self.env.get("PATH"))

    def _execute(self, argv, *, timeout, env, mutation):
        argv = [str(a) for a in argv]
        if not argv or any("\x00" in a for a in argv):
            raise SetupError("Invalid command argument vector")
        child_env = dict(self.env)
        if env:
            child_env.update(env)
        start = time.monotonic()
        record = {"program": Path(argv[0]).name, "mutation": mutation, "deadline_seconds": timeout}
        # Do not retain argv/output automatically: a probe may read sensitive container metadata.
        try:
            child = subprocess.Popen(argv, env=child_env, stdin=None if mutation else subprocess.DEVNULL,
                                     stdout=subprocess.PIPE, stderr=subprocess.PIPE, start_new_session=os.name != "nt")
        except FileNotFoundError:
            return subprocess.CompletedProcess(argv, 127, "", "Executable not found")
        streams = {"stdout": bytearray(), "stderr": bytearray()}
        overflow = threading.Event()
        def drain(name):
            pipe = getattr(child, name)
            try:
                while data := pipe.read(65536):
                    if len(streams[name]) + len(data) > MAX_BYTES:
                        overflow.set()
                        return
                    streams[name].extend(data)
            finally:
                pipe.close()
        readers = [threading.Thread(target=drain, args=(name,), daemon=True) for name in streams]
        for reader in readers:
            reader.start()
        next_progress = start + 2
        failure = None
        try:
            while child.poll() is None or any(t.is_alive() for t in readers):
                now = time.monotonic()
                if overflow.is_set():
                    raise SetupError("Command output exceeded 1 MiB; inspect native state before retrying")
                if now - start > timeout:
                    raise SetupError("Command deadline exceeded; inspect native state before retrying")
                if mutation and now >= next_progress:
                    free = shutil.disk_usage(self.root if self.root.exists() else self.root.parent).free
                    self.note(f"  running {Path(argv[0]).name}: {now-start:.0f}s elapsed; {free / 2**30:.1f} GiB disk free")
                    next_progress = now + 5
                time.sleep(0.05)
            if overflow.is_set():
                raise SetupError("Command output exceeded 1 MiB; inspect native state before retrying")
            code = child.wait()
        except BaseException as error:
            failure = type(error).__name__
            if os.name == "nt":
                subprocess.run(["taskkill.exe", "/PID", str(child.pid), "/T", "/F"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=15, check=False)
                record["cleanup"] = "native_process_tree_stop_requested_not_job_object_qualification"
            else:
                try:
                    os.killpg(child.pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass
                record["cleanup"] = "owned_process_group_stopped_not_escaped_service_guarantee"
            try:
                child.wait(timeout=5)
            except subprocess.TimeoutExpired:
                record["cleanup"] = "uncertain"
            raise
        finally:
            for reader in readers:
                reader.join(timeout=1)
            record.update({"seconds": round(time.monotonic() - start, 3), "exit": child.returncode,
                           "failure": failure, "stdout_bytes": len(streams["stdout"]), "stderr_bytes": len(streams["stderr"])})
            self.commands.append(record)
        return subprocess.CompletedProcess(argv, code, streams["stdout"].decode("utf-8", "replace"), streams["stderr"].decode("utf-8", "replace"))

    def run(self, argv, *, timeout=20, env=None):
        return self._execute(argv, timeout=timeout, env=env, mutation=False)

    def change(self, argv, *, timeout=1800, env=None):
        if not self.approved:
            raise SetupError("Mutation requires current explicit action approval")
        result = self._execute(argv, timeout=timeout, env=env, mutation=True)
        if result.returncode:
            self.note(result.stderr[-2000:] or result.stdout[-2000:])
            raise SetupError(f"{Path(str(argv[0])).name} exited {result.returncode}; re-probe before another attempt")
        return result

    def interact(self, argv, *, timeout=300):
        """Keep native password/passphrase prompts on the terminal, never in a report."""
        if not self.approved:
            raise SetupError("Interactive setup requires current explicit action approval")
        if not sys.stdin.isatty() or not sys.stdout.isatty():
            raise SetupError("This action needs an interactive terminal for native authentication; no password is read or stored by the wizard")
        argv = [str(value) for value in argv]
        if not argv or any("\x00" in value for value in argv):
            raise SetupError("Invalid interactive command argument vector")
        started = time.monotonic()
        record = {"program": Path(argv[0]).name, "mutation": True, "interactive": True,
                  "deadline_seconds": timeout, "exit": None, "failure": None}
        try:
            result = subprocess.run(argv, env=self.env, timeout=timeout, check=False)
            record["exit"] = result.returncode
            if result.returncode:
                raise SetupError(f"{record['program']} exited {result.returncode}; inspect the native message above before retrying")
            return result
        except (subprocess.TimeoutExpired, KeyboardInterrupt) as error:
            record.update(failure=type(error).__name__, cleanup="uncertain")
            if isinstance(error, KeyboardInterrupt):
                raise
            raise SetupError("Native interactive action timed out; inspect its process and retained attempt before retrying") from error
        except (OSError, SetupError) as error:
            record["failure"] = type(error).__name__
            raise
        finally:
            record["seconds"] = round(time.monotonic() - started, 3)
            self.commands.append(record)

    def ps(self, script, *, mutation=False, timeout=30):
        prefix = "$ErrorActionPreference='Stop'; [Console]::OutputEncoding = New-Object Text.UTF8Encoding($false); $OutputEncoding = [Console]::OutputEncoding;\n"
        encoded = base64.b64encode((prefix + script).encode("utf-16-le")).decode("ascii")
        argv = ["powershell.exe", "-NoLogo", "-NoProfile", "-NonInteractive", "-EncodedCommand", encoded]
        function = self.change if mutation else self.run
        return function(argv, timeout=timeout, env={"CRITX_SETUP_PARAMS": json.dumps(self.profile)})

    def write_private(self, path, content, *, replace=False):
        if not self.approved:
            raise SetupError("Writing setup state requires current action approval")
        path = check_path(path)
        if not path.is_relative_to(self.root):
            raise SetupError("Wizard output must stay beneath the selected private tool root")
        write_private_file(path, content, replace=replace)

    def add_public_key(self, path):
        if not self.approved:
            raise SetupError("Installing a public key requires current approval")
        expected = Path.home() / ".ssh" / "authorized_keys"
        if Path(path) != expected:
            raise SetupError("Only the current user's authorized_keys may be changed")
        key = public_key(self.profile["ssh_public_key"])
        if not key:
            raise SetupError("An explicit public key is required")
        check_path(path)
        private_directory(path.parent)
        raw = path.read_bytes() if path.exists() else b""
        if len(raw) > MAX_BYTES or b"\x00" in raw:
            raise SetupError("Existing authorized_keys is not bounded text")
        if os.name != "nt" and path.exists() and path.stat().st_mode & 0o077:
            raise SetupError("Existing authorized_keys must be private before editing")
        wanted = key.encode("utf-8").split()[:2]
        for line in raw.splitlines():
            fields = line.strip().split()
            if not fields or fields[0].startswith(b"#"):
                continue
            if fields[:2] == wanted:
                return
            if any(fields[index:index + 2] == wanted for index in range(1, len(fields) - 1)):
                raise SetupError("This public key already has restrictions; do not add an unrestricted duplicate. Review the existing entry manually.")
        encoded = key.encode("utf-8")
        replacement = raw + (b"\n" if raw and not raw.endswith(b"\n") else b"") + encoded + b"\n"
        write_private_file(path, replacement, replace=path.exists())
