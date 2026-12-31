//! Git release activities: project a source's history into an independent object store, scan
//! what it makes reachable, and push, tag, replace or delete refs at a bound host.
//!
//! Every transport is a program bound by path and SHA-256 in the operator's binding; the adapter
//! builds every argument and clears the environment of variables that could redirect it. Nothing
//! from a release checkout chooses a program, an argument or a destination.
use super::{Adapter, Moment, NativeActivities, Parameters, Readback, Sent, git::Params};
use critx_state::release::{Claim, Observation, Outcome, RoundCapture};
use critx_wire::{Bytes, Digest, Key, canonical_json_bytes};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
    fs::{self, File},
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
    sync::{Arc, Mutex},
};

/// The format of the operator's transport binding.
pub const BINDING_FORMAT: &str = "critx.release-transports/1";
/// The format of a git write's sealed update record.
pub const UPDATE_FORMAT: &str = "critx.git-update/1";
/// The format of an operator-bound scan list.
pub const SCAN_LIST_FORMAT: &str = "critx.scan-list/1";
/// Variables a transport inherits from the controller; every other variable is cleared.
const INHERITED: &[&str] = &[
    "HOME",
    "PATH",
    "TMPDIR",
    "SSH_AUTH_SOCK",
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "XDG_STATE_HOME",
    "XDG_CACHE_HOME",
    "GH_CONFIG_DIR",
    "GH_TOKEN",
];
/// The most output read from one transport call that is kept in memory.
const MAX_OUTPUT: u64 = 64 * 1024 * 1024;

/// A program bound by absolute path and the SHA-256 of its bytes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Program {
    pub path: PathBuf,
    /// 64 lowercase hexadecimal digits.
    pub sha256: String,
}

/// A destination service: the host name the provider's API uses, the repository there, and the
/// address `git` reaches it at.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Host {
    pub host: String,
    /// `owner/name`.
    pub repository: String,
    /// A URL or local path given to `git` as the remote.
    pub git: String,
}

/// Author and committer of a parentless root, fixed so that the projection is reproducible.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Identity {
    pub name: String,
    pub email: String,
    /// A date `git` accepts, for example `2026-12-01T00:00:00Z`.
    pub date: String,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    /// One parentless commit with the pinned commit's tree.
    Root,
    /// Every commit reachable from the pinned commit, rewritten with an old-to-new map.
    Replace,
    /// The reviewed commit itself, including its already delivered parents.
    Forward,
}

/// How a source's history is projected for publication.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Projection {
    pub mode: Mode,
    /// The projected ref, for example `refs/heads/main`.
    #[serde(rename = "ref")]
    pub reference: String,
    /// Paths removed from every projected tree.
    #[serde(default)]
    pub remove: Vec<String>,
    /// Required for `root`.
    #[serde(default)]
    pub identity: Option<Identity>,
}

/// A file bound by path and digest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Listed {
    pub path: PathBuf,
    pub sha256: String,
}

/// What the operator binds for one declared source.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceBinding {
    /// The stable service that reads of this source address (`ci.observe`).
    #[serde(default)]
    pub service: Option<String>,
    /// The operator's local repository of the source, read and never written.
    #[serde(default)]
    pub repository: Option<PathBuf>,
    #[serde(default)]
    pub projection: Option<Projection>,
    /// The trusted scan list, outside the candidate's code.
    #[serde(default)]
    pub scan: Option<Listed>,
}

/// The operator's transport binding: closed JSON in the private enrollment directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Binding {
    pub format: String,
    /// `git` and `gh`.
    pub programs: BTreeMap<String, Program>,
    /// By stable service identity, as the round's targets name it.
    pub hosts: BTreeMap<String, Host>,
    pub sources: BTreeMap<String, SourceBinding>,
    /// Scratch object stores and staging; discarding it changes no original.
    pub scratch: PathBuf,
    /// Evidence bodies, stored under their SHA-256.
    pub evidence: PathBuf,
}

/// Reads the exact bytes of a frozen input of the round (`step` is `None`, for example its pins)
/// or of a sealed member of one step, by its reference. The adapter checks the length and digest
/// of what it returns.
pub trait Custody: Send + Sync + std::fmt::Debug {
    /// # Errors
    /// The bytes are not available.
    fn read(
        &self,
        round: &RoundCapture,
        step: Option<&str>,
        reference: &Bytes,
    ) -> Result<Vec<u8>, String>;
}

/// Custody in a directory whose files are named by their SHA-256.
#[derive(Debug)]
pub struct Directory(pub PathBuf);
impl Custody for Directory {
    fn read(
        &self,
        _: &RoundCapture,
        _: Option<&str>,
        reference: &Bytes,
    ) -> Result<Vec<u8>, String> {
        fs::read(self.0.join(reference.sha256.as_str())).map_err(|e| {
            format!(
                "{e}; restore {} ({}) in custody",
                reference.key.as_str(),
                reference.sha256.as_str()
            )
        })
    }
}

/// What the adapters of one controller share: the binding and the custody reader.
#[derive(Debug)]
pub struct Environment {
    pub binding: Binding,
    pub custody: Arc<dyn Custody>,
}

/// One finished transport call.
#[derive(Debug)]
pub struct Output {
    pub status: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}
impl Output {
    #[must_use]
    pub fn success(&self) -> bool {
        self.status == Some(0)
    }
    #[must_use]
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }
    fn failure(&self, what: &str) -> String {
        format!(
            "{what} failed ({}): {}",
            self.status
                .map_or_else(|| "no exit status".to_owned(), |s| format!("exit {s}")),
            String::from_utf8_lossy(&self.stderr).trim()
        )
    }
}

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}
fn sha256_file(path: &Path) -> Result<String, String> {
    let file = File::open(path).map_err(|e| format!("{e}: {}", path.display()))?;
    Ok(hex(&Digest::from_reader(file).map_err(err)?).to_owned())
}
/// The 64 hexadecimal digits of a digest.
#[must_use]
pub fn hex(digest: &Digest) -> &str {
    digest.as_str().trim_start_matches("sha256:")
}
/// Lowercase hexadecimal digits of bytes.
fn hex_bytes(bytes: &[u8]) -> String {
    bytes
        .iter()
        .flat_map(|b| [b >> 4, b & 15])
        .filter_map(|n| char::from_digit(u32::from(n), 16))
        .collect()
}
fn oid(value: &str) -> bool {
    matches!(value.len(), 40 | 64)
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

impl Program {
    /// Check that the bound file still has the bound digest.
    /// # Errors
    /// The program is missing or its bytes differ from the binding.
    pub fn check(&self, name: &str) -> Result<(), String> {
        let found = sha256_file(&self.path)
            .map_err(|e| format!("the bound {name} transport cannot be read: {e}"))?;
        if found != self.sha256 {
            return Err(format!(
                "the {name} transport at {} has SHA-256 {found}, the binding names {}; restore the bound program or bind this one",
                self.path.display(),
                self.sha256
            ));
        }
        Ok(())
    }
    /// The program with a cleared environment, started in `cwd`. A transport never runs in the
    /// controller's working directory, so a checkout there cannot lend it its configuration.
    fn command(
        &self,
        name: &str,
        cwd: &Path,
        args: &[OsString],
        env: &[(&str, OsString)],
    ) -> Result<Command, String> {
        self.check(name)?;
        let mut command = Command::new(&self.path);
        command.env_clear().current_dir(cwd);
        for key in INHERITED {
            if let Some(value) = std::env::var_os(key) {
                command.env(key, value);
            }
        }
        command
            .env("LC_ALL", "C")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GH_PROMPT_DISABLED", "1")
            .env("GH_NO_UPDATE_NOTIFIER", "1")
            .env("NO_COLOR", "1")
            .args(args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for (key, value) in env {
            command.env(key, value);
        }
        Ok(command)
    }
    /// Run the program in `cwd` with these arguments and optional standard input, and hand its
    /// standard output to `consume` as it arrives. Standard error is kept up to the output limit.
    /// The output pipe is closed before the program is waited for, so a consumer that stops
    /// early never leaves the program blocked.
    /// # Errors
    /// The program's digest differs from the binding, it cannot be started, or `consume` fails.
    pub fn stream<T>(
        &self,
        name: &str,
        cwd: &Path,
        args: &[OsString],
        env: &[(&str, OsString)],
        input: Option<&[u8]>,
        consume: impl FnOnce(&mut dyn Read) -> Result<T, String>,
    ) -> Result<(T, Output), String> {
        let mut command = self.command(name, cwd, args, env)?;
        command.stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        });
        let mut child = command.spawn().map_err(|e| format!("start {name}: {e}"))?;
        let stdin = child.stdin.take();
        let mut stdout = child.stdout.take().ok_or("transport without output")?;
        let mut stderr = child.stderr.take().ok_or("transport without output")?;
        let (consumed, error) = std::thread::scope(|scope| {
            if let (Some(mut pipe), Some(bytes)) = (stdin, input) {
                scope.spawn(move || {
                    // A program that stops reading early ends the write; its status says why.
                    let _closed = pipe.write_all(bytes);
                });
            }
            let errors = scope.spawn(move || {
                let mut buffer = Vec::new();
                (&mut stderr)
                    .take(MAX_OUTPUT)
                    .read_to_end(&mut buffer)
                    .map(|_| buffer)
            });
            let consumed = consume(&mut stdout);
            drop(stdout);
            (consumed, errors.join())
        });
        let status = child.wait().map_err(err)?;
        let stderr = error
            .map_err(|_panic| "transport reader failed".to_owned())?
            .map_err(err)?;
        Ok((
            consumed?,
            Output {
                status: status.code(),
                stdout: Vec::new(),
                stderr,
            },
        ))
    }
    /// Run the program in `cwd`; read all output up to the output limit.
    /// # Errors
    /// The program's digest differs from the binding, or it cannot be started or read.
    pub fn run(
        &self,
        name: &str,
        cwd: &Path,
        args: &[OsString],
        env: &[(&str, OsString)],
        input: Option<&[u8]>,
    ) -> Result<Output, String> {
        let (stdout, mut out) = self.stream(name, cwd, args, env, input, |reader| {
            let mut buffer = Vec::new();
            reader
                .take(MAX_OUTPUT)
                .read_to_end(&mut buffer)
                .map_err(err)?;
            Ok(buffer)
        })?;
        out.stdout = stdout;
        Ok(out)
    }
    /// Run the program in `cwd` and hash its standard output as it arrives, keeping none of it.
    /// # Errors
    /// As for [`Program::run`].
    pub fn run_hashing(
        &self,
        name: &str,
        cwd: &Path,
        args: &[OsString],
    ) -> Result<(Output, u64, Digest), String> {
        use sha2::Digest as _;
        let ((length, digest), out) = self.stream(name, cwd, args, &[], None, |reader| {
            let mut hash = sha2::Sha256::new();
            let mut length = 0_u64;
            let mut buffer = vec![0_u8; 64 * 1024];
            loop {
                match reader.read(&mut buffer) {
                    Ok(0) => return Ok((length, hash.finalize())),
                    Ok(n) => {
                        hash.update(buffer.get(..n).unwrap_or_default());
                        length += u64::try_from(n).unwrap_or(u64::MAX);
                    }
                    Err(e) => return Err(err(e)),
                }
            }
        })?;
        let text = hex_bytes(&digest);
        Ok((
            out,
            length,
            Digest::parse(&format!("sha256:{text}")).map_err(err)?,
        ))
    }
    /// Start the program in `cwd` for a conversation over its standard input and output.
    fn interactive(&self, name: &str, cwd: &Path, args: &[OsString]) -> Result<Child, String> {
        let mut command = self.command(name, cwd, args, &[])?;
        command.stdin(Stdio::piped()).stderr(Stdio::null());
        command.spawn().map_err(|e| format!("start {name}: {e}"))
    }
}

