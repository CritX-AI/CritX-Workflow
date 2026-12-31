"""Native Windows diagnostics and narrowly approved setup operations (no WSL)."""
from __future__ import annotations

import ipaddress
import json
import platform
from pathlib import Path
import struct
import stat
import sys

from environment_core import Probe, SetupError, Step


_HEADER = r"""
$ErrorActionPreference = 'Stop'
# In a sanitized child environment, Windows PowerShell can treat even a fully
# qualified .exe as a document. Admit native executables, not the caller's PATHEXT.
$env:PATHEXT = '.EXE'
$p = $env:CRITX_SETUP_PARAMS | ConvertFrom-Json
"""
_IDENTITY = r"""
$id = [Security.Principal.WindowsIdentity]::GetCurrent()
$sid = $id.User.Value
$isAdminAccount = @($id.Groups | ForEach-Object { $_.Value }) -contains 'S-1-5-32-544'
$isElevated = (New-Object Security.Principal.WindowsPrincipal($id)).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
$user = Get-LocalUser -SID $id.User -ErrorAction SilentlyContinue
$selected = [string]$p.windows_user
$selected = $selected -replace '^\.\\', ''
$selectedMatches = $selected -and ($selected -ieq $env:USERNAME -or $selected -ieq $id.Name)
"""
_SSH = r"""
$sshd = Join-Path $env:WINDIR 'System32\OpenSSH\sshd.exe'
$service = Get-Service -Name sshd -ErrorAction SilentlyContinue
$serviceInfo = Get-CimInstance Win32_Service -Filter "Name='sshd'"
$nativeService = $serviceInfo -and ($serviceInfo.PathName -ieq $sshd -or $serviceInfo.PathName -ieq ('"' + $sshd + '"'))
$port = $null
$configOK = $false
if ($nativeService -and (Test-Path -LiteralPath $sshd -PathType Leaf)) {
    try {
        $effective = @(& $sshd -T 2>$null)
        if ($LASTEXITCODE -eq 0) {
            $ports = @($effective | Where-Object { $_ -match '^port [0-9]+$' })
            if ($ports.Count -eq 1) { $port = [int]($ports[0] -split ' ')[1]; $configOK = $true }
        }
    } catch { $configOK = $false }
}
"""
_HOST = r"""
$version = Get-ItemProperty -LiteralPath 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion'
$product = Get-ItemPropertyValue -LiteralPath 'HKLM:\SYSTEM\CurrentControlSet\Control\ProductOptions' -Name ProductType
$arch = [Runtime.InteropServices.RuntimeInformation]::OSArchitecture.ToString()
Add-Type -AssemblyName Microsoft.VisualBasic
$memory = New-Object Microsoft.VisualBasic.Devices.ComputerInfo
$drive = [IO.DriveInfo]::new([IO.Path]::GetPathRoot([string]$p.root))
@{
    caption = $version.ProductName; version = [Environment]::OSVersion.Version.ToString(); build = [int]$version.CurrentBuildNumber
    product_type = $(switch ($product) { WinNT {1} LanmanNT {2} ServerNT {3} default {0} })
    processor_architecture = $(switch ($arch) { X64 {9} Arm64 {12} default {-1} })
    memory_total_bytes = [long]$memory.TotalPhysicalMemory; memory_free_bytes = [long]$memory.AvailablePhysicalMemory
    root_free_bytes = $(if ($drive.IsReady) { [long]$drive.AvailableFreeSpace } else { $null })
} | ConvertTo-Json -Compress
"""
_COMPILER = r"""
$native = [Runtime.InteropServices.RuntimeInformation]::OSArchitecture.ToString()
$arch = if ($native -eq 'Arm64') { 'arm64' } elseif ($native -eq 'X64') { 'x64' } else { 'unsupported' }
$vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
$compiler = $null
$compilerVersion = $null
$installationVersion = $null
$vswherePresent = Test-Path -LiteralPath $vswhere -PathType Leaf
if ($vswherePresent -and $arch -ne 'unsupported') {
    $component = if ($arch -eq 'arm64') { 'Microsoft.VisualStudio.Component.VC.Tools.ARM64' } else { 'Microsoft.VisualStudio.Component.VC.Tools.x86.x64' }
    $text = & $vswhere -products '*' -requires $component -format json -utf8
    if ($LASTEXITCODE -ne 0) { throw 'vswhere query failed' }
    $installations = @($text | ConvertFrom-Json)
    foreach ($installation in ($installations | Sort-Object installationVersion -Descending)) {
        $tools = Join-Path $installation.installationPath 'VC\Tools\MSVC'
        foreach ($version in (Get-ChildItem -LiteralPath $tools -Directory -ErrorAction SilentlyContinue | Sort-Object Name -Descending)) {
            $candidate = Join-Path $version.FullName ('bin\Host' + $arch + '\' + $arch + '\cl.exe')
            $lib = Join-Path $version.FullName ('lib\' + $arch + '\libcmt.lib')
            $header = Join-Path $version.FullName 'include\vcruntime.h'
            if ((Test-Path -LiteralPath $candidate -PathType Leaf) -and (Test-Path -LiteralPath $lib -PathType Leaf) -and (Test-Path -LiteralPath $header -PathType Leaf)) {
                $compiler = $candidate
                $compilerVersion = (Get-Item -LiteralPath $candidate).VersionInfo.FileVersion
                $installationVersion = $installation.installationVersion
                break
            }
        }
        if ($compiler) { break }
    }
}
$sdkRoot = (Get-ItemProperty 'HKLM:\SOFTWARE\Microsoft\Windows Kits\Installed Roots' -ErrorAction SilentlyContinue).KitsRoot10
$sdkVersion = $null
if ($sdkRoot -and $arch -ne 'unsupported') {
    foreach ($version in (Get-ChildItem -LiteralPath (Join-Path $sdkRoot 'Include') -Directory -ErrorAction SilentlyContinue | Sort-Object Name -Descending)) {
        $v = $version.Name
        $files = @("Include\$v\um\Windows.h", "Include\$v\ucrt\stdio.h", "Include\$v\shared\sdkddkver.h", "Lib\$v\um\$arch\kernel32.lib", "Lib\$v\ucrt\$arch\ucrt.lib", "bin\$v\$arch\rc.exe")
        $missing = @($files | Where-Object { -not (Test-Path -LiteralPath (Join-Path $sdkRoot $_) -PathType Leaf) })
        if ($missing.Count -eq 0) { $sdkVersion = $v; break }
    }
}
@{ architecture = $arch; vswhere_present = $vswherePresent; compiler = $compiler; compiler_version = $compilerVersion; vs_installation_version = $installationVersion; sdk_version = $sdkVersion } | ConvertTo-Json -Compress
"""
_FIREWALL = r"""
$rules = @()
if ($configOK) {
    foreach ($rule in (Get-NetFirewallRule -Enabled True -Direction Inbound -Action Allow -PolicyStore ActiveStore)) {
        $pf = $rule | Get-NetFirewallPortFilter
        if ([string]$pf.Protocol -notin @('TCP', '6', 'Any', '256')) { continue }
        $matchesPort = $false
        foreach ($range in @($pf.LocalPort)) {
            if ($range -eq 'Any' -or $range -eq [string]$port) { $matchesPort = $true }
            elseif ($range -match '^(\d+)-(\d+)$' -and $port -ge [int]$Matches[1] -and $port -le [int]$Matches[2]) { $matchesPort = $true }
        }
        if (-not $matchesPort) { continue }
        $app = $rule | Get-NetFirewallApplicationFilter
        if ($app.Program -and $app.Program -ne 'Any' -and [Environment]::ExpandEnvironmentVariables($app.Program) -ine $sshd) { continue }
        $svc = $rule | Get-NetFirewallServiceFilter
        if ($svc.Service -and $svc.Service -notin @('Any', 'sshd')) { continue }
        $address = $rule | Get-NetFirewallAddressFilter
        $rules += @{ name = $rule.Name; remote_addresses = @($address.RemoteAddress); profiles = [string]$rule.Profile; description = $rule.Description }
    }
}
"""
_KEY_PATHS = r"""
if ($isAdminAccount -or -not $user -or -not $user.Enabled -or -not $selectedMatches) { throw 'Select and run as the dedicated non-administrator local account first; administrator key redirection is refused.' }
$homeDir = [Environment]::GetFolderPath('UserProfile')
$sshDir = Join-Path $homeDir '.ssh'
$keyFile = Join-Path $sshDir 'authorized_keys'
foreach ($path in @($homeDir, $sshDir, $keyFile)) {
    if (Test-Path -LiteralPath $path) {
        $item = Get-Item -LiteralPath $path -Force
        if ($item.Attributes -band [IO.FileAttributes]::ReparsePoint) { throw 'Reparse-point SSH paths are refused.' }
        $acl = Get-Acl -LiteralPath $path
        $owner = $acl.GetOwner([Security.Principal.SecurityIdentifier]).Value
        if ($owner -ne $sid) { throw 'The current user must own the SSH home, directory and key file.' }
    }
}
"""

