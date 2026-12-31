//! One whole release round run by the shipping composition on a private PostgreSQL ledger: the
//! operator's environment file installs both adapter families, the composition's resolver and the
//! round's authority; the adapters work against local stand-ins (a bare Git repository, the
//! hosted provider's stand-in, the registry and site stand-ins); the owner's recorder answers
//! through the command's own entry (`lifecycle::owner::answer`, as `critx-workflow authorize`
//! calls it); and the round's view (`critx_dash::release::view`) is taken at every stage. The
//! journal, the destinations and the view are checked at each stage, and each stage is written to
//! the directory `CRITX_WHOLE_ROUND_OUT` names, when set: the view as JSON and the sheet as text.
//!
//! The main round attaches a verdict recorded by `NativeCritic` with a stand-in executable.
//! Other cases isolate delivery and recovery with a fixture approval.
#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    reason = "J-TEST: a whole round against stand-ins in temporary directories; every step is an assertion"
)]

use super::{
    OperatorOptions, ReleaseHost,
    command::RoundCommand,
    resolver::PreparedRecord,
    targets::{
        cargo_adapter::standins::{self, Crates, Service},
        cloudflare_adapter::tests as site,
        environment::{FORMAT, Operator, Work},
        git_adapter::{self, Host, Identity, Listed, Mode, Projection, SourceBinding},
        github_adapter,
    },
    train_host::{Authority, Installed, PreparationError, TrainHost},
};
use crate::lifecycle::owner::{
    self, AnswerRequest, Channel,
    round::release_fixture::{WORK, Workspace, git},
};
use critx_state::release::{Coverage, Outcome, RoundCapture};
use critx_wire::{Bytes, Digest, Key, RecordRef, canonical_json_bytes};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fmt::Write as _,
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::Arc,
};

mod handoff;

const ROUND: &str = "atlas-1";
const SERVICE: &str = "lab-git";
const CI_WORKFLOW: &str = "name: checks\non: push\n";
const RELEASE_WORKFLOW: &str = "name: release\non:\n  workflow_dispatch:\n";
const ASSETS: [(&str, &str, &str); 3] = [
    ("linux", "atlas-linux.tar", "linux archive\n"),
    ("windows", "atlas-windows.zip", "windows archive\n"),
    ("sums", "SHA256SUMS", "sums\n"),
];

fn sha(text: &[u8]) -> String {
    Digest::from_bytes(text)
        .as_str()
        .trim_start_matches("sha256:")
        .to_owned()
}
fn program(path: &Path) -> git_adapter::Program {
    git_adapter::Program {
        path: path.to_path_buf(),
        sha256: sha(&fs::read(path).unwrap()),
    }
}

#[test]
fn image_reader_hashes_served_bytes_and_distinguishes_absence_from_unreadable() {
    use super::targets::oci_adapter;
    let root = tempfile::tempdir().unwrap();
    let transport = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/release-targets/skopeo-standin.py");
    let binding = git_adapter::Binding {
        format: git_adapter::BINDING_FORMAT.into(),
        programs: BTreeMap::from([("skopeo".into(), program(&transport))]),
        hosts: BTreeMap::new(),
        sources: BTreeMap::new(),
        scratch: root.path().join("scratch"),
        evidence: root.path().join("evidence"),
    };
    let env = git_adapter::Environment::new(
        binding,
        Arc::new(git_adapter::Directory(root.path().join("custody"))),
    )
    .unwrap();
    let dir = env.workdir().unwrap();
    let read = || oci_adapter::manifest(&env, "registry.example/atlas", "v1.0.0");
    fs::write(dir.join("tags"), "v0.9.9\n").unwrap();
    assert_eq!(read().unwrap(), None);
    fs::write(dir.join("tags"), "v1.0.0\n").unwrap();
    assert!(read().is_err());
    for raw in [
        b" {\"schemaVersion\":2}\n".as_slice(),
        b"{\"schemaVersion\":2}\n",
    ] {
        fs::write(dir.join("manifest"), raw).unwrap();
        assert_eq!(read().unwrap(), Some(Digest::from_bytes(raw)));
    }
}

#[test]
fn hosted_registry_reads_absence_lag_and_the_downloaded_archive() {
    use super::targets::cargo_adapter::Curl;
    let lab = Lab::new();
    let p = lab.environment().packages.unwrap();
    let scratch = lab.staged("read-only");
    let curl = Curl {
        program: &p.curl,
        timeout_seconds: 10,
        authorization: None,
        scratch: &scratch,
    };
    let read = |name| p.registry.read_version(&curl, name, "1.0.0");
    assert_eq!(read("not-published").unwrap(), None);
    let bytes = fs::read(&lab.crates.approved.archive.path).unwrap();
    assert_eq!(
        read("tiny-up").unwrap(),
        Some((bytes.len() as u64, Digest::from_bytes(&bytes)))
    );
    let archives = lab.registry.root.join("crates");
    fs::write(archives.join("tiny-up-1.0.0.crate"), b"changed").unwrap();
    assert!(read("tiny-up").is_err());
    lab.registry
        .control("/_control/mode", &json!({"lag":true}))
        .unwrap();
    let meta = br#"{"name":"new-crate","vers":"1.0.0"}"#;
    let mut frame = u32::try_from(meta.len()).unwrap().to_le_bytes().to_vec();
    frame.extend_from_slice(meta);
    frame.extend_from_slice(&0u32.to_le_bytes());
    assert_eq!(
        lab.registry
            .http("PUT", "/api/v1/crates/new", &frame)
            .unwrap()
            .0,
        200
    );
    assert!(read("new-crate").is_err());
}

/// The critic attachment of this test: the shipping authority for everything else.
struct Critic {
    inner: Arc<dyn Authority>,
    plan: RecordRef,
}
impl Authority for Critic {
    fn critic(
        &self,
        r: &RoundCapture,
        prepared: &Bytes,
        body: &[u8],
    ) -> Result<Bytes, PreparationError> {
        let p = PreparedRecord::read(body).map_err(|_unreadable| PreparationError::Correction)?;
        if Bytes::of(prepared.key.clone(), body) != *prepared
            || p.plan.as_ref() != Some(&self.plan)
            || p.head != r.head
        {
            return Err(PreparationError::Correction);
        }
        let approval = canonical_json_bytes(
            &json!({"fixture":"critic approval","plan":self.plan,"head":r.head}),
        )
        .unwrap();
        Ok(Bytes::of(
            Key::parse("critic/approval.json").unwrap(),
            &approval,
        ))
    }
    fn check(&self, r: &RoundCapture, coverage: &Coverage, pins: &[u8]) -> Result<(), String> {
        self.inner.check(r, coverage, pins)
    }
    fn description_key(&self, description: &[u8]) -> Result<Option<Key>, String> {
        self.inner.description_key(description)
    }
}

/// The lab: stand-ins, a workspace with the promoted plan, the enrollment and the operator's
/// environment.
struct Lab {
    round: &'static str,
    follows: Option<&'static str>,
    dir: tempfile::TempDir,
    /// The staging root, under `/tmp`: no build tool's configuration above it.
    staging: tempfile::TempDir,
    ws: Workspace,
    dest: PathBuf,
    gh: PathBuf,
    registry: Service,
    site: Service,
    crates: Crates,
    out: Option<PathBuf>,
    stage: std::cell::Cell<u32>,
    /// The claims' lease, shorter than the shipping one so that reconciliation comes soon.
    lease_ms: u64,
    /// The round's history at the latest status, kept beside each stage's capture.
    history: std::cell::RefCell<Vec<critx_state::release::Entry>>,
}

fn description() -> Value {
    let step = |id: &str, kind: &str, needs: &[&str], params: Value| json!({"id":id,"kind":kind,"needs":needs,"inputs":[],"outputs":[],"params":params});
    let write = |mut s: Value, destination: &str, inputs: &[&str]| {
        s["destination"] = json!(destination);
        s["authority"] = json!("publisher");
        s["inputs"] = json!(inputs);
        s
    };
    let source = json!({"source":"atlas"});
    let mut resolve_fork = step("resolve-fork", "lock.resolve", &[], json!({"unit":"fork"}));
    resolve_fork["outputs"] = json!([
        "crates/fork-dep/0.1.0.crate",
        "crates/fork-dep/0.1.0.publish.json"
    ]);
    let mut resolve_core = step(
        "resolve-core",
        "lock.resolve",
        &["resolve-fork"],
        json!({"unit":"core"}),
    );
    resolve_core["outputs"] = json!([
        "crates/core-a/0.1.0.crate",
        "crates/core-a/0.1.0.publish.json"
    ]);
    json!({"format":"critx.release-description/1","id":"atlas","version":"1.4.0","sources":["atlas"],
        "units":{
            "fork":{"repo":"atlas","kind":"manifest","path":"fork/Cargo.toml","uses":["uploaded"]},
            "core":{"repo":"atlas","kind":"manifest","path":"ws/core-a/Cargo.toml","uses":["uploaded"]},
            "site":{"repo":"atlas","kind":"artifact","path":"site","uses":["delivered"]},
            "access":{"repo":"atlas","kind":"artifact","path":"access","uses":["delivered"]}},
        "checks":{},"correction_evidence":"exact_plan",
        "destinations":{
            "main":{"target":"git","coordinate":"refs/heads/main","audience":"public"},
            "tag":{"target":"git","coordinate":"refs/tags/v1.4.0","audience":"public"},
            "fork-dep":{"target":"registry","coordinate":"fork-dep/0.1.0","audience":"public"},
            "core-a":{"target":"registry","coordinate":"core-a/0.1.0","audience":"public"},
            "transfer":{"target":"hosted","coordinate":"transfer-1","audience":"collaborators"},
            "inventory":{"target":"hosted","coordinate":"transfer-1/inventory.json","audience":"collaborators"},
            "linux":{"target":"hosted","coordinate":"transfer-1/atlas-linux.tar","audience":"collaborators"},
            "windows":{"target":"hosted","coordinate":"transfer-1/atlas-windows.zip","audience":"collaborators"},
            "sums":{"target":"hosted","coordinate":"transfer-1/SHA256SUMS","audience":"collaborators"},
            "publication":{"target":"hosted","coordinate":"v1.4.0","audience":"public"},
            "guide":{"target":"site","coordinate":"guide/version","audience":"public"},
            "guide-access":{"target":"site","coordinate":"guide/access","audience":"public"}},
        "authorities":{"publisher":{"role":"release-owner"}},
        "steps":[
            step("project","history.project",&[],source.clone()),
            step("scan","history.scan",&["project"],source.clone()),
            write(step("push","git.push",&["scan"],source.clone()),"main",&[]),
            step("checks","ci.observe",&["push"],source.clone()),
            write(step("tag","git.tag",&["checks"],source.clone()),"tag",&[]),
            resolve_fork,
            resolve_core,
            write(step("upload-fork","crate.upload",&["tag"],json!({"unit":"fork"})),"fork-dep",
                &["crates/fork-dep/0.1.0.crate","crates/fork-dep/0.1.0.publish.json"]),
            write(step("upload-core","crate.upload",&["upload-fork"],json!({"unit":"core"})),"core-a",
                &["crates/core-a/0.1.0.crate","crates/core-a/0.1.0.publish.json"]),
            write(step("create","transfer.create",&["tag"],source.clone()),"transfer",&[]),
            write(step("inventory","transfer.upload",&["create"],source.clone()),"inventory",&[]),
            write(step("linux","transfer.upload",&["create"],source.clone()),"linux",&[]),
            write(step("windows","transfer.upload",&["create"],source.clone()),"windows",&[]),
            write(step("sums","transfer.upload",&["create"],source.clone()),"sums",&[]),
            write(step("publish","hosted.release",&["tag","create","inventory","linux","windows","sums"],source.clone()),"publication",&[]),
            write(step("cleanup","transfer.delete",&["create","publish"],source),"transfer",&[]),
            write(step("deploy","worker.deploy",&["tag"],json!({"unit":"site"})),"guide",&["site"]),
            write(step("open","access.set",&["deploy"],json!({"unit":"access"})),"guide-access",&["access"])],
        "batches":{"source":{"steps":["push","tag"]},"packages":{"steps":["upload-fork","upload-core","create","inventory","linux","windows","sums","publish","cleanup"]},
            "site":{"steps":["deploy","open"]}},
        "validation":{"served":{"needs":["open"],"destination":"guide-access","reader":"public","predicate":"served"}}})
}

fn reset_stages(dir: &Path) {
    fs::create_dir_all(dir).unwrap();
    for entry in fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name();
        if name
            .to_str()
            .and_then(|s| s.split_once('-'))
            .is_some_and(|(number, label)| {
                number.parse::<u32>().is_ok()
                    && [
                        ".history.json",
                        ".capture.json",
                        ".view.json",
                        ".writes.json",
                        ".sheet.txt",
                    ]
                    .iter()
                    .any(|suffix| label.ends_with(suffix))
            })
        {
            fs::remove_file(entry.path()).unwrap();
        }
    }
}

#[test]
fn a_new_capture_set_drops_old_stages_and_keeps_unrelated_files() {
    let dir = tempfile::tempdir().unwrap();
    for name in ["02-old.view.json", "02-old.sheet.txt", "notes.txt"] {
        fs::write(dir.path().join(name), b"previous").unwrap();
    }
    reset_stages(dir.path());
    assert!(!dir.path().join("02-old.view.json").exists());
    assert!(!dir.path().join("02-old.sheet.txt").exists());
    assert_eq!(fs::read(dir.path().join("notes.txt")).unwrap(), b"previous");
}

