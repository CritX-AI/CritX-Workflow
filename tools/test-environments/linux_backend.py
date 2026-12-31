"""Linux host prerequisites and read-only remote/WinBoat readiness."""
from __future__ import annotations

import json
import os
import re
from pathlib import Path
import platform
import runpy
import shutil
import time

from environment_core import Probe, Step, SetupError, strict_json


def metrics(ctx):
    values = {"os": platform.platform(), "process_architecture": platform.machine(), "cpu_count": os.cpu_count()}
    try:
        memory = dict(line.split(":", 1) for line in Path("/proc/meminfo").read_text().splitlines())
        for key, output in (("MemTotal", "memory_total_bytes"), ("MemAvailable", "memory_available_bytes")):
            values[output] = int(memory[key].strip().split()[0]) * 1024
        values["load_average_1_5_15"] = list(os.getloadavg())
    except (OSError, ValueError, KeyError):
        values["memory_observation"] = "unavailable"
    path = ctx.root
    while not path.exists():
        path = path.parent
    values["disk_free_bytes"] = shutil.disk_usage(path).free
    values["disk_probe_path"] = str(path)
    return values


def capacity(ctx):
    values = metrics(ctx)
    script = Path(__file__).resolve().parent.parent / "scripts/guarded-validation.py"
    if not script.is_file():
        return Probe("missing", "Restore tools/scripts/guarded-validation.py to calculate guard headroom", values)
    reserve = runpy.run_path(str(script))["RESERVE_MIB"]
    required = (ctx.profile["memory_mib"] + reserve) * 1024 * 1024
    values["guard_memory_with_default_reserve_bytes"] = required
    if "memory_available_bytes" not in values:
        return Probe("unknown", "Cannot establish available RAM from /proc/meminfo", values)
    if values["memory_available_bytes"] < required or values["disk_free_bytes"] < ctx.profile["min_free_gib"] * 2**30:
        return Probe("blocked", f"Insufficient available RAM for the job and default {reserve} MiB reserve, or insufficient free disk.", values)
    return Probe("ready", "Current host headroom observed, not reserved.", values)


def _package_command(ctx):
    if ctx.which("apt-get"):
        return ["sudo", "apt-get", "install", "--yes", "build-essential", "pkg-config", "git", "curl", "ca-certificates", "openssh-client"]
    if ctx.which("dnf"):
        return ["sudo", "dnf", "install", "--assumeyes", "gcc", "gcc-c++", "make", "pkgconf-pkg-config", "git", "curl", "ca-certificates", "openssh-clients"]
    if ctx.which("pacman"):
        return ["sudo", "pacman", "-S", "--needed", "base-devel", "pkgconf", "git", "curl", "ca-certificates", "openssh"]
    return None


def compiler(ctx):
    names = ("cc", "c++", "make", "pkg-config", "git", "ssh", "curl")
    tools = {name: ctx.which(name) for name in names}
    missing = [name for name, path in tools.items() if not path]
    if missing:
        command = _package_command(ctx)
        return Probe("missing", "Missing native prerequisites: " + ", ".join(missing) + (". Proposed operation: " + " ".join(command) if command else ". Install these with your OS package manager; none was selected automatically."), {"tools": tools})
    result = ctx.run([tools["cc"], "--version"])
    if result.returncode:
        return Probe("blocked", "Selected C compiler did not answer its version probe", {"tools": tools, "exit": result.returncode})
    return Probe("ready", "Native compiler and setup utilities found; linking and product tests have not run.", {"tools": tools, "compiler_version": result.stdout.splitlines()[0] if result.stdout else "unreported"})


def install_prerequisites(ctx):
    command = _package_command(ctx)
    if command is None:
        raise SetupError("No supported native package manager was selected")
    ctx.note("Native package transaction: " + " ".join(command))
    ctx.interact(command, timeout=1800)


def guard(ctx):
    script = ctx.here.parent / "scripts/guarded-validation.py"
    if not script.is_file():
        return Probe("missing", "Restore tools/scripts/guarded-validation.py from the Workflow checkout; no replacement guard is synthesized")
    path = Path("/sys/fs/cgroup/cgroup.controllers")
    if not path.is_file():
        return Probe("blocked", "The current guard requires cgroup v2 and an ordinary systemd user manager")
    controllers = path.read_text().split()
    if not {"memory", "pids"}.issubset(controllers):
        return Probe("blocked", "Required memory/pids cgroup controllers are not available", {"controllers": controllers})
    result = ctx.run(["systemctl", "--user", "show", "--property=Version"])
    if result.returncode:
        return Probe("blocked", "systemd user manager is unavailable. Log into a native user session; do not run this wizard with sudo.")
    return Probe("ready", "Guard source and user manager are present. The guard must verify actual limits at each launch; this does not qualify Windows or Mac containment.", {"guard_path": str(script), "controllers": controllers, "cargo_build_jobs": 8, "nextest_test_threads": ctx.profile["test_threads"]})


