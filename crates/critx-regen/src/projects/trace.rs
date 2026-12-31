//! The trace index groups the original links by engineering question. Each
//! child view shares check nodes; the table keeps every row in source order.
use super::{Cancellation, Context, Result, Value, ensure, json, record};
use std::collections::{BTreeMap, BTreeSet};

type Corpus = BTreeMap<String, Vec<u8>>;
const MANIFEST: &str = "safety-workflows/evidence/manifest.json";

// The pinned trace inputs are at most 64 KiB each. A table has at most 64
// data rows; the native book admits at most 32 distinct paths, never a sample.
fn input<'a>(corpus: &'a Corpus, name: &str) -> Result<&'a [u8]> {
    corpus
        .get(name)
        .filter(|bytes| bytes.len() <= 64 * 1024)
        .map(Vec::as_slice)
        .with_context(|| format!("restore {name} (at most 64 KiB)"))
}

pub(super) fn manifest(corpus: &Corpus) -> Result<Value> {
    input(corpus, MANIFEST)?;
    let manifest = record(corpus, MANIFEST)?;
    let runs = manifest
        .get("runs")
        .and_then(Value::as_array)
        .context("missing host runs")?;
    ensure!(
        runs.len() == 4,
        "restore one host run per engineering project"
    );
    Ok(manifest)
}

struct Path<'a> {
    requirement: &'a str,
    statement: &'a str,
    test: &'a str,
    result: &'a str,
    reference: String,
}

// Section starts follow the pinned source order. Keep shared checks in one
// section so that neither fan-in nor fan-out disappears at a page boundary.
fn sections(id: &str) -> &'static [(&'static str, &'static str)] {
    match id {
        "satellite" => &[
            ("SAT-R01", "Replay and recovery"),
            ("SAT-R04", "Hold and safe mode"),
            ("SAT-R07", "Deployment and DMA"),
        ],
        "automotive" => &[
            ("AUTO-SW-001", "Trajectory checks"),
            ("AUTO-SW-005", "Counters and failover"),
        ],
        "medical" => &[
            ("MED-SW-001", "Frame identity"),
            ("MED-SW-004", "Capture order"),
            ("MED-SW-007", "Interlocks"),
            ("MED-OS-001", "Clock adapter"),
        ],
        "amr" => &[
            ("AMR-R01", "Start and payload"),
            ("AMR-R03", "Stopping distance"),
            ("AMR-R05", "Restart and service"),
            ("AMR-R08", "Operating limits"),
        ],
        "isolette" => &[
            ("REQ_MA_1", "Alarm threshold"),
            ("REQ_MA_4", "Alarm recovery"),
            ("REQ_MHS_1", "Heater thresholds"),
            ("REQ_MHS_4", "Heater recovery"),
        ],
        "cfs-monitor" => &[
            ("REQ-MON-1", "Packets and age"),
            ("REQ-MON-4", "Counter and events"),
            ("REQ-MON-7", "Setup and commands"),
            ("REQ-MON-10", "Send failures"),
        ],
        "fprime-health" => &[
            ("HTH-001", "Ping and timeout"),
            ("HTH-004", "Controls and watchdog"),
        ],
        _ => &[],
    }
}

fn requirement_node(path: &Path<'_>) -> Value {
    // A diagram description is plain text. Keep the contents of code spans.
    let mut plain = String::new();
    let description = if path.statement.contains('`') {
        use pulldown_cmark::{Event, Parser};
        for event in Parser::new(path.statement) {
            if let Event::Text(text) | Event::Code(text) = event {
                plain.push_str(&text);
            }
        }
        plain.as_str()
    } else {
        path.statement
    };
    json!({"id":path.requirement,"label":path.requirement,"technical":"Requirement","description":description,
        "data":{"kind":"component","role":"input"}})
}

fn check_label(path: &Path<'_>) -> String {
    if path.test == path.requirement {
        format!("Test {}", path.requirement)
    } else if path.test.len() <= 24 {
        path.test.to_owned()
    } else {
        path.test
            .strip_prefix("test_")
            .unwrap_or(path.test)
            .replace('_', " ")
    }
}

