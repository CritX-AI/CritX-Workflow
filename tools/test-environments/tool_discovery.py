"""Bounded, read-only native tool discovery; candidates are proposals, not admission."""
from __future__ import annotations

import copy
import ctypes
import hashlib
import itertools
import os
from pathlib import Path
import re
import stat
import struct
import time

from environment_core import SetupError, absolute, platform_key, strict_json

NAMES = {"uv": ("uv",), "python": ("python3", "python"),
         "nextest": ("cargo-nextest",), "node": ("node",), "rust": ("rustc",)}
MAX_CANDIDATES = 24
MAX_PATH_DIRS = 32
MAX_DIRECTORY_ENTRIES = 64
MAX_EXECUTABLE = 512 * 1024 * 1024
PROBE_TIMEOUT = 3
SEARCH_SECONDS = 8
RUST_BINARIES = ("cargo", "rustfmt", "cargo-fmt", "clippy-driver", "cargo-clippy")
RUST_COMPANIONS = {"rustup", "cargo_launcher", "components", "rust-std", *RUST_BINARIES}
FIELDS = {"path", "sha256", "version", "platform", "source", "launch_dir", "environment", "companions"}
DIGEST = re.compile(r"[0-9a-f]{64}\Z")


def _catalog(ctx):
    data = strict_json((ctx.here / "catalog.json").read_bytes())
    key = platform_key()
    if data.get("format") != "critx.setup-catalog/1" or key not in data.get("platforms", {}):
        raise SetupError("Discovery requires the native pinned tool catalog")
    return data, key


def _windows_custody(path):
    """Inspect ACLs in-process: persisted validation must never spawn PowerShell."""
    from ctypes import wintypes as w
    advapi = ctypes.WinDLL("advapi32", use_last_error=True)
    kernel = ctypes.WinDLL("kernel32", use_last_error=True)
    pointer = ctypes.c_void_p
    advapi.GetNamedSecurityInfoW.argtypes = [w.LPWSTR, w.DWORD, w.DWORD, ctypes.POINTER(pointer), pointer,
                                           ctypes.POINTER(pointer), pointer, ctypes.POINTER(pointer)]
    advapi.GetNamedSecurityInfoW.restype = w.DWORD
    advapi.ConvertSidToStringSidW.argtypes = [pointer, ctypes.POINTER(w.LPWSTR)]
    advapi.ConvertSidToStringSidW.restype = w.BOOL
    advapi.GetAce.argtypes = [pointer, w.DWORD, ctypes.POINTER(pointer)]
    advapi.GetAce.restype = w.BOOL
    advapi.OpenProcessToken.argtypes = [w.HANDLE, w.DWORD, ctypes.POINTER(w.HANDLE)]
    advapi.GetTokenInformation.argtypes = [w.HANDLE, w.DWORD, pointer, w.DWORD, ctypes.POINTER(w.DWORD)]
    kernel.GetCurrentProcess.restype = w.HANDLE
    kernel.LocalFree.argtypes = [pointer]
    kernel.CloseHandle.argtypes = [w.HANDLE]

    def sid_text(sid):
        text = w.LPWSTR()
        if not advapi.ConvertSidToStringSidW(sid, ctypes.byref(text)):
            raise SetupError("Windows SID custody inspection failed")
        try:
            return text.value
        finally:
            kernel.LocalFree(ctypes.cast(text, pointer))

    token = w.HANDLE()
    if not advapi.OpenProcessToken(kernel.GetCurrentProcess(), 8, ctypes.byref(token)):
        raise SetupError("Windows token custody inspection failed")
    try:
        length = w.DWORD()
        advapi.GetTokenInformation(token, 1, None, 0, ctypes.byref(length))
        buffer = ctypes.create_string_buffer(length.value)
        if not advapi.GetTokenInformation(token, 1, buffer, length, ctypes.byref(length)):
            raise SetupError("Windows token custody inspection failed")
        me = sid_text(ctypes.cast(buffer, ctypes.POINTER(pointer))[0])
    finally:
        kernel.CloseHandle(token)
    trusted = {me, "S-1-5-18", "S-1-5-32-544",
               "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464"}
    owner, acl, descriptor = pointer(), pointer(), pointer()
    if advapi.GetNamedSecurityInfoW(str(path), 1, 5, ctypes.byref(owner), None,
                                   ctypes.byref(acl), None, ctypes.byref(descriptor)):
        raise SetupError("Windows ownership/ACL inspection failed")
    try:
        owner_sid = sid_text(owner)
        if owner_sid not in trusted or not acl.value:
            raise SetupError("Untrusted Windows owner or unrestricted ACL")
        count = ctypes.c_ushort.from_address(acl.value + 4).value
        for index in range(count):
            ace = pointer()
            if not advapi.GetAce(acl, index, ctypes.byref(ace)):
                raise SetupError("Windows ACL inspection failed")
            kind, flags = ctypes.string_at(ace, 2)
            if flags & 8:  # INHERIT_ONLY_ACE has no rights on this object.
                continue
            if kind not in (0, 1):
                raise SetupError("Unsupported Windows ACL entry; custody not established")
            if kind == 1:
                continue
            mask = ctypes.c_uint32.from_address(ace.value + 4).value
            # File writes; directory replacement/deletion. Preserve system/admin custody.
            unsafe = 0x10000000 | 0x40000000 | 0x10000 | 0x40000 | 0x80000 | 0x40
            if not path.is_dir():
                unsafe |= 0x2 | 0x4 | 0x10 | 0x100
            sid = sid_text(pointer(ace.value + 8))
            # OWNER RIGHTS grants only the already checked owner (e.g. Python 0700 directories).
            if sid == "S-1-3-4":
                sid = owner_sid
            if mask & unsafe and sid not in trusted:
                raise SetupError("Writable Windows candidate ancestry")
    finally:
        kernel.LocalFree(descriptor)


