//! Local review application. The caller chooses the work root, actor, and originals; HTTP cannot change them.
#[cfg(feature = "mutate")]
use crate::mutate;
use crate::{
    Snapshot,
    store::{self, Store},
    templates,
};
#[cfg(feature = "acp")]
use crate::{acp, presets};
#[cfg(feature = "acp")]
use critx_protocol::review::AgentRun;
use critx_protocol::review::{
    Action, Actor, ActorKind, Anchor, ArtifactSet, Bytes, Comment, CommentTarget, Disposition,
    Edit, Evidence, FORMAT, Judgement, Key, LOCATION_BUDGET, Limits, Location, Origin, Proposal,
    RecordRef, Remark, Replacement, Requirements, Resolution, Review, SessionProvenance, Severity,
    Sha256Hex, Span, Subject, Suggestion, Target, Unit, Verdict, Waiver, WaiverClass,
    canonical_bytes, check, closed_remarks, decode, derive_requirements, locate,
};
pub use regen_core::Error as StudioError;
pub type Result<T, E = StudioError> = std::result::Result<T, E>;
#[cfg(feature = "acp")]
pub use crate::presets::McpServerSpec;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    net::SocketAddr,
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard},
};
mod actions;
mod argument;
pub use argument::{Argument, ArgumentView};
#[cfg(feature = "mutate")]
pub use argument::{ArgumentEdit, ArgumentEditor};
mod cache;
mod diagram;
mod documents;
mod draft;
mod file;
mod http;
pub use file::{SavedSubject, SourceFile};
mod placement;
mod rebase;
use rebase::rebase;
mod sink;
mod source;
mod structured;
use draft::Draft;
use placement::Originals;
pub use sink::{LocalAct, PublishedRoutes, SaveSink, waiver_run};
pub use structured::CaseReader;