impl Environment {
    /// Read the operator's binding (closed JSON) and pair it with a custody reader.
    /// # Errors
    /// The file is unreadable, not closed JSON of this format, or binds a program by a relative
    /// path or a malformed digest.
    pub fn load(path: &Path, custody: Arc<dyn Custody>) -> Result<Self, String> {
        let body = fs::read(path).map_err(|e| format!("{e}: {}", path.display()))?;
        let binding: Binding = serde_json::from_slice(&body).map_err(err)?;
        Self::new(binding, custody)
    }
    /// # Errors
    /// As for [`Environment::load`].
    pub fn new(binding: Binding, custody: Arc<dyn Custody>) -> Result<Self, String> {
        if binding.format != BINDING_FORMAT {
            return Err(format!("bind transports with {BINDING_FORMAT}"));
        }
        for (name, program) in &binding.programs {
            if !program.path.is_absolute() || !sha256_hex(&program.sha256) {
                return Err(format!(
                    "bind the {name} transport by absolute path and 64 hexadecimal digits"
                ));
            }
        }
        if !binding.scratch.is_absolute() || !binding.evidence.is_absolute() {
            return Err("bind the scratch and evidence directories by absolute path".into());
        }
        for (source, bound) in &binding.sources {
            if let Some(projection) = &bound.projection {
                check_ref(&projection.reference).map_err(|e| format!("source {source}: {e}"))?;
            }
        }
        Ok(Self { binding, custody })
    }
    /// # Errors
    /// The program is not bound.
    pub fn program(&self, name: &str) -> Result<&Program, String> {
        self.binding
            .programs
            .get(name)
            .ok_or_else(|| format!("bind the {name} transport by path and SHA-256"))
    }
    /// The directory every transport runs in: the bound scratch directory.
    /// # Errors
    /// It cannot be created.
    pub fn workdir(&self) -> Result<&Path, String> {
        fs::create_dir_all(&self.binding.scratch).map_err(|e| {
            format!(
                "{e}; make the scratch directory {} writable",
                self.binding.scratch.display()
            )
        })?;
        Ok(&self.binding.scratch)
    }
    /// # Errors
    /// The service is not bound to a host.
    pub fn host(&self, service: &str) -> Result<&Host, String> {
        self.binding.hosts.get(service).ok_or_else(|| {
            format!("bind service {service} to a host and repository in the transport binding")
        })
    }
    /// # Errors
    /// The source is not bound.
    pub fn source(&self, source: &str) -> Result<&SourceBinding, String> {
        self.binding
            .sources
            .get(source)
            .ok_or_else(|| format!("bind source {source} in the transport binding"))
    }
    /// Keep evidence bytes under their SHA-256 and return their reference. Never zero bytes. An
    /// entry already at that path is used only if it is a regular file with exactly these bytes;
    /// a new entry is written under a temporary name and renamed into place.
    /// # Errors
    /// The body is empty, something else is at the path, or the directory is not writable.
    pub fn retain(&self, key: &str, body: &[u8]) -> Result<Bytes, String> {
        if body.is_empty() {
            return Err("evidence names no bytes".into());
        }
        let reference = Bytes::of(Key::parse(key).map_err(err)?, body);
        let dir = &self.binding.evidence;
        let path = dir.join(reference.sha256.as_str());
        match fs::symlink_metadata(&path) {
            Ok(_) => return existing(&path, &reference).map(|()| reference),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            Err(e) => return Err(format!("{e}: {}", path.display())),
        }
        fs::create_dir_all(dir).map_err(err)?;
        let mut tmp = tempfile::NamedTempFile::new_in(dir).map_err(err)?;
        tmp.write_all(body).map_err(err)?;
        tmp.as_file().sync_all().map_err(err)?;
        match tmp.persist_noclobber(&path) {
            Ok(_) => Ok(reference),
            // Another writer put an entry there first: it must hold the same bytes.
            Err(_) => existing(&path, &reference).map(|()| reference),
        }
    }
    /// Keep a JSON document as evidence, in its canonical form.
    /// # Errors
    /// As for [`Environment::retain`].
    pub fn document(&self, key: &str, value: &Value) -> Result<Bytes, String> {
        self.retain(key, &canonical_json_bytes(value).map_err(err)?)
    }
    /// The exact bytes of evidence this environment retained, checked against its reference.
    /// # Errors
    /// The evidence directory does not hold exactly these bytes.
    pub fn evidence(&self, reference: &Bytes) -> Result<Vec<u8>, String> {
        let path = self.binding.evidence.join(reference.sha256.as_str());
        let body = fs::read(&path).map_err(|e| format!("{e}: {}", path.display()))?;
        if Bytes::of(reference.key.clone(), &body) != *reference {
            return Err(format!(
                "the retained evidence {} differs from its reference",
                reference.key.as_str()
            ));
        }
        Ok(body)
    }
    /// The exact bytes of a frozen reference, checked against it.
    /// # Errors
    /// Custody does not hold exactly these bytes.
    pub fn frozen(
        &self,
        round: &RoundCapture,
        step: Option<&str>,
        reference: &Bytes,
    ) -> Result<Vec<u8>, String> {
        let body = self.custody.read(round, step, reference)?;
        if Bytes::of(reference.key.clone(), &body) != *reference {
            return Err(format!(
                "restore the exact bytes of {} ({})",
                reference.key.as_str(),
                reference.sha256.as_str()
            ));
        }
        Ok(body)
    }
    /// The commit the round pinned for `source`.
    /// # Errors
    /// The round's pins cannot be read or do not pin the source.
    pub fn pinned(&self, round: &RoundCapture, source: &str) -> Result<String, String> {
        let pins: BTreeMap<String, String> =
            serde_json::from_slice(&self.frozen(round, None, &round.revision.pins)?)
                .map_err(err)?;
        pins.get(source)
            .filter(|c| oid(c))
            .cloned()
            .ok_or_else(|| format!("the round's pins name no commit for source {source}"))
    }
    /// A scratch directory owned by this round revision and source.
    /// # Errors
    /// The identifiers cannot be encoded.
    pub fn scratch(&self, round: &RoundCapture, source: &str) -> Result<PathBuf, String> {
        let id = Digest::from_bytes(
            &canonical_json_bytes(&(&round.membership.round, &round.head, source)).map_err(err)?,
        );
        Ok(self
            .binding
            .scratch
            .join(hex(&id).get(..32).unwrap_or_default()))
    }
    /// What identifies the installed transports and destinations for the round's frozen
    /// registration: a changed program or host makes the installed adapter differ.
    fn identity(&self, family: &str, kind: &str) -> Digest {
        let programs: BTreeMap<_, _> = self
            .binding
            .programs
            .iter()
            .map(|(k, p)| (k.clone(), p.sha256.clone()))
            .collect();
        let mut value = json!({"adapter":"critx.release-adapter/1","family":family,"kind":kind,
            "version":env!("CARGO_PKG_VERSION"),"programs":programs,"hosts":self.binding.hosts});
        // A restart must not project a different tree or scan it under another list.
        if matches!(kind, "history.project" | "history.scan")
            && let Some(fields) = value.as_object_mut()
        {
            fields.insert("sources".into(), json!(self.binding.sources));
        }
        Digest::from_bytes(&canonical_json_bytes(&value).unwrap_or_default())
    }
}
/// Check an evidence entry that is already in place.
fn existing(path: &Path, reference: &Bytes) -> Result<(), String> {
    let refused = || {
        format!(
            "the evidence store holds something else at {}: expected a file of {} bytes with SHA-256 {}; remove it or restore those bytes",
            path.display(),
            reference.byte_len,
            reference.sha256.as_str()
        )
    };
    let meta = fs::symlink_metadata(path).map_err(|e| format!("{e}: {}", path.display()))?;
    if !meta.is_file() || meta.len() != reference.byte_len {
        return Err(refused());
    }
    if sha256_file(path)? != reference.sha256.as_str() {
        return Err(refused());
    }
    Ok(())
}
fn sha256_hex(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// The adapter of one git kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Project,
    Scan,
    Push,
    Tag,
    Replace,
    Delete,
}
impl Kind {
    pub const ALL: [Self; 6] = [
        Self::Project,
        Self::Scan,
        Self::Push,
        Self::Tag,
        Self::Replace,
        Self::Delete,
    ];
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Project => "history.project",
            Self::Scan => "history.scan",
            Self::Push => "git.push",
            Self::Tag => "git.tag",
            Self::Replace => "history.replace",
            Self::Delete => "ref.delete",
        }
    }
    fn of(params: &Parameters) -> Option<(Self, &str)> {
        let Parameters::Git(p) = params else {
            return None;
        };
        Some(match p {
            Params::Project(s) => (Self::Project, s.source.as_str()),
            Params::Scan(s) => (Self::Scan, s.source.as_str()),
            Params::Push(s) => (Self::Push, s.source.as_str()),
            Params::Tag(s) => (Self::Tag, s.source.as_str()),
            Params::Replace(s) => (Self::Replace, s.source.as_str()),
            Params::Delete(s) => (Self::Delete, s.source.as_str()),
        })
    }
}

