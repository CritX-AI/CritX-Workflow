//! The verification tool subprocess boundary. Child output and runtime are bounded independently.
use crate::{Result, invalid};
use critx_protocol::Termination;
use std::{
    collections::BTreeMap,
    env,
    fs::File,
    path::{Path, PathBuf},
    time::Duration,
};
#[cfg(unix)]
use std::{
    process::{Command, Stdio},
    time::Instant,
};
#[cfg(target_os = "linux")]
#[path = "../resources/native/cgroup.rs"]
mod cgroup;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::launch;
#[cfg(windows)]
pub(crate) use windows::open_payload;
#[derive(Debug)]
pub struct Exit {
    pub termination: Termination,
    pub containment: String,
}
// The Clippy cell test checks this value against the checkout's rust-toolchain.toml.
const RUST_TOOLCHAIN: &str = "1.100.1";

pub(crate) fn executable(name: &str) -> Result<PathBuf> {
    let p = Path::new(name);
    if p.is_absolute() && p.is_file() {
        return Ok(p.into());
    }
    if p.components().count() != 1 {
        return Err(invalid(format!("unregistered executable: {name}")));
    }
    if name == "cargo" {
        let home = env::var_os("RUSTUP_HOME")
            .map(PathBuf::from)
            .or_else(|| env::home_dir().map(|p| p.join(".rustup")));
        if let Some(p) = home.map(|p| {
            p.join("toolchains")
                .join(format!("{RUST_TOOLCHAIN}-{}", crate::HOST))
                .join(format!("bin/cargo{}", env::consts::EXE_SUFFIX))
        }) && p.is_absolute()
            && p.is_file()
        {
            return Ok(p);
        }
        return Err(invalid(format!(
            "install the pinned Rust {RUST_TOOLCHAIN} toolchain"
        )));
    }
    let path = env::var_os("PATH").unwrap_or_default();
    #[cfg(windows)]
    if name == "python3" {
        return windows_python(&path);
    }
    for dir in env::split_paths(&path).filter(|p| p.is_absolute()) {
        let exe = dir.join(format!("{name}{}", env::consts::EXE_SUFFIX));
        if exe.is_file() {
            return Ok(exe);
        }
    }
    Err(invalid(format!("install {name} on PATH")))
}
#[cfg(windows)]
fn windows_python(path: &std::ffi::OsStr) -> Result<PathBuf> {
    let mut launcher = None;
    for dir in env::split_paths(path).filter(|dir| dir.is_absolute()) {
        for name in ["python.exe", "python3.exe", "py.exe"] {
            let exe = dir.join(name);
            if exe.metadata().is_ok_and(|m| m.is_file() && m.len() != 0) {
                if name != "py.exe" {
                    return Ok(exe);
                }
                launcher.get_or_insert(exe);
            }
        }
    }
    launcher.ok_or_else(|| invalid("Python 3 not found: install Python 3 from python.org and select Add python.exe to PATH or install the py launcher; the Microsoft Store alias is not used"))
}

pub(crate) fn uses_python_launcher(name: &str, exe: &Path) -> bool {
    cfg!(windows) && name == "python3" && exe.file_name().is_some_and(|n| n == "py.exe")
}

#[cfg(any(windows, test))]
fn reject_windows_batch(exe: &Path) -> std::io::Result<()> {
    if exe.file_name().is_some_and(|name| {
        let mut bytes = name.as_encoded_bytes();
        while let Some((b'.' | b' ', rest)) = bytes.split_last() {
            bytes = rest;
        }
        bytes.last_chunk::<4>().is_some_and(|ext| {
            ext.eq_ignore_ascii_case(b".bat") || ext.eq_ignore_ascii_case(b".cmd")
        })
    }) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "cannot start a batch file directly; start cmd.exe or the script's interpreter explicitly",
        ));
    }
    Ok(())
}

#[cfg(any(windows, test))]
fn windows_wide(units: impl Iterator<Item = u16>) -> std::io::Result<Vec<u16>> {
    let mut wide: Vec<_> = units.collect();
    if wide.contains(&0) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "embedded NUL",
        ));
    }
    wide.push(0);
    Ok(wide)
}

#[cfg(any(windows, test))]
fn windows_command_line(
    exe: &std::ffi::OsStr,
    args: &[String],
    python_launcher: bool,
) -> std::ffi::OsString {
    let mut line = std::ffi::OsString::from("\"");
    line.push(exe);
    line.push("\"");
    // py.exe reads its version selector from the raw line, before the C runtime parses argv.
    if python_launcher {
        line.push(" -3");
    }
    for arg in args {
        line.push(" ");
        let mut quoted = String::from("\"");
        let mut slashes = 0;
        for c in arg.chars() {
            if c == '\\' {
                slashes += 1;
                continue;
            }
            quoted.extend(std::iter::repeat_n(
                '\\',
                if c == '"' { slashes * 2 + 1 } else { slashes },
            ));
            quoted.push(c);
            slashes = 0;
        }
        // The C runtime treats backslashes before the closing quote as pairs.
        quoted.extend(std::iter::repeat_n('\\', slashes * 2));
        quoted.push('"');
        line.push(quoted);
    }
    line
}

