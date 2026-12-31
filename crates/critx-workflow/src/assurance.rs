//! Closed, inert assurance dossier validation for the portable workflow crate.
//!
//! This module checks declared semantics and local byte bindings only.  It never
//! treats an intention, observation, formal record, or validation result as a
//! proof, event truth, acceptance, or external authority.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::path::Path;

use critx_wire::ArtifactSet;
use critx_wire::{parse_unique_json, sha256_digest};
use serde::Deserialize;
use serde_json::Value;

use crate::assertion_admission::{
    ClaimKind, EvidenceKind, assertion_admission_policy, assertion_support_compatible,
};
use crate::workspace::{
    ByteSource, bounded_items, bounded_nonempty, identifier, reject, safe_relative, valid_digest,
};
use crate::{RepositoryRoot, ToolingError};

pub(crate) const FORMAT: &str = "critx-assurance/hephaestus";
const RESULT_FORMAT: &str = "critx-assurance-result/hephaestus";
const MAX_DOCUMENT_BYTES: usize = 1024 * 1024;
const MAX_EVIDENCE_BYTES: usize = 4 * 1024 * 1024;
const MAX_TEXT_BYTES: usize = 4096;
const MAX_PATH_BYTES: usize = 512;

/// Validate one closed assurance dossier and return machine-readable checked
/// bindings.  The result is descriptive only; it never declares proof or
/// acceptance.
pub fn check(root: &RepositoryRoot, input: &Path) -> Result<Value, ToolingError> {
    check_from(root, input)
}

/// [`check`] over an exact supplied closure: the dossier and every evidence
/// file it binds, under their lexical keys. No file is read.
pub fn check_artifacts(artifacts: &ArtifactSet<'_>, input: &Path) -> Result<Value, ToolingError> {
    check_from(artifacts, input)
}

fn check_from(source: &dyn ByteSource, input: &Path) -> Result<Value, ToolingError> {
    let checked = load_and_validate(source, input)?;
    let mut design_goals = 0_u64;
    let mut hypotheses = 0_u64;
    let mut observed = 0_u64;
    let mut formal = 0_u64;
    for claim in &checked.document.claims {
        match claim.kind {
            ClaimKind::DesignGoal => design_goals += 1,
            ClaimKind::Hypothesis => hypotheses += 1,
            ClaimKind::Observed => observed += 1,
            ClaimKind::Formal => formal += 1,
        }
    }
    Ok(serde_json::json!({
        "format": RESULT_FORMAT,
        "status": "checked",
        "semantics": "declared claim semantics and checked local byte bindings only; no proof, event truth, acceptance, or authority established",
        "proof_verification": "not_performed",
        "formal_metadata_status": "declared_only",
        "dossier_id": checked.document.dossier_id,
        "claims_checked": checked.document.claims.len(),
        "evidence_checked": checked.document.evidence.len(),
        "relations_checked": checked.document.relations.len(),
        "claim_kinds": {
            "design_goal": design_goals,
            "hypothesis": hypotheses,
            "observed": observed,
            "formal": formal,
        },
        "assertion_admission_policy": "finite-v1",
    }))
}

/// Render a concise Markdown review of a checked assurance dossier.  This is a
/// review aid, not a verdict and not an authority-bearing record.
pub fn review(root: &RepositoryRoot, input: &Path) -> Result<String, ToolingError> {
    review_from(root, input)
}

/// [`review`] over an exact supplied closure. No file is read.
pub fn review_artifacts(artifacts: &ArtifactSet<'_>, input: &Path) -> Result<String, ToolingError> {
    review_from(artifacts, input)
}