def _source_tree(ctx, path, *, managed=False):
    roots = [ctx.here.parent]
    if not managed:
        roots.append(ctx.root)
    configured = ctx.profile.get("sources_root")
    if configured:
        roots.append(absolute(configured))
    if any(path.is_relative_to(root.resolve()) for root in roots) or (path / ".git").exists():
        raise SetupError("Source-tree or unbound private-root candidate refused")


def _custody(ctx, value, *, directory=False, managed=False):
    path = absolute(str(value))
    if managed and not path.is_relative_to(ctx.root):
        raise SetupError("Managed Rust path escaped its setup root")
    pending = list(path.parts[1:])
    cursor = Path(path.anchor)
    links = 0
    while True:
        _source_tree(ctx, cursor, managed=managed)
        info = cursor.lstat()
        if os.name == "nt":
            _windows_custody(cursor)
            if getattr(info, "st_file_attributes", 0) & 0x400 and not stat.S_ISLNK(info.st_mode):
                raise SetupError("Unsupported Windows reparse-point candidate")
        else:
            if info.st_uid not in (0, os.getuid()):
                raise SetupError("Candidate ancestry has an untrusted owner")
            sticky_root = stat.S_ISDIR(info.st_mode) and info.st_uid == 0 and info.st_mode & stat.S_ISVTX
            if not stat.S_ISLNK(info.st_mode) and info.st_mode & 0o022 and not sticky_root:
                raise SetupError("Candidate ancestry is writable by another account")
        if stat.S_ISLNK(info.st_mode):
            links += 1
            if links > 40:
                raise SetupError("Candidate has too many symbolic links")
            target = Path(os.readlink(cursor))
            target = Path(os.path.abspath(cursor.parent / target)) if not target.is_absolute() else target
            if managed and (".." in target.parts or not target.is_relative_to(ctx.root)):
                raise SetupError("Managed Rust link escaped its setup root")
            pending = list(target.parts[1:]) + pending
            cursor = Path(target.anchor)
            continue
        if pending:
            if not stat.S_ISDIR(info.st_mode):
                raise SetupError("Candidate ancestry is not a directory")
            cursor /= pending.pop(0)
            continue
        if directory:
            if not stat.S_ISDIR(info.st_mode):
                raise SetupError("Candidate launch/root directory is not a directory")
        elif not stat.S_ISREG(info.st_mode) or info.st_mode & (stat.S_ISUID | stat.S_ISGID):
            raise SetupError("Special or set-id candidate refused")
        elif not 0 < info.st_size <= MAX_EXECUTABLE:
            raise SetupError("Candidate file size is outside the bounded limit")
        return cursor


