//! Crate packages of a release.
//!
//! `lock.resolve` seals one member at a time on this machine, offline and in provider order, under
//! the production registry's logical identity: it packages the member's normalized manifest,
//! resolves its standalone distribution lock against the providers this round already sealed,
//! verifies the unpacked package `--locked --offline` without sibling overrides, and enters the
//! final archive's checksum and bytes in the staging registry for the next consumer.
//!
//! `crate.upload` streams a sealed archive with its registry metadata frame, unchanged, to a
//! registry that never replaces an existing version, and reads the index, the registry's own
//! answer for the version where it gives one, and the download to tell what arrived. It sends
//! nothing until every `lock.resolve` of the round is sealed, and only the sealed bytes. A second
//! arrival of the same upload is harmless because the registry refuses to replace a version; the
//! maintainers assume that nobody deletes a crate while a publication of it is in progress.
//!
//! Its transports are programs bound by path and digest; the adapter builds their arguments.
//! Cargo runs only in a staging directory with no Cargo configuration in it or above it.
use super::{Adapter, Moment, NativeActivities, Parameters, Readback, Sent, Unit, cargo::Params};
use critx_state::release::{Category, Claim, Observation, Outcome, Reason, RoundCapture};
use critx_wire::{Bytes, Digest, Key, canonical_json_bytes};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Display,
    fs,
    io::{Read, Seek, Write},
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    sync::Arc,
};

/// The logical identity a lock names for the production registry.
pub const CRATES_IO: &str = "registry+https://github.com/rust-lang/crates.io-index";
const ADAPTER: &str = "critx-workflow.release-target/1";
const USER_AGENT: &str = "critx-workflow release adapter";
/// The largest archive an upload sends; the adapter holds it in memory to send what it checked.
pub const MAX_ARCHIVE: u64 = crate::package_archive::MAX_PACKAGE_ARCHIVE_BYTES;

/// A bound address: `SCHEME://AUTHORITY/PATH` with the bound scheme, an authority of host and
/// port only (no user information), and no fragment, whitespace or control character. Such a
/// value never begins with `-`, and nothing in it can form a credential.
/// # Errors
/// The address does not have that form; the message names it.
pub fn address(url: &str, scheme: &str) -> Result<(), String> {
    let refuse = |why: &str| {
        Err(format!(
            "the bound address {url} {why}; bind it as {scheme}://HOST[:PORT]/PATH"
        ))
    };
    let Some(rest) = url.strip_prefix(scheme).and_then(|r| r.strip_prefix("://")) else {
        return refuse(&format!("does not use the bound scheme {scheme}"));
    };
    if url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return refuse("contains whitespace or a control character");
    }
    if url.contains('#') {
        return refuse("carries a fragment");
    }
    let authority = rest.split(['/', '?']).next().unwrap_or_default();
    if authority.is_empty() {
        return refuse("has no plain host and port");
    }
    if let Some(c) = authority
        .chars()
        .find(|c| !c.is_ascii_alphanumeric() && !matches!(c, '.' | '-' | ':' | '[' | ']'))
    {
        return refuse(if c == '@' {
            "carries user information"
        } else {
            "has no plain host and port"
        });
    }
    Ok(())
}
/// A value from an index, a provider or a record that goes into a request's path or a program's
/// argument: letters, digits, `.`, `_`, `+`, `-`, at most 128 characters, never starting with
/// `-` or `.`.
/// # Errors
/// The value has another form; the message names what it is.
pub fn segment<'v>(value: &'v str, what: &str) -> Result<&'v str, String> {
    let fits = !value.is_empty()
        && value.len() <= 128
        && value
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric())
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '+' | '-'));
    if fits {
        Ok(value)
    } else {
        Err(format!(
            "{what} has a form that cannot be read; read it again later"
        ))
    }
}

/// A hook a test sets to act between the check of the sealed bytes and the request, for the
/// staging directory it names.
#[cfg(test)]
pub(crate) type Seam = (PathBuf, Box<dyn Fn() + Send>);
#[cfg(test)]
pub(crate) static BEFORE_REQUEST: std::sync::Mutex<Vec<Seam>> = std::sync::Mutex::new(Vec::new());

pub(crate) fn text(e: impl Display) -> String {
    e.to_string()
}

/// A file bound by its path and the SHA-256 of its bytes: a transport program, an approved
/// archive or a retained statement. Every use reads and checks the digest first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pinned {
    pub path: PathBuf,
    pub sha256: Digest,
}
impl Pinned {
    /// # Errors
    /// The file cannot be read, or its bytes differ from the binding.
    pub fn check(&self) -> Result<(), String> {
        let shown = self.path.display();
        let unread = |e: std::io::Error| format!("cannot read the bound file {shown}: {e}");
        let found =
            Digest::from_reader(fs::File::open(&self.path).map_err(unread)?).map_err(unread)?;
        if found != self.sha256 {
            return Err(format!(
                "the file at {shown} has digest {found}, not the bound {}; restore the bound file or bind this one",
                self.sha256
            ));
        }
        Ok(())
    }
    /// A command for this program after its digest was checked, with an empty environment and
    /// no standard input.
    /// # Errors
    /// As [`Pinned::check`].
    pub fn command(&self) -> Result<Command, String> {
        self.check()?;
        let mut c = Command::new(&self.path);
        c.env_clear().stdin(Stdio::null());
        Ok(c)
    }
}

/// Provider evidence kept by the SHA-256 of its bytes. An observation names it by reference.
#[derive(Debug, Clone)]
pub struct Evidence(PathBuf);
impl Evidence {
    #[must_use]
    pub fn new(dir: PathBuf) -> Self {
        Self(dir)
    }
    /// Keep `body` and return its reference under the logical `key`.
    /// # Errors
    /// An empty body names no bytes and is never kept; the key or the directory can be invalid.
    pub fn keep(&self, key: &str, body: &[u8]) -> Result<Bytes, String> {
        if body.is_empty() {
            return Err(format!("{key} names no bytes"));
        }
        let reference = Bytes::of(Key::parse(key).map_err(text)?, body);
        let path = self.0.join(reference.sha256.as_str());
        if regular(&path).is_some_and(|kept| kept == body) {
            return Ok(reference);
        }
        write_atomic(&path, body)?;
        Ok(reference)
    }
    /// The kept bytes of a reference: a regular file of its length and digest, or nothing.
    #[must_use]
    pub fn read(&self, reference: &Bytes) -> Option<Vec<u8>> {
        regular(&self.0.join(reference.sha256.as_str()))
            .filter(|b| &Bytes::of(reference.key.clone(), b) == reference)
    }
}

/// The bytes of a regular file, never of a link, a directory or anything else.
#[must_use]
pub fn regular(path: &Path) -> Option<Vec<u8>> {
    fs::symlink_metadata(path)
        .ok()
        .filter(fs::Metadata::is_file)
        .and_then(|_| fs::read(path).ok())
}

/// Write `body` to a temporary name beside `path` and rename it into place.
/// # Errors
/// The directory cannot be created or the file cannot be written or renamed.
pub fn write_atomic(path: &Path, body: &[u8]) -> Result<(), String> {
    let dir = path.parent().ok_or("a file needs a directory")?;
    fs::create_dir_all(dir).map_err(text)?;
    let mut t = tempfile::NamedTempFile::new_in(dir).map_err(text)?;
    t.write_all(body)
        .and_then(|()| t.as_file().sync_all())
        .map_err(text)?;
    t.persist(path).map_err(|e| text(e.error))?;
    Ok(())
}

/// One HTTP exchange as the bound `curl` reported it.
#[derive(Debug, Clone)]
pub struct Response {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    /// The final response's status line and headers exactly as received.
    pub head: Vec<u8>,
}
impl Response {
    #[must_use]
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .rev()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
    /// The provider's answer as received: its status line and headers, a blank line, its body.
    #[must_use]
    pub fn record(&self) -> Vec<u8> {
        let mut out = self.head.clone();
        out.extend_from_slice(b"\r\n\r\n");
        out.extend_from_slice(&self.body);
        out
    }
    /// The body as JSON.
    /// # Errors
    /// The body is not JSON.
    pub fn json(&self) -> Result<Value, String> {
        serde_json::from_slice(&self.body).map_err(text)
    }
}

/// A request body, written to `curl`'s standard input.
pub type Body<'b> = &'b mut dyn FnMut(&mut dyn Write) -> std::io::Result<()>;

