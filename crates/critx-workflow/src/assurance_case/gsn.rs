//! Native GSN proposals. The caller selects the operation and workspace keys;
//! case contents and Studio changes cannot choose an output or run a producer.
use super::{
    AuthorityBoundary, ByteSource, CaseDocument, Checked, ClaimKind, FORMAT, Header,
    MAX_DOCUMENT_BYTES, MAX_TEXT_BYTES, Node, NodeKind, Revision, SEMANTICS, Status,
    bounded_nonempty, claim_review::collection_diff, edit, element_id, identifier, impact, pretty,
    reject, set, sha256_digest, validate_with,
};
use crate::{ErrorCode, RepositoryRoot, ToolingError, operations::Outcome};
use critx_wire::{Bytes, Key, Limits, Sha256Hex, inventory_bytes};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::BTreeSet, path::Path};

/// The same closed request for Rust, CLI subcommands and the read-only MCP tool.
/// Paths are portable logical keys below the selected workspace.
#[derive(Debug, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
#[cfg_attr(feature = "mcp", derive(rmcp::schemars::JsonSchema))]
#[cfg_attr(feature = "mcp", schemars(crate = "rmcp::schemars", extend("type" = "object")))]
#[cfg_attr(feature = "cli", derive(clap::Subcommand))]
pub enum Request {
    /// Start a revision-1 case with one planned, undeveloped design goal G1.
    New {
        #[cfg_attr(feature = "cli", arg(long))]
        id: String,
        #[cfg_attr(feature = "cli", arg(long))]
        title: String,
        #[cfg_attr(feature = "cli", arg(long))]
        subject: String,
        #[cfg_attr(feature = "cli", arg(long))]
        goal: String,
    },
    /// Add an open counter-goal challenging an element or relation.
    Challenge {
        #[cfg_attr(feature = "cli", arg(value_name = "CASE"))]
        input: String,
        /// Existing local ID. For a joint inference select the strategy.
        #[cfg_attr(feature = "cli", arg(long))]
        target: String,
        /// Fresh counter-goal ID.
        #[cfg_attr(feature = "cli", arg(long))]
        id: String,
        #[cfg_attr(feature = "cli", arg(long))]
        statement: String,
        /// Refuse unless the original matches this case SHA-256.
        #[cfg_attr(feature = "cli", arg(long))]
        expected_sha256: Option<String>,
    },
    /// Propose a decomposition without changing evidence, authority or verdicts.
    Edit {
        #[cfg_attr(feature = "cli", arg(value_name = "CASE"))]
        input: String,
        /// Workspace file: JSON array of 1..16 add, update, connect, move or remove operations.
        #[cfg_attr(feature = "cli", arg(long, value_name = "FILE"))]
        changes: String,
        /// Refuse unless the original matches this case SHA-256.
        #[cfg_attr(feature = "cli", arg(long))]
        expected_sha256: Option<String>,
    },
    /// Trace the goals affected by an element or relation, without revising it.
    Impact {
        #[cfg_attr(feature = "cli", arg(value_name = "CASE_OR_SET"))]
        input: String,
        #[cfg_attr(feature = "cli", arg(long))]
        target: String,
        /// Select a linked set instead of a single case and name the owning case.
        #[cfg_attr(feature = "cli", arg(long))]
        case: Option<String>,
    },
    /// Emit a portable inventory of the original case and its checked citations.
    Inventory {
        #[cfg_attr(feature = "cli", arg(value_name = "CASE"))]
        input: String,
    },
}

pub(crate) const COMMANDS: [&str; 5] = [
    "gsn new",
    "gsn challenge",
    "gsn edit",
    "gsn impact",
    "gsn inventory",
];

struct Refusal {
    code: ErrorCode,
    location: String,
    message: String,
    action: &'static str,
}

type Result<T, E = Refusal> = std::result::Result<T, E>;