fn book(
    id: &str,
    paths: &[Path<'_>],
    rows: &mut [Value],
    gaps: &[String],
    cancel: &dyn Cancellation,
) -> Result<Value> {
    let mut groups = vec![
        json!({"id":"source","label":"Requirements","technical":"Recorded links",
        "description":"Choose a group to inspect the named checks. A host pass does not establish behavior on the target.",
        "data":{"kind":"component","role":"input"}}),
    ];
    let mut branches = Vec::new();
    let mut views = Vec::new();
    let mut start = 0;
    for (i, &(first, title)) in sections(id).iter().enumerate() {
        super::check_cancel(cancel)?;
        let end = match sections(id).get(i + 1) {
            Some(&(next, _)) => paths
                .iter()
                .position(|p| p.requirement == next)
                .context("missing trace section")?,
            None => paths.len(),
        };
        let group = paths.get(start..end).context("trace order changed")?;
        ensure!(
            group.first().is_some_and(|p| p.requirement == first),
            "missing {first}"
        );
        let mut nodes = Vec::new();
        let mut edges = Vec::new();
        let mut requirements = BTreeSet::new();
        let mut checks = BTreeMap::new();
        for path in group {
            let req = path.requirement;
            if requirements.insert(req) {
                nodes.push(requirement_node(path));
            }
            let index = checks.len();
            let check = match checks.entry(path.test) {
                std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
                std::collections::btree_map::Entry::Vacant(entry) => {
                    let check = format!("check-{index}");
                    nodes.push(
                        json!({"id":check,"label":check_label(path),"technical":path.result,
                        "description":format!("{}: {}. {}",path.test,path.result,path.reference),
                        "data":{"kind":"component","role":"store"},
                        "metadata":{"state":"observed"}}),
                    );
                    entry.insert(check)
                }
            };
            edges.push(json!({"id":format!("link-{}",edges.len()),"from":req,"to":check}));
        }
        let status = format!("{} passed", checks.len());
        let child = format!("group-{i}");
        let noun = if requirements.len() == 1 {
            "requirement"
        } else {
            "requirements"
        };
        groups.push(json!({"id":child,"label":title,"technical":status,"child":child,
            "description":format!("{} {noun}, {} links. Open this group to follow the arrows to the recorded checks.",requirements.len(),group.len()),
            "data":{"kind":"component","role":"store"},
            "metadata":{"state":"observed"}}));
        branches.push(json!({"id":format!("to-{i}"),"from":"source","to":child}));
        views.push(json!({"id":child,"title":format!("{title}: {status}"),"size":"fit",
            "description":"Select a requirement for its statement or a check for its exact identifier and source.",
            "layout":{"kind":"architecture","direction":"right"},"nodes":nodes,"edges":edges}));
        for row in rows.iter_mut() {
            if row["path"]
                .as_u64()
                .is_some_and(|n| (start as u64..end as u64).contains(&n))
            {
                row["view"] = json!(child);
            }
        }
        start = end;
    }
    ensure!(start == paths.len(), "unmapped trace links");
    if !gaps.is_empty() {
        let label = match id {
            "isolette" => "Outside controls",
            "cfs-monitor" => "Service not tested",
            _ => "No requirement link",
        };
        groups.push(json!({"id":"gaps","label":label,"technical":format!("{} rows",gaps.len()),
            "description":gaps.join("; "), "metadata":{"state":"missing"},"data":{"kind":"component","role":"external"}}));
        branches.push(json!({"id":"outside","from":"source","to":"gaps","label":"Gaps"}));
    }
    views.insert(0,json!({"id":"index","title":"Requirements and recorded checks","size":"fit",
        "description":"Follow the links by subject. A missing result and a failed check are different observations.",
        "layout":{"kind":"architecture","direction":"right"},"nodes":groups,"edges":branches}));
    Ok(
        json!({"format":"regen.diagram/1","id":"test-trace","title":"Requirement trace",
        "description":"The original records determine the links and observations.","root":"index","views":views}),
    )
}

fn host_observations<'a>(
    id: &str,
    corpus: &'a Corpus,
    run: &Value,
    stdout: &str,
) -> Result<BTreeSet<&'a str>> {
    let bytes = input(corpus, &format!("safety-workflows/evidence/{stdout}"))?;
    ensure!(
        run.pointer("/stdout/file").and_then(Value::as_str) == Some(stdout)
            && run.pointer("/stdout/sha256").and_then(Value::as_str)
                == Some(regen_core::sha256(bytes).as_str()),
        "restore the recorded host output for {id}"
    );
    let output = std::str::from_utf8(bytes)?;
    let passed = run["passed_tests"]
        .as_array()
        .context("missing host pass list")?;
    let mut observed = BTreeSet::new();
    for name in output.lines().filter_map(|line| line.strip_prefix("PASS ")) {
        ensure!(
            observed.len() < 32 && observed.insert(name),
            "restore at most 32 distinct PASS records for {id}"
        );
    }
    ensure!(
        passed.len() == observed.len()
            && passed
                .iter()
                .map(Value::as_str)
                .collect::<Option<BTreeSet<_>>>()
                .as_ref()
                == Some(&observed),
        "restore the host pass list for {id}"
    );
    ensure!(
        run["status"] == "passed"
            && run["exit_code"] == 0
            && !output.lines().any(|line| line.starts_with("SKIP ")),
        "restore the recorded run status for {id}"
    );
    Ok(observed)
}

