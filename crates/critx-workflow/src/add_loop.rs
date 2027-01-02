//! Assurance-driven design gates and the producer's offline handoff.
//! Only the protocol codec seals a declaration. No path here invokes an examiner or a runner.
pub(crate) mod capture;
pub mod evidence;
mod files;
mod graph;
mod policy_gen;
mod transform;

use crate::{
    RepositoryRoot, ToolingError,
    assurance_case::set::add::{self, Argument},
    lifecycle::{Result, input_key, store},
    terminal,
};
use critx_protocol::{
    self as protocol,
    add::{AddAuthorityBoundary, AddBundle, AddGateRow, AddGateStatus, AddTraceSummary},
};
use critx_wire::{Bytes, Key, Limits, RecordRef};
use files::Reader;
use protocol::review;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

const BUNDLE: &str = "add-bundle.json";
const INVENTORY: &str = "inventory.json";
const LOCK: &str = "critx-guidelines.lock";
const CASE: &str = "assurance-case.json";
const AUTHORITY: AddAuthorityBoundary = AddAuthorityBoundary {
    domain_acceptance: false,
    release_authorized: false,
};

/// Shared CLI and MCP options. Input names are portable workspace keys.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(feature = "cli", derive(clap::Args))]
#[cfg_attr(
    feature = "mcp",
    derive(rmcp::schemars::JsonSchema),
    schemars(crate = "rmcp::schemars")
)]
pub struct Inputs {
    /// Case or set descriptor (default assurance-case.json).
    #[cfg_attr(feature = "cli", arg(long, value_name = "PATH"))]
    case: Option<String>,
    /// Repository graph (default .critx/repo-graph.json).
    #[cfg_attr(feature = "cli", arg(long, value_name = "PATH"))]
    graph: Option<String>,
    /// Architectural overlay (default .critx/repo-graph.overlay.json if present).
    #[cfg_attr(feature = "cli", arg(long, value_name = "PATH"))]
    graph_overlay: Option<String>,
    /// Policy lock (default critx-guidelines.lock).
    #[cfg_attr(feature = "cli", arg(long, value_name = "PATH"))]
    lock: Option<String>,
    /// Infrastructure inventory or its containing directory.
    #[cfg_attr(feature = "cli", arg(long, value_name = "PATH"))]
    infra: Option<String>,
    /// Include saved review or critic verdict records.
    #[serde(default)]
    #[cfg_attr(feature = "cli", arg(long, value_name="PATH", num_args=1..))]
    review: Vec<String>,
    /// Permit sealing a design argument without current delivery-unit judgments.
    #[serde(default)]
    #[cfg_attr(feature = "cli", arg(long))]
    allow_design_only: bool,
    /// Refresh the graph in memory for check or on disk for bundle.
    #[serde(default)]
    #[cfg_attr(feature = "cli", arg(long))]
    auto_graph: bool,
    /// Supply "J-DEFERRED: rationale" when no transformation applies.
    #[cfg_attr(feature = "cli", arg(long, value_name = "NOTE"))]
    defer_transform: Option<String>,
    /// Optional `critx.test-discovery/1` manifest to summarize alongside requirement traces.
    #[cfg_attr(feature = "cli", arg(long, value_name = "FILE"))]
    discovery: Option<String>,
    /// Optional `critx.examination/1` artifact to summarize obligation outcomes.
    #[cfg_attr(feature = "cli", arg(long, value_name = "FILE"))]
    examination: Option<String>,
}