impl From<ToolingError> for Refusal {
    fn from(error: ToolingError) -> Self {
        let location = match &error {
            ToolingError::InvalidDocument { path, .. }
            | ToolingError::InvalidRelativePath { path, .. }
            | ToolingError::MissingArtifact(path)
            | ToolingError::PathEscapesRepository { path } => path.clone(),
            ToolingError::StaleOutputs(keys) => keys.join("; "),
            _ => "input".into(),
        };
        let (message, action) = if matches!(error, ToolingError::StaleOutputs(_)) {
            (
                "The selected bytes differ from the expected SHA-256.".into(),
                "restore_bound_bytes_or_select_current_revision",
            )
        } else {
            (error.to_string(), "fix_input")
        };
        Self {
            code: error.code(),
            location,
            message,
            action,
        }
    }
}

fn edit_error(location: &str, message: String) -> Refusal {
    Refusal {
        code: ErrorCode::InvalidDocument,
        location: location.into(),
        message,
        action: "revise_proposal",
    }
}

fn portable_key(text: &str) -> Result<Key> {
    let limits = Limits::default().artifacts;
    if text.len() > limits.max_key_bytes
        || text
            .split('/')
            .any(|p| p.len() > limits.max_component_bytes)
    {
        return Err(reject(
            "key",
            "use at most 1024 bytes per key and 128 per component",
        )
        .into());
    }
    let key =
        Key::parse(text).map_err(|_wire| reject("key", "use a portable workspace-relative key"))?;
    set::portable(&key)?;
    Ok(key)
}

fn create(path: &Path, body: &str) -> Result<()> {
    crate::lifecycle::store::atomic(path, body.as_bytes(), false).map_err(|error| Refusal {
        code: ErrorCode::IoError,
        location: "output".into(),
        message: format!("Cannot create a new output file: {error}"),
        action: "choose_unused_output_in_existing_directory",
    })
}

fn outcome(command: &str, result: Result<Value>) -> Outcome {
    match result {
        Ok(record) => Outcome {
            record,
            exit_code: 0,
        },
        Err(Refusal {
            code,
            location,
            message,
            action,
        }) => Outcome {
            exit_code: 2,
            record: json!({
                "ok":false, "command":command, "error":{"code":code,"where":location,"message":message,"next":{"action":action}}
            }),
        },
    }
}

/// Save the same projection emitted on stdout as a new workspace file.
#[must_use]
pub fn save_projection(root: &RepositoryRoot, input: &Path, output: &str) -> Outcome {
    use crate::operations::{Check, check};
    let op = Check::AssuranceCaseProject;
    let projection = check(root, op, input);
    if projection.exit_code != 0 {
        return projection;
    }
    let result = (|| {
        portable_key(output)?;
        let path = root.state().resolve(Path::new(output))?;
        create(&path, &format!("{}\n", projection.record))?;
        Ok(projection.record)
    })();
    outcome(op.command(), result)
}

