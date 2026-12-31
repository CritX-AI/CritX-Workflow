#requires -Version 5.1
[CmdletBinding(PositionalBinding = $false)]
param(
    [string]$Root = (Join-Path $env:LOCALAPPDATA 'CritX\test-env'),
    [switch]$BootstrapPython,
    [Alias('h')][switch]$Help,
    [Parameter(ValueFromRemainingArguments = $true)][string[]]$SetupArgs
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 2.0

function Show-Usage {
    @'
Native Windows 11 test-environment setup (PowerShell 5.1+; never WSL).

  .\setup-windows.ps1 -Help
  .\setup-windows.ps1 -Root 'C:\Users\runner\CritX tools' --doctor
  .\setup-windows.ps1 -BootstrapPython -Root 'C:\Users\runner\CritX tools'
  .\setup-windows.ps1 -Root 'C:\Users\runner\CritX tools' <setup.py arguments>

No Python CLI arguments enters the interactive wizard. All remaining arguments
are passed as an argument vector, never evaluated as PowerShell code.
Only role windows-runner is accepted. Use a dedicated standard local account;
this script never creates credentials, requests UAC, or elevates itself.

-BootstrapPython explicitly permits downloading the bundled SHA-256/size-pinned
uv 0.13.8 archive, extracting its catalog member, and using it to acquire managed
Python 3.14.0 under Root\python (cache: Root\cache\uv). No other software is
installed by this bootstrap. Without this switch missing Python is diagnostic,
not an installation request. doctor/--doctor and plan forbid bootstrap downloads.
Use -BootstrapPython separately before doctor/plan. The wrapper first checks PATH
and a bounded set of normal Python/mise installation folders for native Python
>=3.11. Tool selection then searches matching installations before proposing
downloads; --managed-only requests an isolated profile instead.
'@ | Write-Output
}

function Assert-SafePath([string]$Path) {
    $cursor = [IO.Path]::GetFullPath($Path)
    while ($cursor) {
        if (Test-Path -LiteralPath $cursor) {
            $item = Get-Item -LiteralPath $cursor -Force
            if ($item.Attributes -band [IO.FileAttributes]::ReparsePoint) {
                throw ('Reparse points are refused in bootstrap paths: ' + $cursor)
            }
            $acl = Get-Acl -LiteralPath $cursor
            $trusted = @($script:UserSid, 'S-1-5-18', 'S-1-5-32-544', 'S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464')
            $owner = $acl.GetOwner([Security.Principal.SecurityIdentifier]).Value
            if ($owner -notin $trusted) { throw ('Untrusted bootstrap path owner: ' + $cursor) }
            $unsafe = [Security.AccessControl.FileSystemRights]::DeleteSubdirectoriesAndFiles -bor [Security.AccessControl.FileSystemRights]::Delete -bor [Security.AccessControl.FileSystemRights]::ChangePermissions -bor [Security.AccessControl.FileSystemRights]::TakeOwnership
            if (-not $item.PSIsContainer) { $unsafe = $unsafe -bor [Security.AccessControl.FileSystemRights]::Write }
            foreach ($rule in $acl.GetAccessRules($true, $true, [Security.Principal.SecurityIdentifier])) {
                if ($rule.PropagationFlags -band [Security.AccessControl.PropagationFlags]::InheritOnly) { continue }
                $sid = $rule.IdentityReference.Value
                if ($sid -eq 'S-1-3-4') { $sid = $owner }
                if ($rule.AccessControlType -eq 'Allow' -and ($rule.FileSystemRights -band $unsafe) -and $sid -notin $trusted) { throw ('Unsafe writable bootstrap ancestry/file: ' + $cursor) }
            }
        }
        $parent = [IO.Directory]::GetParent($cursor)
        if ($null -eq $parent) { break }
        $cursor = $parent.FullName
    }
}

function New-PrivateDirectory([string]$Path) {
    Assert-SafePath $Path
    if (Test-Path -LiteralPath $Path) {
        if (-not (Test-Path -LiteralPath $Path -PathType Container)) { throw ('Not a directory: ' + $Path) }
        $existing = Get-Acl -LiteralPath $Path
        $owner = $existing.GetOwner([Security.Principal.SecurityIdentifier]).Value
        if ($owner -ne $script:UserSid) { throw ('Bootstrap directory must be owned by the current user: ' + $Path) }
        foreach ($rule in $existing.GetAccessRules($true, $true, [Security.Principal.SecurityIdentifier])) {
            $sid = $rule.IdentityReference.Value
            if ($sid -eq 'S-1-3-4') { $sid = $owner }
            if ($rule.AccessControlType -eq 'Allow' -and $sid -notin @($script:UserSid, 'S-1-5-18', 'S-1-5-32-544')) {
                throw ('Bootstrap directory is not private to this account/SYSTEM/Administrators: ' + $Path)
            }
        }
        return
    }
    $acl = New-Object Security.AccessControl.DirectorySecurity
    $acl.SetOwner((New-Object Security.Principal.SecurityIdentifier($script:UserSid)))
    $acl.SetAccessRuleProtection($true, $false)
    foreach ($sid in @($script:UserSid, 'S-1-5-18')) {
        $identity = New-Object Security.Principal.SecurityIdentifier($sid)
        $acl.AddAccessRule((New-Object Security.AccessControl.FileSystemAccessRule($identity, 'FullControl', 'ContainerInherit,ObjectInherit', 'None', 'Allow')))
    }
    # Both framework generations create the directory with its private ACL.
    if ($PSVersionTable.PSEdition -eq 'Core') {
        [IO.FileSystemAclExtensions]::Create((New-Object IO.DirectoryInfo($Path)), $acl)
    } else {
        [IO.Directory]::CreateDirectory($Path, $acl) | Out-Null
    }
}

function Test-Python([string]$Executable, [switch]$Pinned) {
    if (-not $Executable) { return $false }
    $versionCheck = if ($Pinned) { 'sys.version_info[:3]==(3,14,0)' } else { 'sys.version_info>=(3,11)' }
    $check = "import platform,struct,sys;sys.exit(0 if $versionCheck and sys.platform=='win32' and struct.calcsize('P')==8 and platform.machine().lower() in sys.argv[1].split(',') else 1)"
    try {
        & $Executable -I -S -c $check $script:PythonMachines *> $null
        return ($LASTEXITCODE -eq 0)
    } catch { return $false }
}

function Quote-NativeArgument([AllowEmptyString()][string]$Value) {
    # Windows argv quoting, not shell syntax. Preserve embedded quotes/backslashes.
    $escaped = [regex]::Replace($Value, '(\\*)"', '$1$1\"')
    $escaped = [regex]::Replace($escaped, '(\\+)$', '$1$1')
    return ('"' + $escaped + '"')
}

function Assert-DedicatedRoot {
    $homePath = [Environment]::GetFolderPath('UserProfile').TrimEnd('\')
    $sourceParent = [IO.Path]::GetFullPath((Split-Path -Parent $PSScriptRoot)).TrimEnd('\')
    if ($Root.TrimEnd('\') -ieq $homePath -or $Root -eq [IO.Path]::GetPathRoot($Root) -or $PSScriptRoot.StartsWith($Root.TrimEnd('\') + '\', [StringComparison]::OrdinalIgnoreCase) -or $Root.StartsWith($sourceParent + '\', [StringComparison]::OrdinalIgnoreCase) -or $Root.TrimEnd('\') -ieq $sourceParent) {
        throw 'Choose a dedicated root outside home, filesystem roots and the source bundle.'
    }
    if ($BootstrapPython -and $sourceRootInput) {
        if (-not [IO.Path]::IsPathRooted($sourceRootInput) -or $sourceRootInput -match '(^|[\\/])\.\.([\\/]|$)') { throw 'Source root must be absolute without traversal.' }
        $sourceBoundary = [IO.Path]::GetFullPath($sourceRootInput).TrimEnd('\')
        if ($Root.TrimEnd('\') -ieq $sourceBoundary -or $Root.StartsWith($sourceBoundary + '\',[StringComparison]::OrdinalIgnoreCase)) { throw 'Bootstrap cannot write beneath the configured source root.' }
    }
    if (-not (Test-Path -LiteralPath $Root)) { return }
    $marker = Join-Path $Root '.critx-test-environment.json'
    if (Test-Path -LiteralPath $marker) {
        Assert-SafePath $marker
        if ((Get-Item -LiteralPath $marker).Length -gt 8192) { throw 'Root marker exceeds its bound.' }
        $record = Get-Content -LiteralPath $marker -Raw | ConvertFrom-Json
        if ($record.format -ne 'critx.setup-root/1' -or $record.role -ne 'windows-runner') { throw 'Different root role/format.' }
        return
    }
    $entries = @(Get-ChildItem -LiteralPath $Root -Force)
    if (-not $entries.Count) { return }
    if (-not (Test-Path -LiteralPath (Join-Path $Root 'bootstrap-receipt.json') -PathType Leaf)) { throw 'Nonempty unrecognized root refused before bootstrap.' }
    $allowed = @('bin','python','cache','bootstrap','bootstrap-receipt.json','launcher.tsv','.bootstrap-lock')
    if (@($entries | Where-Object { $_.Name -notin $allowed }).Count) { throw 'Bootstrap root contains unrelated entries; select a fresh root.' }
}

function Get-VerifiedPython {
    $launcher = Join-Path $Root 'launcher.tsv'
    if (-not (Test-Path -LiteralPath $launcher)) { return $null }
    Assert-SafePath $launcher
    if ((Get-Item -LiteralPath $launcher).Length -gt 8192) { throw 'Launcher identity exceeds its bound.' }
    $text = [IO.File]::ReadAllText($launcher)
    $fields = $text.TrimEnd([char[]]"`r`n").Split([char]9)
    if ($fields.Count -ne 6 -or [regex]::Matches($text, "`n").Count -ne 1 -or $fields[1] -ne $platformKey) { throw 'Malformed or stale launcher identity.' }
    $uvDigest = $fields[2]
    if ($fields[0] -eq 'critx.setup-launcher/1') {
        if ($fields[3] -ne $asset.sha256 -or $fields[5] -notmatch '^python/[A-Za-z0-9._+/-]+$' -or $fields[5] -match '(^|/)\.\.(/|$)') { throw 'Unsafe private launcher binding.' }
        $candidate = [IO.Path]::GetFullPath((Join-Path $Root $fields[5].Replace('/','\')))
        if (-not $candidate.StartsWith((Join-Path $Root 'python') + '\', [StringComparison]::OrdinalIgnoreCase)) { throw 'Python escapes the private root.' }
        $uvCandidate = $uv
        $pythonDigest = $fields[4]
    } elseif ($fields[0] -eq 'critx.setup-launcher/2') {
        $uvCandidate = $fields[4]
        $candidate = $fields[5]
        $pythonDigest = $fields[3]
        foreach ($executable in @($uvCandidate, $candidate)) {
            if (-not [IO.Path]::IsPathRooted($executable) -or $executable -match '[\x00-\x1f\x7f]' -or $executable -match '(^|[\\/])\.\.([\\/]|$)') { throw 'Unsafe reused launcher path.' }
        }
    } else { throw 'Unsupported launcher format.' }
    if ($uvDigest -notmatch '^[0-9a-f]{64}$' -or $pythonDigest -notmatch '^[0-9a-f]{64}$') { throw 'Malformed launcher fingerprint.' }
    Assert-SafePath $candidate
    Assert-SafePath $uvCandidate
    if ((Get-FileHash -LiteralPath $uvCandidate -Algorithm SHA256).Hash.ToLowerInvariant() -ne $uvDigest -or (Get-FileHash -LiteralPath $candidate -Algorithm SHA256).Hash.ToLowerInvariant() -ne $pythonDigest) { throw 'Admitted launcher bytes changed; inspect with a separate trusted Python or choose a new profile root.' }
    return $candidate
}

$bootstrapLock = $null
try {
    [string[]]$argsToPython = @($SetupArgs | Where-Object { $null -ne $_ })
    if ($Help -or $argsToPython -contains '--help' -or $argsToPython -contains '-h') { Show-Usage; exit 0 }
    $rootSpecified = $PSBoundParameters.ContainsKey('Root')
    $sourceRootInput = ''
    $profileRequested = $false
    for ($i = 0; $i -lt $argsToPython.Count; $i++) {
        $argument = $argsToPython[$i]
        if ($argument -eq '--profile' -or $argument -like '--profile=*') { $profileRequested = $true }
        if ($argument -eq '--sources-root' -or $argument -eq '--root') {
            if ($i + 1 -ge $argsToPython.Count) { throw 'A path option is missing its value.' }
            $value = $argsToPython[$i + 1]
            if ($argument -eq '--sources-root') { $sourceRootInput = $value }
            else {
                if ($rootSpecified -and [IO.Path]::GetFullPath($Root) -ine [IO.Path]::GetFullPath($value)) { throw 'Conflicting root selections.' }
                $Root = $value; $rootSpecified = $true
            }
        } elseif ($argument -like '--sources-root=*') { $sourceRootInput = $argument.Substring(15) }
        elseif ($argument -like '--root=*') {
            $value = $argument.Substring(7)
            if ($rootSpecified -and [IO.Path]::GetFullPath($Root) -ine [IO.Path]::GetFullPath($value)) { throw 'Conflicting root selections.' }
            $Root = $value; $rootSpecified = $true
        }
    }
    if ($BootstrapPython -and $profileRequested) { throw 'Bootstrap the launcher separately, then replay the recipe; no imported profile grants bootstrap admission.' }
    if ($env:OS -ne 'Windows_NT') {
        throw 'Run this script in native Windows PowerShell, not WSL or another operating system.'
    }
    if (-not [Environment]::Is64BitProcess) { throw 'Run native 64-bit PowerShell, not 32-bit PowerShell.' }
    # Standard OpenSSH logins may not have CIM namespace access.
    $native = [Runtime.InteropServices.RuntimeInformation]::OSArchitecture.ToString()
    if ($native -ne [Runtime.InteropServices.RuntimeInformation]::ProcessArchitecture.ToString()) { throw 'Use native PowerShell, not an emulated launcher.' }
    if ($native -eq 'X64') { $platformKey = 'windows-x86_64'; $script:PythonMachines = 'amd64,x86_64' }
    elseif ($native -eq 'Arm64') { $platformKey = 'windows-aarch64'; $script:PythonMachines = 'arm64,aarch64' }
    else { throw 'Only native Windows x86_64 and ARM64 are supported.' }
    $product = Get-ItemPropertyValue -LiteralPath 'HKLM:\SYSTEM\CurrentControlSet\Control\ProductOptions' -Name ProductType
    $build = Get-ItemPropertyValue -LiteralPath 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion' -Name CurrentBuildNumber
    if ($product -ne 'WinNT' -or [int]$build -lt 22000) { throw 'A licensed native Windows 11 workstation is required.' }
    $script:UserSid = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
    if (-not [IO.Path]::IsPathRooted($Root) -or $Root.StartsWith('\\') -or $Root -notmatch '^[A-Za-z]:\\') { throw '-Root must be an absolute local Windows drive path.' }
    $Root = [IO.Path]::GetFullPath($Root)
    Assert-SafePath $Root
    if (-not (Test-Path -LiteralPath (Join-Path $PSScriptRoot 'setup.py') -PathType Leaf)) { throw 'The adjacent setup.py is missing; use the complete wizard download.' }
    # A profile cannot select an alternate backend through the wrapper.
    for ($i = 0; $i -lt $argsToPython.Count; $i++) {
        if ($argsToPython[$i] -eq '--role') {
            if ($i + 1 -ge $argsToPython.Count -or $argsToPython[$i + 1] -ne 'windows-runner') { throw 'This bootstrap only supports --role windows-runner.' }
        } elseif ($argsToPython[$i] -like '--role=*' -and $argsToPython[$i] -ne '--role=windows-runner') {
            throw 'This bootstrap only supports --role windows-runner.'
        }
    }
    $readOnly = $argsToPython -contains '--doctor' -or $argsToPython -contains 'doctor' -or $argsToPython -contains 'plan'
    if ($readOnly -and $BootstrapPython) { throw 'doctor/plan are read-only: run -BootstrapPython separately, then rerun doctor/plan.' }
    $env:UV_PYTHON_INSTALL_DIR = Join-Path $Root 'python'
    $env:UV_CACHE_DIR = Join-Path $Root 'cache\uv'
    $env:UV_PYTHON_DOWNLOADS = 'never'
    $env:UV_NO_CONFIG = '1'
    $env:UV_PYTHON_BIN_DIR = Join-Path $Root 'bin'
    if (Test-Path -LiteralPath $Root) { New-PrivateDirectory $Root }
    $uv = Join-Path $Root 'bin\uv.exe'
    $receiptPath = Join-Path $Root 'bootstrap-receipt.json'
    $catalog = Join-Path $PSScriptRoot 'bootstrap-assets.tsv'
    $assets = @(Import-Csv -LiteralPath $catalog -Delimiter "`t" | Where-Object { $_.platform -eq $platformKey })
    if ($assets.Count -ne 1) { throw ('Expected exactly one pinned uv asset for ' + $platformKey) }
    $asset = $assets[0]
    if ($asset.sha256 -notmatch '^[0-9a-f]{64}$' -or $asset.bytes -notmatch '^[1-9][0-9]*$') { throw 'Invalid bundled bootstrap digest or byte length.' }
    Assert-DedicatedRoot
    $python = $null
    if (Test-Path -LiteralPath $uv -PathType Leaf) {
        Assert-SafePath $uv
        New-PrivateDirectory (Join-Path $Root 'bin')
        $uvHash = (Get-FileHash -LiteralPath $uv -Algorithm SHA256).Hash.ToLowerInvariant()
        if (Test-Path -LiteralPath $receiptPath -PathType Leaf) {
            Assert-SafePath $receiptPath
            $receipt = Get-Content -LiteralPath $receiptPath -Raw | ConvertFrom-Json
            if ($receipt.format -ne 'critx.setup-bootstrap/1' -or $receipt.platform -ne $platformKey -or $receipt.uv_archive_sha256 -ne $asset.sha256 -or $receipt.uv_sha256 -ne $uvHash) { throw 'Bootstrap uv identity changed.' }
        } else {
            $bindingPath = Join-Path $Root 'tool-bindings.json'
            Assert-SafePath $bindingPath
            if (-not (Test-Path -LiteralPath $bindingPath -PathType Leaf) -or (Get-Item -LiteralPath $bindingPath).Length -gt 1048576) { throw 'Existing uv has no bounded core installation binding.' }
            $binding = Get-Content -LiteralPath $bindingPath -Raw | ConvertFrom-Json
            $tool = $binding.tools.uv
            $managedFormat = $binding.format -eq 'critx.setup-tool-bindings/1' -or ($binding.format -eq 'critx.setup-tool-bindings/2' -and $tool.origin -eq 'managed')
            if (-not $managedFormat -or [IO.Path]::GetFullPath($tool.path) -ine $uv -or $tool.version -ne '0.13.8' -or $tool.sha256 -ne $uvHash -or $tool.source.sha256 -ne $asset.sha256) { throw 'Core-installed uv identity changed.' }
        }
    }
    $python = Get-VerifiedPython
    if ($python -and -not (Test-Python $python -Pinned)) { throw 'Verified Python has an unexpected native platform/version.' }
    if (-not $python) {
        $candidates = @()
        $candidates += @(Get-Command python.exe,python3.exe -CommandType Application -All -ErrorAction SilentlyContinue | ForEach-Object { $_.Source })
        $miseRoot = if ($env:MISE_DATA_DIR) { $env:MISE_DATA_DIR } else { Join-Path $env:LOCALAPPDATA 'mise' }
        foreach ($version in @('314','313','312','311')) {
            $candidates += Join-Path $env:LOCALAPPDATA ('Programs\Python\Python' + $version + '\python.exe')
            $candidates += Join-Path $env:ProgramFiles ('Python' + $version + '\python.exe')
            $candidates += Join-Path $env:ProgramFiles ('Python\Python' + $version + '\python.exe')
        }
        foreach ($parent in @((Join-Path $env:LOCALAPPDATA 'Programs\Python'), $env:ProgramFiles, (Join-Path $env:ProgramFiles 'Python'), (Join-Path $miseRoot 'installs\python'))) {
            if (Test-Path -LiteralPath $parent -PathType Container) {
                foreach ($directory in (Get-ChildItem -LiteralPath $parent -Directory | Select-Object -First 16)) {
                    if ($directory.Name -match '^(Python3|3\.(11|12|13|14))') { $candidates += Join-Path $directory.FullName 'python.exe' }
                }
            }
        }
        foreach ($candidate in ($candidates | Select-Object -Unique -First 24)) {
            if ($candidate.StartsWith($Root.TrimEnd('\') + '\', [StringComparison]::OrdinalIgnoreCase) -or $candidate -match '\\(Microsoft\\WindowsApps|mise\\shims|\.asdf\\shims)\\') { continue }
            if (-not (Test-Path -LiteralPath $candidate -PathType Leaf)) { continue }
            try { Assert-SafePath $candidate } catch { continue }
            if (Test-Python $candidate) { $python = $candidate; break }
        }
    }
    if (-not $python -and -not $BootstrapPython) {
        throw 'Native Python >=3.11 is missing. No download was attempted. Explicitly run this wrapper with -BootstrapPython (without doctor/plan) to acquire pinned Python 3.14.0 privately, then rerun your command.'
    }
    if (-not $python) {
        if (Test-Path Env:UV_PYTHON_DOWNLOADS_JSON_URL) { throw 'Custom uv Python download metadata is set. Clear UV_PYTHON_DOWNLOADS_JSON_URL before using this pinned bootstrap.' }
        $url = [Uri]$asset.url
        if ($url.Scheme -ne 'https' -or $url.Host -ne 'github.com' -or $url.AbsolutePath -notlike '/astral-sh/uv/releases/download/0.13.8/*' -or $url.Query -or $url.Fragment) { throw 'Unexpected bundled uv release URL.' }
        $member = [string]$asset.member
        if (-not $member -or $member.Contains('\') -or $member.StartsWith('/') -or $member.Contains(':') -or @($member.Split('/') | Where-Object { $_ -in @('', '.', '..') }).Count -ne 0 -or [IO.Path]::GetFileName($member) -ne 'uv.exe') { throw 'Invalid bundled uv zip member.' }
        New-PrivateDirectory $Root
        $bootstrapLockPath = Join-Path $Root '.bootstrap-lock'
        if (Test-Path -LiteralPath (Join-Path $Root '.wizard-lock')) { throw 'A wizard mutation lock exists; reconcile it before bootstrapping.' }
        Assert-SafePath $bootstrapLockPath
        try { $bootstrapLock = New-Object IO.FileStream($bootstrapLockPath, [IO.FileMode]::CreateNew, [IO.FileAccess]::ReadWrite, [IO.FileShare]::None) }
        catch { throw 'Cannot acquire .bootstrap-lock; another bootstrap or an interrupted operation requires operator reconciliation. No lock will be automatically removed.' }
        if (Test-Path -LiteralPath (Join-Path $Root '.wizard-lock')) { throw 'A wizard mutation started concurrently; inspect both locks before retrying.' }
        $bootstrapDir = Join-Path $Root 'bootstrap'
        New-PrivateDirectory $bootstrapDir
        $uvDir = Join-Path $Root 'bin'
        New-PrivateDirectory $uvDir
        if (-not (Test-Path -LiteralPath $uv -PathType Leaf)) {
        if (Test-Path -LiteralPath $receiptPath) { throw 'Existing bootstrap receipt will not be overwritten; inspect the root manually.' }
        $temp = Join-Path $bootstrapDir ([Guid]::NewGuid().ToString('N') + '.zip')
        $uvTemp = Join-Path $uvDir ([Guid]::NewGuid().ToString('N') + '.exe')
        try {
            [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
            # Streaming and bounded: never buffer the archive or execute downloaded text.
            $request = [Net.HttpWebRequest]::Create($url)
            $request.Timeout = 60000
            $request.ReadWriteTimeout = 60000
            $response = $request.GetResponse()
            try {
                $inputStream = $response.GetResponseStream()
                $outputStream = New-Object IO.FileStream($temp, [IO.FileMode]::CreateNew, [IO.FileAccess]::Write, [IO.FileShare]::None)
                try {
                    $buffer = New-Object byte[] 65536
                    [long]$received = 0
                    $clock = [Diagnostics.Stopwatch]::StartNew()
                    $nextProgress = 2
                    while (($count = $inputStream.Read($buffer, 0, $buffer.Length)) -gt 0) {
                        $received += $count
                        if ($clock.Elapsed.TotalSeconds -gt 600) { throw 'uv download exceeded its ten-minute total deadline.' }
                        if ($received -gt [long]$asset.bytes) { throw 'uv archive exceeds its pinned byte length.' }
                        $outputStream.Write($buffer, 0, $count)
                        if ($clock.Elapsed.TotalSeconds -ge $nextProgress) {
                            Write-Host ('Downloaded bytes: ' + $received + '/' + $asset.bytes + '; elapsed seconds: ' + $clock.Elapsed.TotalSeconds)
                            $nextProgress = $clock.Elapsed.TotalSeconds + 2
                        }
                    }
                } finally { $outputStream.Dispose(); $inputStream.Dispose() }
            } finally { $response.Dispose() }
            if ((Get-Item -LiteralPath $temp).Length -ne [long]$asset.bytes -or (Get-FileHash -LiteralPath $temp -Algorithm SHA256).Hash.ToLowerInvariant() -ne $asset.sha256) { throw 'uv archive failed its pinned size/SHA-256 check; nothing was executed.' }
            Add-Type -AssemblyName System.IO.Compression.FileSystem
            $archive = [IO.Compression.ZipFile]::OpenRead($temp)
            try {
                $entries = @($archive.Entries | Where-Object { $_.FullName -ceq $member })
                if ($entries.Count -ne 1 -or $entries[0].Length -le 0 -or $entries[0].Length -gt 268435456) { throw 'Pinned uv member is absent, duplicated or has an invalid size.' }
                [IO.Compression.ZipFileExtensions]::ExtractToFile($entries[0], $uvTemp, $false)
            } finally { $archive.Dispose() }
            Assert-SafePath $uv
            if (Test-Path -LiteralPath $uv) { throw 'Existing uv installation will not be overwritten; inspect it manually.' }
            [IO.File]::Move($uvTemp, $uv)
            $record = @{ format = 'critx.setup-bootstrap/1'; platform = $platformKey; uv_sha256 = (Get-FileHash -LiteralPath $uv -Algorithm SHA256).Hash.ToLowerInvariant(); uv_archive_sha256 = $asset.sha256; python_version = '3.14.0' } | ConvertTo-Json -Compress
            $receiptStream = New-Object IO.FileStream($receiptPath, [IO.FileMode]::CreateNew, [IO.FileAccess]::Write, [IO.FileShare]::None)
            $writer = New-Object IO.StreamWriter($receiptStream, (New-Object Text.UTF8Encoding($false)))
            try { $writer.Write($record) } finally { $writer.Dispose() }
        } finally {
            # Remove only this invocation's unpredictable temporary filenames.
            if (Test-Path -LiteralPath $temp) { Remove-Item -LiteralPath $temp }
            if (Test-Path -LiteralPath $uvTemp) { Remove-Item -LiteralPath $uvTemp }
        }
        }
        if (Test-Path -LiteralPath (Join-Path $Root 'python')) {
            Assert-SafePath (Join-Path $Root 'python')
            if (@(Get-ChildItem -LiteralPath (Join-Path $Root 'python') -Force).Count) { throw 'Unbound/partial Python installation exists; inspect it or select a fresh root.' }
        }
        New-PrivateDirectory (Join-Path $Root 'python')
        New-PrivateDirectory (Join-Path $Root 'cache')
        New-PrivateDirectory (Join-Path $Root 'cache\uv')
        New-PrivateDirectory (Join-Path $Root 'bin')
        $env:UV_PYTHON_DOWNLOADS = 'manual'
        & $uv python install 3.14.0 --no-bin --no-registry --no-progress
        if ($LASTEXITCODE -ne 0) { throw 'Pinned uv managed-Python installation failed; rerun only after inspecting the actual state.' }
        $env:UV_PYTHON_DOWNLOADS = 'never'
        $found = @(& $uv python find --managed-python 3.14.0)
        if ($LASTEXITCODE -ne 0 -or $found.Count -ne 1) { throw 'Managed native Python path could not be resolved.' }
        $python = [IO.Path]::GetFullPath([string]$found[0])
        if (-not $python.StartsWith((Join-Path $Root 'python') + '\', [StringComparison]::OrdinalIgnoreCase)) { throw 'Installed Python escapes its private root.' }
        Assert-SafePath $python
        $pythonHash = (Get-FileHash -LiteralPath $python -Algorithm SHA256).Hash.ToLowerInvariant()
        if (-not (Test-Python $python -Pinned)) { throw 'Managed native Python 3.14.0 could not be verified.' }
        $relative = $python.Substring($Root.TrimEnd('\').Length + 1).Replace('\','/')
        $line = (@('critx.setup-launcher/1', $platformKey, (Get-FileHash -LiteralPath $uv -Algorithm SHA256).Hash.ToLowerInvariant(), $asset.sha256, $pythonHash, $relative) -join "`t") + "`n"
        $launcherPath = Join-Path $Root 'launcher.tsv'
        Assert-SafePath $launcherPath
        $stream = New-Object IO.FileStream($launcherPath, [IO.FileMode]::CreateNew, [IO.FileAccess]::Write, [IO.FileShare]::None)
        $writer = New-Object IO.StreamWriter($stream, (New-Object Text.UTF8Encoding($false)))
        try { $writer.Write($line) } finally { $writer.Dispose() }
        $bootstrapLock.Dispose()
        $bootstrapLock = $null
        Remove-Item -LiteralPath $bootstrapLockPath
    }
    if ($argsToPython.Count -eq 0) { $argsToPython = @('wizard') }
    $pythonArgs = @('-I', '-B', '-S', (Join-Path $PSScriptRoot 'setup.py')) + $argsToPython + @('--role', 'windows-runner')
    if ($rootSpecified -or $BootstrapPython) { $pythonArgs += @('--root', $Root) }
    $start = New-Object Diagnostics.ProcessStartInfo
    $start.FileName = $python
    $start.UseShellExecute = $false
    $start.Arguments = (@($pythonArgs | ForEach-Object { Quote-NativeArgument $_ }) -join ' ')
    $process = [Diagnostics.Process]::Start($start)
    try { $process.WaitForExit(); $exitCode = $process.ExitCode } finally { $process.Dispose() }
    exit $exitCode
} catch {
    [Console]::Error.WriteLine(('Windows setup: ' + $_.Exception.Message))
    exit 1
}
finally {
    # Failure/interruption keeps the marker: do not retry an uncertain install.
    if ($null -ne $bootstrapLock) { $bootstrapLock.Dispose() }
}
