//! Execute a frozen release description on the original enrolled provider. Paths, adapters,
//! checkout observations, criticism and answers come from the native host, not the description.
use super::provider::LockedRound;
use super::{
    MISSION,
    host::{State, capability},
    targets::{Moment, NativeActivities, Parameters, Purpose, Readback, Sent},
};
use crate::release_description::ReleaseDescription;
use critx_duroxide::{NativeFuture, round::Access};
use critx_state::{
    governance::{Capability, Governance},
    ledger::Permission,
    release::{
        ATTEMPTS, Category, Claim, Closure, Coverage, Entry, HandOver, Intent, Member, Membership,
        Observation, Outcome, Predecessor, Reading, Reason, Revision, RoundCapture,
        STATEMENT_BYTES, Sheet, StepCapture, Target, bounded_identifier, private_ref,
    },
};
use critx_wire::{Bytes, Digest, Key, canonical_json_bytes};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::Seek,
    sync::{Arc, Weak},
};

mod handoff;
mod run;
pub use run::{Code, Refusal, Response};
#[cfg(test)]
#[path = "targets/package_round_tests.rs"]
mod package_round_tests;
#[cfg(test)]
mod round_tests;
pub type Result<T, E = String> = std::result::Result<T, E>;
const MAX_INPUT: usize = 1024 * 1024;
const MAX_SENDS: u32 = ATTEMPTS;
const LEASE_MS: u64 = 300_000;
/// The refusal of an answer whose sheet no longer partitions the writes as the journal does.
pub(crate) const STALE_WRITES: &str = "the delivered or held writes changed after this sheet was shown; nothing was recorded. Show the current sheet and ask again";

/// What a send returned: its observation, the reading taken after an acknowledgment that did
/// not settle it, whether the provider acknowledged the request, and a refusal's wait.
struct SendResult {
    observation: Observation,
    read: Option<Result<Readback>>,
    acknowledged: bool,
    wait_ms: Option<u64>,
}

/// One send: its adapter, round, parameters and claim.
struct Dispatch<'a> {
    adapter: &'a dyn super::targets::Adapter,
    r: &'a RoundCapture,
    params: &'a Parameters,
    claim: &'a Claim,
}

/// The round's lock as one delivery or reconciliation uses it: the round as it stood when the
/// lock was taken, the ledger's time read under the lock, and the two writes a settlement makes.
/// The host serializes sends through settlement on the selected provider.
pub trait Ledger: Send {
    fn capture(&self) -> &RoundCapture;
    /// The ledger's time, which never goes back.
    fn now(&mut self) -> impl Future<Output = Result<u64, Refusal>> + Send;
    /// The reconciliation route's return of a held claim of a harmless kind to its intent.
    fn return_claim(
        self,
        step: &str,
        fence: u64,
        state: Option<Digest>,
        evidence: Bytes,
    ) -> impl Future<Output = Result<RoundCapture, Refusal>> + Send;
    fn append(self, entry: Entry) -> impl Future<Output = Result<RoundCapture, Refusal>> + Send;
}
impl Ledger for LockedRound<'_> {
    fn capture(&self) -> &RoundCapture {
        LockedRound::capture(self)
    }
    async fn now(&mut self) -> Result<u64, Refusal> {
        LockedRound::now(self).await.map_err(Refusal::provider)
    }
    async fn return_claim(
        self,
        step: &str,
        fence: u64,
        state: Option<Digest>,
        evidence: Bytes,
    ) -> Result<RoundCapture, Refusal> {
        LockedRound::return_claim(self, step, fence, state, evidence)
            .await
            .map_err(Refusal::provider)
    }
    async fn append(self, entry: Entry) -> Result<RoundCapture, Refusal> {
        LockedRound::append(self, entry)
            .await
            .map_err(Refusal::provider)
    }
}

/// The adapter and parameters of a claim's step, asked only when the claim is read.
pub type Attach<'a> = dyn Fn(&RoundCapture) -> Result<(&'a dyn super::targets::Adapter, Parameters), Refusal>
    + Sync
    + 'a;
/// The host's dispatch checks of a delivery at the ledger's time: the checked sealed files.
pub type Checks<'a> = dyn Fn(&RoundCapture, u64) -> Result<Vec<File>> + Sync + 'a;

/// Where an answer appears in a round's journal that exists: the sequence of the entry whose exact
/// text has the digest, and of the entry whose text carries the identifier. Reconcile by the
/// digest; an identifier found without its digest names other text, a collision.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
pub struct AnswerLookup {
    pub by_identifier: Option<u64>,
    pub by_digest: Option<u64>,
}

/// The resolver returns exactly the sealed bodies that the native adapter will send.
#[derive(Debug)]
pub struct PreparedMember {
    pub target: Option<Target>,
    pub before: Option<Digest>,
    pub after: Digest,
    pub request: Option<String>,
    pub sealed: Vec<(Bytes, File)>,
}

/// What preparation produced: the reference the round records and its exact bytes, which the
/// round's authority is given to compare the critic's approval with.
#[derive(Debug, Clone)]
pub struct Prepared {
    pub reference: Bytes,
    pub body: Vec<u8>,
}