impl Request {
    #[must_use]
    pub const fn command(&self) -> &'static str {
        match self {
            Self::New { .. } => COMMANDS[0],
            Self::Challenge { .. } => COMMANDS[1],
            Self::Edit { .. } => COMMANDS[2],
            Self::Impact { .. } => COMMANDS[3],
            Self::Inventory { .. } => COMMANDS[4],
        }
    }

    /// Check originals and return the exact proposal, impact or inventory. Never writes.
    #[must_use]
    pub fn run(self, root: &RepositoryRoot) -> Outcome {
        self.execute(root, None)
    }

    /// Save a CLI-selected proposal or inventory as a new file, never over an original.
    #[cfg(feature = "cli")]
    #[must_use]
    pub fn save(self, root: &RepositoryRoot, output: &str) -> Outcome {
        self.execute(root, Some(output))
    }

    fn execute(self, root: &RepositoryRoot, output: Option<&str>) -> Outcome {
        let command = self.command();
        let inventory = matches!(self, Self::Inventory { .. });
        let result = (|| {
            let dest = output
                .map(|path| self.destination(root, path))
                .transpose()?;
            let mut record = self.produce(root)?;
            if let Some(path) = dest {
                let manifest;
                let body = if inventory {
                    manifest = record.to_string();
                    manifest.as_str()
                } else {
                    record
                        .get("case_json")
                        .and_then(Value::as_str)
                        .ok_or_else(|| reject("output", "no case to save"))?
                };
                create(&path, body)?;
            }
            // An inventory must stand alone: an envelope is not a CERT input.
            if !inventory && let Some(fields) = record.as_object_mut() {
                fields.insert("ok".into(), true.into());
                fields.insert("command".into(), command.into());
                fields.insert("semantics".into(), SEMANTICS.into());
                fields.insert("domain_acceptance".into(), false.into());
                fields.insert("external_authority".into(), false.into());
            }
            Ok(record)
        })();
        outcome(command, result)
    }

    fn destination(&self, root: &RepositoryRoot, output: &str) -> Result<std::path::PathBuf> {
        portable_key(output)?;
        let path = Path::new(output);
        match self {
            Self::Inventory { .. } if path.parent() != Some(Path::new("")) => {
                return Err(reject(
                    "output",
                    "save the inventory in the workspace root; select that directory with --root",
                )
                .into());
            }
            Self::Challenge { input, .. } | Self::Edit { input, .. }
                if path.parent() != Path::new(input).parent() =>
            {
                return Err(reject(
                    "output",
                    "save the successor beside the original to preserve citation paths",
                )
                .into());
            }
            Self::Impact { .. } => {
                return Err(reject("output", "omit --output for an impact query").into());
            }
            _ => {}
        }
        Ok(root.state().resolve(path)?)
    }

    fn produce(self, root: &RepositoryRoot) -> Result<Value> {
        match self {
            Self::New {
                id,
                title,
                subject,
                goal,
            } => start(root, id, title, subject, goal),
            Self::Challenge {
                input,
                target,
                id,
                statement,
                expected_sha256,
            } => {
                element_id(&target, "target")?;
                element_id(&id, "id")?;
                bounded_nonempty(&statement, "statement", MAX_TEXT_BYTES)?;
                let original = Original::read(root, &input, expected_sha256.as_deref())?;
                let next = edit::challenge(&original.checked, &target, id.clone(), statement)
                    .map_err(|(location, message)| edit_error(location, message))?;
                original.successor(
                    root,
                    next,
                    &BTreeSet::from([target, id]),
                    RevisionKind::Challenge,
                )
            }
            Self::Edit {
                input,
                changes,
                expected_sha256,
            } => {
                portable_key(&changes)?;
                let original = Original::read(root, &input, expected_sha256.as_deref())?;
                let (_, body) = root.read(Path::new(&changes), edit::MAX_CHANGES_BYTES)?;
                let (next, targets) = edit::develop(&original.checked, &body)
                    .map_err(|message| edit_error("changes", message))?;
                original.successor(root, next, &targets, RevisionKind::Edit)
            }
            Self::Impact {
                input,
                target,
                case,
            } => {
                element_id(&target, "target")?;
                if let Some(owner) = case {
                    portable_key(&input)?;
                    element_id(&owner, "case")?;
                    return Ok(set::impact(root, Path::new(&input), &owner, &target)?);
                }
                let original = Original::read(root, &input, None)?;
                let case = &original.checked;
                let impact = impact::local(None, case, &BTreeSet::from([target]))?;
                Ok(
                    json!({"case_id":case.document.case.id,"revision":case.document.case.revision.number,
                    "case_sha256":case.sha256,"impact":impact}),
                )
            }
            Self::Inventory { input } => Original::read(root, &input, None)?.inventory(),
        }
    }
}

