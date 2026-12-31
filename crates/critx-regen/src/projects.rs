//! The manual reads pinned examples. It never runs their programs or imports a verdict.
use super::{CopyBudget, SourceFile, collect_files};
use anyhow::{Context, Result, ensure};
use critx_regen::{WorkflowMarkdownParser, example_chain};
use regen_core::Cancellation;
use serde_json::{Map, Value, json};
use std::{collections::BTreeMap, path::Path};

mod trace;
mod trails;

// The publisher carries index illustrations and source pins. The manual
// still reads and verifies its selected corpus, including its own artwork.
enum Illustration {
    Scene(&'static str),
    Diagram(&'static str),
}

struct Project {
    id: &'static str,
    title: &'static str,
    kicker: &'static str,
    situation: &'static str,
    assessment: &'static str,
    illustration: Illustration,
}

const PROJECTS: [Project; 8] = [
    Project {
        id: "satellite",
        title: "Time Out of Orbit",
        kicker: "Spacecraft pointing",
        situation: "Packets arrive on time. Why does the star tracker keep reporting the same sky?",
        assessment: "The monitor rejected a replay. Does the host test explain why the flight driver sent old data?",
        illustration: Illustration::Scene(include_str!(concat!(
            env!("OUT_DIR"),
            "/examples/projects/corpus/html-redesign/projects/satellite-preview.svg"
        ))),
    },
    Project {
        id: "automotive",
        title: "The Minority Retort",
        kicker: "Motorway automation",
        situation: "Two planners disagree about the road. Both messages pass authentication.",
        assessment: "Both planners use one authentication queue. Check whether a delay could defeat the fallback too.",
        illustration: Illustration::Scene(include_str!(concat!(
            env!("OUT_DIR"),
            "/examples/projects/corpus/html-redesign/projects/automotive-preview.svg"
        ))),
    },
    Project {
        id: "medical",
        title: "A Scanner, Darkly",
        kicker: "Portable MRI",
        situation: "A bedside scan looks plausible after a restart. Which acquisition do the frames belong to?",
        assessment: "All 13 host checks passed. Can a partial volume still reach the display after a restart?",
        illustration: Illustration::Scene(include_str!(concat!(
            env!("OUT_DIR"),
            "/examples/projects/corpus/html-redesign/projects/medical-preview.svg"
        ))),
    },
    Project {
        id: "amr",
        title: "A Maze of Shifting Floors",
        kicker: "Factory transport",
        situation: "A new cleaning process changes the stopping distance on a familiar route.",
        assessment: "The floor treatment changed. Which braking measurements would justify reopening the route?",
        illustration: Illustration::Scene(include_str!(concat!(
            env!("OUT_DIR"),
            "/examples/projects/corpus/html-redesign/projects/amr-preview.svg"
        ))),
    },
    Project {
        id: "isolette",
        title: "Isolette",
        kicker: "INSPECTA incubator model",
        situation: "The INSPECTA Isolette model separates incubator heating from alarm control. Trace the premature alarm reset at 39 °C into the recorded review.",
        assessment: "The INSPECTA Isolette model separates incubator heating from alarm control. Check which assumptions connect the proof of the alarm logic to a timely warning for a caregiver.",
        illustration: Illustration::Diagram(include_str!(concat!(
            env!("OUT_DIR"),
            "/examples/projects/corpus/isolette/figure.svg"
        ))),
    },
    Project {
        id: "cfs-monitor",
        title: "cFS monitor",
        kicker: "NASA core Flight System",
        situation: "NASA’s core Flight System provides shared services for spacecraft software. Trace a counter wrap from 65,534 to 2 and compare the local monitor with the flight executive’s service contracts.",
        assessment: "NASA’s core Flight System provides shared services for spacecraft software. Check which counter behaviors the local monitor tests exercise and which flight services they assume.",
        illustration: Illustration::Diagram(include_str!(concat!(
            env!("OUT_DIR"),
            "/examples/projects/corpus/cfs-monitor/figure.svg"
        ))),
    },
    Project {
        id: "fprime-health",
        title: "F Prime Health",
        kicker: "NASA flight software framework",
        situation: "The Health component in NASA’s F Prime flight software framework monitors ping replies. Trace a missing reply through its ports to a test that can pass without checking the result.",
        assessment: "The Health component in NASA’s F Prime flight software framework monitors ping replies. Check which warning assertions the passing test reached before it returned.",
        illustration: Illustration::Diagram(include_str!(concat!(
            env!("OUT_DIR"),
            "/examples/projects/corpus/fprime-health/figure.svg"
        ))),
    },
    Project {
        id: "score-delivery",
        title: "S-CORE delivery",
        kicker: "Eclipse S-CORE",
        situation: "Eclipse S-CORE defines how automotive software stores and retrieves settings. Compare the supplier’s default for a missing key with the receiver’s storage policy.",
        assessment: "Eclipse S-CORE defines how automotive software stores and retrieves settings. Check whether the receiver’s storage policy loads the default the supplier tested.",
        illustration: Illustration::Diagram(include_str!(concat!(
            env!("OUT_DIR"),
            "/examples/projects/corpus/score-delivery/figure.svg"
        ))),
    },
];

impl Project {
    fn entry(&self, image: String, situation: &str, href: String, reading: Value) -> Value {
        let engineering = matches!(self.illustration, Illustration::Scene(_));
        let (width, height) = if engineering { (1000, 600) } else { (760, 340) };
        let digest = regen_core::sha256(image.as_bytes());
        let image = Map::from_iter([
            ("alt".into(), format!("{}: {situation}", self.title).into()),
            ("width".into(), width.into()),
            ("height".into(), height.into()),
            ("sha256".into(), digest.into()),
            ("svg".into(), image.into()),
        ]);
        Value::Object(Map::from_iter([
            ("id".into(), self.id.into()),
            ("title".into(), self.title.into()),
            ("kicker".into(), self.kicker.into()),
            ("situation".into(), situation.into()),
            ("href".into(), href.into()),
            ("engineering".into(), engineering.into()),
            ("links".into(), json!([])),
            ("facts".into(), json!([])),
            ("image".into(), Value::Object(image)),
            ("reading".into(), reading),
        ]))
    }
}

pub(super) fn assessments(source_files: &[SourceFile]) -> Value {
    Value::Array(
        PROJECTS
            .iter()
            .map(|project| {
                let id = project.id;
                let (section, image) = match project.illustration {
                    Illustration::Scene(svg) => ("examples", svg),
                    Illustration::Diagram(svg) => ("integrations", svg),
                };
                let dedicated = source_files.iter().any(|file| {
                    critx_regen::site::page_source(&file.path)
                        .is_some_and(|(_, page)| page == format!("examples/{id}.md"))
                });
                let href = if dedicated {
                    format!("/cert/examples/{id}/")
                } else {
                    let anchor = match id {
                        "score-delivery" => "score",
                        _ => id,
                    };
                    format!("/cert/{section}/#{anchor}")
                };
                project.entry(image.to_owned(), project.assessment, href, Value::Null)
            })
            .collect(),
    )
}

pub(super) fn check_cancel(cancel: &dyn Cancellation) -> Result<()> {
    if cancel.is_cancelled() {
        return Err(regen_core::Error::new(
            regen_core::contracts::Disposition::Cancelled,
            "examples_cancelled",
            "Example generation cancelled",
        )
        .into());
    }
    Ok(())
}

fn capture(
    root: &Path,
    packages: &[&str],
    cancel: &dyn Cancellation,
) -> Result<BTreeMap<String, Vec<u8>>> {
    let mut files = Vec::new();
    collect_files(root, root, &mut files, &mut CopyBudget::default())?;
    let mut originals = BTreeMap::new();
    for file in files {
        check_cancel(cancel)?;
        // DD-12 writes exactly these two local files beside nested Cargo manifests.
        // Never omit an entire directory or allow an overlay into the published inventory.
        if let Some((package, leaf)) = file.path.split_once("/.dd-12/")
            && packages.contains(&package)
            && matches!(leaf, ".gitignore" | ".cargo/config.toml")
        {
            continue;
        }
        ensure!(
            regen_core::portable_path(&file.path),
            "unsafe example path: {}",
            file.path
        );
        originals.insert(file.path, file.bytes);
    }
    let sums = originals
        .remove("SHA256SUMS.json")
        .context("missing example SHA256SUMS.json")?;
    let inventory = critx_wire::parse_unique_json(&sums)?;
    let hashes = inventory
        .get("sha256")
        .and_then(Value::as_object)
        .context("missing example digests")?;
    ensure!(
        hashes.len() == originals.len(),
        "example inventory population differs"
    );
    for (name, bytes) in &originals {
        ensure!(
            hashes.get(name).and_then(Value::as_str) == Some(&regen_core::sha256(bytes)),
            "example digest differs: {name}"
        );
    }
    originals.insert("SHA256SUMS.json".into(), sums);
    Ok(originals)
}

fn check_provenance(id: &str, corpus: &BTreeMap<String, Vec<u8>>) -> Result<()> {
    let rows = critx_wire::parse_unique_json(
        corpus
            .get(&format!("{id}/provenance.json"))
            .context("missing example provenance")?,
    )?;
    let sources = rows.as_array().context("expected a provenance list")?;
    ensure!(!sources.is_empty(), "missing sources for {id}");
    for row in sources {
        let path = row["path"].as_str().context("missing upstream path")?;
        if row["use"] == "reference" {
            continue;
        }
        let repo = if id == "score-delivery" {
            let url = row["upstream"]
                .as_str()
                .context("missing upstream repository")?;
            format!(
                "{}/",
                url.rsplit('/').next().context("missing repository name")?
            )
        } else {
            String::new()
        };
        let file = format!("{id}/excerpt/{repo}{path}");
        let bytes = corpus
            .get(&file)
            .with_context(|| format!("missing excerpt: {file}"))?;
        ensure!(
            row["sha256"] == regen_core::sha256(bytes),
            "excerpt differs from provenance: {file}"
        );
    }
    Ok(())
}

fn record(files: &BTreeMap<String, Vec<u8>>, name: &str) -> Result<Value> {
    let bytes = files
        .get(name)
        .with_context(|| format!("missing project record: {name}"))?;
    critx_wire::parse_unique_json(bytes).with_context(|| format!("invalid project record: {name}"))
}

// The original drawings already contain the incident, response and risk overlays.
// Select them by fragment inside an image, never by injecting corpus markup into HTML.
fn illustrated_scene(bytes: &[u8]) -> Result<Vec<u8>> {
    const FIRST: &str = "<g data-phase=\"normal\"";
    let source = std::str::from_utf8(bytes)?;
    let (opening, states) = source.split_once(FIRST).context("missing opening scene")?;
    let layers = r#"<style>
        .plate:target ~ [data-phase="normal"], .plate:target ~ [data-book-act="0"] { display:none }
        .incident:target ~ [data-phase="anomaly"], .response:target ~ [data-phase="mitigation"],
        #signal:target ~ [data-book-act="1"], #fault:target ~ [data-book-act="2"],
        #response:target ~ [data-book-act="3"], #evidence:target ~ [data-book-act="4"] { display:inline !important }
        </style>
        <g class="plate incident" id="signal"/><g class="plate incident" id="fault"/>
        <g class="plate response" id="response"/><g class="plate response" id="evidence"/>
        "#;
    Ok([opening, layers, FIRST, states].concat().into_bytes())
}

fn story_record(corpus: &BTreeMap<String, Vec<u8>>, folder: &str, id: &str) -> Result<Value> {
    let key = format!("html-redesign/{folder}/{id}.json");
    ensure!(
        corpus
            .get(&key)
            .is_some_and(|bytes| bytes.len() <= 64 * 1024),
        "supply the story record {key} (at most 64 KiB)"
    );
    let data = record(corpus, &key)?;
    ensure!(
        data.get("slug").and_then(Value::as_str) == Some(id),
        "wrong story in {key}"
    );
    Ok(data)
}

fn label_objects(objects: &mut [Value]) -> Result<()> {
    for object in objects {
        let states = object.get("states");
        ensure!(
            ["normal", "anomaly", "mitigation"]
                .into_iter()
                .all(|phase| states
                    .and_then(|notes| notes.get(phase))
                    .is_some_and(Value::is_object)),
            "restore scene notes for each phase"
        );
        let label = match object["id"].as_str().context("missing scene object id")? {
            "ground-link" => "Link",
            "tracker-a" => "Tracker A",
            "tracker-b" => "Tracker B",
            "recovery-gate" => "Uplink",
            "primary-path" => "Planner A",
            "fallback-path" => "Planner B",
            "acquisition" => "Scanner",
            "identity-gate" => "Gate",
            "review-console" => "Display",
            "exposure-controller" => "Exposure",
            _ => continue,
        };
        object["short"] = label.into();
    }
    Ok(())
}

fn story_frames(story: &mut Value, mut explorer: Value) -> Result<Map<String, Value>> {
    let mut book = story.get_mut("book").context("missing book")?.take();
    let captions = book
        .get_mut("acts")
        .and_then(Value::as_array_mut)
        .context("missing story captions")?;
    let acts = story
        .pointer_mut("/story/acts")
        .and_then(Value::as_array_mut)
        .context("missing acts")?;
    let mut targets = explorer
        .get_mut("targets")
        .context("missing targets")?
        .take();
    let objects = targets.as_array_mut().context("missing scene objects")?;
    ensure!(
        acts.len() == 5 && captions.len() == 5 && objects.len() == 4,
        "restore the five acts and four scene objects"
    );
    label_objects(objects)?;
    let identify = |key: Option<&Value>| -> Result<usize> {
        let key = key
            .and_then(Value::as_str)
            .context("unknown story object")?;
        objects
            .iter()
            .position(|object| object["id"] == key)
            .context("unknown story object")
    };
    for (index, (act, caption)) in acts.iter_mut().zip(captions).enumerate() {
        let fields = act.as_object_mut().context("missing story act")?;
        let object = identify(
            explorer
                .get("story_targets")
                .and_then(|list| list.get(index)),
        )?;
        fields.insert("object".into(), object.into());
        let next = caption.get_mut("next").context("missing page turn")?;
        fields.insert("next".into(), next.take());
    }
    Ok(Map::from_iter([
        ("acts".into(), Value::Array(std::mem::take(acts))),
        ("objects".into(), targets),
    ]))
}

// These are instructions for a prepared checkout or an independent delivery.
// The story itself never dispatches a runner or manufactures a gate result.
// Rule, record, producer action, examiner action, producer commands, examiner checks.
struct Stage(
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    &'static [&'static str],
    &'static [&'static str],
);