/// Inputs for deterministic `critx-cert-policy/1` and `critx.inventory/1` generation.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(feature = "cli", derive(clap::Args))]
#[cfg_attr(
    feature = "mcp",
    derive(rmcp::schemars::JsonSchema),
    schemars(crate = "rmcp::schemars", extend(
        "anyOf" = [
            {"required":["requirements"],"properties":{"requirements":{"type":"string"}}},
            {"required":["deployment"],"properties":{"deployment":{"type":"string"}}},
            {"required":["case"],"properties":{"case":{"type":"string"}}}
        ]
    ))
)]
pub struct PolicyInputs {
    /// Fresh output directory for generated `policy.json`, `inventory.json`, and staged originals.
    #[cfg_attr(feature = "cli", arg(long, value_name = "NEW_DIR"))]
    pub output: String,
    /// Requirements or plan file (`critx-plan/1`, `regen.requirement-set/1`, or external format with `--from`).
    #[cfg_attr(feature = "cli", arg(long, value_name = "FILE"))]
    pub requirements: Option<String>,
    /// Deployment manifest to normalize via `ReGen` into `workload.json` (`critx.workload-spec/2`).
    #[cfg_attr(feature = "cli", arg(long, value_name = "FILE"))]
    pub deployment: Option<String>,
    /// Assurance case (`critx.assurance-case/2`) to bind structure, evidence, completeness, and `Sn*` paths.
    #[cfg_attr(feature = "cli", arg(long, value_name = "FILE"))]
    pub case: Option<String>,
    /// Source format for `--requirements` (`rst-needs`, `reqif`, `needs-json`, `sysml`, `sysml-json`) or `--deployment` (`compose`, `k8s`, `pod`, `nixos`, `quadlet`, `ansible`, `terraform`, `puppet`, `chef`, `salt`).
    #[cfg_attr(feature = "cli", arg(long, value_name = "FMT"))]
    pub from: Option<String>,
    /// Optional Sphinx-Needs TOML configuration when importing `rst-needs` requirements via `ReGen`.
    #[cfg_attr(feature = "cli", arg(long, value_name = "FILE"))]
    pub needs_config: Option<String>,
    /// Optional requirement mapping JSON when importing external requirements via `ReGen`.
    #[cfg_attr(feature = "cli", arg(long, value_name = "FILE"))]
    pub mapping: Option<String>,
    /// Explicit absolute path to the `regen` executable (CLI only; refused over MCP).
    #[cfg_attr(feature = "cli", arg(long, value_name = "ABS_PATH"))]
    #[cfg_attr(feature = "mcp", schemars(skip))]
    pub regen: Option<String>,
}

/// Actions exposed by both transports.
#[derive(Debug, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
#[cfg_attr(feature = "cli", derive(clap::Subcommand))]
#[cfg_attr(feature = "mcp", derive(rmcp::schemars::JsonSchema), schemars(crate = "rmcp::schemars", extend("type" = "object")))]
pub enum Request {
    /// Check all six Guidelines gates without writing.
    Check(Inputs),
    /// Seal original files and their inventory into a new directory.
    Bundle {
        #[cfg_attr(feature = "cli", arg(long, value_name = "NEW_DIR"))]
        output: String,
        #[cfg_attr(feature = "cli", arg(long))]
        id: Option<String>,
        #[serde(flatten)]
        #[cfg_attr(feature = "cli", command(flatten))]
        inputs: Inputs,
    },
    /// Summarize the workspace or verify a frozen directory offline.
    Status {
        #[cfg_attr(feature = "cli", arg(long, value_name = "DIR"))]
        bundle: Option<String>,
        #[cfg_attr(feature = "cli", arg(long, value_name = "FILE"))]
        discovery: Option<String>,
        #[cfg_attr(feature = "cli", arg(long, value_name = "FILE"))]
        examination: Option<String>,
    },
    /// Supply at least one of requirements, deployment or case to generate a policy and inventory.
    Policy(PolicyInputs),
}

impl Request {
    #[must_use]
    pub const fn command(&self) -> &'static str {
        match self {
            Self::Check(_) => "add.check",
            Self::Bundle { .. } => "add.bundle",
            Self::Status { .. } => "add.status",
            Self::Policy(_) => "add.policy",
        }
    }

    /// Return the same structured result and refusal semantics for both transports.
    #[must_use]
    pub fn execute(&self, root: &RepositoryRoot, mcp: bool) -> (Value, u8) {
        let (mut value, code) = match self.dispatch(root, mcp) {
            Ok(value) => {
                let code = u8::from(value.get("ok") != Some(&Value::Bool(true)));
                (value, code)
            }
            Err(error) => (refusal(self.command(), error), 2),
        };
        if let Some(fields) = value.as_object_mut() {
            fields.insert("command".into(), self.command().into());
            fields.insert("authority_boundary".into(), json!(AUTHORITY));
        }
        (value, code)
    }

    fn dispatch(&self, root: &RepositoryRoot, mcp: bool) -> Result<Value> {
        let mut remaining = Limits::default().artifacts.max_total_bytes;
        let reader = Reader::new(root, &mut remaining);
        match self {
            Self::Check(inputs) => inputs.evaluate(&reader, None, None),
            Self::Bundle { inputs, output, id } => {
                if let Some(id) = id {
                    critx_wire::validate_identifier(id, "/id")?;
                    if matches!(id.as_str(), "." | "..") {
                        return Err("invalid bundle identifier".into());
                    }
                }
                let destination = files::directory(root, output, mcp)?;
                files::require_empty(&destination)?;
                inputs.evaluate(&reader, Some(&destination), id.as_deref())
            }
            Self::Status {
                bundle: Some(dir),
                discovery,
                examination,
            } => files::status(
                &files::directory(root, dir, mcp)?,
                discovery.as_deref(),
                examination.as_deref(),
                &reader,
            ),
            Self::Status {
                bundle: None,
                discovery,
                examination,
            } => workspace_status(&reader, discovery.as_deref(), examination.as_deref()),
            Self::Policy(inputs) => {
                let destination = files::directory(root, &inputs.output, mcp)?;
                files::require_empty(&destination)?;
                policy_gen::generate(inputs, &reader, &destination, mcp)
            }
        }
    }
}