impl Lab {
    fn new() -> Self {
        Self::with_description(&description())
    }
    fn with_description(input: &Value) -> Self {
        let dir = super::private_tempdir().unwrap();
        let staging = standins::clean_staging().unwrap();
        // The plan binds the description's canonical bytes, as the description reader gives them.
        let desc = crate::release_description::ReleaseDescription::read(
            &canonical_json_bytes(input).unwrap(),
        )
        .unwrap()
        .canonical()
        .to_vec();
        let ws = Workspace::promoted(
            &dir.path().join("workspace"),
            "atlas",
            &desc,
            &[
                ("README", "atlas\n"),
                ("site/index.html", "<h1>Guide</h1>\n"),
            ],
        );
        // The destination is bare. Count starts in its bound transport, even for an unchanged ref.
        let bare = dir.path().join("dest.git");
        let git = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .args(args)
                .stdin(std::process::Stdio::null())
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
        };
        git(&["init", "--bare", "--quiet", &bare.display().to_string()]);
        // The hosted provider's stand-in, bound by its own path and digest.
        let gh = dir.path().join("gh");
        fs::create_dir_all(&gh).unwrap();
        fs::copy(
            concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/release-targets/gh-standin.py"
            ),
            gh.join("gh"),
        )
        .unwrap();
        fs::set_permissions(gh.join("gh"), fs::Permissions::from_mode(0o755)).unwrap();
        let registry = Service::start("registry.py", &dir.path().join("registry"), &[]).unwrap();
        let site_service = Service::start("site.py", &dir.path().join("site"), &[]).unwrap();
        site::prior(&site_service).unwrap();
        let crates = Crates::new(&dir.path().join("crates")).unwrap();
        let lab = Self {
            round: ROUND,
            follows: None,
            dir,
            staging,
            ws,
            dest: bare,
            gh,
            registry,
            site: site_service,
            crates,
            out: std::env::var_os("CRITX_WHOLE_ROUND_OUT")
                .map(PathBuf::from)
                .inspect(|p| reset_stages(p)),
            stage: std::cell::Cell::new(0),
            lease_ms: 8_000,
            history: std::cell::RefCell::default(),
        };
        lab.write_gh(&json!([]), &json!([]));
        lab.wrappers();
        // The approved upstream archive is at the registry, as it is at the production one.
        let approved = fs::read(&lab.crates.approved.archive.path).unwrap();
        let meta = json!({"name":"tiny-up","vers":"1.0.0","deps":[],"features":{}}).to_string();
        let mut planted = u32::try_from(meta.len()).unwrap().to_le_bytes().to_vec();
        planted.extend_from_slice(meta.as_bytes());
        planted.extend_from_slice(&u32::try_from(approved.len()).unwrap().to_le_bytes());
        planted.extend_from_slice(&approved);
        assert_eq!(
            lab.registry
                .http("PUT", "/api/v1/crates/new", &planted)
                .unwrap()
                .0,
            200
        );
        lab
    }
    fn root(&self) -> &Path {
        self.dir.path()
    }
    /// The bound `git` and `gh`: wrappers around the real `git` and the stand-in that act on a
    /// flag file once (`flags/NAME`): drop a push before it leaves (its reply is lost), or end
    /// the controller that runs them while it prepares a push, right after a push, or while it
    /// reads the checks. Without a flag they only pass through.
    fn wrappers(&self) {
        let flags = self.root().join("flags");
        Self::git_transport(self.root(), &flags);
        let gh = format!(
            r#"#!/bin/sh
f='{flags}'
case "$*" in *workflows/ci.yml/runs*)
  if [ -e "$f/exit-reading" ]; then rm -f "$f/exit-reading"; kill -KILL $PPID; exit 1; fi;;
esac
exec python3 -I '{standin}' "$@"
"#,
            flags = flags.display(),
            standin = self.gh.join("gh").display()
        );
        fs::write(self.gh.join("gh-wrapper"), gh).unwrap();
        fs::set_permissions(
            self.gh.join("gh-wrapper"),
            fs::Permissions::from_mode(0o755),
        )
        .unwrap();
    }
    fn git_transport(root: &Path, flags: &Path) {
        fs::create_dir_all(flags).unwrap();
        fs::write(root.join("push-starts"), b"").unwrap();
        let git = standins::which("git").unwrap();
        let path = root.join("git");
        let script = format!(
            r#"#!/bin/sh
f='{flags}'
for a in "$@"; do
  if [ "$a" = push ]; then
    printf 'push\n' >> "$f/../push-starts" || exit 1
    printf '%s\n' "$*" >> "$f/../push-requests" || exit 1
    if [ -e "$f/drop-push" ]; then rm -f "$f/drop-push"; exit 1; fi
    if [ -e "$f/exit-after-push" ]; then rm -f "$f/exit-after-push"; '{git}' "$@" >/dev/null 2>&1; kill -KILL $PPID; exit 1; fi
  fi
  case "$a" in *refs/critx-sealed*)
    if [ -e "$f/exit-preparing" ]; then rm -f "$f/exit-preparing"; kill -KILL $PPID; exit 1; fi;;
  esac
done
exec '{git}' "$@"
"#,
            flags = flags.display(),
            git = git.display()
        );
        fs::write(&path, script).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }
    fn flag(&self, name: &str) {
        fs::write(self.root().join("flags").join(name), b"").unwrap();
    }
    fn state_dir(&self) -> PathBuf {
        self.root().join("state")
    }
    fn options(&self) -> OperatorOptions {
        OperatorOptions {
            root: self.state_dir(),
            credential_file: std::env::var_os("CRITX_DUROXIDE_TEST_PG_URL_FILE")
                .unwrap()
                .into(),
        }
    }
    fn staged(&self, name: &str) -> PathBuf {
        self.staging.path().join(name)
    }
    /// The gh stand-in's state: the runs it lists and what its dispatches do.
    fn write_gh(&self, runs: &Value, plan: &Value) {
        let commit = self.projected().unwrap_or_default();
        let state = json!({"host":"github.lab","repository":"lab/atlas",
            "files":{commit:{".github/workflows/ci.yml":CI_WORKFLOW,".github/workflows/release.yml":RELEASE_WORKFLOW}},
            "runs":runs,"releases":[],"next_id":100,"dispatch":{"plan":plan}});
        let path = self.gh.join("state.json");
        // Keep what the stand-in itself recorded (releases, ids) when only runs or plans change.
        let state = match fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        {
            Some(mut old) => {
                old["files"] = state["files"].clone();
                old["runs"] = merge_runs(&old["runs"], runs);
                old["dispatch"] = state["dispatch"].clone();
                old
            }
            None => state,
        };
        fs::write(path, state.to_string()).unwrap();
    }
    fn gh_state(&self) -> Value {
        serde_json::from_slice(&fs::read(self.gh.join("state.json")).unwrap()).unwrap()
    }
    fn dispatches(&self) -> usize {
        fs::read_to_string(self.gh.join("calls.jsonl"))
            .unwrap_or_default()
            .lines()
            .filter(|l| l.contains("\"dispatch\""))
            .count()
    }
    fn push_starts(&self) -> usize {
        fs::read_to_string(self.root().join("push-starts"))
            .unwrap()
            .lines()
            .count()
    }
    /// Git push starts and HTTP requests, including the registry archive planted during setup.
    fn writes(&self) -> [usize; 6] {
        [
            self.push_starts(),
            self.registry.count("PUT", "/api/v1/crates/new"),
            self.dispatches(),
            self.site.count(
                "POST",
                "/client/v4/accounts/acct/workers/scripts/guide/versions",
            ),
            self.site.count("POST", site::DEPLOYMENTS),
            self.site.count(
                "PUT",
                "/client/v4/accounts/acct/access/apps/guide-app/policies/policy",
            ),
        ]
    }
    fn dest_refs(&self) -> BTreeMap<String, String> {
        let out = std::process::Command::new("git")
            .arg(format!("--git-dir={}", self.dest.display()))
            .args(["for-each-ref", "--format=%(refname) %(objectname)"])
            .output()
            .unwrap();
        String::from_utf8(out.stdout)
            .unwrap()
            .lines()
            .filter_map(|l| l.split_once(' '))
            .map(|(a, b)| (a.to_owned(), b.to_owned()))
            .collect()
    }
    /// The projected commit, once the projection's store exists: the commit the push sends.
    fn projected(&self) -> Option<String> {
        let path = self.root().join("projected");
        fs::read_to_string(path).ok().map(|s| s.trim().to_owned())
    }

    /// The operator's environment: both adapter families, the work, one staging root.
    fn environment(&self) -> Operator {
        let scan = self.root().join("scan-list.json");
        fs::write(
            &scan,
            json!({"format":git_adapter::SCAN_LIST_FORMAT,"forbidden":[{"id":"secret","text":"PRIVATE-KEY"}]}).to_string(),
        )
        .unwrap();
        let transports = git_adapter::Binding {
            format: git_adapter::BINDING_FORMAT.into(),
            programs: BTreeMap::from([
                ("git".to_owned(), program(&self.root().join("git"))),
                ("gh".to_owned(), program(&self.gh.join("gh-wrapper"))),
            ]),
            hosts: BTreeMap::from([(
                SERVICE.to_owned(),
                Host {
                    host: "github.lab".into(),
                    repository: "lab/atlas".into(),
                    git: self.dest.display().to_string(),
                },
            )]),
            sources: BTreeMap::from([(
                "atlas".to_owned(),
                SourceBinding {
                    service: Some(SERVICE.into()),
                    repository: Some(self.ws.source.clone()),
                    projection: Some(if self.follows.is_some() {
                        Projection {
                            mode: Mode::Forward,
                            reference: "refs/heads/main".into(),
                            remove: vec![],
                            identity: None,
                        }
                    } else {
                        Projection {
                            mode: Mode::Root,
                            reference: "refs/heads/main".into(),
                            remove: vec![],
                            identity: Some(Identity {
                                name: "Atlas Release".into(),
                                email: "release@example.invalid".into(),
                                date: "2026-12-01T00:00:00Z".into(),
                                message: "Atlas 1.4.0".into(),
                            }),
                        }
                    }),
                    scan: Some(Listed {
                        sha256: sha(&fs::read(&scan).unwrap()),
                        path: scan,
                    }),
                },
            )]),
            scratch: self.staged("git-scratch"),
            evidence: self.staged("git-evidence"),
        };
        let packages =
            standins::binding(&self.staged("packages"), &self.crates, &self.registry.url())
                .unwrap();
        fs::create_dir_all(self.staged("site")).unwrap();
        let site = site::binding(&self.staged("site"), &self.site).unwrap();
        Operator {
            format: FORMAT.into(),
            staging: self.staging.path().to_path_buf(),
            transports,
            packages: Some(packages),
            site: Some(site),
            work: Some(Work {
                workspace: self.ws.root.canonical_path().to_path_buf(),
                work: WORK.into(),
                critic_journal: Some(self.root().join("journal")).filter(|p| p.exists()),
            }),
        }
    }
    async fn enroll(&self) {
        ReleaseHost::bootstrap(
            self.options(),
            self.root().join("local-target"),
            super::super::now().unwrap() + 2 * 86_400_000,
        )
        .await
        .unwrap();
        let write = |name: &str, body: &[u8]| {
            let path = self.state_dir().join(name);
            fs::write(&path, body).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        };
        write(
            "bindings-lab.json",
            json!({"environment":"lab","targets":{"git":SERVICE,"hosted":SERVICE,"registry":"lab-registry","site":"lab-site"},
                "operations":{SERVICE:{"v1.4.0":"hosted_publication","v1.4.1":"hosted_publication"}},
                "authorities":{"publisher":"release-owner"}}).to_string().as_bytes(),
        );
        write(
            "environment.json",
            &serde_json::to_vec(&self.environment()).unwrap(),
        );
    }
    /// The shipping composition from the environment file, with the fixture's critic.
    fn installed(&self) -> Installed {
        composed(&self.options(), self.lease_ms)
    }
    async fn train(&self, command: RoundCommand) -> Value {
        let response = Box::pin(TrainHost::execute_with(
            Some(self.options()),
            &command,
            self.installed(),
        ))
        .await;
        response.document
    }
    async fn start(&self, wait: u64) -> Value {
        let desc = self.ws.root.canonical_path().join("description.json");
        let pins = self.root().join("pins.json");
        fs::write(&pins, json!({"atlas": self.ws.commit}).to_string()).unwrap();
        self.train(RoundCommand::Start {
            description: desc,
            pins,
            bindings: "lab".into(),
            round: self.round.into(),
            follows: self.follows.map(str::to_owned),
            wait_seconds: wait,
        })
        .await
    }
    async fn resume(&self, wait: u64) -> Value {
        self.train(RoundCommand::Resume {
            round: self.round.into(),
            wait_seconds: wait,
        })
        .await
    }
    async fn status(&self) -> RoundCapture {
        let host = ReleaseHost::open_train(&self.options()).await.unwrap();
        let r = host.train().status(self.round).await.unwrap();
        if self.out.is_some() {
            *self.history.borrow_mut() = host.train().history(self.round).await.unwrap();
        }
        host.shutdown().await.unwrap();
        r
    }
    /// Resume until `done` holds of the round, at most a minute.
    async fn until(&self, what: &str, done: impl Fn(&RoundCapture) -> bool) -> RoundCapture {
        for _ in 0..12 {
            let r = self.status().await;
            if done(&r) {
                return r;
            }
            self.resume(5).await;
        }
        let r = self.status().await;
        if !done(&r) {
            let unsettled: BTreeMap<&String, &critx_state::release::StepCapture> = r
                .steps
                .iter()
                .filter(|(_, s)| s.observed.as_ref().is_some_and(|o| !o.outcome.satisfies()))
                .collect();
            panic!(
                "{what}: {}\n{}",
                json!(outcomes(&r)),
                serde_json::to_string_pretty(&unsettled).unwrap()
            );
        }
        r
    }
    /// The owner's recorder, through the command's own entry: show the sheet, or answer it.
    fn answer(&self, batch: Option<String>, allow: Option<bool>) -> Value {
        self.answer_rows(batch, vec![], allow)
            .unwrap_or_else(|e| panic!("the recorder refused: {e}"))
    }
    /// The same with rows named one by one (`STEP@N-CODE`); a refusal is returned as its text.
    fn answer_rows(
        &self,
        batch: Option<String>,
        effects: Vec<String>,
        allow: Option<bool>,
    ) -> Result<Value, String> {
        let mut selection = String::new();
        if let Some(b) = &batch {
            let _ = write!(selection, " --batch {b}");
        }
        for e in &effects {
            let _ = write!(selection, " --effect {e}");
        }
        let round = self.round;
        let line = match allow {
            Some(true) => format!("critx-workflow authorize {round}{selection} --allow"),
            Some(false) => format!("critx-workflow authorize {round}{selection} --deny"),
            None => format!("critx-workflow authorize {round}"),
        };
        let request = AnswerRequest {
            round: round.into(),
            batch,
            effects,
            allow,
            work: Some(WORK.into()),
            channel: Channel::Terminal { line },
            enrollment: Some((self.state_dir(), self.options().credential_file)),
            ..AnswerRequest::default()
        };
        let root = self.ws.root.clone();
        std::thread::spawn(move || owner::answer(&root, &request).map_err(|e| e.to_string()))
            .join()
            .unwrap()
    }
    /// The sheet's number and check code as the sheet prints them.
    fn shown(&self) -> (String, String) {
        let v = self.answer(None, None);
        let text = said(&v);
        let sheet = v
            .pointer("/result/sheet")
            .or_else(|| v.pointer("/sheet"))
            .unwrap();
        let code = format!("{}-{}", sheet["number"], sheet["check"].as_str().unwrap());
        (code, text)
    }
    /// Write the stage's view and sheet, and return the view.
    fn record_stage(&self, name: &str, r: &RoundCapture, sheet: Option<&str>) -> Value {
        let view = serde_json::to_value(critx_dash::release::view(r)).unwrap();
        let n = self.stage.get() + 1;
        self.stage.set(n);
        if let Some(out) = &self.out {
            fs::write(
                out.join(format!("{n:02}-{name}.writes.json")),
                json!(self.writes()).to_string(),
            )
            .unwrap();
            fs::write(
                out.join(format!("{n:02}-{name}.view.json")),
                serde_json::to_vec_pretty(&view).unwrap(),
            )
            .unwrap();
            fs::write(
                out.join(format!("{n:02}-{name}.capture.json")),
                serde_json::to_vec_pretty(r).unwrap(),
            )
            .unwrap();
            // The history the capture replays from: the view's example serves it in a browser.
            fs::write(
                out.join(format!("{n:02}-{name}.history.json")),
                serde_json::to_vec(&self.history.borrow()[..usize::try_from(r.sequence).unwrap()])
                    .unwrap(),
            )
            .unwrap();
            if let Some(text) = sheet {
                fs::write(out.join(format!("{n:02}-{name}.sheet.txt")), text).unwrap();
            }
        }
        println!("STAGE {n:02} {name} {}", json!(outcomes(r)));
        view
    }
    fn tagged_bundle(&self, commit: &str, version: &str) -> (String, Vec<u8>) {
        let store = self.root().join("projection-store");
        let bundle = self.root().join("objects.bundle");
        let git = |args: &[&str]| -> String {
            let out = std::process::Command::new("git")
                .arg(format!("--git-dir={}", store.display()))
                .args([
                    "-c",
                    "user.name=Atlas Release",
                    "-c",
                    "user.email=release@example.invalid",
                    "-c",
                    "tag.gpgSign=false",
                ])
                .args(args)
                .env("GIT_COMMITTER_DATE", "2026-12-01T00:00:00Z")
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8(out.stdout).unwrap().trim().to_owned()
        };
        // The annotated tag at the projected commit, sealed with the commit's objects.
        let name = format!("v{version}");
        let reference = format!("refs/tags/{name}");
        git(&[
            "tag",
            "-a",
            "-m",
            &format!("Atlas {version}"),
            &name,
            commit,
        ]);
        let tag = git(&["rev-parse", &reference]);
        git(&[
            "bundle",
            "create",
            &bundle.display().to_string(),
            "refs/heads/main",
            &reference,
        ]);
        (tag, fs::read(bundle).unwrap())
    }

    fn judged_files(&self, r: &RoundCapture) -> Vec<(String, Vec<u8>)> {
        let commit = self.projected().unwrap();
        let version = &r.membership.version;
        let name = format!("v{version}");
        let (tag, bundle) = self.tagged_bundle(&commit, version);
        let update = |reference: &str| {
            let u = if reference.starts_with("refs/tags/") {
                json!({"ref":reference,"old":null,"new":tag,"peeled":commit})
            } else {
                json!({"ref":reference,"old":self.dest_refs().get(reference),"new":commit})
            };
            canonical_json_bytes(&json!({"format":git_adapter::UPDATE_FORMAT,"updates":[u]}))
                .unwrap()
        };
        let members:Vec<_>=ASSETS.iter().map(|(_,file,text)|json!({"key":file,"length":text.len(),"sha256":sha(text.as_bytes())})).collect();
        let mut children = vec![
            json!({"kind":"release-draft","id":"release-draft","tag":name,"title":name,"notes":format!("Atlas {version}")}),
        ];
        children.extend(ASSETS.iter().map(
            |(_, file, _)| json!({"kind":"release-asset","id":format!("asset:{file}"),"file":file}),
        ));
        children.push(json!({"kind":"release-publish","id":"release-publish"}));
        let inventory=canonical_json_bytes(&json!({"format":"regen.release-inventory/1","repository":"lab/atlas","version":version,"commit":commit,"files":members,"children":children})).unwrap();
        let draft=canonical_json_bytes(&json!({"format":github_adapter::TRANSFER_FORMAT,"repository":"lab/atlas","tag":"transfer-1","title":"Transfer","body":"Sealed files"})).unwrap();
        let hosted = json!({"format":github_adapter::HOSTED_FORMAT,"repository":"lab/atlas","workflow_sha256":sha(RELEASE_WORKFLOW.as_bytes()),
            "commit":commit,"inventory_sha256":sha(&inventory),"expires":"2027-12-31T00:00:00Z","transfer":"transfer-1"});
        let observe = json!({"format":github_adapter::CI_OBSERVE_FORMAT,"repository":"lab/atlas",
            "workflow":".github/workflows/ci.yml","workflow_sha256":sha(CI_WORKFLOW.as_bytes()),
            "commit":commit,"event":"push","jobs":["build"]});
        let mut files = vec![
            (
                "steps/push/update.json".to_owned(),
                update("refs/heads/main"),
            ),
            ("steps/push/objects.bundle".to_owned(), bundle.clone()),
            (
                "steps/tag/update.json".to_owned(),
                update(&format!("refs/tags/{name}")),
            ),
            ("steps/tag/objects.bundle".to_owned(), bundle),
            ("steps/create/draft.json".into(), draft.clone()),
            ("steps/cleanup/draft.json".into(), draft),
            ("steps/inventory/inventory.json".into(), inventory.clone()),
            ("steps/publish/inventory.json".into(), inventory),
            (
                "steps/checks/observe.json".to_owned(),
                canonical_json_bytes(&observe).unwrap(),
            ),
            (
                "steps/publish/hosted.json".to_owned(),
                canonical_json_bytes(&hosted).unwrap(),
            ),
        ];
        files.extend(
            ASSETS
                .iter()
                .map(|(id, file, text)| (format!("steps/{id}/{file}"), text.as_bytes().to_vec())),
        );
        if r.membership.steps.contains_key("post-tag") {
            let mut gate = observe;
            gate["jobs"] = json!(["distribution"]);
            files.push((
                "steps/post-tag/checks.json".into(),
                canonical_json_bytes(&gate).unwrap(),
            ));
        }
        // The archives and metadata this round's lock.resolve sealed, as the journal names them.
        for (name, dir) in [("fork-dep", "fork-dep/0.1.0"), ("core-a", "core-a/0.1.0")] {
            let sealed = self.staged("packages").join("sealed").join(dir);
            files.push((
                format!("crates/{name}/0.1.0.crate"),
                fs::read(sealed.join("archive.crate")).unwrap(),
            ));
            files.push((
                format!("crates/{name}/0.1.0.publish.json"),
                fs::read(sealed.join("publish.json")).unwrap(),
            ));
        }
        for (b, mut f) in site::site_files(&self.root().join("site-files"), "Guide 1.4.0").unwrap()
        {
            let mut body = Vec::new();
            std::io::Read::read_to_end(&mut f, &mut body).unwrap();
            files.push((b.key.as_str().to_owned(), body));
        }
        let (_, open) = site::rules();
        let rule = canonical_json_bytes(&serde_json::to_value(&open).unwrap()).unwrap();
        files.push(("access/rule.json".to_owned(), rule));
        files
    }
}

