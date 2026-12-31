"""Local macOS observations and individually approved native setup actions.

Installed tools are not evidence of a working test campaign or remote access.
No Homebrew, shell startup changes, SSH-policy edits or power-policy changes.
"""

from contextlib import ExitStack
import os
from pathlib import Path
import platform
import re
import shutil
import stat

from environment_core import MAX_BYTES, Probe, SetupError, Step, check_path, public_key


_DEVELOPER_HELP = (
    "Run /usr/bin/xcode-select --install, then finish Apple's installer GUI and license. "
    "If already installed, check System Settings > General > Software Update for CLT updates. "
    "For full Xcode, run /usr/bin/open -a Xcode and finish its license/first launch; "
    "inspect /usr/bin/xcode-select -p and use sudo /usr/bin/xcode-select --switch "
    "/Applications/Xcode.app/Contents/Developer only if that is your intended installed Xcode. "
    "Re-run doctor afterward; opening the installer is not completion."
)
_KEY_GUIDANCE = (
    "SSH direction is controller -> Mac: this Mac needs the controller's public key, not a new Mac private key. "
    "On the Linux controller, run bash test-environments/setup-linux.sh apply --approve controller-key --remote-target mac "
    "to create a dedicated key with native passphrase prompts, or explicitly choose an existing public key. "
    "Keep the private key on that controller. Transfer only the printed .pub file through a trusted channel, "
    "then use wizard --remote-access to select it here (or --ssh-public-key-file with approve macos-public-key)."
)
_HOST_KEY_GUIDANCE = (
    "On the Mac, run /usr/bin/ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub -E sha256 "
    "if that public host-key file exists. Hand its SHA256 fingerprint to the controller through "
    "a trusted channel and compare before accepting that host key; never disable strict host-key checking. "
    "A matching fingerprint is not proof of user authentication."
)


def _is_macos():
    return platform.system() == "Darwin"


def _require_macos():
    if not _is_macos():
        raise SetupError("This action requires a local macOS host; no remote action was attempted.")


def _hardware(ctx):
    result = {"kernel": platform.system(), "process_architecture": platform.machine()}
    if not _is_macos():
        return result
    version = ctx.run(["/usr/bin/sw_vers"])
    fields = {}
    if version.returncode == 0:
        fields = dict(line.split(":", 1) for line in version.stdout.splitlines() if ":" in line)
    for source, target in (("ProductName", "os_product"), ("ProductVersion", "os_version"),
                           ("BuildVersion", "os_build")):
        if source in fields:
            result[target] = fields[source].strip()
    observed = ctx.run([
        "/usr/sbin/sysctl", "hw.machine", "hw.cputype", "hw.optional.arm64",
        "sysctl.proc_translated", "hw.physicalcpu", "hw.logicalcpu", "hw.memsize",
    ])
    values = {}
    # An unavailable sysctl makes the command nonzero, but other lines remain observations.
    for line in observed.stdout.splitlines():
        if ": " in line:
            key, value = line.split(": ", 1)
            values[key] = value.strip()
    for source, target in (("hw.physicalcpu", "cpu_physical_cores"),
                           ("hw.logicalcpu", "cpu_logical_threads"),
                           ("hw.memsize", "memory_total_bytes")):
        if values.get(source, "").isdigit():
            result[target] = int(values[source])
    machine = values.get("hw.machine")
    if machine:
        result["kernel_architecture"] = machine
    arm64 = values.get("hw.optional.arm64")
    if arm64 == "1" or values.get("hw.cputype") == "16777228":
        result["native_architecture"] = "arm64"
    elif arm64 == "0" and machine == "x86_64":
        result["native_architecture"] = "x86_64"
    elif values.get("hw.cputype") == "16777223" and values.get("sysctl.proc_translated") != "1":
        result["native_architecture"] = "x86_64"
    translated = values.get("sysctl.proc_translated")
    if translated in ("0", "1"):
        result["rosetta_translated"] = translated == "1"
    elif platform.machine() == "arm64":
        result["rosetta_translated"] = False
    else:
        result["rosetta_observation"] = "sysctl.proc_translated unavailable"
    return result