/// Register every git kind this module implements.
/// # Errors
/// A kind is already registered.
pub fn register(
    native: &mut NativeActivities,
    environment: &Arc<Environment>,
) -> Result<(), String> {
    for kind in Kind::ALL {
        native.register(kind.name(), Arc::new(Git::new(kind, environment.clone())))?;
    }
    Ok(())
}

/// A push the host had prepared for one claim: the store holding the destination's snapshot and
/// the sealed objects, and the arguments of the one request `send` makes. It lives from the
/// host's `prepare` until that claim's `send` or `release`.
#[derive(Debug)]
struct Staged {
    fence: u64,
    _dir: tempfile::TempDir,
    cwd: PathBuf,
    args: Vec<OsString>,
}

/// One git kind over the shared environment.
#[derive(Debug)]
pub struct Git {
    kind: Kind,
    environment: Arc<Environment>,
    /// The push the host had prepared for a claim of each (round, step), until its send or the
    /// end of its delivery.
    staged: Mutex<BTreeMap<(String, String), Staged>>,
}

/// One ref and the object it holds, `None` when absent.
pub type RefValue = (String, Option<String>);

/// The digest of what a set of refs holds: one line per ref in the coordinate's order,
/// `<object> <ref>` or `absent <ref>`. A deletion's intended state is this digest with every
/// ref absent.
#[must_use]
pub fn refs_digest(refs: &[RefValue]) -> Digest {
    let mut text = String::new();
    for (name, value) in refs {
        text.push_str(value.as_deref().unwrap_or("absent"));
        text.push(' ');
        text.push_str(name);
        text.push('\n');
    }
    Digest::from_bytes(text.as_bytes())
}
/// The state a git write is conditioned on: `None` when every ref is absent, else
/// [`refs_digest`].
#[must_use]
pub fn refs_state(refs: &[RefValue]) -> Option<Digest> {
    refs.iter()
        .any(|(_, v)| v.is_some())
        .then(|| refs_digest(refs))
}

/// One ref update of a sealed `critx.git-update/1` record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Update {
    #[serde(rename = "ref")]
    pub reference: String,
    pub old: Option<String>,
    pub new: Option<String>,
    /// For a tag: the commit it must peel to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peeled: Option<String>,
}
/// A sealed `critx.git-update/1` record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateRecord {
    pub format: String,
    pub updates: Vec<Update>,
    /// For `history.replace`: every commit the old-to-new map replaces (old commits whose new
    /// commit differs), not only the old tips. No ref of the destination may reach one afterwards.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub replaced: Vec<String>,
}

/// Check one ref name: a full name under `refs/`, no wildcard and nothing `git` would refuse.
/// # Errors
/// Names the problem.
pub fn check_ref(name: &str) -> Result<(), String> {
    if name.contains('\u{fffd}') {
        return Err(format!(
            "refuse the ref name {name}: it holds the replacement character, so it names no ref exactly"
        ));
    }
    if name.contains(['*', '?', '[', '\\']) {
        return Err(format!(
            "refuse the wildcard ref {name}: name every ref exactly"
        ));
    }
    if !name.starts_with("refs/")
        || name.contains("..")
        || name.contains("//")
        || name.contains("@{")
        || name.ends_with('/')
        || name.ends_with('.')
        || name
            .split('/')
            .any(|part| part.strip_suffix(".lock").is_some())
        || name
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || matches!(c, '~' | '^' | ':'))
    {
        return Err(format!(
            "refuse the ref name {name}: use a full name under refs/"
        ));
    }
    Ok(())
}
fn coordinate_refs(kind: Kind, coordinate: &str) -> Result<Vec<String>, String> {
    let refs: Vec<String> = if kind == Kind::Replace {
        coordinate.split(' ').map(str::to_owned).collect()
    } else {
        vec![coordinate.to_owned()]
    };
    for name in &refs {
        check_ref(name)?;
        let allowed = match kind {
            Kind::Push | Kind::Replace => name.starts_with("refs/heads/"),
            Kind::Tag => name.starts_with("refs/tags/"),
            _ => true,
        };
        if !allowed {
            return Err(format!("{} does not write {name}", kind.name()));
        }
    }
    if refs.windows(2).any(|w| matches!(w, [a, b] if a >= b)) {
        return Err("list the replaced refs once each, in ascending order".into());
    }
    Ok(refs)
}

pub(crate) fn scanned_tip(
    env: &Environment,
    round: &RoundCapture,
    source: &str,
    commit: &str,
) -> Result<bool, String> {
    for (id, m) in &round.membership.steps {
        if m.kind != "history.scan" {
            continue;
        }
        let Some(read) = round
            .steps
            .get(id)
            .and_then(|s| s.observed.as_ref())
            .filter(|o| o.outcome == Outcome::Read)
        else {
            continue;
        };
        for evidence in read
            .evidence
            .iter()
            .filter(|b| b.key.as_str() == "history/scan.json")
        {
            let report: Value = serde_json::from_slice(&env.evidence(evidence)?).map_err(err)?;
            if report.get("source").and_then(Value::as_str) == Some(source)
                && report.get("exposure").and_then(Value::as_str) == Some("clear")
                && report.get("tip").and_then(Value::as_str) == Some(commit)
            {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

impl Git {
    #[must_use]
    pub fn new(kind: Kind, environment: Arc<Environment>) -> Self {
        Self {
            kind,
            environment,
            staged: Mutex::new(BTreeMap::new()),
        }
    }
    fn git(&self) -> Result<&Program, String> {
        self.environment.program("git")
    }
    /// Run git in the scratch directory. Every call names its git directory.
    fn run_with(
        &self,
        args: &[OsString],
        env: &[(&str, OsString)],
        input: Option<&[u8]>,
    ) -> Result<Output, String> {
        self.git()?
            .run("git", self.environment.workdir()?, args, env, input)
    }
    fn run(&self, args: &[&str]) -> Result<Output, String> {
        self.run_with(&os(args), &[], None)
    }
    /// Run git and require success; return its standard output as text.
    fn text(&self, args: &[&str]) -> Result<String, String> {
        let out = self.run(args)?;
        if !out.success() {
            return Err(out.failure(&format!("git {}", args.get(1).unwrap_or(&""))));
        }
        Ok(out.text())
    }
    fn kind_for<'a>(&self, params: &'a Parameters) -> Result<&'a str, String> {
        match Kind::of(params) {
            Some((kind, source)) if kind == self.kind => Ok(source),
            _ => Err(format!(
                "the {} adapter received parameters of another kind",
                self.kind.name()
            )),
        }
    }
    fn observation(claim: &Claim, outcome: Outcome) -> Observation {
        Observation {
            step: Some(claim.intent.step.clone()),
            fence: claim.fence,
            outcome,
            state: None,
            correlation: String::new(),
            evidence: Vec::new(),
            reason: None,
            retry_after_ms: None,
            at_ms: None,
            handed_over_at_ms: None,
            acknowledged_at_ms: None,
            returned: None,
            reading: None,
            read_before: None,
        }
    }
    /// Discard the push prepared for this claim, if any.
    fn discard(&self, round: &RoundCapture, claim: &Claim) {
        if let Ok(mut staged) = self.staged.lock() {
            let key = (round.membership.round.clone(), claim.intent.step.clone());
            if staged.get(&key).is_some_and(|s| s.fence == claim.fence) {
                staged.remove(&key);
            }
        }
    }
    /// How many prepared pushes this adapter holds (for tests of their lifetime).
    #[must_use]
    pub fn prepared(&self) -> usize {
        self.staged.lock().map_or(0, |s| s.len())
    }
    /// True when a request of this write may have arrived, by the round's one rule
    /// (`RoundCapture::may_have_arrived`): a recorded hand-over acknowledged or with an unknown
    /// result, also the one just made and those of a revision a correction replaced. A push the
    /// destination refused before admission is not one.
    fn attributed(round: &RoundCapture, claim: &Claim) -> bool {
        round.may_have_arrived(&claim.intent.step)
    }
}

fn os(args: &[&str]) -> Vec<OsString> {
    args.iter().map(OsString::from).collect()
}
fn git_dir(path: &Path) -> String {
    format!("--git-dir={}", path.display())
}
/// The SHA-256 of a name, as evidence shows a name it must not repeat.
fn name_digest(bytes: &[u8]) -> String {
    hex(&Digest::from_bytes(bytes)).to_owned()
}
/// A ref name as evidence and messages show it: its text when it is UTF-8, otherwise the SHA-256
/// of its bytes. A name that is not UTF-8 is never converted, so it can equal no bound ref.
fn name_shown(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(text) => text.to_owned(),
        Err(_) => format!("non-UTF-8 name with SHA-256 {}", name_digest(bytes)),
    }
}
/// Lines of `fields - 1` space-separated words and a final ref name, from raw program output.
/// The words are ASCII (object names, types); the name keeps its bytes.
/// The words of one ref listing line and the name's bytes.
type RefLine = (Vec<String>, Vec<u8>);
fn ref_lines(out: &[u8], fields: usize) -> Result<Vec<RefLine>, String> {
    let mut lines = Vec::new();
    for line in out.split(|b| *b == b'\n').filter(|l| !l.is_empty()) {
        let mut rest = line;
        let mut words = Vec::new();
        for _ in 1..fields {
            let (word, tail) = split_once(rest, b' ').ok_or("malformed ref listing")?;
            words.push(
                std::str::from_utf8(word)
                    .map_err(|_bytes| "malformed ref listing".to_owned())?
                    .to_owned(),
            );
            rest = tail;
        }
        lines.push((words, rest.to_vec()));
    }
    Ok(lines)
}

// ---------------------------------------------------------------------------------------------
// Projection and scan: reads that write only scratch stores.

/// What a projection consists of; its canonical JSON's digest is the step's state. Names (the
/// projected ref and every path) appear as their SHA-256, so that the evidence never repeats a
/// name the scan may hold.
#[derive(Debug, Clone, Serialize)]
struct Inventory {
    format: &'static str,
    source: String,
    mode: Mode,
    from: String,
    #[serde(rename = "ref")]
    reference: (String, String),
    map: Vec<(String, String)>,
    commits: Vec<(String, String, Vec<String>)>,
    tree: Vec<(String, String, String, String)>,
}

/// A path for display: UTF-8 as is, other bytes as `hex:` and their hex digits.
fn path_text(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(text) => text.to_owned(),
        Err(_) => format!("hex:{}", hex_bytes(bytes)),
    }
}

