"""Pinned tools, explicitly reused by reference or installed in a private root."""
from __future__ import annotations

from copy import deepcopy
import json
import os
from pathlib import Path, PurePosixPath
import shutil
import stat
import tarfile
import tempfile
import time
import urllib.parse
import urllib.request
import zipfile

from environment_core import Probe, Step, SetupError, check_path, platform_key, private_directory, sha256, strict_json
import tool_discovery

MAX_DOWNLOAD = 256 * 1024 * 1024
MAX_EXECUTABLE = 128 * 1024 * 1024
# The pinned Node distribution has 5,888 members, including headers/npm.
# Inspect the whole bounded archive so a late duplicate cannot be accepted.
MAX_ARCHIVE_MEMBERS = 8192


def installer_paths(ctx, names):
    """Validate known installer write roots before launching vendor code."""
    if not ctx.approved:
        raise SetupError("Installer destination preparation requires current approval")
    for name in names:
        path = check_path(ctx.root / name)
        if path.exists() and not path.is_dir():
            raise SetupError("Installer destination is not a directory: " + name)
    for name in names:
        private_directory(ctx.root / name)


def _digest(value):
    return isinstance(value, str) and len(value) == 64 and all(c in "0123456789abcdef" for c in value)


def _launcher_path(ctx, name, value, expected_hash):
    if not isinstance(value, str) or any(ord(c) < 32 or ord(c) == 127 for c in value):
        raise SetupError("Malformed launcher executable path")
    path = Path(value)
    if not path.is_absolute() or str(path.resolve(strict=True)) != value:
        raise SetupError("Launcher executable must be an absolute resolved path")
    reference = selection(ctx, name)
    if reference:
        if reference["path"] != value or reference["sha256"] != expected_hash:
            raise SetupError("Launcher differs from the admitted external tool")
    else:
        check_path(path)
        item = bindings(ctx).get(name)
        if item and (selected(ctx, name) != path or item["sha256"] != expected_hash):
            raise SetupError("Launcher differs from the recorded managed tool")
        if name == "uv":
            expected = ctx.root / "bin" / ("uv.exe" if ctx.system == "windows" else "uv")
            if path != expected:
                raise SetupError("Managed launcher uv escaped its installation path")
        elif not path.is_relative_to(ctx.root / "python"):
            raise SetupError("Managed Python escaped its installation root")
    if not path.is_file() or sha256(path) != expected_hash:
        raise SetupError("Launcher executable bytes changed; nothing was executed")
    return path


def launcher_record(ctx):
    path = ctx.root / "launcher.tsv"
    if not path.exists():
        return None
    check_path(path)
    if path.stat().st_size > 8192:
        raise SetupError("Launcher identity exceeds its bound")
    with path.open(encoding="utf-8", newline="") as stream:
        text = stream.read()
    fields = text.rstrip("\n").split("\t")
    if text.count("\n") != 1 or len(fields) != 6:
        raise SetupError("Malformed launcher identity")
    magic, target = fields[:2]
    if target != platform_key():
        raise SetupError("Launcher platform/catalog identity changed")
    if magic == "critx.setup-launcher/2":
        uv_hash, py_hash, uv_path, py_path = fields[2:]
        if not all(_digest(value) for value in (uv_hash, py_hash)):
            raise SetupError("Malformed launcher digest")
        if not any(selection(ctx, name) for name in ("uv", "python")):
            raise SetupError("External launcher has no admitted external participant")
        return {"uv": _launcher_path(ctx, "uv", uv_path, uv_hash),
                "python": _launcher_path(ctx, "python", py_path, py_hash)}
    _, _, uv_hash, archive_hash, py_hash, relative = fields
    pin = catalog(ctx)["platforms"][platform_key()]["uv"]
    if magic != "critx.setup-launcher/1" or archive_hash != pin["sha256"]:
        raise SetupError("Launcher platform/catalog identity changed")
    if not all(_digest(value) for value in (uv_hash, py_hash)):
        raise SetupError("Malformed launcher digest")
    if not relative.startswith("python/") or any(c not in "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789._+/-" for c in relative) or ".." in PurePosixPath(relative).parts:
        raise SetupError("Launcher Python path is not a confined distribution path")
    uv = check_path(ctx.root / "bin" / ("uv.exe" if ctx.system == "windows" else "uv"))
    python = check_path(ctx.root / relative)
    if not uv.is_file() or not python.is_file() or sha256(uv) != uv_hash or sha256(python) != py_hash:
        raise SetupError("Managed launcher bytes changed; nothing was executed")
    return {"uv": uv, "python": python}