/// HTTP through the bound `curl` with one fixed argument shape: no configuration file, no
/// redirect unless asked, a time limit, response headers and body to private files.
#[derive(Debug, Clone, Copy)]
pub struct Curl<'a> {
    pub program: &'a Pinned,
    pub timeout_seconds: u32,
    /// A file holding one `Authorization: ...` header line, read by `curl` itself.
    pub authorization: Option<&'a Path>,
    /// The scratch directory every call runs in and keeps its private files in.
    pub scratch: &'a Path,
}
impl Curl<'_> {
    /// # Errors
    /// The program differs from its binding or the exchange did not complete.
    pub fn get(&self, url: &str, headers: &[String], follow: bool) -> Result<Response, String> {
        self.exchange(url, "GET", headers, follow, None)
    }
    /// Send `body` with `method`; `write` streams it to `curl`'s standard input.
    /// # Errors
    /// The program differs from its binding or the exchange did not complete; then the request
    /// may or may not have reached the provider.
    pub fn send(
        &self,
        url: &str,
        method: &str,
        headers: &[String],
        write: Body<'_>,
    ) -> Result<Response, String> {
        self.exchange(url, method, headers, false, Some(write))
    }
    fn exchange(
        &self,
        url: &str,
        method: &str,
        headers: &[String],
        follow: bool,
        write: Option<Body<'_>>,
    ) -> Result<Response, String> {
        if !(url.starts_with("https://") || url.starts_with("http://")) {
            return Err(format!("{url} is not an address; nothing was requested"));
        }
        fs::create_dir_all(self.scratch).map_err(text)?;
        let dir = tempfile::tempdir_in(self.scratch).map_err(text)?;
        let (head, body) = (dir.path().join("head"), dir.path().join("body"));
        let mut c = self.program.command()?;
        c.current_dir(dir.path())
            .args([
                "--disable",
                "--silent",
                "--show-error",
                "--proto",
                "=http,https",
            ])
            .args(["--max-time", &self.timeout_seconds.to_string()])
            .args(["--user-agent", USER_AGENT, "--header", "Expect:"])
            .arg("--dump-header")
            .arg(&head)
            .arg("--output")
            .arg(&body)
            .args(["--write-out", "%{http_code}", "--request", method]);
        if follow {
            c.args(["--location", "--max-redirs", "3", "--proto-redir", "=https"]);
        }
        for h in headers {
            c.args(["--header", h]);
        }
        if let Some(file) = self.authorization {
            c.arg("--header").arg(format!("@{}", file.display()));
        }
        if write.is_some() {
            c.args(["--data-binary", "@-"]).stdin(Stdio::piped());
        }
        c.arg("--url")
            .arg(url)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = c.spawn().map_err(text)?;
        if let Some(write) = write {
            let mut stdin = child.stdin.take().ok_or("curl has no standard input")?;
            let written = write(&mut stdin);
            drop(stdin);
            if let Err(e) = written {
                let _ = child.wait();
                return Err(format!(
                    "the request body was not fully handed to curl: {e}"
                ));
            }
        }
        let out = child.wait_with_output().map_err(text)?;
        if !out.status.success() {
            return Err(format!(
                "curl ended with {}: {}",
                out.status,
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
        let status = String::from_utf8_lossy(&out.stdout)
            .trim()
            .parse()
            .map_err(text)?;
        let raw = fs::read_to_string(&head).map_err(text)?;
        let block = raw
            .split("\r\n\r\n")
            .filter(|b| b.starts_with("HTTP/"))
            .last()
            .unwrap_or_default();
        let headers = block
            .lines()
            .skip(1)
            .filter_map(|l| l.split_once(':'))
            .map(|(k, v)| (k.trim().to_owned(), v.trim().to_owned()))
            .collect();
        Ok(Response {
            status,
            headers,
            body: fs::read(&body).map_err(text)?,
            head: block.as_bytes().to_vec(),
        })
    }
}

/// An observation of `claim` with no evidence yet.
#[must_use]
pub fn observation(claim: &Claim, outcome: Outcome) -> Observation {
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

/// Why a check before a send stopped: a refusal before the send, with its category and the
/// adapter's words for it, or a reading that failed.
#[derive(Debug)]
pub enum Gate {
    Refused(Category, String),
    Unread(String),
}
impl From<String> for Gate {
    fn from(e: String) -> Self {
        Self::Unread(e)
    }
}

/// The digest of the canonical JSON of `value`.
/// # Errors
/// The value cannot be encoded canonically.
pub fn canonical(value: &Value) -> Result<Vec<u8>, String> {
    canonical_json_bytes(value).map_err(text)
}

/// The identity of an adapter: its kind and every bound value, secrets excluded (a binding names
/// files, never their secret contents).
#[must_use]
pub fn identity(kind: &str, binding: &impl Serialize) -> Digest {
    let body = json!({"adapter": ADAPTER, "kind": kind, "binding": binding});
    Digest::from_bytes(&canonical(&body).unwrap_or_else(|_unencodable| kind.as_bytes().to_vec()))
}

/// The wait a registry states with a rate-limit answer, as a duration in milliseconds, as it
/// stated it: a stated zero stays zero, and the host then holds the write as uncertain. The host
/// adds a positive wait to the ledger's time when it records the refusal. An absent or
/// non-numeric `Retry-After` states no wait.
#[must_use]
pub fn wait(response: &Response) -> Option<u64> {
    let seconds: u64 = response.header("retry-after")?.trim().parse().ok()?;
    Some(seconds.saturating_mul(1000))
}

/// The operator's binding of the package adapters. It names files, never secret contents.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Binding {
    pub cargo: Pinned,
    pub rustc: Pinned,
    pub tar: Pinned,
    pub curl: Pinned,
    /// `PATH` for Cargo's linker and `tar`'s decompressor; nothing else of the caller's
    /// environment reaches a program.
    pub search_path: String,
    /// The production registry's logical identity, as every distribution lock names it.
    pub identity: String,
    /// The staging root: `registry/` (a local registry standing in for the production one),
    /// `work/`, `sealed/` and `evidence/`. It must not lie inside a Cargo workspace.
    pub staging: PathBuf,
    /// Each unit the round names, bound to its checkout manifest and package name.
    pub units: BTreeMap<String, Member>,
    /// Approved upstream archives that seed the staging registry.
    #[serde(default)]
    pub upstream: Vec<Approved>,
    pub registry: Registry,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Member {
    pub manifest: PathBuf,
    pub package: String,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Approved {
    pub name: String,
    pub version: String,
    pub archive: Pinned,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Registry {
    /// The stable service identity the round's bindings give this registry.
    pub service: String,
    /// The scheme of every address of this registry, `https` for a production registry.
    pub scheme: String,
    /// The sparse index base URL, ending in `/`.
    pub index: String,
    /// The registry's API base, as its index configuration names it.
    pub api: String,
    /// The download location, as the index configuration names it. A reading whose index names
    /// another could not be read.
    pub download: String,
    /// The account that must own a crate before a version of it is sent.
    pub owner: String,
    /// A file with one `Authorization: ...` header line for uploads; never in a test.
    #[serde(default)]
    pub authorization: Option<PathBuf>,
    pub timeout_seconds: u32,
    /// The registry answers `GET API/api/v1/crates/NAME/VERSION` for a version it holds, apart
    /// from its index. A reading then asks it as well: a version the registry reports while its
    /// index does not serve it yet could not be read.
    #[serde(default)]
    pub version_api: bool,
    pub versions: Versions,
}
/// Whether the registry replaces an existing version on a second upload, and where that is
/// stated: `basis` is the operator's retained copy of the registry's own statement of the rule.
/// A registry's deletion policy is not part of it: the maintainers assume that nobody deletes a
/// crate while a publication of it is in progress.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Versions {
    pub replace: bool,
    pub basis: Pinned,
}

/// The Cargo configuration files Cargo discovers from its working directory and every ancestor,
/// with the toolchain files a toolchain selector reads.
pub const CARGO_CONFIGURATION: &[&str] = &[
    ".cargo/config.toml",
    ".cargo/config",
    "rust-toolchain",
    "rust-toolchain.toml",
];

/// `dir`, created if missing, as its real path. Refused when it is reached through a link or
/// when a tool would discover one of `files` in it or in any ancestor: a build tool then reads
/// only what the operator bound.
/// # Errors
/// A relative or linked path, a configuration file found, or a path that cannot be examined.
pub fn private_directory(dir: &Path, files: &[&str], tool: &str) -> Result<PathBuf, String> {
    if !dir.is_absolute() {
        return Err(format!("bind {} as an absolute path", dir.display()));
    }
    fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    let real =
        fs::canonicalize(dir).map_err(|e| format!("cannot resolve {}: {e}", dir.display()))?;
    if real != dir {
        return Err(format!(
            "{} is reached through a link (it is {}); bind its real path",
            dir.display(),
            real.display()
        ));
    }
    for ancestor in real.ancestors() {
        for file in files {
            let path = ancestor.join(file);
            match fs::symlink_metadata(&path) {
                Ok(_) => {
                    return Err(format!(
                        "{} would be read by {tool}; bind a directory with no such file in it or above it",
                        path.display()
                    ));
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
                Err(e) => {
                    return Err(format!(
                        "cannot tell whether {} exists: {e}",
                        path.display()
                    ));
                }
            }
        }
    }
    Ok(real)
}
impl Binding {
    /// # Errors
    /// A registry that replaces an existing version, an unreadable statement of its rule, a bound
    /// file whose digest differs, a relative program path, or a staging directory that is linked,
    /// lies in a checkout or has a Cargo configuration in it or above it.
    pub fn check(&self) -> Result<(), String> {
        let v = &self.registry.versions;
        if v.replace {
            return Err(format!(
                "the registry {} replaces an existing version on a second upload, as its bound statement says; crate.upload relies on a registry that never does, so it is not registered for this one",
                self.registry.service
            ));
        }
        v.basis
            .check()
            .map_err(|e| format!("the statement of the registry's version rule: {e}"))?;
        for p in [&self.cargo, &self.rustc, &self.tar, &self.curl] {
            if !p.path.is_absolute() {
                return Err(format!(
                    "bind the program {} by its absolute path",
                    p.path.display()
                ));
            }
            p.check()?;
        }
        if self.cargo.sha256 == self.rustc.sha256 {
            return Err(
                "the bound cargo and rustc are the same program, a toolchain selector; bind the toolchain's own cargo and rustc".into(),
            );
        }
        for program in [&self.cargo, &self.rustc] {
            let selector = program.path.with_file_name("rustup");
            if selector.is_file()
                && Digest::from_reader(fs::File::open(selector).map_err(text)?).map_err(text)?
                    == program.sha256
            {
                return Err(format!(
                    "{} is a toolchain selector; bind the toolchain's own cargo and rustc",
                    program.path.display()
                ));
            }
        }
        for a in &self.upstream {
            if !a.archive.path.is_absolute() {
                return Err(format!(
                    "bind the approved archive {} by its absolute path",
                    a.archive.path.display()
                ));
            }
            crate::package_archive::read(&a.archive.path).map_err(text)?;
            a.archive.check()?;
        }
        if !self.registry.index.ends_with('/') {
            return Err("end the bound sparse index URL with /".into());
        }
        let r = &self.registry;
        for url in [&r.index, &r.api] {
            address(url, &r.scheme)?;
        }
        let markers = [
            "{crate}",
            "{version}",
            "{prefix}",
            "{lowerprefix}",
            "{sha256-checksum}",
        ];
        address(
            &markers
                .iter()
                .fold(r.download.clone(), |d, m| d.replace(m, "x")),
            &r.scheme,
        )?;
        let staging = private_directory(&self.staging, CARGO_CONFIGURATION, "Cargo")?;
        for (unit, m) in &self.units {
            let dir = m.manifest.parent().unwrap_or(Path::new("/"));
            let dir = fs::canonicalize(dir)
                .map_err(|e| format!("cannot resolve {}: {e}", dir.display()))?;
            let checkout = dir
                .ancestors()
                .find(|d| d.join(".git").exists())
                .unwrap_or(&dir);
            if staging.starts_with(checkout) {
                return Err(format!(
                    "the staging directory lies inside the checkout of unit {unit}; bind one outside every checkout, so that no checkout's Cargo configuration applies"
                ));
            }
        }
        Ok(())
    }
    fn scratch(&self) -> PathBuf {
        self.staging.join("scratch")
    }
    fn curl<'a>(&'a self, scratch: &'a Path) -> Curl<'a> {
        Curl {
            program: &self.curl,
            timeout_seconds: self.registry.timeout_seconds,
            authorization: None,
            scratch,
        }
    }
}

/// Register `lock.resolve` and `crate.upload` under `binding`.
/// # Errors
/// As [`Binding::check`], or a kind already registered.
pub(crate) fn register(native: &mut NativeActivities, binding: Binding) -> Result<(), String> {
    binding.check()?;
    let binding = Arc::new(binding);
    let evidence = Evidence::new(binding.staging.join("evidence"));
    native.register(
        "lock.resolve",
        Arc::new(Resolve {
            binding: binding.clone(),
            evidence: evidence.clone(),
        }),
    )?;
    native.register(
        "crate.upload",
        Arc::new(Upload {
            scratch: binding.scratch(),
            binding,
            evidence,
        }),
    )
}

fn unit(params: &Parameters, resolve: bool) -> Result<&str, String> {
    match params {
        Parameters::Cargo(Params::Resolve(Unit { unit })) if resolve => Ok(unit),
        Parameters::Cargo(Params::Upload(Unit { unit })) if !resolve => Ok(unit),
        _ => Err("these parameters belong to another kind".into()),
    }
}

/// An option and its value as one argument, `--OPTION=VALUE`: the value cannot be read as an
/// option of its own.
fn option(name: &str, value: &Path) -> std::ffi::OsString {
    let mut out = std::ffi::OsString::from(format!("{name}="));
    out.push(value);
    out
}

/// The sparse and local index path of a crate name.
#[must_use]
pub fn index_path(name: &str) -> String {
    let n = name.to_ascii_lowercase();
    match (n.len(), n.get(..1), n.get(..2), n.get(2..4)) {
        (1, _, _, _) => format!("1/{n}"),
        (2, _, _, _) => format!("2/{n}"),
        (3, Some(a), _, _) => format!("3/{a}/{n}"),
        (_, _, Some(a), Some(b)) => format!("{a}/{b}/{n}"),
        _ => n,
    }
}

/// The sealed inputs of a `crate.upload` of `name` at `version`: the archive and the registry
/// metadata frame's JSON that this round's `lock.resolve` journaled, each opened from the staging
/// directory and held to that seal, with the archive's digest, which is the state the upload
/// intends. The references are the journal's, in key order, as an owner's answer lists them.
/// # Errors
/// No `lock.resolve` of the round sealed the version, or a staged file differs from its seal;
/// the message names the file.
pub fn upload_inputs(
    r: &RoundCapture,
    staging: &Path,
    name: &str,
    version: &str,
) -> Result<(Vec<(Bytes, fs::File)>, Digest), String> {
    let dir = staging.join("sealed").join(name).join(version);
    let mut out = Vec::new();
    for (suffix, file) in [
        (".crate", "archive.crate"),
        (".publish.json", "publish.json"),
    ] {
        let key = format!("crates/{name}/{version}{suffix}");
        let seal = journaled(r, &key).ok_or_else(|| {
            format!("no lock.resolve of this round sealed {key}; nothing was sent")
        })?;
        let handle = open_sealed(&dir.join(file), &seal)?;
        out.push((seal, handle));
    }
    let after = out
        .first()
        .map(|(b, _)| b.sha256.to_artifact_digest())
        .ok_or("no sealed archive")?;
    Ok((out, after))
}
/// Open a staged file and check that it is a regular file with the seal's length and digest.
fn open_sealed(path: &Path, seal: &Bytes) -> Result<fs::File, String> {
    let differs = || {
        format!(
            "the staged file {} differs from its seal {} ({} bytes, SHA-256 {}); restore it or resolve the package again; nothing was sent",
            path.display(),
            seal.key,
            seal.byte_len,
            seal.sha256.as_str()
        )
    };
    if !fs::symlink_metadata(path).is_ok_and(|m| m.is_file()) {
        return Err(differs());
    }
    let mut f = fs::File::open(path).map_err(|_unread| differs())?;
    let mut body = Vec::new();
    f.read_to_end(&mut body).map_err(|_unread| differs())?;
    if Bytes::of(seal.key.clone(), &body) != *seal {
        return Err(differs());
    }
    f.rewind().map_err(text)?;
    Ok(f)
}

/// Why a resolution stopped.
enum Stop {
    /// A frozen input must change: the text names what.
    Refused(String),
    /// A tool failed on these inputs: the text and the tool's output.
    Failed(String, Vec<u8>),
    /// The resolution could not be attempted; nothing about the inputs is known.
    Unavailable(String),
}
fn unavailable(e: impl Display) -> Stop {
    Stop::Unavailable(e.to_string())
}

/// One entry of a lock.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct Locked {
    name: String,
    version: String,
    source: Option<String>,
    checksum: Option<String>,
}
fn locked(lock: &[u8]) -> Result<Vec<Locked>, String> {
    let doc: toml_edit::DocumentMut = std::str::from_utf8(lock)
        .map_err(text)?
        .parse()
        .map_err(text)?;
    let Some(rows) = doc
        .get("package")
        .and_then(toml_edit::Item::as_array_of_tables)
    else {
        return Ok(Vec::new());
    };
    rows.iter()
        .map(|t| {
            let field = |k: &str| {
                t.get(k)
                    .and_then(toml_edit::Item::as_str)
                    .map(str::to_owned)
            };
            Ok(Locked {
                name: field("name").ok_or("a lock entry has no name")?,
                version: field("version").ok_or("a lock entry has no version")?,
                source: field("source"),
                checksum: field("checksum"),
            })
        })
        .collect()
}
/// Refuse any source but the production identity: a stand-in address, another registry, a Git
/// source. A path entry has no source.
fn sources(which: &str, lock: &[Locked], identity: &str) -> Result<(), Stop> {
    for p in lock {
        if let Some(source) = p.source.as_deref().filter(|s| *s != identity) {
            return Err(Stop::Refused(format!(
                "the {which} names {} {} from {source}, which is not the production registry {identity}; resolve it under the production registry's identity, then review the change and rebind the round",
                p.name, p.version
            )));
        }
    }
    Ok(())
}

/// Every archive the staging registry may hold, by name and version, with its SHA-256: approved
/// upstream archives and the archives this round's `lock.resolve` steps sealed, as the journal
/// records them.
fn seals(r: &RoundCapture, b: &Binding) -> BTreeMap<(String, String), String> {
    let mut out = BTreeMap::new();
    for a in &b.upstream {
        out.insert(
            (a.name.clone(), a.version.clone()),
            a.archive
                .sha256
                .as_str()
                .trim_start_matches("sha256:")
                .to_owned(),
        );
    }
    for (name, version, reference) in sealed(r, ".crate") {
        out.insert((name, version), reference.sha256.as_str().to_owned());
    }
    out
}
/// The evidence of this round's `lock.resolve` observations under `crates/NAME/VERSION{suffix}`.
fn sealed(r: &RoundCapture, suffix: &str) -> Vec<(String, String, Bytes)> {
    let mut out = Vec::new();
    for (id, m) in &r.membership.steps {
        let Some(o) = r.steps.get(id).and_then(|s| s.observed.as_ref()) else {
            continue;
        };
        if m.kind != "lock.resolve" || o.outcome != Outcome::Read {
            continue;
        }
        for e in &o.evidence {
            let parsed = e
                .key
                .as_str()
                .strip_prefix("crates/")
                .and_then(|k| k.strip_suffix(suffix))
                .and_then(|k| k.split_once('/'))
                .filter(|(_, v)| !v.contains('/'));
            if let Some((name, version)) = parsed {
                out.push((name.to_owned(), version.to_owned(), e.clone()));
            }
        }
    }
    out
}

/// The reference this round's `lock.resolve` observations journaled under `key`.
fn journaled(r: &RoundCapture, key: &str) -> Option<Bytes> {
    r.membership
        .steps
        .iter()
        .filter(|(_, m)| m.kind == "lock.resolve")
        .filter_map(|(id, _)| r.steps.get(id)?.observed.as_ref())
        .filter(|o| o.outcome == Outcome::Read)
        .flat_map(|o| o.evidence.iter())
        .find(|b| b.key.as_str() == key)
        .cloned()
}

/// `lock.resolve`: seals one unit's distribution lock and archive on this machine.
#[derive(Debug)]
pub struct Resolve {
    binding: Arc<Binding>,
    evidence: Evidence,
}
impl Adapter for Resolve {
    fn identity(&self) -> Digest {
        identity("lock.resolve", &*self.binding)
    }
    fn observe(
        &self,
        r: &RoundCapture,
        params: &Parameters,
        claim: &Claim,
        _moment: &Moment,
    ) -> Result<Readback, String> {
        let unit = unit(params, true)?;
        let mut o = observation(claim, Outcome::Read);
        match self.resolve(r, unit) {
            Ok((state, evidence)) => {
                o.state = Some(state);
                o.evidence = evidence;
            }
            Err(Stop::Refused(why)) => {
                o.outcome = Outcome::Refused;
                o.evidence = vec![
                    self.evidence
                        .keep(&format!("locks/{unit}/refusal.txt"), why.as_bytes())?,
                ];
            }
            Err(Stop::Failed(why, output)) => {
                o.outcome = Outcome::Failed;
                let mut body = why.into_bytes();
                body.extend_from_slice(b"\n\n");
                body.extend_from_slice(&output);
                o.evidence = vec![
                    self.evidence
                        .keep(&format!("locks/{unit}/failure.txt"), &body)?,
                ];
            }
            Err(Stop::Unavailable(why)) => return Err(why),
        }
        Ok(Readback::Observed(o))
    }
    fn send(
        &self,
        _: &RoundCapture,
        _: &Parameters,
        _: &Claim,
        _: &mut [fs::File],
    ) -> Result<Sent, String> {
        Err("lock.resolve writes nothing outside this machine; it has nothing to send".into())
    }
}

/// What `cargo metadata` says of the selected package.
struct Package {
    name: String,
    version: String,
    workspace: PathBuf,
}

impl Resolve {
    fn registry(&self) -> PathBuf {
        self.binding.staging.join("registry")
    }
    /// Cargo with an isolated home, private target directories, no wrapper, offline, and the
    /// staging registry standing in for the production registry under its identity.
    fn cargo(&self, work: &Path) -> Result<Command, Stop> {
        let b = &self.binding;
        private_directory(work, CARGO_CONFIGURATION, "Cargo").map_err(unavailable)?;
        b.rustc.check().map_err(unavailable)?;
        let mut c = b.cargo.command().map_err(unavailable)?;
        let local = toml_edit::Value::from(self.registry().display().to_string()).to_string();
        c.current_dir(work)
            .env("PATH", &b.search_path)
            .env("CARGO_HOME", work.join("home"))
            .env("CARGO_TARGET_DIR", work.join("target"))
            .env("CARGO_BUILD_BUILD_DIR", work.join("target").join("build"))
            .env("RUSTC", &b.rustc.path)
            .env("RUSTC_WRAPPER", "")
            .env("RUSTC_WORKSPACE_WRAPPER", "")
            .env("CARGO_NET_OFFLINE", "true")
            .env("CARGO_TERM_COLOR", "never")
            .args(["--config", "source.crates-io.replace-with=\"staging\""])
            .arg("--config")
            .arg(format!("source.staging.local-registry={}", local.trim()));
        Ok(c)
    }
    fn run(what: &str, mut c: Command) -> Result<Output, Stop> {
        let out = c
            .stderr(Stdio::piped())
            .stdout(Stdio::piped())
            .output()
            .map_err(unavailable)?;
        if out.status.success() {
            Ok(out)
        } else {
            Err(Stop::Failed(
                format!("{what} failed ({})", out.status),
                out.stderr,
            ))
        }
    }
    fn metadata(&self, work: &Path, manifest: &Path) -> Result<Value, Stop> {
        let mut c = self.cargo(work)?;
        c.args(["metadata", "--no-deps", "--offline", "--format-version=1"])
            .arg(option("--manifest-path", manifest));
        let out = Self::run("cargo metadata", c)?;
        serde_json::from_slice(&out.stdout).map_err(unavailable)
    }
    fn unpack(&self, archive: &Path, into: &Path) -> Result<Vec<u8>, Stop> {
        let bytes = crate::package_archive::read(archive).map_err(unavailable)?;
        crate::package_archive::validate(&bytes).map_err(unavailable)?;
        fs::create_dir_all(into).map_err(unavailable)?;
        let mut c = self.binding.tar.command().map_err(unavailable)?;
        c.current_dir(into)
            .env("PATH", &self.binding.search_path)
            .args(["--extract", "--gzip"])
            .arg(option("--file", archive))
            .arg(option("--directory", into));
        Self::run("unpacking the archive", c)?;
        Ok(bytes)
    }

    fn resolve(&self, r: &RoundCapture, unit: &str) -> Result<(Digest, Vec<Bytes>), Stop> {
        let b = &self.binding;
        let member = b.units.get(unit).ok_or_else(|| {
            Stop::Unavailable(format!("bind unit {unit} to its manifest and package"))
        })?;
        b.tar.check().map_err(unavailable)?;
        private_directory(&b.staging, CARGO_CONFIGURATION, "Cargo").map_err(unavailable)?;
        let work = b.staging.join("work").join(unit);
        if work.exists() {
            fs::remove_dir_all(&work).map_err(unavailable)?;
        }
        fs::create_dir_all(work.join("home")).map_err(unavailable)?;
        let package = self.package(&work, member, unit)?;
        let own = (package.name.clone(), package.version.clone());
        let seals = seals(r, b);
        self.seed(&work)?;
        self.check_sealed(&seals, &own)?;
        let source_lock = fs::read(package.workspace.join("Cargo.lock")).map_err(|_unread| {
            Stop::Refused(format!(
                "unit {unit} has no committed Cargo.lock at its workspace root; commit the source lock, then rebind the round"
            ))
        })?;
        let source = locked(&source_lock).map_err(Stop::Refused)?;
        sources("source lock", &source, &b.identity)?;
        let (archive, dist_bytes, unpacked) = self.package_archive(&work, member, &package)?;
        let dist = locked(&dist_bytes).map_err(Stop::Refused)?;
        sources("distribution lock", &dist, &b.identity)?;
        let drift = drift(&source, &dist, &package, &seals, &b.identity);
        let drift_bytes = canonical(&drift).map_err(unavailable)?;
        if drift.get("unexplained").and_then(Value::as_u64) != Some(0) {
            let record = self
                .evidence
                .keep(
                    &format!("locks/{}/{}/drift.json", own.0, own.1),
                    &drift_bytes,
                )
                .map_err(unavailable)?;
            return Err(Stop::Refused(format!(
                "the distribution lock of {} {} differs from its source lock in ways no sealed provider explains; see {} ({}), then correct the source lock or the providers and rebind",
                own.0, own.1, record.key, record.sha256
            )));
        }
        self.verify(&work, &unpacked)?;
        let meta = self.metadata(&work, &unpacked.join("Cargo.toml"))?;
        let unpacked_package = meta
            .get("packages")
            .and_then(Value::as_array)
            .and_then(|p| p.first())
            .ok_or_else(|| {
                Stop::Failed("the unpacked package has no metadata".into(), Vec::new())
            })?;
        let publish = publish_frame(unpacked_package, &unpacked).map_err(unavailable)?;
        let publish_bytes = canonical(&publish).map_err(unavailable)?;
        self.seal(
            r,
            &own,
            &archive,
            unpacked_package,
            &publish_bytes,
            &dist_bytes,
        )?;
        let (name, version) = own;
        let keep = |key: String, body: &[u8]| self.evidence.keep(&key, body).map_err(unavailable);
        Ok((
            Digest::from_bytes(&archive),
            vec![
                keep(format!("crates/{name}/{version}.crate"), &archive)?,
                keep(
                    format!("crates/{name}/{version}.publish.json"),
                    &publish_bytes,
                )?,
                keep(format!("locks/{name}/{version}/Cargo.lock"), &dist_bytes)?,
                keep(format!("locks/{name}/{version}/drift.json"), &drift_bytes)?,
            ],
        ))
    }

    /// The selected package of the member's checkout. A package with `publish = false` is refused
    /// by name with what would have to change.
    fn package(&self, work: &Path, member: &Member, unit: &str) -> Result<Package, Stop> {
        let meta = self.metadata(work, &member.manifest)?;
        let p = meta
            .get("packages")
            .and_then(Value::as_array)
            .and_then(|all| {
                all.iter()
                    .find(|p| p.get("name").and_then(Value::as_str) == Some(&member.package))
            })
            .ok_or_else(|| {
                Stop::Refused(format!(
                    "unit {unit} names package {}, which its manifest does not declare",
                    member.package
                ))
            })?;
        let publish = p.get("publish").and_then(Value::as_array);
        if publish.is_some_and(|r| !r.iter().any(|x| x.as_str() == Some("crates-io"))) {
            return Err(Stop::Refused(format!(
                "package {} (unit {unit}) is marked publish = false in its Cargo.toml, so it cannot be uploaded as it stands; to upload it, remove publish = false (or list crates-io) in that manifest, review the change and rebind the round with new pins",
                member.package
            )));
        }
        let field = |k: &str| p.get(k).and_then(Value::as_str).map(str::to_owned);
        Ok(Package {
            name: field("name").ok_or_else(|| unavailable("metadata without a name"))?,
            version: field("version").ok_or_else(|| unavailable("metadata without a version"))?,
            workspace: meta
                .get("workspace_root")
                .and_then(Value::as_str)
                .map(PathBuf::from)
                .ok_or_else(|| unavailable("metadata without a workspace root"))?,
        })
    }

    /// Package the member with its normalized manifest against the staging registry, without
    /// editing the checkout (`--locked`), and unpack the archive.
    fn package_archive(
        &self,
        work: &Path,
        member: &Member,
        package: &Package,
    ) -> Result<(Vec<u8>, Vec<u8>, PathBuf), Stop> {
        let mut c = self.cargo(work)?;
        c.args([
            "package",
            "--no-verify",
            "--offline",
            "--locked",
            &format!("--package={}", package.name),
        ])
        .arg(option("--manifest-path", &member.manifest));
        Self::run("cargo package", c)?;
        let file = work
            .join("target")
            .join("package")
            .join(format!("{}-{}.crate", package.name, package.version));
        let into = work.join("unpacked");
        let archive = self.unpack(&file, &into)?;
        let unpacked = into.join(format!("{}-{}", package.name, package.version));
        let lock = fs::read(unpacked.join("Cargo.lock")).map_err(|_absent| {
            Stop::Failed(
                "the packaged archive carries no Cargo.lock; package it with the pinned Cargo"
                    .into(),
                Vec::new(),
            )
        })?;
        Ok((archive, lock, unpacked))
    }

    /// Build the unpacked package `--locked --offline` against the staging registry alone.
    fn verify(&self, work: &Path, unpacked: &Path) -> Result<(), Stop> {
        let mut c = self.cargo(work)?;
        c.env("CARGO_TARGET_DIR", work.join("verify"))
            .env("CARGO_BUILD_BUILD_DIR", work.join("verify").join("build"))
            .args(["build", "--locked", "--offline"])
            .arg(option("--manifest-path", &unpacked.join("Cargo.toml")));
        Self::run("verifying the unpacked package", c).map(drop)
    }

    /// Seed the staging registry with the approved upstream archives.
    fn seed(&self, work: &Path) -> Result<(), Stop> {
        for a in &self.binding.upstream {
            let body = crate::package_archive::read(&a.archive.path).map_err(unavailable)?;
            a.archive.check().map_err(unavailable)?;
            crate::package_archive::validate(&body).map_err(unavailable)?;
            let file = self
                .registry()
                .join(format!("{}-{}.crate", a.name, a.version));
            if crate::package_archive::read(&file).ok().as_deref() != Some(body.as_slice()) {
                write_atomic(&file, &body).map_err(unavailable)?;
            }
            let rows = index_rows(&self.registry().join("index").join(index_path(&a.name)));
            if rows
                .iter()
                .any(|r| r.get("vers").and_then(Value::as_str) == Some(&a.version))
            {
                continue;
            }
            let into = work.join("upstream");
            self.unpack(&file, &into)?;
            let meta = self.metadata(
                work,
                &into
                    .join(format!("{}-{}", a.name, a.version))
                    .join("Cargo.toml"),
            )?;
            let p = meta
                .get("packages")
                .and_then(Value::as_array)
                .and_then(|p| p.first())
                .ok_or_else(|| unavailable("an approved archive without metadata"))?;
            let cksum = Digest::from_bytes(&body);
            self.enter(
                &a.name,
                &a.version,
                &index_entry(p, cksum.as_str().trim_start_matches("sha256:")),
            )?;
        }
        Ok(())
    }

    /// Every archive this round relies on still has its sealed bytes in the staging registry:
    /// each approved upstream archive and each provider this round sealed, by its index entry and
    /// by its file. An archive no seal of this round covers (one an earlier revision left) is not
    /// relied on: a distribution lock that names one is refused as unexplained.
    fn check_sealed(
        &self,
        seals: &BTreeMap<(String, String), String>,
        own: &(String, String),
    ) -> Result<(), Stop> {
        for ((name, vers), seal) in seals {
            if (name, vers) == (&own.0, &own.1) {
                continue;
            }
            let listed = index_rows(&self.registry().join("index").join(index_path(name)))
                .into_iter()
                .find(|r| r.get("vers").and_then(Value::as_str) == Some(vers.as_str()))
                .and_then(|r| r.get("cksum").and_then(Value::as_str).map(str::to_owned));
            match listed {
                Some(cksum) if cksum == *seal => (),
                Some(cksum) => {
                    return Err(Stop::Refused(format!(
                        "the staging registry lists {name} {vers} with checksum {cksum}, but this round sealed {seal}; restore the sealed archive or resolve its provider again"
                    )));
                }
                None => {
                    return Err(Stop::Refused(format!(
                        "the staging registry does not list {name} {vers}, which this round sealed; restore it or resolve its provider again"
                    )));
                }
            }
            let found = fs::read(self.registry().join(format!("{name}-{vers}.crate")))
                .map(|b| Digest::from_bytes(&b))
                .map_err(|_absent| {
                    Stop::Refused(format!(
                        "the sealed archive of {name} {vers} is missing from the staging registry; restore it"
                    ))
                })?;
            if found.as_str().trim_start_matches("sha256:") != seal {
                return Err(Stop::Refused(format!(
                    "the staging archive of {name} {vers} changed after it was sealed: it has {found}, the seal is sha256:{seal}; restore the sealed archive or resolve its provider again"
                )));
            }
        }
        Ok(())
    }

    /// Enter the archive in the staging registry and keep the sealed upload inputs. Other bytes
    /// for a version are refused once this round has sent an upload of it with other bytes, as the
    /// journal records that upload's intended archive, whatever the staging directory still holds.
    fn seal(
        &self,
        r: &RoundCapture,
        (name, version): &(String, String),
        archive: &[u8],
        package: &Value,
        publish: &[u8],
        lock: &[u8],
    ) -> Result<(), Stop> {
        let file = self.registry().join(format!("{name}-{version}.crate"));
        let cksum = Digest::from_bytes(archive);
        let coordinate = format!("{name}/{version}");
        let sent_other = r.membership.steps.iter().any(|(id, m)| {
            m.kind == "crate.upload"
                && m.target
                    .as_ref()
                    .is_some_and(|t| t.coordinate == coordinate)
                && r.sent.contains(id)
                && r.steps
                    .get(id)
                    .and_then(|s| s.claim.as_ref())
                    .is_some_and(|c| c.intent.after != cksum)
        });
        if sent_other {
            return Err(Stop::Refused(format!(
                "{name} {version} was sent to the registry in this round with other bytes; a changed package needs a new version"
            )));
        }
        if crate::package_archive::read(&file).ok().as_deref() != Some(archive) {
            write_atomic(&file, archive).map_err(unavailable)?;
        }
        self.enter(
            name,
            version,
            &index_entry(package, cksum.as_str().trim_start_matches("sha256:")),
        )?;
        let sealed = self.binding.staging.join("sealed").join(name).join(version);
        for (file, body) in [
            ("archive.crate", archive),
            ("publish.json", publish),
            ("Cargo.lock", lock),
        ] {
            write_atomic(&sealed.join(file), body).map_err(unavailable)?;
        }
        Ok(())
    }
    fn enter(&self, name: &str, version: &str, entry: &Value) -> Result<(), Stop> {
        let file = self.registry().join("index").join(index_path(name));
        let mut lines: Vec<String> = index_rows(&file)
            .iter()
            .filter(|r| r.get("vers").and_then(Value::as_str) != Some(version))
            .map(Value::to_string)
            .collect();
        lines.push(entry.to_string());
        let mut body = lines.join("\n");
        body.push('\n');
        write_atomic(&file, body.as_bytes()).map_err(unavailable)
    }
}

fn index_rows(file: &Path) -> Vec<Value> {
    fs::read_to_string(file)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

fn dependencies(package: &Value) -> Vec<&Value> {
    package
        .get("dependencies")
        .and_then(Value::as_array)
        .map_or_else(Vec::new, |d| d.iter().collect())
}
fn kind(d: &Value) -> &str {
    d.get("kind").and_then(Value::as_str).unwrap_or("normal")
}

/// The index entry of a package as a registry derives it from the published metadata.
fn index_entry(package: &Value, cksum: &str) -> Value {
    let deps: Vec<Value> = dependencies(package)
        .into_iter()
        .map(|d| {
            let name = d.get("name").cloned().unwrap_or(Value::Null);
            let rename = d.get("rename").filter(|r| !r.is_null());
            let mut row = json!({
                "name": rename.cloned().unwrap_or_else(|| name.clone()),
                "req": d.get("req"),
                "features": d.get("features"),
                "optional": d.get("optional"),
                "default_features": d.get("uses_default_features"),
                "target": d.get("target"),
                "kind": kind(d),
            });
            if rename.is_some()
                && let Some(fields) = row.as_object_mut()
            {
                fields.insert("package".into(), name);
            }
            row
        })
        .collect();
    let features = package
        .get("features")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let (two, one): (
        serde_json::Map<String, Value>,
        serde_json::Map<String, Value>,
    ) = features.into_iter().partition(|(_, values)| {
        values.as_array().is_some_and(|v| {
            v.iter()
                .filter_map(Value::as_str)
                .any(|s| s.starts_with("dep:") || s.contains("?/"))
        })
    });
    let mut entry = json!({
        "name": package.get("name"),
        "vers": package.get("version"),
        "deps": deps,
        "cksum": cksum,
        "features": one,
        "yanked": false,
    });
    if let Some(fields) = entry.as_object_mut() {
        if !two.is_empty() {
            fields.insert("features2".into(), Value::Object(two));
            fields.insert("v".into(), json!(2));
        }
        for k in ["links", "rust_version"] {
            if let Some(v) = package.get(k).filter(|v| !v.is_null()) {
                fields.insert(k.into(), v.clone());
            }
        }
    }
    entry
}

/// The JSON of the registry's metadata frame for an upload, from the unpacked package.
fn publish_frame(package: &Value, root: &Path) -> Result<Value, String> {
    let deps: Vec<Value> = dependencies(package)
        .into_iter()
        .map(|d| {
            json!({
                "optional": d.get("optional"),
                "default_features": d.get("uses_default_features"),
                "name": d.get("name"),
                "features": d.get("features"),
                "version_req": d.get("req"),
                "target": d.get("target"),
                "kind": kind(d),
                "registry": d.get("registry"),
                "explicit_name_in_toml": d.get("rename"),
            })
        })
        .collect();
    let readme_file = package.get("readme").and_then(Value::as_str);
    let readme = match readme_file {
        Some(f) if !f.split(['/', '\\']).any(|p| p == "..") => {
            Some(fs::read_to_string(root.join(f)).map_err(text)?)
        }
        Some(_) => return Err("a readme outside the package".into()),
        None => None,
    };
    let get = |k: &str| package.get(k).cloned().unwrap_or(Value::Null);
    Ok(json!({
        "name": get("name"),
        "vers": get("version"),
        "deps": deps,
        "features": get("features"),
        "authors": get("authors"),
        "description": get("description"),
        "documentation": get("documentation"),
        "homepage": get("homepage"),
        "readme": readme,
        "readme_file": readme_file,
        "keywords": get("keywords"),
        "categories": get("categories"),
        "license": get("license"),
        "license_file": get("license_file"),
        "repository": get("repository"),
        "badges": {},
        "links": get("links"),
        "rust_version": get("rust_version"),
    }))
}

/// The differences between the source lock and the distribution lock, each with whether a sealed
/// input explains it. Explained: an entry the standalone package does not use; a sibling path
/// entry now resolved to its sealed provider or approved archive with that seal's checksum.
fn drift(
    source: &[Locked],
    dist: &[Locked],
    package: &Package,
    seals: &BTreeMap<(String, String), String>,
    identity: &str,
) -> Value {
    let mut rows = Vec::new();
    let mut unexplained = 0_u64;
    let mut note = |name: &str, version: &str, change: &str, explained: bool| {
        if !explained {
            unexplained += 1;
        }
        rows.push(
            json!({"name": name, "version": version, "change": change, "explained": explained}),
        );
    };
    for s in source {
        let same = dist
            .iter()
            .find(|d| d.name == s.name && d.version == s.version);
        match same {
            None if dist.iter().any(|d| d.name == s.name) => {
                note(&s.name, &s.version, "resolved to another version", false);
            }
            None => note(
                &s.name,
                &s.version,
                "not in the standalone package's graph",
                true,
            ),
            Some(d) if d == s => (),
            Some(d) if s.source.is_none() && d.source.as_deref() == Some(identity) => {
                let sealed = seals.get(&(s.name.clone(), s.version.clone()));
                let explained = sealed.is_some() && sealed == d.checksum.as_ref();
                note(
                    &s.name,
                    &s.version,
                    if explained {
                        "path entry resolved to its sealed archive"
                    } else {
                        "path entry resolved to an archive no seal covers"
                    },
                    explained,
                );
            }
            Some(d) if s.source.is_none() && d.source.is_none() && d.name == package.name => (),
            Some(_) => note(&s.name, &s.version, "changed source or checksum", false),
        }
    }
    for d in dist {
        if !source
            .iter()
            .any(|s| s.name == d.name && s.version == d.version)
        {
            note(&d.name, &d.version, "added", false);
        }
        if d.source.is_some() {
            let sealed = seals.get(&(d.name.clone(), d.version.clone()));
            if sealed.is_none() || sealed != d.checksum.as_ref() {
                note(&d.name, &d.version, "checksum no seal covers", false);
            }
        } else if d.name != package.name {
            note(
                &d.name,
                &d.version,
                "path entry in a distribution lock",
                false,
            );
        }
    }
    json!({"package": package.name, "version": package.version, "differences": rows, "unexplained": unexplained})
}

/// `crate.upload`: sends a sealed archive to the bound registry and reads what it shows.
#[derive(Debug)]
pub struct Upload {
    binding: Arc<Binding>,
    evidence: Evidence,
    /// Where every `curl` call runs.
    scratch: PathBuf,
}

impl Upload {
    fn coordinate<'c>(&self, claim: &'c Claim) -> Result<(&'c str, &'c str), String> {
        let target = claim
            .intent
            .target
            .as_ref()
            .ok_or("crate.upload writes to a registry; bind its destination")?;
        if target.service != self.binding.registry.service {
            return Err(format!(
                "the destination {} is not the bound registry {}",
                target.service, self.binding.registry.service
            ));
        }
        let (name, version) = target
            .coordinate
            .split_once('/')
            .filter(|(n, v)| valid_name(n) && segment(v, "the version").is_ok())
            .ok_or_else(|| {
                format!(
                    "use NAME/VERSION as the coordinate of a crate upload, not {}",
                    target.coordinate
                )
            })?;
        Ok((name, version))
    }
    /// Whether a request of this write may have arrived, by the round's one rule
    /// (`RoundCapture::may_have_arrived`): a recorded hand-over acknowledged or with an unknown
    /// result (also the one just made, in the reading right after a send, and those of a revision
    /// a correction replaced). An upload refused before admission is not one, nor is a claim
    /// returned without a hand-over. Bytes found at the version are applied only then; otherwise
    /// they correspond.
    fn handed_over(r: &RoundCapture, claim: &Claim) -> bool {
        r.may_have_arrived(&claim.intent.step)
    }
    /// The checks in `send` before the request: every `lock.resolve` sealed, the claim's sealed
    /// references equal to the journaled seal, and both handed files, read once into this
    /// adapter's memory (the archive bounded by [`MAX_ARCHIVE`]), equal to their seals. The two
    /// copies that were checked: the metadata frame's JSON and the archive. The request sends
    /// these copies, never the files again.
    fn handed_seal(
        r: &RoundCapture,
        claim: &Claim,
        sealed: &mut [fs::File],
        (m, a): (usize, usize),
        (name, version): (&str, &str),
    ) -> Result<(Vec<u8>, Vec<u8>), String> {
        Self::all_sealed(r)?;
        for b in &claim.intent.sealed {
            if journaled(r, b.key.as_str()).as_ref() != Some(b) {
                return Err(format!(
                    "{} is not the seal this round's lock.resolve recorded; nothing was sent",
                    b.key
                ));
            }
        }
        let differs = |b: &Bytes| {
            format!(
                "the handed {} differs from its seal; nothing was sent",
                b.key
            )
        };
        let mut meta = Vec::new();
        sealed
            .get_mut(m)
            .ok_or("missing sealed metadata")?
            .read_to_end(&mut meta)
            .map_err(text)?;
        let meta_seal = claim.intent.sealed.get(m).ok_or("missing seal")?;
        if Bytes::of(meta_seal.key.clone(), &meta) != *meta_seal {
            return Err(differs(meta_seal));
        }
        let frame: Value = serde_json::from_slice(&meta).map_err(text)?;
        if frame.get("name").and_then(Value::as_str) != Some(name)
            || frame.get("vers").and_then(Value::as_str) != Some(version)
        {
            return Err("the sealed metadata names another crate or version".into());
        }
        let archive_seal = claim.intent.sealed.get(a).ok_or("missing seal")?;
        if archive_seal.byte_len > MAX_ARCHIVE {
            return Err(format!(
                "{} is larger than {MAX_ARCHIVE} bytes; nothing was sent",
                archive_seal.key
            ));
        }
        let handle = sealed.get_mut(a).ok_or("missing sealed archive")?;
        handle.rewind().map_err(text)?;
        let mut archive = Vec::new();
        handle
            .take(MAX_ARCHIVE + 1)
            .read_to_end(&mut archive)
            .map_err(text)?;
        if Bytes::of(archive_seal.key.clone(), &archive) != *archive_seal {
            return Err(differs(archive_seal));
        }
        Ok((meta, archive))
    }
    /// Every `lock.resolve` of the round is sealed in the journal, whatever the description's
    /// edges: no upload goes out before every distribution lock and archive exists.
    fn all_sealed(r: &RoundCapture) -> Result<(), String> {
        let open: Vec<&str> = r
            .membership
            .steps
            .iter()
            .filter(|(_, m)| m.kind == "lock.resolve")
            .filter(|(id, _)| {
                !r.steps
                    .get(*id)
                    .and_then(|s| s.observed.as_ref())
                    .is_some_and(|o| o.outcome == Outcome::Read)
            })
            .map(|(id, _)| id.as_str())
            .collect();
        if open.is_empty() {
            Ok(())
        } else {
            Err(format!(
                "every lock.resolve of the round is sealed before any upload; not yet sealed: {}; nothing was sent",
                open.join(", ")
            ))
        }
    }
    /// The index entries of `name`, each checked to name that crate, with the index's answer as
    /// received.
    fn rows(&self, curl: &Curl<'_>, name: &str) -> Result<(Vec<Value>, Response), String> {
        self.binding.registry.index_rows(curl, name)
    }
    /// The bound owner owns the crate, or the name is free.
    fn eligible(&self, curl: &Curl<'_>, api: &str, name: &str, new: bool) -> Result<Value, Gate> {
        let r = curl.get(
            &format!("{}/api/v1/crates/{name}/owners", api.trim_end_matches('/')),
            &[],
            false,
        )?;
        let owner = &self.binding.registry.owner;
        match r.status {
            200 => {
                let owns = r
                    .json()?
                    .get("users")
                    .and_then(Value::as_array)
                    .is_some_and(|u| {
                        u.iter()
                            .any(|u| u.get("login").and_then(Value::as_str) == Some(owner))
                    });
                if owns {
                    Ok(json!({"owner": owner, "owns": true}))
                } else {
                    Err(Gate::Refused(
                        Category::OwnerNotBound,
                        format!("{owner} does not own {name} at the registry; nothing was sent"),
                    ))
                }
            }
            404 if new => Ok(json!({"owner": owner, "new_crate": true})),
            s => Err(Gate::Unread(format!(
                "the registry's owners list answered {s} for {name}"
            ))),
        }
    }
    /// Every registry entry of the sealed distribution lock is in the registry's index with
    /// exactly the checksum the lock names, which is the journaled seal of that provider (or the
    /// approved archive's digest). The lock is read from staging and checked against the journal.
    /// That the registry serves the bytes its index names is what Cargo checks at install.
    fn providers(
        &self,
        r: &RoundCapture,
        curl: &Curl<'_>,
        name: &str,
        version: &str,
    ) -> Result<Vec<Value>, Gate> {
        let prepared = |e: String| Gate::Refused(Category::PreparationFailed, e);
        let Some(reference) = journaled(r, &format!("locks/{name}/{version}/Cargo.lock")) else {
            return Err(prepared(format!(
                "no lock.resolve of this round sealed {name} {version}"
            )));
        };
        let lock = fs::read(
            self.binding
                .staging
                .join("sealed")
                .join(name)
                .join(version)
                .join("Cargo.lock"),
        )
        .map_err(|e| prepared(text(e)))?;
        if Bytes::of(reference.key.clone(), &lock) != reference {
            return Err(prepared(format!(
                "the sealed lock of {name} {version} changed after it was sealed"
            )));
        }
        let seals = seals(r, &self.binding);
        let mut seen = Vec::new();
        for p in locked(&lock).map_err(prepared)? {
            if p.source.as_deref() != Some(self.binding.identity.as_str()) {
                continue;
            }
            let seal = seals.get(&(p.name.clone(), p.version.clone()));
            if seal.is_none() || seal != p.checksum.as_ref() {
                return Err(prepared(format!(
                    "{} {} in this package's lock is not the archive this round sealed or approved; nothing was sent",
                    p.name, p.version
                )));
            }
            segment(&p.name, "a crate name in the sealed lock").map_err(prepared)?;
            let found = self.rows(curl, &p.name)?.0.into_iter().find(|row| {
                row.get("vers").and_then(Value::as_str) == Some(p.version.as_str())
                    && row.get("cksum").and_then(Value::as_str) == p.checksum.as_deref()
            });
            if found.is_none() {
                return Err(Gate::Refused(
                    Category::ProviderNotAtRegistry,
                    format!(
                        "{} {} is not at the registry with the checksum this package's lock names; upload it first; nothing was sent",
                        p.name, p.version
                    ),
                ));
            }
            seen.push(json!({"name": p.name, "version": p.version, "cksum": p.checksum}));
        }
        Ok(seen)
    }
    /// The version is not in the index. Where the registry answers for a version apart from its
    /// index, that answer decides: a version it holds could not be read yet, never absent. Then
    /// the gates before a send: every `lock.resolve` sealed, the staged inputs equal to their
    /// seals, the bound owner, and every provider at the registry with its sealed checksum. The
    /// proof is the registry's own answer as received. A gate that refuses withholds the send
    /// in the same return as that reading, with its category and its words kept as private
    /// evidence; a gate that could not read fails the reading.
    fn absent(
        &self,
        r: &RoundCapture,
        curl: &Curl<'_>,
        (name, version): (&str, &str),
        new: bool,
        index_answer: &Response,
    ) -> Result<Readback, String> {
        let answer = if self.binding.registry.version_api {
            self.binding
                .registry
                .matching_version(curl, name, version, None)?
        } else {
            index_answer.clone()
        };
        let gates = || -> Result<(), Gate> {
            let prepared = |e: String| Gate::Refused(Category::PreparationFailed, e);
            Self::all_sealed(r).map_err(prepared)?;
            upload_inputs(r, &self.binding.staging, name, version)
                .map(drop)
                .map_err(prepared)?;
            self.eligible(curl, &self.binding.registry.api, name, new)?;
            self.providers(r, curl, name, version)?;
            Ok(())
        };
        let gates = gates();
        if let Err(Gate::Unread(e)) = gates {
            return Err(e);
        }
        let proof = self.evidence.keep(
            &format!("registry/{name}/{version}/absent.http"),
            &answer.record(),
        )?;
        let withheld = match gates {
            Err(Gate::Refused(category, words)) => Some(Reason {
                category,
                statement: None,
                private: Some(self.evidence.keep(
                    &format!("registry/{name}/{version}/withheld.txt"),
                    words.as_bytes(),
                )?),
            }),
            _ => None,
        };
        Ok(Readback::Before {
            state: None,
            proof,
            withheld,
        })
    }
}

/// A provider's text in the bounded form a correlation may take: letters, digits, `.`, `_`, `-`.
#[must_use]
pub fn bounded(text: &str) -> String {
    text.chars()
        .take(64)
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '_'
            }
        })
        .collect()
}
fn valid_name(n: &str) -> bool {
    n.len() <= 64
        && n.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
        && n.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}
fn download_url(dl: &str, name: &str, version: &str, cksum: &str) -> String {
    if [
        "{crate}",
        "{version}",
        "{prefix}",
        "{lowerprefix}",
        "{sha256-checksum}",
    ]
    .iter()
    .any(|m| dl.contains(m))
    {
        let prefix = index_path(name);
        let prefix = prefix.rsplit_once('/').map_or("", |(p, _)| p);
        dl.replace("{crate}", name)
            .replace("{version}", version)
            .replace("{prefix}", prefix)
            .replace("{lowerprefix}", &prefix.to_ascii_lowercase())
            .replace("{sha256-checksum}", cksum)
    } else {
        format!("{}/{name}/{version}/download", dl.trim_end_matches('/'))
    }
}

impl Registry {
    fn index_rows(&self, curl: &Curl<'_>, name: &str) -> Result<(Vec<Value>, Response), String> {
        let response = curl.get(&format!("{}{}", self.index, index_path(name)), &[], false)?;
        let mut rows = Vec::new();
        let mut versions = BTreeSet::new();
        match response.status {
            404 => (),
            200 => {
                for line in std::str::from_utf8(&response.body).map_err(text)?.lines() {
                    let row: Value = serde_json::from_str(line).map_err(text)?;
                    if !row
                        .get("name")
                        .and_then(Value::as_str)
                        .is_some_and(|n| n.eq_ignore_ascii_case(name))
                        || !versions.insert(
                            row.get("vers")
                                .and_then(Value::as_str)
                                .ok_or("unnamed index version")?
                                .to_owned(),
                        )
                    {
                        return Err(format!(
                            "the registry index for {name} has a foreign crate or repeated version"
                        ));
                    }
                    rows.push(row);
                }
            }
            status => return Err(format!("the registry index answered {status} for {name}")),
        }
        Ok((rows, response))
    }

    fn matching_version(
        &self,
        curl: &Curl<'_>,
        name: &str,
        version: &str,
        checksum: Option<&str>,
    ) -> Result<Response, String> {
        let api = self.api.trim_end_matches('/');
        let answer = curl.get(&format!("{api}/api/v1/crates/{name}/{version}"), &[], false)?;
        match (answer.status, checksum) {
            (404, None) => (),
            (200, None) => {
                return Err(format!(
                    "the registry reports {name} {version}, but its index does not serve it yet; read it again later"
                ));
            }
            (200, Some(sum)) => {
                let info = answer.json()?;
                if info.pointer("/version/crate").and_then(Value::as_str) != Some(name)
                    || info.pointer("/version/num").and_then(Value::as_str) != Some(version)
                    || info.pointer("/version/checksum").and_then(Value::as_str) != Some(sum)
                {
                    return Err(format!(
                        "the registry and index disagree on {name} {version}"
                    ));
                }
            }
            _ => {
                return Err(format!(
                    "registry status {} and index disagree or cannot establish {name} {version}; read again later",
                    answer.status
                ));
            }
        }
        Ok(answer)
    }

    fn archive(
        &self,
        curl: &Curl<'_>,
        name: &str,
        version: &str,
        row: &Value,
    ) -> Result<(Digest, Vec<u8>), String> {
        let checksum = row
            .get("cksum")
            .and_then(Value::as_str)
            .ok_or("missing index checksum")?;
        let expected = Digest::parse(&format!("sha256:{checksum}")).map_err(text)?;
        if self.version_api {
            self.matching_version(curl, name, version, Some(checksum))?;
        }
        let download = curl.get(
            &download_url(&self.download, name, version, checksum),
            &[],
            true,
        )?;
        if download.status != 200 || Digest::from_bytes(&download.body) != expected {
            return Err(format!(
                "the download for {name} {version} is unavailable or differs from its index checksum {checksum}"
            ));
        }
        Ok((expected, download.body))
    }

    /// Read a hosted crate independently of an upload or its credentials. `None` means that
    /// both the sparse index and the version API report absence.
    /// # Errors
    /// No version API, incomplete reading, contradictory metadata or unreadable archive.
    pub fn read_version(
        &self,
        curl: &Curl<'_>,
        name: &str,
        version: &str,
    ) -> Result<Option<(u64, Digest)>, String> {
        if !self.version_api || !valid_name(name) {
            return Err("bind a registry with a version API and a valid crate name".into());
        }
        segment(version, "crate version")?;
        let curl = Curl {
            authorization: None,
            ..*curl
        };
        let (rows, _) = self.index_rows(&curl, name)?;
        if let Some(row) = rows
            .iter()
            .find(|r| r.get("vers").and_then(Value::as_str) == Some(version))
        {
            let (digest, bytes) = self.archive(&curl, name, version, row)?;
            Ok(Some((bytes.len() as u64, digest)))
        } else {
            self.matching_version(&curl, name, version, None)?;
            Ok(None)
        }
    }
}

impl Adapter for Upload {
    fn identity(&self) -> Digest {
        identity("crate.upload", &*self.binding)
    }
    fn observe(
        &self,
        r: &RoundCapture,
        params: &Parameters,
        claim: &Claim,
        _moment: &Moment,
    ) -> Result<Readback, String> {
        unit(params, false)?;
        let (name, version) = self.coordinate(claim)?;
        let curl = self.binding.curl(&self.scratch);
        let index = &self.binding.registry.index;
        let config = curl.get(&format!("{index}config.json"), &[], false)?;
        if config.status != 200 {
            return Err(format!(
                "the registry's index configuration answered {}",
                config.status
            ));
        }
        let config = config.json()?;
        let field = |k: &str| config.get(k).and_then(Value::as_str).map(str::to_owned);
        let dl = &self.binding.registry.download;
        if field("dl").as_deref() != Some(dl.as_str()) {
            return Err(format!(
                "the index configuration does not name the bound download location {dl}; read it again later"
            ));
        }
        let api = &self.binding.registry.api;
        if field("api").as_deref() != Some(api.as_str()) {
            return Err(format!(
                "the index configuration does not name the bound API {api}"
            ));
        }
        let (rows, index_answer) = self.rows(&curl, name)?;
        let Some(row) = rows
            .iter()
            .find(|row| row.get("vers").and_then(Value::as_str) == Some(version))
        else {
            return self.absent(r, &curl, (name, version), rows.is_empty(), &index_answer);
        };
        let (found, download) = self.binding.registry.archive(&curl, name, version, row)?;
        let index = self.evidence.keep(
            &format!("registry/{name}/{version}/index.http"),
            &index_answer.record(),
        )?;
        let archive = self
            .evidence
            .keep(&format!("registry/{name}/{version}.crate"), &download)?;
        if found != claim.intent.after {
            return Ok(Readback::Before {
                state: Some(found),
                proof: archive,
                withheld: None,
            });
        }
        let applied = Self::handed_over(r, claim);
        let mut o = observation(
            claim,
            if applied {
                Outcome::Applied
            } else {
                Outcome::Correspondence
            },
        );
        o.state = Some(found);
        o.correlation = if applied {
            claim.intent.effect.to_string()
        } else {
            format!("registry/{name}/{}", bounded(version))
        };
        o.evidence = vec![archive, index];
        Ok(Readback::Observed(o))
    }
    fn send(
        &self,
        r: &RoundCapture,
        params: &Parameters,
        claim: &Claim,
        sealed: &mut [fs::File],
    ) -> Result<Sent, String> {
        unit(params, false)?;
        let (name, version) = self.coordinate(claim)?;
        let position = |suffix: &str| {
            claim
                .intent
                .sealed
                .iter()
                .position(|b| b.key.as_str() == format!("crates/{name}/{version}{suffix}"))
        };
        let (Some(m), Some(a), 2) = (position(".publish.json"), position(".crate"), sealed.len())
        else {
            return Err("a crate upload sends exactly its sealed metadata and archive".into());
        };
        let (meta, archive) = Self::handed_seal(r, claim, sealed, (m, a), (name, version))?;
        #[cfg(test)]
        for (staging, act) in BEFORE_REQUEST
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
        {
            if *staging == self.binding.staging {
                act();
            }
        }
        let length = u32::try_from(archive.len()).map_err(text)?;
        let meta_length = u32::try_from(meta.len()).map_err(text)?;
        let curl = Curl {
            authorization: self.binding.registry.authorization.as_deref(),
            ..self.binding.curl(&self.scratch)
        };
        self.binding.curl.check()?;
        let api = format!(
            "{}/api/v1/crates/new",
            self.binding.registry.api.trim_end_matches('/')
        );
        let response = curl.send(
            &api,
            "PUT",
            &[
                "Content-Type: application/octet-stream".into(),
                "Accept: application/json".into(),
            ],
            &mut |w| {
                w.write_all(&meta_length.to_le_bytes())?;
                w.write_all(&meta)?;
                w.write_all(&length.to_le_bytes())?;
                w.write_all(&archive)
            },
        );
        let Ok(response) = response else {
            return Ok(Sent::Unknown);
        };
        Ok(match response.status {
            200..=299 => Sent::Accepted {
                correlation: format!("accepted/{name}/{}", bounded(version)),
            },
            429 => match wait(&response) {
                Some(wait_ms) => Sent::Refused {
                    proof: self.evidence.keep(
                        &format!("registry/{name}/{version}/refusal-{}.http", claim.fence),
                        &response.record(),
                    )?,
                    wait_ms,
                },
                None => Sent::Unknown,
            },
            _ => Sent::Unknown,
        })
    }
}

#[cfg(test)]
#[path = "standins.rs"]
pub(crate) mod standins;
#[cfg(test)]
#[path = "cargo_tests.rs"]
mod tests;
