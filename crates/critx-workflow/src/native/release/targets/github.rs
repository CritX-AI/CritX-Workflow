//! Hosted provider activities: read a commit's workflow runs, dispatch a bound workflow, and
//! dispatch and settle a hosted publication child by child. The transport is `gh api`, bound by
//! path and digest; the adapter builds every argument.
//!
//! A hosted publication's reading, its state digest and its second dispatch follow the mapping in
//! this module's documentation of [`hosted_states`].
use super::{
    Adapter, MemberReader, Moment, NativeActivities, Parameters, Purpose, Readback, Sent,
    git_adapter::{Environment, Host, Output, hex, record_in},
    github::Params,
};
use critx_state::release::{Claim, Observation, Outcome, RoundCapture, StepCapture, Target};
use critx_wire::{Bytes, Digest, canonical_json_bytes};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
    fs::File,
    sync::{Arc, Mutex},
};

pub const CI_OBSERVE_FORMAT: &str = "critx.ci-observe/1";
pub const CI_DISPATCH_FORMAT: &str = "critx.ci-dispatch/1";
pub const HOSTED_FORMAT: &str = "critx.hosted-release/2";
pub(crate) const WORKFLOW: &str = ".github/workflows/release.yml";
const RUNNER_CLOCK_MARGIN_SECONDS: u64 = 300;
#[path = "github/inventory.rs"]
pub mod inventory;
use inventory::{Child, Inventory};
pub const TRANSFER_FORMAT: &str = "critx.transfer-draft/1";
/// The largest run log kept as an account for a person.
const MAX_LOG: usize = 16 * 1024 * 1024;

/// Kinds of this family that this module does not implement yet, with what each still needs.
/// They are not registered, so a round that names one is refused at start with
/// `missing_attachment`.
pub const PENDING: &[(&str, &str)] = &[
    (
        "repo.create",
        "the account binding, the absent-coordinate reading and the private-host rehearsal",
    ),
    (
        "visibility.set",
        "the stable repository identity, the prior settings and the anonymous-access reading",
    ),
    (
        "github.release",
        "the draft creation request and its single-draft reading by tag",
    ),
    (
        "asset.upload",
        "the upload request by name into a bound draft; its reading is implemented for hosted.release",
    ),
];

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

/// The adapter of one hosted kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Observe,
    Dispatch,
    Hosted,
    TransferCreate,
    TransferUpload,
    TransferDelete,
}
impl Kind {
    pub const ALL: [Self; 6] = [
        Self::Observe,
        Self::Dispatch,
        Self::Hosted,
        Self::TransferCreate,
        Self::TransferUpload,
        Self::TransferDelete,
    ];
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Observe => "ci.observe",
            Self::Dispatch => "ci.dispatch",
            Self::Hosted => "hosted.release",
            Self::TransferCreate => "transfer.create",
            Self::TransferUpload => "transfer.upload",
            Self::TransferDelete => "transfer.delete",
        }
    }
}

/// Register every hosted kind this module implements.
/// # Errors
/// A kind is already registered.
pub fn register(
    native: &mut NativeActivities,
    environment: &Arc<Environment>,
    packages: Option<&super::cargo_adapter::Binding>,
) -> Result<(), String> {
    for kind in Kind::ALL {
        let mut adapter = Github::new(kind, environment.clone());
        if kind == Kind::Hosted
            && let Some(p) = packages
        {
            adapter = adapter.with_registry(p.registry.clone(), p.curl.clone());
        }
        native.register(kind.name(), Arc::new(adapter))?;
    }
    Ok(())
}

/// What `ci.observe` reads: the runs of one workflow at one commit and the jobs that must pass.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CiObserve {
    pub format: String,
    pub repository: String,
    pub workflow: String,
    /// The SHA-256 of the workflow file at the commit; runs of another file are not green.
    pub workflow_sha256: String,
    pub commit: String,
    pub event: String,
    /// The effect digest's hex of the `ci.dispatch` step whose run is read; absent for runs that
    /// a push started.
    #[serde(default)]
    pub dispatch: Option<String>,
    /// Exact job names, matrix entries included; each must have concluded `success`.
    pub jobs: Vec<String>,
}

/// What `ci.dispatch` starts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CiDispatch {
    pub format: String,
    pub repository: String,
    pub workflow: String,
    pub workflow_sha256: String,
    #[serde(rename = "ref")]
    pub reference: String,
    pub commit: String,
    #[serde(default)]
    pub inputs: BTreeMap<String, String>,
    /// A separately requested run with otherwise identical inputs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub occurrence: Option<String>,
}

/// Provider-assigned identifiers are deliberately not part of the judged draft fields.
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Transfer {
    pub format: String,
    pub repository: String,
    pub tag: String,
    pub title: String,
    pub body: String,
}

impl Transfer {
    pub(crate) fn present(&self) -> Digest {
        digest_of(
            &json!({"repository":self.repository,"tag":self.tag,"name":self.title,"body":self.body,"draft":true}),
        )
    }

    fn matches(&self, release: &Value) -> bool {
        release.get("tag_name").and_then(Value::as_str) == Some(self.tag.as_str())
            && release.get("name").and_then(Value::as_str) == Some(self.title.as_str())
            && release.get("body").and_then(Value::as_str) == Some(self.body.as_str())
            && release.get("draft").and_then(Value::as_bool) == Some(true)
    }
}

fn positive_id(record: &Value) -> Option<u64> {
    record.get("id")?.as_u64().filter(|id| *id != 0)
}

pub(crate) fn transfer_absent() -> Digest {
    Digest::from_bytes(b"transfer draft absent at receipt identifier")
}

/// The creation's own acknowledged identifier, including when a later reading settled it.
pub(crate) fn receipt(round: &RoundCapture, step: &str) -> Option<u64> {
    let mut ids = round.steps.get(step)?.arrivals().filter_map(|(_, h)| {
        h.acknowledged_at_ms?;
        h.identifier
            .as_deref()?
            .parse::<u64>()
            .ok()
            .filter(|id| *id != 0)
    });
    let id = ids.next()?;
    ids.all(|other| other == id).then_some(id)
}

fn cleanup_after(expires: &str) -> Result<u64, String> {
    let micros = critx_wire::parse_utc_micros(expires, "expires").map_err(err)?;
    let ms = u64::try_from(micros / 1000).map_err(err)?;
    ms.checked_add(RUNNER_CLOCK_MARGIN_SECONDS * 1000)
        .ok_or_else(|| "dispatch expiry exceeds the ledger clock".into())
}

const NO_CREATION_RECEIPT: &str = "This round cannot delete the draft: its creation has no applied receipt identifier. Removing it requires a separate journalled repair.";

fn transfer_creation<'a>(
    round: &'a RoundCapture,
    step: &str,
    target: &Target,
    tag: &str,
) -> Result<(&'a str, &'a StepCapture), String> {
    let member = round
        .membership
        .steps
        .get(step)
        .ok_or("transfer step missing")?;
    let mut matches = member.needs.iter().filter(|id| {
        round.membership.steps.get(*id).is_some_and(|m| {
            m.kind == "transfer.create"
                && m.target
                    .as_ref()
                    .is_some_and(|t| t.service == target.service && t.coordinate == tag)
        })
    });
    let id = matches
        .next()
        .ok_or("name the creation of this transfer in needs")?;
    if matches.next().is_some() {
        return Err("ambiguous transfer creation".into());
    }
    Ok((id, round.steps.get(id).ok_or("creation missing")?))
}

fn applied_creation(round: &RoundCapture, id: &str, observed: &Observation) -> Option<u64> {
    if observed.outcome == Outcome::Applied {
        receipt(round, id)
    } else {
        None
    }
}

pub(crate) fn deletion_receipt<'a>(
    round: &'a RoundCapture,
    step: &str,
    target: &Target,
) -> Result<(&'a Claim, u64), String> {
    let (id, s) = transfer_creation(round, step, target, &target.coordinate)?;
    let Some(observed) = s
        .observed
        .as_ref()
        .filter(|o| o.outcome.satisfies() && !round.held.contains_key(id))
    else {
        return Err(format!(
            "Wait for {id} to settle before removing the transfer."
        ));
    };
    let created = s.claim.as_ref().ok_or("creation claim missing")?;
    Ok((
        created,
        applied_creation(round, id, observed).ok_or(NO_CREATION_RECEIPT)?,
    ))
}

fn opener<'a>(
    environment: &Environment,
    round: &'a RoundCapture,
    claim: &Claim,
    tag: &str,
) -> Result<(&'a Claim, u64), String> {
    let target = claim
        .intent
        .target
        .as_ref()
        .ok_or("transfer destination missing")?;
    let (id, s) = transfer_creation(round, &claim.intent.step, target, tag)?;
    let observed = s
        .observed
        .as_ref()
        .ok_or("wait for the transfer creation reading")?;
    let created = s.claim.as_ref().ok_or("creation claim missing")?;
    if let Some(id) = applied_creation(round, id, observed) {
        return Ok((created, id));
    }
    if observed.outcome != Outcome::Correspondence || s.arrivals().next().is_none() {
        return Err("no matching draft was read after this round's creation attempt".into());
    }
    let proof = observed
        .evidence
        .first()
        .ok_or("restore the creation reading")?;
    let read: Value = serde_json::from_slice(&environment.evidence(proof)?).map_err(err)?;
    let found = read
        .get("release")
        .and_then(Value::as_u64)
        .filter(|id| *id != 0)
        .ok_or("the creation reading lacks a draft identifier")?;
    Ok((created, found))
}

fn sealed_record<T: for<'de> Deserialize<'de>>(
    sealed: &[Bytes],
    format: &str,
    read: impl Fn(&Bytes) -> Result<Vec<u8>, String>,
) -> Result<T, String> {
    let (_, body) = record_in(sealed, format, |i| {
        read(sealed.get(i).ok_or("a sealed member is missing")?)
    })?;
    serde_json::from_slice(&body).map_err(err)
}