/// The object directory of a bound source repository, found without running `git` in it, so
/// that its local configuration is never read: `.git/objects` of a work tree, the common
/// directory's objects of a linked work tree, or `objects` of a bare repository.
fn objects_dir(repository: &Path) -> Result<PathBuf, String> {
    let dot = repository.join(".git");
    let git_dir = if dot.is_dir() {
        dot
    } else if dot.is_file() {
        let text = fs::read_to_string(&dot).map_err(|e| format!("{e}: {}", dot.display()))?;
        let target = text
            .trim()
            .strip_prefix("gitdir:")
            .ok_or_else(|| format!("{} names no git directory", dot.display()))?
            .trim();
        let linked = repository.join(target);
        match fs::read_to_string(linked.join("commondir")) {
            Ok(common) => linked.join(common.trim()),
            Err(_) => linked,
        }
    } else {
        repository.to_path_buf()
    };
    let objects = git_dir.join("objects");
    if !objects.is_dir() {
        return Err(format!(
            "bind a repository with an object directory; {} has none",
            repository.display()
        ));
    }
    fs::canonicalize(&objects).map_err(|e| format!("{e}: {}", objects.display()))
}

impl Git {
    fn projection_store(&self, round: &RoundCapture, source: &str) -> Result<PathBuf, String> {
        Ok(self
            .environment
            .scratch(round, source)?
            .join("projection.git"))
    }
    /// Build the projection in a fresh object store and describe it.
    fn project(&self, round: &RoundCapture, source: &str) -> Result<(Inventory, PathBuf), String> {
        let binding = self.environment.source(source)?;
        let repository = binding
            .repository
            .as_ref()
            .ok_or_else(|| format!("bind the local repository of source {source}"))?;
        let projection = binding
            .projection
            .as_ref()
            .ok_or_else(|| format!("bind how the history of source {source} is projected"))?;
        check_ref(&projection.reference)?;
        let pinned = self.environment.pinned(round, source)?;
        let store = self.projection_store(round, source)?;
        let dir = store
            .parent()
            .ok_or("scratch without parent")?
            .to_path_buf();
        if store.try_exists().map_err(err)? {
            fs::remove_dir_all(&store).map_err(err)?;
        }
        fs::create_dir_all(&dir).map_err(err)?;
        let gd = git_dir(&store);
        self.text(&[&gd, "init", "--bare", "--quiet"])?;
        let alternates = store.join("objects/info/alternates");
        fs::write(
            &alternates,
            format!("{}\n", objects_dir(repository)?.display()),
        )
        .map_err(err)?;
        if self.text(&[&gd, "cat-file", "-t", &pinned])?.trim() != "commit" {
            return Err(format!("the pinned object {pinned} is not a commit"));
        }
        let (tip, map) = match projection.mode {
            Mode::Root => self.root(&store, &dir, &pinned, projection)?,
            Mode::Replace => self.replace(&store, &dir, &pinned, projection)?,
            Mode::Forward if projection.remove.is_empty() && projection.identity.is_none() => {
                (pinned.clone(), Vec::new())
            }
            Mode::Forward => return Err("a forward projection preserves the reviewed commit; remove no paths and bind no replacement identity".into()),
        };
        self.text(&[&gd, "update-ref", &projection.reference, &tip])?;
        // Copy every reachable object into the store, then cut it loose from the source.
        self.text(&[&gd, "repack", "-a", "-d", "-q"])?;
        fs::remove_file(&alternates).map_err(err)?;
        self.text(&[
            &gd,
            "fsck",
            "--connectivity-only",
            "--no-dangling",
            "--no-progress",
        ])?;
        let inventory = self.inventory(&store, source, projection, &pinned, &tip, map)?;
        Ok((inventory, store))
    }
    /// One parentless commit with the pinned commit's tree, by the bound identity and time.
    fn root(
        &self,
        store: &Path,
        dir: &Path,
        pinned: &str,
        projection: &Projection,
    ) -> Result<(String, Vec<(String, String)>), String> {
        let gd = git_dir(store);
        let identity = projection
            .identity
            .as_ref()
            .ok_or("bind the identity of the parentless root")?;
        let tree = self.text(&[&gd, "rev-parse", &format!("{pinned}^{{tree}}")])?;
        let tree = self.filtered(store, dir, tree.trim(), &projection.remove)?;
        let env: Vec<(&str, OsString)> = vec![
            ("GIT_AUTHOR_NAME", identity.name.clone().into()),
            ("GIT_AUTHOR_EMAIL", identity.email.clone().into()),
            ("GIT_AUTHOR_DATE", identity.date.clone().into()),
            ("GIT_COMMITTER_NAME", identity.name.clone().into()),
            ("GIT_COMMITTER_EMAIL", identity.email.clone().into()),
            ("GIT_COMMITTER_DATE", identity.date.clone().into()),
        ];
        let args = [
            gd.as_str(),
            "commit-tree",
            "--no-gpg-sign",
            &tree,
            "-m",
            &identity.message,
        ];
        let out = self.run_with(&os(&args), &env, None)?;
        if !out.success() {
            return Err(out.failure("git commit-tree"));
        }
        let new = out.text().trim().to_owned();
        Ok((new.clone(), vec![(pinned.to_owned(), new)]))
    }
    /// Every commit reachable from the pinned one, rewritten in topological order with the
    /// filtered tree and mapped parents; the map is old to new.
    fn replace(
        &self,
        store: &Path,
        dir: &Path,
        pinned: &str,
        projection: &Projection,
    ) -> Result<(String, Vec<(String, String)>), String> {
        let gd = git_dir(store);
        let commits = self.text(&[&gd, "rev-list", "--topo-order", "--reverse", pinned])?;
        let mut mapped = BTreeMap::new();
        let mut map = Vec::new();
        for commit in commits.lines() {
            let raw = self.run(&[&gd, "cat-file", "commit", commit])?;
            if !raw.success() {
                return Err(raw.failure("git cat-file"));
            }
            let tree = self.text(&[&gd, "rev-parse", &format!("{commit}^{{tree}}")])?;
            let tree = self.filtered(store, dir, tree.trim(), &projection.remove)?;
            let body = rewrite(&raw.stdout, &tree, &mapped)?;
            let args = [gd.as_str(), "hash-object", "-t", "commit", "-w", "--stdin"];
            let out = self.run_with(&os(&args), &[], Some(&body))?;
            if !out.success() {
                return Err(out.failure("git hash-object"));
            }
            let new = out.text().trim().to_owned();
            mapped.insert(commit.to_owned(), new.clone());
            map.push((commit.to_owned(), new));
        }
        let tip = mapped
            .get(pinned)
            .cloned()
            .ok_or("the pinned commit was not projected")?;
        Ok((tip, map))
    }
    /// The tree without the bound paths, written into the store.
    fn filtered(
        &self,
        store: &Path,
        dir: &Path,
        tree: &str,
        remove: &[String],
    ) -> Result<String, String> {
        if remove.is_empty() {
            return Ok(tree.to_owned());
        }
        let index = dir.join("projection.index");
        let work = dir.join("projection.empty");
        fs::create_dir_all(&work).map_err(err)?;
        if index.try_exists().map_err(err)? {
            fs::remove_file(&index).map_err(err)?;
        }
        let env = [("GIT_INDEX_FILE", OsString::from(&index))];
        let gd = git_dir(store);
        let wt = format!("--work-tree={}", work.display());
        let step = |args: Vec<String>, input: Option<&[u8]>| -> Result<Vec<u8>, String> {
            let args: Vec<OsString> = args.into_iter().map(OsString::from).collect();
            let out = self.run_with(&args, &env, input)?;
            if !out.success() {
                return Err(out.failure("git index"));
            }
            Ok(out.stdout)
        };
        step(
            vec![gd.clone(), wt.clone(), "read-tree".into(), tree.into()],
            None,
        )?;
        let mut list = vec![
            gd.clone(),
            wt.clone(),
            "ls-files".into(),
            "-z".into(),
            "--".into(),
        ];
        list.extend(remove.iter().map(|p| format!(":(literal){p}")));
        let files = step(list, None)?;
        if !files.is_empty() {
            step(
                vec![
                    gd.clone(),
                    wt.clone(),
                    "update-index".into(),
                    "--force-remove".into(),
                    "-z".into(),
                    "--stdin".into(),
                ],
                Some(&files),
            )?;
        }
        let tree = step(vec![gd, wt, "write-tree".into()], None)?;
        Ok(String::from_utf8_lossy(&tree).trim().to_owned())
    }
    fn inventory(
        &self,
        store: &Path,
        source: &str,
        projection: &Projection,
        pinned: &str,
        tip: &str,
        map: Vec<(String, String)>,
    ) -> Result<Inventory, String> {
        let gd = git_dir(store);
        let commits = self
            .text(&[
                &gd,
                "rev-list",
                "--topo-order",
                "--reverse",
                "--no-commit-header",
                "--format=%H %T %P",
                tip,
            ])?
            .lines()
            .map(|line| {
                let mut parts = line.split(' ').filter(|p| !p.is_empty());
                let commit = parts.next().unwrap_or_default().to_owned();
                let tree = parts.next().unwrap_or_default().to_owned();
                (commit, tree, parts.map(str::to_owned).collect())
            })
            .collect();
        let listing = self.run(&[&gd, "ls-tree", "-r", "-t", "--full-tree", "-z", tip])?;
        if !listing.success() {
            return Err(listing.failure("git ls-tree"));
        }
        let mut tree = Vec::new();
        for entry in listing.stdout.split(|b| *b == 0).filter(|e| !e.is_empty()) {
            let (meta, path) = split_once(entry, b'\t').ok_or("malformed tree listing")?;
            let meta = String::from_utf8_lossy(meta);
            let mut parts = meta.split(' ');
            let (Some(mode), Some(kind), Some(object)) = (parts.next(), parts.next(), parts.next())
            else {
                return Err("malformed tree listing".into());
            };
            tree.push((mode.into(), kind.into(), object.into(), name_digest(path)));
        }
        Ok(Inventory {
            format: "critx.git-projection/2",
            source: source.into(),
            mode: projection.mode,
            from: pinned.into(),
            reference: (name_digest(projection.reference.as_bytes()), tip.into()),
            map,
            commits,
            tree,
        })
    }
}