pub(super) fn host(
    id: &str,
    corpus: &Corpus,
    run: &Value,
    cancel: &dyn Cancellation,
) -> Result<Value> {
    let source = format!("safety-workflows/{id}/requirements.json");
    input(corpus, &source)?;
    let originals = record(corpus, &source)?;
    let declared = originals.as_array().context("expected requirements list")?;
    let requirements = run["requirements"]
        .as_array()
        .context("missing host requirements")?;
    ensure!(
        declared.len() == requirements.len() && declared.len() <= 32,
        "restore all requirements for {id} (at most 32)"
    );
    let stdout = format!("{id}.stdout.txt");
    let observed = host_observations(id, corpus, run, &stdout)?;
    let mut ids = BTreeSet::new();
    let mut names = BTreeSet::new();
    let mut paths = Vec::new();
    let mut rows = Vec::new();
    for (req, original) in requirements.iter().zip(declared) {
        let requirement = req["requirement_id"]
            .as_str()
            .context("missing requirement ID")?;
        let statement = req["text"].as_str().context("missing requirement text")?;
        let tests = req["tests"].as_array().context("missing host test names")?;
        let verification = &original["verification"];
        ensure!(
            ids.insert(requirement)
                && original["id"] == requirement
                && original["text"] == statement
                && !tests.is_empty()
                && tests.len() <= 32 - paths.len()
                && verification.as_array().map_or_else(
                    || tests.as_slice() == std::slice::from_ref(verification),
                    |list| list == tests
                ),
            "restore the declared test links for {requirement} (at most 32 links per project)"
        );
        let missing = req["missing_tests"]
            .as_array()
            .context("missing host gap list")?;
        let mut linked = BTreeSet::new();
        for test in tests {
            let name = test.as_str().context("expected a test name")?;
            ensure!(
                linked.insert(name)
                    && observed.contains(name)
                    && req["observation"] == "HOST_TEST_OBSERVED"
                    && missing.is_empty(),
                "restore the host observation for {requirement}: {name}"
            );
            names.insert(name);
            let result = "Passed on host";
            let reference = format!("Recorded under PASS in {stdout}.");
            rows.push(json!({"path":paths.len(), "cells":[requirement, statement, name, result]}));
            paths.push(Path {
                requirement,
                statement,
                test: name,
                result,
                reference,
            });
        }
    }
    ensure!(observed.is_subset(&names), "unlinked host pass for {id}");
    let graph = book(id, &paths, &mut rows, &[], cancel)?;
    Ok(
        json!({"source":MANIFEST, "check_column":2, "passed":observed.len(), "missing":names.len()-observed.len(),
        "requirements":ids.len(), "headings":["Requirement", "Full text", "Test", "Host observation"], "rows":rows, "book":graph}),
    )
}

fn table_spec(id: &str) -> Result<(&'static str, &'static str)> {
    match id {
        "isolette" => Ok((
            "isolette/requirements.rst",
            "hazards\trequirement\ttest\tresult\tharness\tresult\tscope",
        )),
        "cfs-monitor" => Ok((
            "cfs-monitor/requirements.md",
            "cFE source\tlocal requirement\ttest or property\tresult",
        )),
        "fprime-health" => Ok((
            "fprime-health/excerpt/Svc/Health/docs/sdd.md",
            "requirement\tverification\tmarker\tmarker_location\ttest\trecorded_result\tresult_source",
        )),
        _ => anyhow::bail!("unknown trace for {id}"),
    }
}