def _native(path, key):
    system, arch = key.split("-", 1)
    with path.open("rb") as stream:
        head = stream.read(64)
        if system == "linux":
            if (len(head) < 64 or head[:7] != b"\x7fELF\x02\x01\x01" or head[7] not in (0, 3) or
                    struct.unpack_from("<HHI", head, 16) not in
                    ((2, 62 if arch == "x86_64" else 183, 1), (3, 62 if arch == "x86_64" else 183, 1))):
                raise SetupError("Not a native 64-bit ELF executable")
        elif system == "windows":
            if len(head) < 64 or head[:2] != b"MZ":
                raise SetupError("Not a native PE executable")
            offset = struct.unpack_from("<I", head, 60)[0]
            if not 64 <= offset <= 1024 * 1024:
                raise SetupError("PE header offset exceeds the bounded limit")
            stream.seek(offset)
            pe = stream.read(26)
            if (len(pe) != 26 or pe[:4] != b"PE\0\0" or
                    struct.unpack_from("<H", pe, 4)[0] != (0x8664 if arch == "x86_64" else 0xaa64) or
                    not struct.unpack_from("<H", pe, 22)[0] & 2 or
                    struct.unpack_from("<H", pe, 22)[0] & 0x2000 or pe[24:26] != b"\x0b\x02"):
                raise SetupError("Not a native 64-bit PE executable")
        elif system == "macos":
            cpu = 0x1000007 if arch == "x86_64" else 0x100000c
            if head[:4] in (b"\xca\xfe\xba\xbe", b"\xca\xfe\xba\xbf"):
                if len(head) < 8:
                    raise SetupError("Truncated universal Mach-O header")
                wide = head[:4] == b"\xca\xfe\xba\xbf"
                count = struct.unpack_from(">I", head, 4)[0]
                if not 1 <= count <= 8:
                    raise SetupError("Universal Mach-O slice count exceeds the bound")
                stream.seek(8)
                records = stream.read(count * (32 if wide else 20))
                found = None
                for i in range(count):
                    record = records[i * (32 if wide else 20):(i + 1) * (32 if wide else 20)]
                    if len(record) != (32 if wide else 20):
                        raise SetupError("Truncated universal Mach-O header")
                    kind, _, offset, size = struct.unpack_from(">IIQQ" if wide else ">IIII", record)
                    if kind == cpu and size >= 32 and offset >= 8 + len(records) and offset + size <= path.stat().st_size:
                        found = offset
                        break
                if found is None:
                    raise SetupError("Universal Mach-O lacks the native architecture")
                stream.seek(found)
                head = stream.read(32)
            endian = {b"\xcf\xfa\xed\xfe": "<", b"\xfe\xed\xfa\xcf": ">"}.get(head[:4])
            if not endian or len(head) < 32 or struct.unpack_from(endian + "I", head, 4)[0] != cpu or struct.unpack_from(endian + "I", head, 12)[0] != 2:
                raise SetupError("Not a native 64-bit Mach-O executable")
        else:
            raise SetupError("Unsupported native image platform")


def _fingerprint(ctx, path, key, *, native=True, managed=False):
    path = _custody(ctx, path, managed=managed)
    if native:
        if os.name != "nt" and not os.access(path, os.X_OK):
            raise SetupError("Candidate is not executable")
        _native(path, key)
    with path.open("rb") as stream:
        digest = hashlib.file_digest(stream, "sha256").hexdigest()
    return {"path": str(path), "sha256": digest}


def _entries(directory, bounded):
    try:
        with os.scandir(directory) as entries:
            values = list(itertools.islice(entries, MAX_DIRECTORY_ENTRIES + 1))
    except FileNotFoundError:
        return []
    if len(values) > MAX_DIRECTORY_ENTRIES:
        bounded["directory_entries_truncated"] = True
    return sorted((Path(value.path) for value in values[:MAX_DIRECTORY_ENTRIES]), key=lambda p: p.name, reverse=True)