_KEY_ACL = r"""
if (Test-Path -LiteralPath $keyFile -PathType Leaf) {
    $fileAcl = New-Object Security.AccessControl.FileSecurity
    $fileAcl.SetOwner($id.User)
    $fileAcl.SetAccessRuleProtection($true, $false)
    foreach ($allowed in @($sid, 'S-1-5-18')) {
        $identity = New-Object Security.Principal.SecurityIdentifier($allowed)
        $fileAcl.AddAccessRule((New-Object Security.AccessControl.FileSystemAccessRule($identity, 'FullControl', 'Allow')))
    }
    Set-Acl -LiteralPath $keyFile -AclObject $fileAcl
}
"""


def _query(ctx, script):
    if ctx.system != 'windows' or sys.platform != 'win32':
        raise SetupError('Run this backend in native 64-bit Windows Python, not Linux/WSL.')
    result = ctx.ps(_HEADER + script)
    if result.returncode:
        raise SetupError('Native Windows query failed; rerun in the selected native account and inspect Windows permissions (exit %s).' % result.returncode)
    try:
        value = json.loads(result.stdout.lstrip('\ufeff'))
    except (ValueError, TypeError) as exc:
        raise SetupError('Native Windows query did not return its expected JSON record.') from exc
    if not isinstance(value, dict):
        raise SetupError('Native Windows query returned an unexpected record.')
    return value


