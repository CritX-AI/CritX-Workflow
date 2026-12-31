//! GSN assurance cases: inspect, plan, fold and project one `critx.assurance-case/2`
//! document (or an earlier `critx.assurance-case/1` one, read as it always was).
//!
//! A case argues a root Goal down through Strategies to Solutions, each of which
//! binds one evidence file by SHA-256, and marks every gap as an undeveloped
//! Goal. Inspection verifies structure, byte bindings and projection feasibility.
//! It does not decide truth or sufficiency. Planning turns each
//! undeveloped Goal into a Mission Contract skeleton for the next iteration;
//! folding turns recorded evidence back into Solutions and a new revision;
//! projection draws the case as a ReGen diagram book. Nothing is written: every
//! produced document is returned inside the record.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Component, Path, PathBuf};

use critx_wire::{parse_unique_json, sha256_digest};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::assertion_admission::{ClaimKind, EvidenceKind, assertion_support_compatible};
use crate::workspace::{ByteSource, bounded_nonempty, identifier, reject, valid_digest};
use crate::{RepositoryRoot, ToolingError};

/// Claim points as review items, the completion rule and revision differences.
pub mod claim_review;
mod edit;
/// Develop a single argument and trace its consumers.
pub mod gsn;
mod impact;
/// Check and develop a bound set of related /2 cases.
pub mod set;
#[cfg(feature = "review")]
pub(crate) mod studio;
pub use claim_review::{
    COMPLETION_RULE, ClaimPointItem, RecordedJudgement, claim_point_items, review_completion,
    revision_diff,
};

/// The case format.
pub const FORMAT: &str = "critx.assurance-case/2";
/// The earlier case format: no claim points, evidence classes or Context
/// citations. It is still read, checked, folded, drawn and compared as before.
pub const FORMAT_V1: &str = "critx.assurance-case/1";
/// The format of a fold request.
pub const FOLD_FORMAT: &str = "critx.assurance-case-fold/1";
const INSPECT_FORMAT: &str = "critx.assurance-case-inspect/1";
const PLAN_FORMAT: &str = "critx.assurance-case-plan/1";
const FOLD_RESULT_FORMAT: &str = "critx.assurance-case-fold-result/1";
const PROJECTION_FORMAT: &str = "critx.assurance-case-projection/1";
const MAX_DOCUMENT_BYTES: usize = 1024 * 1024;
const MAX_EVIDENCE_BYTES: usize = 8 * 1024 * 1024;
const MAX_ITEMS: usize = 1024;
const MAX_TEXT_BYTES: usize = 4096;
/// Artifacts one Context cites.
const MAX_CITES: usize = 64;
const MAX_PATH_BYTES: usize = 512;
/// What `unsupported_by_defeat` and `elements_unsupported_by_defeat` count, the same in CERT.
const UNSUPPORTED_BY_DEFEAT: &str = "elements of the main argument that would be supported if no defeat took effect and are not supported with them";
const SEMANTICS: &str = "argument structure and exact local byte bindings only; the truth or sufficiency of an argument, domain acceptance and authority are not established";

/// One GSN element kind.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, Eq, PartialEq, Hash, Ord, PartialOrd)]
#[serde(rename_all = "snake_case")]
pub enum NodeKind {
    Goal,
    Strategy,
    Solution,
    Context,
    Assumption,
    Justification,
    AwayGoal,
    Module,
}

impl NodeKind {
    const ALL: [Self; 8] = [
        Self::Goal,
        Self::Strategy,
        Self::Solution,
        Self::Context,
        Self::Assumption,
        Self::Justification,
        Self::AwayGoal,
        Self::Module,
    ];

    const fn name(self) -> &'static str {
        match self {
            Self::Goal => "goal",
            Self::Strategy => "strategy",
            Self::Solution => "solution",
            Self::Context => "context",
            Self::Assumption => "assumption",
            Self::Justification => "justification",
            Self::AwayGoal => "away_goal",
            Self::Module => "module",
        }
    }

    const fn contextual(self) -> bool {
        matches!(self, Self::Context | Self::Assumption | Self::Justification)
    }
}

/// The recorded state of one element.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Planned,
    InProgress,
    Supported,
    Challenged,
    Unknown,
    NotRun,
}

/// The PCX support dimension a Solution's evidence offers.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Dimension {
    SchemaValidated,
    EvidenceLinked,
    FormallyProved,
    ObservedExecution,
    IndependentlyReviewed,
}

impl Dimension {
    fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "schema_validated" => Self::SchemaValidated,
            "evidence_linked" => Self::EvidenceLinked,
            "formally_proved" => Self::FormallyProved,
            "observed_execution" => Self::ObservedExecution,
            "independently_reviewed" => Self::IndependentlyReviewed,
            _ => return None,
        })
    }

    /// The evidence kind recorded evidence of this dimension is folded as.
    /// Only an observed execution is observed evidence: a schema validation or
    /// an evidence link is a record about an artifact's structure, folded as
    /// design evidence, so it never closes an observed or formal Goal.
    const fn evidence_kind(self) -> EvidenceKind {
        match self {
            Self::FormallyProved => EvidenceKind::Formal,
            Self::IndependentlyReviewed => EvidenceKind::Review,
            Self::ObservedExecution => EvidenceKind::Observed,
            Self::SchemaValidated | Self::EvidenceLinked => EvidenceKind::Design,
        }
    }
}

/// A GSN relationship: SupportedBy and InContextOf (Table 1:2-2) and the
/// dialectic Challenges (Table 1:6-2).
#[derive(Clone, Copy, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum LinkKind {
    SupportedBy,
    InContextOf,
    Challenges,
}

/// The class of evidence a Solution cites: a technical check of a stated
/// property, a human review record or an authored design record. Human
/// judgement belongs in confidence arguments at claim points; the rest is
/// verified technically.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, Eq, PartialEq, Ord, PartialOrd)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceClass {
    TechnicalCheck,
    HumanReview,
    DesignRecord,
}

impl EvidenceClass {
    pub(crate) const ALL: [Self; 3] = [Self::TechnicalCheck, Self::HumanReview, Self::DesignRecord];

    /// The format's spelling.
    pub const fn name(self) -> &'static str {
        match self {
            Self::TechnicalCheck => "technical_check",
            Self::HumanReview => "human_review",
            Self::DesignRecord => "design_record",
        }
    }

    /// Whether evidence of `kind` may be of this class: a technical check is
    /// observed, formal or design evidence (a linked check source, a schema
    /// validation); a human review record is review evidence; an authored
    /// design record is design, research or synthetic evidence.
    pub(crate) const fn admits(self, kind: EvidenceKind) -> bool {
        match self {
            Self::TechnicalCheck => matches!(
                kind,
                EvidenceKind::Observed | EvidenceKind::Formal | EvidenceKind::Design
            ),
            Self::HumanReview => matches!(kind, EvidenceKind::Review),
            Self::DesignRecord => matches!(
                kind,
                EvidenceKind::Design | EvidenceKind::Research | EvidenceKind::Synthetic
            ),
        }
    }

    /// The class recorded evidence of `kind` in `dimension` is folded as when
    /// the request names none.
    pub(crate) const fn folded(kind: EvidenceKind, dimension: Dimension) -> Self {
        match (kind, dimension) {
            (EvidenceKind::Review, _) => Self::HumanReview,
            (EvidenceKind::Observed | EvidenceKind::Formal, _)
            | (EvidenceKind::Design, Dimension::SchemaValidated) => Self::TechnicalCheck,
            _ => Self::DesignRecord,
        }
    }
}

/// A GSN Assurance Claim Point (1:5): a solid-square decorator on a
/// SupportedBy or InContextOf relationship, or on a Solution or Context,
/// saying that a separate confidence argument argues the confidence in that
/// relationship or in the artefact the element references.
#[derive(Clone, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub(crate) struct ClaimPoint {
    /// The claim point's own identifier (1:5.2.3), shown beside its square.
    id: String,
    /// The Goal of the case that states the confidence argument, or the Away
    /// Goal standing for that argument's goal in another module.
    confidence: String,
}