def _resources(ctx):
    result = {}
    if not _is_macos():
        return result
    vm = ctx.run(["/usr/bin/vm_stat"])
    if vm.returncode == 0:
        size = re.search(r"page size of (\d+) bytes", vm.stdout)
        if size:
            page_bytes = int(size.group(1))
            result["memory_page_bytes"] = page_bytes
            for label, name in (("Pages free", "memory_free_bytes"),
                                ("Pages inactive", "memory_inactive_bytes"),
                                ("Pages speculative", "memory_speculative_bytes"),
                                ("Pages wired down", "memory_wired_bytes")):
                count = re.search(r"^" + re.escape(label) + r":\s+(\d+)\.?(?:\s|$)",
                                  vm.stdout, re.MULTILINE)
                if count:
                    result[name] = int(count.group(1)) * page_bytes
    location = Path(ctx.root)
    while not location.exists() and location != location.parent:
        location = location.parent
    try:
        usage = shutil.disk_usage(location)
    except OSError:
        pass
    else:
        result.update(disk_total_bytes=usage.total, disk_free_bytes=usage.free,
                      disk_measured_at=str(location))
    return result


def metrics(ctx):
    return {**_hardware(ctx), **_resources(ctx)}


def _platform_probe(ctx):
    actual = _hardware(ctx)
    if not _is_macos():
        return Probe("blocked", "Run this backend locally on macOS, not Linux, Windows or a remote proxy.", actual)
    if actual.get("native_architecture") not in ("arm64", "x86_64"):
        return Probe("unknown", "Native CPU architecture could not be established; do not select a download from the process architecture alone.", actual)
    if "os_version" not in actual:
        return Probe("unknown", "sw_vers did not establish the installed macOS release.", actual)
    if actual.get("rosetta_translated"):
        return Probe("warning", "The host is Apple Silicon but this Python process is translated by Rosetta. Use a native arm64 terminal/runtime for native toolchain checks.", actual)
    return Probe("ready", "Installed macOS release and native CPU observed; this does not establish SDK compatibility or qualification for a test campaign.", actual)


def _capacity_probe(ctx):
    actual = metrics(ctx)
    if not _is_macos():
        return Probe("blocked", "Capacity must be measured locally on macOS.", actual)
    missing = [key for key in ("memory_total_bytes", "memory_free_bytes", "disk_free_bytes",
                               "cpu_physical_cores", "cpu_logical_threads") if key not in actual]
    if missing:
        return Probe("unknown", "Unavailable measurements: " + ", ".join(missing) + ". No substitute memory values were generated.", actual)
    low = []
    if actual["memory_total_bytes"] < ctx.profile.get("memory_mib", 8192) * 1024 ** 2:
        low.append("total physical memory is below the requested memory budget")
    if actual["disk_free_bytes"] < ctx.profile.get("min_free_gib", 30) * 1024 ** 3:
        low.append("free disk space is below the requested reserve")
    if actual["cpu_logical_threads"] < ctx.profile.get("test_threads", 2):
        low.append("logical CPU count is below the requested test thread count")
    if low:
        return Probe("warning", "; ".join(low) + ". No resource reservation or containment was performed.", actual)
    return Probe("ready", "Capacity observed at probe time. Free memory is vm_stat free pages only, not an invented available-memory estimate; inactive/speculative pages are separate. No resources were reserved.", actual)