/// Check all journal prerequisites. The adapter rereads runs for each dispatch; the sheet
/// describes the last recorded readings without contacting a destination.
pub(crate) fn transfer_readers<'a>(
    round: &RoundCapture,
    target: &Target,
    id: u64,
    host: impl Fn(&str) -> Result<&'a Host, String>,
    read: impl Fn(&str, &Bytes) -> Result<Vec<u8>, String>,
    mut dispatch: impl FnMut(&Claim, &Host, &str, &str, Option<u64>) -> Result<(), String>,
) -> Result<(), String> {
    for (step, m) in &round.membership.steps {
        let Some(t) = &m.target else {
            continue;
        };
        let upload = m.kind == "transfer.upload"
            && t.service == target.service
            && t.coordinate
                .rsplit_once('/')
                .is_some_and(|(tag, _)| tag == target.coordinate);
        if !upload && !matches!(m.kind.as_str(), "ci.dispatch" | "hosted.release") {
            continue;
        }
        let s = round.steps.get(step).ok_or("missing transfer reader")?;
        let selected = s
            .claim
            .as_ref()
            .map(|c| &c.intent.sealed)
            .or_else(|| round.answers.get(step).map(|a| &a.entries))
            .ok_or("restore the scope of all possible transfer readers before cleanup")?;
        let binding = match m.reader_kind() {
            "ci.dispatch" => {
                let d: CiDispatch = sealed_record(selected, CI_DISPATCH_FORMAT, |b| read(step, b))?;
                if !d
                    .inputs
                    .get("bundle")
                    .and_then(|b| b.split_once('/'))
                    .is_some_and(|(r, _)| r.parse::<u64>() == Ok(id))
                {
                    continue;
                }
                // A generic workflow input is not the hosted contract's enforced deadline.
                Some((host(&t.service)?, d.workflow, d.commit, None))
            }
            "hosted.release" => {
                let h: Hosted = sealed_record(selected, HOSTED_FORMAT, |b| read(step, b))?;
                let reader = host(&t.service)?;
                let opener = host(&target.service)?;
                if reader.host != opener.host
                    || reader.repository != opener.repository
                    || h.transfer != target.coordinate
                {
                    continue;
                }
                Some((
                    reader,
                    WORKFLOW.to_owned(),
                    h.commit,
                    Some(cleanup_after(&h.expires)?),
                ))
            }
            _ => None,
        };
        if round.held.contains_key(step)
            || !s.observed.as_ref().is_some_and(|o| o.outcome.satisfies())
        {
            return Err(format!(
                "Wait for {step} to settle before removing the transfer."
            ));
        }
        if let Some((reader, workflow, commit, after)) = binding {
            let c = s
                .claim
                .as_ref()
                .ok_or("the settled dispatch lacks its claim")?;
            dispatch(c, reader, &workflow, &commit, after)?;
        }
    }
    Ok(())
}

pub(crate) fn attempt_number(round: &RoundCapture, step: &str, fence: u64) -> Option<u32> {
    let s = round.steps.get(step)?;
    s.handed_over.get(&fence).map(|h| h.attempt).or_else(|| {
        s.claim
            .iter()
            .chain(s.predecessor.iter().map(|(c, _)| c))
            .find(|c| c.fence == fence)
            .map(|c| c.attempt)
    })
}

impl Github {
    fn by_id(&self, host: &Host, id: u64) -> Result<Option<Value>, String> {
        let endpoint = format!("repos/{}/releases/{id}", host.repository);
        let out = self.api(host, "GET", &endpoint, &[], None, true)?;
        match response(&out.stdout) {
            Some((404, _, _)) => {
                // A credential that lost repository access can also get 404.
                let repo: Value =
                    serde_json::from_slice(&self.get(host, &format!("repos/{}", host.repository))?)
                        .map_err(err)?;
                if repo.pointer("/permissions/push").and_then(Value::as_bool) != Some(true) {
                    return Err(
                        "absence of an unpublished draft requires access to repository drafts"
                            .into(),
                    );
                }
                let releases = self.list(
                    host,
                    &format!("repos/{}/releases", host.repository),
                    &[],
                    None,
                )?;
                if releases.iter().any(|r| positive_id(r) == Some(id)) {
                    return Err("the identifier lookup and release listing disagree".into());
                }
                Ok(None)
            }
            Some((200, _, body)) if out.success() => {
                let release = serde_json::from_slice(body).map_err(err)?;
                if positive_id(&release) != Some(id) {
                    return Err("release identifier differs".into());
                }
                Ok(Some(release))
            }
            _ => Err("the transfer identifier could not be read".into()),
        }
    }

    fn transfer_state(
        &self,
        claim: &Claim,
        value: &Value,
        state: Option<Digest>,
        applied: bool,
    ) -> Result<Readback, String> {
        let proof = self.environment.document("transfer/reading.json", value)?;
        if state.as_ref() == Some(&claim.intent.after) {
            let mut observed = Self::observation(
                claim,
                if applied {
                    Outcome::Applied
                } else {
                    Outcome::Correspondence
                },
            );
            if applied {
                observed.correlation = claim.intent.effect.to_string();
            }
            observed.state = state;
            observed.evidence.push(proof);
            return Ok(Readback::Observed(observed));
        }
        Ok(Readback::Before {
            state,
            proof,
            withheld: None,
        })
    }

    fn observe_transfer(
        &self,
        round: &RoundCapture,
        source: &str,
        claim: &Claim,
        moment: &Moment,
    ) -> Result<Readback, String> {
        let target = claim
            .intent
            .target
            .as_ref()
            .ok_or("transfer target missing")?;
        if self.kind == Kind::TransferCreate {
            let draft: Transfer = self.record(round, claim, TRANSFER_FORMAT)?;
            let host = self.host_for(claim, source, &draft.repository)?;
            if draft.tag != target.coordinate
                || draft.tag == format!("v{}", round.membership.version)
                || claim.intent.after != draft.present()
                || claim.intent.before.is_some()
            {
                return Err("the creation must bind a separate transfer coordinate and the sealed draft fields".into());
            }
            let releases = self.list(
                host,
                &format!("repos/{}/releases", host.repository),
                &[],
                None,
            )?;
            let mut matches = releases
                .iter()
                .filter(|r| r.get("tag_name").and_then(Value::as_str) == Some(&draft.tag));
            let acknowledged = receipt(round, &claim.intent.step);
            match (matches.next(), matches.next()) {
                (None, _) if acknowledged.is_none() => {
                    self.transfer_state(claim, &json!({"tag":draft.tag,"absent":true}), None, false)
                }
                (Some(r), None) => {
                    let id = positive_id(r).ok_or("release has no identifier")?;
                    let found = self.by_id(host, id)?.ok_or("listed release vanished")?;
                    if !draft.matches(&found)
                        || !draft.matches(r)
                        || acknowledged.is_some_and(|own| own != id)
                    {
                        return Err("the release at the transfer coordinate differs".into());
                    }
                    self.transfer_state(
                        claim,
                        &json!({"release":id,"record":found}),
                        Some(draft.present()),
                        acknowledged == Some(id),
                    )
                }
                _ => Err("the creation receipt or release listing is ambiguous".into()),
            }
        } else {
            let ((created, id), file) = if self.kind == Kind::TransferUpload {
                let (tag, file) = target
                    .coordinate
                    .rsplit_once('/')
                    .ok_or("name the transfer tag and filename")?;
                (opener(&self.environment, round, claim, tag)?, Some(file))
            } else {
                (deletion_receipt(round, &claim.intent.step, target)?, None)
            };
            let draft: Transfer = self.record(round, created, TRANSFER_FORMAT)?;
            let host = self.host_for(claim, source, &draft.repository)?;
            let release = self.by_id(host, id)?;
            if let Some(record) = &release
                && !draft.matches(record)
            {
                return Err(
                    "the receipt identifier no longer shows the sealed unpublished draft".into(),
                );
            }
            if let Some(file) = file {
                release.ok_or("the transfer draft no longer exists")?;
                return self.read_transfer_file(host, round, claim, id, file);
            }
            if claim.intent.before.as_ref() != Some(&draft.present())
                || claim.intent.after != transfer_absent()
            {
                return Err("the deletion does not bind its opener's draft fields".into());
            }
            self.transfer_quiet(round, target, id, moment)?;
            if release.is_some() {
                self.transfer_state(
                    claim,
                    &json!({"release":id,"present":true}),
                    Some(draft.present()),
                    false,
                )
            } else {
                self.transfer_state(
                    claim,
                    &json!({"release":id,"absent":true}),
                    Some(transfer_absent()),
                    round
                        .steps
                        .get(&claim.intent.step)
                        .is_some_and(|s| s.arrivals().any(|(_, h)| h.acknowledged_at_ms.is_some())),
                )
            }
        }
    }

    fn read_transfer_file(
        &self,
        host: &Host,
        round: &RoundCapture,
        claim: &Claim,
        id: u64,
        file: &str,
    ) -> Result<Readback, String> {
        let [seal] = claim.intent.sealed.as_slice() else {
            return Err("seal one transfer file".into());
        };
        super::cargo_adapter::segment(file, "transfer filename")?;
        if seal.key.as_str().rsplit('/').next() != Some(file)
            || claim.intent.after != seal.sha256.to_artifact_digest()
            || claim.intent.before.is_some()
        {
            return Err("the upload coordinate must name the sealed file".into());
        }
        let assets = self.list(
            host,
            &format!("repos/{}/releases/{id}/assets", host.repository),
            &[],
            None,
        )?;
        let mut named = assets
            .iter()
            .filter(|a| a.get("name").and_then(Value::as_str) == Some(file));
        let asset = named.next().and_then(positive_id);
        let row = self.read_asset(
            host,
            file,
            file,
            seal.byte_len,
            seal.sha256.as_str(),
            &assets,
        )?;
        let own = receipt(round, &claim.intent.step);
        if named.next().is_some() || own.is_some() && own != asset || row.read == "other" {
            return Err("the transfer asset differs or its identifier is ambiguous".into());
        }
        let state = match (row.read.as_str(), asset) {
            ("found", Some(_)) => Some(seal.sha256.to_artifact_digest()),
            ("absent", None) => None,
            _ => return Err("the listed asset lacks a positive identifier".into()),
        };
        self.transfer_state(claim, &json!({"release":id,"asset":asset,"file":file,"length":row.length,"sha256":row.sha256}), state, own.is_some() && own == asset)
    }

    fn transfer_quiet(
        &self,
        round: &RoundCapture,
        target: &Target,
        id: u64,
        moment: &Moment,
    ) -> Result<(), String> {
        transfer_readers(
            round,
            target,
            id,
            |service| self.environment.host(service),
            |step, reference| self.environment.frozen(round, Some(step), reference),
            |claim, reader, workflow, commit, after| {
                let runs = self.runs(reader, workflow, commit)?;
                let read = Moment {
                    purpose: Purpose::Verification,
                    ..*moment
                };
                let (_, unlisted) = Self::runs_of_write(round, claim, &read, runs, true)?;
                if !unlisted.is_empty() && after.is_none_or(|ms| moment.now_ms < ms) {
                    return Err(
                        "a handed-over dispatch has no listed run; keep the transfer".into(),
                    );
                }
                Ok(())
            },
        )
    }