#[allow(clippy::trivially_copy_pass_by_ref)]
const fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct CaseDocument {
    format: String,
    case: Header,
    nodes: Vec<Node>,
    links: Vec<Link>,
    authority_boundary: AuthorityBoundary,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Header {
    id: String,
    title: String,
    subject: String,
    root_goal: String,
    revision: Revision,
    modules: Vec<Module>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Revision {
    number: u32,
    predecessor_sha256: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
struct Module {
    id: String,
    title: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
struct Node {
    id: String,
    kind: NodeKind,
    statement: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    module: Option<String>,
    status: Status,
    undeveloped: bool,
    uninstantiated: bool,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        serialize_with = "claim_kind_field"
    )]
    claim_kind: Option<ClaimKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pcx_claim: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    evidence: Option<Evidence>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    away: Option<Away>,
    /// GSN Defeated decorator (1:6.2.4).
    #[serde(default, skip_serializing_if = "is_false")]
    defeated: bool,
    /// A claim point on the element: only a Solution or Context (1:5.2.2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    claim_point: Option<ClaimPoint>,
    /// The artifacts a Context references, each bound by SHA-256 (/2 only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cites: Option<Vec<Cite>>,
}

/// One artifact a Context references: a case-relative path and its digest.
#[derive(Clone, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
struct Cite {
    path: String,
    sha256: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
struct Evidence {
    path: String,
    sha256: String,
    #[serde(serialize_with = "evidence_kind_field")]
    kind: EvidenceKind,
    dimension: Dimension,
    /// Exactly one evidence class (required in /2, absent in /1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    class: Option<EvidenceClass>,
    /// The property a technical check checks, and only for a technical check.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    property: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
struct Away {
    module: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    goal: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
struct Link {
    id: String,
    kind: LinkKind,
    from: String,
    /// A node, or for a challenge also a link.
    to: String,
    /// GSN Defeated decorator (1:6.2.4).
    #[serde(default, skip_serializing_if = "is_false")]
    defeated: bool,
    /// A claim point on a SupportedBy or InContextOf relationship (1:5.2.1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    claim_point: Option<ClaimPoint>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct AuthorityBoundary {
    domain_acceptance: bool,
    external_authority: bool,
}

/// One Solution's checked binding: the case-relative path, the root-relative
/// key it resolved to, and the exact bytes' length.
#[derive(Clone, Debug, Serialize)]
struct Binding {
    solution: String,
    path: String,
    key: String,
    sha256: String,
    bytes: usize,
    #[serde(serialize_with = "evidence_kind_field")]
    kind: EvidenceKind,
    dimension: Dimension,
    #[serde(skip_serializing_if = "Option::is_none")]
    class: Option<EvidenceClass>,
}

/// One artifact a Context cites, as the check bound it.
#[derive(Clone, Debug, Serialize)]
struct CiteBinding {
    context: String,
    path: String,
    key: String,
    sha256: String,
    bytes: usize,
}

/// One claim point as the check derives it: where it stands and the
/// confidence argument it names.
#[derive(Clone, Debug, Serialize)]
pub(crate) struct ClaimPointPlacement {
    /// The claim point's identifier.
    pub id: String,
    /// `relationship` or `element`.
    pub on: &'static str,
    /// The relationships or the element it decorates: several SupportedBy
    /// relationships of one Goal when it spans them (GSN 1:5.3.5).
    pub targets: Vec<String>,
    /// The element the decorated relationships leave, or the decorated element.
    pub subject: String,
    /// The Goal or Away Goal stating its confidence argument.
    pub confidence: String,
    /// For an Away Goal, the module holding the confidence argument.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub module: Option<String>,
    /// The identifier as GSN shows it: `CP1`, or `CP1[Module]` (1:5.2.3).
    pub label: String,
}

/// The format's spelling of a claim kind; the shared admission enum stays as its proofs bind it.
pub(crate) const fn claim_kind_name(kind: ClaimKind) -> &'static str {
    match kind {
        ClaimKind::DesignGoal => "design_goal",
        ClaimKind::Hypothesis => "hypothesis",
        ClaimKind::Observed => "observed",
        ClaimKind::Formal => "formal",
    }
}

/// The format's spelling of an evidence kind.
pub(crate) const fn evidence_kind_name(kind: EvidenceKind) -> &'static str {
    match kind {
        EvidenceKind::Research => "research",
        EvidenceKind::Design => "design",
        EvidenceKind::Observed => "observed",
        EvidenceKind::Formal => "formal",
        EvidenceKind::Synthetic => "synthetic",
        EvidenceKind::Review => "review",
    }
}

/// The format's spelling of a support dimension.
pub(crate) const fn dimension_name(dimension: Dimension) -> &'static str {
    match dimension {
        Dimension::SchemaValidated => "schema_validated",
        Dimension::EvidenceLinked => "evidence_linked",
        Dimension::FormallyProved => "formally_proved",
        Dimension::ObservedExecution => "observed_execution",
        Dimension::IndependentlyReviewed => "independently_reviewed",
    }
}

#[allow(clippy::ref_option, clippy::trivially_copy_pass_by_ref)]
fn claim_kind_field<S: serde::Serializer>(
    kind: &Option<ClaimKind>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    match kind {
        Some(kind) => serializer.serialize_str(claim_kind_name(*kind)),
        None => serializer.serialize_none(),
    }
}

#[allow(clippy::trivially_copy_pass_by_ref)]
fn evidence_kind_field<S: serde::Serializer>(
    kind: &EvidenceKind,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(evidence_kind_name(*kind))
}

/// A checked case: the document, its exact bytes' digest and every binding.
#[derive(Debug)]
struct Checked {
    document: CaseDocument,
    goal_support: BTreeMap<String, bool>,
    supported_strategies: BTreeSet<String>,
    case_key: PathBuf,
    sha256: String,
    bindings: Vec<Binding>,
    /// Goals with no supported-by child, which are therefore undeveloped.
    undeveloped_goals: Vec<String>,
    undeveloped_strategies: Vec<String>,
    /// Every challenge with what it targets and its derived status.
    challenges: Vec<Challenge>,
    defeated_elements: Vec<String>,
    defeated_links: Vec<String>,
    /// Elements of the main argument a defeat leaves without support.
    unsupported_by_defeat: Vec<String>,
    /// Nodes an open challenge targets, and nodes that are defeated: the fold adds no support there.
    blocked: BTreeSet<String>,
    /// No gap, no open challenge and no defeat in the main argument.
    complete: bool,
    /// Every claim point, in document order (elements first, then relationships).
    claim_points: Vec<ClaimPointPlacement>,
    /// Every artifact a Context cites, bound by its bytes.
    citations: Vec<CiteBinding>,
}

/// One GSN challenge (1:6) as the check derives it.
#[derive(Clone, Debug, Serialize)]
struct Challenge {
    id: String,
    from: String,
    to: String,
    /// `element` or `relationship`.
    target: &'static str,
    /// `open` (from a counter-goal neither supported nor undeveloped, or
    /// undecided), `defeated` (the challenge or its source is defeated) or
    /// `defeating` (in force against a defeated target); see `Dialectic`.
    status: &'static str,
}

/// Resolve `value`, relative to the directory `base` (a root-relative
/// directory), to a root-relative key. Leading `..` components are allowed;
/// a key that leaves the root is refused.
pub(crate) fn resolve_beneath(
    base: &Path,
    value: &str,
    field: &str,
) -> Result<PathBuf, ToolingError> {
    bounded_nonempty(value, field, MAX_PATH_BYTES)?;
    let mut parts = Vec::new();
    for component in base.components() {
        if let Component::Normal(name) = component {
            parts.push(
                name.to_str()
                    .ok_or_else(|| reject(field, "path base is not UTF-8"))?,
            );
        }
    }
    for part in value.split('/') {
        match part {
            ".." => {
                if parts.pop().is_none() {
                    return Err(reject(field, "path leaves the root"));
                }
            }
            "" | "." => {
                return Err(reject(
                    field,
                    "path must be relative, without empty or `.` components",
                ));
            }
            // The portable path characters every consumer, the diagram renderer included, admits.
            name if name.bytes().all(|byte| {
                byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'@' | b'+' | b'-')
            }) =>
            {
                parts.push(name);
            }
            _ => {
                return Err(reject(
                    field,
                    "path components use only A-Z a-z 0-9 . _ @ + -",
                ));
            }
        }
    }
    if parts.is_empty() {
        return Err(reject(field, "path names no file"));
    }
    let key = PathBuf::from(parts.join("/"));
    crate::validate_relative_path(&key)?;
    Ok(key)
}

/// An element or link identifier: 1..64 of `A-Z a-z 0-9 _ -`, so every
/// checked case also draws.
fn element_id(value: &str, field: &str) -> Result<(), ToolingError> {
    if value.is_empty()
        || value.len() > 64
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
    {
        return Err(reject(
            field,
            "an element or link id is 1..64 of A-Z a-z 0-9 _ -",
        ));
    }
    Ok(())
}

/// The path of `key`, relative to the root-relative directory `base`.
fn relative_to(base: &Path, key: &Path) -> String {
    let base: Vec<_> = base.components().collect();
    let key: Vec<_> = key.components().collect();
    let common = base
        .iter()
        .zip(&key)
        .take_while(|(left, right)| left == right)
        .count();
    let mut parts: Vec<String> =
        std::iter::repeat_n("..".to_owned(), base.len() - common).collect();
    parts.extend(
        key[common..]
            .iter()
            .map(|part| part.as_os_str().to_string_lossy().into_owned()),
    );
    parts.join("/")
}

fn directory_of(key: &Path) -> PathBuf {
    key.parent().map(Path::to_path_buf).unwrap_or_default()
}

fn key_text(key: &Path) -> String {
    key.to_string_lossy().into_owned()
}

/// A node's member by its position: a refusal names places, never document values.
fn field(index: usize, member: &str) -> String {
    format!("assurance_case.nodes[{index}].{member}")
}

/// An identifier the renderer and the format admit (`[A-Za-z0-9_-]{1,64}`),
/// derived from `text` of the same alphabet: unchanged when it fits, otherwise
/// cut to 55 bytes and closed with `-` and eight hexadecimal digits of its SHA-256.
pub(crate) fn bounded_id(text: &str) -> String {
    const LIMIT: usize = 64;
    if text.len() <= LIMIT {
        return text.to_owned();
    }
    let digest = sha256_digest(text.as_bytes()).to_string();
    let hex = digest.trim_start_matches("sha256:");
    let mut cut = LIMIT - 9;
    while !text.is_char_boundary(cut) {
        cut -= 1;
    }
    format!("{}-{}", &text[..cut], &hex[..8])
}

fn parse_case(input: &Path, bytes: &[u8]) -> Result<CaseDocument, ToolingError> {
    let value = parse_unique_json(bytes).map_err(|_| {
        reject(
            input.display().to_string(),
            "assurance case is malformed or contains duplicate JSON keys",
        )
    })?;
    if !matches!(
        value.get("format").and_then(Value::as_str),
        Some(FORMAT | FORMAT_V1)
    ) {
        return Err(reject(
            input.display().to_string(),
            "unsupported assurance case format",
        ));
    }
    serde_json::from_value(value).map_err(|_| {
        reject(
            input.display().to_string(),
            "assurance case does not match its closed format",
        )
    })
}

fn load(source: &dyn ByteSource, input: &Path) -> Result<Checked, ToolingError> {
    let (_, bytes) = source.read(input, MAX_DOCUMENT_BYTES)?;
    let document = parse_case(input, &bytes)?;
    let sha256 = sha256_digest(&bytes).to_string();
    validate(source, document, input, sha256)
}

/// Every structural rule and every byte binding, over a parsed document.
fn validate(
    source: &dyn ByteSource,
    document: CaseDocument,
    case_key: &Path,
    sha256: String,
) -> Result<Checked, ToolingError> {
    validate_with(document, case_key, sha256, |node, key, digest, place| {
        let (_, bytes) = source.read(key, MAX_EVIDENCE_BYTES)?;
        if sha256_digest(&bytes).as_str() != digest {
            let reason = if node.kind == NodeKind::Solution {
                "the Solution's file does not have the stated SHA-256"
            } else {
                "the cited file does not have the stated SHA-256"
            };
            return Err(reject(place, reason));
        }
        Ok(Some(bytes.len()))
    })
}

/// Set planning can retain a missing or stale citation as work. Only exact
/// bindings enter the checked evidence lists.
#[expect(
    clippy::too_many_lines,
    reason = "J-INTERFACE: retain the single /2 validation order and refusal locations for both binding modes"
)]
fn validate_with(
    document: CaseDocument,
    case_key: &Path,
    sha256: String,
    mut bind: impl FnMut(&Node, &Path, &str, &str) -> Result<Option<usize>, ToolingError>,
) -> Result<Checked, ToolingError> {
    let header = &document.case;
    // Claim points, evidence classes and Context citations are members of /2.
    let v2 = document.format == FORMAT;
    if let Some(index) = document
        .links
        .iter()
        .position(|link| link.claim_point.is_some())
        && !v2
    {
        return Err(reject(
            format!("assurance_case.links[{index}].claim_point"),
            "claim points, evidence classes and Context citations belong to critx.assurance-case/2",
        ));
    }
    identifier(&header.id, "assurance_case.case.id")?;
    bounded_nonempty(&header.title, "assurance_case.case.title", MAX_TEXT_BYTES)?;
    bounded_nonempty(
        &header.subject,
        "assurance_case.case.subject",
        MAX_TEXT_BYTES,
    )?;
    if header.revision.number == 0 {
        return Err(reject(
            "assurance_case.case.revision.number",
            "revision numbers start at 1",
        ));
    }
    match (&header.revision.predecessor_sha256, header.revision.number) {
        (None, 1) => {}
        (Some(digest), number) if number > 1 && valid_digest(digest) => {}
        _ => {
            return Err(reject(
                "assurance_case.case.revision.predecessor_sha256",
                "revision 1 has no predecessor; a later revision names its predecessor's sha256",
            ));
        }
    }
    if document.authority_boundary.domain_acceptance
        || document.authority_boundary.external_authority
    {
        return Err(reject(
            "assurance_case.authority_boundary",
            "an assurance case never establishes domain acceptance or external authority",
        ));
    }
    if document.nodes.is_empty()
        || document.nodes.len() > MAX_ITEMS
        || document.links.len() > MAX_ITEMS
    {
        return Err(reject(
            "assurance_case.nodes",
            "a case has between 1 and 1024 nodes and at most 1024 links",
        ));
    }
    let mut modules = HashSet::new();
    for module in &header.modules {
        identifier(&module.id, "assurance_case.case.modules.id")?;
        bounded_nonempty(
            &module.title,
            "assurance_case.case.modules.title",
            MAX_TEXT_BYTES,
        )?;
        if !modules.insert(module.id.as_str()) {
            return Err(reject(
                "assurance_case.case.modules.id",
                "duplicate module identifier",
            ));
        }
    }

    let mut nodes: HashMap<&str, &Node> = HashMap::new();
    for (index, node) in document.nodes.iter().enumerate() {
        element_id(&node.id, &field(index, "id"))?;
        if nodes.insert(node.id.as_str(), node).is_some() {
            return Err(reject(field(index, "id"), "duplicate node identifier"));
        }
        bounded_nonempty(&node.statement, &field(index, "statement"), MAX_TEXT_BYTES)?;
        if let Some(module) = &node.module
            && !modules.contains(module.as_str())
        {
            return Err(reject(
                field(index, "module"),
                "node names an undeclared module",
            ));
        }
        let goal = node.kind == NodeKind::Goal;
        if goal != node.claim_kind.is_some() {
            return Err(reject(
                field(index, "claim_kind"),
                "a Goal, and only a Goal, declares claim_kind",
            ));
        }
        if let Some(claim) = &node.pcx_claim {
            if !goal {
                return Err(reject(
                    field(index, "pcx_claim"),
                    "only a Goal names a PCX claim",
                ));
            }
            identifier(claim, &field(index, "pcx_claim"))?;
        }
        if (node.kind == NodeKind::Solution) != node.evidence.is_some() {
            return Err(reject(
                field(index, "evidence"),
                "a Solution, and only a Solution, binds evidence",
            ));
        }
        if !v2
            && (node.claim_point.is_some()
                || node.cites.is_some()
                || node.evidence.as_ref().is_some_and(|evidence| {
                    evidence.class.is_some() || evidence.property.is_some()
                }))
        {
            return Err(reject(
                field(index, "claim_point"),
                "claim points, evidence classes and Context citations belong to critx.assurance-case/2",
            ));
        }
        if let Some(cites) = &node.cites {
            if node.kind != NodeKind::Context {
                return Err(reject(
                    field(index, "cites"),
                    "a Context, and only a Context, cites artifacts besides the Solutions' evidence",
                ));
            }
            if cites.is_empty() || cites.len() > MAX_CITES {
                return Err(reject(
                    field(index, "cites"),
                    "a Context cites 1 to 64 artifacts",
                ));
            }
        }
        if let Some(evidence) = &node.evidence
            && v2
        {
            let Some(class) = evidence.class else {
                return Err(reject(
                    field(index, "evidence.class"),
                    "a Solution of a critx.assurance-case/2 case names exactly one evidence class",
                ));
            };
            match (class, &evidence.property) {
                (EvidenceClass::TechnicalCheck, Some(property)) => {
                    bounded_nonempty(property, &field(index, "evidence.property"), MAX_TEXT_BYTES)?;
                }
                (EvidenceClass::TechnicalCheck, None) => {
                    return Err(reject(
                        field(index, "evidence.property"),
                        "a technical check states the property it checks",
                    ));
                }
                (_, Some(_)) => {
                    return Err(reject(
                        field(index, "evidence.property"),
                        "only a technical check states a property",
                    ));
                }
                (_, None) => {}
            }
            if !class.admits(evidence.kind) {
                return Err(reject(
                    field(index, "evidence.class"),
                    "a technical check is observed, formal or design evidence, a human review record review evidence, and an authored design record design, research or synthetic evidence",
                ));
            }
        }
        if node.claim_point.is_some()
            && !matches!(node.kind, NodeKind::Solution | NodeKind::Context)
        {
            return Err(reject(
                field(index, "claim_point"),
                "a claim point decorates a Solution or Context, the elements that reference an artefact (GSN 1:5.2.2), or a SupportedBy or InContextOf relationship",
            ));
        }
        let away = matches!(node.kind, NodeKind::AwayGoal | NodeKind::Module);
        if away != node.away.is_some() {
            return Err(reject(
                field(index, "away"),
                "an Away Goal or Module, and only those, names its module",
            ));
        }
        if let Some(reference) = &node.away {
            identifier(&reference.module, &field(index, "away.module"))?;
            match (node.kind, &reference.goal) {
                (NodeKind::AwayGoal, Some(goal)) => identifier(goal, &field(index, "away.goal"))?,
                (NodeKind::Module, None) => {}
                _ => {
                    return Err(reject(
                        field(index, "away.goal"),
                        "an Away Goal names the goal in its module; a Module names none",
                    ));
                }
            }
        }
        if node.undeveloped && !matches!(node.kind, NodeKind::Goal | NodeKind::Strategy) {
            return Err(reject(
                field(index, "undeveloped"),
                "only a Goal or a Strategy is undeveloped",
            ));
        }
        if node.undeveloped && matches!(node.status, Status::Supported) {
            return Err(reject(
                field(index, "status"),
                "an undeveloped element cannot be supported",
            ));
        }
    }
    let root = nodes.get(header.root_goal.as_str()).ok_or_else(|| {
        reject(
            "assurance_case.case.root_goal",
            "the root goal is not a node",
        )
    })?;
    if root.kind != NodeKind::Goal {
        return Err(reject(
            "assurance_case.case.root_goal",
            "the root goal must be a Goal",
        ));
    }

    // Node and link identifiers form one namespace, so a challenge's target is unambiguous.
    let mut link_ids: HashMap<&str, &Link> = HashMap::new();
    for (index, link) in document.links.iter().enumerate() {
        let place = format!("assurance_case.links[{index}]");
        element_id(&link.id, &format!("{place}.id"))?;
        if nodes.contains_key(link.id.as_str()) {
            return Err(reject(place, "a link identifier is also a node identifier"));
        }
        if link_ids.insert(link.id.as_str(), link).is_some() {
            return Err(reject(place, "duplicate link identifier"));
        }
    }

    let mut children: HashMap<&str, Vec<&str>> = HashMap::new();
    let mut parents: HashMap<&str, Vec<&str>> = HashMap::new();
    let mut challenge_sources: HashSet<&str> = HashSet::new();
    let mut pairs = HashSet::new();
    for (index, link) in document.links.iter().enumerate() {
        let place = format!("assurance_case.links[{index}]");
        let Some(from) = nodes.get(link.from.as_str()) else {
            return Err(reject(place, "a link names a node that does not exist"));
        };
        if !pairs.insert((link.kind as u8, link.from.as_str(), link.to.as_str())) {
            return Err(reject(place, "the same link is declared twice"));
        }
        if link.kind == LinkKind::Challenges {
            // Table 1:6-2 and 1:6.2.6: a goal (also an away goal) or a solution
            // challenges any other element or any other relationship.
            if !matches!(
                from.kind,
                NodeKind::Goal | NodeKind::AwayGoal | NodeKind::Solution
            ) {
                return Err(reject(
                    place,
                    "a challenge runs from a Goal, Away Goal or Solution",
                ));
            }
            if link.to == link.from || link.to == link.id {
                return Err(reject(
                    place,
                    "a challenge targets another element or relationship",
                ));
            }
            if !nodes.contains_key(link.to.as_str()) && !link_ids.contains_key(link.to.as_str()) {
                return Err(reject(
                    place,
                    "a challenge names an element or link that does not exist",
                ));
            }
            challenge_sources.insert(link.from.as_str());
            continue;
        }
        let Some(to) = nodes.get(link.to.as_str()) else {
            return Err(reject(place, "a link names a node that does not exist"));
        };
        match link.kind {
            LinkKind::SupportedBy => {
                // Table 1:2-2, with the Away Goal and Module connections of 1:4.2.
                let admissible = match from.kind {
                    NodeKind::Goal => matches!(
                        to.kind,
                        NodeKind::Goal
                            | NodeKind::Strategy
                            | NodeKind::Solution
                            | NodeKind::AwayGoal
                            | NodeKind::Module
                    ),
                    NodeKind::Strategy => matches!(to.kind, NodeKind::Goal | NodeKind::AwayGoal),
                    _ => false,
                };
                if !admissible {
                    return Err(reject(
                        place,
                        "supported-by runs from a Goal to a Goal, Strategy, Solution, Away Goal or Module, or from a Strategy to a Goal or Away Goal (GSN Table 1:2-2, 1:4.2)",
                    ));
                }
                if from.kind == NodeKind::Goal
                    && to.kind == NodeKind::Solution
                    && let (Some(claim), Some(evidence)) = (from.claim_kind, &to.evidence)
                    && !assertion_support_compatible(claim, evidence.kind, true)
                {
                    return Err(reject(
                        place,
                        "an observed Goal needs observed evidence and a formal Goal formal evidence",
                    ));
                }
                children.entry(&link.from).or_default().push(&link.to);
                parents.entry(&link.to).or_default().push(&link.from);
            }
            LinkKind::InContextOf => {
                if !matches!(from.kind, NodeKind::Goal | NodeKind::Strategy)
                    || !(to.kind.contextual()
                        || matches!(to.kind, NodeKind::AwayGoal | NodeKind::Module))
                {
                    return Err(reject(
                        place,
                        "in-context-of runs from a Goal or Strategy to a Context, Assumption, Justification, Away Goal or Module (GSN Table 1:2-2, 1:4.2)",
                    ));
                }
            }
            LinkKind::Challenges => {}
        }
    }
    // 1:6.3.12: the inference from a goal or strategy to several supporting
    // goals is indivisible; it is challenged through a Strategy, never one leg.
    let goal_like = |id: &str| {
        nodes.get(id).is_some_and(|node| {
            matches!(
                node.kind,
                NodeKind::Goal | NodeKind::AwayGoal | NodeKind::Module
            )
        })
    };
    let joint: HashSet<_> = children
        .iter()
        .filter_map(|(&parent, below)| {
            (below.iter().filter(|id| goal_like(id)).take(2).count() > 1).then_some(parent)
        })
        .collect();
    for (index, link) in document.links.iter().enumerate() {
        if link.kind != LinkKind::Challenges {
            continue;
        }
        if let Some(target) = link_ids.get(link.to.as_str())
            && target.kind == LinkKind::SupportedBy
            && goal_like(&target.to)
            && joint.contains(target.from.as_str())
        {
            return Err(reject(
                format!("assurance_case.links[{index}]"),
                "a challenge to an inference with several supporting goals targets the Strategy that states it; insert a Strategy (GSN 1:6.3.12)",
            ));
        }
    }
    let claim_points = claim_points(header, &document, &nodes)?;
    if parents.contains_key(header.root_goal.as_str()) {
        return Err(reject(
            "assurance_case.case.root_goal",
            "the root goal cannot support another element",
        ));
    }

    // Acyclic supported-by: Kahn's algorithm over the supported-by edges.
    let mut indegree: HashMap<&str, usize> = nodes.keys().map(|id| (*id, 0)).collect();
    for targets in children.values() {
        for target in targets {
            *indegree.entry(target).or_default() += 1;
        }
    }
    let mut ready: Vec<&str> = indegree
        .iter()
        .filter(|(_, count)| **count == 0)
        .map(|(id, _)| *id)
        .collect();
    let mut ordered = Vec::with_capacity(nodes.len());
    while let Some(id) = ready.pop() {
        ordered.push(id);
        for target in children.get(id).into_iter().flatten() {
            let count = indegree.entry(target).or_default();
            *count -= 1;
            if *count == 0 {
                ready.push(target);
            }
        }
    }
    if ordered.len() != nodes.len() {
        return Err(reject(
            "assurance_case.links",
            "the supported-by relation contains a cycle",
        ));
    }

    // Every element hangs off the root: through supported-by and
    // in-context-of from a reached element, and a challenge with its source
    // through the element or relationship it challenges.
    // A confidence argument hangs off the claim point that names it (GSN
    // 1:5.3.1); it is not part of the main argument.
    let reached = impact::reachable(&document, true);
    if let Some(orphan) = document
        .nodes
        .iter()
        .position(|node| !reached.contains(node.id.as_str()))
    {
        return Err(reject(
            field(orphan, "id"),
            "the element is not connected to the root goal",
        ));
    }

    let mut undeveloped_goals = Vec::new();
    let mut undeveloped_strategies = Vec::new();
    for (index, node) in document.nodes.iter().enumerate() {
        let leaf = !children.contains_key(node.id.as_str());
        // A counter-goal (the source of a challenge) may stand without
        // support: its challenge then stays open until it is argued.
        let counter = node.kind == NodeKind::Goal && challenge_sources.contains(node.id.as_str());
        match node.kind {
            NodeKind::Goal | NodeKind::Strategy if leaf && !node.undeveloped && !counter => {
                return Err(reject(
                    field(index, "undeveloped"),
                    "a Goal or Strategy without supported-by children must be solved or marked undeveloped",
                ));
            }
            NodeKind::Goal | NodeKind::Strategy if !leaf && node.undeveloped => {
                return Err(reject(
                    field(index, "undeveloped"),
                    "an element with supported-by children is not undeveloped",
                ));
            }
            NodeKind::Goal if node.undeveloped => undeveloped_goals.push(node.id.clone()),
            NodeKind::Strategy if node.undeveloped => undeveloped_strategies.push(node.id.clone()),
            NodeKind::Strategy => {
                let above = parents.get(node.id.as_str()).map_or(&[][..], Vec::as_slice);
                if above.is_empty()
                    || above
                        .iter()
                        .any(|parent| nodes.get(parent).is_none_or(|n| n.kind != NodeKind::Goal))
                {
                    return Err(reject(
                        field(index, "kind"),
                        "a Strategy sits between a Goal above and Goals below",
                    ));
                }
            }
            NodeKind::Solution
                if !parents.contains_key(node.id.as_str())
                    && !challenge_sources.contains(node.id.as_str()) =>
            {
                return Err(reject(
                    field(index, "kind"),
                    "a Solution supports a Goal or challenges an element or relationship",
                ));
            }
            _ => {}
        }
    }

    // Defeat (1:6.2.4) is recorded by the author; it needs a challenge in force.
    let in_force = |link: &Link| {
        !link.defeated
            && nodes
                .get(link.from.as_str())
                .is_some_and(|node| !node.defeated)
    };
    let dialectic = Dialectic::new(&nodes, &document.links);
    let mut challenges = Vec::new();
    let mut open_targets: HashSet<&str> = HashSet::new();
    for link in document
        .links
        .iter()
        .filter(|link| link.kind == LinkKind::Challenges)
    {
        let status = dialectic.status(link);
        if status == "open" {
            open_targets.insert(&link.to);
        }
        challenges.push(Challenge {
            id: link.id.clone(),
            from: link.from.clone(),
            to: link.to.clone(),
            target: if nodes.contains_key(link.to.as_str()) {
                "element"
            } else {
                "relationship"
            },
            status,
        });
    }
    // Defeat that takes effect: decorated and targeted by a defeating challenge.
    let effective: HashSet<&str> = document
        .nodes
        .iter()
        .map(|node| node.id.as_str())
        .chain(document.links.iter().map(|link| link.id.as_str()))
        .filter(|id| dialectic.effective(id))
        .collect();
    let challenged_in_force: HashSet<&str> = document
        .links
        .iter()
        .filter(|link| link.kind == LinkKind::Challenges && in_force(link))
        .map(|link| link.to.as_str())
        .collect();
    for (index, node) in document.nodes.iter().enumerate() {
        if node.defeated && !challenged_in_force.contains(node.id.as_str()) {
            return Err(reject(
                field(index, "defeated"),
                "a defeated element is the target of a challenge in force (GSN 1:6.3)",
            ));
        }
        if node.status == Status::Supported
            && (node.defeated || open_targets.contains(node.id.as_str()))
        {
            return Err(reject(
                field(index, "status"),
                "a defeated or openly challenged element is not supported",
            ));
        }
    }
    for (index, link) in document.links.iter().enumerate() {
        if link.defeated && !challenged_in_force.contains(link.id.as_str()) {
            return Err(reject(
                format!("assurance_case.links[{index}].defeated"),
                "a defeated relationship is the target of a challenge in force (GSN 1:6.3)",
            ));
        }
    }

    // The main argument: what the root reaches without challenges. Left
    // without support by a defeat: an element of it that would be supported
    // if no defeat took effect and is not supported with them (the same
    // definition CERT counts).
    let main = impact::reachable(&document, false);
    let undefeated = dialectic.undefeated();
    // Prime the support memo from the leaves, including for a chain at
    // the node limit. Challenge statuses are settled before this pass.
    for id in ordered.into_iter().rev() {
        dialectic.supported(id);
        undefeated.supported(id);
    }
    let unsupported_by_defeat: Vec<String> = document
        .nodes
        .iter()
        .filter(|node| main.contains(node.id.as_str()))
        .filter(|node| !dialectic.supported(&node.id) && undefeated.supported(&node.id))
        .map(|node| node.id.clone())
        .collect();
    drop(undefeated);
    // Complete: the root is supported by the one rule the counter-arguments are
    // judged by too, nothing beneath it is defeated, no Goal or Strategy is
    // undeveloped anywhere (an undeveloped counter-goal is a gap like any
    // other), and no challenge is open anywhere.
    let complete = dialectic.supported(&header.root_goal)
        && !document.nodes.iter().any(|node| node.undeveloped)
        && unsupported_by_defeat.is_empty()
        && !challenges
            .iter()
            .any(|challenge| challenge.status == "open");
    let goal_support = document
        .nodes
        .iter()
        .filter(|node| node.kind == NodeKind::Goal)
        .map(|node| (node.id.clone(), dialectic.supported(&node.id)))
        .collect();
    let supported_strategies = document
        .nodes
        .iter()
        .filter(|node| node.kind == NodeKind::Strategy && dialectic.supported(&node.id))
        .map(|node| node.id.clone())
        .collect();
    drop(dialectic);
    let mut blocked: BTreeSet<String> = open_targets.iter().map(|id| (*id).to_owned()).collect();
    blocked.extend(
        document
            .nodes
            .iter()
            .filter(|node| effective.contains(node.id.as_str()))
            .map(|node| node.id.clone()),
    );
    // The record names the defeat that takes effect.
    let defeated_elements = document
        .nodes
        .iter()
        .filter(|node| effective.contains(node.id.as_str()))
        .map(|node| node.id.clone())
        .collect();
    let defeated_links = document
        .links
        .iter()
        .filter(|link| effective.contains(link.id.as_str()))
        .map(|link| link.id.clone())
        .collect();

    // Each Solution's file, relative to the case directory, has exactly its bytes.
    let case_directory = directory_of(case_key);
    let mut bindings = Vec::new();
    for (index, node) in document.nodes.iter().enumerate() {
        let Some(evidence) = &node.evidence else {
            continue;
        };
        if !valid_digest(&evidence.sha256) {
            return Err(reject(
                field(index, "evidence.sha256"),
                "expected sha256:<64 lowercase hexadecimal characters>",
            ));
        }
        let key = resolve_beneath(
            &case_directory,
            &evidence.path,
            &field(index, "evidence.path"),
        )?;
        let Some(bytes) = bind(
            node,
            &key,
            &evidence.sha256,
            &field(index, "evidence.sha256"),
        )?
        else {
            continue;
        };
        bindings.push(Binding {
            solution: node.id.clone(),
            path: evidence.path.clone(),
            key: key_text(&key),
            sha256: evidence.sha256.clone(),
            bytes,
            kind: evidence.kind,
            dimension: evidence.dimension,
            class: evidence.class,
        });
    }
    // Each Context's cited files, relative to the case directory, have exactly their bytes.
    let mut citations = Vec::new();
    for (index, node) in document.nodes.iter().enumerate() {
        for (position, cite) in node.cites.iter().flatten().enumerate() {
            let place = field(index, &format!("cites[{position}]"));
            if !valid_digest(&cite.sha256) {
                return Err(reject(
                    format!("{place}.sha256"),
                    "expected sha256:<64 lowercase hexadecimal characters>",
                ));
            }
            let key = resolve_beneath(&case_directory, &cite.path, &format!("{place}.path"))?;
            let Some(bytes) = bind(node, &key, &cite.sha256, &format!("{place}.sha256"))? else {
                continue;
            };
            citations.push(CiteBinding {
                context: node.id.clone(),
                path: cite.path.clone(),
                key: key_text(&key),
                sha256: cite.sha256.clone(),
                bytes,
            });
        }
    }
    Ok(Checked {
        document,
        goal_support,
        supported_strategies,
        case_key: case_key.to_owned(),
        sha256,
        bindings,
        undeveloped_goals,
        undeveloped_strategies,
        challenges,
        defeated_elements,
        defeated_links,
        unsupported_by_defeat,
        blocked,
        complete,
        claim_points,
        citations,
    })
}

