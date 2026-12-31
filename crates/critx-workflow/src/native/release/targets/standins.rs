//! Stand-in services and fixtures for the package and site adapters' tests. Everything runs on
//! the loopback interface under a temporary directory; a service ends when its handle is dropped.
use super::{Approved, Binding, CRATES_IO, Member, Pinned, Registry, Versions, index_path};
use critx_state::{
    release::{
        Claim, Entry, Intent, Member as Step, Membership, Observation, Outcome, Registration,
        Revision, RoundCapture, Target,
    },
    runtime::ProviderIdentity,
};
use critx_wire::{Bytes, Digest, Key, canonical_json_bytes};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{Read, Write},
    net::TcpStream,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

pub(crate) type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// The first lines of every fixture package: a compile error that the checkout's own Cargo
/// configuration turns on. A build that reads that configuration fails.
pub(crate) const GUARD: &str = "#[cfg(checkout_configuration_read)]\ncompile_error!(\"the checkout's Cargo configuration was read\");\n";

pub(crate) fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/release-packages")
}

/// A stand-in service started from the fixtures; it ends when dropped.
#[derive(Debug)]
pub(crate) struct Service {
    child: Child,
    pub(crate) port: u16,
    pub(crate) root: PathBuf,
}
impl Drop for Service {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
impl Service {
    /// Start `script` with its state under `root` and wait for its port.
    pub(crate) fn start(script: &str, root: &Path, extra: &[&str]) -> R<Self> {
        fs::create_dir_all(root)?;
        let port_file = root.join("port");
        let child = Command::new("python3")
            .arg("-I")
            .arg(fixtures().join(script))
            .arg(root)
            .arg(&port_file)
            .args(extra)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        let mut service = Self {
            child,
            port: 0,
            root: root.to_path_buf(),
        };
        let deadline = Instant::now() + Duration::from_secs(20);
        while service.port == 0 {
            if let Ok(p) = fs::read_to_string(&port_file) {
                service.port = p.trim().parse()?;
            } else if Instant::now() > deadline {
                return Err(format!("{script} did not start").into());
            } else {
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        Ok(service)
    }
    /// One HTTP/1.1 exchange on the loopback interface: the status and the body.
    pub(crate) fn http(&self, method: &str, path: &str, body: &[u8]) -> R<(u16, Vec<u8>)> {
        let mut s = TcpStream::connect(("127.0.0.1", self.port))?;
        write!(
            s,
            "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )?;
        s.write_all(body)?;
        let mut out = Vec::new();
        s.read_to_end(&mut out)?;
        let text = String::from_utf8_lossy(&out);
        let status = text.split_whitespace().nth(1).ok_or("no status")?.parse()?;
        let start = out
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .ok_or("no header end")?;
        Ok((status, out.get(start + 4..).unwrap_or_default().to_vec()))
    }
    pub(crate) fn control(&self, path: &str, value: &Value) -> R<Value> {
        let (status, body) = self.http("POST", path, value.to_string().as_bytes())?;
        if status != 200 {
            return Err(format!("control {path} answered {status}").into());
        }
        Ok(serde_json::from_slice(&body)?)
    }
    /// The requests this service received, counted by its own log.
    pub(crate) fn count(&self, method: &str, prefix: &str) -> usize {
        fs::read_to_string(self.root.join("requests.log"))
            .unwrap_or_default()
            .lines()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .filter(|v| {
                v.get("method").and_then(Value::as_str) == Some(method)
                    && v.get("path")
                        .and_then(Value::as_str)
                        .is_some_and(|p| p.starts_with(prefix))
            })
            .count()
    }
    pub(crate) fn url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }
}

pub(crate) fn pinned(path: &Path) -> R<Pinned> {
    Ok(Pinned {
        path: path.to_path_buf(),
        sha256: Digest::from_bytes(&fs::read(path)?),
    })
}
pub(crate) fn which(name: &str) -> R<PathBuf> {
    std::env::var_os("PATH")
        .iter()
        .flat_map(std::env::split_paths)
        .map(|d| d.join(name))
        .find(|p| p.is_file())
        .ok_or_else(|| format!("{name} is not on PATH").into())
}
/// The pinned toolchain's Cargo, the one that builds these tests, and its `rustc`.
pub(crate) fn toolchain() -> R<(Pinned, Pinned)> {
    let cargo = PathBuf::from(env!("CARGO"));
    let rustc = cargo.with_file_name("rustc");
    Ok((pinned(&cargo)?, pinned(&rustc)?))
}
pub(crate) fn search_path() -> String {
    std::env::var("PATH").unwrap_or_default()
}

fn write(path: &Path, body: &str) -> R {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    fs::write(path, body)?;
    Ok(())
}

/// The fixture crates: an approved upstream archive `tiny-up`, a separately rooted vendored fork
/// `fork-dep` that uses it, and a workspace with the chain `core-a`, `mid-b`, `cli-c` on the fork,
/// plus `private-d`, which is `publish = false`. Source locks are committed beside each root.
#[derive(Debug)]
pub(crate) struct Crates {
    pub(crate) root: PathBuf,
    pub(crate) approved: Approved,
}
impl Crates {
    pub(crate) fn new(dir: &Path) -> R<Self> {
        let (cargo, rustc) = toolchain()?;
        let root = dir.join("src");
        let cargo_in = |cwd: &Path, args: &[&str], seed: Option<&Path>| -> R {
            let mut c = Command::new(&cargo.path);
            c.current_dir(cwd)
                .env_clear()
                .env("PATH", search_path())
                .env("CARGO_HOME", dir.join("home"))
                .env("CARGO_TARGET_DIR", dir.join("target"))
                .env("CARGO_BUILD_BUILD_DIR", dir.join("target").join("build"))
                .env("RUSTC", &rustc.path)
                .env("RUSTC_WRAPPER", "")
                .stdin(Stdio::null());
            if let Some(seed) = seed {
                c.args(["--config", "source.crates-io.replace-with=\"seed\""])
                    .arg("--config")
                    .arg(format!("source.seed.local-registry=\"{}\"", seed.display()));
            }
            let out = c.args(args).output()?;
            if !out.status.success() {
                return Err(String::from_utf8_lossy(&out.stderr).into_owned().into());
            }
            Ok(())
        };
        write(
            &root.join("tiny-up/Cargo.toml"),
            "[package]\nname = \"tiny-up\"\nversion = \"1.0.0\"\nedition = \"2024\"\nlicense = \"MIT\"\ndescription = \"upstream\"\n[workspace]\n",
        )?;
        write(
            &root.join("tiny-up/src/lib.rs"),
            "pub fn base() -> u32 { 1 }\n",
        )?;
        cargo_in(
            &root.join("tiny-up"),
            &["generate-lockfile", "--offline"],
            None,
        )?;
        cargo_in(
            &root.join("tiny-up"),
            &["package", "--no-verify", "--offline"],
            None,
        )?;
        let archive = dir.join("approved/tiny-up-1.0.0.crate");
        fs::create_dir_all(dir.join("approved"))?;
        fs::copy(dir.join("target/package/tiny-up-1.0.0.crate"), &archive)?;
        let seed = dir.join("seed");
        fs::create_dir_all(&seed)?;
        fs::copy(&archive, seed.join("tiny-up-1.0.0.crate"))?;
        write(
            &seed.join("index").join(index_path("tiny-up")),
            &format!(
                "{}\n",
                json!({"name":"tiny-up","vers":"1.0.0","deps":[],"cksum":hex(&fs::read(&archive)?),"features":{},"yanked":false})
            ),
        )?;
        sources(&root)?;
        cargo_in(
            &root.join("fork"),
            &["generate-lockfile", "--offline"],
            Some(&seed),
        )?;
        cargo_in(
            &root.join("ws"),
            &["generate-lockfile", "--offline"],
            Some(&seed),
        )?;
        // Configuration a checkout may carry that would break the build if Cargo read it: a flag
        // that turns on a compile error in every package of the fixture, which no command line of
        // the adapter overrides, and a toolchain that does not exist.
        for dir in ["fork", "ws"] {
            write(
                &root.join(dir).join(".cargo/config.toml"),
                "[build]\nrustflags = [\"--cfg\", \"checkout_configuration_read\"]\n",
            )?;
            write(
                &root.join(dir).join("rust-toolchain.toml"),
                "[toolchain]\nchannel = \"0.0.0\"\n",
            )?;
        }
        Ok(Self {
            root,
            approved: Approved {
                name: "tiny-up".into(),
                version: "1.0.0".into(),
                archive: pinned(&archive)?,
            },
        })
    }
    pub(crate) fn units(&self) -> BTreeMap<String, Member> {
        [
            ("fork", "fork/Cargo.toml", "fork-dep"),
            ("core", "ws/core-a/Cargo.toml", "core-a"),
            ("mid", "ws/mid-b/Cargo.toml", "mid-b"),
            ("cli", "ws/cli-c/Cargo.toml", "cli-c"),
            ("private", "ws/private-d/Cargo.toml", "private-d"),
            ("solo-e", "ws/solo-e/Cargo.toml", "solo-e"),
            ("solo-f", "ws/solo-f/Cargo.toml", "solo-f"),
        ]
        .into_iter()
        .map(|(unit, manifest, package)| {
            (
                unit.to_owned(),
                Member {
                    manifest: self.root.join(manifest),
                    package: package.into(),
                },
            )
        })
        .collect()
    }
}
/// The vendored fork and the workspace with its four members.
fn sources(root: &Path) -> R {
    let manifest = |name: &str, extra: &str| {
        format!(
            "[package]\nname = \"{name}\"\nversion.workspace = true\nedition.workspace = true\nlicense.workspace = true\ndescription = \"{name}\"\n{extra}"
        )
    };
    write(
        &root.join("fork/Cargo.toml"),
        "[package]\nname = \"fork-dep\"\nversion = \"0.1.0\"\nedition = \"2024\"\nlicense = \"MIT\"\ndescription = \"a vendored fork\"\n[dependencies]\ntiny-up = \"1.0\"\n[workspace]\n",
    )?;
    write(
        &root.join("fork/src/lib.rs"),
        &format!("{GUARD}pub fn fork() -> u32 {{ tiny_up::base() + 40 }}\n"),
    )?;
    write(
        &root.join("ws/Cargo.toml"),
        "[workspace]\nmembers = [\"core-a\", \"mid-b\", \"cli-c\", \"private-d\", \"solo-e\", \"solo-f\"]\nresolver = \"3\"\n[workspace.package]\nversion = \"0.1.0\"\nedition = \"2024\"\nlicense = \"Apache-2.0\"\n[workspace.dependencies]\ncore-a = { version = \"0.1.0\", path = \"core-a\" }\nmid-b = { version = \"0.1.0\", path = \"mid-b\" }\nfork-dep = { version = \"0.1.0\", path = \"../fork\" }\n",
    )?;
    write(
        &root.join("ws/core-a/Cargo.toml"),
        &manifest("core-a", "[dependencies]\nfork-dep.workspace = true\n"),
    )?;
    write(
        &root.join("ws/core-a/src/lib.rs"),
        &format!("{GUARD}pub fn core() -> u32 {{ fork_dep::fork() + 1 }}\n"),
    )?;
    write(
        &root.join("ws/mid-b/Cargo.toml"),
        &manifest("mid-b", "[dependencies]\ncore-a.workspace = true\n"),
    )?;
    write(
        &root.join("ws/mid-b/src/lib.rs"),
        &format!("{GUARD}pub fn mid() -> u32 {{ core_a::core() * 2 }}\n"),
    )?;
    write(
        &root.join("ws/cli-c/Cargo.toml"),
        &manifest("cli-c", "[dependencies]\nmid-b.workspace = true\n"),
    )?;
    write(
        &root.join("ws/cli-c/src/main.rs"),
        &format!("{GUARD}fn main() {{ println!(\"{{}}\", mid_b::mid()); }}\n"),
    )?;
    write(
        &root.join("ws/private-d/Cargo.toml"),
        &manifest("private-d", "publish = false\n"),
    )?;
    write(&root.join("ws/private-d/src/lib.rs"), "pub fn d() {}\n")?;
    for solo in ["solo-e", "solo-f"] {
        write(
            &root.join(format!("ws/{solo}/Cargo.toml")),
            &manifest(solo, ""),
        )?;
        write(
            &root.join(format!("ws/{solo}/src/lib.rs")),
            &format!("{GUARD}pub fn solo() {{}}\n"),
        )?;
    }
    Ok(())
}
pub(crate) fn hex(body: &[u8]) -> String {
    Digest::from_bytes(body)
        .as_str()
        .trim_start_matches("sha256:")
        .to_owned()
}

/// The package adapters' binding for the fixture crates and a registry stand-in at `registry`.
/// A staging directory with no build-tool configuration in it or above it, created under `/tmp`
/// and removed when the handle is dropped.
pub(crate) fn clean_staging() -> R<tempfile::TempDir> {
    Ok(tempfile::Builder::new()
        .prefix("release-staging-")
        .tempdir_in(fs::canonicalize("/tmp")?)?)
}

/// The package adapters' binding for the fixture crates, a staging directory and a registry
/// stand-in at `registry`, which answers for a version apart from its index.
pub(crate) fn binding(staging: &Path, crates: &Crates, registry: &str) -> R<Binding> {
    let (cargo, rustc) = toolchain()?;
    Ok(Binding {
        cargo,
        rustc,
        tar: pinned(&which("tar")?)?,
        curl: pinned(&which("curl")?)?,
        search_path: search_path(),
        identity: CRATES_IO.into(),
        staging: staging.to_path_buf(),
        units: crates.units(),
        upstream: vec![crates.approved.clone()],
        registry: Registry {
            service: "lab-registry".into(),
            scheme: "http".into(),
            index: format!("{registry}/index/"),
            api: registry.into(),
            download: format!("{registry}/api/v1/crates"),
            owner: "release-owner".into(),
            authorization: None,
            timeout_seconds: 10,
            version_api: true,
            versions: Versions {
                replace: false,
                basis: pinned(&fixtures().join("registry-policy.txt"))?,
            },
        },
    })
}

fn bytes(key: &str, body: &[u8]) -> R<Bytes> {
    Ok(Bytes::of(Key::parse(key)?, body))
}
/// A round admitted and prepared through the journal's own rules, with these steps: id, kind and
/// destination. Its claims and observations are appended through the same rules.
pub(crate) fn round(steps: &[(&str, &str, Option<Target>)]) -> R<RoundCapture> {
    let d = Digest::from_bytes(b"fixture");
    let members = steps
        .iter()
        .map(|(id, kind, target)| {
            (
                (*id).to_owned(),
                Step {
                    operation: None,
                    version_use: None,
                    kind: (*kind).to_owned(),
                    needs: BTreeSet::new(),
                    target: target.clone(),
                },
            )
        })
        .collect();
    let registrations = steps
        .iter()
        .filter_map(|(_, kind, _)| {
            Some((
                (*kind).to_owned(),
                super::super::registration(kind, d.clone())?,
            ))
        })
        .collect::<BTreeMap<String, Registration>>();
    let mut r = RoundCapture::first(Entry::Admission {
        membership: Some(Box::new(Membership {
            follows: None,
            retirement_policy: None,
            round: "fixture".into(),
            product: "fixture".into(),
            version: "1".into(),
            environment: "lab".into(),
            description: bytes("description", b"description")?,
            bindings: bytes("bindings", b"bindings")?,
            statements: BTreeMap::new(),
            registrations,
            steps: members,
            batches: BTreeMap::new(),
            probes: BTreeSet::new(),
            leases: BTreeMap::new(),
            worker: "worker".into(),
            provider: ProviderIdentity {
                implementation: "pg".into(),
                version: "1".into(),
                namespace: "lab".into(),
                binding: d.clone(),
            },
            history: d,
        })),
        revision: Revision {
            pins: bytes("pins", b"pins")?,
            correction: None,
            parent: None,
        },
    })?;
    let prepared = Observation {
        step: None,
        fence: 0,
        outcome: Outcome::Prepared,
        state: None,
        correlation: String::new(),
        evidence: vec![bytes("prepared", b"prepared")?],
        reason: None,
        retry_after_ms: None,
        at_ms: None,
        handed_over_at_ms: None,
        acknowledged_at_ms: None,
        returned: None,
        reading: None,
        read_before: None,
    };
    append(&mut r, Entry::Observation { observed: prepared })?;
    Ok(r)
}
pub(crate) fn append(r: &mut RoundCapture, entry: Entry) -> R {
    let head = r.head.clone();
    r.append(r.sequence + 1, &head, entry)?;
    Ok(())
}
/// The effect digest of a step, as the host derives it.
pub(crate) fn effect(r: &RoundCapture, step: &str) -> R<Digest> {
    Ok(Digest::from_bytes(&canonical_json_bytes(&(
        &r.membership.round,
        &r.head,
        step,
    ))?))
}
/// A claim of a step without a destination, appended to the journal.
pub(crate) fn claim_read(r: &mut RoundCapture, step: &str) -> R<Claim> {
    let attempt = r.steps.get(step).map_or(1, |s| s.attempts + 1);
    let claim = Claim {
        intent: Intent {
            effect: effect(r, step)?,
            request: None,
            step: step.into(),
            target: None,
            before: None,
            after: Digest::from_bytes(step.as_bytes()),
            sealed: Vec::new(),
            coverage: None,
        },
        attempt,
        fence: r.sequence + 1,
        worker: r.membership.worker.clone(),
        claimed_at_ms: 1,
        lease_until_ms: 2,
    };
    append(
        r,
        Entry::Intent {
            claim: Box::new(claim.clone()),
        },
    )?;
    Ok(claim)
}
/// A claim of a write, not appended: a write's claim needs the owner's answer in the journal,
/// which the round tests record through the recorder.
pub(crate) fn claim_write(
    r: &RoundCapture,
    step: &str,
    target: Target,
    before: Option<Digest>,
    after: Digest,
    sealed: Vec<Bytes>,
) -> R<Claim> {
    Ok(Claim {
        intent: Intent {
            effect: effect(r, step)?,
            request: None,
            step: step.into(),
            target: Some(target),
            before,
            after,
            sealed,
            coverage: None,
        },
        attempt: 1,
        fence: r.sequence + 1,
        worker: r.membership.worker.clone(),
        claimed_at_ms: now_ms(),
        lease_until_ms: now_ms() + 60_000,
    })
}
pub(crate) fn target(service: &str, coordinate: &str) -> Target {
    Target {
        service: service.into(),
        coordinate: coordinate.into(),
        audience: "local".into(),
        authority: "local-owner".into(),
    }
}
pub(crate) fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}
