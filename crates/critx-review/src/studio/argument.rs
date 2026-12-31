//! The host owns case semantics and evidence resolution. The studio owns the
//! selected subject, ACP session, exact preview and ordinary edit history.
#[cfg(any(test, all(feature = "mutate", feature = "acp")))]
use super::App;
#[cfg(all(feature = "mutate", feature = "acp"))]
use super::{MutexGuard, acp, presets};
use super::{Result, Review, Session, StudioError, Subject, Value, error, invalid, json};
#[cfg(feature = "mutate")]
use super::{actions, conflict};

#[derive(Debug)]
pub struct ArgumentView {
    pub model: Value,
    pub book: std::result::Result<Value, String>,
}

#[cfg(feature = "mutate")]
#[derive(Debug)]
pub struct ArgumentEdit {
    pub text: String,
    pub changes: Vec<String>,
    pub impact: Value,
}

pub trait Argument: Send + Sync + std::fmt::Debug {
    /// Recognize the retained draft's format independently of evidence availability.
    fn recognizes(&self, bytes: &[u8]) -> bool;

    /// # Errors
    /// Refuse an invalid case or changed evidence, separately from diagram limits.
    fn inspect(&self, bytes: &[u8]) -> Result<ArgumentView>;
    /// # Errors
    /// Recheck the exact candidate and its local bindings before installation or save.
    fn check(&self, bytes: &[u8]) -> Result<()>;

    /// A read-only host remains read-only even when another crate enables mutation.
    #[cfg(feature = "mutate")]
    fn editor(&self) -> Option<&dyn ArgumentEditor> {
        None
    }
}

#[cfg(feature = "mutate")]
pub trait ArgumentEditor {
    /// # Errors
    /// Refuse malformed, stale or forbidden changes and invalid successors.
    fn preview(&self, bytes: &[u8], proposal: &str, agent: bool) -> Result<ArgumentEdit>;
    fn instruction(&self) -> &'static str;
}

pub(super) fn draft(review: &Review) -> Result<&Subject> {
    match review.subjects.as_slice() {
        [sub] if review.purpose == critx_protocol::review::Purpose::Draft => Ok(sub),
        _ => Err(invalid("Open one assurance case as a draft.")),
    }
}

pub(super) fn view(host: &dyn Argument, bytes: &[u8]) -> Value {
    render(host.inspect(bytes))
}

pub(super) fn render(result: Result<ArgumentView>) -> Value {
    let ArgumentView { mut model, book } = match result {
        Ok(result) => result,
        Err(e) => return json!({"error":e.message}),
    };
    let render = |book: Value| {
        let source = serde_json::to_vec(&book).map_err(|e| e.to_string())?;
        let presentation = regen_render::viewport::Context {
            defaults: regen_render::viewport::Presentation {
                inspector: Some(false),
                framing: Some(regen_render::viewport::Framing::Overview),
                ..Default::default()
            },
            ..Default::default()
        };
        let fragment = regen_render::diagram::render_fragment_with_context(
            &source,
            "argument",
            None,
            &presentation,
            &regen_core::contracts::Limits::bounded(),
            &regen_core::NeverCancel,
        )
        .map_err(|e| e.message)?;
        String::from_utf8(fragment).map_err(|e| e.to_string())
    };
    let Some(fields) = model.as_object_mut() else {
        return json!({"error":"The host returned an invalid argument view."});
    };
    let (key, value) = match book.and_then(render) {
        Ok(html) => ("diagram", html),
        Err(message) => ("diagram_error", message),
    };
    fields.insert(key.into(), Value::String(value));
    model
}

#[cfg(feature = "mutate")]
pub(super) struct Pending {
    revision: u64,
    token: String,
    pub label: String,
    pub edit: ArgumentEdit,
}

impl Session {
    // Resolve from the version at the review cursor, not the possibly stale
    // file at launch. Undo and outside imports can change the subject format.
    pub(super) fn active_argument(&self, r: &Review) -> Result<Option<(&dyn Argument, Vec<u8>)>> {
        let Some(host) = self.argument.as_deref() else {
            return Ok(None);
        };
        let bytes = self.store.original(&draft(r)?.original).map_err(error)?;
        Ok(host.recognizes(&bytes).then_some((host, bytes)))
    }

    pub(super) fn check_disk(&self, sub: &Subject) -> Result<()> {
        if let Some(file) = self.file_source(&sub.path)? {
            let disk = critx_wire::sha256_hex(&file.read()?);
            if disk != file.expected
                && self
                    .last_written
                    .get(&sub.path)
                    .is_none_or(|(d, _)| *d != disk)
            {
                return Err(StudioError::invalid(
                    "file_changed",
                    "The case changed outside the studio. Review the outside version before editing or saving.",
                ));
            }
        }
        Ok(())
    }

