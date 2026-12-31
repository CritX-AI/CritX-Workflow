//! Read an explicitly cited closure; examination has no path to dispatch.
use crate::{Report, Result, catalog, files::*, invalid, needed, simple_key};
use critx_cert::{BindingViews, Examination, Purpose, ViewId};
use critx_protocol::{EdgeRef, Plan, Record, Run};
use critx_wire::{INVENTORY_FORMAT, Limits};
use serde_json::json;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

pub(crate) fn examine(
    f: &Files,
    sel: &critx_cert::Selection,
    ids: &[ViewId],
    purpose: Purpose,
    l: &Limits,
) -> Result<Examination> {
    let mut views = BindingViews::default();
    for id in ids.iter().chain([&ViewId::Delivery]) {
        views.sets.insert(id.clone(), set(f, l)?);
    }
    Ok(critx_cert::on_examination_stack(move || {
        critx_cert::examine(purpose, sel, views, l)
    })??)
}
/// Run CERT's locally installed field/binding policy, independently of the process result.
fn assess(t: &catalog::Tool, report: &[u8], record: &[u8], l: &Limits) -> Result<Examination> {
    let p = format!("tools/{}.policy.json", t.policy);
    let policy = catalog::entry(&p)?;
    let role = t.policy_input.as_deref().unwrap_or("report");
    let mut f = Files::from([(role.into(), report.to_vec()), (p.clone(), policy.to_vec())]);
    if let Some(k) = &t.policy_record {
        f.insert(k.clone(), record.into());
    }
    let inv = inventory(&f, l)?;
    let s = critx_cert::Selection {
        policy: Some(reference(&p, policy, "critx-cert-policy/1")?),
        inventory: Some(reference("exam-inputs.json", &inv, INVENTORY_FORMAT)?),
        ..Default::default()
    };
    f.insert("exam-inputs.json".into(), inv);
    examine(&f, &s, &[], Purpose::Assess, l)
}
/// Render the names attached to recorded failure elements; this is not a population judgement.
fn failed_cases(bytes: &[u8]) -> Vec<String> {
    use quick_xml::events::Event;
    let mut rd = quick_xml::Reader::from_reader(bytes);
    let mut case = None;
    let mut names = BTreeSet::new();
    loop {
        match rd.read_event() {
            Ok(Event::Start(e)) if e.name().as_ref() == b"testcase" => {
                let attrs = e
                    .attributes()
                    .flatten()
                    .filter_map(|a| {
                        let value = std::str::from_utf8(&a.value).ok()?;
                        Some((
                            String::from_utf8(a.key.as_ref().to_vec()).ok()?,
                            quick_xml::escape::unescape(value).ok()?.into_owned(),
                        ))
                    })
                    .collect::<BTreeMap<_, _>>();
                case = attrs
                    .get("name")
                    .map(|n| format!("{}::{n}", attrs.get("classname").map_or("", String::as_str)));
            }
            Ok(Event::Start(e) | Event::Empty(e))
                if matches!(e.name().as_ref(), b"failure" | b"error") =>
            {
                if let Some(name) = &case {
                    names.insert(name.clone());
                }
            }
            Ok(Event::End(e)) if e.name().as_ref() == b"testcase" => case = None,
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    names.into_iter().collect()
}

#[test]
fn failing_case_ids_preserve_literal_whitespace_and_decode_xml_escapes() {
    let report = b"<testcase classname='a\tb' name='c&amp;d'><failure/></testcase>";
    assert_eq!(failed_cases(report), ["a\tb::c&d"]);
}

// Retained runs are examined against their bound definition, never today's replacement.
fn recorded_tool(stage: &str, files: &Files) -> Result<catalog::Tool> {
    let k = format!("tools/{stage}.toml");
    let bytes = body(files, &k)?;
    if bytes == catalog::entry(&k)? {
        return catalog::tool(stage);
    }
    if let Some((_, name, earlier)) = catalog::SUPERSEDED
        .iter()
        .find(|(bound, _, earlier)| *bound == k && *earlier == bytes)
    {
        return toml::from_slice(earlier).map_err(|e| invalid(format!("{name}: {e}")));
    }
    Err(crate::refusal(
        "unrecognised_definition",
        &k,
        "/selection/catalog_entry",
        "the run binds a definition that is neither installed nor a superseded definition this runner recognises, so its reader and policy are unknown; examine it with the runner that installed that definition",
    ))
}

#[test]
fn failed_test_fixture_binds_the_superseded_test_definition() {
    let fixture: &[u8] = include_bytes!("../catalog/fixtures/failed-test/tools/test.toml");
    assert!(
        catalog::SUPERSEDED
            .iter()
            .any(|(bound, _, earlier)| *bound == "tools/test.toml" && *earlier == fixture)
    );
    let mut files = Files::new();
    files.insert("tools/test.toml".into(), b"id = \"test\"\n".to_vec());
    let refused = recorded_tool("test", &files)
        .map(|_| ())
        .map_err(|e| e.diagnostic());
    assert_eq!(
        refused
            .err()
            .as_ref()
            .and_then(|d| d.get("code"))
            .and_then(serde_json::Value::as_str),
        Some("unrecognised_definition")
    );
}
/// Examine a lifecycle record, inventory, or verification manifest without running any tool.
pub fn check(path: &Path, l: &Limits) -> Result<Report> {
    check_at(path, None, l)
}
/// Resolve closure keys relative to the selected workspace, not the lifecycle subdirectory.
pub fn check_at(path: &Path, root: Option<&Path>, l: &Limits) -> Result<Report> {
    check_stage(path, root, l, None, None)
}
/// `cited`: the digest a citing record binds for this record. The record is read once and its
/// bytes must match it; every member its closure opens is then compared with the digest this
/// record (or a member it binds) states, and the examination reads only those bytes.
pub(crate) fn check_stage(
    path: &Path,
    root: Option<&Path>,
    l: &Limits,
    plan: Option<&crate::basis::PlanBasis>,
    cited: Option<&critx_wire::Bytes>,
) -> Result<Report> {
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let dir = dir.canonicalize()?;
    let absolute = dir.join(simple_key(path)?);
    let root = match root {
        Some(r) => r.canonicalize()?,
        None => dir
            .ancestors()
            .find(|p| p.join(".critx").is_dir())
            .unwrap_or(&dir)
            .to_owned(),
    };
    let root = root.as_path();
    let name = absolute
        .strip_prefix(root)
        .ok()
        .and_then(Path::to_str)
        .ok_or_else(|| invalid("record outside selected workspace"))?;
    #[cfg(windows)]
    let normalized = name.replace('\\', "/");
    #[cfg(windows)]
    let name = normalized.as_str();
    #[cfg(test)]
    BEFORE_STAGE_READ.with(|hook| {
        if let Some(hook) = &*hook.borrow() {
            hook(&root.join(name));
        }
    });
    let raw = read(root, name, l.json.max_bytes as u64)?;
    if let Some(cited) = cited
        && (cited.key.as_str() != name || critx_wire::Bytes::of(cited.key.clone(), &raw) != *cited)
    {
        return Err(crate::refusal(
            "binding_mismatch",
            name,
            "/native",
            "the record at this key is not the one the citing run binds; restore the bound bytes",
        ));
    }
    let header = critx_wire::parse_bounded_json(&raw, l.json)?;
    let format = header["format"]
        .as_str()
        .ok_or_else(|| invalid("missing format"))?;
    if format == "critx.package-verification/1" {
        return crate::package::inspect_manifest(path, l);
    }
    let entry = reference(name, &raw, format)?;
    // The closure starts from the bytes read above; the entry is not opened again.
    let (mut f, ids, defects) = closure_inner(root, &entry, l, plan.is_some(), Some(&raw))?;
    let mut ids = ids;
    if let Some(plan) = plan {
        for (key, body) in &plan.files {
            let p = &plan.plan;
            if !f.contains_key(key)
                && !p.scope.outputs.iter().any(|k| k.as_str() == key)
                && !p.scope.subjects.iter().any(|s| s.key.as_str() == key)
                && !p.criteria.iter().any(|c| c.subject.as_str() == key)
            {
                f.insert(key.clone(), body.clone());
            }
        }
    }
    let mut sel = critx_cert::Selection::default();
    let purpose = match format {
        INVENTORY_FORMAT => {
            sel.inventory = Some(entry.clone());
            Purpose::Audit
        }
        Run::FORMAT => Purpose::Test,
        _ => Purpose::Validate,
    };
    if defects.is_empty()
        && format == Run::FORMAT
        && let Some(stage) = header["stage_id"].as_str()
    {
        let tool = recorded_tool(stage, &f)?;
        if tool.policy == "required-tests-passed"
            || (tool.policy == "no-error-findings"
                && header.get("plan").is_some_and(|p| !p.is_null()))
        {
            sel.preset = Some(tool.policy.clone());
            for role in &tool.required_outputs {
                let Some(keys) = header
                    .pointer("/tool_receipt/outputs")
                    .and_then(|o| o.get(role))
                    .and_then(serde_json::Value::as_array)
                else {
                    continue;
                };
                let [output] = keys.as_slice() else {
                    return Err(invalid("ambiguous receipt output"));
                };
                let k = key(output
                    .as_str()
                    .ok_or_else(|| invalid("receipt output key"))?)?;
                sel.outputs.entry(role.clone()).or_default().insert(
                    k,
                    tool.outputs
                        .get(role)
                        .ok_or_else(|| needed(role))?
                        .dialect
                        .clone(),
                );
            }
        }
    }
    if purpose != Purpose::Audit {
        sel.subjects.push(entry.clone());
    }
    if !ids.is_empty() {
        let inv = inventory(&f, l)?;
        let ref_ = reference("view-inventory.json", &inv, INVENTORY_FORMAT)?;
        if f.insert(ref_.key.to_string(), inv).is_some() {
            return Err(invalid("view-inventory.json is reserved"));
        }
        for id in &ids {
            sel.views.insert(id.clone(), ref_.clone());
        }
        if format == Run::FORMAT
            && let Some(input) = header.get("inputs")
        {
            let id = ViewId::AttemptInputs(entry.key.clone());
            sel.views.insert(
                id.clone(),
                serde_json::from_value(input.clone()).map_err(|e| invalid(e.to_string()))?,
            );
            ids.push(id);
        }
    }
    if !defects.is_empty() {
        // Lifecycle validation is all-or-nothing. Audit each bad reference with its original
        // expected binding so CERT can distinguish absent from mismatched bodies independently.
        let mut audits = Vec::new();
        for (b, _) in &defects {
            let mut row = Files::new();
            if let Some(v) = f.get(b.key.as_str()) {
                row.insert(b.key.to_string(), v.clone());
            }
            let inv = critx_wire::inventory_bytes(std::slice::from_ref(b), l)?;
            let k = if b.key.as_str() == "audit-inputs.json" {
                "audit-view.json"
            } else {
                "audit-inputs.json"
            };
            let selection = critx_cert::Selection {
                inventory: Some(reference(k, &inv, INVENTORY_FORMAT)?),
                ..Default::default()
            };
            row.insert(k.into(), inv);
            audits.push(examine(&row, &selection, &[], Purpose::Audit, l)?);
        }
        return Ok(Report {
            exit: 2,
            detail: json!({"examinations":audits,"refusals":defects.iter().map(|(_,e)|e.diagnostic()).collect::<Vec<_>>()}),
        });
    }
    let purpose = if sel
        .preset
        .as_deref()
        .is_some_and(|p| p != "required-tests-passed")
    {
        Purpose::Assess
    } else {
        purpose
    };
    let exam = if let Some(plan) = plan {
        // Attempt and plan can legitimately bind different bytes at the same key.
        let mut views = BindingViews::default();
        for id in &ids {
            views.sets.insert(id.clone(), set(&f, l)?);
        }
        views.sets.insert(ViewId::Delivery, set(&f, l)?);
        let inv = inventory(&plan.files, l)?;
        let rr = reference("frozen-view.json", &inv, INVENTORY_FORMAT)?;
        let mut members = plan
            .files
            .iter()
            .map(|(key, b)| critx_wire::SealedArtifact { key, bytes: b })
            .collect::<Vec<_>>();
        members.push(critx_wire::SealedArtifact {
            key: rr.key.as_str(),
            bytes: &inv,
        });
        for id in &plan.ids {
            if header["dispatch_basis"].is_null() && !matches!(id, ViewId::Baseline(_)) {
                continue;
            }
            sel.views.insert(id.clone(), rr.clone());
            views.sets.insert(
                id.clone(),
                critx_wire::ArtifactSet::new(&members, l.artifacts)?,
            );
        }
        critx_cert::on_examination_stack(|| critx_cert::examine(purpose, &sel, views, l))??
    } else {
        examine(&f, &sel, &ids, purpose, l)?
    };
    let staged = format == Run::FORMAT && (plan.is_some() || sel.preset.is_some());
    let own = plan
        .filter(|_| staged)
        .map(|_| own_citations(&entry, &raw, &f, l))
        .transpose()?;
    let mut exit = if staged {
        // A stage result does not settle the plan's other cells or owner criteria.
        // Keep the full examination; the exit reads the rows of this run's own examination.
        stage_exit(&exam, own.as_deref())
    } else {
        Report::examination(&exam)
    };
    let mut policy = None;
    let mut failed = vec![];
    let mut limit = None;
    let mut next = None;
    let mut unlisted = Vec::new();
    let mut limitations = Vec::new();
    let mut omitted = Vec::new();
    if exam.obligations.iter().any(|row| {
        row.criterion == "report-predicate" && row.reason == "catalog_entry_not_in_basis"
    }) {
        // The same aggregation as every row: a recorded failure stays a failure.
        exit = worse(exit, 2);
        limit = Some(UNBOUND_DEFINITION);
        limitations.push(UNBOUND_DEFINITION);
        next = Some(BIND_DEFINITION);
    }
    if format == Run::FORMAT {
        let Record::Run(run) = critx_protocol::decode(format, &raw, l)? else {
            return Err(invalid("expected run"));
        };
        let s = run.selection.as_ref().ok_or_else(|| needed("selection"))?;
        let stage = run.stage_id.as_deref().ok_or_else(|| needed("stage_id"))?;
        let tool = recorded_tool(stage, &f)?;
        let suite = catalog::suite(
            s.parameters
                .get("suite")
                .and_then(|v| v.as_str())
                .ok_or_else(|| needed("suite"))?,
        )?;
        let mut selected = catalog::selection(&suite, &tool, &run.target)?;
        if tool.declares_listed_configuration()
            && let Some(listed) = s.inputs.get(crate::cargo_config::ROLE)
        {
            selected
                .inputs
                .insert(crate::cargo_config::ROLE.into(), listed.clone());
        }
        if s.inputs.contains_key("environment") {
            selected
                .inputs
                .insert("environment".into(), vec![key(catalog::ENVIRONMENT)?]);
        }
        if let Some(m) = &tool.members {
            let attempt = run
                .id
                .strip_suffix(&format!("-{stage}"))
                .ok_or_else(|| invalid("stage attempt ID"))?;
            let member = if s
                .expected_members
                .as_deref()
                .is_some_and(|ks| ks.iter().any(|k| k.as_str().starts_with("stage-outputs/")))
            {
                format!(
                    "stage-outputs/{}/{m}",
                    catalog::cell_id(&suite, &run.target)
                )
            } else {
                format!("{attempt}-{m}")
            };
            selected.expected_members = Some(vec![key(&member)?]);
        }
        if !suite.stages.contains(&tool.id)
            || run.cell_id.as_deref() != Some(&catalog::cell_id(&suite, &run.target))
            || !catalog::selection_matches(&selected, s)
        {
            return Err(invalid("local stage selection mismatch"));
        }
        for k in [&s.policy].into_iter().chain(s.mapping.iter()) {
            if body(&f, k.as_str())? != catalog::entry(k.as_str())? {
                return Err(invalid(format!("installed definition mismatch: {k}")));
            }
        }
        if let Some(receipt) = &run.tool_receipt {
            omitted.clone_from(&receipt.omissions);
            if s.inputs.contains_key("environment")
                && !matches!(
                    receipt
                        .outputs
                        .get("environment-observation")
                        .map(Vec::as_slice),
                    Some([_])
                )
            {
                return Err(needed("environment-observation"));
            }
            for role in &tool.required_outputs {
                let ks = receipt
                    .outputs
                    .get(role)
                    .filter(|v| v.len() == 1)
                    .ok_or_else(|| needed(role))?;
                let report = body(&f, ks[0].as_str())?;
                if tool.reader == "nextest-population" {
                    // An empty population fails only when every suite was enumerated; a list
                    // with suites that were not is incomplete instead.
                    // An unreadable list fails here as the empty or inconsistent population.
                    let gaps = unlisted_suites(report, l).unwrap_or_default();
                    if gaps.is_empty() && !discovery_nonempty(report, l) {
                        exit = worse(exit, 1);
                        limit = Some(EMPTY_POPULATION);
                        limitations.push(EMPTY_POPULATION);
                    }
                    unlisted.extend(gaps);
                }
                if tool.reader == "nextest-junit" {
                    failed = failed_cases(report);
                    if exit == 0 && sel.preset.as_deref() != Some("required-tests-passed") {
                        exit = 2;
                        limit = Some(MEMBER_READER);
                        limitations.push(MEMBER_READER);
                    }
                }
                if sel.preset.as_deref() == Some("required-tests-passed") {
                    continue;
                }
                let e = assess(&tool, report, &raw, l)?;
                exit = worse(exit, Report::examination(&e));
                policy = Some(e);
            }
        }
        // The member list this test cites must be a complete population too.
        if let Some(members) = &tool.members {
            for list in s.expected_members.iter().flatten() {
                if let Some(gaps) = unlisted_suites(body(&f, list.as_str())?, l) {
                    unlisted.extend(gaps);
                } else {
                    // No test credit from a list the runner cannot read.
                    exit = worse(exit, 2);
                    limit = limit.or(Some(UNREADABLE_LIST));
                    limitations.push(UNREADABLE_LIST);
                }
            }
            // The discovery run this test cites must pass the examination it gets when it is
            // checked by itself: its receipt's roles, selection, policy, inputs, outputs and list.
            // It is the one digest-bound record whose own stage is the discovery stage of this
            // attempt, as CERT identifies it; none or several gives no credit.
            let producer = members.split('/').next().unwrap_or_default();
            let attempt = run.id.strip_suffix(&format!("-{stage}"));
            let mut cited = Vec::new();
            for edge in run
                .native
                .iter()
                .flatten()
                .filter(|r| r.format == Run::FORMAT)
            {
                if let Record::Run(source) =
                    critx_protocol::decode(Run::FORMAT, body(&f, edge.key.as_str())?, l)?
                    && source.stage_id.as_deref() == Some(producer)
                    && attempt.is_some()
                    && source.id.strip_suffix(&format!("-{producer}")) == attempt
                {
                    cited.push(critx_cert::raw(edge));
                }
            }
            let passed = match cited.as_slice() {
                // The bytes the test binds by digest, not whatever is at that key now.
                [one] => check_stage(&root.join(one.key.as_str()), Some(root), l, plan, Some(one))
                    .is_ok_and(|report| report.exit == 0),
                _ => false,
            };
            if !passed {
                exit = worse(exit, 2);
                limit = limit.or(Some(DISCOVERY_RUN));
                limitations.push(DISCOVERY_RUN);
            }
        }
        if !unlisted.is_empty() {
            exit = worse(exit, 2);
            limit = limit.or(Some(UNLISTED_SUITE));
            limitations.push(UNLISTED_SUITE);
        }
    }
    // Decided after every override: the first own row with the final exit, if one exists.
    let deciding = staged
        .then(|| deciding_row(&exam, own.as_deref(), exit))
        .flatten()
        .map(|row| json!({"criterion":row.criterion,"target":row.target,"outcome":row.outcome,"reason":row.reason}));
    // A failure decides the exit; what is independently unknown stays visible beside it.
    let mut beside = Vec::new();
    if exit == 1 {
        if staged {
            beside.extend(stage_rows(&exam, own.as_deref()).filter(|row| row_exit(row) == 2).map(
                |row| json!({"criterion":row.criterion,"target":row.target,"outcome":row.outcome,"reason":row.reason}),
            ));
        }
        beside.extend(
            limitations
                .iter()
                .filter(|text| **text != EMPTY_POPULATION)
                .map(|text| json!({"limitation":text})),
        );
        beside.extend(omitted.iter().map(|text| json!({"omission":text})));
    }
    let mut detail = json!({"examination":exam,"policy":policy,"recorded_failing_tests":failed,"limitation":limit,"deciding_row":deciding,"unlisted_suites":unlisted,"unknown_beside_failure":beside});
    if let (Some(next), Some(fields)) = (next, detail.as_object_mut()) {
        fields.insert("next".into(), next.into());
    }
    Ok(Report { exit, detail })
}

/// Combine two exits: an observed failure decides, otherwise the less settled one.
pub(crate) fn worse(left: u8, right: u8) -> u8 {
    if left == 1 || right == 1 {
        1
    } else {
        left.max(right)
    }
}

const EMPTY_POPULATION: &str = "empty or inconsistent nextest discovery population";
const MEMBER_READER: &str = "nextest discovery/member policy reader required";
#[cfg(test)]
type ReadHook = Option<Box<dyn Fn(&Path)>>;
#[cfg(test)]
thread_local! {
    /// A test seam: called with a record's path just before `check_stage` reads it.
    pub(crate) static BEFORE_STAGE_READ: std::cell::RefCell<ReadHook> =
        std::cell::RefCell::new(None);
}
const DISCOVERY_RUN: &str = "the test does not cite exactly one discovery run of its attempt that passes its own stage examination, so it gives no test credit";
const UNREADABLE_LIST: &str = "the discovery list this test cites cannot be read as a nextest list, so it gives no test credit";
const UNLISTED_SUITE: &str = "the discovery list has a test binary that was not listed (see unlisted_suites), so it is not a complete population";

const UNBOUND_DEFINITION: &str = "the frozen plan does not bind this stage's tool definition, so the report predicate and the test members were not examined";
const BIND_DEFINITION: &str = "Bind the stage's tool definition in the plan's context catalog (for the native test stage tools/test.toml, with its policy tools/required-tests-passed.policy.json beside it; in Workflow, list the definition under catalog in .critx/workflow.json), freeze the plan again and rerun the cell.";

/// What a plan-bound examination may cite as this run's own: the original, the outputs it
/// binds, its selected member list and its producer runs.
fn own_citations(
    entry: &critx_wire::RecordRef,
    raw: &[u8],
    files: &Files,
    limits: &Limits,
) -> Result<Vec<critx_wire::Bytes>> {
    let Record::Run(run) = critx_protocol::decode(Run::FORMAT, raw, limits)? else {
        return Err(invalid("expected run"));
    };
    let mut own = vec![critx_cert::raw(entry)];
    own.extend(run.outputs.iter().cloned());
    own.extend(run.native.iter().flatten().map(critx_cert::raw));
    if let Some(members) = run
        .selection
        .as_ref()
        .and_then(|selection| selection.expected_members.as_ref())
    {
        own.extend(
            critx_wire::read_inventory(body(files, run.inputs.key.as_str())?, limits)?
                .into_iter()
                .filter(|binding| members.contains(&binding.key)),
        );
    }
    Ok(own)
}

/// The required rows that decide this stage. On a plan-bound run (`own` given) a row counts
/// when it cites this run, an output it binds, its member list or its producer, or is the
/// report predicate. The planned-cell row and rows of other cells describe the plan.
fn stage_rows<'e>(
    exam: &'e Examination,
    own: Option<&'e [critx_wire::Bytes]>,
) -> impl Iterator<Item = &'e critx_cert::Obligation> {
    exam.obligations
        .iter()
        .filter(|row| row.required && row.reason != "no frozen criterion check")
        .filter(move |row| {
            own.is_none_or(|own| {
                row.criterion == "report-predicate"
                    || (row.criterion != "planned-cell"
                        && row.evidence.iter().any(|cited| own.contains(cited)))
            })
        })
}
fn row_exit(row: &critx_cert::Obligation) -> u8 {
    match row.outcome {
        critx_cert::Outcome::Fail => 1,
        critx_cert::Outcome::Pass => 0,
        _ => 2,
    }
}
/// As CERT summarises report members: an observed failure fails the stage even beside
/// unknown rows (a missing member is both), otherwise any row short of a pass leaves it
/// unknown. No deciding row at all is unknown.
fn stage_exit(exam: &Examination, own: Option<&[critx_wire::Bytes]>) -> u8 {
    stage_rows(exam, own)
        .map(row_exit)
        .reduce(worse)
        .unwrap_or(2)
}
/// The first row with the stage's exit, so the stage row's reason is one that decided it.
fn deciding_row<'e>(
    exam: &'e Examination,
    own: Option<&'e [critx_wire::Bytes]>,
    exit: u8,
) -> Option<&'e critx_cert::Obligation> {
    stage_rows(exam, own).find(|row| exit != 0 && row_exit(row) == exit)
}

