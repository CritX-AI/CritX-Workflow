//! Host-owned round membership. No credential, principal or database address is read from work files.
use super::*;
use critx_dash::{
    Round, RunId,
    durable::{RoundScope, capture},
};
use critx_duroxide::{NativeSelection, OpenProvider};
use critx_state::{
    governance::{AuthenticatedPrincipal, Governance, HostTrust},
    ledger::{Permission, permission_scope},
};
use critx_wire::Digest;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Source {
    namespace: String,
    credential: Credential,
    history: Digest,
    store: String,
    governance: Bytes,
    rounds: BTreeMap<String, Membership>,
    /// Release rounds of the same enrolled history, by round name. Each is read through one
    /// journal capture under an Observe capability; nothing here can write.
    #[serde(default)]
    releases: BTreeMap<String, Release>,
}
#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum Credential {
    Enrolled { path: PathBuf, digest: Digest },
    Local(Bytes),
}
impl Credential {
    fn read(self, host: &RepositoryRoot) -> Result<(String, Digest)> {
        match self {
            Self::Enrolled { path, digest } => {
                let url = crate::native::release::credential(&path)?;
                if Digest::from_bytes(url.as_bytes()) != digest {
                    return Err("the database URL file differs from the enrollment".into());
                }
                Ok((url, digest))
            }
            Self::Local(reference) => {
                let bytes = bound(host, &reference)?;
                Ok((
                    std::str::from_utf8(&bytes)?.trim().to_owned(),
                    reference.sha256.to_artifact_digest(),
                ))
            }
        }
    }
}