const CLAIM: &str = "CX-ADD-CLAIM-FIRST";
const TRANSFORM: &str = "CX-ADD-TRANSFORM";
const CHALLENGE: &str = "CX-ADD-CHALLENGE";
const HANDOFF: &str = "CX-ADD-BUNDLE-GATE / CX-ADD-SEPARATION";
const PLAN: &str = "critx-workflow work mission plan.json";
const CRITIC: &str = "critx-workflow work --work-id WORK --critic";
const RUN: &str = "critx-workflow run WORK";
const BUNDLE: &str = "critx-workflow add bundle --auto-graph --review review.json --output bundle";
const VERIFY: &str =
    "critx-cert verify add-bundle.json --reader critx.add-bundle/2 --input bundle/inventory.json";
const AUDIT: &str = "critx-cert audit inventory.json";
const TRACE: &str =
    "critx-cert verify trace.json --reader critx.trace-plan/1 --input inventory.json";
const G4: &str = "critx-cert assurance-case-check case.json --input inventory.json --gsn G4";
const SCANNER: &str = "critx-cert test scanner.xml --discovery discovery.json --input inventory.json --reader junit --preset required-tests-passed";
const ROUTE: &str = "critx-cert assurance-case-check case.json --input inventory.json";

const WORKFLOWS: &[(&str, [Stage; 5])] = &[
    (
        "satellite",
        [
            Stage(
                CLAIM,
                "critx.plan/1",
                "Freeze SAT-R01 through SAT-R09. An intact packet that advances recovery with a repeated acquisition would refute freshness.",
                "Check the frozen SAT-R01 through SAT-R09 plan for a falsifier. Could an intact replay advance recovery?",
                &[PLAN],
                &[AUDIT],
            ),
            Stage(
                "CX-ADD-TRANSFORM / CX-ADD-GRAPH-IMPACT",
                "satellite.reqif / satellite.sysml",
                "Follow SAT-R01 into SysML v2. Trace the effect of a change to monitor.c on replay tests.",
                "Compare SAT-R01 in ReqIF and SysML v2 with the test links for monitor.c. Look for a missing acquisition check.",
                &[
                    "regen measure --from reqif --to sysml --input satellite.reqif --output model --destination satellite.sysml --trace --mapping mapping.json --loss loss.json",
                    "critx-workflow repo-graph impact --changed monitor.c",
                ],
                &[TRACE],
            ),
            Stage(
                CHALLENGE,
                "critx.assurance-case/2",
                "Challenge G4. Can the flight interrupt handler reuse a DMA descriptor while the previous transfer is still pending?",
                "Examine G4 for the flight interrupt schedule and descriptor ownership. The host DMA model omits the driver.",
                &[
                    "critx-workflow gsn challenge case.json --target G4 --id CG-DMA --statement 'The ISR can reuse a pending DMA descriptor.' --output challenged.json",
                ],
                &[G4],
            ),
            Stage(
                CHALLENGE,
                "critx.run/1",
                "Request independent criticism of the frozen plan. After approval, run the six C monitor groups and the Python buffer model. Check the flight interrupt schedule separately.",
                "Reconcile six C monitor groups and the Python DMA model with the plan. Check the critic’s dispatch record separately.",
                &[CRITIC, RUN],
                &[
                    "critx-cert analyze review.json --input inventory.json --requirements requirements.json",
                ],
            ),
            Stage(
                HANDOFF,
                "critx.add-bundle/2",
                "Keep the uplink on hold while driver and pointing evidence is missing. Once G4 and G5 have support, supply the review of the current delivery to seal the candidate.",
                "Verify the bundle offline. Undeveloped goals G4 and G5 leave driver ownership and hold margin open. Keep the uplink on hold.",
                &[BUNDLE, VERIFY],
                &[VERIFY, G4],
            ),
        ],
    ),
    (
        "automotive",
        [
            Stage(
                CLAIM,
                "critx.plan/1",
                "Freeze AUTO-SW-002 through AUTO-SW-007 with the 30 ms capture limit and the 3 ms HSM-SM-02 queue bound.",
                "Locate the 30 ms capture limit and the 3 ms HSM-SM-02 bound in the plan for AUTO-SW-002 through AUTO-SW-007.",
                &[PLAN],
                &[AUDIT],
            ),
            Stage(
                TRANSFORM,
                "exchange.reqif / requirements.rst",
                "Compare the supplier ReqIF with Sphinx-Needs, the returned ReqIF and SysML v2. Preserve the replay state on rejection.",
                "Follow the replay clause through ReqIF, Sphinx-Needs and SysML v2. Does the response still forbid advancing state on rejection?",
                &[
                    "regen measure --from reqif --to rst-needs --input exchange.reqif --output import --destination requirements.rst --trace --inverse --needs-config ubproject.toml --mapping mapping.json --loss loss.json",
                ],
                &[TRACE],
            ),
            Stage(
                CHALLENGE,
                "critx.assurance-case/2",
                "Challenge G4 under competing traffic. A shared authentication queue could stall both primary and fallback paths.",
                "Inspect G4 and the fallback argument for a shared authentication queue. Look for timing evidence under competing traffic.",
                &[
                    "critx-workflow gsn challenge case.json --target G4 --id CG-HSM --statement 'A shared queue can stall both paths beyond 3 ms.' --output challenged.json",
                ],
                &[G4],
            ),
            Stage(
                CHALLENGE,
                "critx.review/1",
                "Request independent criticism of the plan. After approval, run the C sweep of 1,024 histories. Only the reviewer operates Review Studio.",
                "Compare the 1,024 C histories with the Review Studio units. Check the cross-family critic’s route independently of the actor label.",
                &[CRITIC, RUN, "critx-workflow review WORK --studio"],
                &[
                    "critx-cert analyze review.json --input inventory.json --requirements requirements.json",
                ],
            ),
            Stage(
                HANDOFF,
                "critx.add-bundle/2",
                "Reconcile critx.test-discovery/1 and review units offline. Hold promotion until hardware-in-the-loop tests bound latency on the target gateway.",
                "Check the review units and critx.test-discovery/1 offline. Withhold promotion while the target gateway hardware-in-the-loop timing run is missing.",
                &[BUNDLE, VERIFY],
                &[
                    VERIFY,
                    "critx-cert test timing.xml --reader junit --preset required-tests-passed --discovery discovery.json --input inventory.json",
                ],
            ),
        ],
    ),
    (
        "medical",
        [
            Stage(
                CLAIM,
                "critx.test-discovery/1",
                "Freeze four C clock cases and nine Rust gate cases in the plan. Keep discovery independent of runner output.",
                "Compare discovery with the frozen plan before reading results. Expect four C clock cases and nine Rust gate cases.",
                &[PLAN],
                &[AUDIT],
            ),
            Stage(
                TRANSFORM,
                "software-requirements.rst / delivery.reqif",
                "Project MED-SW-001 through MED-SW-009 into ReqIF and SysML v2. Preserve proposed as a requirement status distinct from a pass.",
                "Compare the Sphinx-Needs, ReqIF and SysML v2 records for MED-SW-001 through MED-SW-009. Proposed requirements earn no test credit.",
                &[
                    "regen measure --from rst-needs --to reqif --input software-requirements.rst --output export --destination delivery.reqif --trace --inverse --needs-config ubproject.toml --mapping mapping.json --loss loss.json",
                ],
                &[TRACE],
            ),
            Stage(
                CHALLENGE,
                "critx.assurance-case/2",
                "Stage a runner cell with pinned C and Rust toolchains. Challenge G3 if a display can present a partial volume after an abort.",
                "Audit the cell inventory and inspect G3 for evidence that the display suppresses partial volumes after an abort.",
                &[
                    "critx-workflow infra setup --input compose.yaml --from compose --to compose,k8s --output runner-cell",
                    "critx-workflow gsn challenge case.json --target G3 --id CG-DISPLAY --statement 'The display can present a partial volume after abort.' --output challenged.json",
                ],
                &[
                    "critx-cert audit runner-cell/inventory.json",
                    "critx-cert assurance-case-check case.json --input inventory.json --gsn G3",
                ],
            ),
            Stage(
                "CX-DOC-DIAG-WARNING",
                "critx.run/1",
                "Match all 13 host passes to discovery. Flag missing RTOS restart timing and display suppression evidence separately.",
                "Check the four C clock and nine Rust gate results against the same attempt. Keep the integrated restart path open.",
                &[RUN],
                &[SCANNER],
            ),
            Stage(
                HANDOFF,
                "critx.add-bundle/2",
                "Resolve timing, probe effects, display suppression and clinical validation before device release. To seal a candidate, supply the review of the current delivery.",
                "Reconcile the handoff and combined JUnit report offline. Host passes leave the target and clinical obligations open.",
                &[BUNDLE, VERIFY],
                &[VERIFY, SCANNER],
            ),
        ],
    ),
    (
        "amr",
        [
            Stage(
                CLAIM,
                "critx.inventory/1",
                "Bind the dry-floor deceleration premise C1 and brake inspection validity to AMR-R03 and AMR-R06. Inventory the originals.",
                "Check the inventory for the dry-floor premise C1 and current brake inspection cited by AMR-R03 and AMR-R06.",
                &["critx-workflow gsn inventory case.json --output inventory.json"],
                &[AUDIT],
            ),
            Stage(
                TRANSFORM,
                "regen.transformation-metrics/2",
                "Measure the ReqIF export of AMR-R01 through AMR-R09. Compare the clearance rule in the return conversion with the separate SysML v2 projection.",
                "Check the inventory against both conversion reports. Trace AMR-R03 through ReqIF and back to Sphinx-Needs.",
                &[
                    "regen measure --from rst-needs --to reqif --input requirements.rst --output trip --destination exchange.reqif --trace --inverse --needs-config ubproject.toml --mapping mapping.json --loss loss.json",
                ],
                &[AUDIT],
            ),
            Stage(
                "CX-ADD-GRAPH-IMPACT / CX-ADD-CHALLENGE",
                "critx.assurance-case/2",
                "Mark C1 invalid after the cleaning change. Trace every dependent route claim before reusing a stopping distance.",
                "Follow C1 to the route goals. Check which claims still depend on traction measured before the cleaning change.",
                &["critx-workflow gsn impact case.json --target C1"],
                &[
                    "critx-cert analyze case.json --input inventory.json --reader critx.assurance-case/2 --gsn C1",
                ],
            ),
            Stage(
                "CX-DOC-CLAIMS",
                "critx.run/1",
                "Separate 18 passing Python kinematic checks from the missing wet-floor stopping trial and overdue brake inspection.",
                "Count the 18 Python passes once. Look separately for a loaded wet-floor trial and a current brake inspection.",
                &[RUN],
                &[ROUTE],
            ),
            Stage(
                HANDOFF,
                "critx.trace-plan/1 / critx.assurance-case/2",
                "Verify the requirement trace plan and site argument offline. Keep the lane closed while G3 through G5 lack stopping, inspection and restart evidence.",
                "Check the trace plan and the whole case. Open site goals G3 through G5 block lane reinstatement even with a passing exchange.",
                &[TRACE, ROUTE],
                &[TRACE, ROUTE],
            ),
        ],
    ),
];