/// Every claim point of the case (GSN 1:5), checked: an identifier, a
/// confidence argument that is a Goal of the case other than the root goal or
/// an Away Goal for a goal in another module, a place on a Solution, a
/// Context, a SupportedBy or an InContextOf relationship, never on one leg
/// below a Strategy (1:5.3.3), and over the support of a Goal on every
/// SupportedBy relationship of that Goal (1:5.3.5). An identifier is unique
/// in the case, except that it spans those SupportedBy relationships.
fn claim_points(
    header: &Header,
    document: &CaseDocument,
    nodes: &HashMap<&str, &Node>,
) -> Result<Vec<ClaimPointPlacement>, ToolingError> {
    let confidence = |point: &ClaimPoint, place: &str| -> Result<Option<String>, ToolingError> {
        element_id(&point.id, &format!("{place}.claim_point.id"))?;
        match nodes.get(point.confidence.as_str()) {
            Some(target)
                if target.kind == NodeKind::Goal && point.confidence != header.root_goal =>
            {
                Ok(None)
            }
            Some(target) if target.kind == NodeKind::AwayGoal => {
                Ok(target.away.as_ref().map(|away| away.module.clone()))
            }
            _ => Err(reject(
                format!("{place}.claim_point.confidence"),
                "a claim point names its confidence argument: a Goal of the case other than the root goal, or an Away Goal for the goal in another module (GSN 1:5.2.3)",
            )),
        }
    };
    let label = |point: &ClaimPoint, module: Option<&String>| match module {
        Some(module) => format!("{}[{module}]", point.id),
        None => point.id.clone(),
    };
    let mut placements: Vec<ClaimPointPlacement> = Vec::new();
    let mut positions = HashMap::new();
    for (index, node) in document.nodes.iter().enumerate() {
        let Some(point) = &node.claim_point else {
            continue;
        };
        let place = format!("assurance_case.nodes[{index}]");
        let module = confidence(point, &place)?;
        if positions.insert(&point.id, placements.len()).is_some() {
            return Err(reject(
                format!("{place}.claim_point.id"),
                "a claim point identifier is unique in the case (GSN 1:5.2.3)",
            ));
        }
        placements.push(ClaimPointPlacement {
            id: point.id.clone(),
            on: "element",
            targets: vec![node.id.clone()],
            subject: node.id.clone(),
            confidence: point.confidence.clone(),
            label: label(point, module.as_ref()),
            module,
        });
    }
    let mut legs: HashMap<_, Vec<_>> = HashMap::new();
    for link in &document.links {
        if link.kind == LinkKind::SupportedBy {
            legs.entry(&link.from).or_default().push(link);
        }
    }
    for (index, link) in document.links.iter().enumerate() {
        let Some(point) = &link.claim_point else {
            continue;
        };
        let place = format!("assurance_case.links[{index}]");
        match link.kind {
            LinkKind::Challenges => {
                return Err(reject(
                    format!("{place}.claim_point"),
                    "a claim point decorates a SupportedBy or InContextOf relationship (GSN 1:5.2.1), not a challenge",
                ));
            }
            LinkKind::SupportedBy if nodes[link.from.as_str()].kind == NodeKind::Strategy => {
                return Err(reject(
                    format!("{place}.claim_point"),
                    "a claim point on one leg below a Strategy is ambiguous; place it on the SupportedBy relationship from the Goal to the Strategy (GSN 1:5.3.3)",
                ));
            }
            _ => {}
        }
        let module = confidence(point, &place)?;
        if link.kind == LinkKind::SupportedBy {
            // 1:5.3.5: over the support of a Goal, one claim point spans every leg.
            let spans = legs
                .remove(&link.from)
                .into_iter()
                .flatten()
                .all(|other| other.claim_point.as_ref() == Some(point));
            if !spans {
                return Err(reject(
                    format!("{place}.claim_point"),
                    "a claim point on the support of a Goal spans every SupportedBy relationship of that Goal (GSN 1:5.3.5)",
                ));
            }
        }
        let position = *positions.entry(&point.id).or_insert(placements.len());
        match placements.get_mut(position) {
            None => placements.push(ClaimPointPlacement {
                id: point.id.clone(),
                on: "relationship",
                targets: vec![link.id.clone()],
                subject: link.from.clone(),
                confidence: point.confidence.clone(),
                label: label(point, module.as_ref()),
                module,
            }),
            Some(other)
                if link.kind == LinkKind::SupportedBy
                    && other.on == "relationship"
                    && other.subject == link.from
                    && other.confidence == point.confidence =>
            {
                other.targets.push(link.id.clone());
            }
            Some(_) => {
                return Err(reject(
                    format!("{place}.claim_point.id"),
                    "a claim point identifier is unique in the case; it spans several relationships only as the SupportedBy relationships of one Goal (GSN 1:5.2.3, 1:5.3.5)",
                ));
            }
        }
    }
    Ok(placements)
}