#[cfg(test)]
mod stage_rows {
    use super::{Examination, stage_exit};
    use critx_wire::{Bytes, Key};
    use serde_json::{Value, json};

    fn binding(key: &str, body: &[u8]) -> Result<Bytes, Box<dyn std::error::Error>> {
        Ok(Bytes::of(Key::parse(key)?, body))
    }
    fn row(criterion: &str, outcome: &str, reason: &str, evidence: &[&Bytes]) -> Value {
        json!({"criterion":criterion,"check":null,"target":criterion,"required":true,
            "outcome":outcome,"reason":reason,"evidence":evidence})
    }
    fn exam(rows: &[Value]) -> Result<Examination, Box<dyn std::error::Error>> {
        Ok(serde_json::from_value(
            json!({"format":critx_cert::FORMAT,"purpose":"test",
            "basis":"standalone","profile":null,"policy":null,"checks":[],"subjects":[],
            "inventory":null,"expected":[],"options":{},"readers":[],"checker":"fixture",
            "obligations":rows}),
        )?)
    }

    /// Rows shaped as CERT emits them for a plan-bound native test stage. Only a passing
    /// completion row cites the run itself; the member, coverage, producer and predicate
    /// rows cite the report, the list, the producer or the definition.
    #[test]
    fn plan_bound_stage_exit_reads_member_producer_and_predicate_rows()
    -> Result<(), Box<dyn std::error::Error>> {
        let run = binding("a1-test.json", b"run")?;
        let report = binding("stage-outputs/cell/test/report", b"junit")?;
        let list = binding("stage-outputs/cell/discover/report", b"list")?;
        let producer = binding("a1-discover.json", b"producer")?;
        let definition = binding("tools/test.toml", b"definition")?;
        let other = binding("b1-test.json", b"other cell")?;
        let own = [run.clone(), report.clone(), list.clone(), producer.clone()];
        let completion = row("recorded-attempt", "pass", "completed", &[&run]);
        let passing = vec![
            completion.clone(),
            row("test-member", "pass", "observed_pass", &[&report]),
            row(
                "discovery-attempt",
                "pass",
                "bound_population",
                &[&producer, &list],
            ),
            row(
                "planned-cell",
                "fail",
                "selected_attempt_predicates",
                &[&run],
            ),
            row("recorded-attempt", "fail", "failed", &[&other]),
            row("AC-1", "unknown", "no selected run for check c", &[]),
        ];
        assert_eq!(stage_exit(&exam(&passing)?, Some(&own)), 0);
        for (rows, expected) in [
            (
                vec![
                    row("test-member", "unknown", "missing_member", &[&report]),
                    row("test-coverage", "fail", "missing_result", &[&report, &list]),
                ],
                1,
            ),
            (
                vec![row(
                    "discovery-attempt",
                    "unknown",
                    "incomplete_discovery",
                    &[&producer, &list],
                )],
                2,
            ),
            (
                vec![row(
                    "report-predicate",
                    "not_checked",
                    "catalog_entry_not_in_basis",
                    &[&definition],
                )],
                2,
            ),
        ] {
            let mut stage = vec![completion.clone()];
            stage.extend(rows);
            let examined = exam(&stage)?;
            assert_eq!(stage_exit(&examined, Some(&own)), expected, "{examined:?}");
        }
        // A failed row decides over an unknown one, in either order.
        let mixed = exam(&[
            row("environment", "unknown", "missing_constraint", &[&run]),
            row("test-coverage", "fail", "missing_result", &[&report, &list]),
        ])?;
        assert_eq!(stage_exit(&mixed, Some(&own)), 1);
        assert_eq!(
            super::deciding_row(&mixed, Some(&own), 1).map(|r| r.reason.as_str()),
            Some("missing_result")
        );
        // Standalone, every required row counts.
        let standalone = exam(&[row("planned-cell", "fail", "selected", &[])])?;
        assert_eq!(stage_exit(&standalone, None), 1);
        Ok(())
    }
}