fn workflow(id: &str, route_prefix: &str) -> Result<Value> {
    let examiner = route_prefix == "/cert";
    let steps = WORKFLOWS
        .iter()
        .find_map(|(name, steps)| (*name == id).then_some(steps))
        .with_context(|| format!("unknown incident {id}"))?;
    let stages = steps
        .iter()
        .map(|Stage(rule, record, produce, inspect, commands, checks)| {
            json!({
                "rule": rule, "record": record,
                "action": if examiner { inspect } else { produce },
                "commands": if examiner { checks } else { commands },
            })
        })
        .collect::<Vec<_>>();
    Ok(json!({
        "lens": if examiner { "Offline examination" } else { "Prepared checkout" },
        "labels": ["Claim", "Graph & Trace", "Challenge", "Runner & Review", "ADD Bundle & CERT"],
        "stages": stages,
    }))
}

fn engineering(
    id: &str,
    route_prefix: &str,
    corpus: &BTreeMap<String, Vec<u8>>,
    manifest: &Value,
    cancel: &dyn Cancellation,
) -> Result<Value> {
    let mut story = story_record(corpus, "projects", id)?;
    let run = manifest["runs"]
        .as_array()
        .and_then(|runs| runs.iter().find(|run| run["project"] == id))
        .with_context(|| format!("missing host record for {id}"))?;
    let hashes = run["source_hashes"]
        .as_object()
        .context("missing host source hashes")?;
    for (name, hash) in hashes {
        let bytes = corpus
            .get(&format!("safety-workflows/{name}"))
            .with_context(|| format!("missing host source: {name}"))?;
        ensure!(
            *hash == regen_core::sha256(bytes),
            "host source differs: {name}"
        );
    }
    ensure!(
        hashes.contains_key(&format!("{id}/requirements.json"))
            && run["source_changed_during_run"]
                .as_array()
                .is_some_and(Vec::is_empty)
            && run["schema_errors"].as_array().is_some_and(Vec::is_empty)
            && run["requirements"]
                .as_array()
                .is_some_and(|a| !a.is_empty()),
        "missing or inconsistent host evidence for {id}"
    );
    let mut reading = story_frames(&mut story, story_record(corpus, "explorers", id)?)?;
    if id == "satellite" {
        let csv = corpus
            .get("safety-workflows/satellite/telemetry.csv")
            .filter(|data| data.len() <= 4096)
            .context("supply the ten telemetry samples (at most 4 KiB)")?;
        let samples = std::str::from_utf8(csv)?;
        ensure!(
            samples.lines().count() == 11
                && samples.lines().skip(1).all(|row| {
                    row.split(',').count() == 13
                        && row.split(',').enumerate().all(|(index, field)| {
                            if index == 10 {
                                field == "synthetic"
                            } else {
                                field.parse::<u16>().is_ok()
                            }
                        })
                }),
            "restore the ten synthetic tracker samples"
        );
        reading.insert("samples".into(), samples.into());
    }
    reading.insert("workflow".into(), workflow(id, route_prefix)?);
    reading.insert("trace".into(), trace::host(id, corpus, run, cancel)?);
    Ok(Value::Object(reading))
}