type Error = Box<dyn std::error::Error + Send + Sync>;

fn normalize(error: Error) -> Error {
    match error.downcast::<critx_wire::WireError>() {
        Ok(wire) => Box::new(protocol::Refusal::from(*wire)),
        Err(other) => other,
    }
}

fn is_limit(error: &Error) -> bool {
    matches!(
        error.downcast_ref::<ToolingError>(),
        Some(ToolingError::LimitExceeded { .. })
    ) || error
        .downcast_ref::<protocol::Refusal>()
        .is_some_and(|r| r.code == critx_wire::Code::Limit)
}

fn refusal(command: &str, error: Error) -> Value {
    let error = normalize(error);
    let mut at = json!({"pointer":""});
    let mut code = json!("invalid_input");
    let mut next = json!("Check input paths, record formats and byte bindings.");
    if let Some(r) = error.downcast_ref::<protocol::Refusal>() {
        at = crate::lifecycle::refusal_location(r);
        code = json!(r.code);
        next = json!(r.next);
    } else if let Some(e) = error.downcast_ref::<ToolingError>() {
        match e {
            ToolingError::LimitExceeded {
                path,
                budget,
                observed,
                ceiling,
            } => {
                at = json!({"key":path,"pointer":format!("/limits/{budget}"),"budget":budget,
                    "observed":observed,"ceiling":ceiling});
            }
            ToolingError::InvalidDocument { path, reason } => {
                at = json!({"key":path,"pointer":""});
                if *reason == add::SET_LOCATION {
                    next = json!(add::SET_LOCATION);
                }
            }
            ToolingError::SymlinkRejected { path } => {
                at = json!({"key":path,"pointer":""});
                next = json!("Select a path without symbolic links.");
            }
            _ => {}
        }
    } else if let Some(e) = error.downcast_ref::<crate::lifecycle::Located>() {
        at = json!({"key": e.key, "pointer": e.pointer});
    } else if let Some(e) = error.downcast_ref::<crate::repo_graph::GraphError>() {
        code = json!(e.code);
        let mut location = serde_json::Map::from_iter([
            ("key".into(), json!(e.location)),
            ("pointer".into(), json!("")),
        ]);
        if let Some(fields) = e.details.as_object() {
            location.extend(fields.clone());
        }
        at = Value::Object(location);
        next = json!(e.next);
    }
    if is_limit(&error) {
        code = json!("limit_exceeded");
        next = json!("Reduce the selection to fit the indicated limit.");
    }
    crate::lifecycle::refused(command, code, terminal::line(error), at, next)
}

// A quick inventory of prerequisites. Stale input detection belongs to an explicit check.
fn workspace_status(
    reader: &Reader<'_>,
    discovery: Option<&str>,
    examination: Option<&str>,
) -> Result<Value> {
    use crate::repo_graph::{DEFAULT_GRAPH_REL, DEFAULT_OVERLAY_REL, RepoGraph};
    let root = reader.root;
    let (lock, version) = policy(reader, LOCK)?;
    let mut missing = Vec::new();
    for key in [CASE, DEFAULT_GRAPH_REL, LOCK] {
        if present(root, key)? {
            root.require_file(Path::new(key))?;
        } else {
            missing.push(key);
        }
    }
    let mut result = json!({
        "ok":missing.is_empty() && lock.is_some(),
        "policy_version":version, "missing":missing, "overlay_present":present(root, DEFAULT_OVERLAY_REL)?,
        "gates_checked":false, "next":"critx-workflow add check --auto-graph"
    });
    evidence::attach_selected_or_default(reader, discovery, examination, true, &mut result)?;
    if (result.get("test_discovery").is_some() || result.get("examination").is_some())
        && present(root, DEFAULT_GRAPH_REL)?
        && let Ok(graph_bytes) = reader.bounded(&input_key(DEFAULT_GRAPH_REL)?, 16 * 1024 * 1024)
        && let Ok(parsed_graph) = RepoGraph::decode(&graph_bytes, &Limits::default())
    {
        evidence::attach_trace(
            &mut result,
            evidence::summarize_requirement_trace(&parsed_graph),
        )?;
    }
    Ok(result)
}

fn present(root: &RepositoryRoot, name: &str) -> Result<bool> {
    input_key(name)?;
    Ok(root.resolve(Path::new(name))?.try_exists()?)
}