// The documented Microsoft C runtime rules treat argv[0] separately and use only
// space and tab as delimiters. Backslashes are special only before a quote.
#[cfg(test)]
fn decode_windows_line(line: &str) -> Option<Vec<String>> {
    let (exe, rest) = line.strip_prefix('"')?.split_once('"')?;
    let mut args = vec![exe.into()];
    let mut chars = rest.chars().peekable();
    loop {
        while chars.next_if(|&c| matches!(c, ' ' | '\t')).is_some() {}
        if chars.peek().is_none() {
            break;
        }
        let mut arg = String::new();
        let mut quoted = false;
        loop {
            let mut slashes = 0_usize;
            while chars.next_if_eq(&'\\').is_some() {
                slashes += 1;
            }
            if chars.next_if_eq(&'"').is_some() {
                arg.extend(std::iter::repeat_n('\\', slashes / 2));
                if !slashes.is_multiple_of(2) || (quoted && chars.next_if_eq(&'"').is_some()) {
                    arg.push('"');
                } else {
                    quoted = !quoted;
                }
            } else {
                arg.extend(std::iter::repeat_n('\\', slashes));
                if !quoted && matches!(chars.peek(), Some(' ' | '\t')) {
                    break;
                }
                let Some(c) = chars.next() else { break };
                arg.push(c);
            }
        }
        args.push(arg);
    }
    Some(args)
}

#[test]
fn windows_python_launcher_writes_only_its_selector_bare() -> Result<(), &'static str> {
    let exe = r"C:\Windows\py.exe";
    let script = r"\\?\C:\run with spaces\tools\python-guards.py";
    let args = ["-I", "-B", script];
    let py = std::ffi::OsStr::new(exe);
    let line = windows_command_line(py, &args.map(str::to_owned), true);
    assert_eq!(
        line,
        r#""C:\Windows\py.exe" -3 "-I" "-B" "\\?\C:\run with spaces\tools\python-guards.py""#
    );
    assert_eq!(
        decode_windows_line(line.to_str().ok_or("command line is not Unicode")?),
        Some([exe, "-3", "-I", "-B", script].map(str::to_owned).into())
    );
    assert_eq!(
        windows_command_line(py, &["--version".into()], true),
        r#""C:\Windows\py.exe" -3 "--version""#
    );
    assert_eq!(
        windows_command_line(py, &["-3".into(), "*?['".into()], false),
        r#""C:\Windows\py.exe" "-3" "*?['""#
    );
    Ok(())
}

#[test]
fn windows_arguments_round_trip_through_c_runtime_rules() -> Result<(), &'static str> {
    let exe = r"C:\Program Files\tool.exe";
    let args = [
        "",
        "with space",
        "with\ttab",
        "with\"quote",
        "\"",
        "ends with \"",
        r"\\",
        r#"before\\\"quote"#,
        r"before\\ space",
        r"C:\plain\",
        r"C:\with space\",
        "Grüße 世界",
        "🙂",
        "line\nfeed",
        "carriage\rreturn",
        "&|^%!<>()",
        "@file",
        "-3",
    ];
    let line = windows_command_line(std::ffi::OsStr::new(exe), &args.map(str::to_owned), false);
    let decoded = decode_windows_line(line.to_str().ok_or("command line is not Unicode")?)
        .ok_or("program token was not quoted")?;
    assert_eq!(decoded, [exe].into_iter().chain(args).collect::<Vec<_>>());
    Ok(())
}

#[test]
fn windows_command_line_refuses_embedded_nul() -> Result<(), &'static str> {
    let line = windows_command_line(std::ffi::OsStr::new("tool.exe"), &["a\0b".into()], false);
    let line = line.to_str().ok_or("command line is not Unicode")?;
    assert!(windows_wide(line.encode_utf16()).is_err_and(|e| {
        e.kind() == std::io::ErrorKind::InvalidInput && e.to_string() == "embedded NUL"
    }));
    Ok(())
}

#[test]
fn windows_refuses_direct_batch_launch() {
    for name in ["job.bat", "job.CmD", "作業.BaT. . ", "job.cmd .."] {
        assert!(
            reject_windows_batch(&Path::new("tools").join(name)).is_err_and(|e| {
                e.kind() == std::io::ErrorKind::InvalidInput
                    && e.to_string()
                        .contains("start cmd.exe or the script's interpreter explicitly")
            }),
            "{name}"
        );
    }
    for name in ["job.cmd.exe", "job.batx", "job.exe. ", "cmd.exe"] {
        assert!(reject_windows_batch(Path::new(name)).is_ok(), "{name}");
    }
}