// Link to the supplied record at each handoff, including missing coverage.
// Some integrations have a local run or decision only, with no CERT result.
fn workflow_stages(id: &str) -> Result<Value> {
    let stages = match id {
        "isolette" => [
            ("Trace HAZ_HOT into ReqIF", "#chain"),
            ("Check the report index plan", "workflow/frozen-plan.json"),
            (
                "Read the scripted Studio review",
                "workflow/studio-review.json",
            ),
            ("Inspect open goals G5 and G6", "assess.json"),
        ],
        "cfs-monitor" => [
            ("Compare 596 cFE rows", "#chain"),
            ("Inspect the syntax check plan", "workflow/frozen-plan.json"),
            (
                "Review six cppcheck locations",
                "records/after/cppcheck.json",
            ),
            (
                "Read the local hold on 17 stubbed cFE service assumptions",
                "workflow/decision.json",
            ),
        ],
        "fprime-health" => [
            ("Inspect the design index", "#chain"),
            ("Check the native GoogleTest run", "records/native/run.json"),
            ("Compare seven marker mappings", "mapping.json"),
            ("Compare the return with the XML result", "#warning-trace"),
        ],
        "score-delivery" => [
            ("Trace SUP_DEFAULT into ReqIF", "#chain"),
            (
                "Check the supplier’s frozen plan",
                "workflow/frozen-plan.json",
            ),
            ("Compare the received revisions", "delivery/delta.json"),
            ("Inspect two unchecked obligations", "examination.json"),
        ],
        _ => anyhow::bail!("unknown integration {id}"),
    };
    let labels = match id {
        "isolette" => [
            "Exchange",
            "Syntax plan",
            "Scripted review",
            "CERT assessment",
        ],
        "cfs-monitor" => ["Exchange", "Syntax plan", "Analysis", "Example decision"],
        "fprime-health" => ["Exchange", "Test run", "Marker map", "Test scope"],
        "score-delivery" => ["Exchange", "Supplier plan", "Change", "CERT examination"],
        _ => anyhow::bail!("unknown integration {id}"),
    };
    Ok(Value::Array(
        labels
            .into_iter()
            .zip(stages)
            .map(|(label, (action, path))| {
                let href = if path.starts_with('#') {
                    path.to_owned()
                } else {
                    format!("../records/{id}/{path}.txt")
                };
                json!({"label": label, "action": action, "href": href})
            })
            .collect(),
    ))
}

