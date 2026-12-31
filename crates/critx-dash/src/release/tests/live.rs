//! A live round in a private PostgreSQL ledger, written through the round's journal routes with a
//! Manage capability and read through one capture with an Observe capability only.
use super::{journal, scenarios, step};
use crate::{
    Cell, Current, ObservationState, Observe, Page, ReadError, ReadResult, Round, RunId, Viewer,
    durable,
    release::{Release, ReleaseView, RoundState, StepState},
};
use critx_duroxide::{NativeSelection, OpenProvider, round::Access};
use critx_state::{
    governance::{Capability, Governance, HostTrust},
    ledger::{Permission, permission_scope},
    release::{Category, Entry, Outcome, RoundCapture},
};
use critx_wire::Digest;
use std::sync::Mutex;

type Failure = Box<dyn std::error::Error>;
const ROUND: &str = "launch-lab";

struct Ledger {
    url: String,
    /// The product binary and a workspace for it, when the test also reads through the product.
    product: Option<(std::path::PathBuf, std::path::PathBuf)>,
    namespace: String,
    provider: OpenProvider,
    governance: Governance,
    manage: Capability,
    observe: Capability,
}
impl Ledger {
    async fn open() -> Result<Self, Failure> {
        let url = std::fs::read_to_string(std::env::var("CRITX_DUROXIDE_TEST_PG_URL_FILE")?)?;
        let namespace = std::env::var("CRITX_DUROXIDE_TEST_PG_SCHEMA")?;
        let product = std::env::var_os("WORKFLOW_DASH_TEST_CLI")
            .zip(std::env::var_os("WORKFLOW_DASH_TEST_ROOT"))
            .map(|(b, r)| (b.into(), r.into()));
        let selection = NativeSelection::new(
            url.trim().into(),
            namespace.clone(),
            // The product binds its credential file; the provider alone uses a synthetic binding.
            if product.is_some() {
                Digest::from_bytes(url.as_bytes())
            } else {
                Digest::from_bytes(b"fixture-isolated-native-binding")
            },
            Digest::from_bytes(b"fixture-isolated-retained-history"),
            "fixture-ledger".into(),
            "fixture-mission".into(),
            10,
        )?;
        let identity = selection.identity().clone();
        let trust = HostTrust::default();
        // The product observes as the original local principal.
        let principal = if product.is_some() {
            format!("local-uid-{}", local_uid()?)
        } else {
            "owner".into()
        };
        trust.enroll(&principal, Some(&principal), u64::MAX, 1)?;
        let owner = trust.authenticate(&principal, 1, 10, 1, 1)?;
        let governance = Governance::initialize("fixture-mission", &owner, trust, 10)?;
        let scope = |p| permission_scope("fixture-mission", "fixture-ledger", &identity, None, p);
        let manage = governance.authorize(&owner, &scope(Permission::Manage), 10)?;
        let observe = governance.authorize(&owner, &scope(Permission::Observe), 10)?;
        let authority = selection.bootstrap_authority(&governance, &manage, 10)?;
        let provider = OpenProvider::bootstrap(selection, authority, &governance, 10).await?;
        Ok(Self {
            url,
            product,
            namespace,
            provider,
            governance,
            manage,
            observe,
        })
    }
    fn writer(&self) -> Access<'_> {
        Access {
            governance: &self.governance,
            capability: &self.manage,
            now: || 10,
        }
    }
    fn reader(&self) -> Access<'_> {
        Access {
            governance: &self.governance,
            capability: &self.observe,
            now: || 10,
        }
    }
    /// Append what `f` makes of the current capture at the ledger's time, under the round's lock.
    async fn append(
        &self,
        f: impl FnOnce(&RoundCapture, u64) -> Entry,
    ) -> Result<RoundCapture, Failure> {
        let now = self.provider.ledger_now().await?;
        let current = self
            .provider
            .capture_round(ROUND, None, self.reader())
            .await?;
        let entry = f(&current, now);
        Ok(self
            .provider
            .lock_round(ROUND, &current.head, self.writer())
            .await?
            .append(entry)
            .await?)
    }
    async fn read(&self, round: &str) -> Result<ReleaseView, Failure> {
        let read = durable::release(&self.provider, round, self.reader())
            .await
            .map_err(ReadError::message)?;
        Ok(*read.release.ok_or("release view")?)
    }
    /// Make only this fixture's ledger unreadable, or readable again.
    async fn rename(&self, from: &str, to: &str) -> Result<(), Failure> {
        let pool = sqlx::PgPool::connect(self.url.trim()).await?;
        sqlx::query(&format!(
            "ALTER TABLE {}.{from} RENAME TO {to}",
            self.namespace
        ))
        .execute(&pool)
        .await?;
        pool.close().await;
        Ok(())
    }
}