def winboat_observation(ctx):
    if not ctx.profile["winboat_container"] or not ctx.profile["winboat_storage"]:
        return None
    candidates = []
    for name in ("podman", "docker"):
        tool = ctx.which(name)
        if tool and tool not in [entry[0] for entry in candidates]:
            result = ctx.run([tool, "inspect", ctx.profile["winboat_container"]], timeout=15)
            if result.returncode:
                continue
            try:
                raw = strict_json(result.stdout)
                item = raw[0]
                if not isinstance(item, dict):
                    continue
            except (SetupError, KeyError, IndexError, TypeError):
                continue
            identity = item.get("Id") or item.get("ID")
            if identity and any(identity == entry[1] for entry in candidates):
                continue
            candidates.append((tool, identity, item))
    if not candidates:
        return None
    if len(candidates) != 1:
        raise SetupError("Ambiguous WinBoat container identity across engines; select a unique container name")
    tool, identity, item = candidates[0]
    config = item.get("Config", {})
    env = dict(value.split("=", 1) for value in config.get("Env", []) if "=" in value)
    allowed = {key: env.get(key) for key in ("NETWORK", "USER_PORTS", "CPU_CORES", "RAM_SIZE", "DISK_SIZE")}
    labels = config.get("Labels") or {}
    service = labels.get("com.docker.compose.service") or labels.get("io.podman.compose.service")
    return {"engine": tool, "container_id": identity, "state": item.get("State", {}).get("Status"),
            "started_at": item.get("State", {}).get("StartedAt"),
            "restart_policy": item.get("HostConfig", {}).get("RestartPolicy", {}),
            "image": item.get("ImageName") or config.get("Image"), "image_digest": item.get("ImageDigest"),
            "image_id": item.get("Image"),
            "vm_configuration": allowed, "compose_service": service,
            "configured_login_user": env.get("USERNAME", ""),
            "compose_file": labels.get("com.docker.compose.project.config_files", ""),
            "mounts": [{"source": m.get("Source"), "destination": m.get("Destination"), "read_write": m.get("RW")} for m in item.get("Mounts", [])],
            "ports": item.get("NetworkSettings", {}).get("Ports", {})}


def winboat(ctx):
    value = winboat_observation(ctx)
    if value is None:
        return Probe("missing", "Select an existing VM with --winboat-container and --winboat-storage to inspect its forwarding.")
    storage = [m["source"] for m in value["mounts"] if m["destination"] == "/storage"]
    if storage != [ctx.profile["winboat_storage"]]:
        return Probe("blocked", "Observed VM storage differs from the recipe; reconcile before proposing any configuration change", value)
    expected_port = str(ctx.profile["windows_port"])
    published = any(p.get("HostIp") == "127.0.0.1" and p.get("HostPort") == expected_port for p in (value["ports"].get("22/tcp") or []))
    guest = value["vm_configuration"].get("USER_PORTS") or ""
    guest_forward = "22" in guest.replace(" ", ",").split(",")
    if value["state"] != "running":
        return Probe("blocked", "Selected VM container is not running; starting/recreating it requires a separate operator decision", value)
    if not published or (value["vm_configuration"].get("NETWORK") == "user" and not guest_forward):
        return Probe("missing", "SSH needs loopback host publication AND user-mode guest forwarding. A proposed additive override can be exported, but this wizard never restarts/recreates WinBoat.", value)
    return Probe("ready", "Container forwarding declarations match. Guest SSH service, firewall, host key and authentication are separate checks; a running container is not guest readiness.", value)