// The selector uses the local requirements' descriptions. The cFE identifiers
// refer to dependencies, even when a host test exercises the same call site.
fn service_assumptions(corpus: &BTreeMap<String, Vec<u8>>) -> Result<Value> {
    let set = record(corpus, "cfs-monitor/records/selection/set.json")?;
    let requirements = set
        .get("requirements")
        .and_then(Value::as_array)
        .context("missing cFS requirements")?;
    let mut services = Vec::new();
    for row in requirements
        .iter()
        .filter(|r| r["domain"] == "service dependency")
    {
        let target = row.pointer("/targets/0").and_then(Value::as_str);
        let statement = row["shall"].as_str();
        ensure!(
            services.len() < 17
                && target.is_some_and(|s| !s.is_empty() && s.len() <= 32)
                && statement.is_some_and(|s| !s.is_empty() && s.len() <= 256),
            "restore the 17 cFE service dependencies in the monitor selection"
        );
        services.push(json!({"target":target, "statement":statement}));
    }
    ensure!(services.len() == 17, "incomplete cFE service selection");
    Ok(Value::Array(services))
}

// Show the first affected obligation for each recorded transfer. The receiver
// pins and the round-trip measurement are separate inputs to the assessment.
fn transfer_faults(corpus: &BTreeMap<String, Vec<u8>>) -> Result<Value> {
    let attacks = record(corpus, "score-delivery/attacks.json")?;
    let mut faults = Vec::new();
    for (key, label, check) in [
        ("wrong-baseline", "Wrong baseline", "bytes"),
        ("incomplete-transfer", "Missing test receipt", "packet"),
        ("changed-unit", "Changed unit", "bytes"),
        ("stale-acceptance", "Stale acceptance", "packet"),
        ("active-payload", "Substituted payload", "bytes"),
    ] {
        let finding = attacks
            .get(key)
            .and_then(|attack| attack.pointer("/findings/0"))
            .context("missing S-CORE finding")?;
        ensure!(
            ["criterion", "target", "outcome", "reason"]
                .iter()
                .all(|field| finding[*field]
                    .as_str()
                    .is_some_and(|s| !s.is_empty() && s.len() <= 64)),
            "restore the S-CORE finding for {key}"
        );
        faults.push(json!({
            "key":key, "label":label, "check":check, "criterion":finding["criterion"],
            "target":finding["target"], "outcome":finding["outcome"], "reason":finding["reason"]
        }));
    }
    Ok(Value::Array(faults))
}