def _mutate(ctx, script, *, timeout=120):
    if ctx.system != 'windows' or sys.platform != 'win32':
        raise SetupError('Windows actions require native Windows, not WSL.')
    result = ctx.ps(_HEADER + script, mutation=True, timeout=timeout)
    if result.returncode:
        raise SetupError('The native Windows action failed; re-probe before taking another action.')


def _platform(ctx):
    if ctx.system != 'windows' or sys.platform != 'win32':
        return Probe('blocked', 'Native Windows 11 is required; WSL is not a Windows runner.')
    data = _query(ctx, _HOST)
    native_machine = platform.machine().lower()
    native_python = (data['processor_architecture'] == 9 and native_machine in ('amd64', 'x86_64')) or (data['processor_architecture'] == 12 and native_machine in ('arm64', 'aarch64'))
    if struct.calcsize('P') != 8 or not native_python:
        return Probe('blocked', 'Use native 64-bit Python on Windows x86_64 or ARM64.', data)
    if data['product_type'] != 1 or data['build'] < 22000:
        return Probe('blocked', 'A licensed Windows 11 workstation is a manual prerequisite; this wizard does not install or license Windows.', data)
    return Probe('ready', 'Native Windows workstation detected; no WSL tools are used.', data)


def _capacity(ctx):
    data = _query(ctx, _HOST)
    required_memory = int(ctx.profile['memory_mib']) * 1024 * 1024
    required_disk = int(ctx.profile['min_free_gib']) * 1024 ** 3
    if data['root_free_bytes'] is None:
        return Probe('unknown', 'Cannot measure the native local drive for the selected root; select a local absolute tool root.', data)
    if data['memory_total_bytes'] < required_memory or data['root_free_bytes'] < required_disk:
        return Probe('blocked', 'Increase VM memory/storage or manually free space; no VM restart or disk mutation is performed.', data)
    if data['memory_free_bytes'] < required_memory:
        return Probe('warning', 'Installed memory meets the recipe, but currently available physical memory is below memory_mib; close workloads before testing.', data)
    return Probe('ready', 'Observed physical memory, available memory and tool-root drive free space meet the recipe.', data)