fn record(reader: &Reader<'_>, name: &str) -> Result<(RecordRef, Vec<u8>)> {
    let key = input_key(name)?;
    let bytes = reader.regular(&key)?;
    let json = reader.json(&bytes)?;
    let format = json
        .get("format")
        .and_then(Value::as_str)
        .ok_or("missing record format")?;
    Ok((store::bind(key, &bytes, format), bytes))
}

fn binding(r: &RecordRef) -> Bytes {
    Bytes {
        key: r.key.clone(),
        byte_len: r.byte_len,
        sha256: r.sha256.clone(),
    }
}

fn gate(id: &str, pass: bool, mut evidence: Vec<Bytes>, remedy: &str) -> AddGateRow {
    evidence.sort_by(|a, b| a.key.cmp(&b.key));
    evidence.dedup();
    AddGateRow {
        rule_id: format!("CX-ADD-{id}"),
        status: if pass {
            AddGateStatus::Pass
        } else {
            AddGateStatus::Unmet
        },
        evidence,
        note: (!pass).then(|| remedy.to_owned()),
    }
}

fn argument(reader: &Reader<'_>, name: &str) -> Result<(Option<RecordRef>, Argument)> {
    if !present(reader.root, name)? {
        return Ok((None, Argument::default()));
    }
    let key = input_key(name)?;
    let body = reader.bounded(&key, add::MAX_BYTES)?;
    let doc = reader.json(&body)?;
    let format = doc
        .get("format")
        .and_then(Value::as_str)
        .ok_or("missing argument format")?;
    if format == crate::assurance_case::FORMAT {
        // CERT's standalone reader uses a tighter per-container selection
        // limit than the linked-set reader or the authoring commands.
        let mut pending = vec![&doc];
        while let Some(value) = pending.pop() {
            match value {
                Value::Array(items) => {
                    files::bound(name, "json/max_container_entries", items.len() as u64, 256)?;
                    pending.extend(items);
                }
                Value::Object(fields) => {
                    files::bound(name, "json/max_container_entries", fields.len() as u64, 256)?;
                    pending.extend(fields.values());
                }
                _ => {}
            }
        }
    }
    let record = store::bind(key, &body, format);
    let mut argument = match add::inspect(reader, &record, &body) {
        Ok(facts) => facts,
        Err(ToolingError::MissingArtifact(_) | ToolingError::StaleOutputs(_)) => {
            Argument::default()
        }
        Err(error) => return Err(error.into()),
    };
    argument.evidence.push(binding(&record));
    Ok((Some(record), argument))
}

#[derive(Default)]
struct Reviews {
    records: Vec<RecordRef>,
    evidence: Vec<Bytes>,
    approved: u64,
    originals: BTreeSet<Key>,
    required: BTreeSet<Key>,
    covered: BTreeSet<Key>,
    objections: u64,
    blocked: u64,
}

impl Reviews {
    fn select(&mut self, argument: &Argument, case: Option<&RecordRef>, lock: Option<&Bytes>) {
        self.originals.extend(case.map(|r| r.key.clone()));
        self.originals.extend(lock.map(|b| b.key.clone()));
        self.required.extend(
            argument
                .evidence
                .iter()
                .chain(lock)
                .map(|pin| pin.key.clone()),
        );
    }

    fn candidate(&self) -> bool {
        !self.required.is_empty()
            && self.required.is_subset(&self.covered)
            && self.blocked == 0
            && self.objections == 0
            && self.approved == self.records.len() as u64
    }

    fn describe(&self, result: &mut Value, verified: bool) {
        let candidate = verified && self.candidate();
        result["readiness_scope"] = json!(if !verified {
            "unverified"
        } else if candidate {
            "candidate_delivery"
        } else {
            "design_only"
        });
        result["review_coverage"] = json!({"supplied_reviews":self.records.len(),"approved_reviews":self.approved,
            "required_units": self.required.len(),
            "covered_units": self.required.intersection(&self.covered).count(),
            "missing_subjects": self.required.difference(&self.covered).take(20).collect::<Vec<_>>(),
            "candidate_review_satisfied":candidate});
    }

    fn passes(&self, argument: &Argument) -> bool {
        argument.challenges + self.approved > 0
            && argument.unresolved == 0
            && self.objections == 0
            && self.blocked == 0
    }