def write_launcher(ctx, uv, python):
    if not ctx.approved:
        raise SetupError("Launcher writes require current approval")
    uv = Path(uv).resolve(strict=True)
    python = Path(python).resolve(strict=True)
    external = any(selection(ctx, name) for name in ("uv", "python"))
    uv_hash, py_hash = sha256(uv), sha256(python)
    _launcher_path(ctx, "uv", str(uv), uv_hash)
    _launcher_path(ctx, "python", str(python), py_hash)
    if external:
        fields = ("critx.setup-launcher/2", platform_key(), uv_hash, py_hash, str(uv), str(python))
    else:
        fields = ("critx.setup-launcher/1", platform_key(), uv_hash,
                  catalog(ctx)["platforms"][platform_key()]["uv"]["sha256"],
                  py_hash, python.relative_to(ctx.root).as_posix())
    line = "\t".join(fields) + "\n"
    path = ctx.root / "launcher.tsv"
    if path.exists():
        check_path(path)
        if path.read_text() != line:
            raise SetupError("Existing launcher identity differs; preserve it and select a fresh environment")
        return
    ctx.write_private(path, line)


def catalog(ctx):
    value = strict_json((ctx.here / "catalog.json").read_bytes())
    if value.get("format") != "critx.setup-catalog/1" or platform_key() not in value["platforms"]:
        raise SetupError("The bundled catalog does not admit this platform")
    return value


def bindings(ctx):
    path = ctx.root / "tool-bindings.json"
    if not path.exists():
        return {}
    check_path(path)
    value = strict_json(path.read_bytes())
    if not isinstance(value, dict) or value.get("format") not in ("critx.setup-tool-bindings/1", "critx.setup-tool-bindings/2") or not isinstance(value.get("tools"), dict):
        raise SetupError("Existing tool bindings are not a wizard-owned record")
    values = value["tools"]
    for item in values.values():
        if not isinstance(item, dict):
            raise SetupError("Malformed tool binding")
        if value["format"] == "critx.setup-tool-bindings/1":
            if "origin" in item:
                raise SetupError("Legacy bindings describe managed tools only")
            item["origin"] = "managed"
        if item.get("origin") == "external":
            if set(item) != {"origin", "reference"} or not isinstance(item["reference"], dict):
                raise SetupError("Malformed external tool binding")
        elif item.get("origin") == "managed":
            if not {"path", "version", "sha256"} <= set(item) or set(item) - {"origin", "path", "version", "sha256", "source"}:
                raise SetupError("Malformed managed tool binding")
            if not all(isinstance(item[key], str) for key in ("path", "version", "sha256")) or not _digest(item["sha256"]):
                raise SetupError("Malformed managed tool identity")
        else:
            raise SetupError("Unknown tool binding origin")
    if getattr(ctx, "managed_only", False) and any(item["origin"] == "external" for item in values.values()):
        raise SetupError("Managed-only cannot use an external-bound root; select a separate private root")
    return values


def _write_bindings(ctx, values):
    path = ctx.root / "tool-bindings.json"
    ctx.write_private(path, json.dumps({"format": "critx.setup-tool-bindings/2", "tools": values}, indent=2) + "\n", replace=path.exists())


def bind(ctx, name, path, version, source):
    if not ctx.approved:
        raise SetupError("Tool binding writes require current approval")
    path = Path(path).resolve(strict=True)
    if not path.is_relative_to(ctx.root):
        raise SetupError("Managed tools must remain beneath the private root")
    check_path(path.parent)
    info = path.stat()
    if not path.is_file() or (os.name != "nt" and (info.st_uid not in (0, os.getuid()) or info.st_mode & 0o022)):
        raise SetupError("Managed executable custody is unsafe")
    values = bindings(ctx)
    if name in values:
        existing = selected(ctx, name)
        if values[name]["origin"] != "managed" or existing != path or values[name]["version"] != version:
            raise SetupError("Existing tool binding differs; select a fresh environment")
        return
    values[name] = {"origin": "managed", "path": str(path), "version": version, "sha256": sha256(path), "source": source}
    _write_bindings(ctx, values)


def selection(ctx, name):
    """Return revalidated admitted external metadata, never a discovery proposal."""
    item = bindings(ctx).get(name)
    if not item or item["origin"] != "external":
        return None
    tool_discovery.validate(ctx, name, item["reference"])
    return item["reference"]