/// The dialectic of a case (GSN 1:6) under one recursive support rule, which
/// judges the main argument and every counter-argument alike. A Defeated
/// decorator takes effect only when a challenge targeting the item is
/// defeating, and never on a counter-goal neither supported nor undeveloped.
/// An effectively defeated or openly challenged element supports nothing; a
/// Goal or Strategy is supported only through supported-by and in-context-of
/// relationships that are neither effectively defeated nor openly challenged,
/// to elements that are themselves supported. A counter-goal defeats or is
/// defeated only when it is supported that way or marked undeveloped;
/// otherwise its challenge is open. A challenge is defeating only when its
/// source and the challenge itself are neither defeated nor openly challenged
/// and its target is decorated defeated. An Away Goal or Module counts as
/// support, argued in its own module, unless defeated or openly challenged. A
/// cycle met while judging counts as no support.
struct Dialectic<'a> {
    nodes: &'a HashMap<&'a str, &'a Node>,
    links: HashMap<&'a str, &'a Link>,
    /// Supported-by and in-context-of relationships by their source.
    outgoing: HashMap<&'a str, Vec<&'a Link>>,
    /// Challenges by the element or relationship they target.
    against: HashMap<&'a str, Vec<&'a Link>>,
    counters: HashSet<&'a str>,
    statuses: std::cell::RefCell<HashMap<&'a str, Option<&'static str>>>,
    supports: std::cell::RefCell<HashMap<&'a str, Option<bool>>>,
    /// Read the argument as if no defeat took effect (the challenges keep
    /// their statuses), to name what a defeat leaves without support.
    ignore_defeat: bool,
}