#[derive(Debug)]
pub struct Options {
    /// The coordinating directory's `.critx/work`, not a subject checkout to edit.
    pub work_root: PathBuf,
    /// Optional digest-matched relationships from a host-loaded repository graph snapshot.
    pub neighbors: BTreeMap<Key, Vec<(String, String)>>,
    pub actor: Actor,
    pub imports: Vec<Import>,
    /// Caller-selected writable files, bound to the contents the host read. Save never writes them.
    pub files: BTreeMap<Key, SourceFile>,
    /// Optional host checker for a single assurance-case draft, never selected by HTTP.
    pub argument: Option<Arc<dyn Argument>>,
    pub reader: Option<Arc<dyn CaseReader>>,
    pub theme: crate::artifact_style::ArtifactTheme,
    pub sink: Option<Arc<dyn SaveSink>>,
    pub waivers: bool,
    /// Reconcile the selected file set and baseline on each package launch.
    pub package: bool,
    pub bind: SocketAddr,
    #[cfg(feature = "acp")]
    pub agents: presets::Config,
    #[cfg(feature = "acp")]
    pub mcp_servers: Vec<McpServerSpec>,
    #[cfg(feature = "acp")]
    pub agent_timeout: std::time::Duration,
}
impl Options {
    pub fn local(work_root: PathBuf, actor: Actor) -> Result<Self> {
        Ok(Self {
            work_root,
            neighbors: BTreeMap::new(),
            imports: Vec::new(),
            files: BTreeMap::new(),
            argument: None,
            reader: None,
            theme: crate::artifact_style::ArtifactTheme::default(),
            sink: None,
            waivers: false,
            package: false,
            actor,
            bind: ([127, 0, 0, 1], 0).into(),
            #[cfg(feature = "acp")]
            agents: presets::Config::load(None, None)?,
            #[cfg(feature = "acp")]
            mcp_servers: Vec::new(),
            #[cfg(feature = "acp")]
            agent_timeout: std::time::Duration::from_secs(90),
        })
    }
}
#[derive(Debug)]
pub enum Import {
    Remarks {
        actors: Vec<Actor>,
        origins: Vec<Origin>,
        remarks: Vec<Remark>,
        originals: BTreeMap<Key, Vec<u8>>,
    },
    SubjectVersion {
        document: Key,
        bytes: Vec<u8>,
    },
}
#[derive(Debug, Clone, serde::Serialize)]
pub struct Saved {
    pub path: PathBuf,
    pub revision: u64,
    pub changed_subjects: Vec<Key>,
    pub subjects: Vec<SavedSubject>,
}
fn invalid(s: impl Into<String>) -> StudioError {
    StudioError::invalid("review_action", s)
}
fn error(e: impl std::fmt::Display) -> StudioError {
    invalid(e.to_string())
}
fn conflict(s: impl Into<String>) -> StudioError {
    StudioError::invalid("review_revision", s)
}
struct Session {
    index: std::cell::RefCell<documents::Index>,
    store: Store,
    _writer: std::fs::File,
    criteria: Vec<String>,
    neighbors: BTreeMap<Key, structured::Neighbors>,
    work: PathBuf,
    saves: Vec<Saved>,
    files: BTreeMap<Key, SourceFile>,
    argument: Option<Arc<dyn Argument>>,
    reader: Option<Arc<dyn CaseReader>>,
    #[cfg(feature = "mutate")]
    preview: Option<argument::Pending>,
    last_written: BTreeMap<Key, (Sha256Hex, u64)>,
    sink: Option<Arc<dyn SaveSink>>,
    waivers: bool,
    outside: Vec<Key>,
    performed: std::collections::BTreeSet<Sha256Hex>,
    actor: Actor,
}
pub struct App {
    session: Mutex<Session>,
    theme: crate::artifact_style::ArtifactTheme,
    routes: PublishedRoutes,
    #[cfg(feature = "acp")]
    agent_turn: Mutex<()>,
    #[cfg(feature = "acp")]
    cancelled: std::sync::atomic::AtomicBool,
    #[cfg(feature = "acp")]
    agents: presets::Config,
    #[cfg(feature = "acp")]
    agent_timeout: std::time::Duration,
}
impl std::fmt::Debug for App {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("App").finish_non_exhaustive()
    }
}
impl App {
    pub fn state(&self) -> Result<Value> {
        self.view(&*self.lock()?, None)
    }
    pub fn action(&self, request: Value) -> Result<Value> {
        self.apply(actions::Request::decode(request).map_err(error)?)
    }
    fn lock(&self) -> Result<MutexGuard<'_, Session>> {
        self.session
            .lock()
            .map_err(|_| invalid("Restart the studio to recover the session"))
    }
    pub fn open(
        mut options: Options,
        mut review: Review,
        mut originals: BTreeMap<Key, Vec<u8>>,
    ) -> Result<Self> {
        #[cfg(feature = "acp")]
        {
            let mut seen = std::collections::BTreeSet::new();
            for server in &options.mcp_servers {
                if !matches!(
                    server.name.as_str(),
                    "critx-workflow" | "critx-cert" | "regen"
                ) || !std::path::Path::new(&server.command).is_absolute()
                    || !seen.insert(server.name.as_str())
                {
                    return Err(invalid("Invalid or duplicate host MCP server."));
                }
            }
            options.agents.servers = options.mcp_servers;
        }
        refuse_session(&review.origins)?;
        // Historical criteria keep carried remarks valid, not current review obligations.
        let criteria = review.scope.criteria.clone();
        let neighbors = review
            .subjects
            .iter()
            .filter_map(|sub| {
                let links = options.neighbors.remove(&sub.path)?;
                Some((
                    sub.path.clone(),
                    structured::Neighbors {
                        sha256: sub.original.sha256.clone(),
                        links,
                    },
                ))
            })
            .collect();
        let root = &options.work_root;
        let mut base = review.revision;
        let mut dir = root
            .join(store::component(&review.work_id).map_err(error)?)
            .join("sessions");
        if let Some(plan) = &review.scope.plan {
            dir = dir.join(plan.sha256.as_str());
        }
        store::component(&review.id).map_err(error)?;
        let mut identity_notice = String::new();
        let journaled = options.sink.as_ref().is_some_and(|host| host.journaled());
        if journaled {
            (dir, identity_notice) = cache::person_directory(dir, &review.id, &options.actor)?;
        }
        review.revision = base
            .checked_add(1)
            .ok_or_else(|| invalid("No next revision"))?;
        // Inputs are an identity comparison here; only the working record is admitted to history.
        let input =
            critx_wire::sha256_hex(&critx_wire::canonical_json_bytes(&review).map_err(error)?);
        let mut recovered = BTreeMap::new();
        let mut refresh = None;
        let published = sink::predecessor(options.sink.as_deref(), root, &review, None)?;
        let routes = match (&options.sink, &published) {
            (Some(host), Some(saved)) if saved.scope.plan == review.scope.plan => {
                host.published_routes(saved)?
            }
            _ => PublishedRoutes::default(),
        };
        if let Some(saved) = &published
            && saved.scope.plan != review.scope.plan
        {
            crate::carry_remarks(&mut review, saved);
            originals.extend(store::saved_originals(root, saved).map_err(error)?);
            base = saved.revision;
            review.revision = base
                .checked_add(1)
                .ok_or_else(|| invalid("No next revision"))?;
        }
        if base == 0
            && !dir.join(format!("{}.sqlite3", review.id)).exists()
            && let Some(saved) = published.as_ref()
            && saved.scope.plan == review.scope.plan
        {
            let data = store::saved_originals(root, saved).map_err(error)?;
            let set = ArtifactSet::new(
                &data
                    .iter()
                    .map(|(key, b)| critx_wire::SealedArtifact {
                        key: key.as_str(),
                        bytes: b,
                    })
                    .collect::<Vec<_>>(),
                Limits::default().artifacts,
            )
            .map_err(error)?;
            let witnessed = check(saved, &set, &Requirements::default()).map_err(error)?;
            // Without SQLite, recognise only witnessed versions on the contiguous chain ending at this save.
            for subject in &saved.subjects {
                if let Some(file) = options.files.get(&subject.path) {
                    let disk = critx_wire::sha256_hex(&file.read()?);
                    let mut cursor = &subject.original;
                    for edit in saved
                        .edits
                        .iter()
                        .rev()
                        .filter(|e| e.document == subject.path)
                    {
                        if &edit.after != cursor
                            || !witnessed.checked_edits.contains(edit.id.as_str())
                        {
                            break;
                        }
                        if edit.after.sha256 == disk || edit.before.sha256 == disk {
                            recovered.insert(subject.path.clone(), (disk, 0));
                            break;
                        }
                        cursor = &edit.before;
                    }
                }
            }
            base = saved.revision;
            if options.package && documents::selection_changed(&review, saved) {
                refresh = Some((review, originals));
            }
            review = saved.clone();
            review.revision = base
                .checked_add(1)
                .ok_or_else(|| invalid("No next revision"))?;
            originals = data;
        }
        if options.actor.kind != ActorKind::Person || options.actor.user.trim().is_empty() {
            return Err(invalid("A named reviewing person is required"));
        }
        std::fs::create_dir_all(&dir).map_err(error)?;
        // Only one studio moves this cursor, but other identities may read its opening notice.
        let writer = std::fs::File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(dir.join(format!("{}.lock", review.id)))
            .map_err(error)?;
        writer
            .try_lock()
            .map_err(|_| invalid("This review session is already open."))?;
        let db = rusqlite::Connection::open(dir.join(format!("{}.sqlite3", review.id)))
            .map_err(error)?;
        let mut store = Store::new(db).map_err(error)?;
        // An outside import changes the subject without appending an edit. Write-back
        // uses that observed file, not the edited subject at the publication floor.
        store.db.execute_batch("CREATE TEMP VIEW studio_sources AS
            SELECT h.step,json_extract(s.value,'$.path') AS document,
              COALESCE(CASE WHEN h.step=1 THEN (SELECT body FROM settings WHERE scope='floor-source:'||json_extract(s.value,'$.path')) END,json_extract(s.value,'$.original.sha256')) AS expected
            FROM review_history h LEFT JOIN review_history p ON p.step=h.step-1
            JOIN json_each(CAST(h.body AS TEXT),'$.subjects') s
            WHERE h.step=1 OR (
                json_array_length(CAST(h.body AS TEXT),'$.edits')=json_array_length(CAST(p.body AS TEXT),'$.edits')
                AND NOT EXISTS (
                    SELECT 1 FROM json_each(CAST(p.body AS TEXT),'$.subjects') old
                    WHERE json_extract(old.value,'$.path')=json_extract(s.value,'$.path')
                      AND json_extract(old.value,'$.original.sha256')=json_extract(s.value,'$.original.sha256')))").map_err(error)?;
        use rusqlite::OptionalExtension as _;
        let written: Option<String> = store
            .db
            .query_row("SELECT body FROM settings WHERE scope='written'", [], |r| {
                r.get(0)
            })
            .optional()
            .map_err(error)?;
        let last_written: BTreeMap<Key, (Sha256Hex, u64)> = match written {
            Some(body) => serde_json::from_str(&body).map_err(error)?,
            None => recovered,
        };
        if let Some(current) = store.current(&Limits::default()).map_err(error)? {
            let admitted: String = store
                .db
                .query_row("SELECT body FROM settings WHERE scope='initial'", [], |r| {
                    r.get(0)
                })
                .map_err(error)?;
            let saved_input = if admitted != input.as_str() && base > 0 {
                let mut prior = review.clone();
                prior.revision = base;
                let bytes = canonical_bytes(&prior).map_err(error)?;
                store
                    .saved(&review.work_id, &review.id, base)
                    .map_err(error)?
                    .as_ref()
                    == Some(&bytes)
                    || published.as_ref() == Some(&prior)
            } else {
                false
            };
            if options.package && documents::selection_changed(&review, &current) {
                refresh = Some((review, originals));
            } else if !options.package && admitted != input.as_str() && !saved_input {
                let bytes: Vec<u8> = store
                    .db
                    .query_row("SELECT body FROM review_history WHERE step=1", [], |row| {
                        row.get(0)
                    })
                    .map_err(error)?;
                let initial = decode(&bytes, &Limits::default()).map_err(error)?;
                if review.subjects == initial.subjects
                    || review
                        .subjects
                        .iter()
                        .map(|s| &s.path)
                        .ne(initial.subjects.iter().map(|s| &s.path))
                {
                    return Err(StudioError::invalid(
                        "session_input",
                        "This review has different source records. Reopen the existing review or import the new remarks.",
                    ));
                }
                for (old, new) in initial.subjects.iter().zip(&review.subjects) {
                    if new.original != old.original
                        && !options.files.contains_key(&new.path)
                        && !last_written
                            .get(&new.path)
                            .is_some_and(|(sha, _)| sha == &new.original.sha256)
                    {
                        let bytes = originals
                            .get(&new.original.key)
                            .filter(|v| Bytes::of(new.original.key.clone(), v) == new.original)
                            .ok_or_else(|| invalid("Supply the changed draft bytes"))?;
                        options.imports.push(Import::SubjectVersion {
                            document: new.path.clone(),
                            bytes: bytes.clone(),
                        });
                    }
                }
            }
            if current
                .actors
                .iter()
                .any(|a| a.id == options.actor.id && a != &options.actor)
            {
                return Err(invalid("Reviewer ID already in use"));
            }
        } else {
            let refs = store::bindings(&review).map_err(error)?;
            let mut objects = Vec::new();
            for (key, (b, required)) in &refs {
                if let Some(body) = originals.get(key) {
                    objects.push((b, body.as_slice()));
                } else if *required {
                    return Err(invalid(format!("Missing original: {key}")));
                }
            }
            if review
                .actors
                .iter()
                .any(|a| a.id == options.actor.id && a != &options.actor)
            {
                return Err(invalid("Reviewer ID already in use"));
            }
            // Freeze the input identity before the first history row. A failed initial import may be retried.
            store
                .db
                .execute(
                    "INSERT OR REPLACE INTO settings VALUES('initial',?)",
                    [input.as_str()],
                )
                .map_err(error)?;
            let label = if published
                .as_ref()
                .is_some_and(|p| p.scope.plan != review.scope.plan)
            {
                format!(
                    "Carried remarks from revision {base}. Decisions, comments and judgements are not carried; decide and judge again. Unsaved changes on the earlier plan stay in that session."
                )
            } else if base > 0 {
                format!("Resumed from saved revision {base}; earlier steps are in that file")
            } else {
                "Opened review".into()
            };
            store
                .record_action(&review, &label, &objects)
                .map_err(error)?;
            if base > 0 {
                let mut prior = review.clone();
                prior.revision = base;
                store
                    .db
                    .execute(
                        "INSERT INTO review_saves VALUES(?,?,?,?)",
                        rusqlite::params![
                            prior.work_id,
                            prior.id,
                            base,
                            canonical_bytes(&prior).map_err(error)?
                        ],
                    )
                    .map_err(error)?;
            }
        }
        if let (Some(saved), Some(host)) = (
            &published,
            options.sink.as_deref().filter(|host| host.journaled()),
        ) {
            if let Err(e) = rebase(&mut store, root, saved, &options.actor.id, host) {
                if e.code != "review_revision" {
                    return Err(e);
                }
                // A real conflict must not prevent opening the cache to undo the conflicting act.
                store
                    .db
                    .execute("INSERT INTO events(label) VALUES(?)", [e.message])
                    .map_err(error)?;
            }
        }
        if journaled {
            store
                .db
                .execute(
                    "INSERT OR REPLACE INTO settings VALUES('session-person',?)",
                    [serde_json::to_string(&options.actor).map_err(error)?],
                )
                .map_err(error)?;
        }
        if !identity_notice.is_empty() {
            store
                .db
                .execute("INSERT INTO events(label) VALUES(?)", [identity_notice])
                .map_err(error)?;
        }
        let mut current = store
            .current(&Limits::default())
            .map_err(error)?
            .ok_or_else(|| invalid("No working review"))?;
        if let Some((selected, bodies)) = refresh {
            documents::refresh(&mut store, &mut current, selected, &bodies)?;
        }
        let mut outside = Vec::new();
        for sub in &current.subjects {
            if let Some(file) = options.files.get(&sub.path) {
                let disk = critx_wire::sha256_hex(&file.read()?);
                if disk != sub.original.sha256
                    && !last_written.get(&sub.path).is_some_and(|(d, _)| d == &disk)
                {
                    let originals = Originals::load(&current, &store)?;
                    let checked = originals.placement(&current, &criteria)?;
                    let mut cursor = &sub.original;
                    for edit in current
                        .edits
                        .iter()
                        .rev()
                        .filter(|e| e.document == sub.path)
                    {
                        if &edit.after != cursor
                            || !checked.checked_edits.contains(edit.id.as_str())
                        {
                            break;
                        }
                        cursor = &edit.before;
                        if cursor.sha256 == disk {
                            break;
                        }
                    }
                    if cursor.sha256 != disk {
                        outside.push(sub.path.clone());
                    }
                }
            }
        }
        for import in options.imports {
            import.record(&mut store, options.argument.as_deref())?;
        }
        Ok(Self {
            theme: options.theme,
            routes,
            #[cfg(feature = "acp")]
            agent_turn: Mutex::new(()),
            #[cfg(feature = "acp")]
            cancelled: Default::default(),
            session: Mutex::new(Session {
                index: std::cell::RefCell::default(),
                store,
                _writer: writer,
                criteria,
                neighbors,
                work: options.work_root,
                files: options.files,
                argument: options.argument,
                reader: options.reader,
                #[cfg(feature = "mutate")]
                preview: None,
                last_written,
                sink: options.sink,
                waivers: options.waivers,
                outside,
                performed: Default::default(),
                saves: Vec::new(),
                actor: options.actor,
            }),
            #[cfg(feature = "acp")]
            agents: options.agents,
            #[cfg(feature = "acp")]
            agent_timeout: options
                .agent_timeout
                .min(std::time::Duration::from_secs(90)),
        })
    }
    fn view(&self, s: &Session, active: Option<&Key>) -> Result<Value> {
        let review = s.review()?;
        let originals = Originals::load(&review, &s.store)?;
        let mut placement = originals.placement(&review, &s.criteria)?;
        let severities = endorsement_severities(&review, &s.actor, &placement.closed);
        let mut comments = Vec::new();
        let mut docs = Vec::new();
        let mut notes = Vec::new();
        let applied = if cfg!(feature = "mutate")
            && review
                .dispositions
                .iter()
                .any(|d| matches!(d.action, Action::Apply { .. }))
        {
            s.apply_publication(&review)
        } else {
            Ok(None)
        };
        let mut stale_judged = std::collections::BTreeSet::new();
        let mut files = documents::Document::index(&review, &placement.units);
        let selected = active.or_else(|| {
            review
                .subjects
                .first()
                .or_else(|| review.baselines.first())
                .map(|sub| &sub.path)
        });
        if selected.is_some_and(|path| !files.contains_key(path)) {
            return Err(invalid("Choose a document in this review"));
        }
        let annotated = review
            .comments
            .iter()
            .filter_map(|c| match &c.target {
                CommentTarget::Anchor(a) => Some(&a.document),
                CommentTarget::Remark(_) => None,
            })
            .chain(review.judgements.iter().filter_map(|j| {
                review
                    .units
                    .iter()
                    .find(|u| u.id == j.unit && u.anchor.revision == j.revision)
                    .map(|u| &u.subject)
            }))
            .collect::<std::collections::BTreeSet<_>>();
        let deleted = review
            .baselines
            .iter()
            .filter(|s| files.get(&s.path).is_some_and(|f| f.status == "deleted"));
        let mut remark_counts = BTreeMap::<&Key, usize>::new();
        for sub in review.subjects.iter().chain(deleted) {
            let file = files
                .get(&sub.path)
                .ok_or_else(|| invalid("Missing document binding"))?;
            let bytes = originals.body(&sub.original.key)?;
            let mut row = file.summary(bytes);
            let editable = row.get("editable").and_then(Value::as_bool) == Some(true);
            let render = files.len() <= 8 || selected == Some(&sub.path);
            if !render && file.remarks == 0 && !annotated.contains(&sub.path) {
                docs.push(row);
                continue;
            }
            let draft = Draft::file(&sub.path, bytes)?;
            let source = draft.source;
            if render {
                file.populate(&mut row, &draft, bytes, file.baseline(&originals)?);
                s.enrich(&mut row, file, bytes, &files);
            }
            if placement.unjudged != 0 && !review.judgements.is_empty() {
                for old in review.units.iter().filter(|u| {
                    u.subject == sub.path
                        && u.anchor.revision != sub.original
                        && review
                            .judgements
                            .iter()
                            .any(|j| j.unit == u.id && j.revision == u.anchor.revision)
                }) {
                    if let Some(p) = placement.position(&old.anchor, sub, &draft)? {
                        for (u, judged) in &placement.units {
                            if !judged
                                && u.subject == sub.path
                                && u.criterion == old.criterion
                                && matches!(&u.anchor.target, Target::Span { span } if span.start == p.span.start as u64 && span.end == p.span.end as u64)
                            {
                                stale_judged.insert(u.id.clone());
                            }
                        }
                    }
                }
            }
            for (i, remark) in review
                .remarks
                .iter()
                .enumerate()
                .filter(|(_, r)| r.anchor.document == sub.path)
            {
                let pos = if remark.unmatched_reason.is_some() {
                    None
                } else {
                    placement.position(&remark.anchor, sub, &draft)?
                };
                let decision = review.dispositions.iter().find(|d| d.remark == remark.id);
                let action = decision.map(|d| &d.action);
                let proposal = review
                    .proposals
                    .iter()
                    .find(|p| p.origin == remark.origin && p.target == remark.anchor);
                let context = turn_context(remark, &originals, &review)?;
                let endorsement = is_endorsement(remark, &review);
                if context.is_none() && !endorsement {
                    *remark_counts.entry(&sub.path).or_default() += 1;
                }
                let before = pos.as_ref().and_then(|p| {
                    std::str::from_utf8(
                        originals
                            .body(&remark.anchor.revision.key)
                            .ok()?
                            .get(p.original.clone())?,
                    )
                    .ok()
                });
                let after = pos.as_ref().and_then(|p| source.get(p.span.clone()));
                let issue = proposal.and_then(|p| {
                    actions::check_proposal(
                        &draft,
                        sub,
                        p,
                        context
                            .as_ref()
                            .and_then(|c| c["remark"].as_str())
                            .and_then(|id| review.remarks.iter().find(|r| r.id == id))
                            .or(Some(remark)),
                    )
                    .err()
                });
                let decided_by = review
                    .dispositions
                    .iter()
                    .find(|d| d.remark == remark.id)
                    .and_then(|d| review.actors.iter().find(|a| a.id == d.actor))
                    .map(|a| &a.user);
                let applied = action.and_then(|a| placement.applied(&review, sub, a));
                let line_diff = proposal.and_then(|p| match &p.suggestion {
                    Suggestion::Replacement(s)
                        if before.is_some_and(|old| old.contains('\n') || s.contains('\n')) =>
                    {
                        Some(crate::diff::diff_lines(before.unwrap(), s))
                    }
                    _ => None,
                });
                notes.push(json!({"id":remark.id,"origin":remark.origin,"kind":remark.kind,"severity":remark.severity,"text":remark.text,"document":sub.path,"target":pos.as_ref().map(|p|&p.target),"section":pos.as_ref().and_then(|p|p.section.as_ref()),"position":pos,"current":actions::current_remark(remark, sub),"before":before,"after":after,"reason":remark.unmatched_reason.as_deref().or_else(||pos.is_none().then_some("This passage is no longer uniquely located. Decide the finding against its earlier text.")),"action":action,"decision":decision,"closed":placement.closed.contains(remark.id.as_str()),"anchor":remark.anchor.target,"decided_by":decided_by,"proposal":proposal,"applicable":editable && issue.is_none() && proposal.is_some() && remark.unmatched_reason.is_none(),"applied_present":applied.as_ref().map(|v|v.0),"restorable":applied.is_some_and(|v|v.1.is_some()),"line_diff":line_diff,"proposal_issue":issue.map(|e|e.message),"turn":context,"endorsement":endorsement}));
                let row = notes.last_mut().unwrap();
                if let (Some(sink), Some(d)) = (&s.sink, decision)
                    && !s.performed.contains(&critx_wire::sha256_hex(
                        &critx_wire::canonical_json_bytes(d).map_err(error)?,
                    ))
                    && let Some(route) = sink.claimed_via(&review, d)?
                {
                    row["claimed_via"] = json!(route);
                    row["closed"] = json!(false);
                }
                if let Some(severity) = severities.get(&i) {
                    row["severity"] = json!(severity);
                }
                row["whole_document"] = json!(
                    endorsement
                        && matches!(&remark.anchor.target, Target::Span{span} if span.start==0 && span.end==remark.anchor.revision.byte_len)
                );
                row["cites"] = json!(remark.cites);
                row["unit"] = json!(remark.unit);
                row["dependent"] = json!(decision.and_then(|d| actions::dependent(&review, d)));
            }
            if let Some(count) = row.get_mut("remark_count") {
                *count = json!(remark_counts.get(&sub.path).copied().unwrap_or_default());
            }
            docs.push(row);
            for c in &review.comments {
                if let CommentTarget::Anchor(a) = &c.target
                    && a.document == sub.path
                {
                    let pos = placement.position(a, sub, &draft)?.map(|p| p.target);
                    comments.push(json!({"comment":c,"document":sub.path,"target":pos}));
                }
            }
        }
        comments.extend(
            review
                .comments
                .iter()
                .filter(|c| matches!(&c.target, CommentTarget::Remark(_)))
                .map(|c| json!({"comment":c})),
        );
        let (undo, redo) = s.store.cursor().map_err(error)?;
        let actions=s.store.db.prepare("SELECT label,focus FROM events ORDER BY seq DESC").map_err(error)?.query_map([],|r|Ok((r.get::<_,String>(0)?,r.get::<_,Option<String>>(1)?))).map_err(error)?.collect::<rusqlite::Result<Vec<_>>>().map_err(error)?.into_iter().map(|(label,focus)|Ok(json!({"label":label,"focus":focus.map(|x|serde_json::from_str::<Value>(&x)).transpose().map_err(error)?}))).collect::<Result<Vec<_>>>()?;
        let support: Vec<_> = review
            .edits
            .iter()
            .map(|e| {
                [
                    format!("edit:{}", e.id),
                    format!(
                        "Change in {}: “{}”",
                        e.document,
                        e.replacements
                            .first()
                            .map(|p| actions::short(&p.replacement))
                            .unwrap_or_default()
                    ),
                ]
            })
            .chain(
                review
                    .dispositions
                    .iter()
                    .filter(|d| !matches!(d.action, Action::Accept | Action::Defer { .. }))
                    .map(|d| {
                        [
                            format!("disposition:{}", d.id),
                            format!(
                                "Decision on “{}”",
                                review
                                    .remarks
                                    .iter()
                                    .find(|v| v.id == d.remark)
                                    .map(|v| actions::short(&v.text))
                                    .unwrap_or_default()
                            ),
                        ]
                    }),
            )
            .collect();
        let saved = s
            .store
            .latest_save()
            .map_err(error)?
            .unwrap_or(review.revision - 1);
        let dirty = if let Some(body) = s
            .store
            .saved(&review.work_id, &review.id, saved)
            .map_err(error)?
        {
            let mut working = review.clone();
            working.revision = saved;
            let persisted = decode(&body, &Limits::default()).map_err(error)?;
            rebase::align_derived(&mut working, &persisted, &s.actor.id);
            working != persisted
        } else {
            undo
        };
        let steps:(Option<String>,Option<String>)=s.store.db.query_row("SELECT (SELECT label FROM history_labels WHERE step=c.step AND c.step>1),(SELECT label FROM history_labels WHERE step=c.step+1) FROM review_cursor c",[],|r|Ok((r.get(0)?,r.get(1)?))).map_err(error)?;
        let undo_apply = if undo && steps.0.as_ref().is_some_and(|s| s.starts_with("Applied")) {
            let prior: Vec<u8> = s
                .store
                .db
                .query_row(
                    "SELECT body FROM review_history WHERE step=(SELECT step-1 FROM review_cursor)",
                    [],
                    |r| r.get(0),
                )
                .map_err(error)?;
            let prior = decode(&prior, &Limits::default()).map_err(error)?;
            review
                .dispositions
                .iter()
                .filter(|d| {
                    matches!(d.action, Action::Apply { .. }) && !prior.dispositions.contains(d)
                })
                .map(|d| {
                    let old = prior.dispositions.iter().find(|old| old.remark == d.remark);
                    let actor = old.and_then(|d| review.actors.iter().find(|a| a.id == d.actor));
                    (d.remark.clone(), json!({"action":old.map(|d| &d.action), "decided_by":actor.map(|a| &a.user)}))
                })
                .collect::<BTreeMap<_,_>>()
        } else {
            BTreeMap::new()
        };
        for row in notes
            .iter_mut()
            .filter(|row| row["action"]["apply"].is_object())
        {
            let d = review
                .dispositions
                .iter()
                .find(|d| row["id"] == d.remark)
                .unwrap();
            match &applied {
                Ok(Some(p)) => {
                    row["published_decision"] =
                        json!(p.dispositions.iter().any(|v| v.remark == d.remark));
                    row["revert_conflict"] = json!(revert_conflict(p, d));
                }
                Err(e) => row["revert_conflict"] = json!(e.message),
                Ok(None) => {}
            }
        }
        let units = placement.units.iter().map(|(u, judged)| {
            let side = files.get(&u.subject).filter(|f| f.status == "modified").map(|f|
                if u.anchor.revision == f.subject.original { "current" } else { "baseline" });
            let verdicts = placement.current.range((u.id.as_str(), "")..)
                .take_while(|((id, _), _)| *id == u.id)
                .map(|(_, j)| json!({"origin":j.origin,"verdict":j.verdict,"note":j.note,"count":j.remarks.len()}))
                .collect::<Vec<_>>();
            json!({"id":u.id,"revision":u.anchor.revision,"item":u.item_sha256,"document":u.subject,"criterion":u.criterion,"span":u.anchor.target,"side":side,"judged":judged,"verdicts":verdicts})
        }).collect::<Vec<_>>();
        let mut view = json!({"revision":s.store.revision().map_err(error)?,"events":actions,"support":support,"saved":saved,"dirty":dirty,"steps":steps,"comments":comments,"required":placement.units.len(),"unjudged":placement.unjudged,"origins":review.origins,"actors":review.actors,"actor":s.actor,"history":s.store.history().map_err(error)?,"undo":undo,"undo_apply":undo_apply,"redo":redo,"mutate":cfg!(feature="mutate"),"settings":Value::Null});
        let fields = view
            .as_object_mut()
            .ok_or_else(|| invalid("missing studio view"))?;
        fields.insert("documents".into(), Value::Array(docs));
        fields.insert("units".into(), Value::Array(units));
        fields.insert("remarks".into(), Value::Array(notes));
        fields.insert("active_document".into(), json!(selected));
        for file in files.values_mut() {
            file.remarks = remark_counts
                .get(&file.subject.path)
                .copied()
                .unwrap_or_default();
        }
        s.index.replace(documents::Index {
            revision: view.get("revision").and_then(Value::as_u64),
            files,
        });
        view["stale_judged"] = json!(stale_judged.len());
        let fields = view
            .as_object_mut()
            .ok_or_else(|| invalid("missing studio view"))?;
        fields.insert("published_route_issues".into(), json!(self.routes.issues));
        fields.insert("route_witnesses".into(), json!(self.routes.witnesses));
        view["receipt"] = json!(s.saves.last());
        view["can_waive"] = json!(s.waivers);
        view["outside"] = json!(s.outside);
        view["waivers"] = json!(
            review
                .waivers
                .iter()
                .filter(|w| placement.units.iter().any(|(u, _)| w.unit == u.id
                    && w.revision == u.anchor.revision
                    && w.item_sha256 == u.item_sha256))
                .collect::<Vec<_>>()
        );
        view["written"] = json!(s.last_written);
        if let Some(host) = &s.argument {
            let bytes = originals.body(&argument::draft(&review)?.original.key)?;
            if host.recognizes(bytes) {
                #[cfg(feature = "mutate")]
                if host.editor().is_none()
                    && let Some(flag) = view.get_mut("mutate")
                {
                    *flag = Value::Bool(false);
                }
                view.as_object_mut()
                    .ok_or_else(|| invalid("missing studio view"))?
                    .insert("argument".into(), argument::view(host.as_ref(), bytes));
            }
        }
        #[cfg(feature = "acp")]
        {
            view["settings"] = json!(self.settings(s)?);
            view["mcp_servers"] = json!(
                self.agents
                    .servers
                    .iter()
                    .map(|s| &s.name)
                    .collect::<Vec<_>>()
            );
        }
        Ok(view)
    }
    #[cfg(feature = "acp")]
    fn settings(&self, s: &Session) -> Result<presets::Settings> {
        use rusqlite::OptionalExtension;
        let stored: Option<String> = s
            .store
            .db
            .query_row(
                "SELECT body FROM settings WHERE scope=?",
                [self.agents.scope()],
                |r| r.get(0),
            )
            .optional()
            .map_err(error)?;
        let settings = stored
            .map(|v| serde_json::from_str(&v))
            .transpose()
            .map_err(error)?
            .unwrap_or_else(|| self.agents.settings.clone());
        self.agents.validate(&settings)?;
        Ok(settings)
    }
}
fn is_endorsement(v: &Remark, r: &Review) -> bool {
    v.cites.is_some()
        || v.kind == "review finding"
            && r.origins
                .iter()
                .any(|o| o.id == v.origin && o.session.is_some())
            && r.judgements
                .iter()
                .any(|j| j.origin == v.origin && j.remarks.contains(&v.id))
}
fn turn_context(remark: &Remark, originals: &Originals, r: &Review) -> Result<Option<Value>> {
    if remark.severity != Severity::Info
        || !r
            .origins
            .iter()
            .any(|o| o.id == remark.origin && o.run_id == o.id && o.agent.is_some())
    {
        return Ok(None);
    }

    let Some(key) = remark
        .evidence
        .iter()
        .find(|k| k.as_str().starts_with("turns/"))
    else {
        return Ok(None);
    };
    let body = originals.body(key)?;
    let Ok(ctx) = critx_wire::parse_bounded_json(body, Limits::default().json) else {
        return Ok(None);
    };
    if ctx.get("anchor") != Some(&json!(remark.anchor))
        || !ctx.get("text").is_some_and(Value::is_string)
        || !matches!(
            ctx.get("task").and_then(Value::as_str),
            Some("explain" | "summarise" | "questions" | "propose" | "diagram")
        )
    {
        return Ok(None);
    }
    let mut turn = serde_json::Map::new();
    for key in ["remark", "task", "request", "reason", "text"] {
        turn.insert(key.into(), ctx.get(key).cloned().unwrap_or(Value::Null));
    }
    for key in ["book", "tools"] {
        if let Some(field) = ctx.get(key) {
            turn.insert(key.into(), field.clone());
        }
    }
    Ok(Some(Value::Object(turn)))
}
fn refuse_session(origins: &[Origin]) -> Result<()> {
    if origins.iter().any(|o| o.session.is_some()) {
        return Err(StudioError::invalid(
            "import_session",
            "Local-session provenance cannot be imported. Resume using the original inputs instead.",
        ));
    }
    Ok(())
}
fn replace_subject(
    store: &Store,
    host: Option<&dyn Argument>,
    review: &mut Review,
    document: &Key,
    bytes: &[u8],
) -> Result<Option<Key>> {
    let sub = review
        .subjects
        .iter_mut()
        .find(|s| &s.path == document)
        .ok_or_else(|| invalid("Choose a document in this review"))?;
    if let Some(host) = host
        && (host.recognizes(bytes)
            || host.recognizes(&store.original(&sub.original).map_err(error)?))
    {
        host.check(bytes)?;
    }
    Draft::file(document, bytes)?;
    let digest = critx_wire::sha256_hex(bytes);
    if sub.original.sha256 == digest {
        return Ok(None);
    }
    let key = Key::parse(&format!(
        "originals/{}/{digest}",
        critx_wire::sha256_hex(document.as_str().as_bytes())
    ))
    .map_err(error)?;
    sub.original = Bytes::of(key.clone(), bytes);
    Ok(Some(key))
}