fn integration(
    id: &str,
    corpus: &BTreeMap<String, Vec<u8>>,
    cancel: &dyn Cancellation,
) -> Result<Value> {
    check_provenance(id, corpus)?;
    let stages = workflow_stages(id)?;
    let (trace, views) = match id {
        "isolette" => (
            "after/trace.tsv",
            ["Hysteresis threshold", "Excursion & proof scope"],
        ),
        "cfs-monitor" => (
            "records/after/trace.tsv",
            ["Freshness & u16 wrap", "Executive assumptions"],
        ),
        "fprime-health" => (
            "records/trace.tsv",
            ["Cycle equality gate", "WarningTlm coverage gap"],
        ),
        "score-delivery" => {
            return Ok(json!({
                "workflow_stages": stages,
                "trial": {
                    "views": ["Lookup & receiver OpenMode", "Transfer fault checks"],
                    "faults": transfer_faults(corpus)?
                }
            }));
        }
        _ => anyhow::bail!("missing integration trace for {id}"),
    };
    let mut story = record(corpus, &format!("{id}/story.json"))?;
    let mut trial = story
        .pointer_mut("/data/trial")
        .context("missing comparison value")?
        .take();
    let number = |key: &str| {
        trial
            .get(key)
            .and_then(Value::as_i64)
            .context("missing comparison value")
    };
    let (min, max) = (number("min")?, number("max")?);
    ensure!(
        min < number("threshold")?
            && number("threshold")? < max
            && (min..=max).contains(&number("value")?),
        "invalid comparison range for {id}"
    );
    let fields = trial.as_object_mut().context("missing comparison value")?;
    fields.insert("views".into(), json!(views));
    if id == "cfs-monitor" {
        fields.insert("services".into(), service_assumptions(corpus)?);
    }
    let bytes = corpus
        .get(&format!("{id}/{trace}"))
        .context("missing project trace")?;
    ensure!(bytes.len() <= 64 * 1024, "trace exceeds 64 KiB for {id}");
    let report = story.pointer("/data/steps/0/report_text");
    let graph = trace::table(id, trace, std::str::from_utf8(bytes)?, corpus, cancel)?;
    Ok(Value::Object(Map::from_iter([
        ("workflow_stages".into(), stages),
        ("trial".into(), trial),
        ("report".into(), json!(report)),
        ("trace".into(), graph),
    ])))
}