/// The largest sealed member that is read to find a step's record.
const MAX_RECORD: u64 = 1024 * 1024;

/// Which sealed member is the step's record of `format`: the one member of at most 1 MiB that is
/// a JSON document of that format. Sealed members are in the order of their keys, as the owner's
/// answer lists them, so a record is found by what it is, never by its position.
/// # Errors
/// No member or more than one member is such a record, or a member cannot be read.
pub fn record_in(
    sealed: &[Bytes],
    format: &str,
    mut read: impl FnMut(usize) -> Result<Vec<u8>, String>,
) -> Result<(usize, Vec<u8>), String> {
    let mut found = None;
    for (i, member) in sealed.iter().enumerate() {
        if member.byte_len > MAX_RECORD {
            continue;
        }
        let body = read(i)?;
        let matches = serde_json::from_slice::<Value>(&body)
            .is_ok_and(|v| v.get("format").and_then(Value::as_str) == Some(format));
        if matches {
            if found.is_some() {
                return Err(format!("seal exactly one {format} record"));
            }
            found = Some((i, body));
        }
    }
    found.ok_or_else(|| format!("seal a {format} record among the step's members"))
}
fn split_once(bytes: &[u8], at: u8) -> Option<(&[u8], &[u8])> {
    let n = bytes.iter().position(|b| *b == at)?;
    Some((bytes.get(..n)?, bytes.get(n + 1..)?))
}

/// Rewrite a raw commit with a new tree and mapped parents; signatures are dropped.
fn rewrite(raw: &[u8], tree: &str, map: &BTreeMap<String, String>) -> Result<Vec<u8>, String> {
    let split = raw
        .windows(2)
        .position(|w| w == b"\n\n")
        .ok_or("malformed commit")?;
    let (header, message) = raw.split_at(split);
    let header = std::str::from_utf8(header).map_err(err)?;
    let mut out = String::new();
    let mut skipping = false;
    for line in header.lines() {
        if line.starts_with(' ') {
            if !skipping {
                out.push_str(line);
                out.push('\n');
            }
            continue;
        }
        skipping = false;
        if let Some(name) = line.split(' ').next()
            && matches!(name, "gpgsig" | "gpgsig-sha256" | "mergetag")
        {
            skipping = true;
            continue;
        }
        if line.starts_with("tree ") {
            out.push_str("tree ");
            out.push_str(tree);
            out.push('\n');
        } else if let Some(parent) = line.strip_prefix("parent ") {
            let mapped = map
                .get(parent)
                .ok_or_else(|| format!("parent {parent} lies outside the projection"))?;
            out.push_str("parent ");
            out.push_str(mapped);
            out.push('\n');
        } else {
            out.push_str(line);
            out.push('\n');
        }
    }
    let mut body = out.into_bytes();
    body.pop();
    body.extend_from_slice(message);
    Ok(body)
}

/// The canonical JSON of an inventory and its digest.
fn inventory_digest(inventory: &Inventory) -> Result<(Digest, Vec<u8>), String> {
    let body = canonical_json_bytes(inventory).map_err(err)?;
    Ok((Digest::from_bytes(&body), body))
}

// ---------------------------------------------------------------------------------------------
// The scan

/// One scan pattern of a trusted list. The report names the pattern by `id`, never its text.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pattern {
    pub id: String,
    pub text: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ScanList {
    format: String,
    forbidden: Vec<Pattern>,
}

/// Where a pattern was found. A hit never repeats the text it found: a name with a hit (a path
/// or a ref) appears only as its SHA-256, and a blob's path only when the path has no hit.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct Hit {
    pub pattern: String,
    /// `commit`, `tag`, `ref`, `path`, `blob` or `link`.
    pub found_in: String,
    /// The object that holds the text: the commit, tag or blob; for a path the tree that holds
    /// the entry; for a ref the object it names.
    pub object: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    /// The entry's position in its tree, or the ref's position in the sorted ref listing.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub position: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// The SHA-256 of the full path or ref name, when that name itself has a hit.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name_sha256: Option<String>,
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && haystack.windows(needle.len()).any(|w| w == needle)
}

/// A `git cat-file --batch` conversation: one object per request.
struct Objects {
    child: Child,
    input: Option<ChildStdin>,
    output: BufReader<ChildStdout>,
}
impl Objects {
    fn read(&mut self, object: &str) -> Result<(String, Vec<u8>), String> {
        let input = self.input.as_mut().ok_or("object reader closed")?;
        input.write_all(object.as_bytes()).map_err(err)?;
        input.write_all(b"\n").map_err(err)?;
        input.flush().map_err(err)?;
        let mut head = Vec::new();
        self.output.read_until(b'\n', &mut head).map_err(err)?;
        let head = String::from_utf8_lossy(&head);
        let mut parts = head.trim_end().split(' ');
        let (Some(_), Some(kind), Some(size)) = (parts.next(), parts.next(), parts.next()) else {
            return Err(format!("object {object}: {}", head.trim_end()));
        };
        let mut content = vec![0_u8; size.parse().map_err(err)?];
        self.output.read_exact(&mut content).map_err(err)?;
        let mut newline = [0_u8; 1];
        self.output.read_exact(&mut newline).map_err(err)?;
        Ok((kind.to_owned(), content))
    }
    fn close(mut self) -> Result<(), String> {
        drop(self.input.take());
        let status = self.child.wait().map_err(err)?;
        if !status.success() {
            return Err("git cat-file --batch failed".into());
        }
        Ok(())
    }
}
impl Drop for Objects {
    fn drop(&mut self) {
        drop(self.input.take());
        if matches!(self.child.try_wait(), Ok(None)) {
            let _killed = self.child.kill();
        }
        let _reaped = self.child.wait();
    }
}

/// What a scan has found so far.
struct Scan<'a> {
    patterns: &'a [Pattern],
    width: usize,
    hits: BTreeSet<Hit>,
    /// (tree, path) pairs already walked: a tree is read again only at another path.
    visited: BTreeSet<(String, Vec<u8>)>,
    blobs: BTreeSet<String>,
    gitlinks: BTreeSet<String>,
    counts: BTreeMap<&'static str, u64>,
}
impl Scan<'_> {
    fn found(&self, bytes: &[u8]) -> Vec<String> {
        self.patterns
            .iter()
            .filter(|p| contains(bytes, p.text.as_bytes()))
            .map(|p| p.id.clone())
            .collect()
    }
    fn count(&mut self, what: &'static str) {
        *self.counts.entry(what).or_default() += 1;
    }
    /// A commit: its raw object (headers and message), then its tree.
    fn commit(&mut self, objects: &mut Objects, commit: &str) -> Result<(), String> {
        let (kind, raw) = objects.read(commit)?;
        if kind != "commit" {
            return Err(format!("{commit} is a {kind}, not a commit"));
        }
        self.count("commits");
        for pattern in self.found(&raw) {
            self.hits.insert(Hit {
                pattern,
                found_in: "commit".into(),
                object: commit.into(),
                commit: Some(commit.into()),
                position: None,
                path: None,
                name_sha256: None,
            });
        }
        let tree = raw
            .strip_prefix(b"tree ")
            .and_then(|rest| rest.get(..rest.iter().position(|b| *b == b'\n')?))
            .ok_or_else(|| format!("commit {commit} names no tree"))?;
        self.tree(objects, Some(commit), &String::from_utf8_lossy(tree))
    }
    /// Every entry of a tree at every path it is reachable at: full path names, links,
    /// gitlinks and blobs.
    fn tree(
        &mut self,
        objects: &mut Objects,
        commit: Option<&str>,
        root: &str,
    ) -> Result<(), String> {
        let mut stack = vec![(root.to_owned(), Vec::new())];
        while let Some((tree, prefix)) = stack.pop() {
            if !self.visited.insert((tree.clone(), prefix.clone())) {
                continue;
            }
            let (kind, content) = objects.read(&tree)?;
            if kind != "tree" {
                return Err(format!("{tree} is a {kind}, not a tree"));
            }
            self.count("trees");
            let mut entries = content.as_slice();
            let mut position = 0_usize;
            while !entries.is_empty() {
                let (meta, tail) = split_once(entries, 0).ok_or("malformed tree")?;
                let (mode, name) = split_once(meta, b' ').ok_or("malformed tree")?;
                let id = hex_bytes(tail.get(..self.width).ok_or("malformed tree")?);
                entries = tail.get(self.width..).unwrap_or_default();
                let mut full = prefix.clone();
                if !full.is_empty() {
                    full.push(b'/');
                }
                full.extend_from_slice(name);
                let named = self.found(&full);
                for pattern in &named {
                    self.hits.insert(Hit {
                        pattern: pattern.clone(),
                        found_in: "path".into(),
                        object: tree.clone(),
                        commit: commit.map(str::to_owned),
                        position: Some(position),
                        path: None,
                        name_sha256: Some(name_digest(&full)),
                    });
                }
                match mode {
                    b"40000" => stack.push((id, full)),
                    b"160000" => {
                        self.gitlinks.insert(id);
                    }
                    _ => self.blob(
                        objects,
                        commit,
                        &id,
                        &full,
                        named.is_empty(),
                        mode == b"120000",
                    )?,
                }
                position += 1;
            }
        }
        Ok(())
    }
    fn blob(
        &mut self,
        objects: &mut Objects,
        commit: Option<&str>,
        id: &str,
        path: &[u8],
        path_clear: bool,
        link: bool,
    ) -> Result<(), String> {
        if !self.blobs.insert(id.to_owned()) {
            return Ok(());
        }
        let (kind, content) = objects.read(id)?;
        if kind != "blob" {
            return Err(format!("{id} is a {kind}, not a blob"));
        }
        self.count("blobs");
        for pattern in self.found(&content) {
            self.hits.insert(Hit {
                pattern,
                found_in: if link { "link" } else { "blob" }.into(),
                object: id.into(),
                commit: commit.map(str::to_owned),
                position: None,
                path: (path_clear && !path.is_empty()).then(|| path_text(path)),
                name_sha256: (!path_clear).then(|| name_digest(path)),
            });
        }
        Ok(())
    }
    /// An annotated tag: its raw object, and what it finally names when that is not a commit.
    fn tag(&mut self, objects: &mut Objects, object: &str) -> Result<(), String> {
        let mut current = object.to_owned();
        loop {
            let (kind, raw) = objects.read(&current)?;
            match kind.as_str() {
                "tag" => {
                    self.count("tags");
                    for pattern in self.found(&raw) {
                        self.hits.insert(Hit {
                            pattern,
                            found_in: "tag".into(),
                            object: current.clone(),
                            commit: None,
                            position: None,
                            path: None,
                            name_sha256: None,
                        });
                    }
                    current = raw
                        .strip_prefix(b"object ")
                        .and_then(|r| r.get(..r.iter().position(|b| *b == b'\n')?))
                        .map(|o| String::from_utf8_lossy(o).into_owned())
                        .ok_or_else(|| format!("tag {current} names no object"))?;
                }
                "tree" => return self.tree(objects, None, &current),
                "blob" => return self.blob(objects, None, &current, b"", true, false),
                _ => return Ok(()),
            }
        }
    }
}