    fn prepare_transfer(
        &self,
        round: &RoundCapture,
        source: &str,
        claim: &Claim,
        reading: &Bytes,
        sealed: &mut [File],
    ) -> Result<(), String> {
        let target = claim
            .intent
            .target
            .as_ref()
            .ok_or("missing transfer target")?;
        let host = self.environment.host(&target.service)?;
        let endpoint = format!("repos/{}/releases", host.repository);
        let cwd = self.environment.workdir()?;
        let mut body = None;
        let args = if self.kind == Kind::TransferCreate {
            let draft: Transfer = self.record(round, claim, TRANSFER_FORMAT)?;
            self.host_for(claim, source, &draft.repository)?;
            let mut args = Self::args(
                host,
                "POST",
                &endpoint,
                &[
                    ("tag_name".into(), draft.tag),
                    ("name".into(), draft.title),
                    ("body".into(), draft.body),
                ],
                None,
                true,
            );
            args.extend(["-F".into(), "draft=true".into()]);
            args
        } else if self.kind == Kind::TransferDelete {
            let (_, id) = deletion_receipt(round, &claim.intent.step, target)?;
            Self::args(host, "DELETE", &format!("{endpoint}/{id}"), &[], None, true)
        } else {
            let (tag, file) = target
                .coordinate
                .rsplit_once('/')
                .ok_or("transfer asset coordinate")?;
            let (_, id) = opener(&self.environment, round, claim, tag)?;
            let proof: Value =
                serde_json::from_slice(&self.environment.evidence(reading)?).map_err(err)?;
            if proof.get("release").and_then(Value::as_u64) != Some(id)
                || proof.get("asset") != Some(&Value::Null)
            {
                return Err(
                    "the reading does not show the asset absent from the bound transfer draft"
                        .into(),
                );
            }
            let [handle] = sealed else {
                return Err("an upload sends one sealed file".into());
            };
            let mut tmp = tempfile::NamedTempFile::new_in(cwd).map_err(err)?;
            let copied = std::io::copy(handle, tmp.as_file_mut()).map_err(err)?;
            let [seal] = claim.intent.sealed.as_slice() else {
                return Err("seal one transfer file".into());
            };
            if copied != seal.byte_len
                || Digest::from_reader(tmp.reopen().map_err(err)?).map_err(err)?
                    != seal.sha256.to_artifact_digest()
            {
                return Err("the staged transfer bytes differ from the judged file".into());
            }
            let address = format!(
                "https://uploads.{}/{endpoint}/{id}/assets?name={}",
                host.host,
                file.replace('+', "%2B")
            );
            let mut args = Self::args(host, "POST", &address, &[], None, true);
            args.extend([
                "-H".into(),
                "Content-Type: application/octet-stream".into(),
                "--input".into(),
                tmp.path().into(),
            ]);
            body = Some(tmp);
            args
        };
        self.prepared.lock().map_err(err)?.insert(
            (round.membership.round.clone(), claim.intent.step.clone()),
            Prepared {
                fence: claim.fence,
                cwd: cwd.into(),
                args,
                _body: body,
                expires_ms: None,
            },
        );
        Ok(())
    }
}

/// The sealed record of a hosted publication.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Hosted {
    pub format: String,
    pub repository: String,
    pub workflow_sha256: String,
    pub commit: String,
    pub inventory_sha256: String,
    pub expires: String,
    /// Declared coordinate of the separate unpublished transfer, not a provider ID.
    pub transfer: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub registry: Option<RegistryAccount>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegistryAccount {
    pub service: String,
    pub owner: String,
}

impl Hosted {
    /// Resolve the coordinate and both states from the exact selected inventory file.
    /// # Errors
    /// A different inventory, tag or registry population cannot produce a publishing claim.
    pub fn resolve(
        &self,
        bytes: &[u8],
        coordinate: &str,
    ) -> Result<(Inventory, Digest, Digest), String> {
        let inventory = Inventory::read(bytes, self)?;
        if self.transfer == coordinate
            || coordinate != format!("v{}", inventory.version)
            || inventory
                .children
                .iter()
                .any(|c| matches!(c, Child::Crate { .. }))
                != self.registry.is_some()
        {
            return Err("bind a separate transfer, the inventory's version tag, and a registry account for its crate children".into());
        }
        let (open, complete) = hosted_states(&self.inventory_sha256);
        Ok((inventory, open, complete))
    }
}

/// One row of a hosted reading.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Row {
    pub child: String,
    /// `found`, `absent` or `other`.
    pub read: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub length: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release: Option<u64>,
}

/// A run as the provider lists it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Run {
    pub id: u64,
    pub attempt: u64,
    pub status: String,
    pub conclusion: Option<String>,
    pub title: String,
    pub event: String,
}

/// The table `hosted.release` reads once every run of the write that was handed over is listed
/// and has ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reading {
    pub format: String,
    pub repository: String,
    pub commit: String,
    pub inventory_sha256: String,
    pub correlation: String,
    pub runs: Vec<Run>,
    /// Attempts handed over whose run is not listed at the commit, read after their lease: each
    /// with its fence, correlation, claim time and lease end when the round still holds the
    /// claim, and the words that a run may still appear. What a person releasing the row has to
    /// know.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unlisted: Vec<Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sealed_artifacts: Vec<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bound_release: Option<u64>,
    pub drafts: Vec<Value>,
    pub rows: Vec<Row>,
}
impl Reading {
    /// Every row found.
    #[must_use]
    pub fn complete(&self) -> bool {
        !self.rows.is_empty() && self.rows.iter().all(|r| r.read == "found")
    }
    /// No row other and at least one absent.
    #[must_use]
    pub fn open(&self) -> bool {
        self.rows
            .iter()
            .all(|r| matches!(r.read.as_str(), "found" | "absent"))
            && self.rows.iter().any(|r| r.read == "absent")
    }
    /// The state digest of this table.
    #[must_use]
    pub fn state(&self) -> Digest {
        let (open, complete) = hosted_states(&self.inventory_sha256);
        if self.complete() {
            complete
        } else if self.open() {
            open
        } else {
            let rows: Vec<Value> = self
                .rows
                .iter()
                .map(|r| json!({"child":r.child,"read":r.read,"sha256":r.sha256}))
                .collect();
            digest_of(
                &json!({"format":"critx.hosted-state/1","inventory_sha256":self.inventory_sha256,"state":"other","rows":rows}),
            )
        }
    }
}

fn digest_of(value: &Value) -> Digest {
    Digest::from_bytes(&canonical_json_bytes(value).unwrap_or_default())
}

/// The two fixed states of a hosted publication of the inventory with this SHA-256:
/// `(open, complete)`. A resolver binds `before = Some(open)` and `after = complete`.
///
/// The reading after a run is a table with one row per child (draft first if present): found with the
/// expected bytes, absent, or other. Every row found is `complete`. No row other and at least one
/// absent is `open`, which is also the state before the first dispatch: the job, dispatched for
/// the absent children only, would bring it to `complete` without overwriting anything. Any row
/// other gives a digest over the rows, which is neither. The table is the reading's evidence.
#[must_use]
pub fn hosted_states(inventory_sha256: &str) -> (Digest, Digest) {
    let state = |s: &str| {
        digest_of(
            &json!({"format":"critx.hosted-state/1","inventory_sha256":inventory_sha256,"state":s}),
        )
    };
    (state("open"), state("complete"))
}

/// The intended state of a `ci.dispatch`: a run of this workflow at this commit that carries the
/// write's correlation. Its precondition is absence (`None`).
#[must_use]
pub fn dispatch_state(record: &CiDispatch) -> Digest {
    digest_of(
        &json!({"format":"critx.ci-dispatch-state/1","repository":record.repository,
        "workflow":record.workflow,"commit":record.commit}),
    )
}

/// The one request a dispatch sends, prepared by the host's call in the claim's delivery.
#[derive(Debug)]
struct Prepared {
    fence: u64,
    cwd: std::path::PathBuf,
    args: Vec<OsString>,
    _body: Option<tempfile::NamedTempFile>,
    expires_ms: Option<u64>,
}

/// One hosted kind over the shared environment.
#[derive(Debug)]
pub struct Github {
    kind: Kind,
    environment: Arc<Environment>,
    registry: Option<(super::cargo_adapter::Registry, super::cargo_adapter::Pinned)>,
    /// The request the host had prepared for a claim of each (round, step), until its send or the
    /// end of its delivery.
    prepared: Mutex<BTreeMap<(String, String), Prepared>>,
}

pub(crate) fn workflow_file(workflow: &str) -> Result<&str, String> {
    let file = workflow
        .strip_prefix(".github/workflows/")
        .filter(|f| {
            let extension = std::path::Path::new(f).extension();
            !f.is_empty()
                && !f.contains('/')
                && extension.is_some_and(|e| e == "yml" || e == "yaml")
                && f.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        })
        .ok_or_else(|| format!("bind a workflow file under .github/workflows/, not {workflow}"))?;
    Ok(file)
}
fn commit_ok(value: &str) -> bool {
    matches!(value.len(), 40 | 64)
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
/// The correlation of one attempt of a write: the effect digest's hex and the claim's fence. A
/// dispatched run's title ends with it.
#[must_use]
pub fn correlation(claim: &Claim) -> String {
    attempt(hex(&claim.intent.effect), claim.fence)
}
fn attempt(effect: &str, fence: u64) -> String {
    format!("{effect}-{fence}")
}
/// The correlation a run title carries: its last word.
fn carried(title: &str) -> &str {
    title.rsplit(' ').next().unwrap_or_default()
}
/// True when a run title carries a correlation of the write with this effect hex.
fn carries(title: &str, effect: &str) -> bool {
    carried(title)
        .strip_prefix(effect)
        .and_then(|rest| rest.strip_prefix('-'))
        .is_some_and(|fence| !fence.is_empty() && fence.bytes().all(|b| b.is_ascii_digit()))
}

/// The status, header lines and body of an `--include` response.
fn response(stdout: &[u8]) -> Option<(u16, Vec<String>, &[u8])> {
    let split = stdout
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|n| (n, 4))
        .or_else(|| stdout.windows(2).position(|w| w == b"\n\n").map(|n| (n, 2)))?;
    let head = String::from_utf8_lossy(stdout.get(..split.0)?);
    let mut lines = head.lines().map(str::trim_end);
    let code = lines
        .next()?
        .strip_prefix("HTTP/")?
        .split(' ')
        .nth(1)?
        .parse()
        .ok()?;
    let headers = lines.map(str::to_owned).collect();
    Some((code, headers, stdout.get(split.0 + split.1..)?))
}
/// True when a response's `Link` header names a next page.
fn next_page(headers: &[String]) -> bool {
    headers.iter().any(|h| {
        h.split_once(':').is_some_and(|(k, v)| {
            k.trim().eq_ignore_ascii_case("link") && v.contains("rel=\"next\"")
        })
    })
}
/// Items per page asked for, and the most pages one listing reads.
const PER_PAGE: &str = "100";
const MAX_PAGES: usize = 50;

impl Github {
    #[must_use]
    pub fn new(kind: Kind, environment: Arc<Environment>) -> Self {
        Self {
            kind,
            environment,
            registry: None,
            prepared: Mutex::new(BTreeMap::new()),
        }
    }