#[test]
fn an_up_to_date_push_still_counts_as_a_send() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    Lab::git_transport(root, &root.join("flags"));
    git(root, &["init", "--quiet"]);
    git(root, &["commit", "--allow-empty", "-qm", "source"]);
    git(root, &["init", "--bare", "--quiet", "dest.git"]);
    let commit = git(root, &["rev-parse", "HEAD"]);
    for count in 1..=2 {
        let output = std::process::Command::new(root.join("git"))
            .current_dir(root)
            .args(["push", "--atomic", "--force-with-lease=refs/heads/main:"])
            .arg(root.join("dest.git"))
            .arg("HEAD:refs/heads/main")
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        assert_eq!(
            git(&root.join("dest.git"), &["rev-parse", "refs/heads/main"]),
            commit
        );
        assert_eq!(
            fs::read_to_string(root.join("push-starts"))
                .unwrap()
                .lines()
                .count(),
            count
        );
    }
}

/// The shipping composition from the operator's environment file, with the fixture's critic and
/// a lease of `lease_ms`.
fn composed(options: &OperatorOptions, lease_ms: u64) -> Installed {
    let installed = Installed::composition(options).unwrap();
    let inner = installed.authority_attached().unwrap();
    let environment =
        Operator::read(&fs::read(options.root.join("environment.json")).unwrap()).unwrap();
    let work = environment.work.unwrap();
    if work.critic_journal.is_some() {
        return installed.with_lease_ms(lease_ms);
    }
    let root = crate::RepositoryRoot::open_absolute(&work.workspace).unwrap();
    let plan = owner::round::current_plan(&root, &work.work).unwrap();
    installed
        .with_authority(Arc::new(Critic { inner, plan }))
        .with_lease_ms(lease_ms)
}

/// What the recorder says to the person: its text.
fn said(v: &Value) -> String {
    v.get("text")
        .and_then(Value::as_str)
        .map_or_else(|| owner::text(v), str::to_owned)
}
fn merge_runs(old: &Value, new: &Value) -> Value {
    let mut runs: Vec<Value> = old.as_array().cloned().unwrap_or_default();
    for run in new.as_array().into_iter().flatten() {
        if !runs.iter().any(|r| r["id"] == run["id"]) {
            runs.push(run.clone());
        }
    }
    json!(runs)
}
fn outcomes(r: &RoundCapture) -> BTreeMap<String, String> {
    r.membership
        .steps
        .keys()
        .map(|id| {
            let s = r.steps.get(id);
            let o = s.and_then(|s| s.observed.as_ref()).map_or_else(
                || {
                    if s.is_some_and(|s| s.claim.is_some()) {
                        "claimed".to_owned()
                    } else {
                        "-".to_owned()
                    }
                },
                |o| format!("{:?}", o.outcome).to_lowercase(),
            );
            (id.clone(), o)
        })
        .collect()
}
fn outcome(r: &RoundCapture, step: &str) -> Option<Outcome> {
    r.steps
        .get(step)
        .and_then(|s| s.observed.as_ref())
        .map(|o| o.outcome)
}
fn step_state<'a>(view: &'a Value, id: &str) -> &'a Value {
    view["steps"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == id)
        .map_or(&Value::Null, |s| &s["state"])
}

/// Enroll, start the round, run the reads that need no answer, make the owner's decision on the
/// files that may leave and let the hosted provider list the checks' run: everything before the
/// first sheet. `plan` gives the hosted provider's answers to dispatches at the pushed commit.
/// Returns the pushed commit and the round after preparation.
async fn ready(
    lab: &Lab,
    config: &std::ffi::OsStr,
    plan: impl Fn(&str) -> Value,
) -> (String, RoundCapture) {
    ready_with(lab, config, plan, |_| ()).await
}

async fn ready_with(
    lab: &Lab,
    config: &std::ffi::OsStr,
    plan: impl Fn(&str) -> Value,
    change_judged_files: impl FnOnce(&mut Vec<(String, Vec<u8>)>),
) -> (String, RoundCapture) {
    if lab.follows.is_none() {
        lab.enroll().await;
    }
    let prior_writes = lab.writes();
    let prior_refs = lab.dest_refs();

    // 1. Prepare: the round starts, preparation is recorded with the critic's approval of the
    //    prepared record, and the reads that need no answer run.
    let started = lab.start(10).await;
    assert_eq!(started["ok"], true, "{started}");
    let attachment = started["result"]["dashboard"]["attachment"]
        .as_str()
        .unwrap_or_default();
    assert!(
        Path::new(attachment).starts_with(config),
        "the round is attached to the workspace's dashboard: {started}"
    );
    let attached: Value = serde_json::from_slice(&fs::read(attachment).unwrap()).unwrap();
    assert_eq!(
        Path::new(attached["credential"]["path"].as_str().unwrap()),
        lab.options().credential_file,
        "the view uses the enrolled file in place"
    );
    assert_eq!(lab.writes(), prior_writes);
    let r = lab
        .until("the reads of preparation", |r| {
            ["project", "scan", "resolve-fork", "resolve-core"]
                .iter()
                .all(|s| outcome(r, s) == Some(Outcome::Read))
        })
        .await;
    let prepared = r.preparation.as_ref().unwrap();
    assert_eq!(prepared.outcome, Outcome::Prepared);
    assert_eq!(
        prepared.evidence.len(),
        2,
        "the prepared record and the approval"
    );
    assert_eq!(lab.dest_refs(), prior_refs);
    assert_eq!(
        lab.registry.count("PUT", "/api/v1/crates/new"),
        1,
        "only the planted upstream archive"
    );
    // The projection the push sends: the store the resolver seals objects from.
    let pins = lab
        .state_dir()
        .join(format!("train-object-{}", r.revision.pins.sha256.as_str()));
    let custody_dir = lab.root().join("custody");
    fs::create_dir_all(&custody_dir).unwrap();
    fs::copy(&pins, custody_dir.join(r.revision.pins.sha256.as_str())).unwrap();
    let projector = Arc::new(
        git_adapter::Environment::new(
            lab.environment().transports,
            Arc::new(git_adapter::Directory(custody_dir)),
        )
        .unwrap(),
    );
    let (_, store) = git_adapter::projection(&projector, &r, "atlas").unwrap();
    let out = std::process::Command::new("git")
        .arg(format!("--git-dir={}", store.display()))
        .args(["rev-parse", "refs/heads/main"])
        .output()
        .unwrap();
    let commit = String::from_utf8(out.stdout).unwrap().trim().to_owned();
    fs::write(lab.root().join("projected"), &commit).unwrap();
    let _ = fs::remove_dir_all(lab.root().join("projection-store"));
    std::process::Command::new("cp")
        .args(["-r", &store.display().to_string()])
        .arg(lab.root().join("projection-store"))
        .status()
        .unwrap();

    // The owner's decision judges every file that may leave.
    let mut files = lab.judged_files(&r);
    change_judged_files(&mut files);
    assert_eq!(lab.writes(), prior_writes);
    if lab.follows.is_none() {
        let unattached = release_facts(lab, r.sequence, true).await;
        assert!(unattached.complete().is_err());
        assert!(
            unattached
                .current
                .unwrap_err()
                .contains("no fulfilled journalled decision")
        );
    }
    lab.record_stage("prepared", &r, None);
    lab.ws.decide(&files);
    // The hosted provider lists the checks' run at the pushed commit.
    lab.write_gh(
        &json!([{"id":7,"run_attempt":1,"status":"completed","conclusion":"success","display_title":"checks",
            "head_sha":commit,"event":"push","workflow":"ci.yml","jobs":[{"id":1,"name":"build","status":"completed","conclusion":"success"}],"log":""}]),
        &plan(&commit),
    );

    (commit, r)
}