#[test]
fn dashboard_reopens_the_enrolled_private_file() -> Result<()> {
    use std::{
        io::Write as _,
        os::unix::fs::{PermissionsExt as _, symlink},
    };
    let dir = crate::native::release::private_tempdir()?;
    let root = RepositoryRoot::open_absolute(dir.path())?;
    let mut file = tempfile::NamedTempFile::new_in(dir.path())?;
    writeln!(file, "fixture")?;
    let digest = Digest::from_bytes(b"fixture");
    let read = |path: &Path| {
        Credential::Enrolled {
            path: path.into(),
            digest: digest.clone(),
        }
        .read(&root)
    };
    assert_eq!(read(file.path())?, ("fixture".into(), digest.clone()));
    let alias = dir.path().join("alias");
    symlink(file.path(), &alias)?;
    assert!(read(&alias).is_err());
    std::fs::set_permissions(file.path(), std::fs::Permissions::from_mode(0o644))?;
    assert!(read(file.path()).is_err());
    std::fs::set_permissions(file.path(), std::fs::Permissions::from_mode(0o600))?;
    writeln!(file, "changed")?;
    assert!(read(file.path()).is_err());
    let path = file.path().to_owned();
    file.close()?;
    assert!(read(&path).is_err());
    Ok(())
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Release {
    /// The frozen plan and admitted operations whose cells are this round's checks. Without
    /// them the view says that check results are not attached.
    #[serde(default)]
    checks: Option<Membership>,
    #[serde(default)]
    state_dir: Option<PathBuf>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Membership {
    plan: RecordRef,
    operations: BTreeSet<String>,
}
fn bound(root: &RepositoryRoot, b: &Bytes) -> Result<Vec<u8>> {
    let bytes = store::regular(root, &b.key)?;
    if Bytes::of(b.key.clone(), &bytes) != *b {
        return Err("observer binding differs".into());
    }
    Ok(bytes)
}
/// The original local principal: the only one this observer acts as.
fn local_actor(
    mission: &critx_state::records::Mission,
    now: u64,
) -> Result<(HostTrust, AuthenticatedPrincipal)> {
    let uid = rustix::process::getuid();
    if uid != rustix::process::geteuid() {
        return Err("observer requires original local principal".into());
    }
    let principal = format!("local-uid-{}", uid.as_raw());
    let trust = HostTrust::default();
    trust.enroll(&principal, Some(&principal), u64::MAX, 1)?;
    let actor = trust.authenticate(
        &principal,
        1,
        now,
        mission.policy_generation,
        mission.entity_generation,
    )?;
    Ok((trust, actor))
}
pub(super) fn rounds(
    root: &RepositoryRoot,
    selected: Option<&RunId>,
) -> Result<Option<Vec<Round>>> {
    let directory = crate::user_state::directory(root.canonical_path(), true)?;
    let name = format!(
        "dash-{}.json",
        critx_wire::sha256_hex(root.canonical_path().as_os_str().as_encoded_bytes())
    );
    if !directory.join(&name).try_exists()? {
        return Ok(None);
    }
    let host = RepositoryRoot::open_absolute(&directory)?;
    let src: Source = serde_json::from_value(parse(&store::regular(&host, &input_key(&name)?)?)?)?;
    if src.rounds.is_empty() && src.releases.is_empty() {
        return Ok(Some(vec![]));
    }
    let mission: critx_state::records::Mission =
        critx_state::records::decode(&bound(&host, &src.governance)?)?;
    let now = u64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_millis(),
    )?;
    let (trust, actor) = local_actor(&mission, now)?;
    let governance = Governance::from_committed(mission, trust, now)?;
    let credential_path = match &src.credential {
        Credential::Enrolled { path, .. } => Some(path.as_path().to_owned()),
        Credential::Local(_) => None,
    };
    let (url, credential) = src.credential.read(&host)?;
    let selection = NativeSelection::new(
        url,
        src.namespace,
        credential,
        src.history,
        src.store.clone(),
        governance.mission().id.clone(),
        10,
    )?;
    tokio::runtime::Handle::current().block_on(async {
        let provider = OpenProvider::open(selection).await?;
        let mut rounds = vec![];
        for (id, membership) in src.rounds {
            if selected.is_some_and(|r| r.0 != id) {
                continue;
            }
            let bytes = store::regular(root, &membership.plan.key)?;
            if bind(membership.plan.key.clone(), &bytes, protocol::Plan::FORMAT) != membership.plan
            {
                return Err("round plan differs".into());
            }
            let protocol::Record::Plan(plan) =
                protocol::decode(protocol::Plan::FORMAT, &bytes, &Limits::default())?
            else {
                return Err("expected round plan".into());
            };
            let digest = membership.plan.sha256.to_artifact_digest();
            let scope = permission_scope(
                &governance.mission().id,
                &src.store,
                provider.identity(),
                Some(&digest),
                Permission::Observe,
            );
            let cap = governance.authorize(&actor, &scope, now)?;
            rounds.push(
                capture(
                    &provider,
                    RoundScope {
                        id: &id,
                        plan: &digest,
                        required: plan.cells.as_deref().ok_or("no frozen cells")?,
                        operations: &membership.operations,
                    },
                    &governance,
                    &cap,
                    now,
                )
                .await
                .map_err(|e| e.message())?,
            );
        }
        rounds.extend(
            releases(
                &provider,
                &governance,
                &actor,
                &src.store,
                now,
                src.releases,
                selected,
                root,
                credential_path.as_deref(),
            )
            .await?,
        );
        Ok(Some(rounds))
    })
}
/// Each selected release round through one journal capture, under one Observe capability for the
/// whole ledger: a release round's head is not known before its capture.
#[expect(
    clippy::too_many_arguments,
    reason = "J-API: the attachment's parts are read once in the caller and passed through"
)]
async fn releases(
    provider: &OpenProvider,
    governance: &Governance,
    actor: &AuthenticatedPrincipal,
    store: &str,
    now: u64,
    releases: BTreeMap<String, Release>,
    selected: Option<&RunId>,
    root: &RepositoryRoot,
    credential: Option<&Path>,
) -> Result<Vec<Round>> {
    let ledger = governance.authorize(
        actor,
        &permission_scope(
            &governance.mission().id,
            store,
            provider.identity(),
            None,
            Permission::Observe,
        ),
        now,
    )?;
    let mut rounds = vec![];
    for (id, release) in releases {
        if selected.is_some_and(|r| r.0 != id) {
            continue;
        }
        let access = critx_duroxide::round::Access {
            governance,
            capability: &ledger,
            now: wall_ms,
        };
        // The round's journal first; its checks are a separate, later capture of the execution
        // ledger, kept with their own sequence and time. The two are not one moment.
        let captured = match provider.capture_round(&id, None, access).await {
            Ok(r) => Some(r),
            Err(critx_duroxide::Error::RoundMissing) => None,
            Err(_) => return Err(critx_dash::ReadError::Unavailable.message().into()),
        };
        let mut view = captured.as_ref().map_or_else(
            || critx_dash::release::missing(&id),
            critx_dash::release::view,
        );
        if selected.is_some()
            && let (Some(state), Some(path), Some(r)) = (&release.state_dir, credential, captured)
            && attach_delivery(root, state, path, r, &mut view)
                .await
                .is_err()
        {
            view.unavailable_delivery(
                "Release sheet details are unavailable. Check the release enrollment and its retained files.",
            );
        }
        view.captured_at = Some(critx_dash::release::utc(wall_ms()));
        let mut round = Round {
            id: id.clone(),
            plan: String::new(),
            sequence: view.sequence,
            cells: vec![],
            release: Some(Box::new(view)),
        };
        if let Some(m) = &release.checks {
            let cells = checks(root, provider, governance, actor, store, now, &id, m).await?;
            critx_dash::durable::attach(&mut round, cells);
        }
        rounds.push(round);
    }
    Ok(rounds)
}
async fn attach_delivery(
    root: &RepositoryRoot,
    state: &Path,
    path: &Path,
    r: critx_state::release::RoundCapture,
    view: &mut critx_dash::release::ReleaseView,
) -> Result<()> {
    use crate::lifecycle::owner::round::{WorkBinding, dashboard_details};
    use crate::native::release::{OperatorOptions, ReleaseHost, targets::environment};
    let options = OperatorOptions {
        root: state.to_owned(),
        credential_file: path.to_owned(),
    };
    let recorder = ReleaseHost::open_recorder(&options).await?;
    let binding = WorkBinding {
        root,
        work: None,
        operator: Some(environment::Operator::enrolled(state)?),
    };
    dashboard_details(view, r, &recorder, &binding).await
}
fn wall_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}
fn plan_cells(root: &RepositoryRoot, plan: &RecordRef) -> Result<Vec<protocol::Cell>> {
    let bytes = store::regular(root, &plan.key)?;
    if bind(plan.key.clone(), &bytes, protocol::Plan::FORMAT) != *plan {
        return Err("round plan differs".into());
    }
    let protocol::Record::Plan(p) =
        protocol::decode(protocol::Plan::FORMAT, &bytes, &Limits::default())?
    else {
        return Err("expected round plan".into());
    };
    p.cells.ok_or_else(|| "no frozen cells".into())
}
/// A release round's frozen checks with what the execution ledger shows for each, as one
/// capture of that ledger with its own sequence.
#[expect(
    clippy::too_many_arguments,
    reason = "J-API: the attachment's parts are read once in the caller and passed through"
)]
async fn checks(
    root: &RepositoryRoot,
    provider: &OpenProvider,
    governance: &Governance,
    actor: &AuthenticatedPrincipal,
    store: &str,
    now: u64,
    id: &str,
    m: &Membership,
) -> Result<Round> {
    let required = plan_cells(root, &m.plan)?;
    let digest = m.plan.sha256.to_artifact_digest();
    let scope = permission_scope(
        &governance.mission().id,
        store,
        provider.identity(),
        Some(&digest),
        Permission::Observe,
    );
    let cap = governance.authorize(actor, &scope, now)?;
    Ok(capture(
        provider,
        RoundScope {
            id,
            plan: &digest,
            required: &required,
            operations: &m.operations,
        },
        governance,
        &cap,
        now,
    )
    .await
    .map_err(critx_dash::ReadError::message)?)
}