// Read the first paragraph of each pinned need, or the statement column
// of the upstream design table. No interpretation of embedded markup.
fn statement<'a>(source: &'a str, req: &str) -> Result<&'a str> {
    let mut lines = source.lines().map(str::trim);
    let text = if req.starts_with("REQ_M") {
        lines
            .find(|line| line.strip_prefix(":id: ") == Some(req))
            .context("missing need")?;
        lines
            .find(|line| line.is_empty())
            .context("missing need body")?;
        lines.next()
    } else {
        lines.find_map(|line| {
            let mut cells = line.trim_start_matches('|').split('|').map(str::trim);
            (cells.next() == Some(req)).then(|| cells.next()).flatten()
        })
    };
    text.filter(|line| !line.is_empty())
        .with_context(|| format!("missing statement for {req}"))
}

fn gap_description(id: &str, cells: &[&str]) -> Option<String> {
    match (id, cells) {
        ("isolette", [hazard, "-", "-", "-", "-", "not controlled here", cause]) => {
            Some(format!("{hazard}: {cause}"))
        }
        ("cfs-monitor", [service, "-", "none (service behavior)", "not tested"]) => {
            Some(format!("{service} not tested"))
        }
        ("fprime-health", ["-", "-", "-", "-", test, "passed", _]) if *test != "-" => {
            Some(format!("{test} passed without a requirement link"))
        }
        _ => None,
    }
}