impl Git {
    fn scan_list(&self, source: &str) -> Result<Vec<Pattern>, String> {
        let listed = self
            .environment
            .source(source)?
            .scan
            .as_ref()
            .ok_or_else(|| format!("bind a trusted scan list for source {source}"))?;
        let body = fs::read(&listed.path).map_err(|e| {
            format!(
                "{e}; restore the trusted scan list with SHA-256 {} at its bound place",
                listed.sha256
            )
        })?;
        let found = hex(&Digest::from_bytes(&body)).to_owned();
        if found != listed.sha256 {
            return Err(format!(
                "the scan list at its bound place has SHA-256 {found}; restore the trusted list with SHA-256 {}",
                listed.sha256
            ));
        }
        let list: ScanList = serde_json::from_slice(&body)
            .map_err(|e| format!("{e}; restore a trusted {SCAN_LIST_FORMAT} list"))?;
        if list.format != SCAN_LIST_FORMAT
            || list.forbidden.is_empty()
            || list
                .forbidden
                .iter()
                .any(|p| p.text.is_empty() || p.id.is_empty())
        {
            return Err(format!(
                "restore a trusted {SCAN_LIST_FORMAT} list with at least one non-empty pattern"
            ));
        }
        Ok(list.forbidden)
    }
    /// Scan everything reachable from the projection's refs: every ref name, every commit with
    /// its message, every annotated tag, every tree entry's full path at every path a tree is
    /// reachable at, links, gitlinks and every blob, including the blobs of files deleted later.
    fn scan(&self, store: &Path, patterns: &[Pattern]) -> Result<(Vec<Hit>, Value), String> {
        let gd = git_dir(store);
        let width = match self
            .text(&[&gd, "rev-parse", "--show-object-format"])?
            .trim()
        {
            "sha256" => 32,
            _ => 20,
        };
        let mut scan = Scan {
            patterns,
            width,
            hits: BTreeSet::new(),
            visited: BTreeSet::new(),
            blobs: BTreeSet::new(),
            gitlinks: BTreeSet::new(),
            counts: BTreeMap::new(),
        };
        let child = self.git()?.interactive(
            "git",
            self.environment.workdir()?,
            &os(&[&gd, "cat-file", "--batch"]),
        )?;
        let mut objects = objects_of(child)?;
        let refs = self.run(&[
            &gd,
            "for-each-ref",
            "--format=%(objectname) %(objecttype) %(refname)",
        ])?;
        if !refs.success() {
            return Err(refs.failure("git for-each-ref"));
        }
        // Ref names are matched as the bytes `git` printed, never converted.
        for (position, (words, name)) in ref_lines(&refs.stdout, 3)?.into_iter().enumerate() {
            let (Some(object), Some(kind)) = (words.first(), words.get(1)) else {
                return Err("malformed ref listing".into());
            };
            scan.count("refs");
            for pattern in scan.found(&name) {
                scan.hits.insert(Hit {
                    pattern,
                    found_in: "ref".into(),
                    object: object.clone(),
                    commit: None,
                    position: Some(position),
                    path: None,
                    name_sha256: Some(name_digest(&name)),
                });
            }
            if kind == "tag" {
                scan.tag(&mut objects, object)?;
            }
        }
        // Oldest first, so that a blob is named at the commit that first holds it.
        let commits = self.text(&[&gd, "rev-list", "--all", "--topo-order", "--reverse"])?;
        for commit in commits.lines() {
            scan.commit(&mut objects, commit)?;
        }
        objects.close()?;
        let summary = json!({"counts":scan.counts,"gitlinks":scan.gitlinks});
        Ok((scan.hits.into_iter().collect(), summary))
    }
    fn observe_read(
        &self,
        round: &RoundCapture,
        source: &str,
        claim: &Claim,
    ) -> Result<Readback, String> {
        let mut o = Self::observation(claim, Outcome::Read);
        match self.kind {
            Kind::Project => {
                let (inventory, _) = self.project(round, source)?;
                let (digest, body) = inventory_digest(&inventory)?;
                o.evidence
                    .push(self.environment.retain("history/projection.json", &body)?);
                if digest != claim.intent.after {
                    // The projection differs from the one the round sealed.
                    o.outcome = Outcome::Failed;
                }
                o.state = Some(digest);
            }
            Kind::Scan => {
                let store = self.projection_store(round, source)?;
                if !store.join("HEAD").try_exists().map_err(err)? {
                    return Err(format!(
                        "project the history of source {source} first; the scan reads that projection"
                    ));
                }
                let report = match self.scan_list(source) {
                    Err(remedy) => {
                        o.outcome = Outcome::Missing;
                        json!({"format":"critx.scan-report/2","source":source,"exposure":"held","list":"missing","remedy":remedy})
                    }
                    Ok(patterns) => {
                        let listed = self
                            .environment
                            .source(source)?
                            .scan
                            .as_ref()
                            .map(|l| l.sha256.clone());
                        let projection = self
                            .environment
                            .source(source)?
                            .projection
                            .as_ref()
                            .ok_or("bind the scanned projection")?;
                        let tip = self.text(&[
                            &git_dir(&store),
                            "rev-parse",
                            "--verify",
                            &projection.reference,
                        ])?;
                        let (hits, summary) = self.scan(&store, &patterns)?;
                        if !hits.is_empty() {
                            o.outcome = Outcome::Failed;
                        }
                        json!({"format":"critx.scan-report/2","source":source,"list":listed,"tip":tip.trim(),
                            "exposure":if hits.is_empty() {"clear"} else {"held"},"hits":hits,"scanned":summary,
                            "remedy":if hits.is_empty() {Value::Null} else {json!("remove each named object from the history being released (or correct the trusted scan list if a hit is not forbidden), bind the corrected revision or list, and scan again")}})
                    }
                };
                o.evidence
                    .push(self.environment.document("history/scan.json", &report)?);
            }
            _ => return Err(format!("{} writes to a destination", self.kind.name())),
        }
        Ok(Readback::Observed(o))
    }
}
fn objects_of(mut child: Child) -> Result<Objects, String> {
    let input = child.stdin.take();
    let output = child.stdout.take();
    let objects = |output| Objects {
        child,
        input,
        output: BufReader::new(output),
    };
    match output {
        Some(output) => Ok(objects(output)),
        None => Err("object reader without output".into()),
    }
}

// ---------------------------------------------------------------------------------------------
// Writes: push, tag, replace, delete.

/// One reading of a destination: every ref it advertises, fetched with the objects they reach
/// in one fetch into a fresh store under a private namespace. Every decision rests on what this
/// fetch received. Refs the remote does not advertise are not seen.
#[derive(Debug)]
struct Snapshot {
    dir: tempfile::TempDir,
    store: PathBuf,
    /// Every fetched ref by the bytes of its name, as `git` printed them.
    refs: BTreeMap<Vec<u8>, String>,
}
const READ_NAMESPACE: &str = "refs/critx-read/";