/// Only a changed frozen input can remedy `Correction`. Unavailability is retried on resume.
#[derive(Debug, Clone, Copy)]
pub enum PreparationError {
    Correction,
    Unavailable,
}
/// The native preparation attachment. A supplied change reference alone is not a reviewed correction.
pub trait Resolver: Send + Sync {
    /// # Errors
    /// Refuse unresolved checkouts, policy, evidence or a different frozen plan.
    fn prepare(
        &self,
        round: &RoundCapture,
        description: &ReleaseDescription,
        pins: &[u8],
    ) -> Result<Prepared, PreparationError>;
    /// # Errors
    /// Refuse stale checkout pins, destination bindings or unavailable sealed files.
    fn recheck(&self, round: &RoundCapture, step: &str) -> Result<PreparedMember>;
    /// # Errors
    /// Refuse unless the change and successor pins exactly match retained review.
    fn reviewed_correction(
        &self,
        round: &RoundCapture,
        pins: &Bytes,
        change: &Bytes,
    ) -> Result<(), Refusal>;
    /// # Errors
    /// Refuse failed or missing probes for any declared destination and audience.
    fn verify(
        &self,
        round: &RoundCapture,
        description: &ReleaseDescription,
    ) -> Result<BTreeMap<String, Bytes>>;
}
/// Native recorder and critic attachment. No imported answer or actor label is admitted here.
pub trait Authority: Send + Sync {
    /// The critic's approving verdict for the prepared artifact: its reference and its exact bytes.
    /// # Errors
    /// Refuse absent, unbound or non-approving independent criticism.
    fn critic(
        &self,
        round: &RoundCapture,
        prepared: &Bytes,
        body: &[u8],
    ) -> Result<Bytes, PreparationError>;
    /// The key under which the plan this attachment is bound to binds the release description
    /// with exactly these canonical bytes; `None` when the attachment names no plan. `train start`
    /// retains the description under that key, so that the journal's comparison of an answer's
    /// description and the plan's subject name one key.
    /// # Errors
    /// The plan binds another description, or none.
    fn description_key(&self, description: &[u8]) -> Result<Option<Key>> {
        let _ = description;
        Ok(None)
    }
    /// `pins` are the round's frozen pins, the exact bytes the host retained.
    /// # Errors
    /// Additional native checks may withhold a journaled allowance, never supply one.
    fn check(&self, round: &RoundCapture, coverage: &Coverage, pins: &[u8]) -> Result<()>;
}
pub(super) struct Installed {
    activities: NativeActivities,
    resolver: Option<Arc<dyn Resolver>>,
    authority: Option<Arc<dyn Authority>>,
    /// The workspace whose dashboard `train start` attaches the round to.
    workspace: Option<std::path::PathBuf>,
    lease_ms: u64,
    /// This controller's clock, used only for its enrollment and governance validity. Leases,
    /// waits and answer expiry use the ledger's clock.
    clock: fn() -> u64,
}
impl std::fmt::Debug for Installed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Installed")
            .field("activities", &self.activities)
            .finish_non_exhaustive()
    }
}
impl Installed {
    /// Nothing installed: what a host that runs no round opens with (bootstrap, one-file
    /// promotion, the recorder).
    pub(super) fn bare() -> Self {
        Self::new(NativeActivities::default(), None, None)
    }
    /// The shipping composition: without the operator's environment (`environment.json` in the
    /// private enrollment directory) nothing is installed and a round's start is refused with
    /// `missing_attachment`; with it, both adapter families under that one environment, the
    /// composition's resolver, and the round's authority bound to the work the environment
    /// names.
    /// # Errors
    /// The environment cannot be read or is refused: its message says what to change.
    pub(super) fn composition(options: &super::OperatorOptions) -> Result<Self> {
        use super::{
            resolver::{Composed, Frozen, RoundCustody},
            targets::environment::{FILE, MAX_BYTES, Operator},
        };
        let present = options.root.join(FILE).try_exists().map_err(|e| {
            format!("{e}; cannot tell whether {FILE} is in the private release state")
        })?;
        if !present {
            return Ok(Self::new(NativeActivities::default(), None, None));
        }
        let state = || super::Custody::open(&options.root, false).map_err(err);
        let operator = Operator::read(&state()?.read(FILE, MAX_BYTES).map_err(err)?)?;
        let staging = operator.staging_root()?;
        let work = operator
            .work
            .as_ref()
            .map(|w| -> Result<_> {
                Ok((
                    crate::RepositoryRoot::open_absolute(&w.workspace).map_err(err)?,
                    w.work.clone(),
                ))
            })
            .transpose()?;
        let reading_git = Arc::new(super::targets::git_adapter::Environment::new(
            operator.transports.clone(),
            Arc::new(Frozen(state()?)),
        )?);
        let sealed_dir = staging.join("sealed");
        let resolver: Arc<dyn Resolver> = Arc::new(Composed {
            frozen: Frozen(state()?),
            work: work.clone(),
            staging,
            git: reading_git,
            packages: operator.packages.as_ref().map(|p| p.staging.clone()),
            registry_service: operator
                .packages
                .as_ref()
                .map(|p| p.registry.service.clone()),
            site: operator.site.clone(),
            projections: std::sync::Mutex::default(),
        });
        let mut activities = NativeActivities::default();
        operator.register(
            &mut activities,
            Arc::new(RoundCustody {
                frozen: Frozen(state()?),
                sealed_dir,
                resolver: resolver.clone(),
            }),
        )?;
        let authority = match (&operator.work, work) {
            (Some(bound), Some((root, id))) => {
                let plan = crate::lifecycle::owner::round::current_plan(&root, &id).map_err(err)?;
                let journal = bound
                    .critic_journal
                    .as_ref()
                    .map(|dir| {
                        critx_state::store::FileStore::open_objects(
                            dir,
                            &id,
                            critx_state::store::StoreKind::Mission,
                        )
                    })
                    .transpose()
                    .map_err(err)?;
                let a: Arc<dyn Authority> =
                    Arc::new(crate::lifecycle::owner::round::RoundAuthority::new(
                        crate::lifecycle::owner::round::AuthoritySource {
                            root,
                            work: id,
                            plan,
                            journal,
                        },
                        None,
                    ));
                Some(a)
            }
            _ => None,
        };
        let mut installed = Self::new(activities, Some(resolver), authority);
        installed.workspace = operator.work.as_ref().map(|w| w.workspace.clone());
        Ok(installed)
    }
    pub(crate) fn new(
        activities: NativeActivities,
        resolver: Option<Arc<dyn Resolver>>,
        authority: Option<Arc<dyn Authority>>,
    ) -> Self {
        Self {
            activities,
            resolver,
            authority,
            workspace: None,
            lease_ms: LEASE_MS,
            clock,
        }
    }
    /// The round's authority the composition installed.
    #[cfg(test)]
    pub(super) fn authority_attached(&self) -> Option<Arc<dyn Authority>> {
        self.authority.clone()
    }
    /// This composition with another lease for its claims.
    #[cfg(test)]
    pub(super) fn with_lease_ms(mut self, lease_ms: u64) -> Self {
        self.lease_ms = lease_ms;
        self
    }
    /// This composition with another round's authority.
    #[cfg(test)]
    pub(super) fn with_authority(mut self, authority: Arc<dyn Authority>) -> Self {
        self.authority = Some(authority);
        self
    }
    fn attachments<'a>(&self, kinds: impl Iterator<Item = &'a str>) -> Result<(), Refusal> {
        let mut missing = BTreeSet::new();
        for kind in kinds {
            if let Err(message) = self.activities.get(kind) {
                missing.insert(message);
            }
        }
        if let Err(refusal) = self.resolver() {
            missing.insert(refusal.to_string());
        }
        if let Err(refusal) = self.authority() {
            missing.insert(refusal.to_string());
        }
        if missing.is_empty() {
            Ok(())
        } else {
            Err(Refusal::new(
                Code::MissingAttachment,
                missing.into_iter().collect::<Vec<_>>().join("; "),
            ))
        }
    }
    pub(super) fn resolver(&self) -> Result<&dyn Resolver, Refusal> {
        self.resolver
            .as_deref()
            .ok_or_else(|| attachment("attach the release checkout resolver"))
    }
    fn authority(&self) -> Result<&dyn Authority, Refusal> {
        self.authority
            .as_deref()
            .ok_or_else(|| attachment("attach the native release recorder and critic"))
    }
}
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Bindings {
    environment: String,
    targets: BTreeMap<String, String>,
    authorities: BTreeMap<String, String>,
    #[serde(default)]
    leases: BTreeMap<String, Digest>,
    /// Statements the operator declares for the round's reasons, by name (for example that a
    /// runner is not available and when its checks run). Frozen with the round.
    #[serde(default)]
    statements: BTreeMap<String, String>,
    /// Per effective service and coordinate, not per release-author-selected kind.
    #[serde(default)]
    operations: BTreeMap<String, BTreeMap<String, critx_state::release::Operation>>,
    #[serde(default)]
    publishing_workflows: BTreeMap<String, BTreeSet<String>>,
}
#[derive(Debug)]
pub struct TrainHost {
    state: Weak<State>,
    installed: Installed,
}
struct Session {
    state: Arc<State>,
    governance: Governance,
    cap: Capability,
    clock: fn() -> u64,
}
fn clock() -> u64 {
    super::super::now().unwrap_or(u64::MAX)
}
fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}
// Each host refusal names its class: what the operator supplied, what must be attached, what
// must be restored, what the enrollment lacks, or why a dispatch was withheld before sending.
fn operator(message: impl Into<String>) -> Refusal {
    Refusal::new(Code::InvalidInput, message)
}
fn attachment(message: impl Into<String>) -> Refusal {
    Refusal::new(Code::MissingAttachment, message)
}
fn restore(message: impl Into<String>) -> Refusal {
    Refusal::new(Code::RestoreRequired, message)
}
fn enrolled(message: impl Into<String>) -> Refusal {
    Refusal::new(Code::EnrollmentUnavailable, message)
}
fn withheld(message: impl Into<String>) -> Refusal {
    Refusal::new(Code::DispatchWithheld, message)
}
impl Session {
    fn access(&self) -> Access<'_> {
        Access {
            governance: &self.governance,
            capability: &self.cap,
            now: self.clock,
        }
    }
    fn read_refusal(&self, round: &str, error: critx_duroxide::Error) -> Refusal {
        if matches!(error, critx_duroxide::Error::RoundMissing) {
            Refusal::new(
                Code::RoundMissing,
                format!(
                    "check round {round} and the enrollment; if previously admitted, restore {} history {}",
                    self.state.store.identity().namespace,
                    self.state.enrollment.history
                ),
            )
        } else {
            Refusal::provider(error)
        }
    }
    async fn lock(&self, round: &str, head: &Digest) -> Result<LockedRound<'_>, Refusal> {
        self.state
            .store
            .lock_round(round, head, self.access())
            .await
            .map_err(Refusal::provider)
    }
}
fn field<'a>(v: &'a Value, key: &str) -> Result<&'a str, Refusal> {
    v.get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| operator(format!("missing {key} in frozen release input")))
}
fn rows<'a>(v: &'a Value, key: &str) -> Result<&'a [Value], Refusal> {
    v.get(key)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .ok_or_else(|| operator(format!("missing {key} in frozen release input")))
}
fn valid_name(s: &str) -> Result<(), Refusal> {
    if s.len() > 128
        || !s.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
        || !s
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        return Err(operator("use a single release name of at most 128 bytes"));
    }
    Ok(())
}
fn object_name(b: &Bytes) -> String {
    format!("train-object-{}", b.sha256.as_str())
}
fn original(state: &State, b: &Bytes) -> Result<Vec<u8>, Refusal> {
    let body = state
        .custody
        .read(&object_name(b), MAX_INPUT)
        .map_err(|e| {
            restore(format!(
                "{e}; restore {} ({}) in the original private release store",
                b.key.as_str(),
                b.sha256.as_str()
            ))
        })?;
    if Bytes::of(b.key.clone(), &body) != *b {
        return Err(restore(format!(
            "restore exact bytes for {}",
            b.key.as_str()
        )));
    }
    Ok(body)
}
fn retain(state: &State, key: &str, body: &[u8]) -> Result<Bytes, Refusal> {
    if body.len() > MAX_INPUT {
        return Err(operator(format!("{key} exceeds {MAX_INPUT} bytes")));
    }
    let b = Bytes::of(Key::parse(key).map_err(|e| operator(err(e)))?, body);
    let name = object_name(&b);
    let unwritable = |e: &dyn std::fmt::Display| {
        enrolled(format!(
            "{e}; check that the private release state directory is writable"
        ))
    };
    if !state
        .custody
        .root
        .join(&name)
        .try_exists()
        .map_err(|e| unwritable(&e))?
    {
        match state.custody.save_bytes(&name, body, false) {
            Ok(()) => return Ok(b),
            Err(super::Error::Conflict) => (),
            Err(e) => return Err(unwritable(&e)),
        }
    }
    original(state, &b)?;
    Ok(b)
}
fn pins_bytes(desc: &ReleaseDescription, pins: &[u8]) -> Result<Vec<u8>, Refusal> {
    let pins: BTreeMap<String, String> =
        super::super::decode(pins, MAX_INPUT).map_err(|e| operator(err(e)))?;
    let sources = rows(desc.intent(), "sources")?;
    if pins.len() != sources.len()
        || !sources.iter().all(|s| {
            s.as_str().and_then(|s| pins.get(s)).is_some_and(|p| {
                matches!(p.len(), 40 | 64)
                    && p.bytes()
                        .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
            })
        })
    {
        return Err(operator(
            "supply one full immutable commit OID per declared source",
        ));
    }
    canonical_json_bytes(&pins).map_err(|e| operator(err(e)))
}
fn parameters(step: &Value) -> Result<Parameters, Refusal> {
    serde_json::from_value(json!({"kind":field(step,"kind")?,"params":step.get("params")}))
        .map_err(|e| operator(err(e)))
}
fn params(desc: &ReleaseDescription, id: &str) -> Result<Parameters, Refusal> {
    parameters(
        rows(desc.intent(), "steps")?
            .iter()
            .find(|s| s.get("id").and_then(Value::as_str) == Some(id))
            .ok_or_else(|| operator(format!("unknown step {id}")))?,
    )
}
fn observation(
    step: Option<String>,
    fence: u64,
    outcome: Outcome,
    reason: Option<Category>,
) -> Observation {
    Observation {
        step,
        fence,
        outcome,
        state: None,
        reason: reason.map(Reason::of),
        correlation: String::new(),
        evidence: vec![],
        retry_after_ms: None,
        at_ms: None,
        handed_over_at_ms: None,
        acknowledged_at_ms: None,
        returned: None,
        reading: None,
        read_before: None,
    }
}
/// A provider's identifier in the form the journal keeps; any other text is kept only as its
/// digest, never as text.
fn bounded(text: String) -> String {
    if text.is_empty() || bounded_identifier(&text) {
        text
    } else {
        Digest::from_bytes(text.as_bytes()).as_str().to_owned()
    }
}
/// Whether a reason names only a statement the round declared.
fn declared(r: &RoundCapture, reason: Option<&Reason>) -> bool {
    reason
        .and_then(|x| x.statement.as_ref())
        .is_none_or(|s| r.membership.statements.contains_key(s))
}
fn statements(given: BTreeMap<String, String>) -> Result<BTreeMap<String, String>, Refusal> {
    for (name, text) in &given {
        valid_name(name)?;
        if text.is_empty() || text.len() > STATEMENT_BYTES || text.chars().any(char::is_control) {
            return Err(operator(format!(
                "statement {name}: declare one line of at most {STATEMENT_BYTES} bytes"
            )));
        }
    }
    Ok(given)
}
fn proof(b: &Bytes) -> bool {
    b.byte_len > 0
}
fn scope(id: &str, head: &Digest) -> String {
    format!("{head}/{id}")
}