impl<'a> Dialectic<'a> {
    fn new(nodes: &'a HashMap<&'a str, &'a Node>, links: &'a [Link]) -> Self {
        let mut outgoing: HashMap<&str, Vec<&Link>> = HashMap::new();
        let mut against: HashMap<&str, Vec<&Link>> = HashMap::new();
        let mut counters = HashSet::new();
        for link in links {
            match link.kind {
                LinkKind::Challenges => {
                    counters.insert(link.from.as_str());
                    against.entry(&link.to).or_default().push(link);
                }
                _ => outgoing.entry(&link.from).or_default().push(link),
            }
        }
        Self {
            nodes,
            links: links.iter().map(|link| (link.id.as_str(), link)).collect(),
            outgoing,
            against,
            counters,
            statuses: std::cell::RefCell::default(),
            supports: std::cell::RefCell::default(),
            ignore_defeat: false,
        }
    }

    /// The same case read as if no defeat took effect, every challenge
    /// keeping the status this reading gave it.
    fn undefeated(&self) -> Self {
        let statuses = self.statuses.borrow().clone();
        Self {
            nodes: self.nodes,
            links: self.links.clone(),
            outgoing: self.outgoing.clone(),
            against: self.against.clone(),
            counters: self.counters.clone(),
            statuses: std::cell::RefCell::new(statuses),
            supports: std::cell::RefCell::default(),
            ignore_defeat: true,
        }
    }

    fn defeated(&self, id: &str) -> bool {
        self.nodes
            .get(id)
            .map(|node| node.defeated)
            .or_else(|| self.links.get(id).map(|link| link.defeated))
            .unwrap_or(false)
    }

    /// Whether the Defeated decorator on `id` takes effect: only when a
    /// challenge targeting it is defeating (a qualified source, neither
    /// openly challenged nor itself defeated).
    fn effective(&self, id: &str) -> bool {
        if self.ignore_defeat || !self.defeated(id) {
            return false;
        }
        // A counter-goal neither supported nor undeveloped is never defeated.
        if let Some(node) = self.nodes.get(id)
            && node.kind == NodeKind::Goal
            && self.is_counter(id)
            && !node.undeveloped
            && !self.argued(id)
        {
            return false;
        }
        self.against.get(id).is_some_and(|challenges| {
            challenges
                .iter()
                .any(|link| self.status(link) == "defeating")
        })
    }

    /// Whether `id` is the source of a challenge.
    fn is_counter(&self, id: &str) -> bool {
        self.counters.contains(id)
    }