fn start(
    root: &RepositoryRoot,
    id: String,
    title: String,
    subject: String,
    goal: String,
) -> Result<Value> {
    identifier(&id, "id")?;
    for (name, value) in [("title", &title), ("subject", &subject), ("goal", &goal)] {
        bounded_nonempty(value, name, MAX_TEXT_BYTES)?;
    }
    let document = CaseDocument {
        format: FORMAT.into(),
        case: Header {
            id,
            title,
            subject,
            root_goal: "G1".into(),
            modules: vec![],
            revision: Revision {
                number: 1,
                predecessor_sha256: None,
            },
        },
        nodes: vec![Node {
            id: "G1".into(),
            kind: NodeKind::Goal,
            statement: goal,
            module: None,
            status: Status::Planned,
            undeveloped: true,
            uninstantiated: false,
            claim_kind: Some(ClaimKind::DesignGoal),
            pcx_claim: None,
            evidence: None,
            away: None,
            defeated: false,
            claim_point: None,
            cites: None,
        }],
        links: vec![],
        authority_boundary: AuthorityBoundary {
            domain_acceptance: false,
            external_authority: false,
        },
    };
    let text = pretty(&document)?;
    let checked = check(
        root,
        Path::new(""),
        document,
        text.len(),
        sha256_digest(text.as_bytes()).to_string(),
        &mut set::EvidenceFiles::default(),
    )?;
    Ok(proposal(&checked, text))
}

fn proposal(checked: &Checked, text: String) -> Value {
    let case = &checked.document.case;
    let mut result = json!({"case_id":case.id,"revision":case.revision.number,
        "predecessor_sha256":case.revision.predecessor_sha256,"case_sha256":checked.sha256,
        "byte_len":text.len(),"complete":checked.complete,"challenges":checked.challenges});
    if let Some(fields) = result.as_object_mut() {
        fields.insert("case_json".into(), Value::String(text));
    }
    result
}

fn check(
    root: &RepositoryRoot,
    key: &Path,
    doc: CaseDocument,
    len: usize,
    digest: String,
    files: &mut set::EvidenceFiles,
) -> Result<Checked> {
    if len > MAX_DOCUMENT_BYTES || doc.format != FORMAT {
        return Err(reject("case", "use a critx.assurance-case/2 document within 1 MiB").into());
    }
    let checked = validate_with(doc, key, digest, |_, path, expected, _| {
        match files.read(root, path)? {
            Some((digest, len)) if digest == expected => Ok(Some(len)),
            Some(_) => Err(ToolingError::StaleOutputs(vec![super::key_text(path)])),
            None => Err(ToolingError::missing_artifact(path)),
        }
    })?;
    Ok(checked)
}

#[derive(Clone, Copy)]
enum RevisionKind {
    Edit,
    Challenge,
}

struct Original {
    checked: Checked,
    len: usize,
    files: set::EvidenceFiles,
    // The Studio serializer omits false by default. Keep explicitly authored fields.
    explicit_false: BTreeSet<String>,
}

impl Original {
    fn read(root: &RepositoryRoot, input: &str, expected: Option<&str>) -> Result<Self> {
        portable_key(input)?;
        let key = Path::new(input);
        let (_, bytes) = root.read(key, MAX_DOCUMENT_BYTES)?;
        let actual = critx_wire::sha256_hex(&bytes);
        if let Some(digest) = expected {
            let raw = digest.strip_prefix("sha256:").unwrap_or(digest);
            let expected = Sha256Hex::parse(raw)
                .map_err(|_wire| reject("expected_sha256", "supply the checked case SHA-256"))?;
            if expected != actual {
                return Err(ToolingError::StaleOutputs(vec![input.into()]).into());
            }
        }
        let value = set::object(&bytes, input)?;
        let explicit_false = ["nodes", "links"]
            .into_iter()
            .flat_map(|key| {
                value
                    .get(key)
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
            })
            .filter(|item| item.get("defeated").and_then(Value::as_bool) == Some(false))
            .filter_map(|item| item.get("id")?.as_str().map(str::to_owned))
            .collect();
        let doc = serde_json::from_value(value)
            .map_err(|_schema| reject(input, "expected a closed assurance case"))?;
        let mut files = set::EvidenceFiles::default();
        let checked = check(
            root,
            key,
            doc,
            bytes.len(),
            format!("sha256:{actual}"),
            &mut files,
        )?;
        Ok(Self {
            checked,
            len: bytes.len(),
            files,
            explicit_false,
        })
    }