    #[cfg(feature = "mutate")]
    pub(super) fn current_argument(&self, r: &Review) -> Result<(&dyn Argument, Vec<u8>)> {
        let active = self
            .active_argument(r)?
            .ok_or_else(|| invalid("Open an assurance case first."))?;
        self.check_disk(draft(r)?)?;
        Ok(active)
    }

    #[cfg(feature = "mutate")]
    pub(super) fn preview_argument(
        &mut self,
        r: &Review,
        revision: u64,
        body: &str,
        agent: Option<&str>,
    ) -> Result<Value> {
        let (host, bytes) = self.current_argument(r)?;
        let edit = editor(host)?.preview(&bytes, body, agent.is_some())?;
        let mut secret = [0; 32];
        getrandom::fill(&mut secret).map_err(error)?;
        let token = critx_wire::sha256_hex(&secret).to_string();
        let first = edit
            .changes
            .first()
            .ok_or_else(|| invalid("Propose at least one change."))?;
        let label = format!("{}: {}", agent.unwrap_or("Argument"), actions::short(first));
        let response = json!({"preview":token,"revision":revision,"agent":agent,
            "changes":edit.changes,"impact":edit.impact});
        self.preview = Some(Pending {
            revision,
            token,
            label,
            edit,
        });
        Ok(response)
    }

    #[cfg(feature = "mutate")]
    pub(super) fn pending_argument(&self, revision: u64, token: &str) -> Result<&Pending> {
        self.preview
            .as_ref()
            .filter(|p| p.revision == revision && p.token == token)
            .ok_or_else(|| conflict("That preview is no longer current. Request another preview."))
    }
}

#[cfg(feature = "mutate")]
fn editor(host: &dyn Argument) -> Result<&dyn ArgumentEditor> {
    host.editor()
        .ok_or_else(|| invalid("This case is open for reading only."))
}

#[cfg(all(feature = "mutate", feature = "acp"))]
impl App {
    pub(super) fn ask_argument(
        &self,
        s: MutexGuard<'_, Session>,
        r: &Review,
        revision: u64,
        request: &str,
        selection: &presets::Selection,
    ) -> Result<Value> {
        if request.trim().is_empty() || request.len() > 16384 {
            return Err(invalid("Enter a request of up to 16 KiB."));
        }
        let (host, bytes) = s.current_argument(r)?;
        host.check(&bytes)?;
        let instruction = editor(host)?.instruction();
        let preset = self.agents.resolve(&self.settings(&s)?, selection)?;
        if self.agents.is_legacy() {
            return Err(invalid("Choose a configured harness, model and effort."));
        }
        let _turn = self.agent_turn.try_lock().map_err(|_busy| {
            StudioError::invalid(
                "agent_busy",
                "An agent is working. Wait or cancel its request.",
            )
        })?;
        self.cancelled
            .store(false, std::sync::atomic::Ordering::Release);
        drop(s);
        let (agent, text, tools) = acp::turn(
            &preset,
            instruction,
            std::str::from_utf8(&bytes).map_err(error)?,
            &json!({"base":critx_wire::sha256_digest(&bytes)}),
            request,
            self.agent_timeout,
            &self.cancelled,
        )?;
        let mut session = self.lock()?;
        session.expect(revision)?;
        if self.cancelled.load(std::sync::atomic::Ordering::Acquire) {
            return Err(invalid("Request cancelled. No preview was created."));
        }
        let mut preview = session.preview_argument(r, revision, &text, Some(&agent))?;
        preview["tools"] = json!(tools);
        Ok(preview)
    }
}

#[cfg(test)]
#[test]
fn ordinary_draft_cannot_select_an_argument_host()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    use super::{Actor, BTreeMap, Key, Limits, Options, decode};
    let temp = tempfile::tempdir()?;
    let mut review = decode(
        include_bytes!("../../tests/fixtures/session/review.json"),
        &Limits::default(),
    )?;
    review.revision = 0;
    let actor = Actor {
        id: "editor".into(),
        user: "Fixture".into(),
        kind: critx_protocol::review::ActorKind::Person,
        role: None,
        organization: None,
    };
    let data = BTreeMap::from([
        (
            Key::parse("originals/draft.md")?,
            include_bytes!("../../tests/fixtures/session/draft.md").to_vec(),
        ),
        (
            Key::parse("source.json")?,
            include_bytes!("../../tests/fixtures/session/source.json").to_vec(),
        ),
    ]);
    let app = App::open(Options::local(temp.path().to_owned(), actor)?, review, data)?;
    let state = app.state()?;
    assert!(state.get("argument").is_none());
    let revision = state.get("revision").ok_or("missing session revision")?;
    let result = app.action(json!({"type":"preview_argument","revision":revision,
        "changes":[{"op":"remove","id":"G1"}]}));
    assert!(result.is_err_and(|e| e.code == "review_action"));
    assert_eq!(app.state()?.get("revision"), Some(revision));
    Ok(())
}