def selected(ctx, name):
    item = bindings(ctx).get(name)
    if item:
        if item["origin"] == "external":
            return tool_discovery.validate(ctx, name, item["reference"])
        path = Path(item["path"])
        if not path.is_absolute() or not path.is_relative_to(ctx.root):
            raise SetupError("Tool binding escapes the private root")
        check_path(path.parent)
        if not path.is_file() or path.is_symlink() or getattr(path.lstat(), "st_file_attributes", 0) & 0x400:
            raise SetupError("Bound executable is missing or replaced by a link")
        if sha256(path) != item["sha256"]:
            raise SetupError("Bound executable changed; no execution or automatic replacement")
        return path
    if name in ("uv", "python"):
        launcher = launcher_record(ctx)
        if launcher:
            return launcher[name]
    if name == "uv":
        receipt = ctx.root / "bootstrap-receipt.json"
        path = ctx.root / "bin" / ("uv.exe" if ctx.system == "windows" else "uv")
        if receipt.exists() and path.exists():
            check_path(receipt)
            check_path(path)
            data = strict_json(receipt.read_bytes())
            pin = catalog(ctx)["platforms"][platform_key()]["uv"]
            if (data.get("format") == "critx.setup-bootstrap/1" and data.get("platform") == platform_key()
                    and data.get("uv_archive_sha256") == pin["sha256"] and data.get("uv_sha256") == sha256(path)):
                return path
            raise SetupError("Bootstrap executable no longer matches its captured identity")
    return None


def _discovered(ctx, name):
    if not hasattr(ctx, "_tool_reuse"):
        ctx._tool_reuse = {}
    if name not in ctx._tool_reuse:
        ctx._tool_reuse[name] = deepcopy(tool_discovery.discover(ctx, name))
    return ctx._tool_reuse[name]


def _offer(ctx, name, detail):
    if getattr(ctx, "managed_only", False):
        return Probe("missing", detail, {"discovery": "disabled by managed-only"})
    result = _discovered(ctx, name)
    candidate = result["candidate"]
    metrics = {"discovery": deepcopy(result)}
    if candidate is None:
        mismatches = [f"{item.get('version', 'unknown')} at {item['path']}" for item in result["observed"] if item["status"] == "mismatch"]
        refused = sum(item["status"] == "refused" for item in result["observed"])
        summary = ("; found other versions: " + "; ".join(mismatches[:2])) if mismatches else ""
        if refused:
            summary += f"; {refused} candidate(s) refused or unsupported (details with --verbose)"
        if result["bounded"].get("search_budget_reached") or result["bounded"].get("candidates_truncated"):
            summary += "; search limit reached, so this is not a complete machine inventory"
        return Probe("missing", detail + "; no matching installation admitted by bounded search" + summary, metrics)
    tool_discovery.validate(ctx, name, candidate)
    metrics.update({"candidate": deepcopy(candidate), "path": candidate["path"], "origin": "external"})
    proposal = (f"Reuse {name} {candidate['version']} at {candidate['path']}; write a private reference only; "
                "do not copy, upgrade or change the existing installation")
    return Probe("available", f"Found {name} {candidate['version']} at {candidate['path']} ({candidate['source']}); approve reuse to select it", metrics, proposal=proposal)


def _external_probe(ctx, name):
    reference = selection(ctx, name)
    if reference is None:
        return None
    return Probe("ready", f"Admitted external {name} {reference['version']}",
                 {"path": reference["path"], "sha256": reference["sha256"],
                  "origin": "external", "reference": reference})


def _apply(ctx, name, installer):
    if not ctx.approved:
        raise SetupError("Tool adoption or installation requires current approval")
    existing = selected(ctx, name)
    if selection(ctx, name):
        return
    candidate = None if existing or getattr(ctx, "managed_only", False) else _discovered(ctx, name)["candidate"]
    if candidate is None:
        installer(ctx)
        return
    tool_discovery.validate(ctx, name, candidate)
    values = bindings(ctx)
    if name in values:
        raise SetupError("Existing binding changed during approval; select a fresh environment")
    values[name] = {"origin": "external", "reference": deepcopy(candidate)}
    _write_bindings(ctx, values)