pub(crate) fn closure(
    root: &Path,
    entry: &critx_wire::RecordRef,
    l: &Limits,
) -> Result<(Files, Vec<ViewId>, Vec<(critx_wire::Bytes, crate::Error)>)> {
    closure_inner(root, entry, l, false, None)
}
/// `seed`: the entry's bytes when the caller has already read them; they are accounted
/// against the same limits and compared with the entry's binding like any member.
fn closure_inner(
    root: &Path,
    entry: &critx_wire::RecordRef,
    l: &Limits,
    frozen_plan: bool,
    seed: Option<&[u8]>,
) -> Result<(Files, Vec<ViewId>, Vec<(critx_wire::Bytes, crate::Error)>)> {
    let format = entry.format.as_str();
    let mut queue = vec![(
        critx_cert::raw(entry),
        Some(format.to_owned()),
        String::new(),
    )];
    let mut defects = Vec::new();
    let mut f = Files::new();
    let mut parsed = BTreeSet::new();
    let mut ids = Vec::new();
    let mut left = l.artifacts.max_total_bytes;
    while let Some((b, ty, pointer)) = queue.pop() {
        let k = b.key.to_string();
        if !f.contains_key(&k) {
            if f.len() >= l.artifacts.max_files || b.byte_len > left.min(l.artifacts.max_file_bytes)
            {
                return Err(crate::refusal(
                    "limit_exceeded",
                    &k,
                    &pointer,
                    "raise the artifact limit or select less",
                ));
            }
            let held = seed.filter(|_| f.is_empty() && b.key == entry.key);
            let bytes = match held.map_or_else(
                || read(root, &k, left.min(l.artifacts.max_file_bytes)),
                |bytes| Ok(bytes.to_vec()),
            ) {
                Ok(b) => b,
                Err(crate::Error::Refused {
                    code: "missing_body",
                    ..
                }) => {
                    if let Some((_, bytes)) = critx_protocol::BUILTIN_PROFILES
                        .iter()
                        .find(|(k, _)| *k == b.key.as_str())
                    {
                        if bytes.len() as u64 > left.min(l.artifacts.max_file_bytes) {
                            return Err(crate::refusal(
                                "limit_exceeded",
                                &k,
                                &pointer,
                                "raise the byte limit",
                            ));
                        }
                        bytes.to_vec()
                    } else {
                        defects.push((
                            b.clone(),
                            crate::refusal("missing_body", &k, &pointer, "supply the cited body"),
                        ));
                        continue;
                    }
                }
                Err(e) => return Err(e),
            };
            left -= bytes.len() as u64;
            f.insert(k.clone(), bytes);
        }
        let bytes = body(&f, &k)?;
        if binding(&k, bytes)? != b {
            defects.push((
                b.clone(),
                crate::refusal(
                    "binding_mismatch",
                    &k,
                    &pointer,
                    "restore the bound bytes or correct the reference",
                ),
            ));
            continue;
        }
        let Some(ty) = ty else { continue };
        if ty == Run::FORMAT && pointer.starts_with("/native/") {
            // A producer is an original in this attempt, not a second selected subject.
            let Record::Run(producer) = critx_protocol::decode(&ty, bytes, l)? else {
                return Err(invalid("expected producer run"));
            };
            queue.push((
                critx_cert::raw(&producer.inputs),
                None,
                "/native/inputs".into(),
            ));
            continue;
        }
        let historical = ty == Plan::FORMAT && pointer == "/predecessor";
        if !parsed.insert((k.clone(), ty.clone(), historical)) {
            continue;
        }
        if ty == INVENTORY_FORMAT {
            queue.extend(
                critx_wire::read_inventory(bytes, l)?
                    .into_iter()
                    .enumerate()
                    .map(|(i, b)| (b, None, format!("/entries/{i}"))),
            );
        } else if [
            Plan::FORMAT,
            Run::FORMAT,
            critx_protocol::Profile::FORMAT,
            critx_protocol::Decision::FORMAT,
            critx_protocol::CriticVerdict::FORMAT,
            critx_protocol::ReleaseAuthorization::FORMAT,
        ]
        .contains(&ty.as_str())
        {
            let rec = critx_protocol::decode(&ty, bytes, l)?;
            // A predecessor supplies continuity headers, not a separately selected baseline.
            if historical && let Record::Plan(p) = &rec {
                if let Some(prev) = &p.predecessor {
                    queue.push((
                        critx_cert::raw(prev),
                        Some(prev.format.clone()),
                        "/predecessor".into(),
                    ));
                }
                continue;
            }
            match &rec {
                Record::Plan(_) => ids.push(ViewId::Baseline(b.key)),
                Record::Run(_) => ids.push(ViewId::Attempt(b.key)),
                _ => {}
            }
            for (field, e) in critx_protocol::references(&rec) {
                if frozen_plan
                    && let EdgeRef::Typed(r) = e
                    && matches!(field.pointer.as_str(), "/plan" | "/dispatch_basis")
                {
                    queue.push((critx_cert::raw(r), None, field.pointer));
                    continue;
                }
                queue.push(match e {
                    EdgeRef::Raw(b) => (b.clone(), None, field.pointer),
                    // An authority original is bound bytes, not a selected lifecycle reader.
                    EdgeRef::Typed(r) if field.pointer.ends_with("/owner_ref") => {
                        (critx_cert::raw(r), None, field.pointer)
                    }
                    EdgeRef::Typed(r) => {
                        (critx_cert::raw(r), Some(r.format.clone()), field.pointer)
                    }
                });
            }
        }
    }
    Ok((f, ids, defects))
}