impl Bindings {
    fn members(&self, desc: &ReleaseDescription) -> Result<BTreeMap<String, Member>, Refusal> {
        let v = desc.intent();
        let mut steps = BTreeMap::new();
        let mut destinations = BTreeMap::new();
        for step in rows(v, "steps")? {
            let id = field(step, "id")?;
            parameters(step)?;
            let target = self.destination(v, step)?;
            // Distinct logical services may themselves resolve to one provider account.
            if let Some(t) = &target {
                let name = field(step, "destination")?;
                if destinations
                    .insert((t.service.clone(), t.coordinate.clone()), name)
                    .is_some_and(|prior| prior != name)
                {
                    return Err(operator(
                        "coordinate_writer: bind one declared destination name to each service and coordinate",
                    ));
                }
            }
            let kind = field(step, "kind")?;
            let operation = target
                .as_ref()
                .and_then(|t| self.operations.get(&t.service)?.get(&t.coordinate))
                .cloned();
            if let Some(critx_state::release::Operation::ChecksWorkflow(workflow)) = &operation {
                super::targets::github_adapter::workflow_file(workflow).map_err(operator)?;
                if workflow == super::targets::github_adapter::WORKFLOW
                    || target
                        .as_ref()
                        .and_then(|t| self.publishing_workflows.get(&t.service))
                        .is_some_and(|paths| paths.contains(workflow))
                {
                    return Err(operator(format!(
                        "{id} binds a workflow that can publish; bind a non-publishing workflow for ci.dispatch"
                    )));
                }
            }
            let needs_role = kind == "ci.dispatch"
                || super::targets::version_use(kind)
                    == Some(critx_state::release::VersionUse::ByBoundOperation);
            if needs_role != operation.is_some()
                || operation.as_ref().is_some_and(|o| o.kind() != kind)
            {
                return Err(operator(format!(
                    "bind the {kind} operation for {id} at its effective service and coordinate"
                )));
            }
            steps.insert(
                id.to_owned(),
                Member {
                    version_use: operation
                        .as_ref()
                        .map(critx_state::release::Operation::version_use),
                    operation,
                    kind: kind.into(),
                    needs: desc
                        .needs()
                        .get(id)
                        .ok_or_else(|| operator("missing compiled step"))?
                        .clone(),
                    target,
                },
            );
        }
        Ok(steps)
    }

    fn destination(&self, description: &Value, step: &Value) -> Result<Option<Target>, Refusal> {
        let Some(name) = step.get("destination").and_then(Value::as_str) else {
            return Ok(None);
        };
        let d = description
            .get("destinations")
            .and_then(|d| d.get(name))
            .ok_or_else(|| operator(format!("unknown destination {name}")))?;
        let logical = field(d, "target")?;
        let who = field(step, "authority")?;
        Ok(Some(Target {
            service: self
                .targets
                .get(logical)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    operator(format!(
                        "bind target {logical} to its stable service/account"
                    ))
                })?
                .clone(),
            coordinate: field(d, "coordinate")?.into(),
            audience: field(d, "audience")?.into(),
            authority: self
                .authorities
                .get(who)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| operator(format!("bind external authority {who}")))?
                .clone(),
        }))
    }
}
impl TrainHost {
    pub(super) fn new(state: Weak<State>, installed: Installed) -> Self {
        Self { state, installed }
    }
    fn state(&self) -> Result<Arc<State>, Refusal> {
        self.state
            .upgrade()
            .ok_or_else(|| enrolled("reopen the original release host"))
    }
    fn session(&self, permission: Permission) -> Result<Session, Refusal> {
        let state = self.state()?;
        let unavailable = |e: &dyn std::fmt::Display| {
            enrolled(format!("{e}; restore the enrolled release governance"))
        };
        let g = Governance::from_committed(
            state
                .custody
                .load("governance.json", MAX_INPUT)
                .map_err(|e| unavailable(&e))?,
            state.trust.clone(),
            (self.installed.clock)(),
        )
        .map_err(|e| unavailable(&e))?;
        if g.mission().id != MISSION {
            return Err(enrolled("restore the enrolled release governance"));
        }
        let cap = capability(
            &state.trust,
            &g,
            state.enrollment.uid,
            &state.runtime,
            None,
            permission,
            (self.installed.clock)(),
        )
        .map_err(|e| {
            enrolled(format!(
                "{e}; the enrolled release writer cannot act under this enrollment"
            ))
        })?;
        Ok(Session {
            state,
            governance: g,
            cap,
            clock: self.installed.clock,
        })
    }
    fn description(state: &State, r: &RoundCapture) -> Result<ReleaseDescription, Refusal> {
        ReleaseDescription::read(&original(state, &r.membership.description)?)
            .map_err(|e| restore(format!("{e}; restore the original release description")))
    }
    /// Retain the description under the key the bound plan gives it, so that an answer's
    /// description and the plan's subject name the same bytes under the same key.
    fn retain_description(
        &self,
        state: &State,
        desc: &ReleaseDescription,
    ) -> Result<Bytes, Refusal> {
        let key = self
            .installed
            .authority()?
            .description_key(desc.canonical())
            .map_err(|e| {
                operator(format!(
                    "{e}; start the round with the description the prepared plan binds"
                ))
            })?
            .map_or_else(|| "description.json".to_owned(), |k| k.as_str().to_owned());
        retain(state, &key, desc.canonical())
    }
    async fn retired_predecessor(
        &self,
        round: &str,
        follows: Option<&str>,
    ) -> Result<Option<Predecessor>, Refusal> {
        let Some(id) = follows else { return Ok(None) };
        valid_name(id)?;
        if id == round {
            return Err(operator("choose a new round ID for the following release"));
        }
        let a = self.status(id).await?;
        if a.closure != Some(Closure::Retired) {
            return Err(operator("choose a retired round as the predecessor"));
        }
        Ok(Some(Predecessor {
            round: id.into(),
            final_head: a.head,
            closed_sequence: a.sequence,
        }))
    }