impl Git {
    /// The sealed update record, through custody, checked against the destination and the
    /// frozen states.
    fn record(
        &self,
        round: &RoundCapture,
        claim: &Claim,
        refs: &[String],
    ) -> Result<(usize, UpdateRecord), String> {
        let sealed = &claim.intent.sealed;
        let step = Some(claim.intent.step.as_str());
        let (index, body) = record_in(sealed, UPDATE_FORMAT, |i| {
            let member = sealed.get(i).ok_or("a sealed member is missing")?;
            self.environment.frozen(round, step, member)
        })?;
        Ok((
            index,
            self.updates_from(claim, refs, &body, round.membership.follows.is_some())?,
        ))
    }
    fn updates_from(
        &self,
        claim: &Claim,
        refs: &[String],
        body: &[u8],
        following: bool,
    ) -> Result<UpdateRecord, String> {
        let record: UpdateRecord = serde_json::from_slice(body)
            .map_err(|e| format!("{e}; seal a closed {UPDATE_FORMAT} record"))?;
        if record.format != UPDATE_FORMAT {
            return Err(format!("seal a {UPDATE_FORMAT} record"));
        }
        if record.updates.iter().map(|u| &u.reference).ne(refs.iter()) {
            return Err("the sealed update names other refs than the destination".into());
        }
        for u in &record.updates {
            self.check_update(u)?;
        }
        let replaced_tips = record
            .updates
            .iter()
            .filter(|u| u.old.is_some() && u.old != u.new)
            .filter_map(|u| u.old.as_ref());
        let replaced_ok = if self.kind == Kind::Replace {
            !record.replaced.is_empty()
                && record.replaced.iter().all(|c| oid(c))
                && replaced_tips
                    .into_iter()
                    .all(|tip| record.replaced.contains(tip))
        } else {
            record.replaced.is_empty()
        };
        if !replaced_ok {
            return Err(
                "a replacement lists every commit it replaces, every old tip included; other writes list none"
                    .into(),
            );
        }
        let old: Vec<RefValue> = record
            .updates
            .iter()
            .map(|u| (u.reference.clone(), u.old.clone()))
            .collect();
        let new: Vec<RefValue> = record
            .updates
            .iter()
            .map(|u| (u.reference.clone(), u.new.clone()))
            .collect();
        let already_found = following
            && self.kind == Kind::Push
            && claim.intent.before.as_ref() == Some(&claim.intent.after);
        if (!already_found && refs_state(&old) != claim.intent.before)
            || refs_digest(&new) != claim.intent.after
        {
            return Err(
                "the sealed update does not match the frozen precondition and intended state"
                    .into(),
            );
        }
        Ok(record)
    }
    /// One update's shape. No kind moves a tag: a tag is created on absence by `git.tag` and
    /// removed by `ref.delete`.
    fn check_update(&self, u: &Update) -> Result<(), String> {
        check_ref(&u.reference)?;
        if [&u.old, &u.new, &u.peeled]
            .into_iter()
            .flatten()
            .any(|v| !oid(v))
        {
            return Err(format!("name full object identifiers for {}", u.reference));
        }
        if u.reference.starts_with("refs/tags/") && !matches!(self.kind, Kind::Tag | Kind::Delete) {
            return Err(format!(
                "{} is a tag; create it with git.tag where none exists and remove it with ref.delete",
                u.reference
            ));
        }
        if u.reference.starts_with("refs/tags/") && u.old.is_some() && u.new.is_some() {
            return Err(format!(
                "{} is a tag and is never moved; create a tag where none exists with git.tag, or remove it with ref.delete",
                u.reference
            ));
        }
        let shape = match self.kind {
            Kind::Tag => u.old.is_none() && u.new.is_some(),
            Kind::Delete => u.old.is_some() && u.new.is_none(),
            _ => u.new.is_some(),
        };
        if !shape {
            return Err(match self.kind {
                Kind::Tag => format!(
                    "{} is created once at a fixed object and never moved",
                    u.reference
                ),
                Kind::Delete => format!("{} deletes an existing ref", u.reference),
                _ => format!("{} names the object to write", u.reference),
            });
        }
        Ok(())
    }
    /// Fetch current branch values for the reviewed lease of a following release.
    pub(crate) fn branch_values(
        &self,
        round: &RoundCapture,
        source: &str,
        target: &critx_state::release::Target,
    ) -> Result<Vec<RefValue>, String> {
        let refs = coordinate_refs(Kind::Push, &target.coordinate)?;
        let snapshot = self.snapshot(round, source, self.environment.host(&target.service)?)?;
        Ok(refs
            .into_iter()
            .map(|name| {
                let value = snapshot.refs.get(name.as_bytes()).cloned();
                (name, value)
            })
            .collect())
    }

    /// Fetch every advertised ref of the destination with its objects, once, into a fresh store.
    fn snapshot(
        &self,
        round: &RoundCapture,
        source: &str,
        host: &Host,
    ) -> Result<Snapshot, String> {
        let base = self.environment.scratch(round, source)?;
        fs::create_dir_all(&base).map_err(err)?;
        let dir = tempfile::Builder::new()
            .prefix("read-")
            .tempdir_in(&base)
            .map_err(err)?;
        let store = dir.path().join("read.git");
        let gd = git_dir(&store);
        // Prefer reftable so non-UTF-8 remote ref names do not fail loose-file creation
        // (`EILSEQ`) on UTF-8-enforcing filesystems such as macOS APFS.
        if !self
            .run(&[&gd, "init", "--bare", "--quiet", "--ref-format=reftable"])?
            .success()
        {
            self.text(&[&gd, "init", "--bare", "--quiet"])?;
        }
        let namespace = format!("+refs/*:{READ_NAMESPACE}*");
        self.text(&[
            &gd,
            "fetch",
            "--quiet",
            "--no-tags",
            "--no-write-fetch-head",
            "--",
            &host.git,
            &namespace,
        ])?;
        let listing = self.run(&[
            &gd,
            "for-each-ref",
            "--format=%(objectname) %(refname)",
            READ_NAMESPACE,
        ])?;
        if !listing.success() {
            return Err(listing.failure("git for-each-ref"));
        }
        let mut refs = BTreeMap::new();
        for (object, name) in ref_lines(&listing.stdout, 2)? {
            let name = name
                .strip_prefix(READ_NAMESPACE.as_bytes())
                .ok_or("a ref outside the reading's namespace")?;
            let mut full = b"refs/".to_vec();
            full.extend_from_slice(name);
            refs.insert(full, object.first().cloned().unwrap_or_default());
        }
        Ok(Snapshot { dir, store, refs })
    }
    /// What the fetched snapshot shows for a write that holds its intended values: the type of
    /// each fetched value, what a tag peels to, that a push moved forward, and that no fetched
    /// ref reaches a commit a replacement replaces.
    fn check_snapshot(&self, snapshot: &Snapshot, record: &UpdateRecord) -> Result<Value, String> {
        let gd = git_dir(&snapshot.store);
        let mut checks = Vec::new();
        for u in &record.updates {
            let held = snapshot.refs.get(u.reference.as_bytes());
            if held != u.new.as_ref() {
                return Err(format!(
                    "{} as fetched is not the intended object",
                    u.reference
                ));
            }
            let Some(new) = held else {
                checks.push(format!("{} absent", u.reference));
                continue;
            };
            let kind = self.text(&[&gd, "cat-file", "-t", new])?;
            let expected = if self.kind == Kind::Tag {
                "tag"
            } else {
                "commit"
            };
            if kind.trim() != expected {
                return Err(format!(
                    "{} holds a {} where a {expected} was sealed",
                    u.reference,
                    kind.trim()
                ));
            }
            checks.push(format!("{} {expected}", u.reference));
            if self.kind == Kind::Tag {
                let peeled =
                    self.text(&[&gd, "rev-parse", "--verify", &format!("{new}^{{commit}}")])?;
                if let Some(expected) = &u.peeled
                    && peeled.trim() != expected
                {
                    return Err(format!(
                        "{} peels to {} instead of {expected}",
                        u.reference,
                        peeled.trim()
                    ));
                }
                checks.push(format!("{} peels to {}", u.reference, peeled.trim()));
            }
            if let (Kind::Push, Some(old)) = (self.kind, &u.old) {
                if old == new {
                    return Err(format!(
                        "{} names the same old and new object; seal a distinct forward move",
                        u.reference
                    ));
                }
                if !self
                    .run(&[&gd, "merge-base", "--is-ancestor", old, new])?
                    .success()
                {
                    return Err(format!("{} did not move forward from {old}", u.reference));
                }
                checks.push(format!("{} descends from {old}", u.reference));
            }
        }
        if self.kind == Kind::Replace {
            let reachable: BTreeSet<String> = self
                .text(&[&gd, "rev-list", "--all"])?
                .lines()
                .map(str::to_owned)
                .collect();
            for commit in &record.replaced {
                if reachable.contains(commit) {
                    let holders: Vec<String> = snapshot
                        .refs
                        .iter()
                        .filter(|(_, value)| {
                            self.run(&[&gd, "merge-base", "--is-ancestor", commit, value])
                                .is_ok_and(|o| o.success())
                        })
                        .map(|(name, _)| name_shown(name))
                        .collect();
                    return Err(format!(
                        "{} still reach the replaced commit {commit}; delete or replace them",
                        holders.join(", ")
                    ));
                }
            }
            checks.push(format!(
                "no fetched ref reaches any of the {} replaced commits",
                record.replaced.len()
            ));
        }
        Ok(json!({"format":"critx.git-verification/2","checks":checks}))
    }
    /// Stage the push for this claim in a fresh snapshot's store: the sealed objects fetched from
    /// the sealed bundle, and the arguments of the one request `send` makes.
    fn stage(
        &self,
        round: &RoundCapture,
        claim: &Claim,
        snapshot: Snapshot,
        record: (usize, &UpdateRecord),
        host: &Host,
    ) -> Result<(), String> {
        let gd = git_dir(&snapshot.store);
        let (index, record) = record;
        if record.updates.iter().any(|u| u.new.is_some()) {
            let sealed = &claim.intent.sealed;
            let others: Vec<usize> = (0..sealed.len()).filter(|i| *i != index).collect();
            let [objects] = others.as_slice() else {
                return Err(
                    "seal one complete git bundle of the objects beside the update record".into(),
                );
            };
            let member = sealed.get(*objects).ok_or("the sealed bundle is missing")?;
            let body = self
                .environment
                .frozen(round, Some(claim.intent.step.as_str()), member)?;
            let bundle = snapshot.dir.path().join("sealed.bundle");
            fs::write(&bundle, body).map_err(err)?;
            let bundle_text = bundle.display().to_string();
            self.text(&[
                &gd,
                "fetch",
                "--quiet",
                "--no-tags",
                "--no-write-fetch-head",
                "--",
                &bundle_text,
                "+refs/*:refs/critx-sealed/*",
            ])?;
            for u in &record.updates {
                if let Some(new) = &u.new
                    && !self.run(&[&gd, "cat-file", "-e", new])?.success()
                {
                    return Err(format!("the sealed bundle lacks {new} for {}", u.reference));
                }
                if self.kind == Kind::Tag && round.membership.follows.is_some() {
                    let new = u.new.as_deref().ok_or("missing tag object")?;
                    let peeled =
                        self.text(&[&gd, "rev-parse", "--verify", &format!("{new}^{{commit}}")])?;
                    if self.text(&[&gd, "cat-file", "-t", new])?.trim() != "tag"
                        || Some(peeled.trim()) != u.peeled.as_deref()
                    {
                        return Err("the sealed tag object does not identify its reviewed commit; no tag created".into());
                    }
                }
                if let (Kind::Push, Some(old), Some(new)) = (self.kind, &u.old, &u.new)
                    && (old == new
                        || !self
                            .run(&[&gd, "merge-base", "--is-ancestor", old, new])?
                            .success())
                {
                    return Err(format!(
                        "{}: {new} must be a strict descendant of {old}; no push started",
                        u.reference
                    ));
                }
            }
        }
        let mut args: Vec<String> = vec![
            gd,
            "push".into(),
            "--atomic".into(),
            "--porcelain".into(),
            "--no-verify".into(),
            "--no-follow-tags".into(),
        ];
        for u in &record.updates {
            args.push(format!(
                "--force-with-lease={}:{}",
                u.reference,
                u.old.as_deref().unwrap_or("")
            ));
        }
        args.push("--".into());
        args.push(host.git.clone());
        for u in &record.updates {
            args.push(match &u.new {
                Some(new) => format!("{new}:{}", u.reference),
                None => format!(":{}", u.reference),
            });
        }
        let staged = Staged {
            fence: claim.fence,
            _dir: snapshot.dir,
            cwd: self.environment.workdir()?.to_path_buf(),
            args: args.into_iter().map(OsString::from).collect(),
        };
        self.staged
            .lock()
            .map_err(|_poisoned| "staging lock poisoned".to_owned())?
            .insert(
                (round.membership.round.clone(), claim.intent.step.clone()),
                staged,
            );
        Ok(())
    }
    fn observe_write(
        &self,
        round: &RoundCapture,
        source: &str,
        claim: &Claim,
    ) -> Result<Readback, String> {
        let target = claim
            .intent
            .target
            .as_ref()
            .ok_or_else(|| format!("{} writes to a bound destination", self.kind.name()))?;
        let refs = coordinate_refs(self.kind, &target.coordinate)?;
        let host = self.environment.host(&target.service)?;
        // A malformed or tag-moving update is refused before anything is read or sent.
        let (_, record) = self.record(round, claim, &refs)?;
        let snapshot = self.snapshot(round, source, host)?;
        let values: Vec<RefValue> = refs
            .iter()
            .map(|r| (r.clone(), snapshot.refs.get(r.as_bytes()).cloned()))
            .collect();
        let fetched: Vec<(String, &String)> = snapshot
            .refs
            .iter()
            .map(|(name, object)| (name_shown(name), object))
            .collect();
        let proof = self.environment.document(
            "git/reading.json",
            &json!({"format":"critx.git-reading/3","service":target.service,"refs":values,
                "fetched":fetched}),
        )?;
        if refs_digest(&values) == claim.intent.after {
            let report = self.check_snapshot(&snapshot, &record)?;
            self.check_scanned_tip(round, source, &record)?;
            self.check_delivered_history(round, target, &refs, &snapshot)?;
            let mut o = Self::observation(claim, Outcome::Correspondence);
            o.state = Some(claim.intent.after.clone());
            o.evidence = vec![
                proof,
                self.environment
                    .document("git/verification.json", &report)?,
            ];
            if Self::attributed(round, claim) {
                o.outcome = Outcome::Applied;
                o.correlation = claim
                    .intent
                    .request
                    .clone()
                    .unwrap_or_else(|| claim.intent.effect.to_string());
            }
            return Ok(Readback::Observed(o));
        }
        // A reading never prepares: the host calls `prepare` in the claim's own delivery.
        Ok(Readback::Before {
            state: refs_state(&values),
            proof,
            withheld: None,
        })
    }
    fn check_scanned_tip(
        &self,
        round: &RoundCapture,
        source: &str,
        record: &UpdateRecord,
    ) -> Result<(), String> {
        if matches!(self.kind, Kind::Push | Kind::Tag) && round.membership.follows.is_some() {
            for u in &record.updates {
                if !scanned_tip(
                    &self.environment,
                    round,
                    source,
                    if self.kind == Kind::Tag {
                        u.peeled.as_deref()
                    } else {
                        u.new.as_deref()
                    }
                    .ok_or("missing reviewed commit")?,
                )? {
                    return Err(
                        "the new object is not the scanned tip of this source; no push started"
                            .into(),
                    );
                }
            }
        }
        Ok(())
    }