def _locations(ctx, name, expected, bounded):
    env = ctx.host_env
    home = Path(env.get("HOME") or env.get("USERPROFILE") or str(Path.home()))
    suffix = ".exe" if ctx.system == "windows" else ""
    commands = list(NAMES[name])
    if name == "python":
        commands.insert(0, "python" + ".".join(expected.split(".")[:2]))
    roots = [(home / ".local/bin", "user bin"), (home / ".cargo/bin", "cargo bin")]
    cargo = env.get("CARGO_HOME")
    if cargo:
        roots.insert(0, (Path(cargo) / "bin", "CARGO_HOME"))
    mise_default = Path(env.get("LOCALAPPDATA", str(home / "AppData/Local"))) / "mise" if ctx.system == "windows" else home / ".local/share/mise"
    mise = Path(env.get("MISE_DATA_DIR", str(mise_default)))
    installs = Path(env.get("MISE_INSTALLS_DIR", str(mise / "installs")))
    package = {"nextest": "cargo-nextest"}.get(name, name)
    for directory in (installs / package / expected, installs / name / expected):
        for child in ("bin", ".mise-bins", ""):
            roots.append((directory / child, "mise installed version"))
    asdf = Path(env.get("ASDF_DATA_DIR", str(home / ".asdf")))
    roots.append((asdf / "installs" / package / expected / "bin", "asdf installed version"))
    if ctx.system == "macos":
        for prefix in (Path("/opt/homebrew"), Path("/usr/local")):
            formula = "python@" + ".".join(expected.split(".")[:2]) if name == "python" else package
            for directory in _entries(prefix / "Cellar" / formula, bounded):
                roots.extend(((directory / "bin", "Homebrew Cellar"), (directory / "libexec/bin", "Homebrew libexec")))
            roots.extend(((prefix / "opt" / formula / "bin", "Homebrew opt"),
                          (prefix / "opt" / formula / "libexec/bin", "Homebrew opt libexec")))
    if ctx.system == "windows":
        local = Path(env.get("LOCALAPPDATA", str(home / "AppData/Local")))
        for base in (local / "Programs", Path(env.get("ProgramFiles", "C:/Program Files"))):
            roots.extend(((base / "nodejs", "Windows normal installation"),
                          (base / "Python" / ("Python" + "".join(expected.split(".")[:2])), "Windows normal installation"),
                          (base / ("Python" + "".join(expected.split(".")[:2])), "Windows normal installation")))
        roots.append((local / "Microsoft/WinGet/Links", "WinGet installed link"))
        for package in _entries(local / "Microsoft/WinGet/Packages", bounded):
            if (name == "uv" and package.name.startswith("astral-sh.uv_")) or (name == "node" and package.name.startswith("OpenJS.NodeJS")):
                roots.append((package, "WinGet installed package"))
    path_dirs = env.get("PATH", "").split(os.pathsep)
    bounded["path_directories_truncated"] = len(path_dirs) > MAX_PATH_DIRS
    roots = [(Path(value), "PATH") for value in path_dirs[:MAX_PATH_DIRS] if value] + roots
    seen = set()
    for directory, source in roots:
        if not directory.is_absolute():
            continue
        for command in commands:
            path = directory / (command + suffix)
            if str(path) not in seen:
                seen.add(str(path))
                yield path, source


def _dispatcher(path):
    parts = {part.lower() for part in path.parts}
    return "windowsapps" in parts or ("shims" in parts and any("mise" in p or "asdf" in p for p in parts)) or path.name.lower() in {"mise", "asdf", "rustup", "rustup.exe"}


def _version(ctx, name, path, expected, env):
    if name == "python":
        argv = [str(path), "-I", "-S", "--version"]
    else:
        argv = [str(path), "--version"]
    result = ctx.run(argv, timeout=PROBE_TIMEOUT, env=env)
    line = (result.stdout or result.stderr).strip().splitlines()
    line = line[0] if line else ""
    patterns = {"python": r"Python (\d+\.\d+\.\d+)", "uv": r"uv (\d+\.\d+\.\d+)(?:\s.*)?",
                "node": r"v(\d+\.\d+\.\d+)", "nextest": r"cargo-nextest (\d+\.\d+\.\d+)(?:\s.*)?"}
    match = re.fullmatch(patterns[name], line)
    version = match[1] if match else None
    if result.returncode:
        raise SetupError("Native version probe failed (exit %s)" % result.returncode)
    return version, version == expected