    /// Bind the reader without installing a package writer.
    #[must_use]
    pub fn with_registry(
        mut self,
        registry: super::cargo_adapter::Registry,
        curl: super::cargo_adapter::Pinned,
    ) -> Self {
        self.registry = Some((registry, curl));
        self
    }
    fn source<'a>(&self, params: &'a Parameters) -> Result<&'a str, String> {
        let Parameters::Github(p) = params else {
            return Err(format!(
                "the {} adapter received other parameters",
                self.kind.name()
            ));
        };
        match (self.kind, p) {
            (Kind::Observe, Params::Observe(s))
            | (Kind::Dispatch, Params::Dispatch(s))
            | (Kind::Hosted, Params::HostedRelease(s))
            | (Kind::TransferCreate, Params::TransferCreate(s))
            | (Kind::TransferUpload, Params::TransferUpload(s))
            | (Kind::TransferDelete, Params::TransferDelete(s)) => Ok(s.source.as_str()),
            _ => Err(format!(
                "the {} adapter received parameters of another kind",
                self.kind.name()
            )),
        }
    }
    fn args(
        host: &Host,
        method: &str,
        endpoint: &str,
        fields: &[(String, String)],
        accept: Option<&str>,
        include: bool,
    ) -> Vec<OsString> {
        let mut args: Vec<OsString> = ["api", "--hostname", &host.host, "--method", method]
            .into_iter()
            .map(OsString::from)
            .collect();
        if include {
            args.push("--include".into());
        }
        if let Some(accept) = accept {
            args.push("-H".into());
            args.push(format!("Accept: {accept}").into());
        }
        args.push(endpoint.into());
        for (k, v) in fields {
            args.push("-f".into());
            args.push(format!("{k}={v}").into());
        }
        args
    }
    /// One `gh api` call against the bound host, run in the scratch directory.
    fn api(
        &self,
        host: &Host,
        method: &str,
        endpoint: &str,
        fields: &[(String, String)],
        accept: Option<&str>,
        include: bool,
    ) -> Result<Output, String> {
        let args = Self::args(host, method, endpoint, fields, accept, include);
        self.environment
            .program("gh")?
            .run("gh", self.environment.workdir()?, &args, &[], None)
    }
    fn get(&self, host: &Host, endpoint: &str) -> Result<Vec<u8>, String> {
        let out = self.api(host, "GET", endpoint, &[], None, false)?;
        if !out.success() {
            return Err(format!(
                "gh api {endpoint}: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
        Ok(out.stdout)
    }
    /// Every item of a paged listing, complete: pages are followed while the provider names a
    /// next page, up to a bound; every item is collected by the provider's identifier, and an
    /// identifier seen twice is no reading. Where the provider states a total (`key` names the
    /// array inside an object that carries `total_count`) the distinct identifiers must match it.
    /// A listing without a total is read twice, and both passes must give the same identifiers in
    /// the same order.
    fn list(
        &self,
        host: &Host,
        endpoint: &str,
        fields: &[(&str, &str)],
        key: Option<&str>,
    ) -> Result<Vec<Value>, String> {
        let (items, total) = self.pass(host, endpoint, fields, key)?;
        if let Some(total) = total {
            if u64::try_from(items.len()).ok() != Some(total) {
                return Err(format!(
                    "{endpoint} listed {} distinct items of the {total} it states; the reading is incomplete",
                    items.len()
                ));
            }
        } else {
            let (again, _) = self.pass(host, endpoint, fields, key)?;
            if !items
                .iter()
                .map(positive_id)
                .eq(again.iter().map(positive_id))
            {
                return Err(format!(
                    "{endpoint} listed other items on a second reading; the listing moved and the reading is incomplete"
                ));
            }
            return Ok(again);
        }
        Ok(items)
    }
    /// One pass over a paged listing: its items, each with a distinct identifier, and the total
    /// the provider states, if it states one.
    fn pass(
        &self,
        host: &Host,
        endpoint: &str,
        fields: &[(&str, &str)],
        key: Option<&str>,
    ) -> Result<(Vec<Value>, Option<u64>), String> {
        let mut items = Vec::new();
        let mut seen = BTreeSet::new();
        let mut total = None;
        for page in 1..=MAX_PAGES {
            let mut asked: Vec<(String, String)> = fields
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect();
            asked.push(("per_page".into(), PER_PAGE.into()));
            asked.push(("page".into(), page.to_string()));
            let out = self.api(host, "GET", endpoint, &asked, None, true)?;
            let (_, headers, body) = response(&out.stdout)
                .filter(|(code, _, _)| out.success() && *code == 200)
                .ok_or_else(|| {
                    format!(
                        "gh api {endpoint} page {page}: {}",
                        String::from_utf8_lossy(&out.stderr).trim()
                    )
                })?;
            let value: Value = serde_json::from_slice(body).map_err(err)?;
            let page_items = match key {
                Some(k) => {
                    let stated = value.get("total_count").and_then(Value::as_u64);
                    if stated.is_none() || (total.is_some() && total != stated) {
                        return Err(format!("{endpoint} states no stable total"));
                    }
                    total = stated;
                    value.get(k).and_then(Value::as_array)
                }
                None => value.as_array(),
            }
            .ok_or_else(|| format!("{endpoint} page {page} is not a listing"))?;
            for item in page_items {
                let id = item
                    .get("id")
                    .and_then(Value::as_u64)
                    .ok_or_else(|| format!("{endpoint} lists an item without an identifier"))?;
                if !seen.insert(id) {
                    return Err(format!(
                        "{endpoint} listed item {id} twice; the listing moved and the reading is incomplete"
                    ));
                }
                items.push(item.clone());
            }
            if !next_page(&headers) {
                return Ok((items, total));
            }
        }
        Err(format!(
            "{endpoint} lists more than {MAX_PAGES} pages of {PER_PAGE}; the reading is incomplete"
        ))
    }
    /// The record a step sealed among its members, read through custody.
    fn record<T: for<'de> Deserialize<'de>>(
        &self,
        round: &RoundCapture,
        claim: &Claim,
        format: &str,
    ) -> Result<T, String> {
        sealed_record(&claim.intent.sealed, format, |reference| {
            self.environment
                .frozen(round, Some(&claim.intent.step), reference)
        })
    }
    fn host_for(&self, claim: &Claim, source: &str, repository: &str) -> Result<&Host, String> {
        let service = match &claim.intent.target {
            Some(t) => t.service.clone(),
            None => self
                .environment
                .source(source)?
                .service
                .clone()
                .ok_or_else(|| format!("bind the service that source {source} is read from"))?,
        };
        let host = self.environment.host(&service)?;
        if host.repository != repository {
            return Err(format!(
                "the sealed record names {repository}; service {service} is bound to {}",
                host.repository
            ));
        }
        Ok(host)
    }
    /// Every run of `workflow` at `commit`, as the provider lists them.
    fn runs(&self, host: &Host, workflow: &str, commit: &str) -> Result<Vec<Run>, String> {
        if !commit_ok(commit) {
            return Err(format!("name a full commit, not {commit}"));
        }
        let endpoint = format!(
            "repos/{}/actions/workflows/{}/runs",
            host.repository,
            workflow_file(workflow)?
        );
        let listed = self.list(
            host,
            &endpoint,
            &[("head_sha", commit)],
            Some("workflow_runs"),
        )?;
        let mut found = Vec::new();
        for run in &listed {
            if run.get("head_sha").and_then(Value::as_str) != Some(commit) {
                continue;
            }
            let text = |k: &str| {
                run.get(k)
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned()
            };
            found.push(Run {
                id: run
                    .get("id")
                    .and_then(Value::as_u64)
                    .ok_or("a run without id")?,
                attempt: run.get("run_attempt").and_then(Value::as_u64).unwrap_or(1),
                status: text("status"),
                conclusion: run
                    .get("conclusion")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                title: text("display_title"),
                event: text("event"),
            });
        }
        Ok(found)
    }
    /// The SHA-256 of the workflow file's bytes at the commit.
    fn workflow_digest(&self, host: &Host, workflow: &str, commit: &str) -> Result<String, String> {
        workflow_file(workflow)?;
        let endpoint = format!("repos/{}/contents/{workflow}", host.repository);
        let out = self.api(
            host,
            "GET",
            &endpoint,
            &[("ref".to_owned(), commit.to_owned())],
            Some("application/vnd.github.raw+json"),
            false,
        )?;
        if !out.success() {
            return Err(format!(
                "read {workflow} at {commit}: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
        Ok(hex(&Digest::from_bytes(&out.stdout)).to_owned())
    }
    /// Check that the workflow file at the commit has the bound digest.
    fn workflow_at(
        &self,
        host: &Host,
        workflow: &str,
        commit: &str,
        sha256: &str,
    ) -> Result<(), String> {
        let found = self.workflow_digest(host, workflow, commit)?;
        if found != sha256 {
            return Err(format!(
                "{workflow} at {commit} has SHA-256 {found}, the sealed record binds {sha256}"
            ));
        }
        Ok(())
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
    /// The attempts of this write whose dispatch may have arrived, by the round's one rule
    /// (`StepCapture::arrivals`, as `RoundCapture::may_have_arrived` reads it): every hand-over of
    /// the step acknowledged or with an unknown result, also the one just made, an attempt in
    /// flight, the predecessor, an uncertain observation; each with its claim when the round
    /// still holds it. A dispatch the provider refused before admission started no run, so it has
    /// no run to be read.
    fn attempts(
        round: &RoundCapture,
        claim: &Claim,
        moment: &Moment,
    ) -> BTreeMap<u64, Option<Claim>> {
        let mut handed = BTreeMap::new();
        if let Some(step) = round.steps.get(&claim.intent.step) {
            // A claim reconciled with nothing recorded may have been handed over by a controller
            // that stopped before recording it: its dispatch is accounted for like any other.
            if moment.purpose == Purpose::Reconciliation
                && step.claim.as_ref() == Some(claim)
                && step.observed.is_none()
            {
                handed.insert(claim.fence, Some(claim.clone()));
            }
            let held = step
                .claim
                .iter()
                .chain(step.predecessor.iter().map(|(c, _)| c));
            for (fence, _) in step.arrivals() {
                handed
                    .entry(fence)
                    .or_insert_with(|| held.clone().find(|c| c.fence == fence).cloned());
            }
            for fence in &step.in_flight {
                handed.entry(*fence).or_insert(None);
            }
            let held = step
                .claim
                .iter()
                .zip(step.observed.iter())
                .chain(step.predecessor.as_ref().map(|(c, o)| (c, o)));
            for (c, o) in held {
                if o.outcome == Outcome::Uncertain {
                    handed.insert(o.fence, (c.fence == o.fence).then(|| c.clone()));
                }
            }
        }
        handed
    }
    /// The runs of this write, once each attempt handed over is accounted for. The correlation
    /// of an attempt follows from its claim, so no memory of the provider's reply is needed.
    /// An attempt whose run is not listed is no reading while its lease may still run, as the
    /// host tells it: in the reading right after its send, and whenever the ledger's time lies
    /// before the lease end of a claim the round still holds. An attempt that stayed unlisted
    /// could not have been released while its lease was live. A displaced claim has no lease
    /// time in this capture; list its correlation without assigning it the successor's lease.
    /// A run that has not ended is no reading when `ended` is asked for.
    fn runs_of_write(
        round: &RoundCapture,
        claim: &Claim,
        moment: &Moment,
        runs: Vec<Run>,
        ended: bool,
    ) -> Result<(Vec<Run>, Vec<Value>), String> {
        let effect = hex(&claim.intent.effect);
        let handed = Self::attempts(round, claim, moment);
        let correlations: BTreeSet<_> = handed.keys().map(|f| attempt(effect, *f)).collect();
        let ours: Vec<Run> = runs
            .into_iter()
            .filter(|r| r.event == "workflow_dispatch" && correlations.contains(carried(&r.title)))
            .collect();
        let mut unlisted = Vec::new();
        for (fence, handed) in handed {
            let wanted = attempt(effect, fence);
            if ours.iter().any(|r| carried(&r.title) == wanted) {
                continue;
            }
            let leased = match &handed {
                Some(c) => moment.now_ms < c.lease_until_ms,
                None => false,
            };
            let just_sent = moment.purpose == Purpose::AfterSend && fence == claim.fence;
            let number = attempt_number(round, &claim.intent.step, fence);
            if just_sent || leased {
                let label =
                    number.map_or_else(|| format!("fence {fence}"), |n| format!("attempt {n}"));
                return Err(format!(
                    "no run with correlation {wanted} is listed at this commit for {label}; read again after its lease"
                ));
            }
            unlisted.push(json!({"attempt":fence,"correlation":wanted,
                "attempt_number":number,
                "claimed_at_ms":handed.as_ref().map(|c| c.claimed_at_ms),
                "lease_until_ms":handed.as_ref().map(|c| c.lease_until_ms),
                "note":"no run with this correlation is listed at this commit; a run may still appear if the provider accepted the request"}));
        }
        if ended && let Some(run) = ours.iter().find(|r| r.status != "completed") {
            return Err(format!(
                "run {} of this write has not ended; read again after it ends",
                run.id
            ));
        }
        Ok((ours, unlisted))
    }
    /// Discard the request prepared for this claim, if any.
    fn discard(&self, round: &RoundCapture, claim: &Claim) {
        if let Ok(mut prepared) = self.prepared.lock() {
            let key = (round.membership.round.clone(), claim.intent.step.clone());
            if prepared.get(&key).is_some_and(|p| p.fence == claim.fence) {
                prepared.remove(&key);
            }
        }
    }
    /// How many prepared requests this adapter holds (for tests of their lifetime).
    #[must_use]
    pub fn prepared(&self) -> usize {
        self.prepared.lock().map_or(0, |p| p.len())
    }
    /// Build the one dispatch request of this claim: its arguments and working directory, so
    /// that `send` starts the program and nothing else.
    fn stage(
        &self,
        round: &RoundCapture,
        claim: &Claim,
        host: &Host,
        workflow: &str,
        fields: &[(String, String)],
    ) -> Result<(), String> {
        let endpoint = format!(
            "repos/{}/actions/workflows/{}/dispatches",
            host.repository,
            workflow_file(workflow)?
        );
        let prepared = Prepared {
            fence: claim.fence,
            cwd: self.environment.workdir()?.to_path_buf(),
            args: Self::args(host, "POST", &endpoint, fields, None, true),
            _body: None,
            expires_ms: None,
        };
        self.prepared
            .lock()
            .map_err(|_poisoned| "preparation lock poisoned".to_owned())?
            .insert(
                (round.membership.round.clone(), claim.intent.step.clone()),
                prepared,
            );
        Ok(())
    }
    /// The one dispatch request prepared at this claim's reading: accepted on a 2xx status,
    /// refused on the provider's own 4xx answer (with its `Retry-After` when it gives one),
    /// unknown otherwise.
    fn dispatch(&self, round: &RoundCapture, claim: &Claim) -> Result<Sent, String> {
        let prepared = self
            .prepared
            .lock()
            .map_err(|_poisoned| "preparation lock poisoned".to_owned())?
            .remove(&(round.membership.round.clone(), claim.intent.step.clone()))
            .filter(|p| p.fence == claim.fence)
            .ok_or("this claim's delivery prepared no dispatch; nothing was sent")?;
        let out =
            self.environment
                .program("gh")?
                .run("gh", &prepared.cwd, &prepared.args, &[], None)?;
        if matches!(
            self.kind,
            Kind::TransferCreate | Kind::TransferUpload | Kind::TransferDelete
        ) {
            // A lost/error response is ambiguous for these writes; it is not permission to retry.
            return Ok(match response(&out.stdout) {
                Some((201, _, bytes)) if out.success() => serde_json::from_slice::<Value>(bytes)
                    .ok()
                    .and_then(|v| positive_id(&v))
                    .map_or(Sent::Unknown, |id| Sent::Accepted {
                        correlation: id.to_string(),
                    }),
                Some((204, _, _)) if out.success() && self.kind == Kind::TransferDelete => {
                    Sent::Accepted {
                        correlation: claim.intent.effect.to_string(),
                    }
                }
                _ => Sent::Unknown,
            });
        }
        match response(&out.stdout).map(|(code, headers, _)| (code, headers)) {
            Some((200..=299, _)) if out.success() => Ok(Sent::Accepted {
                correlation: claim.intent.effect.to_string(),
            }),
            Some((code @ 400..=499, headers)) if code != 408 => {
                let wait = headers
                    .iter()
                    .find_map(|l| {
                        let (k, v) = l.split_once(':')?;
                        k.eq_ignore_ascii_case("retry-after")
                            .then(|| v.trim().parse::<u64>().ok())
                            .flatten()
                    })
                    // The provider's stated wait as it stated it (a stated zero stays zero and the
                    // host holds the write); one millisecond when it states none, as before.
                    .map_or(1, |seconds| seconds.saturating_mul(1000));
                let proof = self.environment.retain("hosted/refused.txt", &out.stdout)?;
                Ok(Sent::Refused {
                    proof,
                    wait_ms: wait,
                })
            }
            _ => Ok(Sent::Unknown),
        }
    }
}

// ---------------------------------------------------------------------------------------------
// ci.observe and ci.dispatch

impl Github {
    fn observe_ci(
        &self,
        round: &RoundCapture,
        source: &str,
        claim: &Claim,
    ) -> Result<Readback, String> {
        let record: CiObserve = self.record(round, claim, CI_OBSERVE_FORMAT)?;
        if round.membership.follows.is_some()
            && (record.jobs.is_empty()
                || record.event.is_empty()
                || !super::git_adapter::scanned_tip(
                    &self.environment,
                    round,
                    source,
                    &record.commit,
                )?)
        {
            return Err(
                "bind the checks to this round's scanned commit, workflow event and required jobs"
                    .into(),
            );
        }
        let host = self.host_for(claim, source, &record.repository)?;
        let workflow = self.workflow_digest(host, &record.workflow, &record.commit)?;
        let runs = self.runs(host, &record.workflow, &record.commit)?;
        let selected: Vec<&Run> = runs
            .iter()
            .filter(|r| {
                r.event == record.event
                    && record
                        .dispatch
                        .as_ref()
                        .is_none_or(|effect| carries(&r.title, effect))
            })
            .collect();
        let mut o = Self::observation(claim, Outcome::Read);
        o.evidence.push(
            self.environment
                .retain("ci/runs.json", &canonical_json_bytes(&runs).map_err(err)?)?,
        );
        if selected.is_empty() {
            o.outcome = Outcome::Missing;
            o.evidence.push(self.environment.retain(
                "ci/reading.json",
                &canonical_json_bytes(&json!({"format":"critx.ci-reading/1","commit":record.commit,"workflow":record.workflow,"runs":[],"verdict":"missing"})).map_err(err)?,
            )?);
            return Ok(Readback::Observed(o));
        }
        if let Some(run) = selected.iter().find(|r| r.status != "completed") {
            return Err(format!(
                "run {} has not ended; read it again after it ends",
                run.id
            ));
        }
        let mut rows = Vec::new();
        // Runs of another workflow file than the bound one are not the bound checks.
        let mut green = workflow == record.workflow_sha256;
        for run in &selected {
            if round.membership.follows.is_some() {
                green &= run.conclusion.as_deref() == Some("success");
            }
            let endpoint = format!(
                "repos/{}/actions/runs/{}/attempts/{}/jobs",
                host.repository, run.id, run.attempt
            );
            let jobs = self.list(host, &endpoint, &[], Some("jobs"))?;
            o.evidence.push(
                self.environment
                    .retain("ci/jobs.json", &canonical_json_bytes(&jobs).map_err(err)?)?,
            );
            let mut verdicts = Vec::new();
            for name in &record.jobs {
                let conclusions: BTreeSet<&str> = jobs
                    .iter()
                    .filter(|j| j.get("name").and_then(Value::as_str) == Some(name))
                    .map(|j| {
                        j.get("conclusion")
                            .and_then(Value::as_str)
                            .unwrap_or("none")
                    })
                    .collect();
                // Two jobs of one name that concluded differently are not green.
                let verdict = match conclusions.len() {
                    0 => "missing",
                    1 => conclusions.first().copied().unwrap_or("none"),
                    _ => "conflicting",
                };
                green &= verdict == "success";
                verdicts.push(json!({"job":name,"conclusion":verdict}));
            }
            rows.push(json!({"run":run.id,"attempt":run.attempt,"conclusion":run.conclusion,"title":run.title,"required":verdicts}));
        }
        if !green {
            o.outcome = Outcome::Failed;
        }
        o.evidence.push(self.environment.retain(
            "ci/reading.json",
            &canonical_json_bytes(&json!({"format":"critx.ci-reading/1","commit":record.commit,"workflow":record.workflow,
                "workflow_sha256":workflow,"runs":rows,"verdict":if green {"green"} else {"not green"}})).map_err(err)?,
        )?);
        Ok(Readback::Observed(o))
    }
    fn earlier_run<'a>(
        retained: &'a Value,
        record: &CiDispatch,
        old: &Claim,
    ) -> Result<(u64, &'a str), String> {
        if retained.get("format").and_then(Value::as_str) != Some("critx.ci-dispatch-reading/1")
            || retained.get("commit").and_then(Value::as_str) != Some(record.commit.as_str())
            || retained.get("workflow").and_then(Value::as_str) != Some(record.workflow.as_str())
            || retained.get("correlation").and_then(Value::as_str) != Some(hex(&old.intent.effect))
        {
            return Err(
                "restore the original dispatch reading for the bound workflow and commit".into(),
            );
        }
        let Some([run]) = retained
            .get("runs")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
        else {
            return Err("restore the reading identifying one earlier run".into());
        };
        Ok((
            run.get("id")
                .and_then(Value::as_u64)
                .ok_or("restore the earlier run ID")?,
            carried(
                run.get("title")
                    .and_then(Value::as_str)
                    .ok_or("restore the earlier run correlation")?,
            ),
        ))
    }

    fn shared_dispatch(
        &self,
        round: &RoundCapture,
        claim: &Claim,
        record: &CiDispatch,
        runs: &[Run],
    ) -> Result<Option<Readback>, String> {
        if round.membership.follows.is_none() {
            return Ok(None);
        }
        let a = round
            .predecessor
            .as_ref()
            .ok_or("restore the predecessor before reading a shared dispatch")?;
        for (id, m) in &a.membership.steps {
            if m.reader_kind() != "ci.dispatch"
                || !m
                    .target
                    .as_ref()
                    .zip(claim.intent.target.as_ref())
                    .is_some_and(|(old, new)| {
                        old.service == new.service && old.coordinate == new.coordinate
                    })
            {
                continue;
            }
            let Some(step) = a.steps.get(id) else {
                continue;
            };
            let Some(old) = &step.claim else { continue };
            let earlier: CiDispatch = self.record(a, old, CI_DISPATCH_FORMAT)?;
            if earlier.commit != record.commit || earlier.occurrence != record.occurrence {
                continue;
            }
            if &earlier != record
                || old.intent.sealed != claim.intent.sealed
                || m.target != claim.intent.target
            {
                return Err("the shared occurrence has different sealed inputs; identify a distinct occurrence for a new dispatch".into());
            }
            if !a.may_have_arrived(id)
                && !step
                    .observed
                    .as_ref()
                    .is_some_and(|o| o.outcome == Outcome::Correspondence)
                && step.in_flight.is_empty()
            {
                continue;
            }
            let original = a.membership.registrations.get(&m.kind);
            let current = round.membership.registrations.get(&m.kind);
            if original
                .zip(current)
                .is_none_or(|(old, new)| old.identity != new.identity)
            {
                return Err("restore the enrolled hosted reader for the shared occurrence before identifying its run".into());
            }
            let proof = step.observed.as_ref().and_then(|o| o.evidence.iter().find(|b| b.key.as_str() == "ci/dispatch-reading.json"))
                .ok_or("the earlier dispatch has no identified run; reconcile the provider evidence, do not dispatch again")?;
            let retained: Value =
                serde_json::from_slice(&self.environment.evidence(proof)?).map_err(err)?;
            let (run_id, correlation) = Self::earlier_run(&retained, record, old)?;
            let shared = step
                .observed
                .as_ref()
                .is_some_and(|o| o.outcome == Outcome::Correspondence)
                && retained.get("earlier_reading").is_some();
            if !shared
                && !a
                    .arrivals(id)
                    .any(|(f, _)| attempt(hex(&old.intent.effect), f) == correlation)
            {
                return Err(
                    "the earlier run does not match a recorded hand-over; nothing was sent".into(),
                );
            }
            let found = runs.iter().find(|r| r.event == "workflow_dispatch" && r.id == run_id && carried(&r.title) == correlation)
                .ok_or("the shared dispatch does not identify the matching earlier run; nothing was sent")?;
            let mut o = Self::observation(claim, Outcome::Correspondence);
            o.state = Some(claim.intent.after.clone());
            o.evidence.push(self.environment.document("ci/dispatch-reading.json", &json!({
                "format":"critx.ci-dispatch-reading/1","commit":record.commit,"workflow":record.workflow,
                "correlation":hex(&claim.intent.effect),"runs":[found],"unlisted":[],
                "earlier_round":a.membership.round,"earlier_reading":proof
            }))?);
            return Ok(Some(Readback::Observed(o)));
        }
        Ok(None)
    }
    fn observe_dispatch(
        &self,
        round: &RoundCapture,
        source: &str,
        claim: &Claim,
        moment: &Moment,
    ) -> Result<Readback, String> {
        let record: CiDispatch = self.record(round, claim, CI_DISPATCH_FORMAT)?;
        let host = self.host_for(claim, source, &record.repository)?;
        if dispatch_state(&record) != claim.intent.after || claim.intent.before.is_some() {
            return Err("the sealed dispatch does not match the frozen intended state".into());
        }
        if record.inputs.contains_key("correlation") {
            return Err("the input correlation is reserved for the dispatch's correlation".into());
        }
        self.workflow_at(
            host,
            &record.workflow,
            &record.commit,
            &record.workflow_sha256,
        )?;
        let runs = self.runs(host, &record.workflow, &record.commit)?;
        if let Some(found) = self.shared_dispatch(round, claim, &record, &runs)? {
            return Ok(found);
        }
        let (ours, mut unlisted) = Self::runs_of_write(round, claim, moment, runs, false)?;
        if let Some((id, _)) = record.inputs.get("bundle").and_then(|b| b.split_once('/'))
            && let Ok(id) = id.parse::<u64>()
        {
            for u in &mut unlisted {
                u["transfer_id"] = json!(id);
            }
        }
        let proof = self.environment.document(
            "ci/dispatch-reading.json",
            &json!({"format":"critx.ci-dispatch-reading/1","commit":record.commit,"workflow":record.workflow,
                "correlation":hex(&claim.intent.effect),"runs":ours,"unlisted":unlisted}),
        )?;
        if ours.is_empty() {
            return Ok(Readback::Before {
                state: None,
                proof,
                withheld: None,
            });
        }
        let mut o = Self::observation(claim, Outcome::Applied);
        o.state = Some(claim.intent.after.clone());
        o.correlation = claim.intent.effect.to_string();
        o.evidence.push(proof);
        Ok(Readback::Observed(o))
    }
}

// ---------------------------------------------------------------------------------------------
// hosted.release

/// These rows have already been matched in order against the sealed inventory.
/// A crate-only publication has a transfer draft but no destination on GitHub.
fn publication_inputs(rows: &[Row]) -> Result<(Vec<&str>, String), String> {
    let children: Vec<_> = rows
        .iter()
        .filter(|r| r.read == "absent")
        .map(|r| r.child.as_str())
        .collect();
    let draft = rows
        .iter()
        .find(|r| r.child == "release-draft" && r.read == "found")
        .and_then(|r| r.release)
        .map_or_else(String::new, |id| id.to_string());
    if draft.is_empty() != children.contains(&"release-draft")
        && !rows.iter().all(|r| r.child.starts_with("crate:"))
    {
        return Err("bind the destination release or select its creation".into());
    }
    Ok((children, draft))
}

#[test]
fn crate_only_dispatch_has_no_destination_draft() {
    let row = |id: &str, read: &str| Row {
        child: id.into(),
        read: read.into(),
        length: None,
        sha256: None,
        release: None,
    };
    let pending = row("crate:app@1.0.0", "absent");
    let mut rows = [row("crate:lib@1.0.0", "found"), pending];
    assert_eq!(
        publication_inputs(&rows),
        Ok((vec!["crate:app@1.0.0"], String::new()))
    );
    let [first, _] = &mut rows;
    *first = row("release-draft", "found");
    assert!(publication_inputs(&rows).is_err());
}

impl Github {
    fn hosted_record(
        &self,
        round: &RoundCapture,
        claim: &Claim,
    ) -> Result<(Hosted, Inventory), String> {
        let record: Hosted = self.record(round, claim, HOSTED_FORMAT)?;
        let mut files = claim
            .intent
            .sealed
            .iter()
            .filter(|b| b.key.as_str().rsplit('/').next() == Some("inventory.json"));
        let inventory = files
            .next()
            .ok_or("seal inventory.json with the publication")?;
        if files.next().is_some() {
            return Err("seal only one publication inventory".into());
        }
        let bytes = self
            .environment
            .frozen(round, Some(&claim.intent.step), inventory)?;
        let target = claim
            .intent
            .target
            .as_ref()
            .ok_or("publication lacks a destination")?;
        let (inventory, open, complete) = record.resolve(&bytes, &target.coordinate)?;
        if claim.intent.before.as_ref() != Some(&open) || claim.intent.after != complete {
            return Err(
                "the publication does not match the inventory's coordinate or frozen states".into(),
            );
        }
        Ok((record, inventory))
    }
    /// Resolve IDs from this round's creation and upload readings, never a new tag lookup.
    fn bundle(
        &self,
        round: &RoundCapture,
        claim: &Claim,
        record: &Hosted,
        inventory: &Inventory,
    ) -> Result<String, String> {
        let (_, id) = opener(&self.environment, round, claim, &record.transfer)?;
        let service = &claim
            .intent
            .target
            .as_ref()
            .ok_or("publication target missing")?
            .service;
        let mut files = BTreeSet::new();
        let mut locator = None;
        for (step, member) in &round.membership.steps {
            if member.kind != "transfer.upload" {
                continue;
            }
            let Some((tag, name)) = member
                .target
                .as_ref()
                .filter(|t| t.service == *service)
                .and_then(|t| t.coordinate.rsplit_once('/'))
            else {
                continue;
            };
            if tag != record.transfer {
                continue;
            }
            let s = round.steps.get(step).ok_or("missing transfer upload")?;
            let o = s
                .observed
                .as_ref()
                .filter(|o| o.outcome.satisfies())
                .ok_or("wait for every transfer upload reading")?;
            let b = o.evidence.first().ok_or("missing asset reading")?;
            let read: Value =
                serde_json::from_slice(&self.environment.evidence(b)?).map_err(err)?;
            let asset = read
                .get("asset")
                .and_then(Value::as_u64)
                .filter(|a| *a > 0)
                .ok_or("no asset identifier")?;
            let seal = s
                .claim
                .as_ref()
                .and_then(|c| c.intent.sealed.first())
                .ok_or("missing upload seal")?;
            if read.get("release").and_then(Value::as_u64) != Some(id)
                || read.get("file").and_then(Value::as_str) != Some(name)
                || read.get("length").and_then(Value::as_u64) != Some(seal.byte_len)
                || read.get("sha256").and_then(Value::as_str) != Some(seal.sha256.as_str())
                || !files.insert(name)
            {
                return Err(
                    "the asset receipt does not identify this file in the original transfer".into(),
                );
            }
            if name == "inventory.json" && seal.sha256.as_str() == record.inventory_sha256 {
                locator = Some(format!("{id}/{asset}"));
            } else if inventory
                .files
                .get(name)
                .is_none_or(|f| f.length != seal.byte_len || f.sha256 != seal.sha256.as_str())
            {
                return Err(format!(
                    "transfer file {name} differs from the publication inventory"
                ));
            }
        }
        if files.len() != inventory.files.len() + 1 {
            return Err(
                "wait for the complete transfer, including for a crate-only dispatch".into(),
            );
        }
        locator.ok_or_else(|| "the inventory asset has no journalled reading".into())
    }

    fn previous_release(
        &self,
        round: &RoundCapture,
        claim: &Claim,
        record: &Hosted,
    ) -> Result<Option<u64>, String> {
        let prior = round.steps.get(&claim.intent.step).and_then(|s| {
            s.observed
                .as_ref()
                .and_then(|o| o.evidence.first())
                .filter(|b| b.key.as_str() == "hosted/reading.json")
                .or(match &s.last_read {
                    Some(critx_state::release::Reading::Present { evidence, .. }) => Some(evidence),
                    _ => None,
                })
        });
        let prior_id = prior
            .map(|b| {
                self.environment
                    .evidence(b)
                    .and_then(|bytes| serde_json::from_slice::<Reading>(&bytes).map_err(err))
            })
            .transpose()?
            .filter(|t| t.inventory_sha256 == record.inventory_sha256)
            .and_then(|t| t.bound_release);
        Ok(prior_id)
    }

    fn sealed_artifacts(&self, host: &Host, runs: &[Run]) -> Result<Vec<Value>, String> {
        let mut copies = Vec::new();
        if runs.is_empty() {
            return Ok(copies);
        }
        let repo: Value =
            serde_json::from_slice(&self.get(host, &format!("repos/{}", host.repository))?)
                .map_err(err)?;
        let visibility = repo
            .get("visibility")
            .and_then(Value::as_str)
            .ok_or("repository visibility missing")?;
        for run in runs {
            let artifacts = self.list(
                host,
                &format!(
                    "repos/{}/actions/runs/{}/artifacts",
                    host.repository, run.id
                ),
                &[],
                Some("artifacts"),
            )?;
            for a in artifacts
                .iter()
                .filter(|a| a.get("name").and_then(Value::as_str) == Some("sealed"))
            {
                let id = positive_id(a).ok_or("sealed artifact identifier missing")?;
                let expires = a
                    .get("expires_at")
                    .and_then(Value::as_str)
                    .ok_or("sealed artifact expiry missing")?;
                copies.push(
                    json!({"run":run.id,"id":id,"expires_at":expires,"visibility":visibility}),
                );
            }
        }
        Ok(copies)
    }

    fn check_draft_role(round: &RoundCapture, claim: &Claim, found: &Value) -> Result<(), String> {
        if round
            .membership
            .steps
            .get(&claim.intent.step)
            .and_then(|m| m.operation.as_ref())
            == Some(&critx_state::release::Operation::HostedDraft)
            && (found.get("draft").and_then(Value::as_bool) != Some(true)
                || found
                    .get("immutable")
                    .is_some_and(|v| v.as_bool() != Some(false)))
        {
            return Err("the destination does not show a discardable unpublished draft; inspect the release and its asset policy".into());
        }
        Ok(())
    }

    /// Read the draft, every child and every run of this write once, after each attempt's run
    /// is listed and every run of this write has ended.
    fn read_hosted(
        &self,
        round: &RoundCapture,
        host: &Host,
        record: &Hosted,
        inventory: &Inventory,
        claim: &Claim,
        moment: &Moment,
    ) -> Result<(Reading, Vec<Bytes>), String> {
        let runs = self.runs(host, WORKFLOW, &record.commit)?;
        let (ours, mut unlisted) = Self::runs_of_write(round, claim, moment, runs, true)?;
        for u in &mut unlisted {
            u["transfer"] = json!(record.transfer);
            u["cleanup_after_ms"] = json!(cleanup_after(&record.expires)?);
        }
        let mut evidence = Vec::new();
        let sealed_artifacts = self.sealed_artifacts(host, &ours)?;
        for run in &ours {
            // The log is an account for a person; it decides nothing and may be unavailable.
            let endpoint = format!("repos/{}/actions/runs/{}/logs", host.repository, run.id);
            if let Ok(log) = self.get(host, &endpoint)
                && !log.is_empty()
                && log.len() <= MAX_LOG
            {
                evidence.push(self.environment.retain("hosted/run.log", &log)?);
            }
        }
        let releases = self.list(
            host,
            &format!("repos/{}/releases", host.repository),
            &[],
            None,
        )?;
        let prior_id = self.previous_release(round, claim, record)?;
        let (mut draft, release, drafts) = draft_row(&releases, inventory, record, prior_id)?;
        let bound_release = prior_id.or((draft.read == "found").then_some(draft.release).flatten());
        let assets = match release {
            Some((id, _)) => {
                let listed = releases
                    .iter()
                    .find(|r| positive_id(r) == Some(id))
                    .ok_or("release missing from its listing")?;
                let found = self
                    .by_id(host, id)?
                    .ok_or("the listed release is no longer present")?;
                Self::check_draft_role(round, claim, &found)?;
                if ["tag_name", "name", "body", "draft"]
                    .iter()
                    .any(|field| listed.get(*field) != found.get(*field))
                {
                    return Err(
                        "the listing and identifier reading disagree on the destination release"
                            .into(),
                    );
                }
                let assets = self.list(
                    host,
                    &format!("repos/{}/releases/{id}/assets", host.repository),
                    &[],
                    None,
                )?;
                evidence.push(self.environment.retain(
                    "hosted/assets.json",
                    &canonical_json_bytes(&assets).map_err(err)?,
                )?);
                assets
            }
            None => Vec::new(),
        };
        let names: BTreeSet<_> = inventory
            .children
            .iter()
            .filter_map(|c| {
                if let Child::ReleaseAsset { file, .. } = c {
                    Some(file.as_str())
                } else {
                    None
                }
            })
            .collect();
        if assets.iter().any(|a| {
            a.get("name")
                .and_then(Value::as_str)
                .is_none_or(|n| !names.contains(n))
        }) {
            draft.read = "other".into();
        }
        let rows = self.child_rows(host, record, inventory, &draft, release, &assets)?;
        let reading = Reading {
            format: "critx.hosted-reading/2".into(),
            repository: record.repository.clone(),
            commit: record.commit.clone(),
            inventory_sha256: record.inventory_sha256.clone(),
            correlation: hex(&claim.intent.effect).to_owned(),
            runs: ours,
            sealed_artifacts,
            unlisted,
            bound_release,
            drafts,
            rows,
        };
        Ok((reading, evidence))
    }
    fn child_rows(
        &self,
        host: &Host,
        record: &Hosted,
        inventory: &Inventory,
        draft: &Row,
        release: Option<(u64, bool)>,
        assets: &[Value],
    ) -> Result<Vec<Row>, String> {
        let mut rows = Vec::with_capacity(inventory.children.len());
        for child in &inventory.children {
            let mut row = Row {
                child: child.id().into(),
                read: "absent".into(),
                length: None,
                sha256: None,
                release: None,
            };
            match child {
                Child::ReleaseDraft { .. } => row = draft.clone(),
                Child::ReleaseAsset { file, .. } => {
                    let f = inventory
                        .files
                        .get(file)
                        .ok_or("asset has no sealed file")?;
                    row = self.read_asset(host, child.id(), file, f.length, &f.sha256, assets)?;
                    if row.read == "absent" && release.is_some_and(|(_, d)| !d) {
                        row.read = "other".into();
                    }
                }
                Child::ReleasePublish { .. } => {
                    if release.is_some_and(|(_, d)| !d) {
                        row.read = if rows.iter().all(|r: &Row| r.read == "found") {
                            "found"
                        } else {
                            "other"
                        }
                        .into();
                        row.release = release.map(|(id, _)| id);
                    }
                }
                Child::Image {
                    reference,
                    manifest_digest,
                    ..
                } => {
                    let (repo, tag) = reference
                        .rsplit_once(':')
                        .ok_or("image requires a version tag")?;
                    if let Some(digest) =
                        super::oci_adapter::manifest(&self.environment, repo, tag)?
                    {
                        row.read = if digest == *manifest_digest {
                            "found"
                        } else {
                            "other"
                        }
                        .into();
                        row.sha256 = Some(hex(&digest).into());
                    }
                }
                Child::Crate {
                    name,
                    version,
                    cksum,
                    file,
                    ..
                } => {
                    let (registry, program) = self
                        .registry
                        .as_ref()
                        .ok_or("bind the registry and its reader")?;
                    if record
                        .registry
                        .as_ref()
                        .is_none_or(|a| a.service != registry.service || a.owner != registry.owner)
                    {
                        return Err(
                            "the registry reader differs from the publication's sealed account"
                                .into(),
                        );
                    }
                    let curl = super::cargo_adapter::Curl {
                        program,
                        timeout_seconds: registry.timeout_seconds,
                        authorization: None,
                        scratch: self.environment.workdir()?,
                    };
                    if let Some((length, digest)) = registry.read_version(&curl, name, version)? {
                        row.read = if hex(&digest) == cksum
                            && inventory
                                .files
                                .get(file)
                                .is_some_and(|f| f.length == length)
                        {
                            "found"
                        } else {
                            "other"
                        }
                        .into();
                        row.sha256 = Some(hex(&digest).into());
                        row.length = Some(length);
                    }
                }
            }
            rows.push(row);
        }
        Ok(rows)
    }

    fn read_asset(
        &self,
        host: &Host,
        child: &str,
        name: &str,
        expected_length: u64,
        expected_sha256: &str,
        assets: &[Value],
    ) -> Result<Row, String> {
        let mut row = Row {
            child: child.into(),
            read: "absent".into(),
            length: None,
            sha256: None,
            release: None,
        };
        let found: Vec<&Value> = assets
            .iter()
            .filter(|a| a.get("name").and_then(Value::as_str) == Some(name))
            .collect();
        match found.as_slice() {
            [] => (),
            [asset] => {
                let id = asset
                    .get("id")
                    .and_then(Value::as_u64)
                    .ok_or("an asset without id")?;
                let endpoint = format!("repos/{}/releases/assets/{id}", host.repository);
                let args = Self::args(
                    host,
                    "GET",
                    &endpoint,
                    &[],
                    Some("application/octet-stream"),
                    false,
                );
                let (out, length, digest) = self.environment.program("gh")?.run_hashing(
                    "gh",
                    self.environment.workdir()?,
                    &args,
                )?;
                if !out.success() {
                    return Err(format!(
                        "download {name}: {}",
                        String::from_utf8_lossy(&out.stderr).trim()
                    ));
                }
                let metadata: Value =
                    serde_json::from_slice(&self.get(host, &endpoint)?).map_err(err)?;
                if positive_id(&metadata) != Some(id)
                    || ["name", "size", "state", "digest"]
                        .iter()
                        .any(|k| metadata.get(*k) != asset.get(*k))
                {
                    return Err("the asset listing and identifier reading disagree".into());
                }
                let same = length == expected_length
                    && expected_sha256 == hex(&digest)
                    && asset.get("size").and_then(Value::as_u64) == Some(length)
                    && asset.get("state").is_none_or(|v| v == "uploaded")
                    && asset
                        .get("digest")
                        .filter(|v| !v.is_null())
                        .is_none_or(|v| v.as_str() == Some(digest.as_str()));
                row.read = if same { "found" } else { "other" }.into();
                row.length = Some(length);
                row.sha256 = Some(hex(&digest).to_owned());
            }
            _ => row.read = "other".into(),
        }
        Ok(row)
    }
    fn observe_hosted(
        &self,
        round: &RoundCapture,
        source: &str,
        claim: &Claim,
        moment: &Moment,
    ) -> Result<Readback, String> {
        let (record, inventory) = self.hosted_record(round, claim)?;
        let host = self.host_for(claim, source, &record.repository)?;
        self.workflow_at(host, WORKFLOW, &record.commit, &record.workflow_sha256)?;
        let (reading, mut evidence) =
            self.read_hosted(round, host, &record, &inventory, claim, moment)?;
        let table = self.environment.retain(
            "hosted/reading.json",
            &canonical_json_bytes(&reading).map_err(err)?,
        )?;
        let state = reading.state();
        if state == claim.intent.after {
            let mut o = Self::observation(claim, Outcome::Correspondence);
            o.state = Some(state);
            evidence.insert(0, table);
            o.evidence = evidence;
            if !reading.runs.is_empty() {
                o.outcome = Outcome::Applied;
                o.correlation = claim.intent.effect.to_string();
            }
            return Ok(Readback::Observed(o));
        }
        Ok(Readback::Before {
            state: Some(state),
            proof: table,
            withheld: None,
        })
    }
    /// The host's `prepare` for a hosted publication: the dispatch for the children the
    /// delivery's own reading (`table`, the proof it returned) found absent, naming the draft it
    /// found. The table must show the open state the write was conditioned on.
    fn prepare_hosted(
        &self,
        round: &RoundCapture,
        source: &str,
        claim: &Claim,
        table: &Bytes,
    ) -> Result<(), String> {
        let (record, inventory) = self.hosted_record(round, claim)?;
        let micros = critx_wire::parse_utc_micros(&record.expires, "expires").map_err(err)?;
        let end = u64::try_from(micros / 1000).map_err(err)?;
        let coverage = round
            .coverage(&claim.intent.step, claim.claimed_at_ms)
            .ok_or("no coverage for this dispatch")?;
        if record.expires.len() != 20
            || !record.expires.ends_with('Z')
            || claim.claimed_at_ms >= end
            || coverage.expires_ms.is_some_and(|cap| cap < end)
        {
            return Err("the sealed UTC deadline must still be in the future and within the covering answer; nothing was dispatched".into());
        }
        let host = self.host_for(claim, source, &record.repository)?;
        let reading: Reading =
            serde_json::from_slice(&self.environment.evidence(table)?).map_err(err)?;
        if !reading.open()
            || reading.inventory_sha256 != record.inventory_sha256
            || !reading
                .rows
                .iter()
                .map(|r| r.child.as_str())
                .eq(inventory.children.iter().map(Child::id))
            || claim.intent.before.as_ref() != Some(&reading.state())
        {
            return Err(
                "the delivery's reading does not show the open state of this publication".into(),
            );
        }
        {
            let (children, draft) = publication_inputs(&reading.rows)?;
            let bundle = self.bundle(round, claim, &record, &inventory)?;
            let rebuild: Vec<_> = inventory
                .files
                .values()
                .filter(|f| f.reproducible)
                .map(|f| f.key.as_str())
                .collect();
            let request = json!({"ref":format!("v{}",inventory.version),"inputs":{"version":inventory.version,"mode":"publish","correlation":correlation(claim),
                "commit":record.commit,"workflow_sha256":record.workflow_sha256,"inventory_sha256":record.inventory_sha256,"expires":record.expires,
                "bundle":bundle,"draft":draft,"children":children.join(","),"rebuild":rebuild.join(",")}});
            let cwd = self.environment.workdir()?;
            let mut body = tempfile::NamedTempFile::new_in(cwd).map_err(err)?;
            std::io::Write::write_all(
                body.as_file_mut(),
                &canonical_json_bytes(&request).map_err(err)?,
            )
            .map_err(err)?;
            std::io::Write::write_all(body.as_file_mut(), b"\n").map_err(err)?;
            let endpoint = format!(
                "repos/{}/actions/workflows/release.yml/dispatches",
                host.repository
            );
            let mut args = Self::args(host, "POST", &endpoint, &[], None, true);
            args.extend(["--input".into(), body.path().into()]);
            self.prepared.lock().map_err(err)?.insert(
                (round.membership.round.clone(), claim.intent.step.clone()),
                Prepared {
                    fence: claim.fence,
                    cwd: cwd.into(),
                    args,
                    _body: Some(body),
                    expires_ms: Some(end),
                },
            );
            Ok(())
        }
    }
    /// The host's `prepare` for a workflow dispatch: the record's inputs and this claim's
    /// correlation.
    fn prepare_dispatch(
        &self,
        round: &RoundCapture,
        source: &str,
        claim: &Claim,
    ) -> Result<(), String> {
        let record: CiDispatch = self.record(round, claim, CI_DISPATCH_FORMAT)?;
        let host = self.host_for(claim, source, &record.repository)?;
        let release = record.workflow == ".github/workflows/release.yml";
        let reference = if release {
            let branch = record
                .reference
                .strip_prefix("refs/heads/")
                .unwrap_or(&record.reference);
            let version = record
                .inputs
                .get("version")
                .ok_or("a rehearsal names its workspace version")?;
            if (branch != "main" && branch.strip_prefix("ci/all/").is_none_or(str::is_empty))
                || super::git_adapter::check_ref(&format!("refs/heads/{branch}")).is_err()
                || record.inputs.len() != 2
                || record.inputs.get("mode").map(String::as_str) != Some("rehearse")
                || !valid_version(version)
                || record.commit.len() != 40
                || !commit_ok(&record.commit)
            {
                return Err("a release rehearsal takes only version and mode=rehearse on checked main or a ci/all/ branch; use hosted.release to publish".into());
            }
            branch
        } else {
            &record.reference
        };
        let mut fields = vec![("ref".to_owned(), reference.to_owned())];
        if release {
            fields.push(("inputs[commit]".into(), record.commit.clone()));
            fields.push((
                "inputs[workflow_sha256]".into(),
                record.workflow_sha256.clone(),
            ));
        }
        for (k, v) in &record.inputs {
            fields.push((format!("inputs[{k}]"), v.clone()));
        }
        fields.push(("inputs[correlation]".to_owned(), correlation(claim)));
        self.stage(round, claim, host, &record.workflow, &fields)
    }
}

fn valid_version(version: &str) -> bool {
    let (core, suffix) = version
        .split_once('-')
        .map_or((version, None), |(c, s)| (c, Some(s)));
    let mut parts = core.split('.');
    (0..3).all(|_| {
        parts
            .next()
            .is_some_and(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
    }) && parts.next().is_none()
        && suffix.is_none_or(|s| {
            !s.is_empty()
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
        })
}

/// The draft row, the release's identifier and draft flag, and what was seen of each release.
type DraftRow = (Row, Option<(u64, bool)>, Vec<Value>);

/// The draft row: exactly one release for the tag whose body names this inventory is found; none
/// is absent; another inventory or more than one release is other. Also the release's identifier
/// and draft flag, and what was seen of each release for the tag.
fn draft_row(
    releases: &[Value],
    inventory: &Inventory,
    record: &Hosted,
    bound: Option<u64>,
) -> Result<DraftRow, String> {
    let tag = format!("v{}", inventory.version);
    let tagged: Vec<&Value> = releases
        .iter()
        .filter(|r| r.get("tag_name").and_then(Value::as_str) == Some(tag.as_str()))
        .collect();
    let fields = inventory.children.iter().find_map(|c| {
        if let Child::ReleaseDraft { title, notes, .. } = c {
            Some((
                title.as_str(),
                format!("{notes}\n\nInventory: sha256:{}", record.inventory_sha256),
            ))
        } else {
            None
        }
    });
    let names = |r: &Value| {
        fields.as_ref().is_some_and(|(title, body)| {
            r.get("name").and_then(Value::as_str) == Some(*title)
                && r.get("body").and_then(Value::as_str) == Some(body.as_str())
        })
    };
    let drafts = tagged
        .iter()
        .map(|r| json!({"id":r.get("id"),"draft":r.get("draft"),"inventory":names(r)}))
        .collect();
    let mut row = Row {
        child: "release-draft".into(),
        read: "other".into(),
        length: None,
        sha256: None,
        release: None,
    };
    let release = match tagged.as_slice() {
        [] => {
            row.read = if bound.is_none() { "absent" } else { "other" }.into();
            None
        }
        [one] => {
            let id = one
                .get("id")
                .and_then(Value::as_u64)
                .ok_or("a release without id")?;
            if names(one) && id != 0 && bound.is_none_or(|prior| prior == id) {
                row.read = "found".into();
            }
            row.release = Some(id);
            Some((
                id,
                one.get("draft")
                    .and_then(Value::as_bool)
                    .ok_or("a release without a draft flag")?,
            ))
        }
        _ => None,
    };
    Ok((row, release, drafts))
}

impl Adapter for Github {
    fn identity(&self) -> Digest {
        let programs: BTreeMap<_, _> = self
            .environment
            .binding
            .programs
            .iter()
            .map(|(k, p)| (k.clone(), p.sha256.clone()))
            .collect();
        let identity = json!({"adapter":"critx.release-adapter/1","family":"github","kind":self.kind.name(),
            "version":env!("CARGO_PKG_VERSION"),"programs":programs,"hosts":self.environment.binding.hosts});
        if let Some(role) = critx_state::release::Registration::lifecycle(self.kind.name()) {
            return digest_of(&json!({"adapter":identity,"lifecycle":role}));
        }
        if self.kind == Kind::Hosted {
            return digest_of(
                &json!({"adapter":identity,"contract":HOSTED_FORMAT,"registry_reader":self.registry}),
            );
        }
        digest_of(&identity)
    }
    // Transfer requests use the same staged hand-over as dispatches.
    fn observe(
        &self,
        round: &RoundCapture,
        params: &Parameters,
        claim: &Claim,
        moment: &Moment,
    ) -> Result<Readback, String> {
        let source = self.source(params)?;
        match self.kind {
            Kind::Observe => self.observe_ci(round, source, claim),
            Kind::Dispatch => self.observe_dispatch(round, source, claim, moment),
            Kind::Hosted
                if round
                    .membership
                    .steps
                    .get(&claim.intent.step)
                    .is_some_and(critx_state::release::Member::rehearsal) =>
            {
                self.observe_dispatch(round, source, claim, moment)
            }
            Kind::Hosted => self.observe_hosted(round, source, claim, moment),
            _ => self.observe_transfer(round, source, claim, moment),
        }
    }
    fn prepare(
        &self,
        round: &RoundCapture,
        params: &Parameters,
        claim: &Claim,
        reading: &Bytes,
        sealed: &mut [File],
    ) -> Result<(), String> {
        let source = self.source(params)?;
        // Whatever an earlier delivery of this step left is discarded first.
        if let Ok(mut prepared) = self.prepared.lock() {
            prepared.remove(&(round.membership.round.clone(), claim.intent.step.clone()));
        }
        match self.kind {
            Kind::Observe => Err("ci.observe sends nothing".into()),
            Kind::Dispatch => self.prepare_dispatch(round, source, claim),
            Kind::Hosted
                if round
                    .membership
                    .steps
                    .get(&claim.intent.step)
                    .is_some_and(critx_state::release::Member::rehearsal) =>
            {
                self.prepare_dispatch(round, source, claim)
            }
            Kind::Hosted => self.prepare_hosted(round, source, claim, reading),
            _ => self.prepare_transfer(round, source, claim, reading, sealed),
        }
    }
    fn within_deadline(&self, round: &RoundCapture, claim: &Claim, at_ms: u64) -> bool {
        self.kind != Kind::Hosted
            || round
                .membership
                .steps
                .get(&claim.intent.step)
                .is_some_and(critx_state::release::Member::rehearsal)
            || self.prepared.lock().is_ok_and(|prepared| {
                prepared
                    .get(&(round.membership.round.clone(), claim.intent.step.clone()))
                    .is_some_and(|p| {
                        p.fence == claim.fence && p.expires_ms.is_some_and(|end| at_ms < end)
                    })
            })
    }
    fn release(&self, round: &RoundCapture, claim: &Claim) {
        self.discard(round, claim);
    }
    /// The one dispatch the host had prepared for this claim. The sealed handles were checked by
    /// the host against the same references whose bytes the preparation used through custody.
    fn send(
        &self,
        round: &RoundCapture,
        params: &Parameters,
        claim: &Claim,
        _sealed: &mut [File],
    ) -> Result<Sent, String> {
        self.source(params)?;
        match self.kind {
            Kind::Observe => Err("ci.observe sends nothing".into()),
            _ => self.dispatch(round, claim),
        }
    }
}