def download(ctx, entry):
    if not ctx.approved:
        raise SetupError("Downloads require explicit action approval")
    url = urllib.parse.urlsplit(entry["url"])
    if url.scheme != "https" or url.hostname not in {"github.com", "static.rust-lang.org", "nodejs.org"} or url.username or url.password:
        raise SetupError("Catalog download is outside admitted vendor origins")
    directory = private_directory(ctx.root / "cache/artifacts")
    destination = directory / entry["sha256"]
    if destination.exists():
        check_path(destination)
        if sha256(destination) != entry["sha256"]:
            raise SetupError("Cached archive digest changed; preserve/investigate it before another attempt")
        return destination
    fd, temporary = tempfile.mkstemp(prefix=".download-", dir=directory)
    start = time.monotonic()
    last = start
    count = 0
    try:
        request = urllib.request.Request(entry["url"], headers={"User-Agent": "CritX-test-environment-setup/1"})
        with urllib.request.urlopen(request, timeout=30) as response, os.fdopen(fd, "wb") as output:
            fd = None
            final = urllib.parse.urlsplit(response.url)
            if final.scheme != "https" or final.hostname not in {"github.com", "release-assets.githubusercontent.com", "objects.githubusercontent.com", "static.rust-lang.org", "nodejs.org"}:
                raise SetupError("Vendor redirect is outside admitted HTTPS origins")
            while chunk := response.read(65536):
                count += len(chunk)
                if count > MAX_DOWNLOAD or (entry.get("bytes") and count > entry["bytes"]) or time.monotonic() - start > 600:
                    raise SetupError("Download exceeded its size/time boundary")
                output.write(chunk)
                if time.monotonic() - last >= 2:
                    elapsed = time.monotonic() - start
                    ctx.note(f"  downloaded {count / 2**20:.1f} MiB in {elapsed:.1f}s ({count / 2**20 / elapsed:.1f} MiB/s)")
                    last = time.monotonic()
            output.flush()
            os.fsync(output.fileno())
        if (entry.get("bytes") and count != entry["bytes"]) or sha256(temporary) != entry["sha256"]:
            raise SetupError("Downloaded bytes do not match the pinned vendor asset")
        os.replace(temporary, destination)
        return destination
    finally:
        if fd is not None:
            os.close(fd)
        if os.path.exists(temporary):
            os.unlink(temporary)


def extract_executable(archive, member, destination):
    """Copy only one regular executable to an owned filename; never extract archive paths."""
    def match(name):
        if PurePosixPath(name).is_absolute() or ".." in PurePosixPath(name).parts or "\\" in name:
            return False
        return name == member or ("/" not in member and PurePosixPath(name).name == member)
    def copy(stream, size):
        if size > MAX_EXECUTABLE:
            raise SetupError("Executable exceeds 128 MiB")
        remaining = size
        with open(destination, "xb") as output:
            while remaining:
                chunk = stream.read(min(65536, remaining))
                if not chunk:
                    raise SetupError("Truncated executable")
                output.write(chunk)
                remaining -= len(chunk)
            if stream.read(1):
                raise SetupError("Executable exceeds its declared size")
    if zipfile.is_zipfile(archive):
        with zipfile.ZipFile(archive) as bundle:
            entries = bundle.infolist()
            if len(entries) > MAX_ARCHIVE_MEMBERS:
                raise SetupError(f"Archive member limit exceeded ({MAX_ARCHIVE_MEMBERS})")
            matches = [item for item in entries if match(item.filename)]
            if len(matches) != 1 or matches[0].is_dir() or stat.S_ISLNK(matches[0].external_attr >> 16):
                raise SetupError("Archive must contain one regular matching executable")
            with bundle.open(matches[0]) as stream:
                copy(stream, matches[0].file_size)
    else:
        with tarfile.open(archive, "r:*") as bundle:
            found = None
            for index, item in enumerate(bundle):
                if index >= MAX_ARCHIVE_MEMBERS:
                    raise SetupError(f"Archive member limit exceeded ({MAX_ARCHIVE_MEMBERS})")
                if match(item.name):
                    if found is not None or not item.isfile():
                        raise SetupError("Archive must contain one regular matching executable")
                    found = item
            if found is None:
                raise SetupError("Pinned executable member is absent")
            with bundle.extractfile(found) as stream:
                copy(stream, found.size)