    /// Whether an open challenge targets the element or relationship `id`.
    fn openly_challenged(&self, id: &str) -> bool {
        self.against
            .get(id)
            .is_some_and(|challenges| challenges.iter().any(|link| self.status(link) == "open"))
    }

    /// A Goal's or Strategy's own argument, its own defeat and challenges aside.
    fn argued(&self, id: &str) -> bool {
        let node = self.nodes[id];
        let mut supporting = false;
        for link in self.outgoing.get(id).into_iter().flatten() {
            supporting |= link.kind == LinkKind::SupportedBy;
            if self.effective(&link.id)
                || self.openly_challenged(&link.id)
                || !self.supported(&link.to)
            {
                return false;
            }
        }
        !node.undeveloped && supporting
    }

    fn supported(&self, id: &str) -> bool {
        if let Some(known) = self.supports.borrow().get(id) {
            return known.unwrap_or(false);
        }
        self.supports.borrow_mut().insert(self.key(id), None);
        let node = self.nodes[id];
        let value = !self.effective(id)
            && !self.openly_challenged(id)
            && match node.kind {
                NodeKind::Goal | NodeKind::Strategy => self.argued(id),
                _ => true,
            };
        self.supports.borrow_mut().insert(self.key(id), Some(value));
        value
    }

    /// The case's own spelling of an id, for the memo.
    fn key(&self, id: &str) -> &'a str {
        self.nodes
            .get_key_value(id)
            .map(|(key, _)| *key)
            .or_else(|| self.links.get_key_value(id).map(|(key, _)| *key))
            .unwrap_or("")
    }

    /// `open` (from a counter-goal neither supported nor undeveloped), else
    /// `defeated` (the challenge or its source is effectively defeated), else
    /// `open` (decorated defeated without effect), else `defeating` (a target
    /// decorated defeated, the source and the challenge itself not openly
    /// challenged), else `open`.
    fn status(&self, link: &'a Link) -> &'static str {
        if let Some(known) = self.statuses.borrow().get(link.id.as_str()) {
            return known.unwrap_or("open");
        }
        self.statuses.borrow_mut().insert(&link.id, None);
        let source = self.nodes[link.from.as_str()];
        let qualified =
            source.kind != NodeKind::Goal || source.undeveloped || self.argued(&link.from);
        let value = if !qualified {
            "open"
        } else if self.effective(&link.id) || self.effective(&link.from) {
            "defeated"
        } else if link.defeated || source.defeated {
            // A Defeated decorator without a defeating challenge does not take
            // effect; the decorated challenge stays open.
            "open"
        } else if self.defeated(&link.to)
            && !self.openly_challenged(&link.from)
            && !self.openly_challenged(&link.id)
        {
            "defeating"
        } else {
            "open"
        };
        self.statuses.borrow_mut().insert(&link.id, Some(value));
        value
    }
}

fn count_record(checked: &Checked) -> Value {
    let document = &checked.document;
    let mut kinds = serde_json::Map::new();
    for kind in NodeKind::ALL {
        let count = document
            .nodes
            .iter()
            .filter(|node| node.kind == kind)
            .count();
        kinds.insert(kind.name().to_owned(), json!(count));
    }
    let goals: Vec<&Node> = document
        .nodes
        .iter()
        .filter(|node| node.kind == NodeKind::Goal)
        .collect();
    let challenge_count = |status: &str| {
        checked
            .challenges
            .iter()
            .filter(|challenge| challenge.status == status)
            .count()
    };
    let link_count = |kind: LinkKind| {
        document
            .links
            .iter()
            .filter(|link| link.kind == kind)
            .count()
    };
    json!({
        "nodes": document.nodes.len(),
        "kinds": kinds,
        "goals": goals.len(),
        "goals_supported": goals.iter().filter(|goal| goal.status == Status::Supported).count(),
        "goals_undeveloped": checked.undeveloped_goals.len(),
        "strategies_undeveloped": checked.undeveloped_strategies.len(),
        "elements_defeated": checked.defeated_elements.len(),
        "links_defeated": checked.defeated_links.len(),
        "elements_unsupported_by_defeat": checked.unsupported_by_defeat.len(),
        "challenges_open": challenge_count("open"),
        "challenges_defeating": challenge_count("defeating"),
        "challenges_defeated": challenge_count("defeated"),
        "solutions_bound": checked.bindings.len(),
        "solutions_not_defeated": document
            .nodes
            .iter()
            .filter(|node| node.kind == NodeKind::Solution && !checked.defeated_elements.contains(&node.id))
            .count(),
        "links": {
            "supported_by": link_count(LinkKind::SupportedBy),
            "in_context_of": link_count(LinkKind::InContextOf),
            "challenges": link_count(LinkKind::Challenges),
        },
        "modules": document.case.modules.len(),
        "claim_points": checked.claim_points.len(),
        "evidence_classes": EvidenceClass::ALL
            .iter()
            .map(|class| (class.name().to_owned(), json!(checked.bindings.iter().filter(|binding| binding.class == Some(*class)).count())))
            .collect::<serde_json::Map<_, _>>(),
    })
}

fn statement_of<'a>(document: &'a CaseDocument, id: &str) -> &'a str {
    document
        .nodes
        .iter()
        .find(|node| node.id == id)
        .map_or("", |node| node.statement.as_str())
}

/// `assurance-case-inspect`: inspect a workspace case, its evidence and projection.
/// A valid draft can succeed with `complete` set to false.
///
/// # Errors
///
/// Returns an error if the case or its evidence cannot be read within the
/// workspace, or a binding or structural rule fails.
pub fn inspect(root: &RepositoryRoot, input: &Path) -> Result<Value, ToolingError> {
    let checked = load(root, input)?;
    let projection = match crate::assurance_projection::book(&checked.document_view()) {
        Ok(book) => {
            json!({"feasible":true,"views":book.get("views").and_then(Value::as_array).map_or(0,Vec::len)})
        }
        Err(error) => json!({"feasible":false,"error":error.to_string()}),
    };
    Ok(inspection_record(&checked, &projection))
}

fn inspection_record(checked: &Checked, projection: &Value) -> Value {
    let undeveloped: Vec<Value> = checked
        .document
        .nodes
        .iter()
        .filter(|node| node.kind == NodeKind::Goal && node.undeveloped)
        .map(|node| json!({"id": node.id, "statement": node.statement}))
        .collect();
    json!({
        "format": INSPECT_FORMAT,
        "projection": projection,
        "status": "inspected",
        "case_id": checked.document.case.id,
        "case_format": checked.document.format,
        "revision": checked.document.case.revision.number,
        "case_sha256": checked.sha256,
        // Complete: no gap and no defeat in the main argument and no open
        // challenge anywhere, the condition CERT's completeness also requires.
        "complete": checked.complete,
        "challenges": checked.challenges,
        "open_challenges": checked
            .challenges
            .iter()
            .filter(|challenge| challenge.status == "open")
            .map(|challenge| challenge.id.as_str())
            .collect::<Vec<_>>(),
        "defeated": {
            "elements": checked.defeated_elements,
            "links": checked.defeated_links,
        },
        "unsupported_by_defeat": checked.unsupported_by_defeat,
        "unsupported_by_defeat_definition": UNSUPPORTED_BY_DEFEAT,
        "counts": count_record(checked),
        "undeveloped_goals": undeveloped,
        "undeveloped_strategies": checked.undeveloped_strategies,
        "evidence": checked.bindings,
        "citations": checked.citations,
        "claim_points": checked.claim_points,
        "semantics": SEMANTICS,
        "domain_acceptance": false,
        "external_authority": false,
    })
}

/// PCX claim kind, semantic profile, subject kind and support dimensions for one Goal.
fn pretty(value: &impl Serialize) -> Result<String, ToolingError> {
    serde_json::to_string_pretty(value)
        .map(|mut text| {
            text.push('\n');
            text
        })
        .map_err(|_| {
            reject(
                "assurance_case",
                "the produced document cannot be serialized",
            )
        })
}

/// `assurance-case-plan`: one Mission Contract skeleton per undeveloped Goal.
pub fn plan(root: &RepositoryRoot, input: &Path) -> Result<Value, ToolingError> {
    plan_from(root, input)
}

fn plan_from(source: &dyn ByteSource, input: &Path) -> Result<Value, ToolingError> {
    let checked = load(source, input)?;
    let case = &checked.document.case;
    let reference = format!("native:{}#{}", key_text(&checked.case_key), checked.sha256);
    let mut contracts = Vec::new();
    let mut skipped = Vec::new();
    let defeated: HashSet<_> = checked.defeated_elements.iter().collect();
    for node in checked
        .document
        .nodes
        .iter()
        .filter(|n| n.kind == NodeKind::Goal && n.undeveloped)
    {
        let id = &node.id;
        // An effectively defeated Goal is not worth a mission: the case already
        // holds the evidence against it.
        if defeated.contains(id) {
            skipped.push(id.clone());
            continue;
        }
        contracts.push(json!({"goal":id,"condition":node.statement,"case":reference}));
    }
    Ok(json!({
        "format": PLAN_FORMAT,
        "case_id": case.id,
        "revision": case.revision.number,
        "case_sha256": checked.sha256,
        "next_revision": next_revision(case.revision.number)?,
        "goals": contracts,
        "skipped_defeated_goals": skipped,
        "undeveloped_strategies": checked.undeveloped_strategies,
        "semantics": "undeveloped goals selected for planning",
        "domain_acceptance": false,
        "external_authority": false,
    }))
}