def _developer_probe(ctx, *, developer_directory=None, check_native_path=None):
    if not _is_macos():
        return Probe("blocked", "Apple compiler and SDK diagnostics require a local macOS host.")
    if developer_directory is None:
        selected = ctx.run(["/usr/bin/xcode-select", "-p"])
        developer = selected.stdout.strip() if selected.returncode == 0 else ""
    else:
        developer = str(developer_directory)
    actual = {}
    if not developer or not Path(developer).is_dir():
        return Probe("missing", "No usable xcode-select developer directory. " + _DEVELOPER_HELP, actual)
    xcrun = ["/usr/bin/xcrun"]
    options = {}
    if check_native_path is not None:
        developer = str(check_native_path("developer_directory", developer))
        xcrun.append("--no-cache")
    if developer_directory is not None or check_native_path is not None:
        options["env"] = {"DEVELOPER_DIR": developer}
    actual["developer_directory"] = developer
    receipt = ctx.run(["/usr/sbin/pkgutil", "--pkg-info", "com.apple.pkg.CLTools_Executables"])
    actual["clt_receipt_present"] = receipt.returncode == 0
    if receipt.returncode == 0:
        for line in receipt.stdout.splitlines():
            if line.startswith("version: "):
                actual["clt_receipt_version"] = line[len("version: "):]
    sdk = ctx.run([*xcrun, "--sdk", "macosx", "--show-sdk-path"], **options)
    sdk_path = sdk.stdout.strip()
    if sdk.returncode != 0 or not sdk_path or not Path(sdk_path).is_dir():
        return Probe("missing", "The selected developer directory has no usable macOS SDK. " + _DEVELOPER_HELP, actual)
    if check_native_path is not None:
        sdk_path = str(check_native_path("sdk_directory", sdk_path, developer))
    actual["macos_sdk_path"] = sdk_path
    sdk_version = ctx.run([*xcrun, "--sdk", "macosx", "--show-sdk-version"], **options)
    if sdk_version.returncode == 0:
        actual["macos_sdk_version"] = sdk_version.stdout.strip()
    compiler = ctx.run([*xcrun, "--sdk", "macosx", "--find", "clang"], **options)
    compiler_path = compiler.stdout.strip()
    if compiler.returncode != 0 or not compiler_path or not Path(compiler_path).is_file() or not os.access(compiler_path, os.X_OK):
        return Probe("missing", "xcrun did not locate an executable clang for the selected SDK. " + _DEVELOPER_HELP, actual)
    if check_native_path is not None:
        compiler_path = str(check_native_path("clang", compiler_path, developer))
    actual["clang_path"] = compiler_path
    version = ctx.run([compiler_path, "--version"], **options)
    if version.returncode != 0:
        return Probe("blocked", "The selected clang could not report its version; no compilation was attempted. " + _DEVELOPER_HELP, actual)
    for line in version.stdout.splitlines():
        if "clang version" in line:
            actual["clang_version"] = line.strip()
        elif line.startswith("Target: "):
            actual["clang_default_target"] = line[len("Target: "):]
    if "clang_version" not in actual:
        return Probe("unknown", "The compiler executed but its clang version could not be established.", actual)
    return Probe("ready", "Selected developer directory, macOS SDK and executable clang detected. A CLT receipt alone is not proof of installation; full Xcode may provide these tools. Compilation, linking and campaign compatibility remain untested.", actual)


def _install_developer_tools(ctx):
    _require_macos()
    ctx.note("Approved native command: /usr/bin/xcode-select --install. " + _DEVELOPER_HELP)
    try:
        ctx.change(["/usr/bin/xcode-select", "--install"], timeout=60)
    except SetupError as error:
        raise SetupError("Apple's installer request did not complete successfully. " + _DEVELOPER_HELP) from error
    ctx.note("Native installer requested, not completed. This prerequisite remains incomplete until a fresh SDK/compiler probe passes.")


def _remote_login_probe(ctx):
    if not _is_macos():
        return Probe("blocked", "Remote Login diagnostics require a local macOS host.")
    actual = {}
    native = ctx.run(["/usr/sbin/systemsetup", "-getremotelogin"])
    enabled = None
    if native.returncode == 0:
        text = native.stdout.strip().lower()
        if text == "remote login: on":
            enabled = True
        elif text == "remote login: off":
            enabled = False
    actual["systemsetup_status_observed"] = enabled is not None
    disabled = ctx.run(["/bin/launchctl", "print-disabled", "system"])
    override = re.search(r'"com\.openssh\.sshd"\s*=>\s*(true|false)', disabled.stdout)
    if disabled.returncode == 0 and override:
        actual["launchd_sshd_disabled_override"] = override.group(1) == "true"
    service = ctx.run(["/bin/launchctl", "print", "system/com.openssh.sshd"])
    actual["launchd_sshd_loaded"] = service.returncode == 0
    if enabled is None:
        if actual.get("launchd_sshd_disabled_override") is True:
            enabled = False
        elif actual.get("launchd_sshd_disabled_override") is False and service.returncode == 0:
            enabled = True
    if enabled is False:
        return Probe("missing", "Remote Login is disabled. Approve only the displayed native enable command, or enable System Settings > General > Sharing > Remote Login. Keep allowed users restricted to the intended account.", actual)
    if enabled is None:
        return Probe("unknown", "Remote Login state could not be established without administrator access. Inspect System Settings > General > Sharing > Remote Login locally; a loaded launchd job alone does not prove it is enabled. Local tool setup does not require Remote Login.", actual)
    return Probe("ready", "Remote Login is configured on locally, not proven reachable or authenticated. Allowed-user policy, firewall and public-key authentication remain unverified. No network connection was attempted. " + _HOST_KEY_GUIDANCE, actual)