    fn inspect(&mut self, reader: &Reader<'_>, record: &RecordRef, body: &[u8]) -> Result<()> {
        let limits = Limits::default();
        match record.format.as_str() {
            protocol::CriticVerdict::FORMAT => {
                let protocol::Record::CriticVerdict(v) =
                    protocol::decode(&record.format, body, &limits)?
                else {
                    return Err("expected critic verdict".into());
                };
                if v.verdict == protocol::Verdict::Approve {
                    self.approved += 1;
                } else {
                    self.objections += 1;
                }
            }
            review::FORMAT => {
                let saved = review::decode(body, &limits)?;
                let blocking = saved
                    .remarks
                    .iter()
                    .any(|r| r.severity == review::Severity::Blocking);
                let delivery = saved.purpose == review::Purpose::DeliveredChange;
                let clean = !saved.judgements.is_empty()
                    && saved
                        .judgements
                        .iter()
                        .all(|j| j.verdict == review::Verdict::Clean);
                let mut covered = BTreeSet::new();
                if (blocking || delivery || clean)
                    && !check_review(reader, &saved, self, clean, &mut covered)?
                {
                    self.blocked += 1;
                } else if clean {
                    self.approved += 1;
                    self.covered.extend(covered);
                }
            }
            _ => return Err("expected a review or critic verdict".into()),
        }
        self.evidence.push(binding(record));
        Ok(())
    }
}

// Propagate a rejection's actor through disposition references once. The
// protocol separately decides whether each reference closes the same issue.
fn rejecting_actors(saved: &review::Review) -> BTreeMap<&str, &str> {
    let mut dependents = BTreeMap::<_, Vec<_>>::new();
    let mut pending = Vec::new();
    for d in &saved.dispositions {
        match &d.action {
            review::Action::Reject { .. } => pending.push((d, d.actor.as_str())),
            review::Action::Resolve {
                support: review::Resolution::Disposition(id),
                ..
            } => {
                dependents.entry(id.as_str()).or_default().push(d);
            }
            _ => {}
        }
    }
    let mut actors = BTreeMap::new();
    while let Some((d, actor)) = pending.pop() {
        actors.insert(d.remark.as_str(), actor);
        if let Some(children) = dependents.remove(d.id.as_str()) {
            pending.extend(children.into_iter().map(|child| (child, actor)));
        }
    }
    actors
}

fn witness_keys(saved: &review::Review) -> BTreeSet<&Key> {
    saved
        .subjects
        .iter()
        .chain(&saved.baselines)
        .map(|s| &s.original.key)
        .chain(crate::lifecycle::anchor_revisions(saved).map(|b| &b.key))
        .chain(
            saved
                .edits
                .iter()
                .flat_map(|e| [&e.before.key, &e.after.key]),
        )
        .chain(saved.evidence.iter().map(review::Evidence::key))
        .chain(saved.origins.iter().map(|o| &o.source.key))
        .collect()
}

// A source inventory can name a document by its logical subject path while
// the review preserves that revision under a different key. Include any
// additional inventory members under their own keys and check their pins.
fn source_members(
    reader: &Reader<'_>,
    saved: &review::Review,
    bodies: &crate::lifecycle::Bodies,
    evidence: &mut Vec<Bytes>,
) -> Result<bool> {
    let limits = Limits::default();
    let mut nodes = limits.json.max_nodes;
    let mut seen = BTreeSet::new();
    let retained = store::artifacts(bodies)?;
    let aliases: BTreeSet<_> = saved
        .subjects
        .iter()
        .chain(&saved.baselines)
        .map(|s| (&s.path, s.original.byte_len, &s.original.sha256))
        .chain(saved.edits.iter().flat_map(|edit| {
            [&edit.before, &edit.after].map(|b| (&edit.document, b.byte_len, &b.sha256))
        }))
        .chain(saved.units.iter().map(|u| {
            let b = &u.anchor.revision;
            (&u.subject, b.byte_len, &b.sha256)
        }))
        .chain(saved.remarks.iter().map(|r| {
            let b = &r.anchor.revision;
            (&r.anchor.document, b.byte_len, &b.sha256)
        }))
        .collect();
    let mut extra = BTreeMap::new();
    for origin in &saved.origins {
        if !seen.insert(&origin.source.key) {
            continue;
        }
        let rows = match critx_wire::read_bound_inventory_with_budget(
            &origin.source,
            &retained,
            &limits,
            &mut nodes,
        )
        .map_err(protocol::Refusal::from)
        {
            Ok(rows) => rows,
            Err(e) if e.code == critx_wire::Code::Limit => return Err(e.into()),
            Err(_) => return Ok(false),
        };
        for pin in rows {
            if aliases.contains(&(&pin.key, pin.byte_len, &pin.sha256)) {
                continue;
            }
            if bodies.contains_key(&pin.key) {
                if retained.bind_bytes(&pin).is_err() {
                    return Ok(false);
                }
                continue;
            }
            if let Some(previous) = extra.get(&pin.key) {
                if previous != &pin {
                    return Ok(false);
                }
                continue;
            }
            files::bound(
                "reviews",
                "artifacts/max_files",
                (bodies.len() + extra.len() + 1) as u64,
                limits.artifacts.max_files as u64,
            )?;
            if !present(reader.root, pin.key.as_str())?
                || Bytes::of(pin.key.clone(), &reader.regular(&pin.key)?) != pin
            {
                return Ok(false);
            }
            extra.insert(pin.key.clone(), pin);
        }
    }
    evidence.extend(extra.into_values());
    Ok(true)
}