def install_asset(ctx, name, filename, *, binding_name=None):
    binding_name = binding_name or name
    if selection(ctx, binding_name):
        raise SetupError("An external tool is admitted; its installation is never passed to a managed installer")
    entry = catalog(ctx)["platforms"][platform_key()][name]
    source = download(ctx, entry)
    destination = ctx.root / "bin" / filename
    private_directory(destination.parent)
    if destination.exists():
        old = selected(ctx, binding_name)
        if old != destination:
            raise SetupError("An unbound file occupies the managed executable path; it was not replaced")
        return old
    stage = Path(tempfile.mkdtemp(prefix=".install-", dir=destination.parent))
    try:
        temporary = stage / filename
        if entry["member"]:
            extract_executable(source, entry["member"], temporary)
        else:
            if source.stat().st_size > MAX_EXECUTABLE:
                raise SetupError("Executable exceeds 128 MiB")
            shutil.copyfile(source, temporary)
        temporary.chmod(0o700)
        os.replace(temporary, destination)
        bind(ctx, binding_name, destination, catalog(ctx)["versions"][name], entry)
        return destination
    finally:
        shutil.rmtree(stage)


def version_probe(ctx, name, expected, flag="--version"):
    path = selected(ctx, name)
    if not path:
        return _offer(ctx, name, f"Managed {name} {expected} is not installed in the selected root")
    external = _external_probe(ctx, name)
    if external:
        return external
    result = ctx.run([str(path), flag])
    value = (result.stdout or result.stderr).strip().splitlines()
    line = value[0] if value else ""
    tokens = line.replace("v", " ").split()
    if result.returncode or expected not in tokens:
        return Probe("blocked", f"{name} version probe did not establish {expected}", {"exit": result.returncode, "observed_version_line": line[:200]})
    return Probe("ready", line, {"path": str(path), "sha256": sha256(path)})


def python_probe(ctx):
    existing = selected(ctx, "python")
    if not existing:
        directory = check_path(ctx.root / "python")
        if directory.exists() and any(directory.iterdir()):
            return Probe("blocked", "Managed Python has no recorded launcher identity; inspect the partial/unbound installation or select a fresh root")
        return _offer(ctx, "python", "Managed Python 3.14.0 has not been installed and bound")
    external = _external_probe(ctx, "python")
    if external:
        return external
    result = ctx.run([str(existing), "--version"])
    if result.returncode or result.stdout.strip() != "Python 3.14.0":
        return Probe("blocked", "Managed Python has the wrong version")
    return Probe("ready", result.stdout.strip(), {"path": str(existing), "sha256": sha256(existing)})


def install_python(ctx):
    if selection(ctx, "python"):
        raise SetupError("Admitted external Python is never passed to a managed installer")
    installer_paths(ctx, ("python", "cache", "cache/uv"))
    if not selected(ctx, "python") and any((ctx.root / "python").iterdir()):
        raise SetupError("Unbound Python installation is not executed or overwritten; inspect it or use a fresh root")
    uv = selected(ctx, "uv")
    if not uv:
        raise SetupError("Install uv first")
    argv = [str(uv), "python", "install", "3.14.0", "--no-bin"]
    if ctx.system == "windows":
        argv.append("--no-registry")
    ctx.change(argv, env={"UV_PYTHON_DOWNLOADS": "manual", "UV_NO_CONFIG": "1"})
    found = ctx.run([str(uv), "python", "find", "--managed-python", "--offline", "3.14.0"])
    if found.returncode:
        raise SetupError("Installed Python path could not be resolved")
    write_launcher(ctx, uv, Path(found.stdout.strip()))
    probe = python_probe(ctx)
    if probe.status != "ready":
        raise SetupError(probe.detail)
    bind(ctx, "python", Path(probe.metrics["path"]), "3.14.0", {"resolver": "uv 0.13.8 pinned distribution catalog", "uv_sha256": sha256(uv)})