fn next_revision(number: u32) -> Result<u32, ToolingError> {
    number.checked_add(1).ok_or_else(|| {
        reject(
            "assurance_case.case.revision.number",
            "revision number exhausted",
        )
    })
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct FoldRequest {
    format: String,
    case: String,
    #[serde(default)]
    evidence: Vec<FoldEvidence>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct FoldEvidence {
    goal: String,
    path: String,
    kind: EvidenceKind,
    dimension: Dimension,
    statement: String,
    /// The evidence class; by default the one `EvidenceClass::folded` names.
    #[serde(default)]
    class: Option<EvidenceClass>,
    /// A technical check's property; by default the Goal's statement.
    #[serde(default)]
    property: Option<String>,
}

/// One Solution to add: the Goal it supports and its binding.
struct Addition {
    goal: String,
    statement: String,
    key: PathBuf,
    sha256: String,
    kind: EvidenceKind,
    dimension: Dimension,
    class: EvidenceClass,
    property: Option<String>,
    origin: String,
}

const fn dimension_label(dimension: Dimension) -> &'static str {
    match dimension {
        Dimension::SchemaValidated => "schema-validated",
        Dimension::EvidenceLinked => "evidence-linked",
        Dimension::FormallyProved => "formally proved",
        Dimension::ObservedExecution => "observed-execution",
        Dimension::IndependentlyReviewed => "independently reviewed",
    }
}

/// `assurance-case-fold`: recorded evidence becomes Solutions of a new revision.
pub fn fold(root: &RepositoryRoot, input: &Path) -> Result<Value, ToolingError> {
    fold_from(root, input)
}

#[allow(clippy::too_many_lines)]
fn fold_from(source: &dyn ByteSource, input: &Path) -> Result<Value, ToolingError> {
    let (_, bytes) = source.read(input, MAX_DOCUMENT_BYTES)?;
    let value = parse_unique_json(&bytes).map_err(|_| {
        reject(
            input.display().to_string(),
            "fold request is malformed or contains duplicate JSON keys",
        )
    })?;
    let request: FoldRequest = serde_json::from_value(value).map_err(|_| {
        reject(
            input.display().to_string(),
            "fold request does not match its closed format",
        )
    })?;
    if request.format != FOLD_FORMAT {
        return Err(reject(
            input.display().to_string(),
            "unsupported fold request format",
        ));
    }
    if request.evidence.is_empty() {
        return Err(reject(
            "assurance_fold",
            "a fold request names at least one outcome or evidence file",
        ));
    }
    if request.evidence.len() > MAX_ITEMS {
        return Err(reject(
            "assurance_fold",
            "a fold request names at most 1024 entries",
        ));
    }
    let request_directory = directory_of(input);
    let case_key = resolve_beneath(&request_directory, &request.case, "assurance_fold.case")?;
    let checked = load(source, &case_key)?;
    // Inspect the original, including projection feasibility.
    crate::assurance_projection::book(&checked.document_view())?;
    // A /1 case folds as it always did: its Solutions carry no evidence class.
    let classed = checked.document.format == FORMAT;
    if !classed
        && request
            .evidence
            .iter()
            .any(|entry| entry.class.is_some() || entry.property.is_some())
    {
        return Err(reject(
            "assurance_fold.evidence",
            "evidence classes belong to critx.assurance-case/2 cases",
        ));
    }
    let mut additions = Vec::new();
    let mut skipped = Vec::new();
    for (index, entry) in request.evidence.iter().enumerate() {
        let place = format!("assurance_fold.evidence[{index}]");
        bounded_nonempty(&entry.statement, &place, MAX_TEXT_BYTES)?;
        if !checked
            .document
            .nodes
            .iter()
            .any(|node| node.id == entry.goal && node.kind == NodeKind::Goal)
        {
            return Err(reject(
                place,
                "the evidence names a Goal the case does not have",
            ));
        }
        let class = entry
            .class
            .unwrap_or(EvidenceClass::folded(entry.kind, entry.dimension));
        if !class.admits(entry.kind) {
            return Err(reject(
                format!("{place}.class"),
                "a technical check is observed, formal or design evidence, a human review record review evidence, and an authored design record design, research or synthetic evidence",
            ));
        }
        match (&entry.property, class) {
            (Some(property), EvidenceClass::TechnicalCheck) => {
                bounded_nonempty(property, &format!("{place}.property"), MAX_TEXT_BYTES)?;
            }
            (Some(_), _) => {
                return Err(reject(
                    format!("{place}.property"),
                    "only a technical check states a property",
                ));
            }
            (None, _) => {}
        }
        let key = resolve_beneath(&request_directory, &entry.path, &place)?;
        let (_, bytes) = source.read(&key, MAX_EVIDENCE_BYTES)?;
        additions.push(Addition {
            goal: entry.goal.clone(),
            statement: entry.statement.clone(),
            key,
            sha256: sha256_digest(&bytes).to_string(),
            kind: entry.kind,
            dimension: entry.dimension,
            class,
            property: entry.property.clone(),
            origin: place,
        });
    }

    let mut document = checked.document.clone();
    let case_directory = directory_of(&checked.case_key);
    let mut ids: BTreeSet<String> = document.nodes.iter().map(|node| node.id.clone()).collect();
    let mut link_ids: BTreeSet<String> =
        document.links.iter().map(|link| link.id.clone()).collect();
    let fresh = |taken: &mut BTreeSet<String>, stem: &str| {
        let mut index = 1usize;
        loop {
            let candidate = bounded_id(&format!("{stem}-{index}"));
            if taken.insert(candidate.clone()) {
                return candidate;
            }
            index += 1;
        }
    };
    let mut folded = Vec::new();
    let mut closed = BTreeSet::new();
    let mut receiving = BTreeSet::new();
    let mut seen = HashSet::new();
    for addition in additions {
        let path = relative_to(&case_directory, &addition.key);
        if !seen.insert((addition.goal.clone(), path.clone(), addition.sha256.clone())) {
            continue;
        }
        let goal = document
            .nodes
            .iter()
            .find(|node| node.id == addition.goal)
            .ok_or_else(|| {
                reject(
                    "assurance_fold",
                    "the evidence names a Goal the case does not have",
                )
            })?;
        let already = document.links.iter().any(|link| {
            link.kind == LinkKind::SupportedBy
                && link.from == addition.goal
                && document.nodes.iter().any(|node| {
                    node.id == link.to
                        && node.evidence.as_ref().is_some_and(|evidence| {
                            evidence.path == path && evidence.sha256 == addition.sha256
                        })
                })
        });
        if already {
            skipped.push(json!({"origin": addition.origin, "reason": "the Goal already has a Solution binding these bytes"}));
            continue;
        }
        if checked.blocked.contains(&addition.goal) {
            skipped.push(json!({"origin": addition.origin, "reason": "the Goal is defeated or an open challenge targets it; resolve the challenge in the case before folding support"}));
            continue;
        }
        if let Some(claim) = goal.claim_kind
            && !assertion_support_compatible(claim, addition.kind, true)
        {
            skipped.push(json!({"origin": addition.origin, "reason": "the evidence kind cannot support this Goal's claim kind"}));
            continue;
        }
        let solution = fresh(&mut ids, &format!("Sn-{}", addition.goal));
        let link = fresh(&mut link_ids, "L-fold");
        document.nodes.push(Node {
            id: solution.clone(),
            kind: NodeKind::Solution,
            statement: addition.statement,
            module: goal.module.clone(),
            status: Status::Supported,
            undeveloped: false,
            uninstantiated: false,
            claim_kind: None,
            pcx_claim: None,
            evidence: Some(Evidence {
                path: path.clone(),
                sha256: addition.sha256.clone(),
                kind: addition.kind,
                dimension: addition.dimension,
                class: classed.then_some(addition.class),
                // A technical check checks the property its Goal states, unless the request states one.
                property: (classed && addition.class == EvidenceClass::TechnicalCheck).then(|| {
                    addition
                        .property
                        .clone()
                        .unwrap_or_else(|| goal.statement.clone())
                }),
            }),
            away: None,
            defeated: false,
            claim_point: None,
            cites: None,
        });
        // The Goal's support stays one inference: a claim point spanning its
        // SupportedBy relationships (GSN 1:5.3.5) spans the new one too.
        let spanning = document
            .links
            .iter()
            .find(|link| link.kind == LinkKind::SupportedBy && link.from == addition.goal)
            .and_then(|link| link.claim_point.clone());
        document.links.push(Link {
            id: link,
            kind: LinkKind::SupportedBy,
            from: addition.goal.clone(),
            to: solution.clone(),
            defeated: false,
            claim_point: spanning,
        });
        // A Goal with a supported-by child is no longer undeveloped; its
        // status is decided once every addition is in place.
        if let Some(goal) = document
            .nodes
            .iter_mut()
            .find(|node| node.id == addition.goal)
        {
            if goal.undeveloped {
                closed.insert(goal.id.clone());
            }
            goal.undeveloped = false;
        }
        receiving.insert(addition.goal.clone());
        folded.push(json!({"solution": solution, "goal": addition.goal, "path": path, "sha256": addition.sha256, "class": classed.then_some(addition.class), "origin": addition.origin}));
    }
    if folded.is_empty() {
        // Nothing new: the current revision stays current, byte for byte.
        let (_, bytes) = source.read(&checked.case_key, MAX_DOCUMENT_BYTES)?;
        let text = String::from_utf8(bytes.into_owned())
            .map_err(|_| reject("assurance_case", "the case is not UTF-8"))?;
        return Ok(json!({
            "format": FOLD_RESULT_FORMAT,
            "case_id": checked.document.case.id,
            "predecessor_sha256": checked.document.case.revision.predecessor_sha256,
            "revision": checked.document.case.revision.number,
            "case_sha256": checked.sha256,
            "folded": [],
            "closed_goals": [],
            "supported_goals": [],
            "skipped": skipped,
            "goals_undeveloped": checked.undeveloped_goals.len(),
            "case_json": text,
            "semantics": "nothing was folded; case_json is the current revision unchanged",
            "domain_acceptance": false,
            "external_authority": false,
        }));
    }
    let supported = newly_supported(&mut document, &receiving);
    document.case.revision = Revision {
        number: next_revision(checked.document.case.revision.number)?,
        predecessor_sha256: Some(checked.sha256.clone()),
    };
    let text = pretty(&document)?;
    let digest = sha256_digest(text.as_bytes()).to_string();
    let revised = validate(source, document, &checked.case_key, digest.clone())?;
    // The revision must also pass inspection, including projection feasibility.
    crate::assurance_projection::book(&revised.document_view())?;
    Ok(json!({
        "format": FOLD_RESULT_FORMAT,
        "case_id": revised.document.case.id,
        "predecessor_sha256": checked.sha256,
        "revision": revised.document.case.revision.number,
        "case_sha256": digest,
        "folded": folded,
        "closed_goals": closed,
        "supported_goals": supported,
        "skipped": skipped,
        "goals_undeveloped": revised.undeveloped_goals.len(),
        "case_json": text,
        "semantics": "a new case revision with the folded Solutions; its bytes are case_json, written by the caller in place of the predecessor",
        "domain_acceptance": false,
        "external_authority": false,
    }))
}

/// The Goals among `receiving` whose status the fold sets to supported: only
/// a status nobody has decided (planned, not run, unknown), and only when the
/// Goal is supported under the check's own rule (`Dialectic`) in the revised
/// case. An author's supported, in-progress or challenged status is never
/// overwritten.
fn newly_supported(document: &mut CaseDocument, receiving: &BTreeSet<String>) -> Vec<String> {
    // Settled by the check's own support rule over the revised case: defeat
    // that takes effect, open challenges, undeveloped elements and support
    // beneath all count.
    let settled: Vec<String> = {
        let nodes: HashMap<&str, &Node> = document
            .nodes
            .iter()
            .map(|node| (node.id.as_str(), node))
            .collect();
        let dialectic = Dialectic::new(&nodes, &document.links);
        for link in document
            .links
            .iter()
            .filter(|link| link.kind == LinkKind::Challenges)
        {
            dialectic.status(link);
        }
        receiving
            .iter()
            .filter(|goal| nodes.contains_key(goal.as_str()) && dialectic.supported(goal))
            .cloned()
            .collect()
    };
    let mut supported = Vec::new();
    for node in &mut document.nodes {
        if settled.contains(&node.id)
            && matches!(
                node.status,
                Status::Planned | Status::NotRun | Status::Unknown
            )
        {
            node.status = Status::Supported;
            supported.push(node.id.clone());
        }
    }
    supported
}

/// `assurance-case-project`: the case as a `regen.diagram/1` book with the
/// `assurance_case` layout, for a `regen-diagram` fence.
pub fn project(root: &RepositoryRoot, input: &Path) -> Result<Value, ToolingError> {
    project_from(root, input)
}

/// Keep the root, direct challenges and immediate subgoals together in a compact view.
/// The checker derives the status of each challenge from both ends of the relation.
#[cfg(feature = "graph")]
pub(crate) fn brief_claims(
    root: &RepositoryRoot,
    input: &Path,
) -> Result<(Vec<Value>, BTreeSet<String>), ToolingError> {
    let checked = load(root, input)?;
    let case = &checked.document;
    let goals: BTreeMap<_, _> = case
        .nodes
        .iter()
        .filter(|n| n.kind == NodeKind::Goal)
        .map(|n| (n.id.as_str(), n))
        .collect();
    let order: BTreeMap<_, _> = case
        .nodes
        .iter()
        .enumerate()
        .map(|(i, n)| (n.id.as_str(), i))
        .collect();
    let mut statuses = BTreeMap::new();
    let mut open = BTreeSet::new();
    for challenge in &checked.challenges {
        let id = challenge.from.as_str();
        let status = statuses.entry(id).or_insert(challenge.status);
        if challenge.status == "open" {
            *status = "open";
            open.insert(challenge.id.clone());
        }
    }
    let mut rows = Vec::new();
    let mut seen = BTreeSet::new();
    let mut add = |id: &str| {
        if let Some(node) = goals.get(id)
            && seen.insert(id.to_owned())
        {
            let status = statuses
                .get(id)
                .map_or_else(|| json!(node.status), |status| json!(status));
            rows.push(json!({"id":id,"statement":node.statement,"status":status}));
        }
    };
    add(&case.case.root_goal);
    let mut challenges = checked
        .challenges
        .iter()
        .filter(|c| goals.contains_key(c.from.as_str()))
        .collect::<Vec<_>>();
    challenges.sort_by_key(|c| {
        (
            c.status != "open",
            order.get(c.to.as_str()).copied().unwrap_or(usize::MAX),
            &c.from,
        )
    });
    for c in challenges {
        add(&c.from);
        add(&c.to);
    }
    let mut frontier = BTreeSet::from([case.case.root_goal.as_str()]);
    for _ in 0..2 {
        let mut next = BTreeSet::new();
        for link in &case.links {
            if link.kind == LinkKind::SupportedBy && frontier.contains(link.from.as_str()) {
                add(&link.to);
                next.insert(link.to.as_str());
            }
        }
        frontier = next;
    }
    Ok((rows, open))
}

#[cfg(feature = "graph")]
#[derive(Debug)]
pub(crate) struct PolicyBindings {
    pub complete: bool,
    pub solutions: Vec<(String, String)>,
    pub citations: Vec<String>,
}

#[cfg(feature = "graph")]
pub(crate) fn policy_bindings(
    source: &dyn ByteSource,
    input: &Path,
) -> Result<PolicyBindings, ToolingError> {
    let checked = load(source, input)?;
    let solutions = checked
        .bindings
        .into_iter()
        .map(|b| (b.solution, b.key))
        .collect();
    let citations = checked.citations.into_iter().map(|c| c.key).collect();
    Ok(PolicyBindings {
        complete: checked.complete,
        solutions,
        citations,
    })
}

pub(crate) fn project_from(source: &dyn ByteSource, input: &Path) -> Result<Value, ToolingError> {
    let checked = load(source, input)?;
    let book = crate::assurance_projection::book(&checked.document_view())?;
    Ok(json!({
        "format": PROJECTION_FORMAT,
        "case_id": checked.document.case.id,
        "revision": checked.document.case.revision.number,
        "case_sha256": checked.sha256,
        "book": book,
        "semantics": "a presentation of the checked case; the diagram declares no evidence finding of its own",
        "domain_acceptance": false,
        "external_authority": false,
    }))
}

/// A read-only view of a checked case for the projection.
#[derive(Debug)]
pub(crate) struct CaseView<'a> {
    pub id: &'a str,
    pub title: &'a str,
    pub subject: &'a str,
    pub root_goal: &'a str,
    pub revision: u32,
    pub sha256: &'a str,
    pub nodes: Vec<NodeView<'a>>,
    pub links: Vec<LinkView<'a>>,
    /// Every claim point, with the confidence argument it names.
    pub claim_points: &'a [ClaimPointPlacement],
}