    fn check_delivered_history(
        &self,
        round: &RoundCapture,
        target: &critx_state::release::Target,
        refs: &[String],
        snapshot: &Snapshot,
    ) -> Result<(), String> {
        if self.kind == Kind::Push
            && let Some(a) = &round.predecessor
        {
            for (id, m) in &a.membership.steps {
                if m.kind != "git.push"
                    || m.target.as_ref().is_none_or(|t| {
                        t.service != target.service || t.coordinate != target.coordinate
                    })
                {
                    continue;
                }
                let Some(row) = a.write_row(id) else { continue };
                let (Some(prior), Some(_)) = (row.claim, row.settlement) else {
                    continue;
                };
                let (_, update) = self.record(a, prior, refs)?;
                for u in &update.updates {
                    let delivered = u
                        .new
                        .as_deref()
                        .ok_or("restore the delivered branch object")?;
                    let base = snapshot.refs.get(u.reference.as_bytes()).ok_or(
                        "the delivered branch is absent; restore its history before advancing it",
                    )?;
                    if !self
                        .run(&[
                            &git_dir(&snapshot.store),
                            "merge-base",
                            "--is-ancestor",
                            delivered,
                            base,
                        ])?
                        .success()
                    {
                        return Err(
                            "the destination diverged from the delivered history; no push started"
                                .into(),
                        );
                    }
                }
            }
        }
        Ok(())
    }

    /// The host's `prepare` in the claim's own delivery: a fresh snapshot of the destination,
    /// which must still show the frozen precondition, the sealed objects fetched into it, and the
    /// push's arguments, so that the hand-over is followed by the push alone.
    fn prepare_write(
        &self,
        round: &RoundCapture,
        source: &str,
        claim: &Claim,
    ) -> Result<(), String> {
        let target = claim
            .intent
            .target
            .as_ref()
            .ok_or_else(|| format!("{} writes to a bound destination", self.kind.name()))?;
        let refs = coordinate_refs(self.kind, &target.coordinate)?;
        let host = self.environment.host(&target.service)?;
        let (index, record) = self.record(round, claim, &refs)?;
        if self.kind == Kind::Push && claim.intent.before.as_ref() == Some(&claim.intent.after) {
            return Err(
                "this branch was already at the reviewed commit; read it again, do not send".into(),
            );
        }
        self.check_scanned_tip(round, source, &record)?;
        let snapshot = self.snapshot(round, source, host)?;
        self.check_delivered_history(round, target, &refs, &snapshot)?;
        let values: Vec<RefValue> = refs
            .iter()
            .map(|r| (r.clone(), snapshot.refs.get(r.as_bytes()).cloned()))
            .collect();
        if refs_state(&values) != claim.intent.before {
            return Err(
                "the destination no longer shows the frozen precondition; nothing was prepared"
                    .into(),
            );
        }
        self.stage(round, claim, snapshot, (index, &record), host)
    }
    /// The one push prepared at this claim's reading.
    fn send_write(&self, round: &RoundCapture, claim: &Claim) -> Result<Sent, String> {
        let staged = self
            .staged
            .lock()
            .map_err(|_poisoned| "staging lock poisoned".to_owned())?
            .remove(&(round.membership.round.clone(), claim.intent.step.clone()))
            .filter(|s| s.fence == claim.fence)
            .ok_or("this claim's reading prepared no push; nothing was sent")?;
        let out = self
            .git()?
            .run("git", &staged.cwd, &staged.args, &[], None)?;
        let lines: Vec<String> = out
            .text()
            .lines()
            .filter(|l| l.contains('\t'))
            .map(str::to_owned)
            .collect();
        let flags: Vec<char> = lines.iter().filter_map(|l| l.chars().next()).collect();
        let refs = claim
            .intent
            .target
            .as_ref()
            .map_or(0, |t| t.coordinate.split(' ').count());
        if out.success()
            && !flags.is_empty()
            && flags
                .iter()
                .all(|f| matches!(f, ' ' | '+' | '-' | '*' | '='))
        {
            return Ok(Sent::Accepted {
                correlation: claim.intent.effect.to_string(),
            });
        }
        if !out.success() && flags.len() == refs && flags.iter().all(|f| *f == '!') {
            // The destination's own answer: no ref changed. Git states no wait, so the adapter's
            // own wait for a missing one applies: one millisecond, as it always was.
            let proof = self.environment.document(
                "git/refused.json",
                &json!({"format":"critx.git-push-refusal/1","porcelain":lines,
                    "stderr":String::from_utf8_lossy(&out.stderr)}),
            )?;
            return Ok(Sent::Refused { proof, wait_ms: 1 });
        }
        Ok(Sent::Unknown)
    }
}

impl Adapter for Git {
    fn identity(&self) -> Digest {
        self.environment.identity("git", self.kind.name())
    }
    fn observe(
        &self,
        round: &RoundCapture,
        params: &Parameters,
        claim: &Claim,
        _moment: &Moment,
    ) -> Result<Readback, String> {
        let source = self.kind_for(params)?;
        match self.kind {
            Kind::Project | Kind::Scan => self.observe_read(round, source, claim),
            _ => self.observe_write(round, source, claim),
        }
    }
    fn prepare(
        &self,
        round: &RoundCapture,
        params: &Parameters,
        claim: &Claim,
        _reading: &Bytes,
        _sealed: &mut [File],
    ) -> Result<(), String> {
        let source = self.kind_for(params)?;
        match self.kind {
            Kind::Project | Kind::Scan => Err(format!("{} sends nothing", self.kind.name())),
            _ => {
                // Whatever an earlier delivery of this step left is discarded first.
                if let Ok(mut staged) = self.staged.lock() {
                    staged.remove(&(round.membership.round.clone(), claim.intent.step.clone()));
                }
                self.prepare_write(round, source, claim)
            }
        }
    }
    fn release(&self, round: &RoundCapture, claim: &Claim) {
        self.discard(round, claim);
    }
    /// The one push prepared at the claim's reading. The sealed handles were checked by the host
    /// against the same references whose bytes the reading staged through custody.
    fn send(
        &self,
        round: &RoundCapture,
        params: &Parameters,
        claim: &Claim,
        _sealed: &mut [File],
    ) -> Result<Sent, String> {
        self.kind_for(params)?;
        match self.kind {
            Kind::Project | Kind::Scan => Err(format!("{} sends nothing", self.kind.name())),
            _ => self.send_write(round, claim),
        }
    }
}

/// Build the projection of `source` for this round exactly as `history.project` does and return
/// its state digest (the step's intended state) and the store that holds it. A resolver seals the
/// projected objects from that store.
/// # Errors
/// The projection cannot be built.
pub fn projection(
    environment: &Arc<Environment>,
    round: &RoundCapture,
    source: &str,
) -> Result<(Digest, PathBuf), String> {
    let git = Git::new(Kind::Project, environment.clone());
    let (inventory, store) = git.project(round, source)?;
    Ok((inventory_digest(&inventory)?.0, store))
}