fn local_uid() -> Result<String, Failure> {
    let out = std::process::Command::new("id")
        .arg("-u")
        .stdin(std::process::Stdio::null())
        .output()?;
    Ok(String::from_utf8(out.stdout)?.trim().to_owned())
}

/// The product's own reader: `critx-workflow dash --run ROUND` with the host's attachment naming
/// this release round. Returns the round's page as the product serves it.
fn through_product(
    l: &Ledger,
    binary: &std::path::Path,
    root: &std::path::Path,
) -> Result<serde_json::Value, Failure> {
    use std::io::BufRead;
    let config = root.parent().ok_or("workspace parent")?.join("config");
    let dir = config.join("critx-workflow");
    std::fs::create_dir_all(&dir)?;
    std::fs::write(dir.join("connection"), &l.url)?;
    let mission = critx_state::records::encode(l.governance.mission())?;
    std::fs::write(dir.join("mission.json"), &mission)?;
    let attachment = serde_json::json!({
        "namespace": l.namespace,
        "credential": journal::bytes("connection", l.url.as_bytes()),
        "governance": journal::bytes("mission.json", &mission),
        "store": "fixture-ledger",
        "history": Digest::from_bytes(b"fixture-isolated-retained-history"),
        "rounds": {},
        "releases": {ROUND: {}},
    });
    std::fs::write(
        dir.join(format!(
            "dash-{}.json",
            critx_wire::sha256_hex(root.canonicalize()?.as_os_str().as_encoded_bytes())
        )),
        critx_wire::canonical_json_bytes(&attachment)?,
    )?;
    let mut process = std::process::Command::new(binary)
        .args(["dash", "--run", ROUND])
        .current_dir(root)
        .env("XDG_CONFIG_HOME", &config)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .spawn()?;
    let mut line = String::new();
    let read = process
        .stdout
        .take()
        .ok_or("product output")
        .map(|out| std::io::BufReader::new(out).read_line(&mut line));
    let url = format!(
        "{}api/runs/{ROUND}",
        line.trim().trim_end_matches(&format!("?run={ROUND}"))
    );
    let page = read.ok().and_then(|_| {
        std::process::Command::new("curl")
            .args(["-fsS", "--max-time", "20", &url])
            .stdin(std::process::Stdio::null())
            .output()
            .ok()
    });
    process.kill()?;
    process.wait()?;
    Ok(serde_json::from_slice(&page.ok_or("product page")?.stdout)?)
}

/// Admitted, prepared and answered; the scan read, the branch pushed, the tag held after a lost
/// reply, and the upload refused before admission with a wait.
async fn write_round(l: &Ledger) -> Result<RoundCapture, Failure> {
    let identity = l.provider.identity().clone();
    let history = Digest::from_bytes(b"fixture-isolated-retained-history");
    let admitted = l
        .provider
        .admit_round(
            l.writer(),
            scenarios::atlas_with(ROUND, identity, history),
            journal::first_revision(),
        )
        .await?;
    assert_eq!(admitted.sequence, 1);
    l.append(|_, _| journal::prepared()).await?;
    l.append(|c, now| journal::answer(c, &["push", "tag", "upload", "publish"], true, now, None))
        .await?;
    l.append(|c, now| journal::claim(c, "scan", now, None, b"scan"))
        .await?;
    l.append(|c, _| journal::observed(c, "scan", Outcome::Read, None))
        .await?;
    l.append(|c, now| journal::claim(c, "push", now, Some(b"old main"), b"new main"))
        .await?;
    l.append(|c, _| journal::observed(c, "push", Outcome::Applied, None))
        .await?;
    l.append(|c, now| journal::claim(c, "tag", now, None, b"tag v0.2.0"))
        .await?;
    l.append(|c, now| scenarios::uncertain(c, "tag", scenarios::absent(now)))
        .await?;
    l.append(|c, now| journal::claim(c, "upload", now, None, b"atlas-cli-0.2.0.crate"))
        .await?;
    l.append(|c, _| {
        journal::observed(
            c,
            "upload",
            Outcome::NotApplied,
            Some(scenarios::reason(Category::RefusedBeforeAdmission, None)),
        )
    })
    .await
}