def _compiler(ctx):
    data = _query(ctx, _COMPILER)
    if data['compiler'] and data['sdk_version']:
        return Probe('ready', 'vswhere located native MSVC headers/libraries/compiler and a complete matching Windows SDK. No compilation was run; launch workloads from the native VS Developer PowerShell.', data)
    return Probe('missing', 'Manually open Visual Studio Installer > Modify > Desktop development with C++; select MSVC v143 (including native ARM64 tools on ARM64) and Windows 11 SDK. For a new install obtain Build Tools from https://visualstudio.microsoft.com/downloads/ and accept its license. Re-run doctor afterward. Diagnostic: "%ProgramFiles(x86)%\\Microsoft Visual Studio\\Installer\\vswhere.exe" -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -format json (ARM64: VC.Tools.ARM64).', data)


def _account(ctx):
    data = _query(ctx, _IDENTITY + r"""
@{ selected = [bool]$selectedMatches; local_account = [bool]$user; enabled = [bool]($user -and $user.Enabled); administrator_account = $isAdminAccount; elevated = $isElevated } | ConvertTo-Json -Compress
""")
    if data['administrator_account']:
        return Probe('blocked', 'Use a dedicated standard local account, not an administrator (including an unelevated administrator). The shared administrators_authorized_keys file is never touched.', data)
    if not data['selected'] or not data['local_account'] or not data['enabled']:
        return Probe('missing', 'Settings > Accounts > Other users > Add account > Add a user without a Microsoft account; keep account type Standard. Sign in as that dedicated enabled local account and explicitly select it with windows_user. Account/password creation is manual; no default password is supplied.', data)
    return Probe('ready', 'Selected current account is an enabled non-administrator local account. Dedication to test workloads is an operator decision.', data)


def _capability(ctx):
    data = _query(ctx, r"""
$sshd = Join-Path $env:WINDIR 'System32\OpenSSH\sshd.exe'
$capabilityState = 'unknown'
$id = [Security.Principal.WindowsIdentity]::GetCurrent()
if ((New-Object Security.Principal.WindowsPrincipal($id)).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    $capabilityState = [string](Get-WindowsCapability -Online -Name 'OpenSSH.Server~~~~0.0.1.0').State
}
@{ executable_present = [bool](Test-Path -LiteralPath $sshd -PathType Leaf); capability_state = $capabilityState; service_present = [bool](Get-Service sshd -ErrorAction SilentlyContinue) } | ConvertTo-Json -Compress
""")
    if data['capability_state'] not in ('Installed', 'unknown', 'NotPresent'):
        return Probe('warning', 'Native OpenSSH capability servicing remains pending/incomplete. Follow Windows servicing instructions and re-probe; the wizard never reboots.', data)
    if data['executable_present'] and data['service_present']:
        return Probe('ready', 'Native OpenSSH server executable and service are present; capability servicing state may require an explicitly elevated read-only doctor.', data)
    return Probe('missing', "Manual elevated native PowerShell: Add-WindowsCapability -Online -Name OpenSSH.Server~~~~0.0.1.0 . Installation can create a broad OpenSSH-Server-In-TCP firewall rule: review its scope before starting sshd. Reboot only if Windows explicitly requires it; then rerun doctor. This wizard neither elevates nor installs this capability automatically.", data)


def _service(ctx):
    data = _query(ctx, _SSH + r"""
$serviceInfo = Get-CimInstance Win32_Service -Filter "Name='sshd'"
$listening = $false
if ($configOK -and $serviceInfo -and $serviceInfo.ProcessId) {
    $listening = [bool](Get-NetTCPConnection -State Listen -LocalPort $port -ErrorAction SilentlyContinue | Where-Object { $_.OwningProcess -eq $serviceInfo.ProcessId })
}
@{ service_present = [bool]$service; service_running = [bool]($service -and $service.Status -eq 'Running'); startup_mode = $serviceInfo.StartMode; configuration_readable = $configOK; native_port = $port; listening = $listening } | ConvertTo-Json -Compress
""")
    if not data['service_present']:
        return Probe('missing', 'Install the native OpenSSH Server optional capability first.', data)
    if not data['configuration_readable']:
        return Probe('unknown', 'Native sshd -T could not establish one effective listening port. Review C:\\ProgramData\\ssh\\sshd_config and run & "$env:WINDIR\\System32\\OpenSSH\\sshd.exe" -t in an explicitly elevated native terminal. If it reports absent host keys, an administrator can explicitly run & "$env:WINDIR\\System32\\OpenSSH\\ssh-keygen.exe" -A to generate missing host keys without replacing existing ones, then rerun doctor. This wizard never rewrites SSH configuration.', data)
    if data['service_running'] and data['listening']:
        return Probe('ready', 'Native sshd owns a listening socket; this is not an authenticated remote connection test.', data)
    return Probe('missing', 'Native sshd is not running/listening. The explicit start action requires an already elevated terminal and does not restart the service or change startup policy.', data)