def rust_probe(ctx):
    external = _external_probe(ctx, "rust")
    if external:
        return external
    version = catalog(ctx)["versions"]["rust"]
    recorded = bindings(ctx).get("rust")
    if recorded and recorded["version"] != version:
        command = (r".\test-environments\setup-windows.ps1 -Root 'C:\path\to\new-env' wizard"
                   if ctx.system == "windows"
                   else f"./test-environments/setup-{ctx.system}.sh wizard --root /absolute/path/to/new-env")
        return Probe("blocked", f"This environment has managed Rust {recorded['version']}; the catalog requires Rust {version}. "
                     f"Choose a fresh absolute environment root and substitute it in this command from tools/: {command}")
    existing = selected(ctx, "rust")
    rustup = selected(ctx, "rustup")
    if not rustup:
        if existing:
            return Probe("missing", "Managed rustup is absent for the recorded Rust installation")
        return _offer(ctx, "rust", f"Managed rustup and Rust {version} are not installed")
    result = ctx.run([str(rustup), "which", "--toolchain", version, "rustc"])
    if result.returncode:
        if existing:
            return Probe("missing", f"Rust {version} toolchain is not installed")
        return _offer(ctx, "rust", f"Rust {version} toolchain is not installed")
    path = Path(result.stdout.strip()).resolve()
    if not path.is_relative_to(ctx.root / "rustup"):
        return Probe("blocked", "Rust toolchain escaped the private root")
    if existing and existing != path:
        return Probe("blocked", "Rust compiler selection changed since its recorded installation")
    result = ctx.run([str(path), "-Vv"])
    if result.returncode or not result.stdout.startswith(f"rustc {version} "):
        return Probe("blocked", "Rust compiler did not report the pinned version")
    components = ctx.run([str(rustup), "component", "list", "--toolchain", version, "--installed"])
    if components.returncode or not all(name in components.stdout for name in ("clippy", "rustfmt")):
        if existing:
            return Probe("missing", "Rust is present but clippy/rustfmt components are incomplete")
        return _offer(ctx, "rust", "Rust is present but clippy/rustfmt components are incomplete")
    return Probe("ready", result.stdout.splitlines()[0], {"path": str(path), "sha256": sha256(path), "rustc_verbose": result.stdout.strip()})


def install_rust(ctx):
    if selection(ctx, "rust"):
        raise SetupError("Admitted external Rust is never passed to a managed installer")
    pins = catalog(ctx)
    version = pins["versions"]["rust"]
    platform = pins["platforms"][platform_key()]
    installer_paths(ctx, ("cargo", "cargo/bin", "rustup", "rustup/toolchains", "rustup/downloads", "rustup/tmp", "rustup/update-hashes"))
    toolchain = check_path(ctx.root / "rustup/toolchains" / (version + "-" + platform["target"]))
    if toolchain.exists() and not toolchain.is_dir():
        raise SetupError("Pinned toolchain destination is not a directory")
    if ctx.system == "windows" and toolchain.exists():
        private_directory(toolchain)
    rustup = selected(ctx, "rustup")
    if not rustup:
        name = "rustup-init.exe" if ctx.system == "windows" else "rustup-init"
        installer = install_asset(ctx, "rustup", name, binding_name="rustup-installer")
        ctx.change([str(installer), "-y", "--no-modify-path", "--profile", "minimal", "--default-toolchain", "none", "--default-host", platform["target"]])
        rustup = ctx.root / "cargo/bin" / ("rustup.exe" if ctx.system == "windows" else "rustup")
        bind(ctx, "rustup", rustup, "1.29.3", platform["rustup"])
    ctx.change([str(rustup), "toolchain", "install", version, "--profile", "minimal", "--component", "clippy", "--component", "rustfmt", "--no-self-update"])
    probe = rust_probe(ctx)
    if probe.status != "ready":
        raise SetupError(probe.detail)
    bind(ctx, "rust", Path(probe.metrics["path"]), version, {"installer": "rustup 1.29.3", "distribution": f"https://static.rust-lang.org/dist/channel-rust-{version}.toml"})


def steps(ctx):
    suffix = ".exe" if ctx.system == "windows" else ""
    rust = catalog(ctx)["versions"]["rust"]
    return [
        Step("uv", "Pinned Python bootstrap manager", "Download and verify uv 0.13.8 into the private tool root; no shell changes", lambda c: version_probe(c, "uv", "0.13.8"), lambda c: _apply(c, "uv", lambda c: install_asset(c, "uv", "uv" + suffix))),
        Step("python", "Pinned Python runtime", "Install Python 3.14.0 using the pinned uv catalog into the private root", python_probe, lambda c: _apply(c, "python", install_python), dependencies=("uv",)),
        Step("rust", "Rust compiler and components", f"Install Rust {rust}, clippy and rustfmt privately; no default toolchain or PATH edits", rust_probe, lambda c: _apply(c, "rust", install_rust)),
        Step("nextest", "cargo-nextest", "Download and verify nextest 0.9.143; no Cargo compilation", lambda c: version_probe(c, "nextest", "0.9.143"), lambda c: _apply(c, "nextest", lambda c: install_asset(c, "nextest", "cargo-nextest" + suffix))),
        Step("node", "Node test runtime", "Install the pinned Node 24.22.1 executable privately; npm/global packages are not installed", lambda c: version_probe(c, "node", "24.22.1"), lambda c: _apply(c, "node", lambda c: install_asset(c, "node", "node" + suffix))),
    ]