/// The checks are a later, separate capture with their own sequence; the round keeps its own.
async fn checks_after_the_round(l: &Ledger, sequence: u64) -> Result<(), Failure> {
    let mut with_checks = durable::release(&l.provider, ROUND, l.reader())
        .await
        .map_err(ReadError::message)?;
    durable::attach(
        &mut with_checks,
        Round {
            id: ROUND.into(),
            plan: String::new(),
            sequence: 7,
            cells: vec![Cell {
                id: "check".into(),
                suite: "suite".into(),
                target: "aarch64-apple-darwin".into(),
                features: vec![],
                attempts: vec![],
                collection: ObservationState::NotObserved,
                cleanup: ObservationState::NotObserved,
                reason: None,
            }],
            release: None,
        },
    );
    let joined = with_checks.release.as_deref().ok_or("view")?;
    assert_eq!(joined.sequence, sequence);
    assert!(joined.captured_at.is_some());
    assert_eq!(joined.checks.as_ref().ok_or("checks")?.sequence, 7);
    assert_eq!(with_checks.cells.len(), 1);
    Ok(())
}

/// Checks: a live round read through one journal capture under Observe; the view keeps its
/// capture when the ledger becomes unreadable and says so; a round the history does not hold
/// is missing, not empty; the Observe capability cannot lock the round for a write.
#[tokio::test(flavor = "current_thread")]
#[ignore = "requires an isolated PostgreSQL connection file and an absent test schema"]
async fn a_live_round_is_read_through_one_capture() -> Result<(), Failure> {
    let l = Ledger::open().await?;
    let last = write_round(&l).await?;
    assert!(
        l.provider
            .lock_round(ROUND, &last.head, l.reader())
            .await
            .is_err(),
        "the reader's capability cannot take the round's lock"
    );
    let view = l.read(ROUND).await?;
    assert_eq!(view.sequence, last.sequence);
    for (id, state) in [
        ("scan", StepState::Read),
        ("push", StepState::Applied),
        ("tag", StepState::Held),
        ("upload", StepState::NotApplied),
        ("publish", StepState::Waiting),
    ] {
        assert_eq!(step(&view, id).state, state, "{id}");
    }
    assert_eq!(
        step(&view, "tag").held.as_ref().ok_or("held")?.release,
        Release::CanAllow
    );
    if let Some((binary, root)) = &l.product {
        let page = through_product(&l, binary, root)?;
        assert_eq!(page["status"], "current", "{page}");
        assert_eq!(page["release"]["state"], "open", "{page}");
        assert_eq!(page["release"]["sequence"], last.sequence);
        let tag = page["release"]["steps"]
            .as_array()
            .and_then(|s| s.iter().find(|s| s["id"] == "tag"))
            .ok_or("tag in the product's page")?;
        assert_eq!(tag["state"], "held");
        assert_eq!(tag["held"]["release"], "can_allow");
    }

    checks_after_the_round(&l, last.sequence).await?;

    let next: Mutex<ReadResult<Round>> =
        Mutex::new(durable::release(&l.provider, ROUND, l.reader()).await);
    let viewer = Viewer::new(
        |_: Option<&RunId>| {
            let round = next
                .lock()
                .map_err(|_poisoned| ReadError::Unavailable)?
                .clone()?;
            Ok(Current {
                head: None,
                records: vec![],
                rounds: Some(vec![round]),
            })
        },
        8,
    );
    let id = RunId(ROUND.into());
    let current = viewer
        .snapshot(Some(&id), Page::default())
        .map_err(ReadError::message)?;
    assert_eq!(
        current.release.as_ref().ok_or("view")?.sequence,
        last.sequence
    );

    l.rename("critx_ledger", "fixture_offline").await?;
    let outage = durable::release(&l.provider, ROUND, l.reader()).await;
    assert!(matches!(outage, Err(ReadError::Unavailable)));
    *next.lock().map_err(|_poisoned| "lock")? = outage;
    let stale = viewer
        .snapshot(Some(&id), Page::default())
        .map_err(ReadError::message)?;
    assert_eq!(serde_json::json!(stale.status), "stale");
    assert_eq!(stale.snapshot, current.snapshot);
    assert_eq!(stale.sequence, Some(last.sequence));
    assert_eq!(stale.captured_at, current.captured_at);
    l.rename("fixture_offline", "critx_ledger").await?;

    assert_eq!(l.read("never-started").await?.state, RoundState::Missing);

    l.append(|_, _| scenarios::retired()).await?;
    let retired = l.read(ROUND).await?;
    assert_eq!(retired.state, RoundState::Retired);
    assert!(retired.destinations_released);
    assert_eq!(
        retired.may_still_arrive.get("tag").map(String::as_str),
        Some(
            "A late arrival creates the tag at the checked commit if no tag of that name exists at that moment."
        )
    );
    Ok(())
}