def _start_service(ctx):
    if _network(ctx).status != 'ready':
        raise SetupError('Establish source-scoped firewall readiness and review broad native allow rules before starting sshd.')
    _mutate(ctx, _IDENTITY + r"""
if (-not $isElevated) { throw 'Open an elevated native terminal explicitly to start sshd; no UAC is launched.' }
$s = Get-Service sshd -ErrorAction Stop
if ($s.Status -eq 'Running') { throw 'sshd is already running; re-probe instead of restarting it.' }
if ($s.Status -ne 'Stopped') { throw 'sshd is transitioning; wait and re-probe manually.' }
Start-Service -Name sshd -ErrorAction Stop
""")


def _startup(ctx):
    data = _query(ctx, r"""
$s = Get-CimInstance Win32_Service -Filter "Name='sshd'"
@{ present = [bool]$s; startup_mode = $s.StartMode } | ConvertTo-Json -Compress
""")
    if not data['present']:
        return Probe('missing', 'Install native OpenSSH Server before choosing persistent startup.', data)
    return Probe('ready' if data['startup_mode'] == 'Auto' else 'missing', 'Optional persistence: Automatic startup survives reboot; it is separate from starting sshd now.', data)


def _enable_startup(ctx):
    _mutate(ctx, _IDENTITY + r"""
if (-not $isElevated) { throw 'Explicitly open an elevated terminal; no automatic UAC/elevation.' }
$s = Get-CimInstance Win32_Service -Filter "Name='sshd'"
if (-not $s -or $s.StartMode -eq 'Auto') { throw 'No startup change is applicable; re-probe.' }
Set-Service -Name sshd -StartupType Automatic
""")


def _network(ctx):
    data = _query(ctx, _SSH + _FIREWALL + r"""
@{ configuration_readable = $configOK; native_port = $port; inbound_allow_rules = @($rules); firewall_profiles = @(Get-NetFirewallProfile -PolicyStore ActiveStore | Select-Object Name, Enabled, DefaultInboundAction) } | ConvertTo-Json -Depth 8 -Compress
""")
    cidr = ctx.profile.get('ssh_source_cidr', '')
    if not cidr:
        return Probe('missing', 'Select an explicit ssh_source_cidr before adding any wizard-owned inbound rule. Existing firewall rules are never disabled or broadened.', data)
    expected = ipaddress.ip_network(cidr, strict=False)
    if expected.prefixlen == 0:
        return Probe('blocked', 'A world-wide /0 is not a source-scoped SSH policy; select the orchestrator address/network.', data)
    if not data['configuration_readable']:
        return Probe('unknown', 'Cannot establish native sshd port; no firewall change is safe until sshd -T succeeds.', data)
    for profile in data['firewall_profiles']:
        if not profile['Enabled'] or str(profile['DefaultInboundAction']) not in ('Block', '2'):
            return Probe('warning', 'A firewall profile is disabled or its default inbound policy is not established as Block. Narrow rules do not establish network isolation; review Windows Defender Firewall manually.', data)
    broad = []
    narrowed = False
    for rule in data['inbound_allow_rules']:
        scopes = rule['remote_addresses']
        if isinstance(scopes, str):
            scopes = [scopes]
        safe = bool(scopes)
        for scope in scopes:
            try:
                network = ipaddress.ip_network(scope, strict=False)
                if network.version != expected.version or not network.subnet_of(expected):
                    safe = False
            except ValueError:
                safe = False
        if not safe:
            broad.append(rule['name'])
        elif rule['profiles'] == 'Any' and any(ipaddress.ip_network(scope, strict=False) == expected for scope in scopes):
            narrowed = True
    if broad:
        return Probe('warning', 'Broader or unresolved native inbound SSH allow rules remain: ' + ', '.join(broad) + '. Explicitly review their remote scopes in wf.msc; adding a narrow rule does not override a broad allow. No existing rules will be disabled.', data)
    if narrowed:
        return Probe('ready', 'An enabled inbound native SSH rule covers exactly the selected source CIDR with no observed broader allow; upstream NAT/VM forwarding and remote authentication remain separate checks.', data)
    return Probe('missing', 'No all-profile native SSH allow rule covers the selected CIDR. The explicit action adds only a wizard-owned TCP rule for the native sshd executable/service and its effective port.', data)