#[cfg(windows)]
pub(super) const SCANNER: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/json-scan.exe"));
#[cfg(not(windows))]
pub(super) const SCANNER: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/json-scan"));
#[cfg(target_os = "linux")]
const SCOPE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/scope-exec"));

/// Close the writer before spawn and retain the path until the child has exited.
pub(super) fn helper(scratch: &Path, image: &[u8]) -> std::io::Result<tempfile::TempPath> {
    use std::io::Write;
    let mut file = tempfile::Builder::new()
        .prefix("critx-native-")
        .suffix(env::consts::EXE_SUFFIX)
        .tempfile_in(scratch)?;
    file.write_all(image)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.as_file()
            .set_permissions(std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(file.into_temp_path())
}

#[cfg(target_os = "linux")]
fn cgroup(ceiling: u64) -> Option<String> {
    let mut p = cgroup::current()?;
    while p.starts_with("/sys/fs/cgroup") {
        if let Some(n) = cgroup::ceiling(&p, ceiling) {
            return Some(format!("runtime-cgroup memory.max={n}"));
        }
        if !p.pop() {
            break;
        }
    }
    None
}
#[derive(Debug)]
pub struct Invocation<'a> {
    pub exe: &'a Path,
    /// On Windows, place the fixed `-3` selector before `argv` for the Python launcher.
    pub python_launcher: bool,
    pub argv: &'a [String],
    pub cwd: &'a Path,
    pub scratch: &'a Path,
    /// Use empty attempt-local homes rather than the caller's registry cache.
    pub package_replay: bool,
    pub stdin: Option<File>,
    pub stdout: &'a Path,
    pub stderr: &'a Path,
    pub timeout: Duration,
    pub max_output: u64,
    pub memory_bytes: u64,
}
const INHERITED: &[&str] = &[
    "PATH",
    "HOME",
    "RUSTUP_HOME",
    "SYSTEMROOT",
    "LANG",
    #[cfg(windows)]
    "USERPROFILE",
    #[cfg(windows)]
    "LOCALAPPDATA",
    #[cfg(windows)]
    "PROGRAMFILES(X86)",
    #[cfg(windows)]
    "PROGRAMFILES",
    #[cfg(windows)]
    "PROGRAMDATA",
    #[cfg(windows)]
    "LIB",
    #[cfg(windows)]
    "INCLUDE",
    #[cfg(windows)]
    "LIBPATH",
];
fn environment(
    scratch: &Path,
    package_replay: bool,
) -> std::io::Result<BTreeMap<String, std::ffi::OsString>> {
    let mut vars = BTreeMap::new();
    for &k in INHERITED {
        if let Some(v) = env::var_os(k) {
            vars.insert(k.to_owned(), v);
        }
    }
    for (k, v) in configuration() {
        vars.insert(k, v.into());
    }
    let cargo_home = scratch.join("cargo-home");
    if package_replay {
        std::fs::create_dir_all(&cargo_home)?;
        let home = scratch.join("home");
        std::fs::create_dir_all(&home)?;
        // Resolve the recipient's installed toolchain before replacing its home.
        if let Some(root) = env::var_os("RUSTUP_HOME")
            .map(PathBuf::from)
            .or_else(|| env::home_dir().map(|p| p.join(".rustup")))
        {
            vars.insert("RUSTUP_HOME".into(), root.into());
        }
        vars.insert("HOME".into(), home.clone().into());
        #[cfg(windows)]
        vars.insert("USERPROFILE".into(), home.into());
    } else if !cargo_home.exists() {
        std::fs::create_dir(&cargo_home)?;
        let old = env::var_os("CARGO_HOME")
            .map(PathBuf::from)
            .or_else(|| env::home_dir().map(|p| p.join(".cargo")));
        if let Some(cache) = old.map(|p| p.join("registry")).filter(|p| p.is_dir()) {
            #[cfg(windows)]
            junction::create(&cache, cargo_home.join("registry"))?;
            #[cfg(unix)]
            std::os::unix::fs::symlink(cache, cargo_home.join("registry"))?;
        }
    }
    vars.insert("CARGO_HOME".into(), cargo_home.into());
    vars.insert("TMPDIR".into(), scratch.into());
    #[cfg(windows)]
    for key in ["TMP", "TEMP"] {
        vars.insert(key.into(), scratch.into());
    }
    vars.insert("CARGO_TARGET_DIR".into(), scratch.join("target").into());
    Ok(vars)
}
/// Launch a registered stage with bounded output, deadline and process-group supervision.
/// `Err` denotes a stage not started (including refusal by the pre-exec scope helper).
/// Lost status after the tool starts is reported as an incomplete termination, not retried.
#[cfg(unix)]
pub fn launch(i: Invocation<'_>) -> std::io::Result<Exit> {
    use rustix::process::{Pid, Signal, kill_process_group, test_kill_process_group};
    use std::os::unix::process::{CommandExt, ExitStatusExt};
    let mut vars = environment(i.scratch, i.package_replay)?;
    #[cfg(target_os = "linux")]
    let mut observation = None;
    #[cfg(target_os = "linux")]
    let inherited = cgroup(i.memory_bytes);
    #[cfg(not(target_os = "linux"))]
    let inherited: Option<String> = None;
    let (mut cmd, containment) = if let Some(c) = inherited {
        (Command::new(i.exe), c)
    } else if cfg!(target_os = "linux")
        && env::var_os("XDG_RUNTIME_DIR")
            .is_some_and(|p| PathBuf::from(p).join("systemd/private").exists())
    {
        // Linux abstract addresses do not depend on the length or contents of the scratch path.
        let mut c = Command::new("/usr/bin/systemd-run");
        c.args([
            "--user",
            "--scope",
            "--quiet",
            &format!("--property=MemoryMax={}", i.memory_bytes),
            "--property=MemorySwapMax=0",
            "--property=CPUQuota=800%",
            &format!(
                "--property=RuntimeMaxSec={}",
                i.timeout.as_secs().saturating_add(1)
            ),
            "--",
        ]);
        #[cfg(target_os = "linux")]
        {
            use std::io::Read;
            use std::os::{
                linux::net::SocketAddrExt,
                unix::net::{SocketAddr, UnixListener},
            };
            let mut nonce = [0u8; 16];
            File::open("/dev/urandom")?.read_exact(&mut nonce)?;
            let name = format!("critx-scope-{:032x}", u128::from_ne_bytes(nonce));
            let socket =
                UnixListener::bind_addr(&SocketAddr::from_abstract_name(name.as_bytes())?)?;
            socket.set_nonblocking(true)?;
            let exe = helper(i.scratch, SCOPE)?;
            c.arg(&exe)
                .arg(name)
                .arg(i.memory_bytes.to_string())
                .arg(i.exe);
            observation = Some((socket, exe));
        }
        for k in ["XDG_RUNTIME_DIR", "DBUS_SESSION_BUS_ADDRESS"] {
            if let Some(v) = env::var_os(k) {
                vars.insert(k.to_owned(), v);
            }
        }
        (c, String::new())
    } else {
        (Command::new(i.exe), "process group and deadline".into())
    };
    let out = File::create_new(i.stdout)?;
    let err = File::create_new(i.stderr)?;
    let mut child = cmd
        .args(i.argv)
        .current_dir(i.cwd)
        .env_clear()
        .envs(vars)
        .stdin(i.stdin.map_or_else(Stdio::null, Stdio::from))
        .stdout(out.try_clone()?)
        .stderr(err.try_clone()?)
        .process_group(0)
        .spawn()?;
    // Err is now reserved for a stage known not to have launched. Never turn a
    // transient observation failure after spawn into a retryable admission.
    let group = Pid::from_child(&child);
    let start = Instant::now();
    let term = loop {
        if start.elapsed() >= i.timeout
            || !out
                .metadata()
                .and_then(|a| err.metadata().map(|b| a.len().saturating_add(b.len())))
                .is_ok_and(|n| n <= i.max_output)
        {
            let _ = kill_process_group(group, Signal::KILL);
            let _ = child.kill();
            let _ = child.wait();
            break Termination::Incomplete;
        }
        let observed = match child.try_wait() {
            Ok(status) => status,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => {
                let _ = kill_process_group(group, Signal::KILL);
                let _ = child.kill();
                let _ = child.wait();
                break Termination::Incomplete;
            }
        };
        if let Some(s) = observed {
            if test_kill_process_group(group).is_ok() {
                let _ = kill_process_group(group, Signal::KILL);
                break Termination::Incomplete;
            }
            break s.code().map_or_else(
                || Termination::Signal(s.signal().unwrap_or_default().to_string()),
                Termination::Code,
            );
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    #[cfg(target_os = "linux")]
    if let Some((listener, _exe)) = observation {
        return scope_exit(&listener, group, term);
    }
    Ok(Exit {
        termination: term,
        containment,
    })
}
#[cfg(target_os = "linux")]
pub(super) fn scope_exit(
    listener: &std::os::unix::net::UnixListener,
    child: rustix::process::Pid,
    termination: Termination,
) -> std::io::Result<Exit> {
    use std::io::Read;
    let stream = loop {
        let (s, _) = listener
            .accept()
            .map_err(|_| std::io::Error::other("systemd scope unavailable before exec"))?;
        if rustix::net::sockopt::socket_peercred(&s).is_ok_and(|cred| cred.pid == child) {
            break s;
        }
    };
    let mut msg = String::new();
    if stream
        .set_read_timeout(Some(Duration::from_secs(1)))
        .and_then(|_| stream.take(257).read_to_string(&mut msg))
        .is_err()
    {
        return Ok(Exit {
            termination: Termination::Incomplete,
            containment: "scope observation incomplete".into(),
        });
    }
    if msg.len() > 256 || msg.contains("blocked:") || !msg.starts_with("systemd scope memory.max=")
    {
        return Err(std::io::Error::other(
            "scope containment or exec unavailable",
        ));
    }
    Ok(Exit {
        termination,
        containment: msg.trim().into(),
    })
}
/// Native launch is unavailable on this platform; no process is started.
#[cfg(not(any(unix, windows)))]
pub fn launch(_: Invocation<'_>) -> std::io::Result<Exit> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "native supervision unavailable",
    ))
}