def _rust_layout(ctx, candidate, key, target, *, managed=False):
    env = candidate["environment"]
    if set(env) != {"CARGO_HOME", "RUSTUP_HOME", "RUSTUP_TOOLCHAIN"}:
        raise SetupError("Rust reuse requires exact original homes and installed selector")
    cargo_home = _custody(ctx, absolute(env["CARGO_HOME"]), directory=True, managed=managed)
    rustup_home = _custody(ctx, absolute(env["RUSTUP_HOME"]), directory=True, managed=managed)
    selector = env["RUSTUP_TOOLCHAIN"]
    expected = candidate["version"]
    if selector not in (expected + "-" + target, "stable-" + target, expected, "stable"):
        raise SetupError("Rust selector is not an installed version or stable native selector")
    root = _custody(ctx, rustup_home / "toolchains" / selector, directory=True, managed=managed)
    if not root.is_relative_to(rustup_home / "toolchains"):
        raise SetupError("Rust selector escaped the original rustup home")
    suffix = ".exe" if key.startswith("windows-") else ""
    binary = lambda name: root / "bin" / (name + suffix)
    if str(_custody(ctx, binary("rustc"), managed=managed)) != candidate["path"] or not Path(candidate["path"]).is_relative_to(root):
        raise SetupError("Rust compiler escaped its recorded toolchain root")
    if absolute(candidate["launch_dir"]) != absolute(env["CARGO_HOME"]) / "bin":
        raise SetupError("Rust launch directory differs from the original cargo home")
    _custody(ctx, candidate["launch_dir"], directory=True, managed=managed)
    files = {name: binary(name) for name in RUST_BINARIES}
    files.update(rustup=cargo_home / "bin" / ("rustup" + suffix),
                 cargo_launcher=Path(candidate["launch_dir"]) / ("cargo" + suffix),
                 components=root / "lib/rustlib/components")
    components = _custody(ctx, files["components"], managed=managed)
    if components.stat().st_size > 65536:
        raise SetupError("Rust component manifest exceeds the bounded limit")
    installed = set(components.read_text(encoding="utf-8").splitlines())
    required = ("rustc", "cargo", "rustfmt-preview", "clippy-preview")
    if "rust-std-" + target not in installed or not all(name in installed or name + "-" + target in installed for name in required):
        raise SetupError("Rust native std/cargo/clippy/rustfmt components are incomplete")
    std_dir = _custody(ctx, root / "lib/rustlib" / target / "lib", directory=True, managed=managed)
    with os.scandir(std_dir) as entries:
        native_libraries = list(itertools.islice(entries, 257))
    std = [Path(entry.path) for entry in native_libraries[:256] if entry.name.startswith("libstd-") and entry.name.endswith(".rlib")]
    if len(native_libraries) > 256 or len(std) != 1:
        raise SetupError("One native Rust std library was not found within 256 entries")
    files["rust-std"] = std[0]
    records = {}
    for name, path in files.items():
        records[name] = _fingerprint(ctx, path, key, native=name not in {"components", "rust-std"}, managed=managed)
        if name not in {"rustup", "cargo_launcher"} and not Path(records[name]["path"]).is_relative_to(root):
            raise SetupError("Rust companion escaped its installed toolchain root")
    with std[0].open("rb") as stream:
        if stream.read(8) != b"!<arch>\n":
            raise SetupError("Native Rust std library is not an rlib archive")
    if records["cargo_launcher"]["sha256"] != records["rustup"]["sha256"]:
        raise SetupError("Cargo launcher is not the observed rustup manager")
    return records