def _add_firewall(ctx):
    if not ctx.profile.get('ssh_source_cidr'):
        raise SetupError('An explicit ssh_source_cidr is required before any firewall action.')
    network = ipaddress.ip_network(ctx.profile['ssh_source_cidr'], strict=False)
    if network.prefixlen == 0:
        raise SetupError('A world-wide /0 is not a narrow SSH source CIDR; select the orchestrator network/address.')
    _mutate(ctx, _IDENTITY + _SSH + r"""
if (-not $isElevated) { throw 'Firewall changes require an explicitly elevated native terminal; no UAC is launched.' }
if (-not $configOK) { throw 'Cannot establish exactly one effective native sshd port.' }
if (-not $p.ssh_source_cidr) { throw 'Explicit source CIDR required.' }
$marker = 'CritX test-environment wizard; SID=' + $sid + '; CIDR=' + $p.ssh_source_cidr + '; Port=' + $port
$sha = [Security.Cryptography.SHA256]::Create()
try { $suffix = -join ($sha.ComputeHash([Text.Encoding]::UTF8.GetBytes($marker))[0..7] | ForEach-Object { $_.ToString('x2') }) } finally { $sha.Dispose() }
$name = 'CritX-TestEnvironment-SSH-' + $suffix
if (Get-NetFirewallRule -Name $name -ErrorAction SilentlyContinue) { throw 'Wizard rule name already exists; inspect and re-probe. Existing rules are never replaced.' }
New-NetFirewallRule -Name $name -DisplayName 'CritX test environment native SSH (source scoped)' -Description $marker -Group 'CritX test environments' -Direction Inbound -Action Allow -Enabled True -Profile Any -Protocol TCP -LocalPort $port -RemoteAddress ([string]$p.ssh_source_cidr) -Program $sshd -Service sshd | Out-Null
""")


def _check_key_links():
    path = Path.home() / '.ssh' / 'authorized_keys'
    try:
        info = path.lstat()
    except FileNotFoundError:
        return
    if not stat.S_ISREG(info.st_mode) or info.st_nlink != 1:
        raise SetupError('Only a regular, single-link own-user authorized_keys file is supported.')


def _keys(ctx):
    account = _account(ctx)
    if account.status != 'ready':
        return Probe('blocked', account.detail, account.metrics)
    if not ctx.profile.get('ssh_public_key'):
        return Probe('missing', 'Optional: explicitly supply the orchestrator public key, never a private key or password. Existing keys are preserved.')
    _check_key_links()
    data = _query(ctx, _IDENTITY + _KEY_PATHS + r"""
$present = $false
$aclOK = $false
if (Test-Path -LiteralPath $keyFile -PathType Leaf) {
    $wanted = ([string]$p.ssh_public_key).Trim() -split '\s+'
    foreach ($line in [IO.File]::ReadAllLines($keyFile)) {
        $parts = $line.Trim() -split '\s+'
        if ($parts.Count -ge 2 -and $parts[0] -eq $wanted[0] -and $parts[1] -eq $wanted[1]) { $present = $true }
    }
    $aclOK = $true
    foreach ($path in @($sshDir, $keyFile)) {
        $acl = Get-Acl -LiteralPath $path
        if (-not $acl.AreAccessRulesProtected) { $aclOK = $false }
        $granted = @()
        foreach ($rule in $acl.GetAccessRules($true, $true, [Security.Principal.SecurityIdentifier])) {
            if ($rule.AccessControlType -eq 'Allow' -and $rule.IdentityReference.Value -notin @($sid, 'S-1-5-18')) { $aclOK = $false }
            if ($rule.AccessControlType -eq 'Allow' -and ($rule.FileSystemRights -band [Security.AccessControl.FileSystemRights]::FullControl) -eq [Security.AccessControl.FileSystemRights]::FullControl) { $granted += $rule.IdentityReference.Value }
        }
        if ($granted -notcontains $sid -or $granted -notcontains 'S-1-5-18') { $aclOK = $false }
    }
}
@{ supplied_key_present = $present; restrictive_acl = $aclOK } | ConvertTo-Json -Compress
""")
    if data['supplied_key_present'] and data['restrictive_acl']:
        return Probe('ready', 'Selected public key is present in the current standard account authorized_keys with restrictive Windows ACLs. sshd Match/AllowUsers/AuthorizedKeysFile policy and actual authentication still require operator review.', data)
    return Probe('missing', 'Explicit key action preserves unrelated keys and restricts current-user .ssh/authorized_keys ACLs to that user and SYSTEM. Administrators/shared administrator keys are refused.', data)