fn review_from(source: &dyn ByteSource, input: &Path) -> Result<String, ToolingError> {
    let checked = load_and_validate(source, input)?;
    let mut relations_by_claim: HashMap<&str, Vec<&Relation>> = HashMap::new();
    for relation in &checked.document.relations {
        relations_by_claim
            .entry(&relation.claim_id)
            .or_default()
            .push(relation);
    }
    let mut output = String::new();
    output.push_str("# Assurance review\n\n");
    output.push_str("**Declared semantics:** this review reports claim declarations and checked local byte bindings only. It does not establish proof, event truth, acceptance, causality, or authority.\n\n");
    let _ = writeln!(output, "- Dossier: `{}`", checked.document.dossier_id);
    let _ = writeln!(output, "- Title: {}", checked.document.title);
    let _ = writeln!(
        output,
        "- Claims checked: {}",
        checked.document.claims.len()
    );
    let _ = writeln!(
        output,
        "- Evidence bindings checked: {}",
        checked.document.evidence.len()
    );
    output.push('\n');
    output.push_str("## Evidence resources\n\n");
    for evidence in &checked.document.evidence {
        let _ = writeln!(
            output,
            "- `{}` ({:?}): `{}` / `{}`\n  - Subject: {}\n  - Locator: {}\n  - Provenance: {}",
            evidence.id,
            evidence.kind,
            evidence.path,
            evidence.sha256,
            evidence.subject,
            evidence.source_locator,
            evidence.provenance
        );
        if let Some(formal) = &evidence.formal {
            let _ = writeln!(
                output,
                "  - Declared formal metadata (proof not executed): backend `{}`, theorem `{}`, source `{}`",
                formal.backend, formal.theorem, formal.source
            );
            if formal.assumptions.is_empty() {
                output.push_str("  - Assumptions: none declared\n");
            } else {
                output.push_str("  - Assumptions:\n");
                for assumption in &formal.assumptions {
                    let _ = writeln!(output, "    - {assumption}");
                }
            }
        }
    }
    output.push('\n');

    for claim in &checked.document.claims {
        let intent_or_assertion = if claim.kind.is_intention() {
            "intention"
        } else {
            "assertion"
        };
        let _ = writeln!(
            output,
            "## `{}` — {} ({})",
            claim.id,
            kind_label(claim.kind),
            intent_or_assertion
        );
        let _ = writeln!(output, "- **Subject:** `{}`", claim.subject);
        let _ = writeln!(output, "- **Scope:** {}", claim.scope);
        let _ = writeln!(output, "- **Statement:** {}", claim.statement);
        let _ = writeln!(output, "- **Rationale:** {}", claim.rationale);
        let _ = writeln!(output, "- **Limitations:** {}", claim.limitations);
        let _ = writeln!(
            output,
            "- **Evaluation question:** {}",
            claim.evaluation_question
        );

        let relations = relations_by_claim
            .get(claim.id.as_str())
            .map_or(&[][..], Vec::as_slice);
        for relation in relations {
            let _ = writeln!(
                output,
                "- **{}** evidence `{}`: {}",
                relation_label(relation.kind),
                relation.evidence_id,
                relation.reasoning,
            );
        }
        if relations.is_empty() {
            output.push_str("- No evidence relations were declared.\n");
        }
        output.push('\n');
    }

    output.push_str("## Re-entry questions\n\n");
    output
        .push_str("- Does the declared scope still match the intended study or review context?\n");
    output.push_str("- Are the listed limitations and evaluation questions addressed by a later, explicitly bound record?\n");
    output.push_str("- For each intention with counterevidence, what additional bounded evidence would resolve the open question?\n\n");
    output.push_str("**Boundary:** counterevidence on intentions is shown as declared; unresolved counterevidence cannot admit an observed or formal assertion. No scalar proof score or invented truth is produced.\n");
    Ok(output)
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct AssuranceDocument {
    format: String,
    dossier_id: String,
    title: String,
    claims: Vec<Claim>,
    evidence: Vec<Evidence>,
    relations: Vec<Relation>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Claim {
    id: String,
    kind: ClaimKind,
    subject: String,
    scope: String,
    statement: String,
    rationale: String,
    limitations: String,
    evaluation_question: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Evidence {
    id: String,
    path: String,
    sha256: String,
    kind: EvidenceKind,
    subject: String,
    source_locator: String,
    provenance: String,
    formal: Option<FormalMetadata>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct FormalMetadata {
    backend: String,
    theorem: String,
    source: String,
    assumptions: Vec<String>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
enum RelationKind {
    Rationale,
    Support,
    Counterevidence,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Relation {
    id: String,
    kind: RelationKind,
    claim_id: String,
    evidence_id: String,
    reasoning: String,
}

#[derive(Debug)]
struct CheckedAssurance {
    document: AssuranceDocument,
}

fn load_and_validate(
    source: &dyn ByteSource,
    input: &Path,
) -> Result<CheckedAssurance, ToolingError> {
    let (input_path, bytes) = source.read(input, MAX_DOCUMENT_BYTES)?;
    let value = parse_unique_json(&bytes).map_err(|_| {
        reject(
            input_path.display().to_string(),
            "assurance dossier is malformed or contains duplicate JSON keys",
        )
    })?;
    if !value.is_object() {
        return Err(reject(
            input_path.display().to_string(),
            "assurance dossier must be one JSON object",
        ));
    }
    let document: AssuranceDocument = serde_json::from_value(value).map_err(|_| {
        reject(
            input_path.display().to_string(),
            "assurance dossier does not match its closed format",
        )
    })?;
    validate_document(source, &document, &input_path)?;
    Ok(CheckedAssurance { document })
}

fn validate_document(
    source: &dyn ByteSource,
    document: &AssuranceDocument,
    input_path: &Path,
) -> Result<(), ToolingError> {
    if document.format != FORMAT {
        return Err(reject(
            input_path.display().to_string(),
            "unsupported assurance format",
        ));
    }
    identifier(&document.dossier_id, "assurance.dossier_id")?;
    bounded_nonempty(&document.title, "assurance.title", MAX_TEXT_BYTES)?;
    bounded_items(document.claims.len(), "assurance.claims")?;
    bounded_items(document.evidence.len(), "assurance.evidence")?;
    bounded_items(document.relations.len(), "assurance.relations")?;

    let mut claim_ids = HashSet::new();
    for claim in &document.claims {
        identifier(&claim.id, "assurance.claim.id")?;
        if !claim_ids.insert(claim.id.as_str()) {
            return Err(reject("assurance.claim.id", "duplicate claim identifier"));
        }
        bounded_nonempty(&claim.subject, "assurance.claim.subject", MAX_TEXT_BYTES)?;
        bounded_nonempty(&claim.scope, "assurance.claim.scope", MAX_TEXT_BYTES)?;
        bounded_nonempty(
            &claim.statement,
            "assurance.claim.statement",
            MAX_TEXT_BYTES,
        )?;
        bounded_nonempty(
            &claim.rationale,
            "assurance.claim.rationale",
            MAX_TEXT_BYTES,
        )?;
        bounded_nonempty(
            &claim.limitations,
            "assurance.claim.limitations",
            MAX_TEXT_BYTES,
        )?;
        bounded_nonempty(
            &claim.evaluation_question,
            "assurance.claim.evaluation_question",
            MAX_TEXT_BYTES,
        )?;
    }
    if claim_ids.is_empty() {
        return Err(reject("assurance.claims", "at least one claim is required"));
    }

    let mut evidence_ids = HashSet::new();
    let mut evidence_by_id = HashMap::new();
    let mut paths = HashSet::new();
    let mut digests = HashSet::new();
    let mut formal_sources = Vec::new();
    for evidence in &document.evidence {
        identifier(&evidence.id, "assurance.evidence.id")?;
        if !evidence_ids.insert(evidence.id.as_str()) {
            return Err(reject(
                "assurance.evidence.id",
                "duplicate evidence identifier",
            ));
        }
        bounded_nonempty(
            &evidence.subject,
            "assurance.evidence.subject",
            MAX_TEXT_BYTES,
        )?;
        bounded_nonempty(
            &evidence.source_locator,
            "assurance.evidence.source_locator",
            MAX_PATH_BYTES,
        )?;
        bounded_nonempty(
            &evidence.provenance,
            "assurance.evidence.provenance",
            MAX_TEXT_BYTES,
        )?;
        if !valid_digest(&evidence.sha256) {
            return Err(reject(
                "assurance.evidence.sha256",
                "expected sha256:<64 lowercase hexadecimal characters>",
            ));
        }
        let relative = safe_relative(&evidence.path, "assurance.evidence.path")?;
        let (resource_path, resource_bytes) = source.read(&relative, MAX_EVIDENCE_BYTES)?;
        let actual = sha256_digest(&resource_bytes).to_string();
        if actual != evidence.sha256 {
            return Err(reject(
                resource_path.display().to_string(),
                "evidence digest does not match the bound local bytes",
            ));
        }
        if !paths.insert(evidence.path.as_str()) {
            return Err(reject(
                "assurance.evidence.path",
                "byte resource path is repeated; de-duplicate evidence resources",
            ));
        }
        if !digests.insert(evidence.sha256.as_str()) {
            return Err(reject(
                "assurance.evidence.sha256",
                "byte resource digest is repeated; de-duplicate evidence resources",
            ));
        }
        match evidence.kind {
            EvidenceKind::Formal => {
                let Some(formal) = &evidence.formal else {
                    return Err(reject(
                        "assurance.evidence.formal",
                        "formal evidence requires backend, theorem, source, and assumptions",
                    ));
                };
                validate_formal(formal)?;
                formal_sources.push((evidence.id.as_str(), formal.source.as_str()));
            }
            _ if evidence.formal.is_some() => {
                return Err(reject(
                    "assurance.evidence.formal",
                    "formal metadata is only valid for formal evidence",
                ));
            }
            _ => {}
        }
        evidence_by_id.insert(evidence.id.as_str(), evidence);
    }
    for (formal_id, source_id) in &formal_sources {
        if formal_id == source_id {
            return Err(reject(
                "assurance.formal.source",
                "formal source must identify a separate digest-bound evidence resource",
            ));
        }
        if !evidence_ids.contains(source_id) {
            return Err(reject(
                "assurance.formal.source",
                "formal source must identify an existing digest-bound evidence resource",
            ));
        }
        let source = evidence_by_id[source_id];
        let formal = evidence_by_id[formal_id];
        if source.kind != EvidenceKind::Design || source.subject != formal.subject {
            return Err(reject(
                "assurance.formal.source",
                "formal source must bind a design resource for the same subject",
            ));
        }
    }
    if evidence_ids.is_empty() {
        return Err(reject(
            "assurance.evidence",
            "at least one evidence row is required",
        ));
    }

    let mut relation_ids = HashSet::new();
    let mut referenced_evidence: HashSet<&str> =
        formal_sources.iter().map(|(_, source)| *source).collect();
    let mut support_counts: HashMap<&str, usize> = HashMap::new();
    let mut unresolved_counterevidence: HashSet<&str> = HashSet::new();
    for relation in &document.relations {
        identifier(&relation.id, "assurance.relation.id")?;
        if !relation_ids.insert(relation.id.as_str()) {
            return Err(reject(
                "assurance.relation.id",
                "duplicate relation identifier",
            ));
        }
        bounded_nonempty(
            &relation.reasoning,
            "assurance.relation.reasoning",
            MAX_TEXT_BYTES,
        )?;
        let Some(claim) = document
            .claims
            .iter()
            .find(|claim| claim.id == relation.claim_id)
        else {
            return Err(reject(
                "assurance.relation.claim_id",
                "relation references an unknown claim",
            ));
        };
        let Some(evidence) = evidence_by_id.get(relation.evidence_id.as_str()) else {
            return Err(reject(
                "assurance.relation.evidence_id",
                "relation references an unknown evidence identifier",
            ));
        };
        referenced_evidence.insert(relation.evidence_id.as_str());
        match relation.kind {
            RelationKind::Rationale => {}
            RelationKind::Support => {
                if !assertion_support_compatible(
                    claim.kind,
                    evidence.kind,
                    evidence.subject == claim.subject,
                ) {
                    return Err(reject(
                        "assurance.relation",
                        "support evidence kind or subject does not match the assertion",
                    ));
                }
                *support_counts.entry(claim.id.as_str()).or_default() += 1;
            }
            RelationKind::Counterevidence => {
                if !claim.kind.is_intention() {
                    unresolved_counterevidence.insert(claim.id.as_str());
                }
            }
        }
    }
    if referenced_evidence.len() != evidence_ids.len() {
        return Err(reject(
            "assurance.evidence",
            "every evidence row must be linked by a relation or formal source binding",
        ));
    }
    for claim in &document.claims {
        let has_support = support_counts.get(claim.id.as_str()).copied().unwrap_or(0) > 0;
        let unresolved = unresolved_counterevidence.contains(claim.id.as_str());
        if !assertion_admission_policy(claim.kind, has_support, unresolved) {
            return Err(reject(
                "assurance.claim",
                if unresolved {
                    "assertion has unresolved counterevidence"
                } else {
                    "observed or formal assertion requires correctly typed support evidence"
                },
            ));
        }
    }
    Ok(())
}

fn validate_formal(formal: &FormalMetadata) -> Result<(), ToolingError> {
    bounded_nonempty(&formal.backend, "assurance.formal.backend", MAX_TEXT_BYTES)?;
    bounded_nonempty(&formal.theorem, "assurance.formal.theorem", MAX_TEXT_BYTES)?;
    identifier(&formal.source, "assurance.formal.source")?;
    bounded_items(formal.assumptions.len(), "assurance.formal.assumptions")?;
    for assumption in &formal.assumptions {
        bounded_nonempty(assumption, "assurance.formal.assumption", MAX_TEXT_BYTES)?;
    }
    Ok(())
}

fn kind_label(kind: ClaimKind) -> &'static str {
    match kind {
        ClaimKind::DesignGoal => "design_goal",
        ClaimKind::Hypothesis => "hypothesis",
        ClaimKind::Observed => "observed",
        ClaimKind::Formal => "formal",
    }
}

fn relation_label(kind: RelationKind) -> &'static str {
    match kind {
        RelationKind::Rationale => "rationale",
        RelationKind::Support => "support",
        RelationKind::Counterevidence => "counterevidence",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};
    use std::{fs, path::PathBuf};

    static NEXT_CASE: AtomicU64 = AtomicU64::new(0);

    struct Case {
        root: RepositoryRoot,
        directory: PathBuf,
    }

    impl Case {
        fn input(&self) -> &Path {
            Path::new("dossier.json")
        }
    }

    impl Drop for Case {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.directory);
        }
    }

    fn new_case(mut dossier: Value) -> Result<Case, Box<dyn std::error::Error>> {
        let suffix = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let directory = std::env::temp_dir().canonicalize()?.join(format!(
            "assurance-consumer-test-{}-{}-{}",
            std::process::id(),
            suffix,
            NEXT_CASE.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&directory)?;
        let case = Case {
            root: RepositoryRoot::open_absolute(&directory)?,
            directory,
        };
        let evidence_rows = dossier["evidence"]
            .as_array_mut()
            .ok_or("fixture evidence must be an array")?;
        for (index, row) in evidence_rows.iter_mut().enumerate() {
            let relative = row["path"].as_str().ok_or("fixture evidence path")?;
            let evidence = if index == 0 {
                b"stable evidence bytes\n".to_vec()
            } else {
                format!("counter evidence bytes {}\n", index).into_bytes()
            };
            fs::write(case.directory.join(relative), &evidence)?;
            row["sha256"] = Value::String(sha256_digest(&evidence).to_string());
        }
        fs::write(
            case.directory.join("dossier.json"),
            serde_json::to_vec(&dossier)?,
        )?;
        Ok(case)
    }

    fn base_dossier(
        claim_kind: &str,
        evidence_kind: &str,
        relation_kind: &str,
        claim_subject: &str,
        evidence_subject: &str,
    ) -> Value {
        json!({
            "format": FORMAT,
            "dossier_id": "dossier-test",
            "title": "Consumer validation test",
            "claims": [{
                "id": "claim-one",
                "kind": claim_kind,
                "subject": claim_subject,
                "scope": "bounded test scope",
                "statement": "bounded test statement",
                "rationale": "bounded test rationale",
                "limitations": "bounded test limitation",
                "evaluation_question": "bounded test question"
            }],
            "evidence": [{
                "id": "evidence-one",
                "path": "evidence.txt",
                "sha256": "sha256:0000000000000000000000000000000000000000000000000000000000000000",
                "kind": evidence_kind,
                "subject": evidence_subject,
                "source_locator": "fixture:test",
                "provenance": "test-owned bytes"
            }],
            "relations": [{
                "id": "relation-one",
                "kind": relation_kind,
                "claim_id": "claim-one",
                "evidence_id": "evidence-one",
                "reasoning": "bounded test reasoning"
            }]
        })
    }

    /// A supplied closure: each file's name and bytes.
    type SuppliedFiles = Vec<(String, Vec<u8>)>;
    /// The case directory as an exact supplied closure.
    fn supplied(case: &Case) -> Result<SuppliedFiles, Box<dyn std::error::Error>> {
        let mut files = Vec::new();
        for entry in fs::read_dir(&case.directory)? {
            let entry = entry?;
            files.push((
                entry.file_name().to_string_lossy().into_owned(),
                fs::read(entry.path())?,
            ));
        }
        Ok(files)
    }

    fn with_set<T>(
        files: &[(String, Vec<u8>)],
        run: impl FnOnce(&ArtifactSet<'_>) -> T,
    ) -> Result<T, Box<dyn std::error::Error>> {
        let sealed: Vec<_> = files
            .iter()
            .map(|(path, bytes)| critx_wire::SealedArtifact { key: path, bytes })
            .collect();
        Ok(run(&ArtifactSet::new(&sealed, Default::default())?))
    }

    #[test]
    fn supplied_closure_gets_the_checkout_result_and_refusals()
    -> Result<(), Box<dyn std::error::Error>> {
        let case = new_case(base_dossier(
            "design_goal",
            "research",
            "rationale",
            "subject-one",
            "research-subject",
        ))?;
        let mut files = supplied(&case)?;
        let input = case.input();
        assert_eq!(
            with_set(&files, |set| check_artifacts(set, input))??,
            check(&case.root, input)?
        );
        assert_eq!(
            with_set(&files, |set| review_artifacts(set, input))??,
            review(&case.root, input)?
        );
        // Changed evidence is refused under its supplied key; nothing is read from disk.
        for (path, bytes) in &mut files {
            if path == "evidence.txt" {
                bytes.push(b'!');
            }
        }
        let refused = with_set(&files, |set| check_artifacts(set, input))?;
        assert!(
            matches!(
                &refused,
                Err(ToolingError::InvalidDocument { path, reason })
                    if path == "evidence.txt" && reason.contains("digest does not match")
            ),
            "{refused:?}"
        );
        files.retain(|(path, _)| path != "evidence.txt");
        let refused = with_set(&files, |set| check_artifacts(set, input))?;
        assert!(matches!(refused, Err(ToolingError::MissingArtifact(_))));
        Ok(())
    }

    #[test]
    fn valid_intention_checks_digest_bound_bytes() -> Result<(), Box<dyn std::error::Error>> {
        let case = new_case(base_dossier(
            "design_goal",
            "research",
            "rationale",
            "subject-one",
            "research-subject",
        ))?;
        let result = check(&case.root, case.input())?;
        assert_eq!(result["status"], "checked");
        assert_eq!(result["evidence_checked"], 1);
        Ok(())
    }

    #[test]
    fn evidence_mutation_is_rejected_after_initial_check() -> Result<(), Box<dyn std::error::Error>>
    {
        let case = new_case(base_dossier(
            "design_goal",
            "research",
            "rationale",
            "subject-one",
            "research-subject",
        ))?;
        check(&case.root, case.input())?;
        fs::write(case.directory.join("evidence.txt"), b"mutated bytes\n")?;
        assert!(check(&case.root, case.input()).is_err());
        Ok(())
    }

    #[test]
    fn duplicate_keys_and_unknown_keys_are_rejected() -> Result<(), Box<dyn std::error::Error>> {
        let case = new_case(base_dossier(
            "design_goal",
            "research",
            "rationale",
            "subject-one",
            "research-subject",
        ))?;
        fs::write(
            case.directory.join("dossier.json"),
            br#"{"format":"critx-assurance/hephaestus","format":"critx-assurance/hephaestus"}"#,
        )?;
        assert!(check(&case.root, case.input()).is_err());

        let mut dossier = base_dossier(
            "design_goal",
            "research",
            "rationale",
            "subject-one",
            "research-subject",
        );
        dossier["unexpected"] = json!(true);
        fs::write(
            case.directory.join("dossier.json"),
            serde_json::to_vec(&dossier)?,
        )?;
        assert!(check(&case.root, case.input()).is_err());
        Ok(())
    }

    #[test]
    fn duplicate_ids_and_unknown_references_are_rejected() -> Result<(), Box<dyn std::error::Error>>
    {
        let mut dossier = base_dossier(
            "design_goal",
            "research",
            "rationale",
            "subject-one",
            "research-subject",
        );
        let duplicate_claim = dossier["claims"][0].clone();
        dossier["claims"]
            .as_array_mut()
            .ok_or("claims")?
            .push(duplicate_claim);
        let case = new_case(dossier)?;
        assert!(check(&case.root, case.input()).is_err());

        let mut dossier = base_dossier(
            "design_goal",
            "research",
            "rationale",
            "subject-one",
            "research-subject",
        );
        dossier["relations"][0]["evidence_id"] = json!("missing-evidence");
        let case = new_case(dossier)?;
        assert!(check(&case.root, case.input()).is_err());
        Ok(())
    }

    #[test]
    fn assertion_subject_and_kind_mismatches_are_rejected() -> Result<(), Box<dyn std::error::Error>>
    {
        let case = new_case(base_dossier(
            "observed",
            "observed",
            "support",
            "claim-subject",
            "other-subject",
        ))?;
        assert!(check(&case.root, case.input()).is_err());

        let case = new_case(base_dossier(
            "observed",
            "research",
            "support",
            "same-subject",
            "same-subject",
        ))?;
        assert!(check(&case.root, case.input()).is_err());
        Ok(())
    }

    #[test]
    fn contrary_assertion_and_missing_support_are_rejected()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut dossier = base_dossier(
            "observed",
            "observed",
            "support",
            "same-subject",
            "same-subject",
        );
        dossier["evidence"]
            .as_array_mut()
            .ok_or("evidence")?
            .push(json!({
                "id": "evidence-counter",
                "path": "evidence-counter.txt",
                "sha256": "sha256:0000000000000000000000000000000000000000000000000000000000000000",
                "kind": "observed",
                "subject": "same-subject",
                "source_locator": "fixture:test",
                "provenance": "test-owned bytes"
            }));
        dossier["relations"]
            .as_array_mut()
            .ok_or("relations")?
            .push(json!({
                "id": "relation-counter",
                "kind": "counterevidence",
                "claim_id": "claim-one",
                "evidence_id": "evidence-counter",
                "reasoning": "contrary test evidence"
            }));
        let case = new_case(dossier)?;
        assert!(check(&case.root, case.input()).is_err());

        let case = new_case(base_dossier(
            "observed",
            "observed",
            "rationale",
            "same-subject",
            "same-subject",
        ))?;
        assert!(check(&case.root, case.input()).is_err());
        Ok(())
    }

    #[test]
    fn intentions_allow_counterevidence_without_asserting_truth()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut dossier = base_dossier(
            "hypothesis",
            "research",
            "rationale",
            "subject-one",
            "research-subject",
        );
        dossier["relations"][0]["kind"] = json!("counterevidence");
        let case = new_case(dossier)?;
        assert!(check(&case.root, case.input()).is_ok());
        Ok(())
    }

    #[test]
    fn finite_admission_policy_keeps_intentions_open() {
        assert!(assertion_admission_policy(
            ClaimKind::DesignGoal,
            false,
            true
        ));
        assert!(assertion_admission_policy(
            ClaimKind::Hypothesis,
            false,
            true
        ));
        assert!(!assertion_admission_policy(
            ClaimKind::Observed,
            false,
            false
        ));
        assert!(!assertion_admission_policy(ClaimKind::Formal, true, true));
        assert!(assertion_admission_policy(ClaimKind::Formal, true, false));
    }

    #[test]
    fn formal_assertion_binds_exact_source_without_extra_relation()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut dossier = base_dossier("formal", "formal", "support", "policy", "policy");
        dossier["evidence"][0]["formal"] = json!({
            "backend":"Kani 0.67.0", "theorem":"assertion_admission_boundary",
            "source":"policy-source", "assumptions":["Declared finite inputs only."]
        });
        dossier["evidence"]
            .as_array_mut()
            .ok_or("evidence")?
            .push(json!({
                "id":"policy-source", "path":"source.txt", "sha256":"unused",
                "kind":"design", "subject":"policy", "source_locator":"function:admission",
                "provenance":"test-owned source bytes"
            }));
        let case = new_case(dossier.clone())?;
        assert_eq!(check(&case.root, case.input())?["claim_kinds"]["formal"], 1);
        dossier["evidence"][1]["subject"] = json!("unrelated-policy");
        let case = new_case(dossier)?;
        assert!(check(&case.root, case.input()).is_err());
        Ok(())
    }
}