impl Import {
    fn record(self, store: &mut Store, host: Option<&dyn Argument>) -> Result<()> {
        let mut r = store
            .current(&Limits::default())
            .map_err(error)?
            .ok_or_else(|| invalid("Open a review before importing"))?;
        let mut data = BTreeMap::new();
        let label = match self {
            Self::SubjectVersion { document, bytes } => {
                let Some(key) = replace_subject(store, host, &mut r, &document, &bytes)? else {
                    return Ok(());
                };
                data.insert(key, bytes);
                format!("{document} changed outside the studio")
            }
            Self::Remarks {
                actors,
                origins,
                remarks,
                originals,
            } => {
                refuse_session(&origins)?;
                if remarks.iter().any(|v| {
                    r.origins
                        .iter()
                        .any(|o| o.id == v.origin && o.session.is_some())
                }) {
                    return Err(invalid(
                        "An imported remark cannot use a studio judgement origin",
                    ));
                }
                let names = origins
                    .iter()
                    .map(|o| {
                        actors
                            .iter()
                            .chain(&r.actors)
                            .find(|a| a.id == o.actor)
                            .map(|a| a.user.as_str())
                            .unwrap_or("reviewer")
                    })
                    .collect::<Vec<_>>()
                    .join(", ");
                let count = r.remarks.len();
                for a in actors {
                    if !r.actors.contains(&a) {
                        r.actors.push(a)
                    }
                }
                for o in origins {
                    if !r.origins.contains(&o) {
                        r.origins.push(o)
                    }
                }
                for v in remarks {
                    if !r.remarks.contains(&v) {
                        for key in &v.evidence {
                            if !r.evidence.iter().any(|e| e.key() == key) {
                                let body = originals.get(key).ok_or_else(|| {
                                    StudioError::invalid(
                                        "import_evidence",
                                        "Supply the evidence cited by the imported remark.",
                                    )
                                })?;
                                r.evidence.push(Evidence::Raw(Bytes::of(key.clone(), body)));
                            }
                        }
                        r.remarks.push(v)
                    }
                }
                let count = r.remarks.len() - count;
                if count == 0 {
                    return Ok(());
                }
                data = originals;
                format!("Imported {count} remarks from {names}")
            }
        };
        let refs = store::bindings(&r).map_err(error)?;
        let mut merged = BTreeMap::new();
        for (key, (b, required)) in &refs {
            let body = match data.get(key) {
                Some(bytes) => bytes.clone(),
                None => match store::present(store.original(b), *required).map_err(error)? {
                    Some(body) => body,
                    None => continue,
                },
            };
            merged.insert(key.clone(), body);
        }
        Originals(merged).placement(&r, &r.scope.criteria)?;
        let objects = refs
            .iter()
            .filter_map(|(k, (b, _))| Some((b, data.get(k)?.as_slice())))
            .collect::<Vec<_>>();
        store.record_action(&r, &label, &objects).map_err(error)
    }
}
pub fn endorsement_severities(
    r: &Review,
    person: &Actor,
    closed: &std::collections::BTreeSet<&str>,
) -> BTreeMap<usize, Severity> {
    if !r.remarks.iter().any(|v| v.cites.is_some()) {
        return BTreeMap::new();
    }
    let open: BTreeMap<_, _> = r
        .remarks
        .iter()
        .filter(|v| !closed.contains(v.id.as_str()))
        .map(|v| (v.id.as_str(), v.severity))
        .collect();
    r.remarks
        .iter()
        .enumerate()
        .filter_map(|(i, v)| {
            if !r
                .origins
                .iter()
                .any(|o| o.id == v.origin && o.actor == person.id && o.session.is_some())
            {
                return None;
            }
            let severity = v
                .cites
                .as_ref()?
                .iter()
                .filter_map(|id| open.get(id.as_str()))
                .copied()
                .max_by_key(|s| *s as u8)
                .unwrap_or(Severity::Info);
            Some((i, severity))
        })
        .collect()
}
fn revert_conflict(p: &Review, working: &Disposition) -> Option<String> {
    let other = p.dispositions.iter().find(|d| d.remark == working.remark)?;
    if other.id == working.id && other.actor == working.actor {
        return None;
    }
    let name = p
        .actors
        .iter()
        .find(|a| a.id == other.actor)
        .map_or(other.actor.as_str(), |a| &a.user);
    Some(format!(
        "review/{}-r{}.json: {} was decided in revision {} by {name}. Undo the Apply, then decide again.",
        p.id, p.revision, working.remark, p.revision
    ))
}