fn check_review(
    reader: &Reader<'_>,
    saved: &review::Review,
    reviews: &mut Reviews,
    clean: bool,
    covered: &mut BTreeSet<Key>,
) -> Result<bool> {
    // Inventories name logical subjects. The saved revisions name their
    // retained originals, which may have different keys (e.g. after an edit).
    let mut keys = witness_keys(saved);
    let judged: BTreeSet<_> = saved.judgements.iter().map(|j| &j.origin).collect();
    let mut records = saved
        .origins
        .iter()
        .filter(|o| clean && judged.contains(&o.id))
        .filter_map(|o| o.agent.as_ref())
        .flat_map(|a| a.run.iter().chain(&a.route_receipt));
    keys.extend(records.clone().map(|r| &r.key));
    let evidence = &mut reviews.evidence;
    files::bound(
        "reviews",
        "artifacts/max_files",
        keys.len() as u64,
        Limits::default().artifacts.max_files as u64,
    )?;
    let mut bodies = crate::lifecycle::Bodies::new();
    for key in keys {
        if !present(reader.root, key.as_str())? {
            return Ok(false);
        }
        let bytes = reader.regular(key)?;
        evidence.push(Bytes::of(key.clone(), &bytes));
        bodies.insert(key.clone(), bytes);
    }
    if !source_members(reader, saved, &bodies, evidence)? {
        return Ok(false);
    }
    let witnesses = store::artifacts(&bodies)?;
    if records.any(|r| witnesses.bind(r).is_err()) {
        return Ok(false);
    }
    let delivery = saved.purpose == review::Purpose::DeliveredChange;
    // The logical path can differ from the retained original. Like CERT,
    // take originals only from the case, lock and observed graph.
    let subjects: BTreeMap<_, _> = saved
        .subjects
        .iter()
        .filter(|s| reviews.originals.contains(&s.original.key))
        .map(|s| (&s.path, &s.original))
        .collect();
    let selected = saved
        .units
        .iter()
        .filter(|u| subjects.get(&u.subject).copied() == Some(&u.anchor.revision));
    let requirements = if delivery {
        if clean
            && (selected.count() != saved.units.len() || !current_units(reader, saved, evidence)?)
        {
            return Ok(false);
        }
        // ADD has no independent diff baseline. Only whole-file judgments
        // count towards the required delivery population.
        review::derive_requirements((&saved.subjects, &witnesses), None, &[])?
    } else {
        review::Requirements {
            units: selected.cloned().map(Into::into).collect(),
        }
    };
    let budget = usize::try_from(reader.remaining()).unwrap_or(usize::MAX);
    let report = match review::check_with_budget(saved, &witnesses, &requirements, budget) {
        Ok(report) => report,
        Err(e) if e.code == critx_wire::Code::Limit => return Err(e.into()),
        Err(_) => return Ok(false),
    };
    if delivery {
        for required in &requirements.units {
            if !report.unjudged.contains_key(&required.unit.id) {
                covered.insert(subject_key(&required.unit.subject)?);
            }
        }
    } else if clean && report.current.len() != saved.judgements.len() {
        return Ok(false);
    }
    Ok(blockers_closed(saved, &report))
}

fn blockers_closed(saved: &review::Review, report: &review::Coverage<'_>) -> bool {
    let blocking = saved
        .remarks
        .iter()
        .filter(|m| m.severity == review::Severity::Blocking);
    let candidates: BTreeSet<_> = saved
        .dispositions
        .iter()
        .filter(|d| {
            !matches!(
                d.action,
                review::Action::Accept | review::Action::Defer { .. }
            )
        })
        .map(|d| &d.remark)
        .collect();
    if blocking.clone().any(|m| !candidates.contains(&m.id)) {
        return false;
    }
    let closed = review::closed_remarks(report, |a, b| {
        a.text == b.text && a.kind == b.kind && a.criterion == b.criterion && a.anchor == b.anchor
    });
    let rejecting = rejecting_actors(saved);
    let origins: BTreeMap<_, _> = saved
        .origins
        .iter()
        .map(|o| (&o.id, o.actor.as_str()))
        .collect();
    blocking.into_iter().all(|m| {
        closed.contains(m.id.as_str())
            && rejecting
                .get(m.id.as_str())
                .is_none_or(|actor| origins.get(&m.origin) == Some(actor))
    })
}