    fn encode(&self, next: &CaseDocument, location: &str) -> Result<String> {
        if self.explicit_false.is_empty() {
            return Ok(pretty(next)?);
        }
        let mut value = serde_json::to_value(next)
            .map_err(|_encode| reject(location, "cannot encode successor"))?;
        for key in ["nodes", "links"] {
            for item in value
                .get_mut(key)
                .and_then(Value::as_array_mut)
                .into_iter()
                .flatten()
            {
                if item
                    .get("id")
                    .and_then(Value::as_str)
                    .is_some_and(|id| self.explicit_false.contains(id))
                    && let Some(fields) = item.as_object_mut()
                {
                    fields.insert("defeated".into(), false.into());
                }
            }
        }
        Ok(pretty(&value)?)
    }

    fn successor(
        mut self,
        root: &RepositoryRoot,
        next: CaseDocument,
        targets: &BTreeSet<String>,
        kind: RevisionKind,
    ) -> Result<Value> {
        let (location, pin_bindings) = match kind {
            RevisionKind::Edit => ("changes", true),
            RevisionKind::Challenge => ("challenge", false),
        };
        let text = self.encode(&next, location)?;
        let before = &self.checked;
        let after = check(
            root,
            &before.case_key,
            next,
            text.len(),
            sha256_digest(text.as_bytes()).to_string(),
            &mut self.files,
        )?;
        edit::guard(before, &after, pin_bindings)
            .map_err(|message| edit_error(location, message))?;
        let mut result = proposal(&after, text);
        if let Some(fields) = result.as_object_mut() {
            fields.insert(
                "predecessor_revision".into(),
                before.document.case.revision.number.into(),
            );
            fields.insert(
                "impact".into(),
                Value::Array(impact::local(Some(before), &after, targets)?),
            );
            fields.insert(
                "nodes".into(),
                collection_diff(&before.document.nodes, &after.document.nodes, |n| &n.id),
            );
            fields.insert(
                "links".into(),
                collection_diff(&before.document.links, &after.document.links, |l| &l.id),
            );
        }
        Ok(result)
    }

    fn inventory(&self) -> Result<Value> {
        let case = &self.checked;
        let key = super::key_text(&case.case_key);
        let mut seen = BTreeSet::new();
        let mut entries = Vec::new();
        for (name, len, digest) in std::iter::once((&key, self.len, &case.sha256))
            .chain(case.bindings.iter().map(|b| (&b.key, b.bytes, &b.sha256)))
            .chain(case.citations.iter().map(|b| (&b.key, b.bytes, &b.sha256)))
        {
            if seen.insert(name) {
                entries.push(Bytes {
                    key: portable_key(name)?,
                    byte_len: len as u64,
                    sha256: Sha256Hex::parse(digest.trim_start_matches("sha256:"))
                        .map_err(|_wire| reject(name, "invalid checked digest"))?,
                });
            }
        }
        let bytes = inventory_bytes(&entries, &Limits::default()).map_err(|_wire| {
            reject(
                "inventory",
                "use distinct portable keys within the inventory file and byte limits",
            )
        })?;
        Ok(serde_json::from_slice(&bytes)
            .map_err(|_json| reject("inventory", "cannot encode inventory"))?)
    }
}

#[cfg(test)]
mod tests {
    use super::Request;
    use crate::RepositoryRoot;
    use serde_json::{Value, json};
    use std::{error::Error, fs};