#[derive(Debug)]
pub(crate) struct LinkView<'a> {
    pub id: &'a str,
    pub kind: LinkKind,
    pub from: &'a str,
    pub to: &'a str,
    pub defeated: bool,
    /// The label of a claim point on the relationship (`CP1` or `CP1[Module]`).
    pub claim_point: Option<&'a str>,
}

#[derive(Debug)]
pub(crate) struct NodeView<'a> {
    pub id: &'a str,
    pub kind: NodeKind,
    pub kind_name: &'static str,
    pub statement: &'a str,
    pub status: Status,
    pub undeveloped: bool,
    pub uninstantiated: bool,
    pub claim_kind: Option<ClaimKind>,
    pub pcx_claim: Option<&'a str>,
    /// root-relative key, sha256, kind, dimension
    pub evidence: Option<(&'a str, &'a str, EvidenceKind, Dimension)>,
    /// module, goal
    pub away: Option<(&'a str, Option<&'a str>)>,
    pub defeated: bool,
    /// A Solution's evidence class.
    pub evidence_class: Option<EvidenceClass>,
    /// The label of a claim point on the element.
    pub claim_point: Option<&'a str>,
}

impl Checked {
    fn document_view(&self) -> CaseView<'_> {
        let document = &self.document;
        let points: HashMap<_, _> = self
            .claim_points
            .iter()
            .flat_map(|point| point.targets.iter().map(|id| (id, point.label.as_str())))
            .collect();
        let evidence_keys: HashMap<_, _> = self
            .bindings
            .iter()
            .map(|b| (&b.solution, b.key.as_str()))
            .collect();
        let defeated: HashSet<_> = self
            .defeated_elements
            .iter()
            .chain(&self.defeated_links)
            .collect();
        CaseView {
            id: &document.case.id,
            title: &document.case.title,
            subject: &document.case.subject,
            root_goal: &document.case.root_goal,
            revision: document.case.revision.number,
            sha256: &self.sha256,
            nodes: document
                .nodes
                .iter()
                .map(|node| NodeView {
                    id: &node.id,
                    kind: node.kind,
                    kind_name: node.kind.name(),
                    statement: &node.statement,
                    status: node.status,
                    undeveloped: node.undeveloped,
                    uninstantiated: node.uninstantiated,
                    claim_kind: node.claim_kind,
                    pcx_claim: node.pcx_claim.as_deref(),
                    evidence: node.evidence.as_ref().map(|evidence| {
                        (
                            evidence_keys
                                .get(&node.id)
                                .copied()
                                .unwrap_or(&evidence.path),
                            evidence.sha256.as_str(),
                            evidence.kind,
                            evidence.dimension,
                        )
                    }),
                    away: node
                        .away
                        .as_ref()
                        .map(|away| (away.module.as_str(), away.goal.as_deref())),
                    defeated: defeated.contains(&node.id),
                    evidence_class: node.evidence.as_ref().and_then(|evidence| evidence.class),
                    claim_point: points.get(&node.id).copied(),
                })
                .collect(),
            links: document
                .links
                .iter()
                .map(|link| LinkView {
                    id: &link.id,
                    kind: link.kind,
                    from: &link.from,
                    to: &link.to,
                    defeated: defeated.contains(&link.id),
                    claim_point: points.get(&link.id).copied(),
                })
                .collect(),
            claim_points: &self.claim_points,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn case_relative_paths_resolve_beneath_the_root_and_back() -> Result<(), ToolingError> {
        let base = Path::new("assurance");
        let key = resolve_beneath(base, "../tests/check.rs", "path")?;
        assert_eq!(key.to_str(), Some("tests/check.rs"));
        assert_eq!(relative_to(base, &key), "../tests/check.rs");
        assert_eq!(relative_to(Path::new(""), Path::new("a/b")), "a/b");
        assert_eq!(relative_to(Path::new("a/b"), Path::new("a/c/d")), "../c/d");
        assert!(resolve_beneath(base, "../../outside", "path").is_err());
        assert!(resolve_beneath(base, "/etc/hostname", "path").is_err());
        assert!(resolve_beneath(base, "./x", "path").is_err());
        assert!(resolve_beneath(base, "..\\x", "path").is_err());
        assert!(resolve_beneath(base, "a/./b", "path").is_err());
        assert!(resolve_beneath(base, "a//b", "path").is_err());
        assert!(resolve_beneath(base, "with space.txt", "path").is_err());
        assert!(element_id("G-1_a", "id").is_ok());
        assert!(element_id("G.1", "id").is_err() && element_id(&"x".repeat(65), "id").is_err());
        Ok(())
    }

    #[test]
    fn bounded_ids_keep_short_ids_and_cut_long_ones_distinctly() -> Result<(), ToolingError> {
        assert_eq!(bounded_id("Sn-G-1"), "Sn-G-1");
        let exact = "x".repeat(64);
        assert_eq!(bounded_id(&exact), exact);
        let (first, second) = (
            bounded_id(&"y".repeat(70)),
            bounded_id(&format!("{}z", "y".repeat(69))),
        );
        assert_eq!((first.len(), second.len()), (64, 64));
        assert_ne!(first, second);
        element_id(&first, "id")?;
        Ok(())
    }
}