// The resolver can also return an SDK tool or a legacy VC layout. Neither qualifies.
#[cfg(any(windows, test))]
fn linker_instance<'a>(link: &'a Path, target: &str) -> Option<&'a Path> {
    let dir = link.parent()?;
    if !link.file_name()?.eq_ignore_ascii_case("link.exe")
        || !dir.file_name()?.eq_ignore_ascii_case(target)
    {
        return None;
    }
    msvc_instance(dir)
}

#[cfg(any(windows, test))]
fn msvc_instance(dir: &Path) -> Option<&Path> {
    let mut parts = dir.ancestors();
    let target = parts.next()?.file_name()?;
    if !["x64", "x86", "arm", "arm64", "arm64ec"]
        .iter()
        .any(|name| target.eq_ignore_ascii_case(name))
    {
        return None;
    }
    let host = parts.next()?.file_name()?;
    if !["HostX64", "HostX86", "HostARM64"]
        .iter()
        .any(|name| host.eq_ignore_ascii_case(name))
    {
        return None;
    }
    if !parts.next()?.file_name()?.eq_ignore_ascii_case("bin") {
        return None;
    }
    let version = parts.next()?.file_name()?.to_str()?;
    if !version
        .split('.')
        .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    for expected in ["MSVC", "Tools", "VC"] {
        if !parts.next()?.file_name()?.eq_ignore_ascii_case(expected) {
            return None;
        }
    }
    parts.next()
}