    /// Freeze non-secret operator bindings and reserve the coordinate before preparation.
    /// # Errors
    /// A conflict names the round to attach; a refused preparation remains in its journal.
    async fn start(
        &self,
        round: &str,
        description: &[u8],
        pins: &[u8],
        bindings: &str,
        follows: Option<&str>,
    ) -> Result<RoundCapture, Refusal> {
        valid_name(round)?;
        valid_name(bindings)?;
        let session = self.session(Permission::Manage)?;
        let state = &session.state;
        let desc = ReleaseDescription::read(description).map_err(|e| operator(err(e)))?;
        self.installed.attachments(
            rows(desc.intent(), "steps")?
                .iter()
                .filter_map(|s| s.get("kind")?.as_str()),
        )?;
        let description = self.retain_description(state, &desc)?;
        let pins = retain(state, "pins.json", &pins_bytes(&desc, pins)?)?;
        let bytes = state
            .custody
            .read(&format!("bindings-{bindings}.json"), MAX_INPUT)
            .map_err(|e| {
                operator(format!(
                    "{e}; name a binding set enrolled in the private release state, or restore {bindings}"
                ))
            })?;
        let resolved: Bindings =
            super::super::decode(&bytes, MAX_INPUT).map_err(|e| operator(err(e)))?;
        if !matches!(resolved.environment.as_str(), "lab" | "production") {
            return Err(operator("bind the environment to lab or production"));
        }
        let v = desc.intent();
        let steps = resolved.members(&desc)?;
        let mut batches = BTreeMap::new();
        for (name, batch) in v
            .get("batches")
            .and_then(Value::as_object)
            .ok_or_else(|| operator("missing batches"))?
        {
            batches.insert(
                name.clone(),
                serde_json::from_value::<BTreeSet<String>>(
                    batch
                        .get("steps")
                        .ok_or_else(|| operator("missing batch steps"))?
                        .clone(),
                )
                .map_err(|e| operator(err(e)))?,
            );
        }
        let follows = self.retired_predecessor(round, follows).await?;
        let membership = Membership {
            retirement_policy: Some(critx_state::release::RetirementPolicy::VersionUse),
            follows,
            round: round.into(),
            product: field(v, "id")?.into(),
            version: field(v, "version")?.into(),
            environment: resolved.environment,
            description,
            bindings: retain(state, "bindings.json", &bytes)?,
            statements: statements(resolved.statements)?,
            registrations: self.installed.activities.identities(),
            steps,
            batches,
            probes: v
                .get("validation")
                .and_then(Value::as_object)
                .ok_or_else(|| operator("missing validation probes"))?
                .keys()
                .cloned()
                .collect(),
            leases: resolved.leases,
            worker: format!("release-uid-{}", state.enrollment.uid),
            provider: state.runtime.provider.clone(),
            history: state.enrollment.history.clone(),
        };
        state
            .store
            .admit_round(
                session.access(),
                membership,
                Revision {
                    pins,
                    parent: None,
                    correction: None,
                },
            )
            .await
            .map_err(Refusal::provider)
    }
    async fn prepare(&self, session: &Session, r: &RoundCapture) -> Result<RoundCapture, Refusal> {
        self.installed
            .attachments(r.membership.steps.values().map(|m| m.kind.as_str()))?;
        for m in r.membership.steps.values() {
            self.adapter(r, &m.kind)?;
        }
        if r.preparation.is_some() {
            return Ok(r.clone());
        }
        let mut lock = session.lock(&r.membership.round, &r.head).await?;
        let at = lock.now().await.map_err(Refusal::provider)?;
        let r = lock.capture();
        if r.preparation.is_some() {
            return Ok(r.clone());
        }
        let desc = Self::description(&session.state, r)?;
        let pins = original(&session.state, &r.revision.pins)?;
        let authority = self.installed.authority()?;
        let result = self
            .installed
            .resolver()?
            .prepare(r, &desc, &pins)
            .and_then(|prepared| {
                // The authority compares the critic's approval with these exact bytes.
                if Bytes::of(prepared.reference.key.clone(), &prepared.body) != prepared.reference {
                    return Err(PreparationError::Unavailable);
                }
                let verdict = authority.critic(r, &prepared.reference, &prepared.body)?;
                Ok(vec![prepared.reference, verdict])
            });
        let mut o = observation(None, 0, Outcome::Prepared, None);
        o.at_ms = Some(at);
        match result {
            Ok(evidence) => o.evidence = evidence,
            Err(PreparationError::Unavailable) => {
                return Err(Refusal::new(
                    Code::PreparationUnavailable,
                    "preparation unavailable; restore the resolver or critic and resume",
                ));
            }
            Err(PreparationError::Correction) => {
                o.outcome = Outcome::Refused;
                o.reason = Some(Reason::of(Category::PreparationRefused));
            }
        }
        lock.append(Entry::Observation { observed: o })
            .await
            .map_err(Refusal::provider)
    }
    fn adapter(
        &self,
        r: &RoundCapture,
        kind: &str,
    ) -> Result<&dyn super::targets::Adapter, Refusal> {
        let a = self.installed.activities.get(kind).map_err(attachment)?;
        let mut installed = super::targets::registration(kind, a.identity());
        if r.membership.retirement_policy.is_none()
            && let Some(reg) = &mut installed
        {
            reg.version_use = r
                .membership
                .registrations
                .get(kind)
                .and_then(|reg| reg.version_use);
        }
        if r.membership.registrations.get(kind) != installed.as_ref() {
            return Err(attachment(format!(
                "install the {kind} release adapter registered when the round started; the installed one differs"
            )));
        }
        Ok(a)
    }
    /// The round's whole history in the journal's order, for a test that keeps it beside its
    /// captures.
    #[cfg(test)]
    pub(super) async fn history(&self, round: &str) -> Result<Vec<Entry>, Refusal> {
        let s = self.session(Permission::Observe)?;
        Ok(s.state
            .store
            .round_history(round, s.access())
            .await
            .map_err(Refusal::provider)?
            .into_iter()
            .map(|row| row.entry)
            .collect())
    }
    /// Attach `round` to the dashboard of the workspace the operator's environment names, so that
    /// `critx-workflow dash --run ROUND` there shows it: the `releases` entry of the workspace's
    /// attachment file in the user's state directory, with the enrolled history, its ledger, the
    /// committed governance and a reference to the operator's protected database URL file.
    /// Entries already there are kept. Returns the attachment's path.
    /// # Errors
    /// No workspace is bound, or the user's state directory cannot be written.
    pub(super) fn attach_view(&self, round: &str, credential: &std::path::Path) -> Result<String> {
        use crate::lifecycle::store::atomic;
        let workspace = self
            .installed
            .workspace
            .as_ref()
            .ok_or("no workspace is bound in the operator's environment")?;
        let state = self.state().map_err(err)?;
        let workspace = std::fs::canonicalize(workspace).map_err(err)?;
        let dir = crate::user_state::directory(&workspace, true)?;
        std::fs::create_dir_all(&dir).map_err(err)?;
        let credential = json!({"path":credential,"digest":state.enrollment.credential});
        let history = state
            .enrollment
            .history
            .as_str()
            .trim_start_matches("sha256:");
        let governance_name = format!("release-{history}.mission.json");
        let body = state
            .custody
            .read("governance.json", MAX_INPUT)
            .map_err(err)?;
        let governance = Bytes::of(Key::parse(&governance_name).map_err(err)?, &body);
        let name = format!(
            "dash-{}.json",
            critx_wire::sha256_hex(workspace.as_os_str().as_encoded_bytes())
        );
        let path = dir.join(&name);
        let mut attachment = match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice::<Value>(&bytes).map_err(err)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => json!({"rounds":{}}),
            Err(e) => return Err(format!("{}: {e}", path.display())),
        };
        let fields = attachment
            .as_object_mut()
            .ok_or("the dashboard's attachment file is not an object")?;
        for (k, v) in [
            ("namespace", json!(state.store.identity().namespace)),
            ("credential", json!(credential)),
            ("governance", json!(governance)),
            ("store", json!(super::LEDGER)),
            ("history", json!(state.enrollment.history)),
        ] {
            if fields.get(k).is_some_and(|old| *old != v) {
                return Err(format!(
                    "the dashboard of this workspace is attached to another history ({k}); remove {} to attach this one",
                    path.display()
                ));
            }
            fields.insert(k.into(), v);
        }
        fields
            .entry("releases")
            .or_insert_with(|| json!({}))
            .as_object_mut()
            .ok_or("the attachment's releases are not an object")?
            .entry(round)
            .or_insert_with(|| json!({}))
            .as_object_mut()
            .ok_or("the release attachment is not an object")?
            .insert("state_dir".into(), json!(state.custody.root));
        atomic(&dir.join(governance_name), &body, true).map_err(err)?;
        atomic(
            &path,
            &canonical_json_bytes(&attachment).map_err(err)?,
            true,
        )
        .map_err(err)?;
        Ok(path.display().to_string())
    }
    /// # Errors
    /// A missing history identifies the original database namespace and enrollment to restore.
    pub async fn status(&self, round: &str) -> Result<RoundCapture, Refusal> {
        valid_name(round)?;
        let s = self.session(Permission::Observe)?;
        s.state
            .store
            .capture_round(round, None, s.access())
            .await
            .map_err(|e| s.read_refusal(round, e.into()))
    }
    /// Record the owner's answer to the sheet shown at `displayed_head`: the exact text of its
    /// `critx.release-authorization/2`. Opens the managing session, takes the round's lock at that
    /// head and appends through the journal's writer route. It grants nothing by itself: the
    /// journal decodes the answer and checks its round, sheet, rows, environment, authority,
    /// entries, identifier and time, and claims derive coverage from the journal alone.
    /// # Errors
    /// `stale_head` when the round changed after the sheet was shown, `answer_refused` when the
    /// journal refuses the answer, and the typed refusals of the enrollment and provider.
    pub async fn record_answer(
        &self,
        round: &str,
        displayed_head: &Digest,
        sheet: Sheet,
        authorization: String,
    ) -> Result<RoundCapture, Refusal> {
        self.record_checked(round, displayed_head, sheet, authorization, |_| Ok(()))
            .await
    }

    pub(crate) async fn record_checked<G>(
        &self,
        round: &str,
        displayed_head: &Digest,
        sheet: Sheet,
        authorization: String,
        guard: impl FnOnce(&RoundCapture) -> Result<G, Refusal>,
    ) -> Result<RoundCapture, Refusal> {
        valid_name(round)?;
        let s = self.session(Permission::Manage)?;
        let lock = s.lock(round, displayed_head).await.map_err(|e| {
            if e.code == Code::StaleHead {
                Refusal::new(
                    Code::StaleHead,
                    "the round changed after this sheet was shown; nothing was recorded. Show the current sheet and ask again",
                )
            } else {
                e
            }
        })?;
        if lock.capture().closure.is_some() {
            return Err(Refusal::new(
                Code::RoundClosed,
                format!("round {round} is closed; nothing was recorded"),
            ));
        }
        let _work = guard(lock.capture())?;
        lock.record_answer(sheet, authorization)
            .await
            .map_err(|e| match e.into() {
                // The head matched, but a write settled or its held fence changed.
                critx_duroxide::Error::State(critx_state::Error::StaleHead) => {
                    Refusal::new(Code::StaleHead, STALE_WRITES)
                }
                other => Refusal::answer(other),
            })
    }
    /// The exact retained bytes of one of the round's frozen inputs: its description, bindings,
    /// pins or correction, checked against the reference the round froze.
    /// # Errors
    /// `invalid_input` for anything that is not one of them, `restore_required` when the retained
    /// bytes are missing or differ, and the refusals of `status`.
    pub async fn frozen(&self, round: &str, input: &Bytes) -> Result<Vec<u8>, Refusal> {
        let r = self.status(round).await?;
        self.frozen_from(&r, input)
    }
    pub(crate) async fn captured_input(
        &self,
        round: &str,
        sequence: u64,
        input: &Bytes,
    ) -> Result<Vec<u8>, Refusal> {
        let r = self.capture_at(round, sequence).await?;
        self.frozen_from(&r, input)
    }
    fn frozen_from(&self, r: &RoundCapture, input: &Bytes) -> Result<Vec<u8>, Refusal> {
        let round = &r.membership.round;
        let known = [
            &r.membership.description,
            &r.membership.bindings,
            &r.revision.pins,
        ]
        .into_iter()
        .chain(r.revision.correction.as_ref())
        .any(|b| b == input)
            || r.contains_admission_input(input);
        if !known {
            return Err(operator(format!(
                "{} is not one of round {round}'s frozen inputs: name its description, bindings, pins or correction",
                input.key.as_str()
            )));
        }
        let state = self.state()?;
        original(&state, input)
    }
    /// The round as it stood right after its entry `sequence`, replayed from its history in one
    /// read. A recorder reads what an answer did at the answer's own entry.
    /// # Errors
    /// `invalid_input` when the history has no such entry, and the refusals of `find_answer`.
    pub async fn capture_at(&self, round: &str, sequence: u64) -> Result<RoundCapture, Refusal> {
        valid_name(round)?;
        let s = self.session(Permission::Observe)?;
        s.state
            .store
            .capture_at(round, sequence, s.access())
            .await
            .map_err(Refusal::provider)
    }
    /// Read-only: whether an answer is in the round's journal, looked up by the identifier in its
    /// text and by the digest of its exact text. A recorder whose append did not return uses this
    /// to learn whether its record was journaled; current coverage cannot tell, because a later
    /// answer may have replaced it.
    /// # Errors
    /// `invalid_input` for a bad round name, `round_missing`, and the enrollment's refusals.
    pub async fn find_answer(
        &self,
        round: &str,
        id: &str,
        record: &Digest,
    ) -> Result<AnswerLookup, Refusal> {
        valid_name(round)?;
        let s = self.session(Permission::Observe)?;
        let history = s
            .state
            .store
            .round_history(round, s.access())
            .await
            .map_err(Refusal::provider)?;
        let mut found = AnswerLookup::default();
        for row in history {
            if let Entry::Answer { authorization, .. } = &row.entry {
                if Digest::from_bytes(authorization.as_bytes()) == *record {
                    found.by_digest = Some(row.sequence);
                }
                let named = serde_json::from_str::<Value>(authorization)
                    .ok()
                    .and_then(|v| v.get("id").and_then(Value::as_str).map(|v| v == id))
                    .unwrap_or(false);
                if named {
                    found.by_identifier = Some(row.sequence);
                }
            }
        }
        Ok(found)
    }
    fn enrollment(&self, r: &RoundCapture) -> Result<(), Refusal> {
        let state = self.state()?;
        if r.membership.worker != format!("release-uid-{}", state.enrollment.uid)
            || (self.installed.clock)() >= state.enrollment.expires_at_ms
        {
            return Err(enrolled(
                "restore the original enrolled worker and its validity",
            ));
        }
        original(&state, &r.membership.bindings)?;
        Ok(())
    }
    /// `now` is the ledger's time.
    fn input(
        &self,
        r: &RoundCapture,
        step: &str,
        now: u64,
    ) -> Result<(Intent, Vec<File>), Refusal> {
        let m = r
            .membership
            .steps
            .get(step)
            .ok_or_else(|| operator(format!("unknown release step {step}")))?;
        let coverage = if m.target.is_some() {
            let a = r
                .coverage(step, now)
                .ok_or_else(|| withheld("no current allowance for this member"))?;
            let state = self.state()?;
            let pins = original(&state, &r.revision.pins)?;
            self.installed
                .authority()?
                .check(r, a, &pins)
                .map_err(|_private_detail| withheld("native authority withheld this member"))?;
            Some(a.clone())
        } else {
            None
        };
        let resolved = self
            .installed
            .resolver()?
            .recheck(r, step)
            .map_err(|_private_detail| {
                restore(format!(
                    "recheck the frozen inputs for {step}; restore its checkout and sealed files"
                ))
            })?;
        let (sealed, files): (Vec<_>, Vec<_>) = resolved.sealed.into_iter().unzip();
        let intent = Intent {
            effect: Digest::from_bytes(
                &canonical_json_bytes(&(&r.membership.round, &r.head, step))
                    .map_err(|e| operator(err(e)))?,
            ),
            request: resolved.request,
            step: step.into(),
            target: resolved.target,
            before: resolved.before,
            after: resolved.after,
            sealed,
            coverage,
        };
        intent
            .check(r, now)
            .map_err(|e| withheld(format!("{e}; the frozen member no longer matches")))?;
        Ok((intent, files))
    }
    /// A read that ended `failed` or `missing` is not retried by the worker on its own: its cause
    /// (a list, a runner) is restored by the operator, who then resumes the round.
    fn read_ended_unsettled(s: &StepCapture) -> bool {
        s.observed
            .as_ref()
            .is_some_and(|o| matches!(o.outcome, Outcome::Failed | Outcome::Missing))
    }
    fn ready(&self, r: &RoundCapture, now: u64) -> Vec<String> {
        critx_runners::engine::release::frontier(r, now, |id| {
            r.steps.get(id).is_some_and(|s| {
                s.attempts < MAX_SENDS
                    && !Self::read_ended_unsettled(s)
                    && self
                        .candidate(r, id, now)
                        .is_ok_and(|c| c.is_some_and(|c| s.retry_matches(&c.intent)))
            })
        })
        .into_iter()
        .map(|id| scope(id, &r.head))
        .collect()
    }
    async fn claim(
        &self,
        session: &Session,
        round: &str,
        head: &Digest,
        step: &str,
    ) -> Result<Option<Claim>, Refusal> {
        let mut lock = session.lock(round, head).await?;
        // Claim time and lease end come from the ledger's clock, read under the round's lock.
        let now = lock.now().await.map_err(Refusal::provider)?;
        let r = lock.capture();
        self.enrollment(r)?;
        let m = r
            .membership
            .steps
            .get(step)
            .ok_or_else(|| operator(format!("unknown release step {step}")))?;
        if !critx_runners::engine::release::eligible(r, step, m, now) {
            return Ok(None);
        }
        let Some(claim) = self.candidate(r, step, now)? else {
            return Ok(None);
        };
        lock.append(Entry::Intent {
            claim: Box::new(claim.clone()),
        })
        .await
        .map_err(Refusal::provider)?;
        Ok(Some(claim))
    }

    fn candidate(&self, r: &RoundCapture, step: &str, now: u64) -> Result<Option<Claim>, Refusal> {
        let m = r
            .membership
            .steps
            .get(step)
            .ok_or_else(|| operator("unknown release step"))?;
        let adapter = self.adapter(r, &m.kind)?;
        let (intent, _) = self.input(r, step, now)?;
        let attempt = r
            .steps
            .get(step)
            .map_or(1, |s| s.attempts.saturating_add(1));
        if attempt > MAX_SENDS {
            return Err(withheld("original effect delivery budget exhausted"));
        }
        let claim = Claim {
            intent,
            attempt,
            fence: r
                .sequence
                .checked_add(1)
                .ok_or_else(|| Refusal::new(Code::HistoryConflict, "release sequence overflow"))?,
            worker: r.membership.worker.clone(),
            claimed_at_ms: now,
            lease_until_ms: now.saturating_add(self.installed.lease_ms),
        };
        // A consumer can settle before all its attempts have appeared. Do not spend a
        // cleanup claim waiting for them. Delivery repeats the check under its own lock.
        if m.kind == "transfer.delete" {
            let moment = Moment {
                purpose: Purpose::Delivery,
                now_ms: now,
                lease_until_ms: claim.lease_until_ms,
            };
            let description = Self::description(self.state()?.as_ref(), r)?;
            let reading = adapter.observe(r, &params(&description, step)?, &claim, &moment);
            if !matches!(
                reading,
                Ok(Readback::Observed(_) | Readback::Before { withheld: None, .. })
            ) {
                return Ok(None);
            }
        }
        Ok(Some(claim))
    }
    /// Recheck the claim's inputs and open its sealed files. `now` is the ledger's time.
    fn dispatch_files(
        &self,
        r: &RoundCapture,
        claim: &Claim,
        now: u64,
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> Result<Vec<File>, Refusal> {
        self.enrollment(r)?;
        let id = &claim.intent.step;
        // The exact coverage current now, not only the same write, must match the claim.
        let (intent, mut files) = self.input(r, id, now)?;
        if intent != claim.intent {
            return Err(withheld(
                "the live answer, target, precondition or inventory changed",
            ));
        }
        for (b, f) in intent.sealed.iter().zip(&mut files) {
            let changed = |_unread_detail: std::io::Error| {
                restore(format!("restore sealed member {}", b.key.as_str()))
            };
            f.rewind().map_err(changed)?;
            if f.metadata().map_err(changed)?.len() != b.byte_len
                || Digest::from_reader(&mut *f).map_err(changed)? != b.sha256.to_artifact_digest()
            {
                return Err(restore(format!("restore sealed member {}", b.key.as_str())));
            }
            f.rewind().map_err(changed)?;
        }
        if let Some(a) = &intent.coverage {
            let state = self.state()?;
            let pins = original(&state, &r.revision.pins)?;
            self.installed
                .authority()?
                .check(r, a, &pins)
                .map_err(|_private_detail| withheld("release answer withheld at dispatch"))?;
        }
        if cancelled() {
            return Err(withheld("delivery cancelled before send"));
        }
        Ok(files)
    }
    /// Settle a claim from what its destination shows, under the round's lock on PostgreSQL. With
    /// `delivery`, this is the claim's own delivery; without it, reconciliation. The decision is
    /// [`TrainHost::settle_claim`].
    async fn observe(
        &self,
        session: &Session,
        round: &str,
        head: &Digest,
        claim: &Claim,
        delivery: Option<&(dyn Fn() -> bool + Sync)>,
    ) -> Result<(), Refusal> {
        let lock = session.lock(round, head).await?;
        let description = |r: &RoundCapture| Self::description(&session.state, r);
        let attach =
            |r: &RoundCapture| -> Result<(&dyn super::targets::Adapter, Parameters), Refusal> {
                let id = &claim.intent.step;
                let m = r
                    .membership
                    .steps
                    .get(id)
                    .ok_or_else(|| operator(format!("unknown release step {id}")))?;
                Ok((self.adapter(r, &m.kind)?, params(&description(r)?, id)?))
            };
        let checks = delivery.map(|runtime| {
            move |r: &RoundCapture, now: u64| {
                self.dispatch_files(r, claim, now, runtime)
                    .map_err(|e| e.to_string())
            }
        });
        let checks = checks.as_ref().map(|c| c as &Checks<'_>);
        Box::pin(Self::settle_claim(lock, claim, &attach, checks)).await
    }
    /// The decision of one delivery or reconciliation of `claim`, over any ledger that holds the
    /// round's lock: the train host runs it on PostgreSQL, a test composition on an in-memory
    /// journal, so that both decide by the same code.
    ///
    /// With `checks` (the host's dispatch checks: coverage, the answer, the sealed files, at the
    /// ledger's time), this is the claim's own delivery: it sends only after a readback shows the
    /// frozen precondition and records `NotRun` when nothing was sent. Without it, this is
    /// reconciliation: it reads the destination only after the lease ended by the ledger's clock,
    /// and returns a held write to its intent only for a kind whose duplicate arrival is harmless,
    /// on a reading that shows the frozen precondition. Any other held write stays held for the
    /// destination or the owner. `attach` names the adapter and parameters of the claim's step;
    /// it is asked only when the claim is read.
    /// # Errors
    /// The ledger's refusals, and those of `attach`.
    pub async fn settle_claim<L: Ledger>(
        mut lock: L,
        claim: &Claim,
        attach: &Attach<'_>,
        checks: Option<&Checks<'_>>,
    ) -> Result<(), Refusal> {
        let now = lock.now().await?;
        let captured = lock.capture().clone();
        let r = &captured;
        let id = &claim.intent.step;
        let state = r
            .steps
            .get(id)
            .ok_or_else(|| operator(format!("unknown release step {id}")))?;
        if state.claim.as_ref() != Some(claim) || !state.unresolved() {
            return Ok(());
        }
        // A live lease may still have a send in flight. Only its own delivery reads it, and
        // reconciliation does not even read its destination.
        let delivering = checks.is_some();
        if !delivering && now < claim.lease_until_ms {
            return Ok(());
        }
        let m = r
            .membership
            .steps
            .get(id)
            .ok_or_else(|| operator(format!("unknown release step {id}")))?;
        let write = m.target.is_some();
        let harmless = r
            .membership
            .registrations
            .get(&m.kind)
            .is_some_and(|k| k.duplicate_harmless);
        let (adapter, params) = attach(r)?;
        let observation =
            |outcome, reason| observation(Some(id.clone()), claim.fence, outcome, Some(reason));
        let delivery = checks.filter(|_| state.observed.is_none());
        // The adapter is told why it reads, with the ledger's time and the claim's lease.
        let moment = Moment {
            purpose: if delivery.is_some() {
                Purpose::Delivery
            } else {
                Purpose::Reconciliation
            },
            now_ms: now,
            lease_until_ms: claim.lease_until_ms,
        };
        // Every reference an adapter returns is kept under the key derived from its digest; nothing
        // it returned is dropped before the journal's check.
        let reading = adapter
            .observe(r, &params, claim, &moment)
            .map(Self::derived);
        let mut result = match (reading, delivery) {
            (
                Ok(Readback::Before {
                    state: prior,
                    proof,
                    withheld: None,
                }),
                Some(checks),
            ) if prior == claim.intent.before && write => {
                let send = Dispatch {
                    adapter,
                    r,
                    params: &params,
                    claim,
                };
                Self::deliver_checked(&mut lock, send, checks, (prior, proof), now).await?
            }
            (Ok(Readback::Observed(o)), _) if Self::receivable(r, &o, claim, write) => o,
            // The adapter sends nothing and says why, with the reading of the same return.
            (reading, Some(_)) if Self::withholding(r, &reading, claim) => {
                Self::not_sent(claim, reading, write, now)
            }
            // The readback before a send failed or showed another state: nothing was sent.
            // The row keeps what this reading found.
            (reading, Some(_)) if write => Self::held(
                &reading,
                observation(Outcome::NotRun, Category::PreconditionNotShown),
                now,
            ),
            // A duplicate arrival of this kind is harmless: after the lease, on a fresh reading of
            // the frozen precondition, the write returns to its intent through the ledger's route.
            (
                Ok(Readback::Before {
                    state: prior,
                    proof,
                    withheld: None,
                }),
                None,
            ) if write && harmless && prior == claim.intent.before && proof.byte_len > 0 => {
                lock.return_claim(id, claim.fence, prior, proof).await?;
                return Ok(());
            }
            (reading, _) => Self::held(
                &reading,
                observation(Outcome::Uncertain, Category::Unreconciled),
                now,
            ),
        };
        result.check(claim).map_err(Refusal::provider)?;
        // The same finding recorded again adds nothing; the time of a new one is the ledger's.
        let mut same = result.clone();
        same.at_ms = state.observed.as_ref().and_then(|o| o.at_ms);
        if state.observed.as_ref() != Some(&same) {
            result.at_ms = Some(lock.now().await?);
            lock.append(Entry::Observation { observed: result }).await?;
        }
        Ok(())
    }
    /// The claim's own delivery after a reading of the frozen precondition: the host's checks,
    /// then the adapter prepares the one request it sends (either failing sends nothing), the
    /// hand-over, and the release of whatever the adapter prepared and `send` did not take, also
    /// when nothing was handed over.
    async fn deliver_checked<L: Ledger>(
        lock: &mut L,
        send: Dispatch<'_>,
        checks: &Checks<'_>,
        (prior, proof): (Option<Digest>, Bytes),
        now: u64,
    ) -> Result<Observation, Refusal> {
        let (adapter, r, claim) = (send.adapter, send.r, send.claim);
        let before_read = Self::read_before(prior.clone(), &proof, now);
        let checked = checks(r, now)
            .map_err(|_withheld| Category::DispatchChecksFailed)
            .and_then(|mut files| {
                adapter
                    .prepare(r, send.params, claim, &proof, &mut files)
                    .map_err(|_private_detail| Category::PreparationFailed)?;
                for f in &mut files {
                    f.rewind()
                        .map_err(|_unread| Category::DispatchChecksFailed)?;
                }
                Ok(files)
            });
        let handed = Self::hand_over(lock, send, (prior, before_read), checked).await;
        adapter.release(r, claim);
        handed
    }
    /// The dispatch boundary. Under the round's lock it reads the ledger's time, checks the lease
    /// and that the journaled answer still covers the member and has not expired, and hands the
    /// request to the adapter with nothing in between. That is where authority is checked; it
    /// cannot do more: a controller suspended between this check and the adapter's start can
    /// start the request late, and a denial or an expiry falling into that interval is not
    /// enforced. A denial stops what has not been handed over yet.
    async fn hand_over<L: Ledger>(
        lock: &mut L,
        send: Dispatch<'_>,
        (prior, before_read): (Option<Digest>, Option<Reading>),
        checked: Result<Vec<File>, Category>,
    ) -> Result<Observation, Refusal> {
        let not_run = |reason| {
            observation(
                Some(send.claim.intent.step.clone()),
                send.claim.fence,
                Outcome::NotRun,
                Some(reason),
            )
        };
        let files = match checked {
            Ok(files) => files,
            Err(reason) => return Ok(not_run(reason)),
        };
        let at = lock.now().await?;
        if at >= send.claim.lease_until_ms
            || send.claim.intent.check(send.r, at).is_err()
            || !send.adapter.within_deadline(send.r, send.claim, at)
        {
            return Ok(not_run(Category::LeaseOrAnswerEnded));
        }
        let mut files = files;
        let answer = send
            .adapter
            .send(send.r, send.params, send.claim, &mut files);
        // The ledger's time when the send returned, before anything is read again: the time of
        // the provider's acknowledgment or refusal.
        let returned = lock.now().await?;
        // Every reading after the send sees the hand-over just made, with what the provider
        // returned; the journal records the same with the observation. An unsettled send keeps
        // the identifier the provider returned for part of the request, without an
        // acknowledgment.
        let (accepted, unsettled, identifier) = match &answer {
            Ok(Sent::Accepted { correlation }) => (true, false, Some(bounded(correlation.clone()))),
            Ok(Sent::Unsettled { returned }) => (false, true, Some(bounded(returned.clone()))),
            _ => (false, false, None),
        };
        let identifier = identifier.filter(|c| !c.is_empty());
        let recorded = send.r.with_hand_over(
            send.claim,
            HandOver {
                attempt: send.claim.attempt,
                at_ms: at,
                acknowledged_at_ms: accepted.then_some(returned),
                identifier: identifier.clone(),
                refused: Self::refused(&answer).is_some(),
            },
        );
        let send = Dispatch {
            r: &recorded,
            ..send
        };
        let after_send = |now_ms| Moment {
            purpose: Purpose::AfterSend,
            now_ms,
            lease_until_ms: send.claim.lease_until_ms,
        };
        let result = Self::settle(&send, prior, answer, &after_send(returned));
        let mut o = result.observation;
        // The request was handed over at `at`; the step keeps it whatever is read later, with
        // the identifier the provider returned to the send, also when the reading settled it.
        o.handed_over_at_ms = Some(at);
        if result.acknowledged {
            o.acknowledged_at_ms = Some(returned);
            o.returned = identifier;
        } else if unsettled && o.outcome == Outcome::Uncertain {
            o.returned = identifier;
        }
        if let Some(wait) = result.wait_ms {
            // The provider's wait counts from the ledger's time of its refusal.
            o.retry_after_ms = Some(returned.saturating_add(wait));
        }
        if o.outcome == Outcome::Uncertain {
            // Keep what the destination shows after the send for the owner's row.
            let read = if let Some(read) = result.read {
                read
            } else {
                let now = lock.now().await?;
                send.adapter
                    .observe(send.r, send.params, send.claim, &after_send(now))
                    .map(Self::derived)
            };
            let at = lock.now().await?;
            o = Self::held(&read, o, at);
            o.read_before = before_read;
        }
        Ok(o)
    }
    /// A destination reading that settles the claim: the expected bytes for a write, any read
    /// result for a step without a destination. It passes the journal's checks as the adapter
    /// returned it (private references re-keyed, nothing dropped), sets none of the host's own
    /// fields, and gives no reason but one an adapter may give: the host's own categories come
    /// only from the host.
    fn receivable(r: &RoundCapture, o: &Observation, claim: &Claim, write: bool) -> bool {
        o.at_ms.is_none()
            && o.handed_over_at_ms.is_none()
            && o.acknowledged_at_ms.is_none()
            && o.returned.is_none()
            && Self::adapter_reason(o.reason.as_ref())
            && declared(r, o.reason.as_ref())
            && o.check(claim).is_ok()
            && (matches!(o.outcome, Outcome::Applied | Outcome::Correspondence)
                || !write
                    && matches!(
                        o.outcome,
                        Outcome::Read | Outcome::Failed | Outcome::Missing | Outcome::Refused
                    ))
    }
    /// A held write keeps what the destination showed, present, absent or unreadable, with the
    /// ledger's time of the reading.
    fn held(readback: &Result<Readback>, o: Observation, at_ms: u64) -> Observation {
        Self::kept(o, Self::reading(readback, at_ms))
    }
    /// The observation with what one reading found: its state and evidence, and the reading.
    fn kept(mut o: Observation, reading: Reading) -> Observation {
        match &reading {
            Reading::Present {
                digest, evidence, ..
            } => {
                o.state = Some(digest.clone());
                o.evidence = vec![evidence.clone()];
            }
            Reading::Absent { evidence, .. } => o.evidence = vec![evidence.clone()],
            Reading::Unreadable { .. } => (),
        }
        o.reading = Some(reading);
        o
    }
    /// The delivery's successful reading before the send, kept for the row.
    fn read_before(prior: Option<Digest>, proof: &Bytes, at_ms: u64) -> Option<Reading> {
        (proof.byte_len > 0).then(|| Self::found(prior, proof, at_ms))
    }
    /// What a reading before a send found: present, absent, or unreadable when its proof names
    /// no bytes.
    fn found(state: Option<Digest>, proof: &Bytes, at_ms: u64) -> Reading {
        match state {
            _ if proof.byte_len == 0 => Reading::Unreadable { at_ms },
            Some(digest) => Reading::Present {
                digest,
                evidence: proof.clone(),
                at_ms,
            },
            None => Reading::Absent {
                evidence: proof.clone(),
                at_ms,
            },
        }
    }
    /// What a readback found: present, absent, or unreadable when it names no bytes.
    fn reading(readback: &Result<Readback>, at_ms: u64) -> Reading {
        match readback {
            Ok(Readback::Before { state, proof, .. }) => Self::found(state.clone(), proof, at_ms),
            Ok(Readback::Observed(seen)) => seen
                .evidence
                .iter()
                .find(|b| b.byte_len > 0)
                .map_or(Reading::Unreadable { at_ms }, |e| {
                    Self::found(seen.state.clone(), e, at_ms)
                }),
            _ => Reading::Unreadable { at_ms },
        }
    }
    /// Whether the adapter withheld the delivery for a reason the journal would take.
    fn withholding(r: &RoundCapture, read: &Result<Readback>, claim: &Claim) -> bool {
        match read {
            Ok(
                Readback::Before {
                    withheld: Some(reason),
                    ..
                }
                | Readback::Withheld { reason },
            ) => Self::withheld(r, reason, claim).is_some(),
            _ => false,
        }
    }
    /// A delivery the adapter withheld: `not_run` with its reason and, for a write, what the
    /// adapter's reading in the same return found. A withholding without a reading records the
    /// destination as unreadable.
    fn not_sent(claim: &Claim, read: Result<Readback>, write: bool, now: u64) -> Observation {
        let mut o = observation(
            Some(claim.intent.step.clone()),
            claim.fence,
            Outcome::NotRun,
            None,
        );
        let (reason, reading) = match read {
            Ok(Readback::Before {
                state,
                proof,
                withheld: Some(reason),
            }) => (Some(reason), Some(Self::found(state, &proof, now))),
            Ok(Readback::Withheld { reason }) => {
                (Some(reason), Some(Reading::Unreadable { at_ms: now }))
            }
            _ => (None, None),
        };
        if let Some(reading) = reading.filter(|_| write) {
            o = Self::kept(o, reading);
        }
        o.reason = reason;
        o
    }
    /// Whether a reason an adapter gave is in a category an adapter may give; the host's own
    /// categories come only from the host.
    fn adapter_reason(reason: Option<&Reason>) -> bool {
        reason.is_none_or(|x| x.category.adapter_may_give())
    }
    /// A reason an adapter gave for sending nothing, if the journal would take it: a category an
    /// adapter may give, a statement the round declared, a private reference that names bytes.
    fn withheld<'a>(r: &RoundCapture, reason: &'a Reason, claim: &Claim) -> Option<&'a Reason> {
        let mut o = observation(
            Some(claim.intent.step.clone()),
            claim.fence,
            Outcome::NotRun,
            None,
        );
        o.reason = Some(reason.clone());
        (Self::adapter_reason(Some(reason)) && declared(r, Some(reason)) && o.check(claim).is_ok())
            .then_some(reason)
    }
    /// An adapter's private reference under the key the host derives from its digest,
    /// `private/HEX`; everything else stays as the adapter returned it, and nothing is dropped
    /// before the journal's check.
    fn derived(read: Readback) -> Readback {
        let reason = |mut x: Reason| {
            x.private = x.private.map(|b| private_ref(&b));
            x
        };
        match read {
            Readback::Observed(mut o) => {
                o.reason = o.reason.map(reason);
                Readback::Observed(o)
            }
            Readback::Withheld { reason: x } => Readback::Withheld { reason: reason(x) },
            Readback::Before {
                state,
                proof,
                withheld,
            } => Readback::Before {
                state,
                proof,
                withheld: withheld.map(reason),
            },
        }
    }
    /// What the one send returned. A refusal returns the claim only with the provider's own proof
    /// and a wait; anything less may have been admitted and is held as uncertain.
    fn settle(
        dispatch: &Dispatch<'_>,
        prior: Option<Digest>,
        answer: Result<Sent>,
        moment: &Moment,
    ) -> SendResult {
        let (adapter, r, params, claim) = (
            dispatch.adapter,
            dispatch.r,
            dispatch.params,
            dispatch.claim,
        );
        let observation = |outcome, reason| {
            observation(
                Some(claim.intent.step.clone()),
                claim.fence,
                outcome,
                Some(reason),
            )
        };
        let uncertain = || SendResult {
            observation: observation(Outcome::Uncertain, Category::Unreconciled),
            read: None,
            acknowledged: false,
            wait_ms: None,
        };
        if let Some((evidence, wait_ms)) = Self::refused(&answer) {
            let mut o = observation(Outcome::NotApplied, Category::RefusedBeforeAdmission);
            o.state = prior;
            o.evidence.push(evidence.clone());
            return SendResult {
                observation: o,
                read: None,
                acknowledged: false,
                wait_ms: Some(wait_ms),
            };
        }
        match answer {
            Ok(Sent::Accepted { correlation }) => {
                let read = adapter.observe(r, params, claim, moment).map(Self::derived);
                match read {
                    Ok(Readback::Observed(o))
                        if o.outcome == Outcome::Applied
                            && Self::receivable(r, &o, claim, true) =>
                    {
                        SendResult {
                            observation: o,
                            read: None,
                            acknowledged: true,
                            wait_ms: None,
                        }
                    }
                    read => SendResult {
                        observation: Observation {
                            correlation: bounded(correlation),
                            ..uncertain().observation
                        },
                        read: Some(read),
                        acknowledged: true,
                        wait_ms: None,
                    },
                }
            }
            Ok(Sent::Refused { .. } | Sent::Unknown | Sent::Unsettled { .. }) | Err(_) => {
                uncertain()
            }
        }
    }
    /// A refusal the host records as one: the provider's own proof and a positive wait, the wait
    /// as the provider stated it. A refusal without a positive wait is held as uncertain.
    fn refused(answer: &Result<Sent>) -> Option<(&Bytes, u64)> {
        match answer {
            Ok(Sent::Refused { proof: p, wait_ms }) if proof(p) && *wait_ms > 0 => {
                Some((p, *wait_ms))
            }
            _ => None,
        }
    }
    /// Read every unresolved claim; `observe` itself leaves a live lease untouched.
    async fn reconcile(&self, session: &Session, r: &RoundCapture) -> Result<(), Refusal> {
        for c in r
            .steps
            .values()
            .filter(|s| s.unresolved())
            .filter_map(|s| s.claim.as_ref())
        {
            self.observe(session, &r.membership.round, &r.head, c, None)
                .await?;
        }
        Ok(())
    }
    /// The operator resumes a round after restoring the cause of a read that ended `failed` or
    /// `missing`: each such read with an attempt left is claimed and read once more now, in the
    /// same revision. A write is never claimed here.
    async fn read_again(&self, session: &Session, round: &str) -> Result<(), Refusal> {
        let r = self.status(round).await?;
        if r.closure.is_some() {
            return Ok(());
        }
        let now = session
            .state
            .store
            .ledger_now()
            .await
            .map_err(Refusal::provider)?;
        for (id, s) in &r.steps {
            let read = r
                .membership
                .steps
                .get(id)
                .is_some_and(|m| m.target.is_none());
            if read
                && Self::read_ended_unsettled(s)
                && s.attempts < MAX_SENDS
                && let Some(m) = r.membership.steps.get(id)
                && critx_runners::engine::release::eligible(&r, id, m, now)
                && let Some(c) = Box::pin(self.claim(session, round, &r.head, id)).await?
            {
                Box::pin(self.observe(session, round, &r.head, &c, Some(&|| false))).await?;
            }
        }
        Ok(())
    }
    /// Restore the original round, reconcile outstanding claims and wake only its provider instance.
    /// # Errors
    /// An uncertain enqueue or missing history never causes a replacement submission.
    async fn resume(&self, r: &RoundCapture) -> Result<RoundCapture, Refusal> {
        let s = self.session(Permission::Manage)?;
        self.enrollment(r)?;
        original(&s.state, &r.revision.pins)?;
        Self::description(&s.state, r)?;
        let prepared = self.prepare(&s, r).await?;
        self.reconcile(&s, &prepared).await?;
        self.read_again(&s, &r.membership.round).await?;
        // The round as it stands after what this resume did.
        self.status(&r.membership.round).await
    }
    /// # Errors
    /// Refuses unreviewed changes, unresolved sends, unchanged pins and competing successors.
    async fn rebind(
        &self,
        round: &str,
        from: &Digest,
        pins: &[u8],
        change: &[u8],
    ) -> Result<RoundCapture, Refusal> {
        let s = self.session(Permission::Manage)?;
        let r = self.status(round).await?;
        if &r.head != from {
            return Err(Refusal::new(
                Code::StaleHead,
                format!("stale revision; current head is {}", r.head),
            ));
        }
        self.reconcile(&s, &r).await?;
        let mut lock = s.lock(round, from).await?;
        let now = lock.now().await.map_err(Refusal::provider)?;
        let r = lock.capture();
        if !r.failed() || r.steps.values().any(StepCapture::unresolved) {
            return Err(Refusal::new(
                Code::RebindRefused,
                "rebind needs a failed revision and reconciled original writes",
            ));
        }
        let description = Self::description(&s.state, r)?;
        self.verify_writes(r, &description, now)?;
        let pins = retain(&s.state, "pins.json", &pins_bytes(&description, pins)?)?;
        let change = retain(&s.state, "change.json", change)?;
        self.installed
            .resolver()?
            .reviewed_correction(r, &pins, &change)?;
        let r = lock
            .append(Entry::Admission {
                revision: Revision {
                    parent: Some(from.clone()),
                    pins,
                    correction: Some(change),
                },
                membership: None,
            })
            .await
            .map_err(Refusal::provider)?;
        Ok(r)
    }
    /// # Errors
    /// Unsettled members or absent delivery probes never count as completed verification.
    async fn verify(&self, round: &str) -> Result<Value, Refusal> {
        let s = self.session(Permission::Manage)?;
        let current = self.status(round).await?;
        let mut lock = s.lock(round, &current.head).await?;
        let captured = lock.capture().clone();
        let r = &captured;
        // A closed round's verification is a record of what was read then, not a new reading.
        if let Some(Closure::Verified { probes, read_at_ms }) = &r.closure {
            return Ok(
                json!({"round":round,"head":r.head,"verified":true,"probes":probes,"read_at_ms":read_at_ms,"recorded":true}),
            );
        }
        if r.closure.is_some() || !r.complete() {
            return Err(Refusal::new(
                Code::ObligationsOutstanding,
                format!(
                    "round {round} is retired or has outstanding obligations; inspect train status {round}"
                ),
            ));
        }
        let description = Self::description(&s.state, r)?;
        let probes =
            self.installed
                .resolver()?
                .verify(r, &description)
                .map_err(|_private_detail| {
                    Refusal::new(
                        Code::VerificationFailed,
                        "declared destination probe failed; inspect the original destination",
                    )
                })?;
        let now = lock.now().await.map_err(Refusal::provider)?;
        self.verify_writes(r, &description, now)?;
        if !r.membership.probes.iter().eq(probes.keys()) {
            return Err(Refusal::new(
                Code::VerificationFailed,
                "supply evidence for all and only the declared probes",
            ));
        }
        // What was read when this ran; a later state of the destination is not covered.
        let read_at_ms = lock.now().await.map_err(Refusal::provider)?;
        let result = json!({"round":round,"head":r.head,"verified":true,"probes":probes,"read_at_ms":read_at_ms,"recorded":false});
        lock.append(Entry::Closed {
            closure: Closure::Verified { probes, read_at_ms },
        })
        .await
        .map_err(Refusal::provider)?;
        Ok(result)
    }
    /// Read every settled write's destination again. A write that a later settled write of the
    /// round was conditioned on (the later write's frozen precondition is this write's intended
    /// state, at the same service: a site opened after its deployment) is read through that later
    /// write, whose intended state covers it; its own intended state is no longer what the
    /// destination is meant to show. `now` is the ledger's time.
    fn verify_writes(
        &self,
        r: &RoundCapture,
        description: &ReleaseDescription,
        now: u64,
    ) -> Result<(), Refusal> {
        let settled: Vec<(&String, &Claim)> = r
            .membership
            .steps
            .iter()
            .filter(|(_, m)| m.target.is_some())
            .filter_map(|(id, _)| {
                let s = r.steps.get(id)?;
                s.observed
                    .as_ref()
                    .filter(|o| o.outcome.satisfies())
                    .and(s.claim.as_ref())
                    .map(|c| (id, c))
            })
            .collect();
        let superseded = |id: &String, c: &Claim| {
            if let Some(upload) = c.intent.target.as_ref().filter(|_| {
                r.membership
                    .steps
                    .get(id)
                    .is_some_and(|m| m.kind == "transfer.upload")
            }) {
                // The original upload observation remains in the journal. Only its own
                // settled cleanup replaces the live read with absence at the retained ID.
                return settled.iter().any(|(other, deletion)| {
                    r.membership
                        .steps
                        .get(*other)
                        .is_some_and(|m| m.kind == "transfer.delete")
                        && deletion.intent.target.as_ref().is_some_and(|t| {
                            t.service == upload.service
                                && upload
                                    .coordinate
                                    .rsplit_once('/')
                                    .is_some_and(|(tag, _)| tag == t.coordinate)
                        })
                });
            }
            settled.iter().any(|(other, later)| {
                *other != id
                    && later.intent.before.as_ref() == Some(&c.intent.after)
                    && later.intent.target.as_ref().map(|t| &t.service)
                        == c.intent.target.as_ref().map(|t| &t.service)
            })
        };
        for (id, m) in r.membership.steps.iter().filter(|(id, m)| {
            m.target.is_some() && settled.iter().any(|(s, c)| s == id && !superseded(s, c))
        }) {
            let c = r
                .steps
                .get(id)
                .and_then(|s| s.claim.as_ref())
                .ok_or_else(|| {
                    Refusal::new(
                        Code::HistoryConflict,
                        format!("missing original claim for {id}"),
                    )
                })?;
            let moment = Moment {
                purpose: Purpose::Verification,
                now_ms: now,
                lease_until_ms: c.lease_until_ms,
            };
            let read = self
                .adapter(r, &m.kind)?
                .observe(r, &params(description, id)?, c, &moment)
                .map_err(|_private_detail| {
                    Refusal::new(
                        Code::DestinationUnavailable,
                        format!(
                            "destination readback unavailable for {id}; restore access to its provider and retry"
                        ),
                    )
                })?;
            if !matches!(read,Readback::Observed(o) if matches!(o.outcome, Outcome::Applied | Outcome::Correspondence) && o.check(c).is_ok())
            {
                return Err(Refusal::new(
                    Code::VerificationFailed,
                    format!("readback does not verify destination of {id}"),
                ));
            }
        }
        Ok(())
    }
    fn retry_delay(r: &RoundCapture, now: u64) -> Option<u64> {
        r.steps
            .values()
            .filter(|s| s.claim.is_some() && s.attempts < MAX_SENDS)
            .filter_map(|s| s.wait_until_ms)
            .filter(|t| *t > now)
            .min()
            .map(|t| t - now)
    }
}
// Provider history carries a disposition, never an adapter's private transport diagnostic.
fn denied(_: Refusal) -> critx_duroxide::Error {
    critx_duroxide::Error::Denied
}
fn unknown(_: Refusal) -> critx_duroxide::Error {
    critx_duroxide::Error::Unknown
}
impl critx_duroxide::round::NativeActivities for TrainHost {
    fn ready<'a>(
        &'a self,
        round: &'a str,
        genesis: &'a Digest,
    ) -> NativeFuture<'a, critx_duroxide::round::Ready> {
        Box::pin(async move {
            let r = self
                .status(round)
                .await
                .map_err(|_diagnostic| critx_duroxide::Error::Storage)?;
            if &r.genesis != genesis {
                return Err(critx_duroxide::Error::Conflict);
            }
            // Schedule by the ledger's clock, the one claims are decided by.
            let now = self
                .state()
                .map_err(|_diagnostic| critx_duroxide::Error::Storage)?
                .store
                .ledger_now()
                .await?;
            Ok(critx_duroxide::round::Ready {
                members: self.ready(&r, now),
                retry_ms: Self::retry_delay(&r, now),
            })
        })
    }
    fn deliver<'a>(
        &'a self,
        round: &'a str,
        genesis: &'a Digest,
        member: &'a str,
        runtime: &'a duroxide::ActivityContext,
    ) -> NativeFuture<'a, ()> {
        Box::pin(async move {
            let (head, id) = member
                .split_once('/')
                .ok_or(critx_duroxide::Error::Conflict)?;
            let r = self
                .status(round)
                .await
                .map_err(|_diagnostic| critx_duroxide::Error::Storage)?;
            if &r.genesis != genesis || r.head.as_str() != head {
                return Err(critx_duroxide::Error::Conflict);
            }
            let s = self.session(Permission::Manage).map_err(denied)?;
            if let Some(c) = self.claim(&s, round, &r.head, id).await.map_err(denied)? {
                self.observe(&s, round, &r.head, &c, Some(&|| runtime.is_cancelled()))
                    .await
                    .map_err(unknown)?;
            }
            Ok(())
        })
    }
}