def _enable_remote_login(ctx):
    _require_macos()
    command = ["/usr/sbin/systemsetup", "-setremotelogin", "on"]
    if os.geteuid() != 0:
        command = ["/usr/bin/sudo", "--", *command]
    ctx.note("Approved native command: " + " ".join(command))
    ctx.note("sudo authentication stays on your terminal; the wizard does not read or store the password. If macOS refuses access, use System Settings > General > Sharing > Remote Login instead. For the command route, an administrator may need to enable System Settings > Privacy & Security > Full Disk Access for the invoking terminal/app, then quit and reopen that app before explicitly retrying. Approval grants neither administrator rights nor Full Disk Access. Keep Remote Login's 'Only these users' restricted to the intended account; no allowed-user/group, SSH, firewall or power policy is changed.")
    ctx.interact(command, timeout=180)
    ctx.note("Enable command returned; re-probe actual Remote Login state. Remote access is not yet verified.")


def _own_account(ctx):
    import pwd

    account = pwd.getpwuid(os.geteuid())
    if account.pw_uid == 0:
        raise SetupError("Own-user SSH setup does not support root; run as the intended non-root macOS account.")
    selected = ctx.profile.get("mac_user", "")
    if selected and selected != account.pw_name:
        raise SetupError("The selected mac_user is not the current account. Run locally as that account; this wizard never edits another user's keys.")
    return account


def _access_probe(ctx):
    if not _is_macos():
        return Probe("blocked", "Own-user SSH policy diagnostics require macOS.")
    try:
        account = _own_account(ctx)
    except SetupError as error:
        return Probe("blocked", str(error))
    member = ctx.run(["/usr/sbin/dseditgroup", "-o", "checkmember", "-m", account.pw_name,
                      "com.apple.access_ssh"])
    actual = {"ssh_account": account.pw_name}
    text = member.stdout.strip().lower()
    if member.returncode == 0 and text.startswith("yes "):
        actual["remote_login_group_member"] = True
    elif text.startswith("no "):
        actual["remote_login_group_member"] = False
        return Probe("blocked", "The current account is not a member of com.apple.access_ssh. Inspect Remote Login's allowed users in System Settings; the wizard does not change group membership or unrelated accounts.", actual)
    else:
        return Probe("unknown", "Allowed-user policy could not be established. A missing/unreadable com.apple.access_ssh group is not treated as permission. Inspect Remote Login's allowed users in System Settings.", actual)
    effective = ctx.run(["/usr/sbin/sshd", "-T", "-C",
                         "user=" + account.pw_name + ",host=localhost,addr=127.0.0.1,laddr=127.0.0.1,lport=22"])
    if effective.returncode == 0:
        selected = {}
        for line in effective.stdout.splitlines():
            key, _, value = line.partition(" ")
            if key in ("pubkeyauthentication", "authorizedkeysfile", "authenticationmethods", "strictmodes"):
                selected[key] = value.strip()
        actual["sshd_loopback_policy"] = selected
        actual["sshd_policy_scope"] = "current user and loopback only; not the remote source"
        if selected.get("pubkeyauthentication") == "no":
            return Probe("blocked", "Effective sshd policy disables public-key authentication for the probed own-user/loopback context. Have the administrator inspect SSH policy; no configuration was changed.", actual)
    return Probe("warning", "Own-user Remote Login group membership is established, but remote-source Match/AllowUsers/DenyUsers, authorized-key paths, additional authentication, firewall and reachability are not established. sshd diagnostics, when readable, apply only to the reported loopback context. Verify access separately with explicit opt-in and strict host-key checking.", actual)