#[cfg(any(windows, test))]
fn sibling_linker(dir: &Path, same_directory: impl Fn(&Path, &Path) -> bool) -> bool {
    let linker = dir.join("link.exe");
    linker.is_file()
        && linker.canonicalize().is_ok_and(|link| {
            link.file_name()
                .is_some_and(|file| file.eq_ignore_ascii_case("link.exe"))
                && link
                    .parent()
                    .is_some_and(|parent| same_directory(parent, dir))
        })
}

// Compare spellings, not file identities: opening the recorded name follows today's links.
#[cfg(any(windows, test))]
fn same_image_spelling(reported: &Path, resolved: &Path) -> bool {
    fn spelling(path: &Path) -> (bool, &[u8]) {
        let bytes = path.as_os_str().as_encoded_bytes();
        if let Some((prefix, tail)) = bytes.split_at_checked(8)
            && prefix.eq_ignore_ascii_case(br"\\?\UNC\")
        {
            (true, tail)
        } else if let Some(drive @ [letter, b':', b'\\', ..]) = bytes.strip_prefix(br"\\?\")
            && letter.is_ascii_alphabetic()
        {
            (false, drive)
        } else if let Some(share) = bytes.strip_prefix(br"\\") {
            (true, share)
        } else {
            (false, bytes)
        }
    }
    let (unc, name) = spelling(reported);
    let (resolved_unc, target) = spelling(resolved);
    unc == resolved_unc && name.eq_ignore_ascii_case(target)
}

#[cfg(any(windows, test))]
fn helper_location(
    reported: &Path,
    image: &Path,
    installation: Option<&Path>,
    programs: &[&Path],
    systems: &[&Path],
    same_directory: impl Fn(&Path, &Path) -> bool,
    has_linker: impl FnOnce(&Path) -> bool,
) -> Result<&'static str, &'static str> {
    if !same_image_spelling(reported, image) {
        return Err("recorded image path resolves elsewhere");
    }
    let dir = image.parent().ok_or("image has no directory")?;
    let file = image.file_name().ok_or("image has no filename")?;
    for name in ["mspdbsrv.exe", "vctip.exe"] {
        if file.eq_ignore_ascii_case(name) {
            let actual = msvc_instance(dir).ok_or("not an MSVC tools directory")?;
            if installation.is_some_and(|expected| same_directory(actual, expected)) {
                return Ok(name);
            }
            if !actual.ancestors().any(|ancestor| {
                programs
                    .iter()
                    .any(|program| same_directory(ancestor, program))
            }) {
                return Err("outside resolved installation and machine program directories");
            }
            return has_linker(dir)
                .then_some(name)
                .ok_or("no sibling link.exe in resolved tools directory");
        }
    }
    for name in ["conhost.exe", "getmac.exe"] {
        if file.eq_ignore_ascii_case(name) {
            return systems
                .iter()
                .any(|system| same_directory(dir, system))
                .then_some(name)
                .ok_or("not in a resolved Windows system directory");
        }
    }
    Err("unrecognized helper name")
}

#[cfg(any(windows, test))]
fn companion_decisions<'a>(
    locations: impl Iterator<Item = Result<&'static str, &'a str>> + Clone,
) -> impl Iterator<Item = Result<&'static str, &'a str>> + Clone {
    let has_vctip = locations
        .clone()
        .any(|location| location == Ok("vctip.exe"));
    locations.map(move |location| match location {
        Ok("conhost.exe" | "getmac.exe") if !has_vctip => {
            Err("no qualified linker helper for system companion")
        }
        other => other,
    })
}

#[test]
fn only_resolved_linker_helpers_can_finish_after_root_exit() -> Result<(), &'static str> {
    let install = Path::new("VS");
    let tools = Path::new("VC/Tools/MSVC/14.40.33807/bin/HostX64/x64");
    let link = install.join(tools).join("link.exe");
    let root = linker_instance(&link, "x64").ok_or("missing installation")?;
    assert_eq!(root, install);
    assert!(linker_instance(&link, "x86").is_none());
    assert!(linker_instance(Path::new("path/link.exe"), "x64").is_none());
    let qualify = |p: &Path| helper_location(p, p, Some(root), &[], &[], Path::eq, |_| false);
    assert_eq!(
        qualify(&install.join(tools).join("MSPDBSRV.exe"))?,
        "mspdbsrv.exe"
    );
    let sibling = Path::new("VC/Tools/MSVC/14.38/bin/HostX86/arm64/vctip.exe");
    assert_eq!(qualify(&install.join(sibling))?, "vctip.exe");
    for outside in [
        Path::new("other").join(sibling),
        install.join("bin/vctip.exe"),
        install.join(tools).join("other.exe"),
        install.join("VC/Tools/MSVC/14/bin/HostX64/not-arch/vctip.exe"),
    ] {
        assert!(qualify(&outside).is_err(), "{outside:?}");
    }
    Ok(())
}