fn subject_key(key: &Key) -> Result<Key> {
    let path = key.as_str();
    input_key(path.strip_prefix("repo/").unwrap_or(path))
}

// A plan critic can challenge the design. Delivery credit needs judgments
// on the saved units and the corresponding bytes at their logical paths.
fn current_units(
    reader: &Reader<'_>,
    saved: &review::Review,
    evidence: &mut Vec<Bytes>,
) -> Result<bool> {
    let mut checked = BTreeMap::new();
    for unit in &saved.units {
        let revision = &unit.anchor.revision;
        if !saved.judgements.iter().any(|j| {
            j.unit == unit.id
                && j.revision == *revision
                && j.item_sha256 == unit.item_sha256
                && j.verdict == review::Verdict::Clean
        }) {
            return Ok(false);
        }
        let key = subject_key(&unit.subject)?;
        let pin = match checked.entry(key) {
            std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::btree_map::Entry::Vacant(entry) => {
                let key = entry.key();
                if !present(reader.root, key.as_str())? {
                    return Ok(false);
                }
                let bytes = Bytes::of(key.clone(), &reader.regular(key)?);
                evidence.push(bytes.clone());
                entry.insert(bytes)
            }
        };
        if pin.sha256 != revision.sha256 || pin.byte_len != revision.byte_len {
            return Ok(false);
        }
    }
    Ok(!saved.units.is_empty())
}

fn inspect_reviews(reader: &Reader<'_>, selected: &[String], reviews: &mut Reviews) -> Result<()> {
    let mut keys: BTreeSet<_> = selected.iter().cloned().collect();
    // Only shared verdicts are discovered. Private work journals require explicit selection.
    for dir in [".critx", ".critx/critics", ".critx/verdicts"] {
        for name in files::json_files(reader, dir)? {
            if dir != ".critx" || name.contains("verdict") || name.contains("critic") {
                keys.insert(name);
            } else if name != crate::repo_graph::DEFAULT_GRAPH_REL
                && name != crate::repo_graph::DEFAULT_OVERLAY_REL
            {
                let body = reader.regular(&input_key(&name)?)?;
                match reader.json(&body) {
                    Ok(doc)
                        if doc.get("format").and_then(Value::as_str)
                            == Some(protocol::CriticVerdict::FORMAT) =>
                    {
                        keys.insert(name);
                    }
                    Err(e) if e.code == critx_wire::Code::Limit => return Err(e.into()),
                    _ => {}
                }
            }
        }
    }
    for key in keys {
        let (record, body) = record(reader, &key)?;
        if record.format != protocol::CriticVerdict::FORMAT && !selected.contains(&key) {
            continue;
        }
        reviews.inspect(reader, &record, &body)?;
        reviews.records.push(record);
    }
    Ok(())
}

fn policy(reader: &Reader<'_>, name: &str) -> Result<(Option<Bytes>, Option<String>)> {
    if !present(reader.root, name)? {
        return Ok((None, None));
    }
    let key = input_key(name)?;
    let body = reader.regular(&key)?;
    let lock = reader.json(&body)?;
    let version = lock.get("version").and_then(Value::as_str);
    let valid = supported(version)
        && lock.get("commit").and_then(Value::as_str).is_some_and(|s| {
            matches!(s.len(), 40 | 64) && s.bytes().all(|c| c.is_ascii_hexdigit())
        })
        && ["inventory_sha256", "policy_sha256"].iter().all(|field| {
            lock.get(field)
                .and_then(Value::as_str)
                .is_some_and(|s| critx_wire::Sha256Hex::parse(s).is_ok())
        })
        && lock.get("working_tree").is_none_or(Value::is_boolean);
    Ok((
        valid.then(|| Bytes::of(key, &body)),
        version.map(str::to_owned),
    ))
}

fn supported(version: Option<&str>) -> bool {
    version.is_some_and(|s| {
        semver::Version::parse(s).is_ok_and(|v| v >= semver::Version::new(1, 3, 0))
    })
}

impl Inputs {
    fn attach_evidence(
        &self,
        reader: &Reader<'_>,
        result: &mut Value,
        trace: Option<Value>,
    ) -> Result<()> {
        evidence::attach_selected_or_default(
            reader,
            self.discovery.as_deref(),
            self.examination.as_deref(),
            true,
            result,
        )?;
        if (result.get("test_discovery").is_some() || result.get("examination").is_some())
            && let Some(trace_graph) = trace
        {
            evidence::attach_trace(result, trace_graph)?;
        }
        Ok(())
    }