def _checked_metadata(observed, path, uid, directory):
    expected = stat.S_ISDIR(observed.st_mode) if directory else stat.S_ISREG(observed.st_mode)
    if not expected or observed.st_uid != uid or observed.st_mode & 0o022:
        raise SetupError("Unsafe own-user SSH path: " + str(path) + ". Require an owned, non-symlink " + ("directory" if directory else "regular file") + " without group/other write permissions; repair it manually.")
    if not directory and observed.st_nlink != 1:
        raise SetupError("Refusing a hard-linked authorized_keys file; repair it manually without deleting unrelated keys.")
    return observed


def _open_owned(handles, path, uid, *, parent=None, directory=False):
    flags = os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK
    if directory:
        flags |= os.O_DIRECTORY
    fd = os.open(path, flags, dir_fd=parent)
    handles.callback(os.close, fd)
    observed = _checked_metadata(os.fstat(fd), path, uid, directory)
    return fd, observed


def _key_probe(ctx):
    if not _is_macos():
        return Probe("blocked", "Own-user SSH key diagnostics require macOS.")
    try:
        account = _own_account(ctx)
        home = Path(account.pw_dir)
        with ExitStack() as handles:
            home_fd, _ = _open_owned(handles, home, account.pw_uid, directory=True)
            try:
                ssh_fd, _ = _open_owned(handles, ".ssh", account.pw_uid, parent=home_fd, directory=True)
            except FileNotFoundError:
                return Probe("missing", "Own-user .ssh directory is absent; no files were created. " + _KEY_GUIDANCE)
            path = home / ".ssh" / "authorized_keys"
            try:
                fd, observed = _open_owned(handles, "authorized_keys", account.pw_uid, parent=ssh_fd)
            except FileNotFoundError:
                return Probe("missing", "Own-user authorized_keys is absent; no files were created. " + _KEY_GUIDANCE)
            if observed.st_size > 1024 * 1024:
                return Probe("unknown", "authorized_keys exceeds the bounded 1 MiB inspection limit; inspect it manually.")
            with os.fdopen(os.dup(fd), "rb") as stream:
                content = stream.read(1024 * 1024 + 1)
        if len(content) > 1024 * 1024:
            return Probe("unknown", "authorized_keys grew beyond the bounded inspection limit; inspect it manually.")
        selected = ctx.profile.get("ssh_public_key", "").split()
        actual = {"authorized_keys_path": str(path), "authorized_keys_mode_octal": format(stat.S_IMODE(observed.st_mode), "04o")}
        if len(selected) < 2:
            return Probe("warning", "No explicit public key selected; intended-key readiness is unknown. " + _KEY_GUIDANCE, actual)
        restricted = False
        present = False
        for line in content.decode("utf-8", errors="replace").splitlines():
            fields = line.split()
            if not fields or fields[0].startswith("#"):
                continue
            if fields[:2] == selected[:2]:
                present = True
            elif any(fields[index:index + 2] == selected[:2] for index in range(1, len(fields) - 1)):
                restricted = True
        if present:
            return Probe("ready", "Selected controller public key is present as an unprefixed own-user entry. This Mac needs no new private key for inbound SSH. This file observation does not prove sshd uses this path or that remote login will succeed.", actual)
        if restricted:
            return Probe("blocked", "The selected controller key already has authorized_keys restrictions. Preserve them; the wizard refuses to add an unrestricted duplicate. Review the existing entry manually.", actual)
        return Probe("missing", "Selected controller public key is absent. Approve additive insertion to preserve all existing entries; safe owned .ssh/authorized_keys permissions may be tightened to 0700/0600 only in that approved action. This Mac needs no new private key for inbound SSH.", actual)
    except (OSError, KeyError, SetupError) as error:
        return Probe("blocked", "Own-user SSH file inspection failed: " + str(error))


