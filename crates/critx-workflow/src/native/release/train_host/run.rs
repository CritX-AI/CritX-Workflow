use super::{Closure, Entry, Installed, Outcome, RoundCapture, TrainHost};
use crate::native::release::{
    OperatorOptions, ReleaseHost,
    command::{MAX_WAIT_SECONDS, RoundCommand},
};
use critx_duroxide::round::{RoundObservation, Wake};
use critx_state::ledger::Permission;
use critx_wire::Digest;
use serde::Serialize;
use serde_json::{Value, json};
use std::{collections::BTreeMap, io::Read, path::Path, time::Duration};
use tokio::time::Instant;

/// The class of a refusal. A caller branches on the code; the message says what to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Code {
    /// The operator's input: a name, file, digest, binding set or description.
    InvalidInput,
    /// The enrollment, its governance or its private state cannot act.
    EnrollmentUnavailable,
    /// The durable provider cannot confirm a journal transition.
    ProviderUnavailable,
    PermissionDenied,
    CommitUnknown,
    HistoryConflict,
    RoundMissing,
    CoordinateReserved,
    /// A resolver, authority or adapter the round needs is not installed.
    MissingAttachment,
    /// Retained bytes, a checkout or a sealed file must be restored before continuing.
    RestoreRequired,
    /// A destination's provider could not be read.
    DestinationUnavailable,
    /// A dispatch check failed before sending; nothing was sent.
    DispatchWithheld,
    /// The journal refused an owner's answer; nothing was recorded.
    AnswerRefused,
    PreparationUnavailable,
    PreparationRefused,
    WorkerBusy,
    WorkBusy,
    ProviderHistoryPending,
    StaleHead,
    RebindRefused,
    CorrectionUnreviewed,
    ClaimUnresolved,
    RoundClosed,
    VerificationFailed,
    ObligationsOutstanding,
}
impl Code {
    /// False for a code that stays inside the host: it becomes a recorded disposition, never a
    /// command's or the recorder's result.
    #[must_use]
    pub fn reaches_caller(self) -> bool {
        self != Self::DispatchWithheld
    }
}
#[derive(Debug, thiserror::Error)]
#[error("{message}")]
pub struct Refusal {
    pub code: Code,
    message: String,
}
impl Refusal {
    pub(crate) fn new(code: Code, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
    pub(crate) fn unreviewed(reason: &str) -> Self {
        Self::new(
            Code::CorrectionUnreviewed,
            format!("Supply the reviewed change and its matching pins: {reason}"),
        )
    }
    /// A transition the round's journal refused, for a ledger outside this crate (a test
    /// composition's in-memory journal).
    #[must_use]
    pub fn refused_transition(message: impl Into<String>) -> Self {
        Self::new(Code::HistoryConflict, message)
    }
    pub(super) fn provider(error: impl Into<critx_duroxide::Error>) -> Self {
        use critx_duroxide::Error;
        match error.into() {
            Error::Occupied(owner) => Self::new(
                Code::CoordinateReserved,
                format!("coordinate reserved by round {owner}; inspect that round"),
            ),
            Error::VersionReserved { owner, reason } => Self::new(
                Code::CoordinateReserved,
                format!("version reserved by round {owner}. {reason}"),
            ),
            Error::Denied
            | Error::State(critx_state::Error::Denied | critx_state::Error::StaleAuthorization) => {
                Self::new(
                    Code::PermissionDenied,
                    "reopen with the enrolled release writer and its current permission",
                )
            }
            Error::Unknown => Self::new(
                Code::CommitUnknown,
                "commit not confirmed; run train status on the original round ID before another operation",
            ),
            Error::State(critx_state::Error::StaleHead) => Self::new(
                Code::StaleHead,
                "stale revision; inspect the current round head",
            ),
            Error::Conflict | Error::State(critx_state::Error::RequestConflict) => Self::new(
                Code::HistoryConflict,
                "journal or head changed; inspect the original round",
            ),
            // The provider's own refusals of operator bindings.
            Error::Invalid(message) => Self::new(Code::InvalidInput, message),
            // The journal refused a transition the host built: the round changed under it.
            Error::State(critx_state::Error::Invalid(message)) => Self::new(
                Code::HistoryConflict,
                format!("{message}; inspect the round with train status"),
            ),
            Error::Replay => Self::new(
                Code::HistoryConflict,
                "the round's journal does not replay under this build; restore the original history and the executable that wrote it",
            ),
            Error::Restore(message) => Self::new(Code::RestoreRequired, message),
            Error::Busy => Self::new(
                Code::WorkerBusy,
                "Another writer holds the SQLite history lock. Retry after it finishes.",
            ),
            Error::RoundMissing => Self::new(
                Code::RoundMissing,
                "round not found in the enrolled history; check the round name and enrollment",
            ),
            _ => Self::new(
                Code::ProviderUnavailable,
                "cannot confirm the journal transition; inspect the original enrollment and round",
            ),
        }
    }
    fn pending_for(round: &str, session: &super::Session) -> Self {
        let id = Digest::from_bytes(round.as_bytes());
        Self::new(
            Code::ProviderHistoryPending,
            format!(
                "original instance train-{id} not confirmed in {} history {}; inspect its orchestrator_queue, instances, history and backups. If queued, attach a worker with train resume. If previously observed, restore that history. Only if the original enqueue provably never arrived and cannot still arrive, retire this round and start a new round ID. If unclear, keep it held; never enqueue a replacement",
                session.state.store.identity().namespace,
                session.state.enrollment.history
            ),
        )
    }
}
impl Refusal {
    /// Refusals of an owner's answer. A recorder whose append did not commit asks the owner
    /// again; it never resends the old record, which the journal refuses as not later.
    pub(super) fn answer(error: critx_duroxide::Error) -> Self {
        use critx_duroxide::Error;
        use critx_state::Error as Journal;
        match error {
            Error::State(Journal::Invalid(message)) => Self::new(
                Code::AnswerRefused,
                format!("{message}; nothing was recorded"),
            ),
            Error::State(Journal::RequestConflict) => Self::new(
                Code::AnswerRefused,
                "this answer's identifier is already in the journal; look the record up by the digest of its exact text: if it is not found, the identifier names other text, so ask the owner again under a new identifier",
            ),
            Error::State(Journal::Refusal(_) | Journal::Wire(_) | Journal::Protocol(_)) => {
                Self::new(
                    Code::AnswerRefused,
                    "supply the exact text of one valid critx.release-authorization/2 record; nothing was recorded",
                )
            }
            other => Self::provider(other),
        }
    }
}
#[derive(Debug)]
pub struct Response {
    pub document: Value,
    pub refusal: Option<Refusal>,
}
impl Response {
    fn new(command: &RoundCommand, result: Result<Value, Refusal>) -> Self {
        let name = command.name();
        match result {
            Ok(value) => Self {
                document: json!({"ok":true,"command":name,"result":value}),
                refusal: None,
            },
            Err(e) => {
                let mut fields = serde_json::Map::from_iter([
                    ("ok".into(), false.into()),
                    ("command".into(), name.into()),
                    (
                        "error".into(),
                        json!({"code":e.code,"where":command.round(),"message":e.message,"next":{"action":"needs_operator","detail":e.message}}),
                    ),
                ]);
                if e.code == Code::ProviderHistoryPending {
                    fields.insert("provider_history".into(), "pending".into());
                }
                Self {
                    document: fields.into(),
                    refusal: Some(e),
                }
            }
        }
    }
    #[must_use]
    pub fn exit_code(&self) -> i32 {
        match &self.refusal {
            None => 0,
            Some(e) if e.code == Code::ProviderHistoryPending => 3,
            Some(_) => 2,
        }
    }
}
#[test]
fn pending_history_survives_failed_delivery() -> std::io::Result<()> {
    use crate::terminal::operator_output;
    let command = RoundCommand::Resume {
        round: "held".into(),
        wait_seconds: 0,
    };
    let response = Response::new(
        &command,
        Err(Refusal::new(
            Code::ProviderHistoryPending,
            "hold this round",
        )),
    );
    let deliver = |out: &mut dyn std::io::Write| {
        operator_output(
            out,
            "critx-workflow-release",
            &response.document,
            u8::try_from(response.exit_code()).unwrap_or(2),
        )
    };
    let mut saved = tempfile::tempfile()?;
    assert_eq!(deliver(&mut saved), 3);
    let (reader, mut writer) = std::io::pipe()?;
    drop(reader);
    assert_eq!(deliver(&mut writer), 1);
    let mut recovered = Vec::new();
    assert_eq!(deliver(&mut recovered), 3);
    std::io::Seek::rewind(&mut saved)?;
    let mut original = Vec::new();
    saved.read_to_end(&mut original)?;
    assert_eq!(original, recovered);
    let record: Value = serde_json::from_slice(&recovered)?;
    assert_eq!(record.get("provider_history"), Some(&json!("pending")));
    assert_eq!(record.pointer("/error/where"), Some(&json!("held")));
    Ok(())
}

fn input(path: &Path) -> Result<Vec<u8>, Refusal> {
    let bad = || {
        Refusal::new(
            Code::InvalidInput,
            format!(
                "{}: supply a readable regular file of at most {} bytes",
                path.display(),
                super::MAX_INPUT
            ),
        )
    };
    let meta = path.symlink_metadata().map_err(|_stat_error| bad())?;
    if !meta.is_file() || meta.len() > super::MAX_INPUT as u64 {
        return Err(bad());
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .map_err(|_open_error| bad())?
        .take(super::MAX_INPUT as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_read_error| bad())?;
    if bytes.len() > super::MAX_INPUT {
        return Err(bad());
    }
    Ok(bytes)
}
fn view(r: &RoundCapture, history: &str) -> Value {
    #[derive(Serialize)]
    struct Progress<'a> {
        #[serde(flatten)]
        capture: &'a RoundCapture,
        provider_history: &'a str,
    }
    json!(Progress {
        capture: r,
        provider_history: history
    })
}
pub(super) fn status_document(observation: &RoundObservation) -> Value {
    let r = &observation.capture;
    let mut status = json!(r);
    if let Some(fields) = status.as_object_mut() {
        fields.insert("version_disposition".into(), json!(r.version_disposition()));
        fields.insert("lineage".into(), json!(r.lineage()));
        fields.insert("instance".into(), json!(observation.instance));
        fields.insert("enqueue_fenced".into(), json!(observation.enqueue_fenced));
        fields.insert("orchestration".into(), json!(observation.orchestration));
    }
    status
}
impl TrainHost {
    /// Execute a train command and return its result document. Only source composition installs activities.
    pub async fn execute(options: Option<OperatorOptions>, command: &RoundCommand) -> Response {
        // Composition opens work and adapter stores and may create staging directories.
        // An observer needs only the enrolled history, even if those stores are offline.
        if matches!(
            command,
            RoundCommand::Status { .. } | RoundCommand::Handoff { .. }
        ) {
            return Box::pin(Self::execute_with(options, command, Installed::bare())).await;
        }
        let installed = match options.as_ref().map(Installed::composition).transpose() {
            Ok(installed) => installed.unwrap_or_else(Installed::bare),
            Err(message) if message == crate::lifecycle::store::BUSY => {
                return Response::new(command, Err(Refusal::new(Code::WorkBusy, message)));
            }
            Err(message) => {
                return Response::new(
                    command,
                    Err(Refusal::new(
                        Code::InvalidInput,
                        format!("the operator's environment of the release adapters: {message}"),
                    )),
                );
            }
        };
        Box::pin(Self::execute_with(options, command, installed)).await
    }
    pub(in crate::native::release) async fn execute_with(
        options: Option<OperatorOptions>,
        command: &RoundCommand,
        installed: Installed,
    ) -> Response {
        let result = Box::pin(async {
            let options = options.ok_or_else(|| Refusal::new(Code::EnrollmentUnavailable,"select the original enrollment with --state-dir and --database-url-file, or CRITX_RELEASE_STATE_DIR and CRITX_RELEASE_DATABASE_URL_FILE"))?;
            let mut host = ReleaseHost::open_with_train(&options,installed).await.map_err(|e| Self::open_refusal(e, &options))?;
            let result = Box::pin(Self::run(&mut host,command,&options.credential_file)).await;
            host.shutdown().await.map_err(|_shutdown_error| Refusal::new(Code::ProviderUnavailable,"worker shutdown unconfirmed; inspect its original history"))?;
            result
        }).await;
        Response::new(command, result)
    }
    async fn observe_round(&self, round: &str, out: Option<&Path>) -> Result<Value, Refusal> {
        super::valid_name(round)?;
        let session = self.session(Permission::Observe)?;
        let observation = session
            .state
            .store
            .observe_round(round, session.access(), out.is_some())
            .await
            .map_err(|e| session.read_refusal(round, e.into()))?;
        match out {
            Some(path) => super::handoff::export(&session.state, &observation, path),
            None => Ok(status_document(&observation)),
        }
    }
    async fn run(
        host: &mut ReleaseHost,
        command: &RoundCommand,
        credential: &Path,
    ) -> Result<Value, Refusal> {
        let train = host.train();
        let round = command.round();
        let wait = match command {
            RoundCommand::Start { wait_seconds, .. }
            | RoundCommand::Resume { wait_seconds, .. } => *wait_seconds,
            _ => 10,
        };
        if wait > MAX_WAIT_SECONDS {
            return Err(super::operator(format!(
                "--wait-seconds must be between 0 and {MAX_WAIT_SECONDS}"
            )));
        }
        let mut attached = None;
        let r = match command {
            RoundCommand::Start {
                description,
                pins,
                bindings,
                follows,
                ..
            } => {
                let r = train
                    .start(
                        round,
                        &input(description)?,
                        &input(pins)?,
                        bindings,
                        follows.as_deref(),
                    )
                    .await?;
                // The round is admitted: a dashboard that cannot be attached does not undo that.
                attached = Some(
                    train
                        .attach_view(round, credential)
                        .map_or_else(|e| json!({"not_attached": e}), |p| json!({"attachment": p})),
                );
                r
            }
            RoundCommand::Rebind {
                from, pins, change, ..
            } => {
                train
                    .rebind(
                        round,
                        &Digest::parse(from).map_err(|_invalid_digest| {
                            super::operator("supply the exact current revision digest")
                        })?,
                        &input(pins)?,
                        &input(change)?,
                    )
                    .await?
            }
            RoundCommand::Status { .. } => return train.observe_round(round, None).await,
            RoundCommand::Handoff { out, .. } => {
                return train.observe_round(round, Some(out)).await;
            }
            RoundCommand::Verify { .. } => return train.verify(round).await,
            RoundCommand::Retire { .. } => return train.retire(round).await,
            RoundCommand::Resume { .. } => train.status(round).await?,
        };
        if r.closure.is_some() {
            return Ok(json!(r));
        }
        let r = Box::pin(train.resume(&r)).await?;
        if r.preparation
            .as_ref()
            .is_some_and(|p| p.outcome == Outcome::Refused)
        {
            return Err(Refusal::new(
                Code::PreparationRefused,
                "preparation refused; review a correction and rebind with new pins",
            ));
        }
        if wait != 0 {
            host.start().await.map_err(|e| {
                if matches!(e, crate::native::Error::Conflict) {
                    Refusal::new(
                        Code::WorkerBusy,
                        format!(
                            "worker held by {}; use train status or resume after it finishes",
                            host.worker_holder()
                        ),
                    )
                } else {
                    Refusal::new(
                        Code::ProviderUnavailable,
                        "worker unavailable; check the original enrollment",
                    )
                }
            })?;
        }
        let mut result = Box::pin(host.train().attached(r, wait)).await?;
        if let (Some(dashboard), Some(fields)) = (attached, result.as_object_mut()) {
            fields.insert("dashboard".into(), dashboard);
        }
        Ok(result)
    }
    /// A refusal to open the enrolled history: the database, the history or the enrollment.
    pub(super) fn open_refusal(e: crate::native::Error, options: &OperatorOptions) -> Refusal {
        match e {
            crate::native::Error::Conflict => {
                Refusal::new(Code::HistoryConflict, ReleaseHost::restore_hint(options))
            }
            crate::native::Error::Restore(message) => Refusal::new(Code::RestoreRequired, message),
            crate::native::Error::WorkerBusy => Refusal::provider(critx_duroxide::Error::Busy),
            crate::native::Error::Unresolved => Refusal::new(
                Code::ProviderUnavailable,
                "Cannot open the enrolled history. Check access to the database selected by --database-url-file.",
            ),
            other => Refusal::new(
                Code::EnrollmentUnavailable,
                format!("{other}; check the enrolled binary, private state and credential file"),
            ),
        }
    }
    pub(super) async fn retire(&self, round: &str) -> Result<Value, Refusal> {
        let s = self.session(Permission::Manage)?;
        let r = self.status(round).await?;
        let lock = s.lock(round, &r.head).await?;
        // A claim without any observation may still be sending; reconciliation reads it after its
        // lease. A held write may be retired: its version stays reserved.
        if lock
            .capture()
            .steps
            .values()
            .any(|s| s.claim.is_some() && s.observed.is_none())
        {
            return Err(Refusal::new(
                Code::ClaimUnresolved,
                format!(
                    "retirement refused while a send may be in progress; {}",
                    lock.capture().version_disposition().reason
                ),
            ));
        }
        if lock.capture().closure.is_some() {
            return Err(Refusal::new(
                Code::RoundClosed,
                "round already closed; inspect train status",
            ));
        }
        let r = lock
            .append(Entry::Closed {
                closure: Closure::Retired,
            })
            .await
            .map_err(Refusal::provider)?;
        // Retirement is a statement about this moment: every write of which a request was handed
        // over and never seen to arrive or be refused may still see it arrive, whatever the step
        // shows now. Each is named with what that arrival does.
        let may_still_arrive: BTreeMap<&String, String> = r
            .steps
            .iter()
            .filter(|(_, s)| !s.in_flight.is_empty())
            .map(|(id, _)| {
                let arrival = r
                    .membership
                    .steps
                    .get(id)
                    .and_then(|m| r.membership.registrations.get(&m.kind))
                    .map_or_else(String::new, |k| k.late_arrival.clone());
                (id, arrival)
            })
            .collect();
        let mut result = json!(r);
        if let Some(fields) = result.as_object_mut() {
            fields.insert("may_still_arrive".into(), json!(may_still_arrive));
            fields.insert("version_disposition".into(), json!(r.version_disposition()));
            fields.insert("destinations_released".into(), true.into());
        }
        Ok(result)
    }
    async fn attached(&self, mut r: RoundCapture, seconds: u64) -> Result<Value, Refusal> {
        let s = self.session(Permission::Manage)?;
        let deadline = Instant::now() + Duration::from_secs(seconds);
        let round = r.membership.round.clone();
        let genesis = r.genesis.clone();
        let wake = || async {
            s.state
                .store
                .wake_round(&round, &genesis, s.access())
                .await
                .map_err(|e| {
                    let e = critx_duroxide::Error::from(e);
                    if matches!(e, critx_duroxide::Error::Unknown) {
                        Refusal::pending_for(&round, &s)
                    } else {
                        Refusal::provider(e)
                    }
                })
        };
        let mut history = wake().await?;
        let mut answer = r.answer_sequence;
        loop {
            let end = Instant::now() >= deadline;
            if history == Wake::Pending && end {
                return Err(Refusal::pending_for(&round, &s));
            }
            if history != Wake::Pending && (r.complete() || r.closure.is_some() || end) {
                return Ok(view(
                    &r,
                    if history == Wake::Submitted {
                        "submitted"
                    } else {
                        "visible"
                    },
                ));
            }
            tokio::time::sleep_until(deadline.min(Instant::now() + Duration::from_millis(200)))
                .await;
            r = self.status(&round).await?;
            if history == Wake::Pending || r.answer_sequence != answer {
                history = wake().await?;
                answer = r.answer_sequence;
            }
        }
    }
}