#[derive(serde::Deserialize, serde::Serialize)]
struct Case {
    #[serde(skip_serializing_if = "Option::is_none")]
    kind: Option<String>,
    ignored: bool,
    #[serde(rename = "filter-match", skip_serializing_if = "Option::is_none")]
    filter_match: Option<serde_json::Value>,
}
#[derive(serde::Deserialize, serde::Serialize)]
struct DiscoveredSuite {
    #[serde(skip_serializing_if = "Option::is_none")]
    status: Option<String>,
    #[serde(rename = "binary-id", skip_serializing_if = "Option::is_none")]
    binary_id: Option<String>,
    testcases: BTreeMap<String, Case>,
}
#[derive(serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
struct Discovery {
    test_count: usize,
    rust_suites: BTreeMap<String, DiscoveredSuite>,
}
/// Only the population is a transitive test input, not Cargo's local build layout.
pub(crate) fn discovery_population(bytes: &[u8], l: &Limits) -> Result<Vec<u8>> {
    Ok(critx_wire::canonical_json_bytes(
        &crate::json::<Discovery>(bytes, l)?,
    )?)
}
/// A nextest list read as CERT's discovery reader reads it: a suite's binary ID must equal its
/// key and a case's filter-match status must be `matches` or `mismatch`. None: the list cannot
/// be read, or is inconsistent in one of these ways.
fn read_discovery(b: &[u8], l: &Limits) -> Option<Discovery> {
    let d = crate::json::<Discovery>(b, l).ok()?;
    let consistent = d.rust_suites.iter().all(|(key, suite)| {
        suite.binary_id.as_ref().is_none_or(|id| id == key)
            && suite.testcases.values().all(|case| {
                case.filter_match.as_ref().is_none_or(|m| {
                    matches!(
                        m.get("status").and_then(serde_json::Value::as_str),
                        Some("matches" | "mismatch")
                    )
                })
            })
    });
    consistent.then_some(d)
}
/// Suites of a nextest list whose status is not `listed`: a skipped binary, an unknown
/// status or none at all. No installed definition names a suite as intentionally excluded.
/// None: the list cannot be read (for example without its test count), which is not a list
/// with every suite listed.
fn unlisted_suites(b: &[u8], l: &Limits) -> Option<Vec<String>> {
    read_discovery(b, l).map(|d| {
        d.rust_suites
            .iter()
            .filter(|(_, suite)| suite.status.as_deref() != Some("listed"))
            .map(|(id, suite)| format!("{id}: {}", suite.status.as_deref().unwrap_or("no status")))
            .collect()
    })
}
/// The count equals the cases, and a case runs: not ignored and not excluded by its filter.
fn discovery_nonempty(b: &[u8], l: &Limits) -> bool {
    read_discovery(b, l).is_some_and(|d| {
        d.test_count
            == d.rust_suites
                .values()
                .map(|s| s.testcases.len())
                .sum::<usize>()
            && d.rust_suites
                .values()
                .flat_map(|s| s.testcases.values())
                .any(|c| {
                    !c.ignored
                        && c.filter_match.as_ref().is_none_or(|m| {
                            m.get("status").and_then(serde_json::Value::as_str) == Some("matches")
                        })
                })
    })
}

/// Reopen the two original outputs under CERT's standalone test purpose.
///
/// # Errors
/// Invalid discovery or `JUnit` data, binding failures and resource limits refuse.
#[cfg(feature = "engine")]
#[cfg_attr(
    test,
    expect(
        dead_code_pub_in_binary,
        unused_attributes,
        reason = "J-FALSE-POSITIVE: Workflow re-examines paired receipts outside runner libtest"
    )
)]
pub fn examine_nextest(discovery: &[u8], junit: &[u8], limits: &Limits) -> Result<Examination> {
    let files = Files::from([
        ("discovery.json".into(), discovery.to_vec()),
        ("junit.xml".into(), junit.to_vec()),
    ]);
    let selection = critx_cert::Selection {
        subjects: vec![reference("junit.xml", junit, "nextest-junit")?],
        discovery: vec![binding("discovery.json", discovery)?],
        preset: Some("required-tests-passed".into()),
        ..Default::default()
    };
    examine(&files, &selection, &[], Purpose::Test, limits)
}