def managed_rust_layout(ctx, compiler, manager, target):
    """Observe binaries beneath the already selected, private setup root."""
    info = ctx.root.lstat()
    if not stat.S_ISDIR(info.st_mode) or (os.name != "nt" and (info.st_uid != os.getuid() or info.st_mode & 0o077)):
        raise SetupError("Managed Rust requires a private setup directory")
    catalog, key = _catalog(ctx)
    if target != catalog["platforms"][key]["target"]:
        raise SetupError("Managed Rust target differs from the pinned native catalog")
    version = catalog["versions"]["rust"]
    environment = {"CARGO_HOME": str(ctx.root / "cargo"), "RUSTUP_HOME": str(ctx.root / "rustup"),
                   "RUSTUP_TOOLCHAIN": version + "-" + target}
    candidate = {"path": str(compiler), "version": version, "environment": environment,
                 "launch_dir": str(ctx.root / "cargo/bin")}
    records = _rust_layout(ctx, candidate, key, target, managed=True)
    if records["rustup"]["path"] != str(manager):
        raise SetupError("Managed Rust manager differs from the setup binding")
    return environment, records


def _rust_candidates(ctx, version, key, target):
    env = ctx.host_env
    if not env.get("CARGO_HOME") or not env.get("RUSTUP_HOME"):
        raise SetupError("Discovery requires explicit original cargo/rustup homes")
    suffix = ".exe" if ctx.system == "windows" else ""
    for selector in (version + "-" + target, version, "stable-" + target, "stable"):
        path = Path(env["RUSTUP_HOME"]) / "toolchains" / selector / "bin" / ("rustc" + suffix)
        yield path, "rustup installed toolchain", {"CARGO_HOME": env["CARGO_HOME"], "RUSTUP_HOME": env["RUSTUP_HOME"], "RUSTUP_TOOLCHAIN": selector}


def discover(ctx, name):
    """Return a cached proposal and bounded observations; never run a manager or Cargo."""
    if name not in NAMES:
        raise SetupError("Unknown discovery tool")
    cache = getattr(ctx, "_tool_discovery_cache", None)
    if cache is None:
        cache = ctx._tool_discovery_cache = {}
    if name in cache:
        return copy.deepcopy(cache[name])
    catalog, key = _catalog(ctx)
    expected = catalog["versions"][name]
    target = catalog["platforms"][key]["target"]
    bounded = {"max_candidates": MAX_CANDIDATES, "max_path_directories": MAX_PATH_DIRS,
               "max_directory_entries": MAX_DIRECTORY_ENTRIES, "probe_timeout_seconds": PROBE_TIMEOUT,
               "max_file_bytes": MAX_EXECUTABLE, "candidates_examined": 0, "candidates_truncated": False,
               "search_budget_seconds": SEARCH_SECONDS, "search_budget_reached": False,
               "path_directories_truncated": False, "directory_entries_truncated": False}
    observations = []
    candidate = None
    locations = _rust_candidates(ctx, expected, key, target) if name == "rust" else ((p, s, {}) for p, s in _locations(ctx, name, expected, bounded))
    seen = set()
    probe_env = dict(ctx.host_env)
    probe_env.update(RUSTUP_AUTO_INSTALL="0", RUSTUP_NO_UPDATE_CHECK="1", UV_PYTHON_DOWNLOADS="never", UV_NO_CONFIG="1", MISE_AUTO_INSTALL="0")
    deadline = time.monotonic() + SEARCH_SECONDS
    for path, source, environment in locations:
        if time.monotonic() >= deadline:
            bounded["search_budget_reached"] = True
            break
        try:
            if not path.exists() and not path.is_symlink():
                continue
            if bounded["candidates_examined"] >= MAX_CANDIDATES:
                bounded["candidates_truncated"] = True
                break
            bounded["candidates_examined"] += 1
            observation = {"path": str(path), "source": source}
            if _dispatcher(path):
                raise SetupError("Installation-capable dispatch shim skipped")
            record = _fingerprint(ctx, path, key)
            if _dispatcher(Path(record["path"])):
                raise SetupError("Installation-capable dispatch target skipped")
            identity = (record["path"], record["sha256"], tuple(environment.items()))
            if identity in seen:
                observations.append(dict(observation, status="duplicate"))
                continue
            seen.add(identity)
            _custody(ctx, path.parent, directory=True)
            item = dict(record, version=expected, platform=key, source=source, launch_dir=str(path.parent), environment=environment, companions={})
            if name == "rust":
                item["launch_dir"] = str(Path(environment["CARGO_HOME"]) / "bin")
                item["companions"] = _rust_layout(ctx, item, key, target)
                result = ctx.run([record["path"], "-Vv"], timeout=PROBE_TIMEOUT, env=dict(probe_env, **environment))
                fields = dict(line.split(": ", 1) for line in result.stdout.splitlines()[1:] if ": " in line)
                first = result.stdout.splitlines()[0] if result.stdout.splitlines() else ""
                match = re.fullmatch(r"rustc (\d+\.\d+\.\d+) \([^\r\n]+\)", first)
                actual = fields.get("release")
                matches = not result.returncode and match and match[1] == expected and actual == expected and fields.get("host") == target
            else:
                actual, matches = _version(ctx, name, Path(record["path"]), expected, probe_env)
            if not matches:
                observations.append(dict(observation, status="mismatch", version=actual, expected_version=expected))
                continue
            # Recheck after probing: a command or concurrent manager must not alter the proposal.
            validate(ctx, name, item)
            observations.append(dict(observation, status="matching", version=expected))
            candidate = item
            break
        except (SetupError, OSError, ValueError, RuntimeError) as error:
            observations.append({"path": str(path), "source": source, "status": "refused", "reason": str(error)[:300]})
    result = {"candidate": candidate, "observed": observations, "bounded": bounded}
    cache[name] = copy.deepcopy(result)
    return result