pub(super) fn attach(
    root: &Path,
    formats: &Path,
    home: Option<&str>,
    (route_prefix, static_prefix): (&str, &str),
    mut parser: WorkflowMarkdownParser,
    output: &mut Vec<SourceFile>,
    cancel: &dyn Cancellation,
) -> Result<WorkflowMarkdownParser> {
    let packages = [
        "isolette/crate",
        "score-delivery/crate",
        "safety-workflows/medical",
    ];
    let mut corpus = capture(root, &packages, cancel)?;
    let pins = trails::pins()?;
    let manifest = trace::manifest(&corpus)?;
    let mut table = record(&capture(formats, &[], cancel)?, "cfs-monitor/table.json")?;
    let mut entries = Vec::new();
    for project in &PROJECTS {
        let id = project.id;
        check_cancel(cancel)?;
        let (image_path, mut reading) = match project.illustration {
            Illustration::Scene(_) => (
                format!("html-redesign/projects/{id}-preview.svg"),
                engineering(id, route_prefix, &corpus, &manifest, cancel)?,
            ),
            Illustration::Diagram(_) => (
                format!("{id}/figure.svg"),
                integration(id, &corpus, cancel)?,
            ),
        };
        let trail = trails::reading(id, &corpus, &pins)?;
        output.push(SourceFile {
            path: format!("{static_prefix}examples/{id}/source-trace.json"),
            bytes: serde_json::to_vec_pretty(&trail)?,
        });
        let fields = reading.as_object_mut().context("missing project reading")?;
        fields.insert("trail".into(), trail);
        if id == "cfs-monitor" {
            fields.insert("services".into(), table.take());
        }
        let image = corpus
            .remove(&image_path)
            .context("missing project illustration")?;
        if matches!(project.illustration, Illustration::Scene(_)) {
            let scene = corpus
                .remove(&format!("html-redesign/projects/{id}-scene.svg"))
                .context("missing project scene")?;
            output.push(SourceFile {
                path: format!("{static_prefix}examples/{id}/plates.svg"),
                bytes: illustrated_scene(&scene)?,
            });
        }
        let prompt = if route_prefix == "/cert" {
            project.assessment
        } else {
            project.situation
        };
        entries.push(project.entry(
            String::from_utf8(image)?,
            prompt,
            format!("{}/examples/{id}/", route_prefix.trim_end_matches('/')),
            reading,
        ));
        let dir = formats.join(id);
        let mut chain =
            example_chain::load(&dir)?.with_context(|| format!("missing chain for {id}"))?;
        chain.home = home.map(|home| format!("{home}/{id}"));
        parser = parser.with_chain(id, &chain)?;
        for file in chain
            .published()
            .with_context(|| format!("cannot render the {} trace", project.title))?
        {
            output.push(SourceFile {
                path: format!("{static_prefix}examples/{id}/{}", file.path),
                bytes: file.bytes,
            });
        }
    }
    // Serve selected sources as inert text, including code, patches and upstream excerpts.
    for (name, bytes) in corpus {
        output.push(SourceFile {
            path: format!("{static_prefix}examples/records/{name}.txt"),
            bytes,
        });
    }
    Ok(parser.with_projects(Value::Array(entries)))
}