impl Session {
    fn apply_publication(&self, r: &Review) -> Result<Option<Review>> {
        Ok(sink::predecessor(
            self.sink.as_deref(),
            &self.work,
            r,
            self.store.latest_save().map_err(error)?,
        )?
        .filter(|p| p.scope.plan == r.scope.plan))
    }
    // An outside import starts a new base. Only steps on this side of the undo
    // cursor belong to the version being saved or written.
    fn file_source(&self, document: &Key) -> Result<Option<SourceFile>> {
        let Some(file) = self.files.get(document) else {
            return Ok(None);
        };
        let digest = self.store.db.query_row(
            "SELECT expected FROM studio_sources WHERE document=?1 AND step<=(SELECT step FROM review_cursor) ORDER BY step DESC LIMIT 1",
            [document.as_str()], |row| row.get::<_,String>(0)
        ).map_err(error)?;
        Ok(Some(SourceFile {
            path: file.path.clone(),
            expected: Sha256Hex::parse(&digest).map_err(error)?,
        }))
    }
    fn review(&self) -> Result<Review> {
        let mut r = self
            .store
            .current(&Limits::default())
            .map_err(error)?
            .ok_or_else(|| invalid("No working review"))?;
        self.mark_for_sink(&mut r)?;
        Ok(r)
    }
    fn expect(&self, n: u64) -> Result<()> {
        if self.store.revision().map_err(error)? != n {
            Err(conflict(
                "Review changed. Reload before submitting this action.",
            ))
        } else {
            Ok(())
        }
    }
}
#[derive(Debug)]
pub struct Finished {
    pub saves: Vec<Saved>,
    pub written: BTreeMap<Key, u64>,
}
/// Blocks until the server stops. Open the complete one-use URL supplied to `ready`.
pub fn serve(
    options: Options,
    review: Review,
    originals: BTreeMap<Key, Vec<u8>>,
    ready: impl FnOnce(&str),
) -> Result<Finished> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(error)?;
    rt.block_on(serve_until(options, review, originals, ready, async {
        let _ = tokio::signal::ctrl_c().await;
    }))
}
pub async fn serve_until(
    options: Options,
    review: Review,
    originals: BTreeMap<Key, Vec<u8>>,
    ready: impl FnOnce(&str),
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> Result<Finished> {
    if !options.bind.ip().is_loopback() {
        return Err(invalid("The studio binds only to loopback"));
    }
    let listener = tokio::net::TcpListener::bind(options.bind)
        .await
        .map_err(error)?;
    let address = listener.local_addr().map_err(error)?;
    let app = Arc::new(App::open(options, review, originals)?);
    {
        let s = app.lock()?;
        app.view(&s, None)?;
    }
    let (router, url) = http::router(app.clone(), address)?;
    ready(&url);
    axum::serve(listener, router)
        .with_graceful_shutdown(shutdown)
        .await
        .map_err(error)?;
    let mut s = app.lock()?;
    let mut written = BTreeMap::new();
    for (doc, (digest, n)) in &s.last_written {
        if *n > 0
            && let Some(file) = s.files.get(doc)
            && critx_wire::sha256_hex(&file.read()?) == *digest
        {
            written.insert(doc.clone(), *n);
        }
    }
    Ok(Finished {
        saves: std::mem::take(&mut s.saves),
        written,
    })
}