#[test]
fn recorded_helper_path_must_already_match_its_resolution() {
    let root = Path::new(r"C:\VS");
    let image = root.join("VC/Tools/MSVC/14.44/bin/Hostx64/x64/vctip.exe");
    let qualify = |reported: &Path| {
        helper_location(reported, &image, Some(root), &[], &[], Path::eq, |_| false)
    };
    assert_eq!(
        qualify(Path::new(r"C:\scratch\vctip.exe")),
        Err("recorded image path resolves elsewhere")
    );
    assert_eq!(qualify(&image), Ok("vctip.exe"));
    let verbatim = format!(r"\\?\{}", image.display().to_string().to_ascii_uppercase());
    assert_eq!(qualify(Path::new(&verbatim)), Ok("vctip.exe"));
}

#[test]
fn program_tools_require_a_resolved_location_and_sibling_linker() -> std::io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let base = tmp.path().canonicalize()?;
    let program = base.join("Program Files");
    let user = base.join("user");
    let tools = Path::new("VS/VC/Tools/MSVC/14.44/bin/Hostx64/x64");
    let qualify = |image: &Path| -> std::io::Result<_> {
        Ok(helper_location(
            image,
            &image.canonicalize()?,
            None,
            &[&program],
            &[],
            Path::eq,
            |dir| sibling_linker(dir, Path::eq),
        ))
    };
    for root in [&program, &user] {
        let dir = root.join(tools);
        std::fs::create_dir_all(&dir)?;
        let image = dir.join("vctip.exe");
        std::fs::write(&image, [])?;
        assert!(qualify(&image)?.is_err());
        std::fs::write(dir.join("link.exe"), [])?;
        assert_eq!(qualify(&image)?.is_ok(), root == &program);
    }
    let escaped = program.join("../user").join(tools).join("vctip.exe");
    assert!(qualify(&escaped)?.is_err());
    let alias = program.join("alias");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&user, &alias)?;
    #[cfg(windows)]
    junction::create(&user, &alias)?;
    assert!(qualify(&alias.join(tools).join("vctip.exe"))?.is_err());
    let incoming = base.join("outside-alias");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&program, &incoming)?;
    #[cfg(windows)]
    junction::create(&program, &incoming)?;
    assert_eq!(
        qualify(&incoming.join(tools).join("vctip.exe"))?,
        Err("recorded image path resolves elsewhere")
    );
    Ok(())
}