def _install_key(ctx):
    if _account(ctx).status != 'ready':
        raise SetupError('Select and run as the non-administrator local account before adding a key.')
    if not ctx.profile.get('ssh_public_key'):
        raise SetupError('An explicit validated public key is required.')
    _check_key_links()
    _mutate(ctx, _IDENTITY + _KEY_PATHS + r"""
if (-not (Test-Path -LiteralPath $sshDir)) { New-Item -ItemType Directory -Path $sshDir | Out-Null }
$acl = New-Object Security.AccessControl.DirectorySecurity
$acl.SetOwner($id.User)
$acl.SetAccessRuleProtection($true, $false)
foreach ($allowed in @($sid, 'S-1-5-18')) {
    $identity = New-Object Security.Principal.SecurityIdentifier($allowed)
    $rule = New-Object Security.AccessControl.FileSystemAccessRule($identity, 'FullControl', 'ContainerInherit,ObjectInherit', 'None', 'Allow')
    $acl.AddAccessRule($rule)
}
Set-Acl -LiteralPath $sshDir -AclObject $acl
""" + _KEY_ACL)
    ctx.add_public_key(Path.home() / '.ssh' / 'authorized_keys')
    _mutate(ctx, _IDENTITY + _KEY_PATHS + _KEY_ACL)
    if _keys(ctx).status != 'ready':
        raise SetupError('Key/ACL verification is incomplete; inspect the account before retrying.')


def steps(ctx):
    return [
        Step('windows-native', 'Native Windows 11', 'Read-only OS/native architecture check; OS licensing/install remains manual.', _platform),
        Step('windows-capacity', 'Windows memory and local storage', 'Read-only physical/available memory and tool-root drive capacity.', _capacity),
        Step('windows-msvc-sdk', 'Native MSVC and Windows SDK', 'Read-only vswhere/compiler/header/library/SDK check; manual Visual Studio license and installer.', _compiler),
        Step('windows-ssh-account', 'Dedicated standard SSH account', 'Manual account selection; no account/password creation or administrator key changes.', _account, group="remote"),
        Step('windows-openssh', 'Native OpenSSH Server capability', 'Guided manual elevated Windows capability installation; inspect native firewall scope.', _capability, group="remote"),
        Step('windows-ssh-firewall', 'Source-scoped native SSH firewall', 'Adds one wizard-owned inbound TCP rule only after explicit CIDR selection; preserves every existing rule.', _network, _add_firewall, group="remote"),
        Step('windows-ssh-key', 'Current standard-account public key', 'Adds only the explicit public key, preserves unrelated keys, restricts own-user SSH ACLs; no shared administrator keys.', _keys, _install_key, group="remote"),
        Step('windows-ssh-start', 'Start native SSH service now', 'Requires an already elevated native terminal; starts a stopped service only, never restarts or changes persistence.', _service, _start_service, group="remote"),
        Step('windows-ssh-startup', 'Enable optional automatic SSH startup', 'Separate persistent service configuration; requires an already elevated terminal; does not start/restart sshd.', _startup, _enable_startup, required=False, group="remote"),
    ]


def metrics(ctx):
    return _query(ctx, _HOST)