fn independently_deployable_site() -> Value {
    let mut desc = description();
    let deploy = desc["steps"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|s| s["id"] == "deploy")
        .unwrap();
    deploy["needs"] = json!([]);
    let open = desc["steps"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|s| s["id"] == "open")
        .unwrap();
    open["needs"] = json!(["deploy", "tag"]);
    desc
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires a fresh private PostgreSQL database and its URL file"]
async fn whole_round_a_forward_fix_after_failed_windows_checks() {
    let config = std::env::var_os("XDG_CONFIG_HOME").unwrap();
    let desc = independently_deployable_site();
    let mut lab = Lab::with_description(&desc);
    let jobs = |commit: &str, id: u64, result: &str| {
        json!([{"id":id,"run_attempt":1,"status":"completed","conclusion":result,
        "display_title":"source checks","head_sha":commit,"event":"push","workflow":"ci.yml",
        "jobs":[{"id":1,"name":"linux","status":"completed","conclusion":"success"},
                {"id":2,"name":"windows","status":"completed","conclusion":result}],"log":""}])
    };
    let required = |files: &mut Vec<(String, Vec<u8>)>| {
        let (_, body) = files
            .iter_mut()
            .find(|(k, _)| k == "steps/checks/observe.json")
            .unwrap();
        let mut d: Value = serde_json::from_slice(body).unwrap();
        d["jobs"] = json!(["linux", "windows"]);
        *body = canonical_json_bytes(&d).unwrap();
    };
    let (a, _) = ready_with(&lab, &config, |_| json!([]), required).await;
    let first_jobs = jobs(&a, 70, "failure");
    let mut provider = lab.gh_state();
    provider["runs"] = first_jobs.clone();
    fs::write(
        lab.gh.join("state.json"),
        serde_json::to_vec(&provider).unwrap(),
    )
    .unwrap();
    let (code, sheet) = lab.shown();
    lab.record_stage("first-sheet", &lab.status().await, Some(&sheet));
    let answer = lab.answer(Some(format!("all@{code}")), Some(true));
    assert_eq!(answer["recorded"], true, "{answer}");
    let failed = lab
        .until("failed Windows check and settled site", |r| {
            outcome(r, "checks") == Some(Outcome::Failed)
                && outcome(r, "deploy") == Some(Outcome::Applied)
        })
        .await;
    assert_eq!(
        lab.dest_refs(),
        BTreeMap::from([("refs/heads/main".into(), a.clone())])
    );
    assert_eq!(lab.push_starts(), 1);
    assert_job_attempt(&lab, &failed, &a, 70, "failure");
    lab.record_stage("failed", &failed, Some(&said(&answer)));
    let retired = lab
        .train(RoundCommand::Retire {
            round: ROUND.into(),
        })
        .await;
    assert_eq!(
        retired["result"]["version_disposition"]["released"], true,
        "{retired}"
    );
    let before = lab.status().await;
    assert_eq!(before.current_follower, None);
    let earlier_work = install_following_work(&mut lab, &desc);
    let (b, admitted) = ready_with(
        &lab,
        &config,
        |commit| json!([{"mode":"accept","head_sha":commit}]),
        required,
    )
    .await;
    assert_ne!(a, b);
    assert!(admitted.revision.parent.is_none() && admitted.revision.correction.is_none());
    assert_eq!(admitted.answer_sequence, 0);
    let mut provider = lab.gh_state();
    provider["runs"] = merge_runs(&first_jobs, &jobs(&b, 80, "success"));
    fs::write(
        lab.gh.join("state.json"),
        serde_json::to_vec(&provider).unwrap(),
    )
    .unwrap();
    let earlier_page = serde_json::to_value(earlier_work.dashboard(ROUND)).unwrap();
    assert!(
        earlier_page["release"]["lineage"]
            .to_string()
            .contains("followed by atlas-2")
    );
    if let Some(out) = &lab.out {
        fs::write(
            out.join("predecessor-dashboard.json"),
            serde_json::to_vec_pretty(&earlier_page).unwrap(),
        )
        .unwrap();
    }
    finish_following_release(&lab, &before, &a, &b).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires a fresh private PostgreSQL database and its URL file"]
async fn whole_round_a_following_version_preserves_the_settled_tag() {
    let config = std::env::var_os("XDG_CONFIG_HOME").unwrap();
    let mut lab = Lab::new();
    let (old, _) = ready(&lab, &config, |_| json!([])).await;
    allow(&lab, "source", "the first tag", |r| {
        outcome(r, "tag") == Some(Outcome::Applied)
    })
    .await;
    let tag = lab.dest_refs()["refs/tags/v1.4.0"].clone();
    let closed = lab
        .train(RoundCommand::Retire {
            round: ROUND.into(),
        })
        .await;
    assert_eq!(closed["result"]["version_disposition"]["released"], false);
    lab.round = "atlas-2";
    lab.follows = Some(ROUND);
    let refused = lab.start(0).await;
    assert_eq!(refused["error"]["code"], "coordinate_reserved", "{refused}");
    assert!(
        refused["error"]["message"]
            .as_str()
            .unwrap()
            .contains("tag at")
    );
    let mut desc = description();
    desc["version"] = json!("1.4.1");
    desc["destinations"]["tag"]["coordinate"] = json!("refs/tags/v1.4.1");
    desc["destinations"]["publication"]["coordinate"] = json!("v1.4.1");
    install_following_work(&mut lab, &desc);
    let (new, _) = ready(&lab, &config, |_| json!([])).await;
    // The stand-in already has a run with id 7 at the first commit.
    lab.write_gh(&json!([{"id":8,"run_attempt":1,"status":"completed","conclusion":"success","display_title":"checks","head_sha":new,"event":"push","workflow":"ci.yml","jobs":[{"id":1,"name":"build","status":"completed","conclusion":"success"}],"log":""}]),&json!([]));
    let (code, sheet) = lab.shown();
    lab.record_stage("new-version-sheet", &lab.status().await, Some(&sheet));
    let answer = lab.answer(Some(format!("all@{code}")), Some(true));
    assert_eq!(answer["recorded"], true);
    let delivered = lab
        .until("new version tag", |r| {
            outcome(r, "tag") == Some(Outcome::Applied)
        })
        .await;
    assert_eq!(lab.push_starts(), 4);
    assert_eq!(lab.dest_refs()["refs/tags/v1.4.0"], tag);
    assert_eq!(git(&lab.dest, &["rev-parse", "refs/tags/v1.4.0^{}"]), old);
    assert_eq!(git(&lab.dest, &["rev-parse", "refs/tags/v1.4.1^{}"]), new);
    lab.record_stage("new-tag", &delivered, Some(&said(&answer)));
}

fn install_following_work(lab: &mut Lab, desc: &Value) -> Workspace {
    let b_root = lab.root().join("fixed-workspace");
    fs::create_dir(&b_root).unwrap();
    git(
        &b_root,
        &[
            "clone",
            "--quiet",
            "--branch",
            "main",
            lab.dest.to_str().unwrap(),
            "atlas",
        ],
    );
    let work = Workspace::promoted(
        &b_root,
        "atlas",
        crate::release_description::ReleaseDescription::read(&canonical_json_bytes(desc).unwrap())
            .unwrap()
            .canonical(),
        &[("README", "Windows fix\n")],
    );
    let earlier = std::mem::replace(&mut lab.ws, work);
    lab.round = "atlas-2";
    lab.follows = Some(ROUND);
    fs::write(
        lab.state_dir().join("environment.json"),
        serde_json::to_vec(&lab.environment()).unwrap(),
    )
    .unwrap();
    earlier
}

fn assert_job_attempt(lab: &Lab, round: &RoundCapture, commit: &str, id: u64, windows: &str) {
    let o = round.steps["checks"].observed.as_ref().unwrap();
    let receipt = o
        .evidence
        .iter()
        .find(|b| b.key.as_str() == "ci/reading.json")
        .unwrap();
    let raw = fs::read(lab.staged("git-evidence").join(receipt.sha256.as_str())).unwrap();
    assert_eq!(Bytes::of(receipt.key.clone(), &raw), *receipt);
    let doc: Value = serde_json::from_slice(&raw).unwrap();
    assert_eq!(doc["commit"], commit);
    assert_eq!(doc["workflow"], ".github/workflows/ci.yml");
    assert_eq!(doc["runs"].as_array().unwrap().len(), 1);
    let run = &doc["runs"][0];
    assert_eq!((&run["run"], &run["attempt"]), (&json!(id), &json!(1)));
    assert_eq!(
        run["required"],
        json!([{"job":"linux","conclusion":"success"},{"job":"windows","conclusion":windows}])
    );
}

async fn finish_following_release(lab: &Lab, before: &RoundCapture, a: &str, b: &str) {
    let (code, sheet) = lab.shown();
    assert!(
        sheet.contains(ROUND)
            && sheet.contains(before.head.as_str())
            && sheet.contains(a)
            && sheet.contains(b),
        "{sheet}"
    );
    lab.record_stage("following-sheet", &lab.status().await, Some(&sheet));
    let page = lab.ws.dashboard(lab.round);
    if let Some(out) = &lab.out {
        fs::write(
            out.join("following-dashboard.json"),
            serde_json::to_vec_pretty(&page).unwrap(),
        )
        .unwrap();
    }
    let answer = lab.answer(Some(format!("all@{code}")), Some(true));
    assert_eq!(answer["recorded"], true, "{answer}");
    let complete = lab
        .until("following release complete", RoundCapture::complete)
        .await;
    assert_eq!(outcome(&complete, "deploy"), Some(Outcome::Correspondence));
    assert_eq!(outcome(&complete, "push"), Some(Outcome::Applied));
    assert_eq!(outcome(&complete, "checks"), Some(Outcome::Read));
    assert_eq!(outcome(&complete, "tag"), Some(Outcome::Applied));
    assert_job_attempt(lab, &complete, b, 80, "success");
    assert_ne!(
        before.write_row("push").unwrap().decision,
        complete.write_row("push").unwrap().decision
    );
    let requests = fs::read_to_string(lab.root().join("push-requests")).unwrap();
    let lines: Vec<_> = requests.lines().collect();
    assert_eq!(lines.len(), 3);
    assert!(
        lines[0].contains("--force-with-lease=refs/heads/main: ")
            && lines[0].ends_with(&format!("{a}:refs/heads/main"))
    );
    assert!(
        lines[1].contains(&format!("--force-with-lease=refs/heads/main:{a} "))
            && lines[1].ends_with(&format!("{b}:refs/heads/main"))
    );
    assert!(lines[2].contains("--force-with-lease=refs/tags/v1.4.0: "));
    assert_eq!(lab.push_starts(), 3);
    assert_eq!(lab.dest_refs()["refs/heads/main"], b);
    assert_eq!(git(&lab.dest, &["rev-parse", "refs/tags/v1.4.0^{}"]), b);
    assert_eq!(
        lab.writes()[4],
        1,
        "the shared deployment was not sent again"
    );
    lab.record_stage("following-delivered", &complete, Some(&said(&answer)));
    let verified = lab
        .train(RoundCommand::Verify {
            round: lab.round.into(),
        })
        .await;
    assert_eq!(verified["ok"], true, "{verified}");
    let host = ReleaseHost::open_train(&lab.options()).await.unwrap();
    for id in [ROUND, lab.round] {
        let history = host.train().history(id).await.unwrap();
        let answers: Vec<_> = history
            .iter()
            .filter_map(|e| match e {
                critx_state::release::Entry::Answer { authorization, .. } => Some(authorization),
                _ => None,
            })
            .collect();
        assert_eq!(answers.len(), 1);
        assert!(
            critx_protocol::decode(
                "critx.release-authorization/2",
                answers[0].as_bytes(),
                &critx_wire::Limits::default()
            )
            .is_ok()
        );
        let status = lab.train(RoundCommand::Status { round: id.into() }).await;
        assert_eq!(status["ok"], true, "{status}");
        if let Some(out) = &lab.out {
            fs::write(
                out.join(format!("{id}-status.json")),
                serde_json::to_vec_pretty(&status).unwrap(),
            )
            .unwrap();
        }
    }
    let after = host.train().status(ROUND).await.unwrap();
    assert_eq!(
        (after.sequence, &after.head),
        (before.sequence, &before.head)
    );
    assert_eq!(after.current_follower.as_deref(), Some(lab.round));
    host.shutdown().await.unwrap();
}

async fn check_openings(lab: &Lab) {
    let options = lab.options();
    let path = options.root.join("enrollment.json");
    let original = fs::read(&path).unwrap();
    for (field, wrong) in [
        ("format", json!("unknown")),
        ("uid", json!(rustix::process::geteuid().as_raw() + 1)),
        ("history", json!(Digest::from_bytes(b"other history"))),
        ("credential", json!(Digest::from_bytes(b"other credential"))),
    ] {
        let mut enrollment: Value = serde_json::from_slice(&original).unwrap();
        enrollment[field] = wrong;
        fs::write(&path, enrollment.to_string()).unwrap();
        assert!(
            matches!(
                ReleaseHost::open_recorder(&options).await,
                Err(super::Error::Custody)
            ),
            "{field}"
        );
    }
    fs::write(path, original).unwrap();
    let mut op = lab.environment();
    std::os::unix::fs::symlink(lab.staged("site"), lab.staged("alias")).unwrap();
    for dir in [
        op.staging.join("../outside"),
        op.staging.join("alias/subdirectory"),
    ] {
        let site = op.site.as_mut().unwrap();
        let scratch = std::mem::replace(&mut site.scratch, dir.clone());
        assert!(op.staging_root().is_err());
        let site = op.site.as_mut().unwrap();
        site.scratch = scratch;
        let evidence = std::mem::replace(&mut site.evidence, dir);
        assert!(op.staging_root().is_err());
        op.site.as_mut().unwrap().evidence = evidence;
    }
    op.transports.scratch = op.packages.as_ref().unwrap().staging.join("work/core");
    assert!(op.staging_root().unwrap_err().contains("overlap"));
}

fn check_prepared(r: &RoundCapture, verdict: &RecordRef) {
    assert!(
        r.preparation
            .as_ref()
            .unwrap()
            .evidence
            .iter()
            .any(|e| e.key == verdict.key && e.sha256 == verdict.sha256)
    );
    let view = serde_json::to_value(critx_dash::release::view(r)).unwrap();
    // The push waits for the owner's answer: no answer is recorded for it.
    assert_eq!(step_state(&view, "push"), "not_started", "{view}");
    let push = view["steps"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == "push")
        .unwrap();
    assert!(push["claim"].is_null());
    assert!(
        push["words"]
            .as_str()
            .unwrap()
            .contains("no claim or allowing answer")
    );
}

fn check_initial_sheet(sheet: &str, commit: &str) {
    assert!(sheet.contains("source"), "{sheet}");
    assert!(sheet.contains(&format!("lab/atlas at {commit}")), "{sheet}");
    for (_, file, body) in ASSETS {
        assert!(
            sheet.contains(&format!("asset:{file}: lab/atlas/v1.4.0/{file}")),
            "{sheet}"
        );
        assert!(
            sheet.contains(&format!(
                "file {file}  {} bytes  sha256:{}",
                body.len(),
                sha(body.as_bytes())
            )),
            "{sheet}"
        );
    }
    for field in [
        "release-draft:",
        "release-publish:",
        "dispatch expires 2027-12-31T00:00:00Z",
        "retention as the bound workflow sets it; the observed expiry is shown once the run is read",
        "(unpublished); readers: repository collaborators until publication",
        "\n        Inventory: sha256:",
        "permanent",
        "Sealed draft fields for lab/atlas/transfer-1",
        "\n      Title:\n        Transfer\n      Body:\n        Sealed files",
        "collaborators",
    ] {
        assert!(sheet.contains(field), "{field}: {sheet}");
    }
}

fn check_packaged_commit(lab: &Lab, packaged: &str) {
    let archive = lab
        .staged("packages")
        .join("sealed/core-a/0.1.0/archive.crate");
    let vcs = std::process::Command::new("tar")
        .arg("-xzOf")
        .arg(archive)
        .arg("core-a-0.1.0/.cargo_vcs_info.json")
        .output()
        .unwrap();
    assert!(
        vcs.status.success(),
        "{}",
        String::from_utf8_lossy(&vcs.stderr)
    );
    let vcs: Value = serde_json::from_slice(&vcs.stdout).unwrap();
    assert_eq!(vcs["git"]["sha1"], packaged);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires a fresh private PostgreSQL database and its URL file"]
async fn whole_round_from_the_operators_file_to_the_view() {
    // `train start` attaches the round to the workspace's dashboard in the user's configuration
    // directory: this test writes only where the caller pointed it.
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .expect("set XDG_CONFIG_HOME to a private directory for this test");
    let lab = Lab::new();
    let crate_source = lab.crates.root.join("ws");
    git(&crate_source, &["init", "-q", "--template="]);
    git(&crate_source, &["add", "."]);
    git(&crate_source, &["commit", "-qm", "Package the fixture"]);
    let packaged = git(&crate_source, &["rev-parse", "HEAD"]);
    let verdict = lab.ws.critic(lab.root());
    let (commit, r) = ready(
        &lab,
        &config,
        |commit| json!([{"mode":"accept","head_sha":commit}]),
    )
    .await;
    check_packaged_commit(&lab, &packaged);
    check_prepared(&r, &verdict);
    check_openings(&lab).await;
    // 2. The sheet, as the person reads it.
    let (code, sheet) = lab.shown();
    let r = lab.status().await;
    lab.record_stage("sheet", &r, Some(&sheet));

    check_initial_sheet(&sheet, &commit);
    // 3. Allow the source batch: push and tag.
    let answered = lab.answer(Some(format!("source@{code}")), Some(true));
    assert_eq!(answered["recorded"], true, "{answered}");
    let r = lab
        .until("push and tag", |r| {
            outcome(r, "tag") == Some(Outcome::Applied)
        })
        .await;
    assert_eq!(outcome(&r, "push"), Some(Outcome::Applied));
    assert_eq!(outcome(&r, "checks"), Some(Outcome::Read));
    let refs = lab.dest_refs();
    assert_eq!(refs.get("refs/heads/main"), Some(&commit), "{refs:?}");
    let tag = refs.get("refs/tags/v1.4.0").cloned().unwrap_or_default();
    assert_ne!(tag, commit, "an annotated tag: {refs:?}");
    assert_eq!(lab.push_starts(), 2, "one push request per write");
    let view = lab.record_stage("pushed-and-tagged", &r, Some(&said(&answered)));
    assert_eq!(step_state(&view, "tag"), "applied", "{view}");
    assert_eq!(step_state(&view, "upload-fork"), "not_started", "{view}");

    // 4. Allow the packages: two crates in provider order, and the hosted publication.
    let (code, sheet) = lab.shown();
    lab.record_stage("packages-sheet", &lab.status().await, Some(&sheet));
    let answered = lab.answer(Some(format!("packages@{code}")), Some(true));
    assert_eq!(answered["recorded"], true, "{answered}");
    let r = lab
        .until("the uploads and the publication", |r| {
            ["upload-fork", "upload-core", "publish", "cleanup"]
                .iter()
                .all(|s| outcome(r, s) == Some(Outcome::Applied))
        })
        .await;
    assert_eq!(
        lab.registry.count("PUT", "/api/v1/crates/new"),
        3,
        "the planted archive and two uploads"
    );
    let provider = r.steps["upload-fork"].observed.as_ref().unwrap().at_ms;
    let consumer = r.steps["upload-core"].observed.as_ref().unwrap().at_ms;
    assert!(provider < consumer, "provider order");
    assert_eq!(lab.dispatches(), 1);
    let releases = lab.gh_state()["releases"].clone();
    assert_eq!(releases[0]["draft"], false, "{releases}");
    lab.record_stage("packages-published", &r, Some(&said(&answered)));

    // 5. Allow the site: deploy, then open.
    let (code, sheet) = lab.shown();
    lab.record_stage("site-sheet", &lab.status().await, Some(&sheet));
    let answered = lab.answer(Some(format!("site@{code}")), Some(true));
    assert_eq!(answered["recorded"], true, "{answered}");
    let r = lab
        .until("the site", |r| outcome(r, "open") == Some(Outcome::Applied))
        .await;
    assert_eq!(outcome(&r, "deploy"), Some(Outcome::Applied));
    assert_eq!(lab.writes(), [2, 3, 1, 1, 1, 1]);
    let (status, body) = lab.site.http("GET", "/", b"").unwrap();
    assert_eq!(status, 200);
    assert!(String::from_utf8_lossy(&body).contains("Guide 1.4.0"));
    let view = lab.record_stage("site-open", &r, Some(&said(&answered)));
    assert_eq!(view["summary"]["held"], json!([]), "{view}");

    // 6. Verify: the probes, then every destination read again; then retirement is refused.
    let verified = lab
        .train(RoundCommand::Verify {
            round: ROUND.into(),
        })
        .await;
    assert_eq!(verified["ok"], true, "{verified}");
    assert_eq!(verified["result"]["verified"], true);
    let r = lab.status().await;
    let view = lab.record_stage("verified", &r, None);
    assert_eq!(view["state"], "verified", "{view}");
    let retired = lab
        .train(RoundCommand::Retire {
            round: ROUND.into(),
        })
        .await;
    assert_eq!(retired["error"]["code"], "round_closed", "{retired}");
    // Nothing was sent twice.
    assert_eq!(lab.writes(), [2, 3, 1, 1, 1, 1]);
}

async fn release_facts(
    lab: &Lab,
    sequence: u64,
    live: bool,
) -> owner::round::projection::Projection {
    let recorder = ReleaseHost::open_recorder(&lab.options()).await.unwrap();
    let (capture, facts) = owner::round::projection::project(
        &recorder,
        &owner::round::WorkBinding {
            root: &lab.ws.root,
            work: None,
            operator: Some(lab.environment()),
        },
        ROUND,
        (!live).then_some(sequence),
    )
    .await
    .unwrap();
    assert_eq!(capture.sequence, sequence);
    facts
}

fn git_facts(p: &owner::round::projection::Projection, id: &str) -> Value {
    let row = &p.rows[id];
    let Ok(owner::round::projection::Payload::Git(update)) = &row.payload else {
        panic!("missing git update for {id}: {:?}", row.payload);
    };
    json!({"decision":row.decision,"head":row.head,"files":row.entries(),"target":row.target,"update":update,"settlement":row.settlement})
}

async fn two_corrections(lab: &Lab, failed: &RoundCapture) -> (RoundCapture, Value) {
    let original = git_facts(&release_facts(lab, failed.sequence, false).await, "tag");
    let (prior, mut files) =
        owner::judged_delivery(&lab.ws.root, WORK, &lab.ws.root, &lab.root().join("out")).unwrap();
    let originals = prior
        .inventory
        .iter()
        .map(|b| (b.key.to_string(), files.remove(&b.key).unwrap()))
        .collect::<Vec<_>>();
    let same_pins = lab.ws.decide(&originals);
    assert_ne!(original["decision"], json!(same_pins));
    reviewed_rebind(lab, failed, "missing-job", b"<h1>Interim guide</h1>\n").await;
    lab.until("the second post-tag check failed", |r| {
        outcome(r, "post-tag") == Some(Outcome::Failed)
    })
    .await;
    let (code, _) = lab.shown();
    lab.answer_rows(None, vec![format!("upload-fork@{code}")], Some(true))
        .unwrap();
    let again = lab
        .until("fork archive settled under the interim decision", |r| {
            outcome(r, "upload-fork") == Some(Outcome::Applied)
        })
        .await;
    reviewed_rebind(lab, &again, "build", b"<h1>Corrected guide</h1>\n").await;
    (again, original)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires a fresh private PostgreSQL database and its URL file"]
async fn whole_round_a_reviewed_correction_keeps_applied_writes() {
    let config = std::env::var_os("XDG_CONFIG_HOME").expect("set XDG_CONFIG_HOME");
    let mut desc = description();
    let steps = desc["steps"].as_array_mut().unwrap();
    for step in &mut *steps {
        if matches!(step["id"].as_str(), Some("deploy" | "create" | "publish")) {
            step["needs"]
                .as_array_mut()
                .unwrap()
                .push(json!("post-tag"));
        }
    }
    steps.push(json!({"id":"post-tag","kind":"ci.observe","needs":["tag"],"inputs":[],"outputs":[],"params":{"source":"atlas"}}));
    let lab = Lab::with_description(&desc);
    let (projected, prepared) = ready(
        &lab,
        &config,
        |commit| json!([{"mode":"accept","head_sha":commit}]),
    )
    .await;
    let live = release_facts(&lab, prepared.sequence, true).await;
    assert!(live.complete().is_ok(), "{live:?}");
    let Ok(owner::round::projection::Payload::Publication(record, inv, _)) =
        &live.rows["publish"].payload
    else {
        panic!("missing unclaimed publication");
    };
    assert_eq!(record.commit, projected);
    assert_ne!(record.commit, lab.ws.commit);
    assert!(!inv.children.is_empty());
    let (code, old_sheet) = lab.shown();
    lab.record_stage("original-sheet", &prepared, Some(&old_sheet));
    lab.answer(Some(format!("source@{code}")), Some(true));
    let failed = lab
        .until("the post-tag check failed", |r| {
            outcome(r, "post-tag") == Some(Outcome::Failed)
        })
        .await;
    assert_eq!(outcome(&failed, "tag"), Some(Outcome::Applied));
    assert!(!failed.answers.contains_key("deploy"));
    assert_eq!(lab.writes(), [2, 1, 0, 0, 0, 0]);
    lab.record_stage("source-applied", &failed, None);
    let (again, original) = two_corrections(&lab, &failed).await;
    // The controller that admitted the correction exited. Resume it in a fresh process.
    assert_eq!(
        lab.controller(&["resume", ROUND, "--wait-seconds", "1"]),
        Some(0)
    );
    let successor = lab
        .until("the corrected check passed", |r| {
            outcome(r, "post-tag") == Some(Outcome::Read)
        })
        .await;
    assert!(successor.answers.is_empty());
    assert_eq!(successor.steps["tag"].claim, failed.steps["tag"].claim);
    assert_eq!(lab.push_starts(), 2);
    assert_eq!(
        successor.write_row("upload-fork").unwrap().head,
        &again.head
    );
    for sequence in [failed.sequence, again.sequence, successor.sequence] {
        let p = release_facts(&lab, sequence, false).await;
        assert_eq!(p.sequence, sequence);
        assert_eq!(git_facts(&p, "tag"), original);
    }
    check_pre_answer_prefix(&lab, prepared.sequence, &successor.revision.pins).await;
    let (next, sheet) = lab.shown();
    assert_ne!(next, code);
    let digest = sha(b"<h1>Corrected guide</h1>\n");
    assert!(
        sheet.contains(&digest) && !old_sheet.contains(&digest),
        "{sheet}"
    );
    lab.record_stage("successor-sheet", &successor, Some(&sheet));
    check_successor(&lab, &successor, &sheet, &projected, &digest);
    lab.answer(Some(format!("all@{next}")), Some(true));
    check_successor_answer(&lab).await;
    let opened = lab
        .until("publication and corrected site", |r| {
            outcome(r, "cleanup") == Some(Outcome::Applied)
                && outcome(r, "open") == Some(Outcome::Applied)
        })
        .await;
    assert_eq!(
        lab.site.http("GET", "/", b"").unwrap().1,
        b"<h1>Corrected guide</h1>\n"
    );
    lab.record_stage("corrected-site", &opened, None);
    let result = lab
        .train(RoundCommand::Verify {
            round: ROUND.into(),
        })
        .await;
    assert_eq!(result["ok"], true, "{result}");
    lab.record_stage("verified", &lab.status().await, None);
    assert_eq!(lab.writes(), [2, 3, 1, 1, 1, 1]);
}

fn check_successor(
    lab: &Lab,
    successor: &RoundCapture,
    sheet: &str,
    projected: &str,
    digest: &str,
) {
    let (proposed, delivered) = sheet
        .split_once("Already delivered (not part of your answer)")
        .unwrap();
    assert!(!proposed.contains("Batch source") && proposed.contains(projected));
    for id in ["push", "tag", "upload-fork"] {
        let row = successor.write_row(id).unwrap();
        assert!(delivered.contains(row.head.as_str()));
        assert!(delivered.contains(row.decision.unwrap().decision.sha256.as_str()));
        assert!(delivered.contains(row.settlement.unwrap().evidence[0].sha256.as_str()));
    }
    let page = lab.ws.dashboard(ROUND);
    let view = page.release.as_ref().unwrap();
    assert_eq!(view.sequence, successor.sequence);
    assert!(!view.batches.iter().any(|b| b.name == "source"));
    for (id, value) in [
        ("tag", "Applied by this round."),
        ("publish", projected),
        ("deploy", digest),
    ] {
        assert!(
            view.steps
                .iter()
                .find(|s| s.id == id)
                .unwrap()
                .delivery
                .as_ref()
                .unwrap()
                .contains(value)
        );
    }
    if let Some(out) = &lab.out {
        fs::write(
            out.join("successor-detail.json"),
            serde_json::to_vec_pretty(&page).unwrap(),
        )
        .unwrap();
    }
}

async fn check_successor_answer(lab: &Lab) {
    let host = ReleaseHost::open_train(&lab.options()).await.unwrap();
    let history = host.train().history(ROUND).await.unwrap();
    host.shutdown().await.unwrap();
    let (sheet, answer) = history
        .iter()
        .rev()
        .find_map(|e| match e {
            critx_state::release::Entry::Answer {
                sheet,
                authorization,
            } => Some((sheet, authorization)),
            _ => None,
        })
        .unwrap();
    let critx_protocol::Record::ReleaseAuthorizationV2(answer) = critx_protocol::decode(
        "critx.release-authorization/2",
        answer.as_bytes(),
        &critx_wire::Limits::default(),
    )
    .unwrap() else {
        unreachable!()
    };
    let members: std::collections::BTreeSet<_> =
        answer.members.iter().map(|m| m.step.as_str()).collect();
    assert_eq!(members, sheet.rows.keys().map(String::as_str).collect());
    assert!(members.contains("publish") && members.contains("deploy"));
    assert!(
        ["tag", "push", "upload-fork"]
            .iter()
            .all(|id| !members.contains(id))
    );
}

async fn check_pre_answer_prefix(lab: &Lab, sequence: u64, later_pins: &Bytes) {
    let recorder = ReleaseHost::open_recorder(&lab.options()).await.unwrap();
    let refused = recorder
        .captured_input(ROUND, sequence, later_pins)
        .await
        .unwrap_err();
    assert!(
        refused.to_string().contains("not one of round"),
        "{refused}"
    );
    let before_answer = release_facts(lab, sequence, false).await;
    assert!(before_answer.complete().is_err());
    assert!(before_answer.rows["publish"].decision.is_none());
}

async fn unavailable_rebind(lab: &Lab, command: &impl Fn() -> RoundCommand, key: &str) {
    let (candidate, _) =
        owner::judged_delivery(&lab.ws.root, WORK, &lab.ws.root, &lab.root().join("out")).unwrap();
    let work = lab.ws.root.canonical_path();
    let critx_protocol::Record::Decision(decision) = critx_protocol::decode(
        critx_protocol::Decision::FORMAT,
        &fs::read(work.join(candidate.decision.key.as_str())).unwrap(),
        &critx_wire::Limits::default(),
    )
    .unwrap() else {
        unreachable!()
    };
    let snapshot = &decision.snapshot;
    let blob = work.join(format!(
        ".critx/work/{WORK}/blobs/{}",
        candidate.candidate.sha256
    ));
    let missing = lab.root().join("candidate-backup");
    fs::rename(&blob, &missing).unwrap();
    let unavailable = lab.train(command()).await;
    fs::create_dir(&blob).unwrap();
    let unreadable = lab.train(command()).await;
    fs::remove_dir(&blob).unwrap();
    fs::rename(&missing, &blob).unwrap();
    let manifest = work.join(snapshot.key.as_str());
    fs::rename(&manifest, &missing).unwrap();
    let no_manifest = lab.train(command()).await;
    fs::write(&manifest, b"wrong retained bytes").unwrap();
    let damaged_manifest = lab.train(command()).await;
    fs::rename(&missing, &manifest).unwrap();
    for (message, restore) in [
        (rebind_delivery_refusal(&unavailable), &candidate.candidate),
        (rebind_delivery_refusal(&no_manifest), snapshot),
        (rebind_delivery_refusal(&damaged_manifest), snapshot),
    ] {
        assert!(
            message.contains("proposed files unknown")
                && message.contains(key)
                && message.contains(&format!(
                    "Restore {} ({} bytes, sha256:{})",
                    restore.key, restore.byte_len, restore.sha256
                ))
                && !message.contains("Keep the delivered bytes.")
                // A record names its own key; no other storage path or I/O text appears.
                && !message
                    .replace(restore.key.as_str(), "")
                    .contains(".critx/work/")
                && !message.contains("No such file"),
            "{message}"
        );
    }
    let message = rebind_delivery_refusal(&unreadable);
    assert!(message.contains("proposed files unknown"), "{message}");
    assert!(
        message.contains("The proposed decision's retained files could not be read."),
        "{message}"
    );
    assert!(
        !message.contains("Restore ")
            && !message.contains("Keep the delivered bytes.")
            && !message.contains(".critx/work/"),
        "{message}"
    );
}

fn rebind_delivery_refusal(v: &Value) -> &str {
    assert_eq!(v["error"]["code"], "rebind_refused", "{v}");
    let message = v["error"]["message"].as_str().unwrap();
    assert!(
        !message.starts_with("Supply the reviewed change"),
        "{message}"
    );
    message
}

async fn reviewed_rebind(lab: &Lab, failed: &RoundCapture, job: &str, page: &[u8]) {
    let (pins, old, _) = lab.ws.correct(job, page);
    let (prior, mut bodies) =
        owner::judged_delivery(&lab.ws.root, WORK, &lab.ws.root, &lab.root().join("out")).unwrap();
    let original_files: Vec<_> = prior
        .inventory
        .iter()
        .map(|b| (b.key.to_string(), bodies.remove(&b.key).unwrap()))
        .collect();
    let mut altered = original_files.clone();
    let (step, key) = if outcome(failed, "publish") == Some(Outcome::Applied) {
        ("publish", "steps/publish/inventory.json")
    } else if outcome(failed, "upload-fork") == Some(Outcome::Applied) {
        ("upload-fork", "crates/fork-dep/0.1.0.publish.json")
    } else {
        ("push", "steps/push/objects.bundle")
    };
    altered
        .iter_mut()
        .find(|(k, _)| k == key)
        .unwrap()
        .1
        .push(b' ');
    // These stand-ins all have revision two; fulfilled() selects the first key on a tie.
    let changed = lab.ws.decide_named(&altered, &format!("changed-{job}"));
    let pins_path = lab.root().join("successor.json");
    let change = lab.root().join("change.json");
    let rebind = || RoundCommand::Rebind {
        round: ROUND.into(),
        from: failed.head.to_string(),
        pins: pins_path.clone(),
        change: change.clone(),
    };
    fs::write(&pins_path, &pins).unwrap();
    fs::write(
        &change,
        json!({"format":owner::round::CORRECTION_FORMAT,"work":WORK,"decision":changed})
            .to_string(),
    )
    .unwrap();
    let refused = lab.train(rebind()).await;
    let why = rebind_delivery_refusal(&refused);
    assert!(
        why.contains(key) && why.contains(step) && why.contains("following round"),
        "{why}"
    );
    assert!(why.contains("Keep the delivered bytes."), "{why}");
    assert!(!why.contains("Restore "), "{why}");
    if job == "missing-job" {
        unavailable_rebind(lab, &rebind, key).await;
    }
    let intact = lab.status().await;
    assert_eq!(
        (&intact.head, intact.answer_sequence),
        (&failed.head, failed.answer_sequence)
    );
    let decision = lab
        .ws
        .decide_named(&original_files, &format!("accepted-{job}"));
    for (p, record, accepted) in [
        (pins.clone(), &old, false),
        (
            json!({"atlas":"f".repeat(40)}).to_string(),
            &decision,
            false,
        ),
        (pins, &decision, true),
    ] {
        fs::write(&pins_path, p).unwrap();
        fs::write(
            &change,
            json!({"format":owner::round::CORRECTION_FORMAT,"work":WORK,"decision":record})
                .to_string(),
        )
        .unwrap();
        if accepted {
            if job == "missing-job" {
                rebind_needs_work_and_settled_bodies(lab, failed, &rebind).await;
            }
            assert_eq!(
                lab.controller(&[
                    "rebind",
                    ROUND,
                    "--from",
                    failed.head.as_str(),
                    "--pins",
                    pins_path.to_str().unwrap(),
                    "--change",
                    change.to_str().unwrap()
                ]),
                Some(0)
            );
        } else {
            let result = lab.train(rebind()).await;
            assert_eq!(result["error"]["code"], "correction_unreviewed", "{result}");
        }
    }
}

async fn rebind_needs_work_and_settled_bodies(
    lab: &Lab,
    failed: &RoundCapture,
    command: &impl Fn() -> RoundCommand,
) {
    let installed = lab.installed();
    let reader = lab.ws.observe();
    let busy = Box::pin(TrainHost::execute_with(
        Some(lab.options()),
        &command(),
        installed,
    ))
    .await;
    let busy_at_open = Box::pin(TrainHost::execute(Some(lab.options()), &command())).await;
    drop(reader);
    for response in [busy, busy_at_open] {
        let error = &response.document["error"];
        assert_eq!(error["code"], "work_busy", "{error}");
        assert_eq!(
            error["message"],
            "Workflow is running a command on this work. Try again when it finishes."
        );
    }

    let push = &failed.steps["push"].claim.as_ref().unwrap().intent.sealed;
    let member = push
        .iter()
        .find(|b| b.key.as_str().ends_with(".bundle"))
        .unwrap();
    let blob = lab
        .ws
        .root
        .canonical_path()
        .join(format!(".critx/work/{WORK}/blobs/{}", member.sha256));
    let backup = lab.root().join("push-backup");
    fs::rename(&blob, &backup).unwrap();
    for damaged in [false, true] {
        if damaged {
            let mut altered = fs::read(&backup).unwrap();
            altered[0] ^= 1;
            fs::write(&blob, altered).unwrap();
        }
        let result = lab.train(command()).await;
        let why = rebind_delivery_refusal(&result);
        assert!(
            why.contains(&format!(
                "Restore {} ({} bytes, sha256:{})",
                member.key, member.byte_len, member.sha256
            )),
            "{why}"
        );
        let after = lab.status().await;
        assert_eq!(
            (&after.head, after.answer_sequence),
            (&failed.head, failed.answer_sequence)
        );
    }
    fs::rename(backup, blob).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires a fresh private PostgreSQL database and its URL file"]
async fn whole_round_refuses_both_publishers_of_one_crate() {
    let config = std::env::var_os("XDG_CONFIG_HOME").expect("set XDG_CONFIG_HOME");
    let lab = Lab::new();
    ready(&lab, &config, |_| json!([])).await;
    allow(&lab, "source", "push and tag", |r| {
        outcome(r, "tag") == Some(Outcome::Applied)
    })
    .await;
    let transfers = ["create", "inventory", "linux", "windows", "sums"];
    let (code, _) = lab.shown();
    lab.answer_rows(
        None,
        transfers.iter().map(|id| format!("{id}@{code}")).collect(),
        Some(true),
    )
    .unwrap();
    let r = lab
        .until("transfer inputs", |r| {
            transfers
                .iter()
                .all(|id| outcome(r, id) == Some(Outcome::Applied))
        })
        .await;
    let (current, mut bodies) =
        owner::judged_delivery(&lab.ws.root, WORK, &lab.ws.root, &lab.root().join("out")).unwrap();
    let mut files: Vec<_> = current
        .inventory
        .iter()
        .map(|b| (b.key.to_string(), bodies.remove(&b.key).unwrap()))
        .collect();
    let (_, archive) = files
        .iter()
        .find(|(k, _)| k == "crates/fork-dep/0.1.0.crate")
        .unwrap();
    let sum = sha(archive);
    let file = json!({"key":"fork-dep-0.1.0.crate","length":archive.len(),"sha256":sum});
    let (_, raw) = files
        .iter_mut()
        .find(|(k, _)| k == "steps/publish/inventory.json")
        .unwrap();
    let mut inv: Value = serde_json::from_slice(raw).unwrap();
    inv["files"].as_array_mut().unwrap().push(file);
    inv["children"].as_array_mut().unwrap().push(json!({"kind":"crate","id":"crate:fork-dep@0.1.0","file":"fork-dep-0.1.0.crate","name":"fork-dep","version":"0.1.0","cksum":sum}));
    *raw = canonical_json_bytes(&inv).unwrap();
    let hash = sha(raw);
    let (_, raw) = files
        .iter_mut()
        .find(|(k, _)| k == "steps/publish/hosted.json")
        .unwrap();
    let mut h: Value = serde_json::from_slice(raw).unwrap();
    h["inventory_sha256"] = json!(hash);
    h["registry"] = json!({"service":"lab-registry","owner":"lab-owner"});
    *raw = canonical_json_bytes(&h).unwrap();
    lab.ws.decide_named(&files, "conflicting-publishers");
    for id in ["publish", "upload-fork"] {
        let error = lab
            .installed()
            .resolver()
            .unwrap()
            .recheck(&r, id)
            .unwrap_err();
        assert!(error.contains("both publish fork-dep/0.1.0"), "{error}");
    }
    let (code, sheet) = lab.shown();
    lab.record_stage("publisher-sheet", &r, Some(&sheet));
    let writes = lab.writes();
    lab.answer_rows(
        None,
        ["publish", "upload-fork"]
            .map(|id| format!("{id}@{code}"))
            .into(),
        Some(true),
    )
    .unwrap();
    lab.resume(1).await;
    let after = lab.status().await;
    for id in ["publish", "upload-fork"] {
        assert!(after.answers[id].allow);
        assert!(
            after
                .steps
                .get(id)
                .is_none_or(|s| s.claim.is_none() && s.handed_over.is_empty())
        );
    }
    lab.record_stage("publishers-withheld", &after, None);
    assert_eq!(lab.writes(), writes);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires a fresh private PostgreSQL database and its URL file"]
async fn whole_round_an_upload_must_match_the_judged_row() {
    let config = std::env::var_os("XDG_CONFIG_HOME").expect("set XDG_CONFIG_HOME");
    let lab = Lab::new();
    ready_with(
        &lab,
        &config,
        |_| json!([]),
        |files| {
            files
                .iter_mut()
                .find(|(k, _)| k == "crates/fork-dep/0.1.0.crate")
                .unwrap()
                .1
                .push(0);
        },
    )
    .await;
    let r = allow(&lab, "source", "push and tag", |r| {
        outcome(r, "tag") == Some(Outcome::Applied)
    })
    .await;
    let (code, sheet) = lab.shown();
    lab.record_stage("judged-sheet", &r, Some(&sheet));
    lab.answer_rows(None, vec![format!("upload-fork@{code}")], Some(true))
        .unwrap();
    let error = lab
        .installed()
        .resolver()
        .unwrap()
        .recheck(&r, "upload-fork")
        .err()
        .unwrap();
    assert!(error.contains("is not the judged one"), "{error}");
    lab.resume(1).await;
    let r = lab.status().await;
    assert!(r.steps.get("upload-fork").is_none_or(|s| s.claim.is_none()));
    assert_eq!(lab.writes(), [2, 1, 0, 0, 0, 0]);
    lab.record_stage("upload-withheld", &r, None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires a fresh private PostgreSQL database and its URL file"]
async fn whole_round_records_an_allow_and_denial_with_an_unsealed_row() {
    let config = std::env::var_os("XDG_CONFIG_HOME").expect("set XDG_CONFIG_HOME");
    let lab = Lab::new();
    ready_with(
        &lab,
        &config,
        |_| json!([]),
        |files| files.retain(|(key, _)| !key.starts_with("steps/tag/")),
    )
    .await;
    for (allow, answer) in [(true, "allow"), (false, "deny")] {
        let (code, sheet) = lab.shown();
        assert!(sheet.contains("The decided candidate seals nothing for this step."));
        assert!(!sheet.contains("Incomplete sheet"));
        lab.record_stage(
            &format!("{answer}-sheet"),
            &lab.status().await,
            Some(&sheet),
        );
        let answered = lab.answer(Some(format!("all@{code}")), Some(allow));
        assert_eq!(answered["recorded"], true, "{answered}");
        assert!(said(&answered).contains("tag is not covered"), "{answered}");
        let r = lab.status().await;
        assert_eq!(r.answers["push"].allow, allow);
        assert!(!r.answers.contains_key("tag"));
        lab.record_stage(answer, &r, Some(&said(&answered)));
    }
    lab.resume(1).await;
    assert_eq!(lab.writes(), [0, 1, 0, 0, 0, 0]);
}

/// Allow `batch` on the sheet shown now, and resume until `done`.
async fn allow(
    lab: &Lab,
    batch: &str,
    what: &str,
    done: impl Fn(&RoundCapture) -> bool,
) -> RoundCapture {
    let (code, sheet) = lab.shown();
    lab.record_stage(&format!("{batch}-sheet"), &lab.status().await, Some(&sheet));
    let answered = lab.answer(Some(format!("{batch}@{code}")), Some(true));
    assert_eq!(answered["recorded"], true, "{answered}\n{sheet}");
    let settled = lab.until(what, done).await;
    lab.record_stage(
        &format!("{batch}-allowed"),
        &settled,
        Some(&said(&answered)),
    );
    settled
}

/// A push whose request is dropped on its way: its reply is lost, so the write is held; the
/// destination shows the state before it, so the row can be released. An answer for the sheet
/// shown before the push was held records nothing; the owner names the held row on the current
/// sheet, and exactly one more push goes out.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires a fresh private PostgreSQL database and its URL file"]
async fn whole_round_a_lost_push_reply_is_held_and_released_by_naming_it() {
    let config = std::env::var_os("XDG_CONFIG_HOME").expect("set XDG_CONFIG_HOME");
    let lab = Lab::new();
    let (commit, _) = ready(&lab, &config, |_| json!([])).await;
    lab.flag("drop-push");
    let (before, sheet) = lab.shown();
    lab.record_stage("source-sheet", &lab.status().await, Some(&sheet));
    let answered = lab.answer(Some(format!("source@{before}")), Some(true));
    assert_eq!(answered["recorded"], true, "{answered}");
    let r = lab
        .until("the push held", |r| {
            r.held.get("push").is_some_and(|h| h.releasable)
        })
        .await;
    assert_eq!(lab.push_starts(), 1, "the dropped push was attempted");
    assert!(lab.dest_refs().is_empty());
    let view = lab.record_stage("push-held", &r, None);
    assert_eq!(step_state(&view, "push"), "held", "{view}");
    // An answer for the sheet shown before the push was held records nothing: the recorder shows
    // the current sheet, with another number and check code.
    let stale = lab
        .answer_rows(Some(format!("packages@{before}")), vec![], Some(true))
        .unwrap();
    assert_eq!(stale["recorded"], false, "{stale}");
    let shown = format!(
        "{}-{}",
        stale["sheet"]["number"],
        stale["sheet"]["check"].as_str().unwrap()
    );
    assert_ne!(shown, before, "{stale}");
    let r = lab.status().await;
    lab.record_stage("stale-answer", &r, Some(&said(&stale)));
    assert!(
        r.coverage("upload-fork", u64::MAX).is_none(),
        "nothing was recorded for the packages"
    );
    let held = &r.steps["push"].claim.as_ref().unwrap().intent;
    let bundle = held
        .sealed
        .iter()
        .find(|b| b.key.as_str().ends_with(".bundle"))
        .unwrap();
    let retained =
        super::resolver::retained(&lab.environment().staging.join("sealed"), bundle).unwrap();
    let (prior, mut bodies) =
        owner::judged_delivery(&lab.ws.root, WORK, &lab.ws.root, &lab.root().join("out")).unwrap();
    let files = prior
        .inventory
        .iter()
        .map(|b| (b.key.to_string(), bodies.remove(&b.key).unwrap()))
        .collect::<Vec<_>>();
    // Both decisions judge the same push. The amended one is current on the prepared plan.
    let amended = lab.ws.decide_named(&files, "amended-release");
    assert_ne!(prior.decision, amended);
    let facts = release_facts(&lab, r.sequence, true).await;
    assert_eq!(facts.rows["tag"].decision.as_ref(), Some(&amended));
    assert_eq!(facts.rows["push"].decision.as_ref(), Some(&prior.decision));
    // The current sheet shows the held row with what was read and what a second send can cause.
    let (code, sheet) = lab.shown();
    assert!(sheet.contains("may or may not have arrived"), "{sheet}");
    lab.record_stage("held-sheet", &r, Some(&sheet));
    let released = lab
        .answer_rows(
            None,
            vec![format!("push@{code}"), format!("tag@{code}")],
            Some(true),
        )
        .unwrap();
    assert_eq!(released["recorded"], true, "{released}");
    let r = lab
        .until("the push sent once more", |r| {
            outcome(r, "tag") == Some(Outcome::Applied)
        })
        .await;
    assert_eq!(outcome(&r, "push"), Some(Outcome::Applied));
    assert_eq!(r.latest_basis().unwrap().decision, amended);
    let sent = &r.steps["push"].claim.as_ref().unwrap().intent.sealed;
    assert!(sent.contains(&Bytes::of(bundle.key.clone(), &retained)));
    assert_eq!(r.steps["push"].attempts, 2);
    assert_eq!(lab.dest_refs().get("refs/heads/main"), Some(&commit));
    assert_eq!(lab.writes(), [3, 1, 0, 0, 0, 0]);
    lab.record_stage("push-released", &r, Some(&said(&released)));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires a fresh private PostgreSQL database and its URL file"]
async fn whole_round_refuses_to_record_release_of_a_push_with_a_changed_bundle() {
    let config = std::env::var_os("XDG_CONFIG_HOME").expect("set XDG_CONFIG_HOME");
    let lab = Lab::new();
    ready(&lab, &config, |_| json!([])).await;
    lab.flag("drop-push");
    let r = allow(&lab, "source", "push held", |r| {
        r.held.get("push").is_some_and(|h| h.releasable)
    })
    .await;
    let held = r.steps["push"].claim.as_ref().unwrap();
    let bundle = lab.root().join("branch-only.bundle");
    git(
        &lab.root().join("projection-store"),
        &[
            "bundle",
            "create",
            bundle.to_str().unwrap(),
            "refs/heads/main",
        ],
    );
    let (prior, mut bodies) =
        owner::judged_delivery(&lab.ws.root, WORK, &lab.ws.root, &lab.root().join("out")).unwrap();
    let key = Key::parse("steps/push/objects.bundle").unwrap();
    let replacement = fs::read(bundle).unwrap();
    assert!(
        held.intent
            .sealed
            .contains(&Bytes::of(key.clone(), &bodies[&key]))
    );
    assert_ne!(bodies[&key], replacement);
    bodies.insert(key, replacement);
    let files = prior
        .inventory
        .iter()
        .map(|b| (b.key.to_string(), bodies.remove(&b.key).unwrap()))
        .collect::<Vec<_>>();
    Box::pin(interleaved_held_answer(&lab, &files, &r)).await;
    let (code, sheet) = lab.shown();
    lab.record_stage("held-sheet", &r, Some(&sheet));
    let refused = lab
        .answer_rows(Some(format!("held@{code}")), vec![], Some(true))
        .unwrap_err();
    assert!(
        refused.contains("nothing was recorded")
            && refused.contains("steps/push/objects.bundle")
            && refused.contains("same prepared plan and pins")
            && sheet.contains("same prepared plan and pins"),
        "{refused}"
    );
    lab.resume(1).await;
    let after = lab.status().await;
    assert_eq!(after.answer_sequence, r.answer_sequence);
    assert_eq!(after.steps["push"].claim.as_ref(), Some(held));
    assert_eq!(after.steps["push"].released, None);
    assert_eq!(lab.push_starts(), 1);
    assert!(lab.dest_refs().is_empty());
    lab.record_stage("release-refused", &after, Some(&refused));
    lab.ws.correct("build", b"<h1>Another plan</h1>\n");
    let (code, sheet) = lab.shown();
    assert!(!sheet.contains("Every answer below names"));
    let page = lab.ws.dashboard(ROUND);
    let page = serde_json::to_value(page).unwrap();
    assert!(
        page["release"]["status"]
            .as_str()
            .unwrap()
            .contains("proposed writes cannot be attempted")
    );
    let refused = lab
        .answer_rows(Some(format!("held@{code}")), vec![], Some(true))
        .unwrap_err();
    for words in [&sheet, &refused] {
        assert!(
            words.contains("steps/push/objects.bundle")
                && words.contains("different plan. Retire the round.")
                && !words.contains("Decide the release again on the same prepared plan"),
            "{words}"
        );
    }
    assert_eq!(lab.status().await.answer_sequence, after.answer_sequence);
    assert_eq!(lab.push_starts(), 1);
    lab.record_stage("changed-plan-held", &after, Some(&sheet));
}

async fn interleaved_held_answer(lab: &Lab, files: &[(String, Vec<u8>)], r: &RoundCapture) {
    let (code, _) = lab.shown();
    let recorder = ReleaseHost::open_recorder(&lab.options()).await.unwrap();
    let journal = owner::round::release_fixture::BeforeAppend(&recorder, || {
        lab.ws.decide_named(files, "amended-release");
    });
    let binding = owner::round::WorkBinding {
        root: &lab.ws.root,
        work: Some(WORK),
        operator: Some(lab.environment()),
    };
    let mut request = AnswerRequest {
        round: ROUND.into(),
        batch: Some(format!("held@{code}")),
        allow: Some(true),
        ..Default::default()
    };
    request.channel = Channel::Terminal {
        line: request.command(),
    };
    let result = Box::pin(owner::round::run(
        &owner::round::Ports {
            journal: &journal,
            binding: &binding,
        },
        &request,
        owner::round::Moment {
            now_ms: r.latest_ms + 1,
            id: Some("held-interleaved".into()),
        },
    ))
    .await;
    let after = lab.status().await;
    assert_eq!(
        (&after.head, after.sequence, after.answer_sequence),
        (&r.head, r.sequence, r.answer_sequence)
    );
    assert_eq!(after.held["push"].fence, r.held["push"].fence);
    let reason = result.unwrap_err().to_string();
    assert!(
        reason.contains("nothing was recorded")
            && reason.contains("steps/push/objects.bundle")
            && reason.contains("same prepared plan and pins"),
        "{reason}"
    );
}

/// The registry refuses the first upload before admitting it and states a wait: the claim goes
/// back to its intent, the step waits as the registry said by the ledger's clock, and the same
/// upload is sent again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires a fresh private PostgreSQL database and its URL file"]
async fn whole_round_a_refused_upload_waits_as_the_registry_said() {
    let config = std::env::var_os("XDG_CONFIG_HOME").expect("set XDG_CONFIG_HOME");
    let lab = Lab::new();
    ready(
        &lab,
        &config,
        |commit| json!([{"mode":"accept","head_sha":commit}]),
    )
    .await;
    allow(&lab, "source", "push and tag", |r| {
        outcome(r, "tag") == Some(Outcome::Applied)
    })
    .await;
    lab.registry
        .control(
            "/_control/mode",
            &json!({"upload":"429-once","retry_after":2}),
        )
        .unwrap();
    let r = allow(&lab, "packages", "the uploads", |r| {
        outcome(r, "upload-core") == Some(Outcome::Applied)
            && outcome(r, "publish") == Some(Outcome::Applied)
    })
    .await;
    let fork = &r.steps["upload-fork"];
    assert_eq!(fork.attempts, 2, "refused once, sent again");
    let refused: Vec<_> = fork.handed_over.values().filter(|h| h.refused).collect();
    assert_eq!(refused.len(), 1);
    // The second claim waited the stated two seconds by the ledger's clock.
    let again = fork.claim.as_ref().unwrap();
    assert!(
        again.claimed_at_ms >= refused[0].at_ms + 2_000,
        "{} {}",
        again.claimed_at_ms,
        refused[0].at_ms
    );
    assert_eq!(lab.writes(), [2, 4, 1, 0, 0, 0]);
    lab.record_stage("upload-waited", &r, None);
}

/// The hosted publication's first run writes the draft and one of its three children and ends:
/// the publication is held with the table of what is at each destination, the sheet names the
/// open children, and the owner's release dispatches one more run for them, naming the draft.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires a fresh private PostgreSQL database and its URL file"]
async fn whole_round_a_hosted_run_that_ended_after_part_of_its_children() {
    let config = std::env::var_os("XDG_CONFIG_HOME").expect("set XDG_CONFIG_HOME");
    let mut desc = description();
    desc["steps"].as_array_mut().unwrap().push(json!({"id":"post-tag","kind":"ci.observe","needs":["tag"],"inputs":[],"outputs":[],"params":{"source":"atlas"}}));
    let lab = Lab::with_description(&desc);
    ready(&lab, &config, |commit| {
        json!([{"mode":"accept","write_limit":1,"head_sha":commit,"artifacts":[{"id":777,"name":"sealed","expires_at":"2027-01-03T11:22:33Z"}]},{"mode":"accept","head_sha":commit,"unlist_prior":true}])
    })
    .await;
    allow(&lab, "source", "push and tag", |r| {
        outcome(r, "tag") == Some(Outcome::Applied)
    })
    .await;
    let r = allow(&lab, "packages", "the publication held", |r| {
        r.held.get("publish").is_some_and(|h| h.releasable) && r.failed()
    })
    .await;
    assert_eq!(lab.dispatches(), 1);
    let view = lab.record_stage("publication-held", &r, None);
    assert_eq!(step_state(&view, "publish"), "held", "{view}");
    let pins = lab.root().join("pins.json");
    let refused = lab
        .train(RoundCommand::Rebind {
            round: ROUND.into(),
            from: r.head.to_string(),
            pins: pins.clone(),
            change: pins,
        })
        .await;
    assert_eq!(refused["error"]["code"], "rebind_refused", "{refused}");
    assert_eq!(lab.status().await.head, r.head);
    let (code, sheet) = lab.shown();
    lab.record_stage("publication-sheet", &r, Some(&sheet));
    assert!(
        sheet.contains("Status: Wait for publish to settle before removing the transfer."),
        "{sheet}"
    );
    assert!(sheet.contains("sealed artifact 777: any signed-in GitHub user (public repository); expires 2027-01-03T11:22:33Z."), "{sheet}");
    assert!(
        sheet.contains("2 of 5 children are at their destination"),
        "{sheet}"
    );
    assert!(
        sheet.contains("3 are open (asset:atlas-windows.zip, asset:SHA256SUMS, release-publish)"),
        "{sheet}"
    );
    let released = lab.answer(Some(format!("held@{code}")), Some(true));
    assert_eq!(released["recorded"], true, "{released}");
    let r = lab
        .until("the publication completed", |r| {
            outcome(r, "publish") == Some(Outcome::Applied)
                && outcome(r, "upload-core") == Some(Outcome::Applied)
        })
        .await;
    assert_eq!(lab.dispatches(), 2);
    let calls = fs::read_to_string(lab.gh.join("calls.jsonl")).unwrap();
    let second: Value = calls
        .lines()
        .filter(|l| l.contains("\"dispatch\""))
        .nth(1)
        .map(|l| serde_json::from_str(l).unwrap())
        .unwrap();
    assert_eq!(
        second["dispatch"]["inputs"]["children"],
        "asset:atlas-windows.zip,asset:SHA256SUMS,release-publish",
        "{second}"
    );
    assert_ne!(second["dispatch"]["inputs"]["draft"], "", "{second}");
    assert_eq!(lab.writes(), [2, 3, 2, 0, 0, 0]);
    let (_, sheet) = lab.shown();
    let publish = r.steps.get("publish").unwrap();
    let first = publish.handed_over.keys().next().unwrap();
    let effect = publish
        .claim
        .as_ref()
        .unwrap()
        .intent
        .effect
        .as_str()
        .trim_start_matches("sha256:");
    assert!(sheet.contains(&format!("Status: Waiting for a fresh run reading: publish attempt 1, correlation {effect}-{first}")), "{sheet}");
    assert!(
        sheet.contains("Earliest cleanup: 2027-12-31T00:05:00Z. No answer is needed."),
        "{sheet}"
    );
    lab.record_stage("publication-completed", &r, Some(&sheet));
    check_publication_inventory(&lab, &r).await;
}

async fn check_publication_inventory(lab: &Lab, r: &RoundCapture) {
    reviewed_rebind(lab, r, "build", b"<h1>After publication</h1>\n").await;
    let successor = lab
        .until("the corrected check passed after publication", |r| {
            outcome(r, "post-tag") == Some(Outcome::Read)
        })
        .await;
    let shown = lab.answer(None, None);
    let sheet = shown.pointer("/result/sheet").unwrap_or(&shown["sheet"]);
    assert!(
        sheet["delivered"]["publish"].is_object() && sheet["rows"].get("publish").is_none(),
        "{shown}"
    );
    let (code, text) = lab.shown();
    let history = text
        .split_once("Already delivered (not part of your answer)")
        .unwrap()
        .1;
    assert!(
        history.contains("Reading for release-draft: found.")
            && history.contains("Reading for release-publish: found."),
        "{history}"
    );
    lab.record_stage("publication-after-correction", &successor, Some(&text));
    lab.answer(Some(format!("site@{code}")), Some(true));
    let writes = lab.writes();
    let (prior, mut bodies) =
        owner::judged_delivery(&lab.ws.root, WORK, &lab.ws.root, &lab.root().join("out")).unwrap();
    let inv = r.steps["publish"]
        .claim
        .as_ref()
        .unwrap()
        .intent
        .sealed
        .iter()
        .find(|b| b.key.as_str().ends_with("/inventory.json"))
        .unwrap();
    bodies.get_mut(&inv.key).unwrap().push(b' ');
    let files: Vec<_> = prior
        .inventory
        .iter()
        .map(|b| (b.key.to_string(), bodies.remove(&b.key).unwrap()))
        .collect();
    lab.ws.decide_named(&files, "a-changed-inventory");
    let (code, sheet) = lab.shown();
    assert!(
        sheet.contains(inv.key.as_str()) && sheet.contains("following round"),
        "{sheet}"
    );
    assert!(
        !sheet.contains("What you can answer")
            && !sheet.contains("--allow")
            && !sheet.contains("--effect "),
        "{sheet}"
    );
    let refused = lab
        .answer_rows(Some(format!("site@{code}")), vec![], Some(true))
        .unwrap_err();
    let after = lab.status().await;
    lab.record_stage("changed-inventory", &after, Some(&sheet));
    check_inventory_dashboard(lab, &refused, &after);
    lab.resume(1).await;
    assert!(lab.status().await.steps["deploy"].claim.is_none());
    assert_eq!(lab.writes(), writes);
    assert_eq!(lab.dispatches(), 2);
}

fn check_inventory_dashboard(lab: &Lab, refused: &str, capture: &RoundCapture) {
    use critx_dash::release::Who;
    let reason = refused
        .strip_prefix("Incomplete sheet; nothing was recorded: ")
        .unwrap();
    let page = lab.ws.dashboard(ROUND);
    let view = page.release.as_ref().unwrap();
    assert_eq!(view.sequence, capture.sequence);
    let site = view.batches.iter().find(|b| b.name == "site").unwrap();
    assert!(site.steps.iter().any(|id| id == "deploy"));
    assert!(site.words.contains(reason), "{}", site.words);
    let deploy = view.steps.iter().find(|s| s.id == "deploy").unwrap();
    assert!(
        deploy
            .delivery
            .as_ref()
            .unwrap()
            .contains("Cannot be answered on this incomplete sheet.")
    );
    // The claim check refuses the proposed write, so the round does not promise to attempt it.
    assert!(
        deploy
            .next
            .as_ref()
            .is_some_and(|n| n.who == Who::Round && n.words == reason),
        "{:?}",
        deploy.next
    );
    assert!(view.summary.next.iter().all(|n| n.who != Who::Owner));
    assert!(
        view.summary
            .next
            .iter()
            .any(|n| n.who == Who::Operator && n.words.contains(reason))
    );
    let publish = view.steps.iter().find(|s| s.id == "publish").unwrap();
    assert!(publish.delivered);
    assert!(
        publish
            .delivery
            .as_ref()
            .unwrap()
            .contains("Applied by this round.")
    );
    assert!(view.batches.iter().all(|b| !b.steps.contains(&publish.id)));

    let busy = lab.ws.dashboard_during_command(ROUND);
    let fallback = busy.release.as_ref().unwrap();
    assert_eq!(fallback.sequence, view.sequence);
    assert!(
        fallback
            .delivery_unavailable
            .as_ref()
            .unwrap()
            .contains("while a Workflow command is running")
    );
    let publish = fallback.steps.iter().find(|s| s.id == "publish").unwrap();
    assert!(publish.delivered && publish.delivery.is_none());
    assert_eq!(publish.words, "Applied by this round.");

    if let Some(out) = &lab.out {
        for (name, snapshot) in [
            ("changed-inventory-page.json", page),
            ("work-busy-page.json", busy),
        ] {
            fs::write(
                out.join(name),
                serde_json::to_vec_pretty(&snapshot).unwrap(),
            )
            .unwrap();
        }
    }
}

/// A denial of the site's rows: nothing of them is handed over; the round is retired with its
/// other writes applied, and its destinations are released.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires a fresh private PostgreSQL database and its URL file"]
async fn whole_round_a_denial_stops_its_rows_and_the_round_is_retired() {
    let config = std::env::var_os("XDG_CONFIG_HOME").expect("set XDG_CONFIG_HOME");
    let lab = Lab::new();
    ready(&lab, &config, |_| json!([])).await;
    let (code, sheet) = lab.shown();
    lab.record_stage("site-sheet", &lab.status().await, Some(&sheet));
    let denied = lab.answer(Some(format!("site@{code}")), Some(false));
    assert_eq!(denied["recorded"], true, "{denied}");
    let r = allow(&lab, "source", "push and tag", |r| {
        outcome(r, "tag") == Some(Outcome::Applied)
    })
    .await;
    assert!(r.steps.get("deploy").is_none_or(|s| s.claim.is_none()));
    let view = lab.record_stage("site-denied", &r, Some(&said(&denied)));
    assert_ne!(step_state(&view, "deploy"), "applied", "{view}");
    let retired = lab
        .train(RoundCommand::Retire {
            round: ROUND.into(),
        })
        .await;
    assert_eq!(retired["ok"], true, "{retired}");
    assert_eq!(retired["result"]["destinations_released"], true);
    let (status, _) = lab.site.http("GET", "/", b"").unwrap();
    assert_ne!(status, 200, "the site was never opened");
    let r = lab.status().await;
    let view = lab.record_stage("retired", &r, None);
    assert_eq!(view["state"], "retired", "{view}");
    assert_eq!(lab.writes(), [2, 1, 0, 0, 0, 0]);
}

/// A controller that ends at three points and a later one that resumes: while it prepares the
/// push (claimed, nothing sent), while it reads the checks after the push was recorded, and right
/// after it pushed the tag (sent, not recorded). Each resume reconciles after the lease and never
/// sends a write twice: the unsent push is held and sent once on the owner's release, the checks
/// are read again, and the tag found at its destination corresponds.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires a fresh private PostgreSQL database and its URL file"]
async fn whole_round_a_controller_that_exits_resumes_at_three_points() {
    let config = std::env::var_os("XDG_CONFIG_HOME").expect("set XDG_CONFIG_HOME");
    let lab = Lab::new();
    ready(&lab, &config, |_| json!([])).await;
    let (code, sheet) = lab.shown();
    lab.record_stage("source-sheet", &lab.status().await, Some(&sheet));
    assert_eq!(
        lab.answer(Some(format!("source@{code}")), Some(true))["recorded"],
        true
    );
    // 1. It ends while it prepares the push: claimed, nothing handed over.
    lab.flag("exit-preparing");
    let ended = lab.controller(&["resume", ROUND, "--wait-seconds", "20"]);
    assert_ne!(ended, Some(0), "the controller was ended");
    let r = lab.status().await;
    assert!(r.steps["push"].claim.is_some() && r.steps["push"].observed.is_none());
    assert_eq!(lab.push_starts(), 0);
    lab.record_stage("ended-preparing", &r, None);
    tokio::time::sleep(std::time::Duration::from_millis(lab.lease_ms + 500)).await;
    let r = lab
        .until("the unsent push held", |r| {
            r.held.get("push").is_some_and(|h| h.releasable)
        })
        .await;
    assert_eq!(lab.push_starts(), 0, "reconciliation sends nothing");
    lab.record_stage("reconciled-held", &r, None);
    let (code, sheet) = lab.shown();
    lab.record_stage("held-sheet", &r, Some(&sheet));
    lab.answer_rows(None, vec![format!("push@{code}")], Some(true))
        .unwrap();
    // 2. It ends while it reads the checks, after the push was recorded.
    lab.flag("exit-reading");
    let ended = lab.controller(&["resume", ROUND, "--wait-seconds", "30"]);
    assert_ne!(ended, Some(0));
    let r = lab.status().await;
    assert_eq!(outcome(&r, "push"), Some(Outcome::Applied));
    assert!(r.steps["checks"].observed.is_none());
    lab.record_stage("ended-reading", &r, None);
    // 3. It ends right after it pushed the tag: sent, not recorded.
    lab.flag("exit-after-push");
    tokio::time::sleep(std::time::Duration::from_millis(lab.lease_ms + 500)).await;
    let ended = lab.controller(&["resume", ROUND, "--wait-seconds", "30"]);
    assert_ne!(ended, Some(0));
    let r = lab.status().await;
    assert!(r.steps["tag"].claim.is_some() && r.steps["tag"].observed.is_none());
    assert!(lab.dest_refs().contains_key("refs/tags/v1.4.0"));
    lab.record_stage("ended-after-tag", &r, None);
    tokio::time::sleep(std::time::Duration::from_millis(lab.lease_ms + 500)).await;
    let r = lab
        .until("the tag reconciled", |r| {
            outcome(r, "tag").is_some_and(Outcome::satisfies)
        })
        .await;
    assert_eq!(outcome(&r, "tag"), Some(Outcome::Correspondence));
    assert!(
        lab.shown()
            .1
            .contains("Found in place; this reading does not establish who put it there.")
    );
    assert_eq!(lab.writes(), [2, 1, 0, 0, 0, 0]);
    let view = lab.record_stage("resumed", &r, None);
    assert!(
        view["steps"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["id"] == "tag" && s["words"].as_str().unwrap().contains("may have written"))
    );
}

impl Lab {
    /// Run one train command in a child controller, which may be ended; its exit code.
    fn controller(&self, args: &[&str]) -> Option<i32> {
        let cmd: Vec<&str> = std::iter::once("train")
            .chain(args.iter().copied())
            .collect();
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--ignored",
                "--exact",
                "native::release::whole_round::controller",
                "--nocapture",
            ])
            .env("CRITX_WHOLE_ROUND_STATE", self.state_dir())
            .env("CRITX_WHOLE_ROUND_LEASE_MS", self.lease_ms.to_string())
            .env(
                "CRITX_WHOLE_ROUND_ARGS",
                serde_json::to_string(&cmd).unwrap(),
            )
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        println!(
            "CONTROLLER {:?} {}",
            out.status.code(),
            String::from_utf8_lossy(&out.stdout)
                .lines()
                .filter(|l| l.contains("\"command\""))
                .collect::<String>()
        );
        out.status.code()
    }
}

#[derive(clap::Parser)]
struct Client {
    #[command(subcommand)]
    command: RoundCommand,
}

/// The child controller: one train command through the shipping composition.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "child of the whole round's controller cases"]
async fn controller() {
    use clap::Parser as _;
    let state: PathBuf = std::env::var_os("CRITX_WHOLE_ROUND_STATE").unwrap().into();
    let lease: u64 = std::env::var("CRITX_WHOLE_ROUND_LEASE_MS")
        .unwrap()
        .parse()
        .unwrap();
    let args: Vec<String> =
        serde_json::from_str(&std::env::var("CRITX_WHOLE_ROUND_ARGS").unwrap()).unwrap();
    let options = OperatorOptions {
        root: state,
        credential_file: std::env::var_os("CRITX_DUROXIDE_TEST_PG_URL_FILE")
            .unwrap()
            .into(),
    };
    let command = Client::parse_from(args).command;
    let installed = composed(&options, lease);
    let response = Box::pin(TrainHost::execute_with(Some(options), &command, installed)).await;
    println!("{}", response.document);
    std::process::exit(response.exit_code());
}