#[test]
fn only_system_companions_with_a_qualified_vctip_can_finish() -> Result<(), &'static str> {
    let systems = [Path::new("Windows/System32"), Path::new("Windows/SysWOW64")];
    let root = Path::new("VS");
    let qualify = |p: &Path| {
        helper_location(
            p,
            p,
            Some(root),
            &[],
            &systems,
            |a, b| a.as_os_str().eq_ignore_ascii_case(b.as_os_str()),
            |_| false,
        )
    };
    let system = qualify(Path::new("WINDOWS/system32/GETMAC.exe"))?;
    let wow = qualify(Path::new("Windows/SysWOW64/conhost.exe"))?;
    let helper = qualify(Path::new(
        "vs/VC/Tools/MSVC/14.42/bin/HostX64/x64/VCTIP.EXE",
    ))?;
    let decide = |third| {
        companion_decisions([Ok(system), Ok(wow), third].into_iter()).collect::<Result<Vec<_>, _>>()
    };
    assert_eq!(
        decide(Ok(helper))?,
        ["getmac.exe", "conhost.exe", "vctip.exe"]
    );
    assert!(decide(Ok("mspdbsrv.exe")).is_err());
    assert!(decide(qualify(Path::new("Windows/System32/vctip.exe"))).is_err());
    for image in [
        "other/System32/getmac.exe",
        "Windows/System32/vctip.exe",
        "Windows/SysWOW64/other.exe",
    ] {
        assert!(qualify(Path::new(image)).is_err(), "{image}");
    }
    Ok(())
}

pub(crate) fn configuration() -> BTreeMap<String, String> {
    [
        ("TZ", "UTC"),
        ("RUSTUP_TOOLCHAIN", RUST_TOOLCHAIN),
        ("RUSTC_WRAPPER", ""),
        ("CARGO_NET_OFFLINE", "true"),
        ("CARGO_BUILD_JOBS", "8"),
        ("RUST_TEST_THREADS", "4"),
        ("CARGO_HOME", "<attempt>/cargo-home"),
        ("CARGO_TARGET_DIR", "<attempt>/target"),
        ("TMPDIR", "<attempt>"),
        #[cfg(windows)]
        ("TMP", "<attempt>"),
        #[cfg(windows)]
        ("TEMP", "<attempt>"),
        #[cfg(windows)]
        ("VSCMD_SKIP_SENDTELEMETRY", "1"),
        #[cfg(windows)]
        ("_MSPDBSRV_ENDPOINT_", "<stage-private>"),
    ]
    .into_iter()
    .map(|(k, v)| (k.into(), v.into()))
    .collect()
}
pub(crate) fn recorded_environment() -> BTreeMap<String, String> {
    let mut vars = configuration();
    for &k in INHERITED {
        if env::var_os(k).is_some() {
            vars.insert(format!("{k}_present"), "true".into());
        }
    }
    vars
}
pub(crate) const DEFAULT_MEMORY: u64 = 8 << 30;
pub(crate) fn default_memory() -> u64 {
    let ceiling = DEFAULT_MEMORY;
    #[cfg(windows)]
    let ceiling = windows::available_memory().map_or(ceiling, |n| ceiling.min(n / 2));
    ceiling
}
/// Probe only an installed interpreter or compiler, in empty scratch. Do not
/// run a package-built binary to discover a version.
pub(crate) fn version(
    exe: &Path,
    python_launcher: bool,
    scratch: &Path,
    id: &str,
    memory_bytes: u64,
    package_replay: bool,
) -> Result<String> {
    let out = format!("{id}.version");
    let args = ["--version".into()];
    let result = launch(Invocation {
        exe,
        python_launcher,
        argv: &args,
        cwd: scratch,
        scratch,
        package_replay,
        stdin: None,
        stdout: &scratch.join(&out),
        stderr: &scratch.join(format!("{out}.err")),
        timeout: Duration::from_secs(10),
        max_output: 4096,
        memory_bytes,
    })?;
    if result.termination != Termination::Code(0) {
        return Err(invalid("installed tool version unavailable"));
    }
    let bytes = crate::files::read(scratch, &out, 4096)?;
    let version = std::str::from_utf8(&bytes)
        .map_err(|_| invalid("installed tool version"))?
        .trim();
    if version.is_empty() || version.len() > 256 || version.chars().any(char::is_control) {
        return Err(invalid("installed tool version"));
    }
    Ok(version.into())
}
#[cfg(windows)]
#[test]
fn python_uses_launcher_only_without_an_installed_interpreter() {
    let d = tempfile::tempdir().unwrap();
    let dir = d.path();
    std::fs::write(dir.join("python.exe"), []).unwrap();
    assert!(
        windows_python(dir.as_os_str())
            .unwrap_err()
            .to_string()
            .contains("Microsoft Store alias")
    );
    std::fs::write(dir.join("py.exe"), b"launcher").unwrap();
    let launcher = windows_python(dir.as_os_str()).unwrap();
    assert_eq!(launcher, dir.join("py.exe"));
    assert!(uses_python_launcher("python3", &launcher));
    std::fs::write(dir.join("python3.exe"), b"interpreter").unwrap();
    assert_eq!(
        windows_python(dir.as_os_str()).unwrap(),
        dir.join("python3.exe")
    );
}