    #[test]
    fn refreshed_set_reopens_an_exact_challenged_member_without_changing_the_predecessor()
    -> Result<(), Box<dyn Error>> {
        use super::set;
        use critx_wire::sha256_hex;
        use std::path::Path;
        let dir = tempfile::tempdir()?;
        let root = RepositoryRoot::open_absolute(dir.path())?;
        let first = Request::New {
            id: "Adapter".into(),
            title: "Replay".into(),
            subject: "Tracker".into(),
            goal: "No repeat advances recovery.".into(),
        }
        .run(&root);
        let text = first
            .record
            .get("case_json")
            .and_then(Value::as_str)
            .ok_or("case")?;
        let member = |key: &str, text: &str| json!({"id":"Adapter","key":key,"byte_len":text.len(),"sha256":sha256_hex(text.as_bytes())});
        fs::write(dir.path().join("first.json"), text)?;
        let save = |output| super::save_projection(&root, Path::new("first.json"), output);
        let projection = save("projection.json");
        assert_eq!(projection.exit_code, 0, "{}", projection.text());
        assert_eq!(
            fs::read_to_string(dir.path().join("projection.json"))?,
            format!("{}\n", projection.record)
        );
        assert_eq!(save("first.json").exit_code, 2);
        assert_eq!(save("../outside.json").exit_code, 2);
        let descriptor =
            json!({"format":set::FORMAT,"root":"Adapter","cases":[member("first.json",text)]});
        fs::write(dir.path().join("set.json"), descriptor.to_string())?;
        let plan = set::plan(&root, Path::new("set.json"))?;
        let argument = Request::Challenge {
            input: "first.json".into(),
            target: "G1".into(),
            id: "CG1".into(),
            statement: "A repeated observation can carry a fresh packet number.".into(),
            expected_sha256: plan
                .pointer("/cases/0/case_sha256")
                .and_then(Value::as_str)
                .map(str::to_owned),
        }
        .run(&root);
        let next = argument
            .record
            .get("case_json")
            .and_then(Value::as_str)
            .ok_or("challenge")?;
        fs::write(dir.path().join("next.json"), next)?;
        let draft = crate::assurance_case::inspect(&root, Path::new("next.json"))?;
        assert_eq!(draft.get("complete"), Some(&json!(false)));
        assert_eq!(
            draft.get("open_challenges"),
            Some(&json!(["challenges-CG1"]))
        );
        let request = json!({"format":set::REFRESH_FORMAT,"set":"set.json","sha256":plan.get("set_sha256"),
            "revisions":[member("next.json",next)]});
        fs::write(dir.path().join("refresh.json"), request.to_string())?;
        let revised = set::refresh(&root, Path::new("refresh.json"))?;
        fs::write(
            dir.path().join("revised.json"),
            revised
                .get("set_json")
                .and_then(Value::as_str)
                .ok_or("descriptor")?,
        )?;
        let reopened = set::check(&root, Path::new("revised.json"))?;
        assert_eq!(
            reopened.get("open"),
            Some(&json!([{"case":"Adapter","node":"CG1"},{"case":"Adapter","node":"G1"}]))
        );
        assert_eq!(
            reopened.pointer("/cases/0/case_sha256"),
            argument.record.get("case_sha256")
        );
        assert_eq!(
            set::check(&root, Path::new("set.json"))?.get("open"),
            Some(&json!([{"case":"Adapter","node":"G1"}]))
        );
        Ok(())
    }