    fn evaluate(
        &self,
        reader: &Reader<'_>,
        destination: Option<&Path>,
        id: Option<&str>,
    ) -> Result<Value> {
        let (lock, version) = policy(reader, self.lock.as_deref().unwrap_or(LOCK))?;
        let (case, argument) = argument(reader, self.case.as_deref().unwrap_or(CASE))?;
        let mut reviews = Reviews::default();
        reviews.select(&argument, case.as_ref(), lock.as_ref());
        let mut graph = graph::assess(reader, self, destination, &mut reviews)?;
        inspect_reviews(reader, &self.review, &mut reviews)?;
        graph.trace.unresolved_challenges = argument.unresolved + reviews.objections;
        let challenged = reviews.passes(&argument);
        reviews.evidence.extend(case.iter().map(binding));
        let infra = files::infra(reader, self.infra.as_deref())?;
        let (transformations, transform) = transform::assess(
            reader,
            case.as_ref(),
            &infra,
            self.defer_transform.as_deref(),
            graph.pending.as_ref().map(|g| g.key.as_str()),
        )?;
        let mut separation = infra.evidence;
        separation.extend(lock.iter().cloned());
        let policy_ok = lock.is_some();
        let scope_ok = destination.is_none() || self.allow_design_only || reviews.candidate();
        let mut gates = vec![
            gate(
                "CLAIM-FIRST",
                argument.bounded,
                argument.evidence,
                "Supply a checked root goal, context and assumption with current local evidence.",
            ),
            gate(
                "CHALLENGE",
                challenged,
                std::mem::take(&mut reviews.evidence),
                "Record a challenge and resolve every open objection.",
            ),
            graph.gate,
            transform,
            gate(
                "SEPARATION",
                policy_ok && infra.valid,
                separation,
                "Pin Guidelines 1.3.0 or later with commit, policy_sha256 and inventory_sha256 and verify any infrastructure inventory.",
            ),
        ];
        // A design may be verified even when the requested delivery scope is unavailable.
        let ok = gates.iter().all(|row| row.status != AddGateStatus::Unmet);
        let ready = scope_ok && ok;
        gates.push(gate(
            "BUNDLE-GATE",
            ready,
            Vec::new(),
            if scope_ok {
                "Resolve the unmet gates before sealing."
            } else {
                "Cover the missing delivery subjects with current clean judgments or use --allow-design-only to seal design evidence."
            },
        ));
        gates.sort_by(|a, b| a.rule_id.cmp(&b.rule_id));
        let all_pass = gates.iter().all(|row| row.status == AddGateStatus::Pass);
        let mut result = json!({"ok":ready, "all_gates_pass":all_pass, "policy_version":version,
            "trace_summary":graph.trace, "gates":gates});
        reviews.describe(&mut result, ok);
        self.attach_evidence(reader, &mut result, graph.requirement_trace)?;
        if !ready {
            return Ok(result);
        }
        let bundle = AddBundle {
            format: AddBundle::FORMAT.to_owned(),
            id: id.unwrap_or("add").to_owned(),
            revision: argument.revision.try_into()?,
            policy_version: version.ok_or("missing policy version")?,
            guidelines_lock: lock.ok_or("missing policy lock")?,
            assurance_case: case.ok_or("missing argument")?,
            repo_graph: graph.record.ok_or("missing graph")?,
            repo_graph_overlay: graph.overlay,
            trace_summary: graph.trace,
            transformations,
            infra_inventory: infra.record,
            reviews: reviews.records,
            gates,
            authority_boundary: AUTHORITY,
        };
        // Preflight even a read-only check, including key collisions and the protocol size limit.
        let encoded = bundle.encode()?;
        let entries = files::entries(&bundle, &encoded)?;
        let inventory = critx_wire::inventory_bytes(&entries, &Limits::default())?;
        reader.json(&encoded)?;
        reader.json(&inventory)?;
        if let Some(dir) = destination {
            files::publish(reader, graph.pending, dir, &entries, &encoded, &inventory)?;
            files::describe(&mut result, dir, entries.len(), &encoded, &inventory);
        }
        Ok(result)
    }
}

#[test]
fn empty_workspace_lists_the_six_blockers_without_creating_a_graph() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = RepositoryRoot::open_absolute(&tmp.path().canonicalize()?)?;
    let request = Request::Check(Inputs::default());
    let (value, code) = request.execute(&root, true);
    assert_eq!(code, 1);
    let rows = value
        .get("gates")
        .and_then(Value::as_array)
        .ok_or("missing gates")?;
    assert_eq!(rows.len(), 6);
    assert!(
        rows.iter()
            .all(|row| row.get("status").and_then(Value::as_str) == Some("unmet"))
    );
    assert!(!tmp.path().join(".critx").exists());
    Ok(())
}