pub(super) fn table(
    id: &str,
    source: &str,
    tsv: &str,
    corpus: &Corpus,
    cancel: &dyn Cancellation,
) -> Result<Value> {
    let (requirements, header) = table_spec(id)?;
    let descriptions = std::str::from_utf8(input(corpus, requirements)?)?;
    let mut lines = tsv.lines();
    ensure!(
        lines.next() == Some(header),
        "restore the trace headings for {id}"
    );
    let mut rows = Vec::new();
    let mut paths: Vec<Path<'_>> = Vec::new();
    let mut gaps = Vec::new();
    for (index, line) in lines.enumerate() {
        let number = index + 2;
        ensure!(index < 64, "{source} exceeds 64 trace rows");
        let cells = line.split('\t').take(8).collect::<Vec<_>>();
        ensure!(
            cells.iter().all(|cell| !cell.trim().is_empty()),
            "empty trace field in {source} line {number}"
        );
        let (requirement, test, result, context) = match (id, cells.as_slice()) {
            ("isolette", [hazard, req, test, result, harness, proof, scope]) => (
                *req,
                *test,
                *result,
                format!("{hazard}, {scope}. Harness {harness}: {proof}"),
            ),
            ("cfs-monitor", ["-", req, test, result]) => (
                *req,
                *test,
                *result,
                "Local property without a cFE source link".to_owned(),
            ),
            ("cfs-monitor", [service, req, test, result]) => {
                (*req, *test, *result, format!("cFE source: {service}"))
            }
            ("fprime-health", [req, _, marker, location, test, result, origin]) => (
                *req,
                *test,
                *result,
                format!("{marker} at {location}, {origin}"),
            ),
            _ => anyhow::bail!("restore {source} line {number}"),
        };
        let path = if requirement == "-" {
            let gap = gap_description(id, &cells)
                .with_context(|| format!("invalid gap in {source} line {number}"))?;
            gaps.push(format!("Line {number}: {gap}"));
            None
        } else {
            ensure!(
                test != "-" && test != "none (service behavior)" && result == "passed",
                "invalid test link in {source} line {number}"
            );
            let reference = format!("TSV line {number}: {context}.");
            if let Some(position) = paths
                .iter()
                .position(|p| p.requirement == requirement && p.test == test)
            {
                let path = paths.get_mut(position).context("missing test path")?;
                path.reference.push(' ');
                path.reference.push_str(&reference);
                Some(position)
            } else {
                ensure!(paths.len() < 32, "{source} exceeds 32 distinct test links");
                paths.push(Path {
                    requirement,
                    statement: statement(descriptions, requirement)?,
                    test,
                    result,
                    reference,
                });
                Some(paths.len() - 1)
            }
        };
        rows.push(json!({"path":path,"cells":cells}));
    }
    let graph = book(id, &paths, &mut rows, &gaps, cancel)?;
    let headings: Vec<_> = header
        .split('\t')
        .enumerate()
        .map(|(i, name)| match (id, i) {
            ("isolette", 3) => "test result",
            ("isolette", 5) => "harness result",
            _ => name,
        })
        .collect();
    Ok(
        json!({"source":format!("{id}/{source}"), "statement_source":requirements,
        "check_column":if id == "fprime-health" {4} else {2}, "missing":gaps.len(), "links":paths.len(),
        "headings":headings, "rows":rows, "book":graph}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use regen_core::NeverCancel;
    use std::{fs, path::PathBuf};

    fn corpus_root() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../examples/projects/corpus")
    }

    #[test]
    fn named_checks_match_the_declared_population_and_host_output() -> Result<()> {
        let root = corpus_root();
        let mut corpus = Corpus::from([(MANIFEST.to_owned(), fs::read(root.join(MANIFEST))?)]);
        let manifest = manifest(&corpus)?;
        for (id, count, links, passed, missing) in [
            ("satellite", 9, 11, 7, 0),
            ("automotive", 8, 8, 8, 0),
            ("medical", 13, 13, 13, 0),
            ("amr", 9, 18, 18, 0),
        ] {
            for name in [
                format!("safety-workflows/{id}/requirements.json"),
                format!("safety-workflows/evidence/{id}.stdout.txt"),
            ] {
                let bytes = fs::read(root.join(&name))?;
                corpus.insert(name, bytes);
            }
            let run = manifest
                .get("runs")
                .and_then(Value::as_array)
                .context("runs")?
                .iter()
                .find(|r| r["project"] == id)
                .context("run")?;
            let trace = host(id, &corpus, run, &NeverCancel)?;
            let rows = trace
                .get("rows")
                .and_then(Value::as_array)
                .context("rows")?;
            assert_eq!(
                trace.get("requirements").and_then(Value::as_u64),
                Some(count)
            );
            assert_eq!(trace.get("passed").and_then(Value::as_u64), Some(passed));
            assert_eq!(trace.get("missing").and_then(Value::as_u64), Some(missing));
            assert_eq!(rows.len(), links);
            assert!(rows.iter().all(|row| row["cells"][3] == "Passed on host"));
            if id == "medical" {
                assert!(rows.iter().any(|row| matches!(
                    row.get("cells").and_then(Value::as_array).map(Vec::as_slice),
                    Some([req, _, test, result]) if req == "MED-SW-002"
                        && test == "identity_and_epoch" && result == "Passed on host"
                )));
                let mut changed = run.clone();
                changed["exit_code"] = json!(77);
                changed["status"] = json!("unavailable");
                assert!(host(id, &corpus, &changed, &NeverCancel).is_err());
                let mut changed = run.clone();
                *changed
                    .pointer_mut("/requirements/1/observation")
                    .context("observation")? = "NOT_EVIDENCED".into();
                assert!(host(id, &corpus, &changed, &NeverCancel).is_err());
            }
        }
        Ok(())
    }

    #[test]
    fn exact_tables_retain_repeated_links_and_unmatched_rows() -> Result<()> {
        for (id, file, links, gaps) in [
            ("isolette", "after/trace.tsv", 10, 6),
            ("cfs-monitor", "records/after/trace.tsv", 17, 17),
            ("fprime-health", "records/trace.tsv", 7, 4),
        ] {
            let source = fs::read_to_string(corpus_root().join(id).join(file))?;
            let (reqs, _) = table_spec(id)?;
            let corpus = Corpus::from([(reqs.to_owned(), fs::read(corpus_root().join(reqs))?)]);
            let trace = table(id, file, &source, &corpus, &NeverCancel)?;
            let rows = trace
                .get("rows")
                .and_then(Value::as_array)
                .context("rows")?;
            assert_eq!(
                trace.get("source").context("source")?,
                &format!("{id}/{file}")
            );
            assert_eq!(trace.get("links").and_then(Value::as_u64), Some(links));
            assert_eq!(rows.len(), source.lines().count() - 1);
            assert_eq!(
                rows.iter().filter(|row| row["path"].is_null()).count(),
                gaps
            );
            let views = trace
                .pointer("/book/views")
                .and_then(Value::as_array)
                .context("views")?;
            let details: Vec<_> = views
                .iter()
                .flat_map(|v| v["nodes"].as_array().into_iter().flatten())
                .filter_map(|n| n["description"].as_str())
                .collect();
            for (index, row) in rows.iter().enumerate() {
                let key = if row["path"].is_number() {
                    "TSV line"
                } else {
                    "Line"
                };
                assert!(
                    details
                        .iter()
                        .any(|d| d.contains(&format!("{key} {}:", index + 2)))
                );
            }
            assert!(
                table(
                    id,
                    file,
                    &source.replacen("test", "result", 1),
                    &corpus,
                    &NeverCancel
                )
                .is_err()
            );
        }
        Ok(())
    }
}