def validate(ctx, name, candidate):
    """Revalidate exact persisted fingerprints and roots without execution or writes."""
    try:
        return _validate(ctx, name, candidate)
    except SetupError:
        raise
    except (OSError, ValueError, RuntimeError, TypeError) as error:
        raise SetupError("External tool revalidation failed: " + str(error)[:200]) from error


def _validate(ctx, name, candidate):
    catalog, key = _catalog(ctx)
    if name not in NAMES or not isinstance(candidate, dict) or set(candidate) != FIELDS:
        raise SetupError("External tool candidate has an unsupported shape")
    if candidate["platform"] != key or candidate["version"] != catalog["versions"][name]:
        raise SetupError("External tool version/platform differs from the pinned native catalog")
    if not isinstance(candidate["source"], str) or not candidate["source"] or len(candidate["source"]) > 200 or any(ord(c) < 32 or ord(c) == 127 for c in candidate["source"]):
        raise SetupError("Invalid external tool origin")
    for field in ("path", "launch_dir"):
        absolute(candidate[field])
    if not isinstance(candidate["sha256"], str) or not DIGEST.fullmatch(candidate["sha256"]):
        raise SetupError("Invalid external executable fingerprint")
    if not isinstance(candidate["environment"], dict) or not isinstance(candidate["companions"], dict):
        raise SetupError("Invalid external tool environment/companions")
    if _dispatcher(Path(candidate["path"])) or _dispatcher(Path(candidate["launch_dir"])):
        raise SetupError("Installation-capable dispatch candidate refused")
    expected = {"path": candidate["path"], "sha256": candidate["sha256"]}
    if _fingerprint(ctx, candidate["path"], key) != expected:
        raise SetupError("External executable changed since discovery/admission")
    _custody(ctx, candidate["launch_dir"], directory=True)
    if name == "rust":
        if set(candidate["companions"]) != RUST_COMPANIONS:
            raise SetupError("Rust companion set is incomplete or unsupported")
        for record in candidate["companions"].values():
            if not isinstance(record, dict) or set(record) != {"path", "sha256"} or not isinstance(record["sha256"], str) or not DIGEST.fullmatch(record["sha256"]):
                raise SetupError("Invalid Rust companion fingerprint")
            absolute(record["path"])
        if _rust_layout(ctx, candidate, key, catalog["platforms"][key]["target"]) != candidate["companions"]:
            raise SetupError("Rust companion/root identity changed since admission")
    elif candidate["environment"] or candidate["companions"]:
        raise SetupError("Only Rust candidates may carry environment/companions")
    return Path(candidate["path"])