def export_winboat_override(ctx):
    value = winboat_observation(ctx)
    if value is None:
        raise SetupError("Install/configure WinBoat first; no existing VM is synthesized")
    service = value["compose_service"]
    if not isinstance(service, str) or not service or any(c not in "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789_.-" for c in service):
        raise SetupError("Cannot establish the existing Compose service name; inspect the WinBoat-managed configuration")
    if [m["source"] for m in value["mounts"] if m["destination"] == "/storage"] != [ctx.profile["winboat_storage"]]:
        raise SetupError("VM storage identity changed; no override exported")
    ports = value["vm_configuration"].get("USER_PORTS") or ""
    if any(c not in "0123456789, " for c in ports):
        raise SetupError("Existing USER_PORTS syntax is not the admitted numeric list; inspect the exact image documentation")
    guest = [p for p in ports.replace(" ", ",").split(",") if p]
    if "22" not in guest:
        guest.append("22")
    change = {"ports": [f"127.0.0.1:{ctx.profile['windows_port']}:22/tcp"]}
    if value["vm_configuration"].get("NETWORK") == "user":
        change["environment"] = {"USER_PORTS": ",".join(guest)}
    output = ctx.root / "winboat-ssh.override.json"
    text = json.dumps({"services": {service: change}}, indent=2) + "\n"
    if output.exists():
        if output.read_text() == text:
            ctx.note("Existing proposed override matches; nothing was changed")
            return
        raise SetupError("Existing proposed override differs; retain it and select a new setup root/revision")
    ctx.write_private(output, text)
    ctx.note(f"Proposed override only: {output}. Review/merge through WinBoat's supported lifecycle; retain existing ports/storage and re-probe after an authorized restart.")


def remote(ctx, name):
    if not getattr(ctx, "check_remotes", False):
        return Probe("unknown", "Not contacted. Use --check-remotes to explicitly allow a strict, noninteractive read-only SSH probe.")
    user = ctx.profile[name + "_user"]
    host = ctx.profile[name + "_host"]
    if not host:
        return Probe("missing", f"Select {name}_host in the recipe; no endpoint is guessed")
    if not user:
        return Probe("missing", f"Select {name}_user in the recipe; no username is guessed")
    port = ctx.profile["windows_port"] if name == "windows" else 22
    command = ('powershell.exe -NoProfile -NonInteractive -Command "[Environment]::OSVersion.VersionString; [System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture"'
               if name == "windows" else "/usr/bin/sw_vers -productVersion; /usr/bin/uname -m")
    started = time.monotonic()
    from controller_key import identity
    selected_identity = getattr(ctx, "ssh_identity", None) or identity(ctx)
    identity_options = ["-o", "IdentitiesOnly=yes", "-i", str(selected_identity)] if selected_identity else []
    alias = getattr(ctx, "host_key_aliases", {}).get(name)
    if alias is not None:
        if not re.fullmatch(r"[a-zA-Z0-9][a-zA-Z0-9_.-]{0,252}", alias):
            return Probe("blocked", "Invalid host key alias")
        identity_options.extend(["-o", "HostKeyAlias=" + alias])
    result = ctx.run(["ssh", "-F", "/dev/null", *identity_options, "-o", "BatchMode=yes", "-o", "StrictHostKeyChecking=yes", "-o", "NumberOfPasswordPrompts=0", "-o", "ConnectTimeout=5", "-o", "ConnectionAttempts=1", "-o", "PermitLocalCommand=no", "-o", "UpdateHostKeys=no", "-o", "ControlMaster=no", "-o", "ControlPath=none", "-o", "ControlPersist=no", "-o", "ForwardAgent=no", "-o", "ForwardX11=no", "-o", "ClearAllForwardings=yes", "-p", str(port), "--", user + "@" + host, command], timeout=15)
    observed = {"host": host, "port": port, "user": user, "identity_path": str(selected_identity) if selected_identity else None, "ssh_elapsed_ms": round((time.monotonic() - started) * 1000, 1), "exit": result.returncode}
    if result.returncode:
        return Probe("blocked", "SSH did not authenticate. Compare the runner's host-key fingerprint through its console, install the controller's .pub key on that runner, and load a passphrase-protected identity with ssh-add. --ssh-identity-file selects an existing key explicitly. No trust-on-first-use, password fallback or automatic retry occurred.", observed)
    observed["remote_os_output"] = result.stdout.strip()[:512]
    return Probe("ready", "Authenticated read-only SSH command completed. Toolchain, resource supervisor and test execution are not established by this check.", observed)


def steps(ctx):
    return [
        Step("capacity", "Physical-host resource headroom", "Read actual host RAM/CPU/disk; never stop or resize the VM", capacity),
        Step("native-tools", "Native compiler and utilities", "Install missing distribution compiler/setup packages through the native package manager; administrator approval may be required", compiler, install_prerequisites),
        Step("linux-guard", "Linux validation guard prerequisites", "Read cgroup/systemd availability; no service changes", guard),
        Step("winboat", "WinBoat storage and SSH path", "Export an additive Compose proposal under the tool root only; never apply/restart the VM", winboat, export_winboat_override, required=False, group="remote"),
        Step("windows-ssh", "Windows SSH admission", "Read-only SSH only with --check-remotes", lambda c: remote(c, "windows"), group="remote"),
        Step("mac-ssh", "Mac SSH admission", "Read-only SSH only with --check-remotes", lambda c: remote(c, "mac"), group="remote"),
    ]
