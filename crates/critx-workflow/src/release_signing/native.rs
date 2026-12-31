// SPDX-License-Identifier: Apache-2.0
use super::*;
use rustix::fs::{self, AtFlags, Mode, OFlags, RenameFlags};
use std::{
    collections::BTreeSet,
    ffi::OsStr,
    fs::{File, Metadata},
    io::{Read, Write},
    os::{
        fd::AsRawFd,
        unix::{fs::MetadataExt, process::CommandExt},
    },
    path::Component,
    process::{Child, Command, Stdio},
    sync::atomic::{AtomicU64, Ordering},
    time::Instant,
};
#[path = "openpgp.rs"]
mod openpgp;
const DEADLINE: &str = "native signing deadline exceeded";
const HARDWARE_TIMEOUT: &str = "timed out waiting for the hardware key. If the PIN had been entered, the likely cause is a missed touch: the key blinks and waits, and nothing on screen says so. Nothing was published and any signature already made was discarded. This was the only attempt; read the PIN tries left with the token's own tool before another";
const PROMPT_TIMEOUT: &str =
    "timed out waiting at the passphrase prompt; nothing was published and nothing is retried";
const PROMPT_REFUSED: &str = "OpenSSL could not use the private key with what was typed at its prompt; nothing was published; this was the only attempt";
const NO_TERMINAL: &str = "the interactive PIN prompt needs a controlling terminal and none is available; nothing was attempted and no other PIN source is tried";
/// The interactive route refuses up front when OpenSSL could not reach the operator.
fn controlling_terminal() -> Result<()> {
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/tty")
        .map(|_| ())
        .map_err(|_| SigningError(NO_TERMINAL))
}
const OBJECT_NOT_FOUND: &str = "the token shows no public key or certificate for this PKCS#11 URI, so no PIN was asked and nothing was signed. List what the module exposes (you run: pkcs11-tool --module MODULE --list-objects) and select the key by id=, which a key pair and its certificate share. OpenSC lists retired PIV slots 82 to 95 only when the card's Key History object names them: use slot 9a, 9c, 9d or 9e, or a module that exposes retired slots (Yubico's ykcs11)";
const TOKEN_UNREADABLE: &str = "nothing could be read from the token without login: the PKCS#11 module did not load, no token is inserted, or another program holds the reader (GnuPG's scdaemon or pcscd). No PIN was asked and nothing was signed. You can list what the module exposes with: pkcs11-tool --module MODULE --list-objects";
const OBJECT_AMBIGUOUS: &str = "the PKCS#11 URI names more than one object; select the key by id= so exactly one key pair matches. No PIN was asked and nothing was signed";
const KEY_MISMATCH: &str = "the token key this PKCS#11 URI names is not the key in the supplied certificate; no PIN was asked and nothing was signed";
/// How a child relates to the operator's terminal.
#[derive(Clone, Copy, PartialEq)]
enum Stage {
    /// Own process group: never reads a terminal. Every ordinary child.
    Background,
    /// This process group: the tool's own no-echo prompt may read the controlling terminal.
    Terminal,
    /// Own session without a controlling terminal: whatever the tool tries, it can show and read no prompt.
    Detached,
}
const PROMPT_TOKEN_REFUSED: &str = "OpenSSL made no signature with the token key; nothing was published and nothing is retried. Likely causes, which ReGen cannot tell apart from OpenSSL's result: nothing was typed at the prompt (no PIN try is used), the key blinked and was not touched in time, or the PIN was wrong. Read the tries left with the token's own tool (for a YubiKey: ykman piv info) before another attempt";
const TOKEN_REFUSED: &str = "OpenSSL did not create the signature with the token key; nothing was published and this was the only attempt. Likely causes: the key blinked and was not touched in time, a wrong PIN, an absent token, or a key that does not match the certificate. Read the PIN tries left with the token's own tool before trying again";
fn io<T>(v: std::io::Result<T>) -> Result<T> {
    v.map_err(|_| SigningError("native signing file or process operation failed"))
}
fn rx<T>(v: rustix::io::Result<T>) -> Result<T> {
    v.map_err(|_| SigningError("native no-follow custody or exclusive publication failed"))
}
fn state(m: &Metadata) -> (u64, u64, u64, i64, i64, i64, i64) {
    (
        m.dev(),
        m.ino(),
        m.len(),
        m.mtime(),
        m.mtime_nsec(),
        m.ctime(),
        m.ctime_nsec(),
    )
}
fn same(a: &Metadata, b: &Metadata) -> bool {
    a.dev() == b.dev() && a.ino() == b.ino()
}
fn trusted_dir(f: &File) -> Result<()> {
    let m = io(f.metadata())?;
    let uid = rustix::process::getuid().as_raw();
    require(
        (m.uid() == 0 || m.uid() == uid) && (m.mode() & 0o022 == 0 || m.mode() & 0o1000 != 0),
        "output ancestors require trusted ownership and non-writable or sticky custody",
    )
}
fn directory(path: &Path, trusted: bool) -> Result<File> {
    require(path.is_absolute(), "explicit absolute native path required")?;
    let mut dir = File::from(rx(fs::open(
        "/",
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    ))?);
    if trusted {
        trusted_dir(&dir)?;
    }
    for c in path.components() {
        match c {
            Component::RootDir => (),
            Component::Normal(c) => {
                dir = File::from(rx(fs::openat(
                    &dir,
                    c,
                    OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                    Mode::empty(),
                ))?);
                if trusted {
                    trusted_dir(&dir)?;
                }
            }
            _ => {
                return Err(SigningError(
                    "native paths must not contain parent or prefix components",
                ));
            }
        }
    }
    Ok(dir)
}
fn open_input(path: &Path, max: u64, private: bool) -> Result<(File, File, Metadata)> {
    let parent = directory(
        path.parent().ok_or(SigningError("input parent required"))?,
        false,
    )?;
    let leaf = path
        .file_name()
        .ok_or(SigningError("regular input name required"))?;
    let f = File::from(rx(fs::openat(
        &parent,
        leaf,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    ))?);
    let m = io(f.metadata())?;
    require(
        m.is_file() && m.len() <= max,
        "input must be a bounded regular file",
    )?;
    if private {
        let p = io(parent.metadata())?;
        let uid = rustix::process::getuid().as_raw();
        require(
            m.uid() == uid && m.mode() & 0o077 == 0 && p.uid() == uid && p.mode() & 0o077 == 0,
            "private credential and containing directory must be current-user owner-only",
        )?;
    }
    Ok((f, parent, m))
}
fn check_source(path: &Path, f: &File, parent: &File, before: &Metadata) -> Result<()> {
    let leaf = path
        .file_name()
        .ok_or(SigningError("input name required"))?;
    let current = File::from(rx(fs::openat(
        parent,
        leaf,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    ))?);
    let (reachable, _, _) = open_input(path, before.len(), false)?;
    require(
        state(before) == state(&io(f.metadata())?)
            && state(before) == state(&io(current.metadata())?)
            && state(before) == state(&io(reachable.metadata())?),
        "input changed during capture",
    )
}
pub(super) fn capture_file(
    path: &Path,
    max: u64,
    private: bool,
    cancel: &dyn Cancellation,
) -> Result<Vec<u8>> {
    require(!cancel.is_cancelled(), "artifact signing cancelled")?;
    let (mut f, parent, before) = open_input(path, max, private)?;
    let mut bytes = Vec::new();
    let mut buf = [0u8; 65536];
    loop {
        require(!cancel.is_cancelled(), "artifact signing cancelled")?;
        let n = io(f.read(&mut buf))?;
        if n == 0 {
            break;
        }
        require(
            bytes.len() as u64 + n as u64 <= max,
            "input capture limit exceeded",
        )?;
        bytes.extend_from_slice(&buf[..n]);
    }
    require(
        bytes.len() as u64 == before.len(),
        "input changed during capture",
    )?;
    check_source(path, &f, &parent, &before)?;
    Ok(bytes)
}
fn open_at(dir: &File, name: &OsStr, max: u64) -> Result<(File, Metadata)> {
    let file = File::from(rx(fs::openat(
        dir,
        name,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    ))?);
    let meta = io(file.metadata())?;
    require(
        meta.is_file() && meta.len() <= max,
        "captured input must be a bounded regular file",
    )?;
    Ok((file, meta))
}
fn read_at(dir: &File, name: &str, max: u64, cancel: &dyn Cancellation) -> Result<Vec<u8>> {
    let (mut file, before) = open_at(dir, OsStr::new(name), max)?;
    let mut bytes = Vec::new();
    let mut buf = [0u8; 65536];
    loop {
        require(!cancel.is_cancelled(), "artifact signing cancelled")?;
        let n = io(file.read(&mut buf))?;
        if n == 0 {
            break;
        }
        require(
            bytes.len() as u64 + n as u64 <= max,
            "captured input limit exceeded",
        )?;
        bytes.extend_from_slice(&buf[..n]);
    }
    let (_, after) = open_at(dir, OsStr::new(name), max)?;
    require(
        state(&before) == state(&io(file.metadata())?)
            && state(&before) == state(&after)
            && bytes.len() as u64 == before.len(),
        "captured input changed",
    )?;
    Ok(bytes)
}
fn read_work(native: &Native<'_>, path: &Path, max: u64) -> Result<Vec<u8>> {
    native.tick()?;
    let parent = path
        .parent()
        .ok_or(SigningError("private capture parent required"))?;
    let dir = if parent == fd_path(&native.work.dir) {
        &native.work.dir
    } else if parent == fd_path(&native.work.bundle) {
        &native.work.bundle
    } else {
        return Err(SigningError("input is not in captured signing workspace"));
    };
    read_at(
        dir,
        path.file_name()
            .and_then(OsStr::to_str)
            .ok_or(SigningError("private capture name required"))?,
        max,
        native.cancel,
    )
}
fn fd_path(f: &File) -> PathBuf {
    PathBuf::from(format!("/proc/{}/fd/{}", std::process::id(), f.as_raw_fd()))
}
fn create(dir: &File, name: &OsStr) -> Result<File> {
    Ok(File::from(rx(fs::openat(
        dir,
        name,
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::RUSR | Mode::WUSR,
    ))?))
}
fn write_new(dir: &File, name: &str, bytes: &[u8]) -> Result<()> {
    io(create(dir, OsStr::new(name))?.write_all(bytes))
}
fn inventory(dir: &File) -> Result<BTreeSet<String>> {
    let mut names = BTreeSet::new();
    for entry in io(std::fs::read_dir(fd_path(dir)))? {
        let entry = io(entry)?;
        require(
            names.len() < 260 && io(entry.file_type())?.is_file(),
            "bundle must contain only bounded regular files",
        )?;
        let n = entry
            .file_name()
            .into_string()
            .map_err(|_| SigningError("bundle names must be UTF-8"))?;
        require(names.insert(n), "duplicate bundle name")?;
    }
    Ok(names)
}
static NEXT: AtomicU64 = AtomicU64::new(0);
struct Work {
    parent: File,
    dir: File,
    name: String,
    bundle: File,
    published: bool,
}
impl Work {
    fn new(parent: File) -> Result<Self> {
        for _ in 0..128 {
            let name = format!(
                ".critx-sign-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            );
            match fs::mkdirat(&parent, name.as_str(), Mode::RUSR | Mode::WUSR | Mode::XUSR) {
                Ok(()) => {
                    let dir = File::from(rx(fs::openat(
                        &parent,
                        name.as_str(),
                        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                        Mode::empty(),
                    ))?);
                    rx(fs::mkdirat(
                        &dir,
                        "bundle",
                        Mode::RUSR | Mode::WUSR | Mode::XUSR,
                    ))?;
                    let bundle = File::from(rx(fs::openat(
                        &dir,
                        "bundle",
                        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                        Mode::empty(),
                    ))?);
                    return Ok(Self {
                        parent,
                        dir,
                        name,
                        bundle,
                        published: false,
                    });
                }
                Err(rustix::io::Errno::EXIST) => continue,
                Err(_) => return Err(SigningError("cannot create private signing workspace")),
            }
        }
        Err(SigningError(
            "private signing workspace name population exhausted",
        ))
    }
    fn path(&self, n: &str) -> PathBuf {
        fd_path(&self.dir).join(n)
    }
    fn bundle_path(&self, n: &str) -> PathBuf {
        fd_path(&self.bundle).join(n)
    }
    /// Fresh private GnuPG home for recipient-side verification; it never holds a secret key.
    fn gnupg(&self) -> Result<String> {
        match fs::mkdirat(&self.dir, "gnupg", Mode::RUSR | Mode::WUSR | Mode::XUSR) {
            Ok(()) | Err(rustix::io::Errno::EXIST) => Ok(path(&self.path("gnupg"))?.to_owned()),
            Err(_) => Err(SigningError(
                "cannot create private GnuPG verification home",
            )),
        }
    }
}
fn open_dir(dir: &File, name: &OsStr) -> Option<File> {
    fs::openat(
        dir,
        name,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .ok()
    .map(File::from)
}
/// Remove the verification home through captured no-follow descriptors, one nested level deep.
fn clear_home(dir: &File) {
    let Some(home) = open_dir(dir, OsStr::new("gnupg")) else {
        return;
    };
    if let Ok(entries) = std::fs::read_dir(fd_path(&home)) {
        for e in entries.flatten() {
            if let Some(nested) = open_dir(&home, &e.file_name()) {
                clear_files(&nested);
                let _ = fs::unlinkat(&home, e.file_name(), AtFlags::REMOVEDIR);
            }
        }
    }
    clear_files(&home);
    let _ = fs::unlinkat(dir, "gnupg", AtFlags::REMOVEDIR);
}
fn clear_files(dir: &File) {
    if let Ok(entries) = std::fs::read_dir(fd_path(dir)) {
        for e in entries.flatten() {
            let _ = fs::unlinkat(dir, e.file_name(), AtFlags::empty());
        }
    }
}
impl Drop for Work {
    fn drop(&mut self) {
        // Only captured directories are touched, never a recursively resolved public path.
        if !self.published {
            clear_files(&self.bundle);
        }
        let _ = fs::unlinkat(&self.dir, "bundle", AtFlags::REMOVEDIR);
        clear_home(&self.dir);
        clear_files(&self.dir);
        if let Ok(fd) = fs::openat(
            &self.parent,
            self.name.as_str(),
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        ) && let (Ok(a), Ok(b)) = (self.dir.metadata(), File::from(fd).metadata())
            && same(&a, &b)
        {
            let _ = fs::unlinkat(&self.parent, self.name.as_str(), AtFlags::REMOVEDIR);
        }
    }
}
struct ChildGuard(Child, bool);
impl Drop for ChildGuard {
    fn drop(&mut self) {
        if self.1 {
            return;
        }
        if let Some(pid) = rustix::process::Pid::from_raw(self.0.id() as i32) {
            let _ = rustix::process::kill_process_group(pid, rustix::process::Signal::KILL);
        }
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
struct Native<'a> {
    executable: Option<File>,
    gpg: Option<File>,
    versions: (String, String),
    work: &'a Work,
    limits: &'a Limits,
    cancel: &'a dyn Cancellation,
    deadline: Instant,
    counter: usize,
}
/// One explicit absolute executable or module, opened without following links and never writable by others.
fn tool(
    path: &Path,
    executable: bool,
    missing: &'static str,
    untrusted: &'static str,
) -> Result<File> {
    let (file, _, meta) =
        open_input(path, 256 * 1024 * 1024, false).map_err(|_| SigningError(missing))?;
    require(
        (meta.uid() == 0 || meta.uid() == rustix::process::getuid().as_raw())
            && meta.mode() & 0o022 == 0
            && (!executable || meta.mode() & 0o111 != 0),
        untrusted,
    )?;
    Ok(file)
}
fn release(text: &str, prefix: &str) -> Option<(u32, u32)> {
    let mut components = text
        .lines()
        .next()?
        .strip_prefix(prefix)?
        .split_whitespace()
        .next()?
        .split('.');
    Some((
        components.next()?.parse().ok()?,
        components.next()?.parse().ok()?,
    ))
}
impl<'a> Native<'a> {
    fn new(
        work: &'a Work,
        openssl: Option<&Path>,
        gpg: Option<&Path>,
        limits: &'a Limits,
        cancel: &'a dyn Cancellation,
        deadline: Option<Instant>,
    ) -> Result<Self> {
        let mut n = Self {
            executable: None,
            gpg: None,
            versions: Default::default(),
            work,
            limits,
            cancel,
            deadline: deadline.unwrap_or_else(|| Instant::now() + limits.operation_timeout),
            counter: 0,
        };
        if let Some(openssl) = openssl {
            n.executable = Some(tool(
                openssl,
                true,
                "explicit absolute no-follow OpenSSL3.5+ executable is missing or unavailable",
                "explicit OpenSSL executable must have trusted non-writable ownership",
            )?);
            let v = n.run(&["version".into()], None)?;
            let text =
                std::str::from_utf8(&v).map_err(|_| SigningError("invalid OpenSSL version"))?;
            let (major, minor) =
                release(text, "OpenSSL ").ok_or(SigningError("OpenSSL 3.5+ required"))?;
            require(
                major > 3 || major == 3 && minor >= 5,
                "OpenSSL 3.5+ with codesign/code_sign required",
            )?;
            n.versions.0 = text.lines().next().unwrap_or("").trim().into();
        }
        if let Some(gpg) = gpg {
            n.gpg = Some(tool(
                gpg,
                true,
                "explicit absolute no-follow GnuPG executable is missing or unavailable",
                "explicit GnuPG executable must have trusted non-writable ownership",
            )?);
            let home = work.gnupg()?;
            let (ok, v) = n.exec(
                true,
                &strings(&[
                    "--homedir",
                    &home,
                    "--no-options",
                    "--batch",
                    "--no-tty",
                    "--version",
                ]),
                &[],
                None,
            )?;
            let text =
                std::str::from_utf8(&v).map_err(|_| SigningError("invalid GnuPG version"))?;
            let (major, minor) = release(text, "gpg (GnuPG) ")
                .filter(|_| ok)
                .ok_or(SigningError("GnuPG 2.2+ required"))?;
            require(major > 2 || major == 2 && minor >= 2, "GnuPG 2.2+ required")?;
            n.versions.1 = text.lines().next().unwrap_or("").trim().into();
        }
        Ok(n)
    }
    fn tick(&self) -> Result<()> {
        require(!self.cancel.is_cancelled(), "artifact signing cancelled")?;
        require(Instant::now() < self.deadline, DEADLINE)
    }
    /// Run the selected tool once with a cleared environment plus exactly the named additions.
    fn exec(
        &mut self,
        gpg: bool,
        args: &[String],
        env: &[(String, String)],
        password: Option<&Path>,
    ) -> Result<(bool, Vec<u8>)> {
        self.spawn(gpg, args, env, password, Stage::Background)
    }
    /// `terminal`: the child stays in this process group so the tool's own no-echo prompt can read
    /// the controlling terminal. Every other child gets its own group and never touches a terminal.
    fn spawn(
        &mut self,
        gpg: bool,
        args: &[String],
        env: &[(String, String)],
        password: Option<&Path>,
        stage: Stage,
    ) -> Result<(bool, Vec<u8>)> {
        self.tick()?;
        let label = format!("stdout-{}", self.counter);
        self.counter += 1;
        let stdout = create(&self.work.dir, OsStr::new(&label))?;
        let stdin = if let Some(p) = password {
            Stdio::from(io(File::open(p))?)
        } else {
            Stdio::null()
        };
        let executable = if gpg { &self.gpg } else { &self.executable }
            .as_ref()
            .ok_or(SigningError("selected native tool was not configured"))?;
        // The detached probe must have no controlling terminal. Execute a pinned descriptor,
        // not a PATH lookup; setsid then execs the already-open tool in the same child.
        let launcher = if stage == Stage::Detached {
            Some(tool(
                Path::new("/usr/bin/setsid"),
                true,
                "setsid unavailable for detached probe",
                "setsid is not a trusted executable",
            )?)
        } else {
            None
        };
        let mut cmd = Command::new(fd_path(launcher.as_ref().unwrap_or(executable)));
        if launcher.is_some() {
            cmd.arg("--").arg(fd_path(executable));
        }
        cmd.args(args)
            .env_clear()
            .env("HOME", fd_path(&self.work.dir))
            .env("LC_ALL", "C");
        if !gpg {
            cmd.env("OPENSSL_CONF", "/dev/null");
        }
        cmd.envs(env.iter().map(|(k, v)| (k, v)))
            .current_dir(fd_path(&self.work.dir))
            .stdin(stdin)
            .stdout(Stdio::from(io(stdout.try_clone())?))
            .stderr(Stdio::null());
        match stage {
            Stage::Background => {
                cmd.process_group(0);
            }
            Stage::Terminal => (),
            Stage::Detached => (),
        }
        let mut child = ChildGuard(
            cmd.spawn().map_err(|_| {
                SigningError(if gpg {
                    "cannot execute selected GnuPG through Linux /proc descriptor custody"
                } else {
                    "cannot execute selected OpenSSL through Linux /proc descriptor custody"
                })
            })?,
            false,
        );
        let ok;
        loop {
            if let Err(error) = self.tick() {
                // Ask a prompting tool to stop first: it restores terminal echo before it exits.
                if let Some(pid) = rustix::process::Pid::from_raw(child.0.id() as i32)
                    .filter(|_| stage == Stage::Terminal)
                {
                    let _ = rustix::process::kill_process(pid, rustix::process::Signal::TERM);
                    for _ in 0..100 {
                        if matches!(child.0.try_wait(), Ok(Some(_))) {
                            child.1 = true;
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(20));
                    }
                }
                return Err(error);
            }
            require(
                io(stdout.metadata())?.len() <= self.limits.signature_bytes,
                "native tool stdout capture limit exceeded",
            )?;
            if let Some(pair) = args
                .windows(2)
                .find(|p| (p[0] == "-out" || p[0] == "--output") && p[1] != "/dev/null")
            {
                match std::fs::metadata(&pair[1]) {
                    Ok(meta) => {
                        let cap = if [".p7s", ".der", ".asc", ".out"]
                            .iter()
                            .any(|e| pair[1].ends_with(e))
                        {
                            self.limits.signature_bytes
                        } else {
                            self.limits.metadata_bytes
                        };
                        require(
                            meta.is_file() && meta.len() <= cap,
                            "native tool output capture limit exceeded",
                        )?;
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
                    Err(_) => return Err(SigningError("cannot observe native output custody")),
                }
            }
            if let Some(status) = io(child.0.try_wait())? {
                child.1 = true;
                ok = status.success();
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let out = read_at(
            &self.work.dir,
            &label,
            self.limits.signature_bytes,
            self.cancel,
        )?;
        rx(fs::unlinkat(
            &self.work.dir,
            label.as_str(),
            AtFlags::empty(),
        ))?;
        Ok((ok, out))
    }
    fn run(&mut self, args: &[String], password: Option<&Path>) -> Result<Vec<u8>> {
        let (ok, out) = self.exec(false, args, &[], password)?;
        require(
            ok,
            "OpenSSL rejected certificate, key, signature or trust policy",
        )?;
        Ok(out)
    }
    fn fingerprint(&mut self, cert: &Path) -> Result<String> {
        Ok(regen_core::sha256(&self.run(
            &strings(&["x509", "-in", path(cert)?, "-outform", "DER"]),
            None,
        )?))
    }
    fn verify_cms(
        &mut self,
        content: &Path,
        signature: &Path,
        cert: &Path,
        roots: &Path,
        crls: bool,
        time: Option<u64>,
    ) -> Result<()> {
        let canonical = self.work.path("canonical.der");
        let _ = fs::unlinkat(&self.work.dir, "canonical.der", AtFlags::empty());
        self.run(
            &strings(&[
                "cms",
                "-cmsout",
                "-inform",
                "DER",
                "-in",
                path(signature)?,
                "-outform",
                "DER",
                "-out",
                path(&canonical)?,
            ]),
            None,
        )?;
        let original = read_work(self, signature, self.limits.signature_bytes)?;
        require(
            original == read_work(self, &canonical, self.limits.signature_bytes)?,
            "CMS must be one canonical DER object without trailing bytes",
        )?;
        let desc = self.run(
            &strings(&[
                "cms",
                "-cmsout",
                "-print",
                "-inform",
                "DER",
                "-in",
                path(signature)?,
            ]),
            None,
        )?;
        let desc =
            std::str::from_utf8(&desc).map_err(|_| SigningError("invalid CMS description"))?;
        let algorithms = desc
            .split_once("digestAlgorithms:")
            .and_then(|(_, s)| s.split_once("encapContentInfo:"))
            .map(|(s, _)| s)
            .ok_or(SigningError("missing CMS digest section"))?;
        let algorithms: Vec<_> = algorithms
            .lines()
            .filter_map(|l| l.trim().strip_prefix("algorithm: "))
            .collect();
        let encapsulation = desc
            .split_once("encapContentInfo:")
            .and_then(|(_, s)| s.split_once("certificates:"))
            .map(|(s, _)| s)
            .ok_or(SigningError("missing CMS encapsulation"))?;
        require(
            algorithms.len() == 1
                && algorithms[0].split_whitespace().next() == Some("sha256")
                && encapsulation
                    .lines()
                    .any(|l| l.trim() == "eContent: <ABSENT>"),
            "expected detached SHA-256 CMS",
        )?;
        // -nointern pins signer lookup to this leaf; embedded CAs remain untrusted chain inputs.
        let mut args = strings(&[
            "cms",
            "-verify",
            "-verify_retcode",
            "-binary",
            "-inform",
            "DER",
            "-cades",
            "-in",
            path(signature)?,
            "-content",
            path(content)?,
            "-nointern",
            "-certfile",
            path(cert)?,
            "-CAfile",
            path(roots)?,
            "-no-CApath",
            "-no-CAstore",
            "-verify_name",
            "code_sign",
            "-purpose",
            "codesign",
            "-auth_level",
            "2",
            "-x509_strict",
            "-out",
            "/dev/null",
        ]);
        if crls {
            args.push("-crl_check_all".into());
        }
        if let Some(time) = time {
            args.extend(["-attime".into(), time.to_string()]);
        }
        self.run(&args, None)?;
        Ok(())
    }
    /// The certificate alone against the same roots, purpose and level; no private-key operation.
    fn chain_ok(
        &mut self,
        cert: &Path,
        roots: &Path,
        chain: Option<&Path>,
        crls: bool,
    ) -> Result<bool> {
        let mut args = strings(&[
            "verify",
            "-x509_strict",
            "-purpose",
            "codesign",
            "-verify_name",
            "code_sign",
            "-auth_level",
            "2",
            "-CAfile",
            path(roots)?,
            "-no-CApath",
            "-no-CAstore",
        ]);
        if let Some(chain) = chain {
            args.extend(strings(&["-untrusted", path(chain)?]));
        }
        if crls {
            args.push("-crl_check_all".into());
        }
        args.push(path(cert)?.into());
        Ok(self.exec(false, &args, &[], None)?.0)
    }
}
fn path(p: &Path) -> Result<&str> {
    p.to_str().ok_or(SigningError("native path must be UTF-8"))
}
fn strings(args: &[&str]) -> Vec<String> {
    args.iter().map(|s| (*s).into()).collect()
}
fn capture_into(
    source: &Path,
    dir: &File,
    name: &str,
    max: u64,
    private: bool,
    native: &Native<'_>,
) -> Result<BytePin> {
    native.tick()?;
    let (mut file, parent, before) = open_input(source, max, private)?;
    let mut out = create(dir, OsStr::new(name))?;
    let mut hash = regen_core::StreamHasher::new();
    let mut count = 0u64;
    let mut buf = [0u8; 65536];
    loop {
        native.tick()?;
        let n = io(file.read(&mut buf))?;
        if n == 0 {
            break;
        }
        count += n as u64;
        require(count <= max, "input exceeded capture bound")?;
        hash.update(&buf[..n]);
        io(out.write_all(&buf[..n]))?;
    }
    require(count == before.len(), "input changed during capture")?;
    check_source(source, &file, &parent, &before)?;
    Ok(BytePin {
        bytes: count,
        sha256: hash.finish(),
    })
}
fn capture_between(
    source: &File,
    source_name: &str,
    destination: Option<(&File, &str)>,
    max: u64,
    native: &Native<'_>,
) -> Result<BytePin> {
    let (mut file, before) = open_at(source, OsStr::new(source_name), max)?;
    let mut output = destination
        .map(|(dir, name)| create(dir, OsStr::new(name)))
        .transpose()?;
    let mut hash = regen_core::StreamHasher::new();
    let mut count = 0u64;
    let mut buf = [0u8; 65536];
    loop {
        native.tick()?;
        let n = io(file.read(&mut buf))?;
        if n == 0 {
            break;
        }
        count += n as u64;
        require(count <= max, "captured input limit exceeded")?;
        hash.update(&buf[..n]);
        if let Some(output) = &mut output {
            io(output.write_all(&buf[..n]))?;
        }
    }
    let (_, after) = open_at(source, OsStr::new(source_name), max)?;
    require(
        state(&before) == state(&io(file.metadata())?)
            && state(&before) == state(&after)
            && count == before.len(),
        "captured input changed",
    )?;
    Ok(BytePin {
        bytes: count,
        sha256: hash.finish(),
    })
}
fn trust_capture(native: &mut Native<'_>, trust: &TrustOptions) -> Result<(BytePin, Vec<BytePin>)> {
    let roots = capture_into(
        &trust.trust_roots,
        &native.work.dir,
        "roots.pem",
        native.limits.metadata_bytes,
        false,
        native,
    )?;
    let mut pins = Vec::new();
    for (i, source) in trust.crls.iter().enumerate() {
        let name = format!("crl-{i}.pem");
        pins.push(capture_into(
            source,
            &native.work.dir,
            &name,
            native.limits.metadata_bytes,
            false,
            native,
        )?);
        let encoded = read_work(
            native,
            &native.work.path(&name),
            native.limits.metadata_bytes,
        )?;
        let text = std::str::from_utf8(&encoded)
            .map_err(|_| SigningError("CRL must be PEM"))?
            .trim();
        let body = text
            .strip_prefix("-----BEGIN X509 CRL-----\n")
            .or_else(|| text.strip_prefix("-----BEGIN X509 CRL-----\r\n"))
            .and_then(|s| s.strip_suffix("-----END X509 CRL-----"))
            .ok_or(SigningError(
                "CRL input must contain exactly one PEM CRL and no certificates",
            ))?;
        require(
            !body.is_empty()
                && body
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"+/=\r\n".contains(&b)),
            "CRL-only trust input required",
        )?;
        let canonical = format!("crl-canonical-{i}.pem");
        native.run(
            &strings(&[
                "crl",
                "-inform",
                "PEM",
                "-in",
                path(&native.work.path(&name))?,
                "-out",
                path(&native.work.path(&canonical))?,
            ]),
            None,
        )?;
        let bytes = read_work(
            native,
            &native.work.path(&canonical),
            native.limits.metadata_bytes,
        )?;
        let mut roots_file = io(std::fs::OpenOptions::new()
            .append(true)
            .open(native.work.path("roots.pem")))?;
        io(roots_file.write_all(b"\n"))?;
        io(roots_file.write_all(&bytes))?;
    }
    Ok((roots, pins))
}
const SCOPE: &str = "Authenticates who signed these exact bytes under the verifier's pins and evaluation time. Does not establish that the content is true, where a key is held, publisher authority or release acceptance.";
const MISMATCH: &str = "signed release identity, source bindings or policy mismatch";
enum KeySource<'a> {
    File(&'a Path),
    Captured(&'a File, &'a str),
}
/// Each present kind is required and verified; nothing here comes from the bundle.
struct Trust<'a> {
    cms: Option<&'a TrustOptions>,
    openpgp: Option<(KeySource<'a>, &'a str)>,
    allow_test_only: bool,
    time: Option<u64>,
}
/// What an authenticated manifest declares: CMS present, OpenPGP clearsigned names when present, per-artifact scope.
fn declared(
    manifest: &Manifest,
    cms_pin: Option<&str>,
) -> Result<(bool, Option<Vec<String>>, bool)> {
    match (manifest.format.as_str(), &manifest.signatures) {
        (FORMAT_CMS, None) => {
            require(
                cms_pin.is_some()
                    && manifest.signer_sha256.as_deref() == cms_pin
                    && manifest.policy.as_ref() == Some(&SignaturePolicy::default())
                    && manifest.artifacts.iter().all(|a| {
                        a.signature.as_deref() == Some(format!("{}.p7s", a.name).as_str())
                    }),
                MISMATCH,
            )?;
            Ok((true, None, true))
        }
        (FORMAT_KINDS, Some(s)) => {
            require(
                manifest.signer_sha256.is_none()
                    && manifest.policy.is_none()
                    && manifest.artifacts.iter().all(|a| a.signature.is_none())
                    && (s.cms.is_some() || s.openpgp.is_some())
                    && s.cms
                        .as_ref()
                        .is_none_or(|p| *p == SignaturePolicy::default())
                    && s.openpgp.as_ref().is_none_or(|o| {
                        o.policy == OpenPgpPolicy::default()
                            && o.clearsigned.windows(2).all(|w| w[0] < w[1])
                            && o.clearsigned
                                .iter()
                                .all(|c| manifest.artifacts.iter().any(|a| a.name == *c))
                    })
                    && ["artifacts", "manifest"].contains(&s.scope.as_str()),
                MISMATCH,
            )?;
            Ok((
                s.cms.is_some(),
                s.openpgp.as_ref().map(|o| o.clearsigned.clone()),
                s.scope == "artifacts",
            ))
        }
        _ => Err(SigningError(MISMATCH)),
    }
}
/// Capture one bundle member into the private copy exactly once and return its byte pin.
fn hold(native: &Native<'_>, bundle: &File, name: &str, max: u64) -> Result<BytePin> {
    if fs::statat(&native.work.bundle, name, AtFlags::SYMLINK_NOFOLLOW).is_ok() {
        return capture_between(&native.work.bundle, name, None, max, native);
    }
    capture_between(bundle, name, Some((&native.work.bundle, name)), max, native)
}
fn authenticate(
    native: &mut Native<'_>,
    bundle: &File,
    inputs: &[ArtifactInput<'_>],
    identity: &ReleaseIdentity<'_>,
    trust: &Trust<'_>,
) -> Result<SigningReceipt> {
    let initial = inventory(bundle)?;
    let (metadata, signature_cap) = (native.limits.metadata_bytes, native.limits.signature_bytes);
    hold(native, bundle, "manifest.json", metadata)?;
    let manifest_path = native.work.bundle_path("manifest.json");
    let cert = native.work.bundle_path("signer.pem");
    let roots_path = native.work.path("roots.pem");
    // Every requested kind authenticates the manifest bytes before any JSON field is read.
    let mut cms_state = None;
    if let Some(cms) = trust.cms {
        hold(native, bundle, "manifest.p7s", signature_cap)?;
        hold(native, bundle, "signer.pem", metadata)?;
        let canonical = native.work.path("canonical.pem");
        native.run(
            &strings(&["x509", "-in", path(&cert)?, "-out", path(&canonical)?]),
            None,
        )?;
        require(
            read_work(native, &cert, metadata)? == read_work(native, &canonical, metadata)?,
            "bundle signer must be exactly the canonical public leaf certificate",
        )?;
        require(
            native.fingerprint(&cert)? == cms.signer_sha256,
            "signer fingerprint mismatch",
        )?;
        let (roots, crls) = trust_capture(native, cms)?;
        let signature = native.work.bundle_path("manifest.p7s");
        native.verify_cms(
            &manifest_path,
            &signature,
            &cert,
            &roots_path,
            !crls.is_empty(),
            trust.time,
        )?;
        cms_state = Some((roots, crls));
    }
    let mut recipient = None;
    if let Some((source, pin)) = &trust.openpgp {
        hold(native, bundle, openpgp::MANIFEST_SIGNATURE, signature_cap)?;
        let public_key = match source {
            KeySource::File(source) => capture_into(
                source,
                &native.work.dir,
                "openpgp-key.asc",
                metadata,
                false,
                native,
            )?,
            KeySource::Captured(dir, name) => capture_between(
                dir,
                name,
                Some((&native.work.dir, "openpgp-key.asc")),
                metadata,
                native,
            )?,
        };
        let key = native.work.path("openpgp-key.asc");
        let signature = native.work.bundle_path(openpgp::MANIFEST_SIGNATURE);
        let mut opened = openpgp::Recipient::open(native, &key, public_key, pin, trust.time)?;
        opened.manifest = Some(opened.detached(native, &manifest_path, &signature)?);
        recipient = Some(opened);
    }
    let encoded = read_work(native, &manifest_path, metadata)?;
    let manifest: Manifest = parse_manifest(&encoded)?;
    let (has_cms, clearsigned, per_artifact) =
        declared(&manifest, trust.cms.map(|t| t.signer_sha256.as_str()))?;
    require(
        manifest.product == identity.product
            && manifest.version == identity.version
            && manifest.test_only == identity.test_only
            && manifest.source_bindings == *identity.source_bindings,
        MISMATCH,
    )?;
    require(
        (trust.cms.is_none() || has_cms) && (trust.openpgp.is_none() || clearsigned.is_some()),
        "bundle does not carry a required signature kind",
    )?;
    require(
        !manifest.test_only || trust.allow_test_only,
        "test-only signatures require explicit recipient opt-in",
    )?;
    require(
        manifest.artifacts.len() == inputs.len(),
        "signed artifact population differs from requested mapping",
    )?;
    let requested: BTreeMap<_, _> = inputs.iter().map(|i| (i.name, i)).collect();
    let mut expected: BTreeSet<String> = BTreeSet::from(["manifest.json".to_owned()]);
    if has_cms {
        expected.extend(["manifest.p7s", "signer.pem"].map(str::to_owned));
    }
    if clearsigned.is_some() {
        expected.insert(openpgp::MANIFEST_SIGNATURE.into());
    }
    // A declared kind the verifier did not request is held to the exact inventory, not verified.
    for n in expected.clone() {
        hold(native, bundle, &n, signature_cap)?;
    }
    for artifact in &manifest.artifacts {
        require(
            name(&artifact.name)
                && regen_core::valid_digest(&artifact.sha256)
                && expected.insert(artifact.name.clone()),
            "invalid or duplicate signed artifact",
        )?;
        let input = requested
            .get(artifact.name.as_str())
            .ok_or(SigningError("signed artifact not in requested mapping"))?;
        require(
            artifact.bytes == input.bytes.len() as u64 && artifact.sha256 == input.binding.digest(),
            "requested artifact differs from signed byte binding",
        )?;
        let captured = hold(native, bundle, &artifact.name, native.limits.artifact_bytes)?;
        require(
            captured.bytes == artifact.bytes && captured.sha256 == artifact.sha256,
            "bundle artifact differs from signed byte binding",
        )?;
        let content = native.work.bundle_path(&artifact.name);
        let mut member = |native: &mut Native<'_>, suffix: &str| -> Result<PathBuf> {
            let member = format!("{}{suffix}", artifact.name);
            require(
                expected.insert(member.clone()),
                "invalid or duplicate signed artifact",
            )?;
            hold(native, bundle, &member, signature_cap)?;
            Ok(native.work.bundle_path(&member))
        };
        if per_artifact && has_cms {
            let signature = member(native, ".p7s")?;
            if let Some((_, crls)) = &cms_state {
                native.verify_cms(
                    &content,
                    &signature,
                    &cert,
                    &roots_path,
                    !crls.is_empty(),
                    trust.time,
                )?;
            }
        }
        if let Some(clearsigned) = &clearsigned {
            if per_artifact {
                let signature = member(native, ".asc")?;
                if let Some(recipient) = &mut recipient {
                    recipient.detached(native, &content, &signature)?;
                }
            }
            if clearsigned.contains(&artifact.name) {
                let companion = member(native, ".clearsigned.asc")?;
                if let Some(recipient) = &mut recipient {
                    recipient.clearsigned(native, &content, &companion)?;
                }
            }
        }
    }
    require(
        initial == expected && inventory(bundle)? == expected,
        "bundle contains missing or extra files",
    )?;
    // Re-read every public input through the captured directory, rejecting concurrent changes.
    for n in &expected {
        let max = if requested.contains_key(n.as_str()) {
            native.limits.artifact_bytes
        } else {
            native.limits.signature_bytes
        };
        let current = capture_between(bundle, n, None, max, native)?;
        let captured = capture_between(&native.work.bundle, n, None, max, native)?;
        require(current == captured, "bundle changed during verification")?;
    }
    let mut signature_kinds = Vec::new();
    let mut verified_kinds = Vec::new();
    if has_cms {
        signature_kinds.push(KIND_CMS.to_owned());
    }
    if clearsigned.is_some() {
        signature_kinds.push(KIND_OPENPGP.to_owned());
    }
    if cms_state.is_some() {
        verified_kinds.push(KIND_CMS.to_owned());
    }
    if recipient.is_some() {
        verified_kinds.push(KIND_OPENPGP.to_owned());
    }
    let (trust_roots, crls) =
        cms_state.map_or((None, Vec::new()), |(roots, crls)| (Some(roots), crls));
    Ok(SigningReceipt {
        signature_status: if manifest.test_only {
            "verified_test_only"
        } else if trust_roots.is_some() {
            "verified_code_signing"
        } else {
            "verified_openpgp_signature"
        }
        .into(),
        revocation: if trust_roots.is_none() {
            "not_applicable"
        } else if crls.is_empty() {
            "not_checked"
        } else {
            "crl_checked"
        }
        .into(),
        manifest,
        trust_roots,
        crls,
        signature_kinds,
        verified_kinds,
        openpgp: recipient.map(|r| r.observation()).transpose()?,
        key_custody: Vec::new(),
        evaluation_time: if trust.time.is_some() {
            "verifier-chosen"
        } else {
            "host-clock"
        }
        .into(),
        evaluated_at: trust.time,
        scope: SCOPE.into(),
    })
}
pub(super) fn verify(
    bundle: &Path,
    inputs: &[ArtifactInput<'_>],
    identity: &ReleaseIdentity<'_>,
    trust: &ReleaseTrust,
    limits: &Limits,
    cancel: &dyn Cancellation,
) -> Result<SigningReceipt> {
    let original = directory(bundle, false)?;
    let work = Work::new(directory(Path::new("/tmp"), true)?)?;
    let mut native = Native::new(
        &work,
        trust.cms.as_ref().map(|t| t.openssl.as_path()),
        trust.openpgp.as_ref().map(|o| o.gpg.as_path()),
        limits,
        cancel,
        None,
    )?;
    let selected = Trust {
        cms: trust.cms.as_ref(),
        openpgp: trust
            .openpgp
            .as_ref()
            .map(|o| (KeySource::File(&o.public_key), o.fingerprint.as_str())),
        allow_test_only: trust.allow_test_only,
        time: trust.verification_time,
    };
    let result = authenticate(&mut native, &original, inputs, identity, &selected)?;
    require(
        same(
            &io(original.metadata())?,
            &io(directory(bundle, false)?.metadata())?,
        ),
        "bundle directory changed during verification",
    )?;
    Ok(result)
}
/// How the CMS private key is reached. `_held` keeps module descriptors open for every child.
struct CmsPlan {
    key: Vec<String>,
    env: Vec<(String, String)>,
    token: bool,
    prompt: bool,
    chain: bool,
    name: String,
    uri: String,
    _held: Vec<File>,
}
/// The same URI with its `type` replaced: a key pair and its certificate share every other attribute
/// that identifies them by `id`. A URI that selects by label alone may not find a differently
/// labelled public object; that is reported as not found, with the advice to select by `id`.
fn counterpart(uri: &str, kind: &str) -> String {
    let (attributes, query) = uri
        .split_once('?')
        .map_or((uri, None), |(a, q)| (a, Some(q)));
    let mut kept: Vec<&str> = attributes
        .strip_prefix("pkcs11:")
        .unwrap_or(attributes)
        .split(';')
        .filter(|a| !a.is_empty() && !a.to_ascii_lowercase().starts_with("type="))
        .collect();
    let selected = format!("type={kind}");
    kept.push(&selected);
    format!(
        "pkcs11:{}{}",
        kept.join(";"),
        query.map_or(String::new(), |q| format!("?{q}"))
    )
}
/// PEM bodies of one label, whitespace removed, so two encodings of one object compare equal.
fn pem_blocks(text: &str, label: &str) -> Vec<String> {
    let (begin, end) = (
        format!("-----BEGIN {label}-----"),
        format!("-----END {label}-----"),
    );
    text.split(begin.as_str())
        .skip(1)
        .filter_map(|rest| rest.split_once(end.as_str()))
        .map(|(body, _)| body.split_whitespace().collect())
        .collect()
}
/// Read-only token query. The provider is told never to log in for it, and the child has no
/// terminal, standard input or standard error, so no PIN prompt can be shown or answered.
fn token_store(
    native: &mut Native<'_>,
    plan: &CmsPlan,
    certificates: bool,
    uri: &str,
) -> Result<String> {
    let mut args = strings(&["storeutl"]);
    args.extend(plan.key.iter().take(6).cloned());
    args.extend([
        "-provparam".to_owned(),
        format!("{}:pkcs11-module-login-behavior=never", plan.name),
    ]);
    if certificates {
        args.push("-certs".into());
    }
    args.push(uri.into());
    Ok(String::from_utf8_lossy(
        &native
            .spawn(false, &args, &plan.env, None, Stage::Detached)?
            .1,
    )
    .into_owned())
}
/// Before any PIN: the key the URI names is on the token, found through its public key or its
/// certificate, and it is the key in the supplied certificate.
fn token_key_present(native: &mut Native<'_>, plan: &CmsPlan, certificate: &Path) -> Result<()> {
    let subject_key = |native: &mut Native<'_>, file: &Path| -> Result<Vec<String>> {
        Ok(pem_blocks(
            &String::from_utf8_lossy(&native.run(
                &strings(&["x509", "-in", path(file)?, "-pubkey", "-noout"]),
                None,
            )?),
            "PUBLIC KEY",
        ))
    };
    let expected = subject_key(native, certificate)?;
    let mut found = pem_blocks(
        &token_store(native, plan, false, &counterpart(&plan.uri, "public"))?,
        "PUBLIC KEY",
    );
    if found.is_empty() {
        let listed = token_store(native, plan, true, &counterpart(&plan.uri, "cert"))?;
        for (index, body) in pem_blocks(&listed, "CERTIFICATE")
            .into_iter()
            .enumerate()
            .take(8)
        {
            let name = format!("token-certificate-{index}.pem");
            let _ = fs::unlinkat(&native.work.dir, name.as_str(), AtFlags::empty());
            write_new(
                &native.work.dir,
                &name,
                format!("-----BEGIN CERTIFICATE-----\n{body}\n-----END CERTIFICATE-----\n")
                    .as_bytes(),
            )?;
            let file = native.work.path(&name);
            found.extend(subject_key(native, &file)?);
        }
    }
    if found.is_empty() {
        // Tell a URI that names nothing from a module or token that shows nothing at all.
        let any = !pem_blocks(
            &token_store(native, plan, true, "pkcs11:type=cert")?,
            "CERTIFICATE",
        )
        .is_empty();
        return Err(SigningError(if any {
            OBJECT_NOT_FOUND
        } else {
            TOKEN_UNREADABLE
        }));
    }
    require(found.len() == 1, OBJECT_AMBIGUOUS)?;
    require(expected.len() == 1 && found == expected, KEY_MISMATCH)
}
/// Loading the provider needs no PIN and does not show that the PKCS#11 module loads: the provider opens it on first use.
fn provider_loads(native: &mut Native<'_>, plan: &CmsPlan) -> Result<bool> {
    let mut probe = strings(&["list", "-providers"]);
    probe.extend(plan.key.iter().take(6).cloned());
    Ok(native.exec(false, &probe, &plan.env, None)?.0)
}
fn token_plan(
    uri: &str,
    provider_path: &Path,
    provider_name: &str,
    pkcs11_module: &Path,
    chain: bool,
    prompt: bool,
) -> Result<CmsPlan> {
    let (dir, module) = token_modules(provider_path, provider_name, pkcs11_module)?;
    // Provider directory, provider name and module reach OpenSSL on its command line and in one
    // variable set here; OPENSSL_CONF stays empty and nothing is read from the caller's environment.
    Ok(CmsPlan {
        key: strings(&[
            "-provider-path",
            path(&fd_path(&dir))?,
            "-provider",
            provider_name,
            "-provider",
            "default",
            "-inkey",
            uri,
        ]),
        env: vec![(
            "PKCS11_PROVIDER_MODULE".into(),
            path(&fd_path(&module))?.into(),
        )],
        token: true,
        prompt,
        chain,
        name: provider_name.into(),
        uri: uri.into(),
        _held: vec![dir, module],
    })
}
fn token_modules(
    provider_path: &Path,
    provider_name: &str,
    pkcs11_module: &Path,
) -> Result<(File, File)> {
    let dir = directory(provider_path, false).map_err(|_| {
        SigningError("explicit OpenSSL provider directory is missing or reached through a link")
    })?;
    trusted_dir(&dir).map_err(|_| {
        SigningError("explicit OpenSSL provider directory must have trusted non-writable ownership")
    })?;
    let (_, meta) = open_at(
        &dir,
        OsStr::new(&format!("{provider_name}.so")),
        256 * 1024 * 1024,
    )
    .map_err(|_| {
        SigningError("named OpenSSL provider module is absent from the explicit provider directory")
    })?;
    require(
        (meta.uid() == 0 || meta.uid() == rustix::process::getuid().as_raw())
            && meta.mode() & 0o022 == 0,
        "OpenSSL provider module must have trusted non-writable ownership",
    )?;
    Ok((
        dir,
        tool(
            pkcs11_module,
            false,
            "explicit PKCS#11 module is missing or reached through a link",
            "PKCS#11 module must have trusted non-writable ownership",
        )?,
    ))
}
fn prepare_cms(
    native: &mut Native<'_>,
    work: &Work,
    cms: &CmsSigner,
    test_only: bool,
    secrets: &mut BTreeSet<String>,
    custody: &mut Vec<KeyCustody>,
    record: &mut SignerRecord,
) -> Result<CmsPlan> {
    let limits = native.limits;
    if cms.prompt {
        controlling_terminal()?;
    }
    capture_into(
        &cms.certificate,
        &work.dir,
        "certificate-input.pem",
        limits.metadata_bytes,
        false,
        native,
    )?;
    native.run(
        &strings(&[
            "x509",
            "-in",
            path(&work.path("certificate-input.pem"))?,
            "-out",
            path(&work.bundle_path("signer.pem"))?,
        ]),
        None,
    )?;
    require(
        native.fingerprint(&work.bundle_path("signer.pem"))? == cms.trust.signer_sha256,
        "signer fingerprint mismatch",
    )?;
    let mut plan = CmsPlan {
        key: Vec::new(),
        env: Vec::new(),
        token: false,
        prompt: cms.prompt,
        chain: cms.chain.is_some(),
        name: String::new(),
        uri: String::new(),
        _held: Vec::new(),
    };
    if let Some(chain) = &cms.chain {
        capture_into(
            chain,
            &work.dir,
            "chain.pem",
            limits.metadata_bytes,
            false,
            native,
        )?;
    }
    match &cms.key {
        CmsKey::File(key) => {
            secrets.insert(
                capture_into(
                    key,
                    &work.dir,
                    "key.pem",
                    limits.metadata_bytes,
                    true,
                    native,
                )?
                .sha256,
            );
            plan.key = strings(&["-inkey", path(&work.path("key.pem"))?]);
            custody.push(KeyCustody {
                kind: KIND_CMS.into(),
                held: "file".into(),
                application: "none".into(),
                production_file_key_override: !test_only,
                basis: "signer-side observation: the private key was read from an owner-only file"
                    .into(),
            });
        }
        CmsKey::Pkcs11 {
            uri,
            provider_path,
            provider_name,
            pkcs11_module,
        } => {
            plan = token_plan(
                uri,
                provider_path,
                provider_name,
                pkcs11_module,
                cms.chain.is_some(),
                cms.prompt,
            )?;
            require(
                provider_loads(native, &plan)?,
                "OpenSSL could not load the PKCS#11 provider from the explicit provider directory and name; no key operation was attempted",
            )?;
            token_key_present(native, &plan, &work.bundle_path("signer.pem"))?;
            record.pkcs11_uri = Some(uri.clone());
            custody.push(KeyCustody{kind:KIND_CMS.into(),held:"pkcs11-token".into(),application:"pkcs11".into(),production_file_key_override:false,
                basis:"signer-side statement: the key was named by a PKCS#11 URI; whether the token is hardware is not established and not attested. The release documentation records which versions and key types have been exercised on a real token".into()});
            // Spend no PIN on a certificate every verifier would refuse.
            let (_, crls) = trust_capture(native, &cms.trust)?;
            let chain = cms.chain.as_ref().map(|_| work.path("chain.pem"));
            require(
                native.chain_ok(
                    &work.bundle_path("signer.pem"),
                    &work.path("roots.pem"),
                    chain.as_deref(),
                    !crls.is_empty(),
                )?,
                "signing certificate does not verify against the supplied roots for code signing; no private-key operation was attempted",
            )?;
        }
    }
    if let Some(p) = &cms.password_file {
        secrets.insert(
            capture_into(
                p,
                &work.dir,
                "password",
                limits.metadata_bytes,
                true,
                native,
            )?
            .sha256,
        );
    } else if !cms.prompt {
        write_new(&work.dir, "password", b"\n")?;
    }
    Ok(plan)
}
/// One private-key operation, one attempt; a token failure is never retried with the same PIN.
fn sign_arguments(
    plan: &CmsPlan,
    content: &str,
    signer: &str,
    chain: &str,
    output: &str,
) -> Vec<String> {
    let mut args = strings(&[
        "cms",
        "-sign",
        "-binary",
        "-md",
        "sha256",
        "-cades",
        "-no_signing_time",
        "-in",
        content,
        "-signer",
        signer,
    ]);
    // No provider parameter here: one typed PIN was enough for an always-authenticate key on a real token.
    args.extend(plan.key.iter().cloned());
    // Interactive route: no -passin, so OpenSSL asks on the controlling terminal with echo off.
    if !plan.prompt {
        args.extend(strings(&["-passin", "stdin"]));
    }
    if plan.chain {
        args.extend(strings(&["-certfile", chain]));
    }
    args.extend(strings(&["-outform", "DER", "-out", output]));
    args
}
fn cms_sign(
    native: &mut Native<'_>,
    work: &Work,
    plan: &CmsPlan,
    name: &str,
    signature: &str,
) -> Result<()> {
    let args = sign_arguments(
        plan,
        path(&work.bundle_path(name))?,
        path(&work.bundle_path("signer.pem"))?,
        path(&work.path("chain.pem"))?,
        path(&work.bundle_path(signature))?,
    );
    let password = work.path("password");
    let outcome = if plan.prompt {
        native.spawn(false, &args, &plan.env, None, Stage::Terminal)
    } else {
        native.exec(false, &args, &plan.env, Some(&password))
    };
    let (ok, _) = outcome.map_err(|e| {
        if e.0 != DEADLINE {
            e
        } else if plan.token {
            SigningError(HARDWARE_TIMEOUT)
        } else if plan.prompt {
            SigningError(PROMPT_TIMEOUT)
        } else {
            e
        }
    })?;
    require(
        ok,
        if plan.token && plan.prompt {
            PROMPT_TOKEN_REFUSED
        } else if plan.token {
            TOKEN_REFUSED
        } else if plan.prompt {
            PROMPT_REFUSED
        } else {
            "OpenSSL rejected certificate, key, signature or trust policy"
        },
    )?;
    require(
        io(std::fs::metadata(work.bundle_path(signature)))?.len() <= native.limits.signature_bytes,
        "signature size limit exceeded",
    )
}
fn openpgp_sign(
    native: &mut Native<'_>,
    operator: &openpgp::Operator<'_>,
    card: bool,
    content: &Path,
    signature: &Path,
    clear: bool,
) -> Result<()> {
    operator
        .sign(native, content, signature, clear)
        .map_err(|e| {
            if card && e.0 == DEADLINE {
                SigningError(HARDWARE_TIMEOUT)
            } else {
                e
            }
        })?;
    require(
        io(std::fs::metadata(signature))?.len() <= native.limits.signature_bytes,
        "signature size limit exceeded",
    )
}
/// One plain line before each private-key operation on a token: what may be asked and for how long.
struct Prompts<'n> {
    notice: &'n dyn Fn(&str),
    done: usize,
    total: usize,
}
impl Prompts<'_> {
    fn before(&mut self, native: &Native<'_>, token: bool, typed: bool, kind: &str, what: &str) {
        if !token && !typed {
            return;
        }
        self.done += 1;
        // Both acts, in order, as the last line before the tool takes the terminal: after the PIN
        // the key only blinks, and nothing can be printed between the PIN and the touch.
        let ask = match (token, typed) {
            (true, true) => {
                "OpenSSL asks for a \"pass phrase\": type the token PIN (it is not shown); then touch the key when it blinks"
            }
            (true, false) if kind == KIND_OPENPGP => {
                "your GnuPG agent asks for the PIN; then touch the key when it blinks"
            }
            (true, false) => "the token takes its PIN from your file; touch the key when it blinks",
            _ => {
                "OpenSSL will now ask for the key passphrase on this terminal (typed characters are not shown)"
            }
        };
        (self.notice)(&format!(
            "signature {} of {} ({kind}, {what}): {ask}; waiting up to {} seconds for this one attempt",
            self.done,
            self.total,
            native
                .deadline
                .saturating_duration_since(Instant::now())
                .as_secs()
        ));
    }
}
fn open_operator<'s>(
    native: &mut Native<'_>,
    pgp: &'s OpenPgpSigner,
    production_file_key: bool,
    custody: &mut Vec<KeyCustody>,
    record: &mut SignerRecord,
) -> Result<(openpgp::Operator<'s>, bool)> {
    let operator = openpgp::Operator::open(native, pgp)?;
    let key = operator.key();
    require(
        key.caps.contains('s') && !["r", "e", "i", "d", "n"].contains(&key.validity.as_str()),
        "pinned OpenPGP key is not a usable signing key (revoked, expired, disabled or without signing capability)",
    )?;
    let card = match &key.held {
        openpgp::Held::Card(serial) => {
            record.openpgp_card_serial = Some(serial.clone());
            custody.push(KeyCustody{kind:KIND_OPENPGP.into(),held:"card".into(),application:openpgp::application(serial).into(),production_file_key_override:false,
                basis:"signer-side observation from the GnuPG secret key listing; a recipient cannot verify it and no attestation supports it".into()});
            true
        }
        openpgp::Held::File => {
            require(production_file_key, FILE_KEY_IN_PRODUCTION)?;
            custody.push(KeyCustody{kind:KIND_OPENPGP.into(),held:"file".into(),application:"none".into(),production_file_key_override:false,
                basis:"signer-side observation: GnuPG holds the secret key in a file in the named home".into()});
            false
        }
        _ => {
            return Err(SigningError(
                "GnuPG has only a stub or the public part of the pinned key; its secret key is not available",
            ));
        }
    };
    Ok((operator, card))
}
pub(super) fn sign(
    inputs: &[ArtifactInput<'_>],
    identity: &ReleaseIdentity<'_>,
    output: &Path,
    signer: &ReleaseSigner<'_>,
    limits: &Limits,
    cancel: &dyn Cancellation,
) -> Result<(SigningReceipt, SignerRecord)> {
    require(
        output.is_absolute(),
        "explicit absolute fresh output required",
    )?;
    require(
        !identity.test_only || signer.allow_test_only,
        "test signing requires explicit test-only opt-in",
    )?;
    let parent_path = output
        .parent()
        .ok_or(SigningError("output parent required"))?;
    let leaf = output
        .file_name()
        .ok_or(SigningError("fresh output directory name required"))?;
    let mut work = Work::new(directory(parent_path, true)?)?;
    match fs::statat(&work.parent, leaf, AtFlags::SYMLINK_NOFOLLOW) {
        Err(rustix::io::Errno::NOENT) => (),
        _ => return Err(SigningError("output must be fresh; no clobber permitted")),
    }
    let tools = (
        signer.cms.as_ref().map(|c| c.trust.openssl.as_path()),
        signer.openpgp.as_ref().map(|o| o.gpg.as_path()),
    );
    let mut native = Native::new(&work, tools.0, tools.1, limits, cancel, None)?;
    let mut custody = Vec::new();
    let mut record=SignerRecord{format:"critx-signer-record/1".into(),handling:"Private signer-side record with hardware identifiers. Keep it out of bundles, receipts and public channels.".into(),..Default::default()};
    let mut secrets = BTreeSet::new();
    // Everything that can refuse without a private key refuses here, before any PIN or touch is spent.
    let cms_plan = match &signer.cms {
        Some(cms) => Some(prepare_cms(
            &mut native,
            &work,
            cms,
            identity.test_only,
            &mut secrets,
            &mut custody,
            &mut record,
        )?),
        None => None,
    };
    let operator = match &signer.openpgp {
        Some(pgp) => Some(open_operator(
            &mut native,
            pgp,
            identity.test_only || signer.allow_file_held_key,
            &mut custody,
            &mut record,
        )?),
        None => None,
    };
    if let Some((operator, _)) = &operator {
        operator.export(&mut native, &work.path("openpgp-export.asc"))?;
    }
    for entry in &mut custody {
        entry.production_file_key_override = entry.held == "file" && !identity.test_only;
    }
    let per_kind = if signer.manifest_only {
        1
    } else {
        inputs.len() + 1
    };
    let clearsign: &[String] = signer
        .openpgp
        .as_ref()
        .map_or(&[], |o| o.clearsign.as_slice());
    let mut prompts = Prompts {
        notice: signer.notice,
        done: 0,
        total: cms_plan
            .as_ref()
            .map_or(0, |p| if p.token || p.prompt { per_kind } else { 0 })
            + operator.as_ref().map_or(
                0,
                |(_, card)| if *card { per_kind + clearsign.len() } else { 0 },
            ),
    };
    let legacy = cms_plan.is_some() && operator.is_none() && !signer.manifest_only;
    let mut artifacts = Vec::with_capacity(inputs.len());
    let mut sorted: Vec<_> = inputs.iter().collect();
    sorted.sort_by_key(|i| i.name);
    for input in sorted {
        native.tick()?;
        require(
            !secrets.contains(input.binding.digest()),
            "selected artifact is a private credential",
        )?;
        let mut output_file = create(&work.bundle, OsStr::new(input.name))?;
        for block in input.bytes.chunks(65536) {
            native.tick()?;
            io(output_file.write_all(block))?;
        }
        drop(output_file);
        let content = work.bundle_path(input.name);
        if !signer.manifest_only {
            if let Some(plan) = &cms_plan {
                prompts.before(&native, plan.token, plan.prompt, KIND_CMS, input.name);
                cms_sign(
                    &mut native,
                    &work,
                    plan,
                    input.name,
                    &format!("{}.p7s", input.name),
                )?;
            }
            if let Some((operator, card)) = &operator {
                prompts.before(&native, *card, false, KIND_OPENPGP, input.name);
                openpgp_sign(
                    &mut native,
                    operator,
                    *card,
                    &content,
                    &work.bundle_path(&format!("{}.asc", input.name)),
                    false,
                )?;
            }
        }
        if let Some((operator, card)) = operator
            .as_ref()
            .filter(|_| clearsign.iter().any(|c| c == input.name))
        {
            prompts.before(
                &native,
                *card,
                false,
                KIND_OPENPGP,
                &format!("clearsigned {}", input.name),
            );
            openpgp_sign(
                &mut native,
                operator,
                *card,
                &content,
                &work.bundle_path(&format!("{}.clearsigned.asc", input.name)),
                true,
            )?;
        }
        artifacts.push(ArtifactPin {
            name: input.name.into(),
            bytes: input.bytes.len() as u64,
            sha256: input.binding.digest().into(),
            signature: legacy.then(|| format!("{}.p7s", input.name)),
        });
    }
    let mut clearsigned = clearsign.to_vec();
    clearsigned.sort();
    let manifest = Manifest {
        format: if legacy { FORMAT_CMS } else { FORMAT_KINDS }.into(),
        product: identity.product.into(),
        version: identity.version.into(),
        test_only: identity.test_only,
        signer_sha256: signer
            .cms
            .as_ref()
            .filter(|_| legacy)
            .map(|c| c.trust.signer_sha256.clone()),
        source_bindings: identity.source_bindings.clone(),
        artifacts,
        policy: legacy.then(SignaturePolicy::default),
        signatures: (!legacy).then(|| Signatures {
            scope: if signer.manifest_only {
                "manifest"
            } else {
                "artifacts"
            }
            .into(),
            cms: cms_plan.as_ref().map(|_| SignaturePolicy::default()),
            openpgp: operator.as_ref().map(|_| OpenPgpSignatures {
                policy: OpenPgpPolicy::default(),
                clearsigned,
            }),
        }),
    };
    let mut encoded = serde_json::to_vec_pretty(&manifest)
        .map_err(|_| SigningError("cannot serialize signed manifest"))?;
    encoded.push(b'\n');
    require(
        encoded.len() as u64 <= limits.metadata_bytes,
        "manifest size limit exceeded",
    )?;
    write_new(&work.bundle, "manifest.json", &encoded)?;
    record.manifest_sha256 = regen_core::sha256(&encoded);
    if let Some(plan) = &cms_plan {
        prompts.before(&native, plan.token, plan.prompt, KIND_CMS, "manifest");
        cms_sign(&mut native, &work, plan, "manifest.json", "manifest.p7s")?;
    }
    if let Some((operator, card)) = &operator {
        prompts.before(&native, *card, false, KIND_OPENPGP, "manifest");
        openpgp_sign(
            &mut native,
            operator,
            *card,
            &work.bundle_path("manifest.json"),
            &work.bundle_path(openpgp::MANIFEST_SIGNATURE),
            false,
        )?;
    }
    // Self-verify the exact produced bundle before any publication, using the same policy.
    let verification = Work::new(directory(Path::new("/tmp"), true)?)?;
    let mut verifier = Native::new(
        &verification,
        tools.0,
        tools.1,
        limits,
        cancel,
        Some(native.deadline),
    )?;
    let mut result = {
        let trust = Trust {
            cms: signer.cms.as_ref().map(|c| &c.trust),
            openpgp: signer.openpgp.as_ref().map(|o| {
                (
                    KeySource::Captured(&work.dir, "openpgp-export.asc"),
                    o.fingerprint.as_str(),
                )
            }),
            allow_test_only: signer.allow_test_only,
            time: None,
        };
        authenticate(&mut verifier, &work.bundle, inputs, identity, &trust)?
    };
    result.key_custody = custody;
    native.tick()?;
    require(
        same(
            &io(work.parent.metadata())?,
            &io(directory(parent_path, true)?.metadata())?,
        ),
        "output parent changed during signing",
    )?;
    rx(fs::renameat_with(
        &work.dir,
        "bundle",
        &work.parent,
        leaf,
        RenameFlags::NOREPLACE,
    ))?;
    drop(native);
    work.published = true;
    // The bundle descriptor now belongs to the public output. Never clean its files on drop.
    let published = File::from(rx(fs::openat(
        &work.parent,
        leaf,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    ))?);
    let identity_ok = same(&io(published.metadata())?, &io(work.bundle.metadata())?)
        && same(
            &io(work.parent.metadata())?,
            &io(directory(parent_path, true)?.metadata())?,
        );
    require(
        identity_ok,
        "published output identity changed; preserve original operation for inspection",
    )?;
    Ok((result, record))
}
pub(super) fn write_private(target: &Path, record: &SignerRecord) -> Result<()> {
    require(
        target.is_absolute(),
        "explicit absolute fresh signer record path required",
    )?;
    let parent = directory(
        target
            .parent()
            .ok_or(SigningError("signer record parent required"))?,
        false,
    )?;
    let mut encoded = serde_json::to_vec_pretty(record)
        .map_err(|_| SigningError("cannot serialize signer record"))?;
    encoded.push(b'\n');
    let mut file = create(
        &parent,
        target
            .file_name()
            .ok_or(SigningError("signer record name required"))?,
    )
    .map_err(|_| SigningError("signer record must be a fresh file; nothing is overwritten"))?;
    io(file.write_all(&encoded))
}
fn say(lines: &mut Vec<PreflightLine>, kind: &str, check: &str, status: &str, detail: String) {
    lines.push(PreflightLine {
        kind: kind.into(),
        check: check.into(),
        status: status.into(),
        detail,
    });
}
/// `prompting`: whether each operation asks the operator (`None` when the token does not say).
fn operations(
    lines: &mut Vec<PreflightLine>,
    kind: &str,
    manifest_only: bool,
    artifacts: usize,
    clearsigned: usize,
    prompting: Option<bool>,
) {
    let count = 1 + if manifest_only { 0 } else { artifacts } + clearsigned;
    let exact = manifest_only || artifacts > 0;
    let repeated = !manifest_only && count > 1 && prompting != Some(false);
    say(
        lines,
        kind,
        "private-key operations",
        if exact && !repeated {
            "ok"
        } else {
            "attention"
        },
        format!(
            "{count} with this key: the manifest{}{}{}{}",
            if manifest_only {
                String::new()
            } else {
                format!(", {artifacts} artifact signature(s)")
            },
            if clearsigned > 0 {
                format!(", {clearsigned} clearsigned companion(s)")
            } else {
                String::new()
            },
            match (repeated, prompting) {
                (true, Some(true)) => format!(
                    ". This token asks at every signature: {count} prompts. --signature-scope manifest signs once and still binds every artifact by digest"
                ),
                (true, _) => format!(
                    ". A token that asks at every signature would prompt {count} times; --signature-scope manifest signs once and still binds every artifact by digest"
                ),
                _ => String::new(),
            },
            if exact {
                ""
            } else {
                "; no artifact was named, so name every --artifact for the exact number"
            }
        ),
    );
}
fn file_key_gate(lines: &mut Vec<PreflightLine>, kind: &str, test_only: bool, allowed: bool) {
    match (test_only,allowed) {
        (true,_)=>say(lines,kind,"production rule","ok","test-only intent accepts a file-held key".into()),
        (false,true)=>say(lines,kind,"production rule","attention","a file-held key is allowed by the explicit override, which the receipt records".into()),
        (false,false)=>say(lines,kind,"production rule","refused","production signing would refuse this file-held key; a token-held key or the recorded override is required".into()),
    }
}
fn preflight_openpgp(
    native: &mut Native<'_>,
    signer: &ReleaseSigner<'_>,
    pgp: &OpenPgpSigner,
    test_only: bool,
    show_serial: bool,
    artifacts: usize,
    lines: &mut Vec<PreflightLine>,
) -> Result<()> {
    say(
        lines,
        KIND_OPENPGP,
        "tool",
        "ok",
        format!("{}, selected explicitly", native.versions.1),
    );
    let operator = match openpgp::Operator::open(native, pgp) {
        Ok(operator) => operator,
        Err(error) => {
            say(lines, KIND_OPENPGP, "key", "refused", error.to_string());
            return Ok(());
        }
    };
    let key = operator.key().clone();
    let mut prompting = Some(false);
    say(
        lines,
        KIND_OPENPGP,
        "key",
        "ok",
        format!(
            "the pinned fingerprint {} is present as {}",
            key.fpr,
            if key.primary {
                "the primary key".to_owned()
            } else {
                format!("a subkey of {}", operator.keys[0].fpr)
            }
        ),
    );
    let usable =
        key.caps.contains('s') && !["r", "e", "i", "d", "n"].contains(&key.validity.as_str());
    say(
        lines,
        KIND_OPENPGP,
        "signing use",
        if usable { "ok" } else { "refused" },
        format!(
            "{}; {}",
            if usable {
                "the key can sign and is neither revoked nor expired"
            } else {
                "the key cannot sign now: it is revoked, expired, disabled or has no signing capability"
            },
            key.expires
                .map_or("it has no expiry".to_owned(), |e| format!(
                    "it expires at Unix time {e}"
                ))
        ),
    );
    match &key.held {
        openpgp::Held::Card(serial)=> {
            say(lines,KIND_OPENPGP,"custody","ok",format!("the key is held on a card (application {}){}; this is GnuPG's local listing, not an attestation",openpgp::application(serial),
                if show_serial {format!(", serial {serial}")}else{String::new()}));
            prompting=None;
            match operator.card(native)? {
                None=>say(lines,KIND_OPENPGP,"card","not_reported","GnuPG could not read a card now (token absent, or held by another program); PIN retry counters are unavailable".into()),
                Some(card)=> {
                    match card.pin_retries {
                        Some([user,reset,admin])=>say(lines,KIND_OPENPGP,"PIN retries",match user {0=>"refused",1=>"attention",_=>"ok"},
                            format!("user PIN {user}, reset code {reset}, admin PIN {admin} attempts left; never retry a PIN blindly")),
                        None=>say(lines,KIND_OPENPGP,"PIN retries","not_reported","GnuPG reported no retry counters for the inserted card".into()),
                    }
                    let slot=card.signature_fpr.as_deref()==Some(key.fpr.as_str());
                    say(lines,KIND_OPENPGP,"inserted card",if slot {"ok"}else{"attention"},if slot {"its signature slot holds the pinned key".to_owned()}
                        else{"its signature slot does not report the pinned key; insert the token that holds it".to_owned()});
                    say(lines,KIND_OPENPGP,"prompts",if card.pin_every_signature.is_some() && card.touch.is_some() {"ok"}else{"not_reported"},format!("PIN: {}; touch: {}",
                        match card.pin_every_signature {Some(true)=>"asked at every signature",Some(false)=>"asked once per session",None=>"policy not reported"},
                        match card.touch {Some(0)=>"not required",Some(_)=>"required for each signature",None=>"policy not reported"}));
                    if card.pin_every_signature==Some(true) || card.touch.is_some_and(|t|t!=0) { prompting=Some(true); }
                    else if card.pin_every_signature==Some(false) && card.touch==Some(0) { prompting=Some(false); }
                    if let Some(serial)=card.serial.filter(|_|show_serial) { say(lines,KIND_OPENPGP,"inserted card serial","ok",serial); }
                },
            }
        },
        openpgp::Held::File=> {
            say(lines,KIND_OPENPGP,"custody","ok","the secret key is held in a file in the named GnuPG home".into());
            file_key_gate(lines,KIND_OPENPGP,test_only,signer.allow_file_held_key);
        },
        _=>say(lines,KIND_OPENPGP,"custody","refused","GnuPG has only a stub or the public part of the pinned key; its secret key is not available".into()),
    }
    operations(
        lines,
        KIND_OPENPGP,
        signer.manifest_only,
        artifacts,
        pgp.clearsign.len(),
        prompting,
    );
    Ok(())
}
fn preflight_cms(
    native: &mut Native<'_>,
    signer: &ReleaseSigner<'_>,
    cms: &CmsSigner,
    test_only: bool,
    show_serial: bool,
    artifacts: usize,
    lines: &mut Vec<PreflightLine>,
) -> Result<()> {
    let work = native.work;
    say(
        lines,
        KIND_CMS,
        "tool",
        "ok",
        format!("{}, selected explicitly", native.versions.0),
    );
    let certificate = work.path("signer.pem");
    let canonical = capture_into(
        &cms.certificate,
        &work.dir,
        "certificate-input.pem",
        native.limits.metadata_bytes,
        false,
        native,
    )
    .and_then(|_| {
        native.run(
            &strings(&[
                "x509",
                "-in",
                path(&work.path("certificate-input.pem"))?,
                "-out",
                path(&certificate)?,
            ]),
            None,
        )
    })
    .and_then(|_| native.fingerprint(&certificate));
    let fingerprint = match canonical {
        Ok(fingerprint) => fingerprint,
        Err(error) => {
            say(lines, KIND_CMS, "certificate", "refused", error.to_string());
            return Ok(());
        }
    };
    let pinned = fingerprint == cms.trust.signer_sha256;
    say(
        lines,
        KIND_CMS,
        "certificate",
        if pinned { "ok" } else { "refused" },
        format!(
            "certificate SHA-256 {fingerprint} {} the pin",
            if pinned { "matches" } else { "differs from" }
        ),
    );
    let (_, dates) = native.exec(
        false,
        &strings(&[
            "x509",
            "-in",
            path(&certificate)?,
            "-noout",
            "-startdate",
            "-enddate",
        ]),
        &[],
        None,
    )?;
    let (current, _) = native.exec(
        false,
        &strings(&[
            "x509",
            "-in",
            path(&certificate)?,
            "-noout",
            "-checkend",
            "0",
        ]),
        &[],
        None,
    )?;
    say(
        lines,
        KIND_CMS,
        "validity",
        if current { "ok" } else { "refused" },
        format!(
            "{}{}",
            String::from_utf8_lossy(&dates).trim().replace('\n', "; "),
            if current {
                ""
            } else {
                "; the certificate is not valid now"
            }
        ),
    );
    if let Some(chain) = &cms.chain {
        capture_into(
            chain,
            &work.dir,
            "chain.pem",
            native.limits.metadata_bytes,
            false,
            native,
        )?;
    }
    let chain = cms.chain.as_ref().map(|_| work.path("chain.pem"));
    match trust_capture(native,&cms.trust).and_then(|(_,crls)|Ok((native.chain_ok(&certificate,&work.path("roots.pem"),chain.as_deref(),!crls.is_empty())?,crls.len()))) {
        Ok((true,crls))=>say(lines,KIND_CMS,"chain","ok",format!("the certificate verifies against the supplied roots for code signing{}",if crls>0 {", with the supplied CRLs"}else{"; revocation was not checked"})),
        Ok((false,_))=>say(lines,KIND_CMS,"chain","refused","the certificate does not verify against the supplied roots, chain, CRLs and code-signing purpose".into()),
        Err(error)=>say(lines,KIND_CMS,"chain","refused",error.to_string()),
    }
    let owner_only = |file: &Path| open_input(file, native.limits.metadata_bytes, true).is_ok();
    match &cms.key {
        CmsKey::File(key) => {
            let present = owner_only(key);
            say(
                lines,
                KIND_CMS,
                "custody",
                if present { "ok" } else { "refused" },
                if present {
                    "the private key is an owner-only file; it was not read"
                } else {
                    "the private key file is missing or not owner-only"
                }
                .into(),
            );
            file_key_gate(lines, KIND_CMS, test_only, signer.allow_file_held_key);
        }
        CmsKey::Pkcs11 {
            uri,
            provider_path,
            provider_name,
            pkcs11_module,
        } => {
            let pin = cms.password_file.as_deref().is_some_and(owner_only);
            match pkcs11_uri_refusal(uri).map_or_else(
                || {
                    token_plan(
                        uri,
                        provider_path,
                        provider_name,
                        pkcs11_module,
                        false,
                        cms.prompt,
                    )
                },
                |reason| Err(SigningError(reason)),
            ) {
                Ok(plan) => {
                    say(
                        lines,
                        KIND_CMS,
                        "custody",
                        "ok",
                        format!(
                            "the key is named by a PKCS#11 URI; provider {provider_name} and the PKCS#11 module were found at the explicit paths{}",
                            if show_serial {
                                format!("; URI {uri}")
                            } else {
                                String::new()
                            }
                        ),
                    );
                    let loaded = provider_loads(native, &plan)?;
                    say(lines,KIND_CMS,"provider",if loaded {"ok"}else{"refused"},if loaded {"OpenSSL loaded the provider from the explicit directory with an empty configuration"}
                        else{"OpenSSL could not load the provider from the explicit directory and name"}.into());
                    if loaded {
                        match token_key_present(native,&plan,&certificate) {
                            Ok(())=>say(lines,KIND_CMS,"token key","ok","read without login: the token holds the key this URI names, and it is the key in the certificate".into()),
                            Err(error)=>say(lines,KIND_CMS,"token key","refused",error.to_string()),
                        }
                    }
                }
                Err(error) => say(lines, KIND_CMS, "custody", "refused", error.to_string()),
            }
            match (cms.prompt,cms.password_file.is_some()) {
                (true,true)=>say(lines,KIND_CMS,"PIN source","refused","choose the interactive PIN prompt or the password file, not both".into()),
                (true,false)=> {
                    let terminal=controlling_terminal().is_ok();
                    say(lines,KIND_CMS,"PIN source",if terminal {"ok"}else{"refused"},if terminal {"you type the PIN at OpenSSL's prompt on this terminal; it is not shown, stored or passed through ReGen"}else{NO_TERMINAL}.into());
                },
                _=>say(lines,KIND_CMS,"PIN source",if pin {"ok"}else{"refused"},if pin {"the PIN file is owner-only; it was not read"}
                    else{"PKCS#11 signing needs the token PIN: the interactive prompt, or an explicit owner-only password file"}.into()),
            }
            say(lines,KIND_CMS,"PIN retries","not_reported","OpenSSL reports no PIN retry counter. Read it with the token's own tool before signing, and never retry a PIN blindly".into());
        }
    }
    operations(
        lines,
        KIND_CMS,
        signer.manifest_only,
        artifacts,
        0,
        if matches!(cms.key, CmsKey::Pkcs11 { .. }) {
            None
        } else {
            Some(cms.prompt)
        },
    );
    Ok(())
}
pub(super) fn preflight(
    signer: &ReleaseSigner<'_>,
    test_only: bool,
    show_serial: bool,
    artifacts: usize,
    limits: &Limits,
    cancel: &dyn Cancellation,
) -> Result<PreflightReport> {
    let work = Work::new(directory(Path::new("/tmp"), true)?)?;
    let mut native = Native::new(
        &work,
        signer.cms.as_ref().map(|c| c.trust.openssl.as_path()),
        signer.openpgp.as_ref().map(|o| o.gpg.as_path()),
        limits,
        cancel,
        None,
    )?;
    let mut lines = Vec::new();
    if let Some(pgp) = &signer.openpgp {
        preflight_openpgp(
            &mut native,
            signer,
            pgp,
            test_only,
            show_serial,
            artifacts,
            &mut lines,
        )?;
    }
    if let Some(cms) = &signer.cms {
        preflight_cms(
            &mut native,
            signer,
            cms,
            test_only,
            show_serial,
            artifacts,
            &mut lines,
        )?;
    }
    let ready = lines.iter().all(|line| line.status != "refused");
    let mut next:Vec<String>=lines.iter().filter_map(|line|Some(match (line.check.as_str(),line.status.as_str()) {
        ("key","refused")=>"Check --gnupg-home and --openpgp-fingerprint against `gpg --homedir HOME --list-secret-keys --with-colons`; for a key on a token, insert it and run `gpg --card-status` once so GnuPG knows the card.",
        ("signing use","refused")=>"This key cannot sign now: extend its expiry or use the right key; a revoked key stays refused.",
        ("custody","refused")=>"Make the private key reachable: insert the token, or correct the key file, provider directory, provider name or PKCS#11 module path.",
        ("production rule","refused")=>"Use a token-held key, or add --allow-file-held-key so the receipt records the override, or use --intent test-only.",
        ("PIN retries","refused")=>"The user PIN is blocked. Do not sign: unblock it with the token's own tool first.",
        ("PIN retries","attention")=>"One PIN attempt is left: be certain of the PIN before you sign.",
        ("PIN retries","not_reported")|("card","not_reported")=>"Read the PIN retry counter with the token's own tool before signing; never retry a PIN blindly.",
        ("inserted card","attention")=>"Insert the token whose signature slot holds the pinned key.",
        ("certificate","refused")=>"Pin the certificate you sign with: `openssl x509 -in CERT -outform DER | sha256sum` gives --signer-sha256.",
        ("validity","refused")|("chain","refused")=>"Use a certificate that is valid now and chains to --trust-roots (intermediates in --chain, current CRLs in --crl).",
        ("token key","refused")=>"List what the module exposes (you run: pkcs11-tool --module MODULE --list-objects), select the key by id=, and with OpenSC use PIV slot 9a, 9c, 9d or 9e; retired slots need the card's Key History object or Yubico's ykcs11.",
        ("provider","refused")=>"Check --pkcs11-provider-path holds NAME.so for --pkcs11-provider-name and that the provider package is installed.",
        ("PIN source","refused")=>"Run in a terminal with --pin-prompt, or name an owner-only --password-file; never both.",
        ("private-key operations","attention")=>"Add --signature-scope manifest to sign once, and name every --artifact so the count is exact.",
        _=>return None,
    }.to_owned())).collect();
    next.dedup();
    next.push(if ready {format!("Run the same command without --preflight, adding --product, --version, --source-binding and --output ABS_NEW_DIR. ReGen prints one line before each private-key operation and waits up to {} seconds in total (--timeout-seconds).",limits.operation_timeout.as_secs())}
        else{"Fix every [refused] line, then run this preflight again. Nothing was signed.".to_owned()});
    Ok(PreflightReport { ready, lines, next })
}

// Recursive duplicate detection happens only after cryptographic authentication.
fn parse_manifest(bytes: &[u8]) -> Result<Manifest> {
    struct Unique(serde_json::Value);
    impl<'de> Deserialize<'de> for Unique {
        fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
            struct V;
            impl<'de> serde::de::Visitor<'de> for V {
                type Value = Unique;
                fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                    f.write_str("JSON without duplicate keys")
                }
                fn visit_map<A: serde::de::MapAccess<'de>>(
                    self,
                    mut a: A,
                ) -> std::result::Result<Unique, A::Error> {
                    let mut map = serde_json::Map::new();
                    while let Some((k, v)) = a.next_entry::<String, Unique>()? {
                        if map.insert(k, v.0).is_some() {
                            return Err(serde::de::Error::custom("duplicate key"));
                        }
                    }
                    Ok(Unique(map.into()))
                }
                fn visit_seq<A: serde::de::SeqAccess<'de>>(
                    self,
                    mut a: A,
                ) -> std::result::Result<Unique, A::Error> {
                    let mut values = Vec::new();
                    while let Some(v) = a.next_element::<Unique>()? {
                        values.push(v.0);
                    }
                    Ok(Unique(values.into()))
                }
                fn visit_bool<E: serde::de::Error>(
                    self,
                    v: bool,
                ) -> std::result::Result<Unique, E> {
                    Ok(Unique(v.into()))
                }
                fn visit_u64<E: serde::de::Error>(self, v: u64) -> std::result::Result<Unique, E> {
                    Ok(Unique(v.into()))
                }
                fn visit_i64<E: serde::de::Error>(self, v: i64) -> std::result::Result<Unique, E> {
                    Ok(Unique(v.into()))
                }
                fn visit_f64<E: serde::de::Error>(self, v: f64) -> std::result::Result<Unique, E> {
                    Ok(Unique(
                        serde_json::Number::from_f64(v)
                            .ok_or_else(|| E::custom("nonfinite"))?
                            .into(),
                    ))
                }
                fn visit_str<E: serde::de::Error>(self, v: &str) -> std::result::Result<Unique, E> {
                    Ok(Unique(v.into()))
                }
                fn visit_unit<E: serde::de::Error>(self) -> std::result::Result<Unique, E> {
                    Ok(Unique(serde_json::Value::Null))
                }
            }
            d.deserialize_any(V)
        }
    }
    let unique: Unique = serde_json::from_slice(bytes)
        .map_err(|_| SigningError("invalid signed manifest JSON or duplicate key"))?;
    // An absent optional field and an explicit null are different documents; only absence is admitted.
    fn null_free(value: &serde_json::Value) -> bool {
        match value {
            serde_json::Value::Null => false,
            serde_json::Value::Array(items) => items.iter().all(null_free),
            serde_json::Value::Object(map) => map.values().all(null_free),
            _ => true,
        }
    }
    require(
        null_free(&unique.0),
        "signed manifest has missing, unknown or invalid fields",
    )?;
    serde_json::from_value(unique.0)
        .map_err(|_| SigningError("signed manifest has missing, unknown or invalid fields"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hash_only_recapture_preserves_byte_pins_and_rejects_replacement() {
        use std::cell::Cell;
        struct ReplaceOnSecondRead {
            source: PathBuf,
            replacement: PathBuf,
            calls: Cell<usize>,
        }
        impl Cancellation for ReplaceOnSecondRead {
            fn is_cancelled(&self) -> bool {
                let calls = self.calls.get() + 1;
                self.calls.set(calls);
                if calls == 2 {
                    std::fs::rename(&self.replacement, &self.source).unwrap();
                }
                false
            }
        }
        let work = Work::new(directory(Path::new("/tmp"), true).unwrap()).unwrap();
        write_new(&work.bundle, "input", b"original").unwrap();
        let limits = Limits::default();
        let native = Native {
            executable: None,
            gpg: None,
            versions: Default::default(),
            work: &work,
            limits: &limits,
            cancel: &regen_core::NeverCancel,
            deadline: Instant::now() + limits.operation_timeout,
            counter: 0,
        };
        let copied =
            capture_between(&work.bundle, "input", Some((&work.dir, "copy")), 8, &native).unwrap();
        let before = inventory(&work.bundle).unwrap();
        assert_eq!(
            capture_between(&work.bundle, "input", None, 8, &native).unwrap(),
            copied
        );
        assert_eq!(inventory(&work.bundle).unwrap(), before);
        assert!(capture_between(&work.bundle, "input", None, 7, &native).is_err());
        write_new(&work.bundle, "replacement", b"original").unwrap();
        let replacement = ReplaceOnSecondRead {
            source: work.bundle_path("input"),
            replacement: work.bundle_path("replacement"),
            calls: Cell::new(0),
        };
        let native = Native {
            cancel: &replacement,
            ..native
        };
        assert!(
            capture_between(&work.bundle, "input", None, 8, &native)
                .unwrap_err()
                .to_string()
                .contains("changed")
        );
    }
    #[test]
    fn token_arguments_and_counterparts_are_exact() {
        assert_eq!(
            counterpart("pkcs11:id=%02;type=private", "public"),
            "pkcs11:id=%02;type=public"
        );
        assert_eq!(
            counterpart("pkcs11:token=Release;TYPE=private;id=%02", "cert"),
            "pkcs11:token=Release;id=%02;type=cert"
        );
        assert_eq!(
            counterpart("pkcs11:object=Signing%20key", "public"),
            "pkcs11:object=Signing%20key;type=public"
        );
        assert_eq!(
            counterpart("pkcs11:id=%02;type=private?x-flag=1", "cert"),
            "pkcs11:id=%02;type=cert?x-flag=1"
        );
        let listing = "0: Public key\n-----BEGIN PUBLIC KEY-----\nQUJD\nREVG\n-----END PUBLIC KEY-----\nTotal found: 1\n";
        assert_eq!(pem_blocks(listing, "PUBLIC KEY"), ["QUJDREVG"]);
        assert!(
            pem_blocks(listing, "CERTIFICATE").is_empty()
                && pem_blocks("Total found: 0\n", "PUBLIC KEY").is_empty()
        );
        assert_eq!(
            pem_blocks(&format!("{listing}{listing}"), "PUBLIC KEY").len(),
            2
        );
        let plan = |prompt: bool| CmsPlan {
            key: strings(&[
                "-provider-path",
                "/proc/1/fd/3",
                "-provider",
                "pkcs11",
                "-provider",
                "default",
                "-inkey",
                "pkcs11:id=%02;type=private",
            ]),
            env: Vec::new(),
            token: true,
            prompt,
            chain: false,
            name: "pkcs11".into(),
            uri: "pkcs11:id=%02;type=private".into(),
            _held: Vec::new(),
        };
        let typed =
            sign_arguments(&plan(true), "content", "signer.pem", "chain.pem", "out.p7s").join(" ");
        assert!(
            typed.contains("-provider default -inkey pkcs11:id=%02;type=private -outform")
                && !typed.contains("-passin")
                && !typed.contains("-provparam"),
            "{typed}"
        );
        let filed = sign_arguments(
            &plan(false),
            "content",
            "signer.pem",
            "chain.pem",
            "out.p7s",
        )
        .join(" ");
        assert!(
            filed.contains(
                "-provider default -inkey pkcs11:id=%02;type=private -passin stdin -outform"
            ) && !filed.contains("-provparam"),
            "{filed}"
        );
        let file_key = CmsPlan {
            key: strings(&["-inkey", "/work/key.pem"]),
            env: Vec::new(),
            token: false,
            prompt: true,
            chain: true,
            name: String::new(),
            uri: String::new(),
            _held: Vec::new(),
        };
        assert_eq!(
            sign_arguments(&file_key, "c", "s", "chain.pem", "o").join(" "),
            "cms -sign -binary -md sha256 -cades -no_signing_time -in c -signer s -inkey /work/key.pem -certfile chain.pem -outform DER -out o"
        );
    }
    #[test]
    fn manifest_parser_refuses_duplicate_nested_keys_unknown_fields_and_noninteger_lengths() {
        let manifest = Manifest {
            format: "critx-signed-release/1".into(),
            product: "test".into(),
            version: "2.0.0".into(),
            test_only: true,
            signer_sha256: Some("a".repeat(64)),
            source_bindings: BTreeMap::from([("source".into(), "b".repeat(64))]),
            artifacts: vec![ArtifactPin {
                name: "report".into(),
                bytes: 1,
                sha256: "c".repeat(64),
                signature: Some("report.p7s".into()),
            }],
            policy: Some(SignaturePolicy::default()),
            signatures: None,
        };
        let encoded = serde_json::to_string(&manifest).unwrap();
        assert_eq!(parse_manifest(encoded.as_bytes()).unwrap(), manifest);
        let duplicate = encoded.replacen(
            "\"source_bindings\":{",
            "\"source_bindings\":{\"source\":\"duplicate\",",
            1,
        );
        assert!(parse_manifest(duplicate.as_bytes()).is_err());
        let unknown = encoded.replacen("\"policy\":{", "\"policy\":{\"untrusted\":true,", 1);
        assert!(parse_manifest(unknown.as_bytes()).is_err());
        let fraction = encoded.replace("\"bytes\":1", "\"bytes\":1.0");
        assert!(parse_manifest(fraction.as_bytes()).is_err());
        // The original format keeps its exact field set and order; the kinds format is a separate closed shape.
        assert!(encoded.starts_with("{\"format\":\"critx-signed-release/1\",\"product\":\"test\",\"version\":\"2.0.0\",\"test_only\":true,\"signer_sha256\":"));
        assert!(
            !encoded.contains("signatures")
                && declared(&manifest, Some(&"a".repeat(64))).unwrap() == (true, None, true)
        );
        assert!(
            declared(&manifest, Some(&"0".repeat(64))).is_err()
                && declared(&manifest, None).is_err()
        );
        assert!(
            parse_manifest(
                encoded
                    .replacen("\"policy\":{", "\"signatures\":null,\"policy\":{", 1)
                    .as_bytes()
            )
            .is_err(),
            "null is not absence"
        );
        let mut kinds = manifest.clone();
        kinds.format = FORMAT_KINDS.into();
        kinds.signer_sha256 = None;
        kinds.policy = None;
        kinds.artifacts[0].signature = None;
        kinds.signatures = Some(Signatures {
            scope: "manifest".into(),
            cms: None,
            openpgp: Some(OpenPgpSignatures {
                policy: OpenPgpPolicy::default(),
                clearsigned: vec!["report".into()],
            }),
        });
        assert_eq!(
            parse_manifest(serde_json::to_string(&kinds).unwrap().as_bytes()).unwrap(),
            kinds
        );
        assert_eq!(
            declared(&kinds, None).unwrap(),
            (false, Some(vec!["report".to_owned()]), false)
        );
        for change in [
            |m: &mut Manifest| m.signatures.as_mut().unwrap().scope = "everything".into(),
            |m: &mut Manifest| m.signatures.as_mut().unwrap().openpgp = None,
            |m: &mut Manifest| {
                m.signatures
                    .as_mut()
                    .unwrap()
                    .openpgp
                    .as_mut()
                    .unwrap()
                    .clearsigned = vec!["absent".into()]
            },
            |m: &mut Manifest| {
                m.signatures
                    .as_mut()
                    .unwrap()
                    .openpgp
                    .as_mut()
                    .unwrap()
                    .policy
                    .digest = "sha1".into()
            },
            |m: &mut Manifest| m.signer_sha256 = Some("a".repeat(64)),
            |m: &mut Manifest| m.format = "critx-signed-release/1".into(),
            |m: &mut Manifest| m.artifacts[0].signature = Some("report.p7s".into()),
        ] as [fn(&mut Manifest); 7]
        {
            let mut changed = kinds.clone();
            change(&mut changed);
            assert!(declared(&changed, None).is_err());
        }
    }
}