    #[test]
    fn exact_changes_limits_and_privileged_or_stale_edits() -> Result<(), Box<dyn Error>> {
        let dir = tempfile::tempdir()?;
        let root = RepositoryRoot::open_absolute(dir.path())?;
        let first = Request::New {
            id: "replay".into(),
            title: "Replay".into(),
            subject: "Tracker".into(),
            goal: "No repeat advances recovery.".into(),
        }
        .run(&root);
        let text = first
            .record
            .get("case_json")
            .and_then(Value::as_str)
            .ok_or("case")?;
        assert!(!dir.path().join("case.json").exists());
        fs::write(dir.path().join("case.json"), text)?;
        let attack = |target: &str, id: &str| Request::Challenge {
            input: "case.json".into(),
            target: target.into(),
            id: id.into(),
            statement: "Packet numbers hide repeats.".into(),
            expected_sha256: None,
        };
        let edit = |bytes: &[u8], expected_sha256| -> Result<_, Box<dyn Error>> {
            fs::write(dir.path().join("changes.json"), bytes)?;
            Ok(Request::Edit {
                input: "case.json".into(),
                changes: "changes.json".into(),
                expected_sha256,
            }
            .run(&root))
        };
        let updates: Vec<_> = (1..=16).map(|i|json!({"op":"update","id":"G1","statement":format!("No advance after packet {i}.")})).collect();
        let mut bytes = serde_json::to_vec(&updates)?;
        bytes.resize(65536, b' ');
        let revised = edit(&bytes, None)?;
        assert_eq!(revised.exit_code, 0, "{}", revised.text());
        let next: Value = serde_json::from_str(
            revised
                .record
                .get("case_json")
                .and_then(Value::as_str)
                .ok_or("successor")?,
        )?;
        assert_eq!(
            next.pointer("/nodes/0/statement"),
            Some(&json!("No advance after packet 16."))
        );
        assert_eq!(
            edit(&bytes, Some("0".repeat(64)))?
                .record
                .pointer("/error/code"),
            Some(&json!("stale_outputs"))
        );
        bytes.push(b' ');
        assert_eq!(edit(&bytes, None)?.exit_code, 2);
        let many = vec![json!({"op":"update","id":"G1","statement":"No advance."}); 17];
        assert_eq!(edit(&serde_json::to_vec(&many)?, None)?.exit_code, 2);
        assert_eq!(attack("G1", "G1").run(&root).exit_code, 2);
        assert_eq!(attack("G1", &"x".repeat(65)).run(&root).exit_code, 2);
        let challenged = attack("G1", "CG1").run(&root);
        let text = challenged
            .record
            .get("case_json")
            .and_then(Value::as_str)
            .ok_or("challenge")?;
        fs::write(dir.path().join("case.json"), text)?;
        assert_eq!(attack("G1", "challenges-CG1").run(&root).exit_code, 2);
        for bad in [
            "[]",
            r#"[{"op":"remove","id":"CG1"}]"#,
            r#"[{"op":"remove","id":"challenges-CG1"}]"#,
            r#"[{"op":"move","id":"challenges-CG1","from":"G1","to":"CG1"}]"#,
            r#"[{"op":"update","id":"CG1","id":"G1","statement":"Forged"}]"#,
            r#"[{"op":"update","id":"CG1","statement":"Forged","status":"supported"}]"#,
            r#"[{"op":"update","id":"CG1","statement":"Forged","status":null}]"#,
            r#"[{"op":"update","id":"CG1","statement":"Forged","defeated":true}]"#,
            r#"[{"op":"update","id":"CG1","statement":"Forged","external_authority":true}]"#,
            r#"[{"op":"add","kind":"solution","id":"F","statement":"Forged","link":"L","parent":"CG1","evidence":{"path":"private"}}]"#,
            r#"[{"op":"module","id":"M","title":"Imported"}]"#,
            r#"[{"op":"point","id":"CG1"}]"#,
        ] {
            let refused = edit(bad.as_bytes(), None)?;
            assert_eq!(refused.exit_code, 2, "{bad}");
            assert!(refused.record.get("case_json").is_none());
        }
        assert_eq!(fs::read_to_string(dir.path().join("case.json"))?, text);
        #[cfg(feature = "cli")]
        assert_eq!(
            attack("G1", "CG2")
                .save(&root, "case.json")
                .record
                .pointer("/error/code"),
            Some(&json!("io_error"))
        );
        Ok(())
    }
}