#[cfg(all(test, any(unix, windows)))]
mod tests {
    use super::*;
    #[test]
    #[cfg(target_os = "linux")]
    fn scope_observer_checks_the_leaf_before_exec() -> std::io::Result<()> {
        use std::os::{
            linux::net::SocketAddrExt,
            unix::net::{SocketAddr, UnixListener},
        };
        let dir = tempfile::tempdir()?;
        let exe = helper(dir.path(), SCOPE)?;
        let name = format!("critx-observer-test-{}", std::process::id());
        let listener = UnixListener::bind_addr(&SocketAddr::from_abstract_name(name.as_bytes())?)?;
        listener.set_nonblocking(true)?;
        let launch = |limit: u64, program: &str| -> std::io::Result<_> {
            let child = Command::new(&exe)
                .arg(&name)
                .arg(limit.to_string())
                .arg(program)
                .args(["-c", r#"test -z "${XDG_RUNTIME_DIR+x}${DBUS_SESSION_BUS_ADDRESS+x}" && printf '%s' "$1""#, "stage", "exact argument"])
                .env_clear()
                .env("XDG_RUNTIME_DIR", "private")
                .env("DBUS_SESSION_BUS_ADDRESS", "private")
                .stdout(Stdio::piped())
                .spawn()?;
            let pid = rustix::process::Pid::from_child(&child);
            let output = child.wait_with_output()?;
            let code = output
                .status
                .code()
                .ok_or_else(|| std::io::Error::other("observer signalled"))?;
            let observed = scope_exit(&listener, pid, Termination::Code(code));
            Ok((code, output.stdout, observed))
        };
        let (code, output, observed) = launch(0, "/bin/sh")?;
        assert_eq!(code, 125);
        assert_eq!(output, b"");
        assert_eq!(
            observed.err().map(|e| e.to_string()).as_deref(),
            Some("scope containment or exec unavailable")
        );
        if let Some(memory) = cgroup::current().and_then(|path| cgroup::ceiling(&path, u64::MAX)) {
            let (code, output, observed) = launch(memory, "/bin/sh")?;
            assert_eq!(code, 0);
            assert_eq!(output, b"exact argument");
            assert_eq!(
                observed?.containment,
                format!("systemd scope memory.max={memory}")
            );
            let (code, output, observed) = launch(memory, "/missing/critx-executable")?;
            assert_eq!(code, 125);
            assert_eq!(output, b"");
            assert!(observed.is_err());
        }
        Ok(())
    }

    #[test]
    fn deadline_output_and_leftover_descendants_never_report_success() -> Result<()> {
        for (script, timeout, cap) in [
            ("import time;time.sleep(5)", 100, 8192),
            ("print('x'*9000)", 5000, 256),
            #[cfg(unix)] // fork-specific case; Windows exercises a native three-process tree.
            (
                "import os,time;pid=os.fork();time.sleep(3) if not pid else None",
                5000,
                8192,
            ),
        ] {
            let d = tempfile::tempdir().unwrap();
            let exe = executable("python3").unwrap();
            let args = ["-I".into(), "-c".into(), script.into()];
            let exit = launch(Invocation {
                exe: &exe,
                python_launcher: uses_python_launcher("python3", &exe),
                argv: &args,
                cwd: d.path(),
                scratch: d.path(),
                package_replay: false,
                stdin: None,
                stdout: &d.path().join("out"),
                stderr: &d.path().join("err"),
                timeout: Duration::from_millis(timeout),
                max_output: cap,
                memory_bytes: default_memory(),
            })?;
            assert_eq!(exit.termination, Termination::Incomplete);
            assert!(!exit.containment.is_empty());
        }
        Ok(())
    }
}