def _add_key(ctx):
    _require_macos()
    if not ctx.approved:
        raise SetupError("Installing a public key requires current explicit action approval")
    account = _own_account(ctx)
    key = public_key(ctx.profile.get("ssh_public_key", ""))
    if not key:
        raise SetupError(_KEY_GUIDANCE)
    home = Path(account.pw_dir)
    if home != Path.home():
        raise SetupError("Account home differs from the current HOME; no SSH permissions or keys were changed.")
    path = check_path(home / ".ssh" / "authorized_keys")
    with ExitStack() as handles:
        home_fd, _ = _open_owned(handles, home, account.pw_uid, directory=True)
        try:
            ssh_fd, ssh_info = _open_owned(handles, ".ssh", account.pw_uid, parent=home_fd, directory=True)
        except FileNotFoundError:
            ctx.add_public_key(path)
            return
        key_fd = None
        raw = b""
        try:
            key_fd, key_info = _open_owned(handles, "authorized_keys", account.pw_uid, parent=ssh_fd)
        except FileNotFoundError:
            pass
        if key_fd is not None:
            if key_info.st_size > MAX_BYTES:
                raise SetupError("Existing authorized_keys exceeds the bounded 1 MiB limit; inspect it manually.")
            with os.fdopen(os.dup(key_fd), "rb") as stream:
                raw = stream.read(MAX_BYTES + 1)
            if len(raw) > MAX_BYTES or b"\x00" in raw:
                raise SetupError("Existing authorized_keys is not bounded text")
        encoded = key.encode("utf-8")
        wanted = encoded.split()[:2]
        present = False
        for line in raw.splitlines():
            fields = line.strip().split()
            if not fields or fields[0].startswith(b"#"):
                continue
            if fields[:2] == wanted:
                present = True
            elif any(fields[index:index + 2] == wanted for index in range(1, len(fields) - 1)):
                raise SetupError("This public key already has restrictions; refusing an unrestricted duplicate. Review the existing entry manually.")
        added_size = len(encoded) + 1 + (1 if raw and not raw.endswith(b"\n") else 0)
        if not present and len(raw) + added_size > MAX_BYTES:
            raise SetupError("Adding this key would exceed the bounded 1 MiB authorized_keys limit")
        # Tighten only safely opened own-user paths, within this explicitly approved action.
        if stat.S_IMODE(ssh_info.st_mode) != 0o700:
            os.fchmod(ssh_fd, 0o700)
        if key_fd is not None and stat.S_IMODE(key_info.st_mode) != 0o600:
            os.fchmod(key_fd, 0o600)
        ctx.add_public_key(path)


def steps(ctx):
    return [
        Step("macos-platform", "Observe native macOS release and architecture", "Read-only; distinguish native CPU from Rosetta translation.", _platform_probe),
        Step("macos-capacity", "Measure CPU, memory and tool-root disk capacity", "Read-only observations; no reservations or global sleep changes.", _capacity_probe),
        Step("macos-developer-tools", "Locate Apple developer tools and SDK", "Approved action runs /usr/bin/xcode-select --install to open Apple's native installer. GUI completion and a successful re-probe are required.", _developer_probe, _install_developer_tools),
        Step("macos-remote-login", "Inspect or explicitly enable native Remote Login", "Approved action visibly runs sudo /usr/sbin/systemsetup -setremotelogin on in your terminal (without sudo if root). Administrator authentication and terminal Full Disk Access may be needed; GUI fallback is System Settings > General > Sharing > Remote Login. Never edits allowed users.", _remote_login_probe, _enable_remote_login, group="remote"),
        Step("macos-ssh-policy", "Inspect own-user Remote Login policy limits", "Advisory local policy observations, not remote authentication. No group, SSH policy, firewall, host-key or power-setting changes.", _access_probe, required=False, group="remote"),
        Step("macos-public-key", "Inspect or add the controller's public key for inbound SSH", "Approved action adds only the selected controller public key, preserves existing entries and tightens safe owned .ssh/authorized_keys to 0700/0600 when needed by the shared core. No private key generation or reading. " + _KEY_GUIDANCE, _key_probe, _add_key if ctx.profile.get("ssh_public_key") else None, group="remote"),
    ]
