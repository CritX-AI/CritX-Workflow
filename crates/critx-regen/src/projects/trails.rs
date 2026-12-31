//! Selected readings of the shipped originals. The annotations are editorial;
//! only the line ranges are quotations. No reader runs a test or awards credit.
use super::{BTreeMap, Context, Result, Value, ensure, json};

struct Trail {
    anchor: &'static str,
    question: &'static str,
    requirement: &'static str,
    open: &'static str,
    steps: &'static [Step],
}

// Role, file in the corpus, inclusive one-based lines, interpretation.
struct Step(&'static str, &'static str, usize, usize, &'static str);

const TRAILS: &[(&str, Trail)] = &[
    (
        "satellite",
        Trail {
            anchor: "replay-trace",
            question: "Trace replay rejection on a valid checksum",
            requirement: "SAT-R01",
            open: "The C test injects a repeat. To identify its cause on a spacecraft, capture the driver’s buffer ownership and interrupt order. The Python model explores one possible order.",
            steps: &[
                Step(
                    "Requirement",
                    "safety-workflows/satellite/requirements.json",
                    3,
                    8,
                    "A checksum detects damage. A receiver must also check whether the observation is new. Two tests cover different ordering cases.",
                ),
                Step(
                    "Synthetic log",
                    "safety-workflows/satellite/telemetry.csv",
                    4,
                    6,
                    "Read columns four and five. The transport counter advances from 8102 to 8104 while acquisition 4102 repeats; this synthetic telemetry drives the scene rather than recording an actual flight.",
                ),
                Step(
                    "C monitor",
                    "safety-workflows/satellite/monitor.c",
                    6,
                    13,
                    "After the first accepted sample, a repeat makes delta zero. The order check fails even when the frame passes its age and integrity checks.",
                ),
                Step(
                    "Replay test",
                    "safety-workflows/satellite/test_monitor.c",
                    13,
                    19,
                    "The test constructs its own frames. At 150 ms it repeats acquisition 3 and expects the secondary tracker. The primary returns only after three fresh frames.",
                ),
                Step(
                    "Host output",
                    "safety-workflows/evidence/satellite.stdout.txt",
                    1,
                    2,
                    "The replay and ordering groups both reported a pass. Match their names to the requirement before looking at the run manifest.",
                ),
                Step(
                    "Run manifest",
                    "safety-workflows/evidence/manifest.json",
                    82,
                    94,
                    "The manifest records both expected tests and no missing names for SAT-R01. A passing host group says nothing about which field the flight adapter forwards.",
                ),
            ],
        },
    ),
    (
        "automotive",
        Trail {
            anchor: "survivor-trace",
            question: "Trace survivor latching after fallback recovery",
            requirement: "AUTO-SW-007",
            open: "The test controls the packet sequence. Measure both planners’ authentication delays under competing traffic before assuming either path can meet its deadline.",
            steps: &[
                Step(
                    "Requirement",
                    "safety-workflows/automotive/requirements.json",
                    8,
                    8,
                    "Losing the fallback starts a minimum-risk maneuver on the primary channel. A later loss of that survivor requires an emergency request.",
                ),
                Step(
                    "C supervisor",
                    "safety-workflows/automotive/supervisor.c",
                    72,
                    76,
                    "Once the primary is performing the maneuver, only its continued validity matters. Restoring the fallback cannot reset this state.",
                ),
                Step(
                    "Survivor test",
                    "safety-workflows/automotive/test_supervisor.c",
                    111,
                    117,
                    "The test removes the fallback, restores it, then advances only the fallback sequence. The last call must request emergency action.",
                ),
                Step(
                    "Host output",
                    "safety-workflows/evidence/automotive.stdout.txt",
                    7,
                    7,
                    "This is the named survivor test. The browser’s age control illustrates a different way to invalidate the primary.",
                ),
            ],
        },
    ),
    (
        "medical",
        Trail {
            anchor: "epoch-trace",
            question: "Trace scan and epoch checks across a restart",
            requirement: "MED-SW-002",
            open: "A gate decision covers frame admission without verifying the display path. After an abort, check the device’s display, export path and cached previews for partial volumes.",
            steps: &[
                Step(
                    "Requirement",
                    "safety-workflows/medical/requirements.json",
                    10,
                    14,
                    "Check both identifiers. The requirement still says proposed, even though a host test exercised it.",
                ),
                Step(
                    "Rust gate",
                    "safety-workflows/medical/src/lib.rs",
                    67,
                    72,
                    "A previous abort takes priority. Otherwise, a mismatch in either the scan ID or the epoch rejects the frame.",
                ),
                Step(
                    "Identity test",
                    "safety-workflows/medical/src/lib.rs",
                    124,
                    129,
                    "Each assertion starts with a fresh gate. The second keeps the scan ID and changes only the epoch, so an ID-only implementation would fail.",
                ),
                Step(
                    "Host output",
                    "safety-workflows/evidence/medical.stdout.txt",
                    10,
                    10,
                    "The Rust runner reports the identity test once. Its later PASS entry summarizes the same test.",
                ),
                Step(
                    "Device scope",
                    "safety-workflows/medical/verification-status.json",
                    5,
                    8,
                    "The release build completed on the host. Target timing and clinical validation have no recorded run here.",
                ),
            ],
        },
    ),
    (
        "amr",
        Trail {
            anchor: "clearance-trace",
            question: "Trace speed dominance in the stopping envelope",
            requirement: "AMR-R03",
            open: "The model assumes braking performance. Measure loaded stops on the treated floor and check the brake inspection separately before reusing the route.",
            steps: &[
                Step(
                    "Requirement",
                    "safety-workflows/amr/requirements.json",
                    22,
                    29,
                    "A low command cannot reduce the required clearance while the vehicle is still moving faster.",
                ),
                Step(
                    "Python model",
                    "safety-workflows/amr/envelope.py",
                    75,
                    77,
                    "The protective field must accommodate the greater speed. Equality at the limit passes this comparison.",
                ),
                Step(
                    "Speed test",
                    "safety-workflows/amr/test_envelope.py",
                    43,
                    46,
                    "The test requests 300 mm/s while the robot still travels at 1,000 mm/s. With only 1,200 mm clear, it expects motion to be inhibited.",
                ),
                Step(
                    "Host output",
                    "safety-workflows/evidence/amr.stdout.txt",
                    1,
                    2,
                    "These lines describe one test: the runner’s result and its summary. The pass means the model denied motion.",
                ),
            ],
        },
    ),
    (
        "fprime-health",
        Trail {
            anchor: "warning-trace",
            question: "Trace HTH-002 from design to the early return in WarningTlm",
            requirement: "HTH-002",
            open: "WarningTlm returns before the warning assertions. To test the claim, withhold replies, check the count after each scheduler call and require the event and telemetry at the warning threshold. A missing event must fail the test.",
            steps: &[
                Step(
                    "F Prime design",
                    "fprime-health/excerpt/Svc/Health/docs/sdd.md",
                    14,
                    14,
                    "Health sends a ping to each monitored component, measuring timeout cycles rather than wall-clock seconds. The design specifies how to test the count later in the same file.",
                ),
                Step(
                    "Test intent",
                    "fprime-health/excerpt/Svc/Health/docs/sdd.md",
                    99,
                    101,
                    "The design expects a countdown and checks of warning events and telemetry, specifying the planned test rather than an executed result.",
                ),
                Step(
                    "Derived model",
                    "fprime-health/figure-data.json",
                    32,
                    32,
                    "This local reading of the implementation describes an increasing count and a fatal check before the warning. Compare it with the design before choosing an expected count.",
                ),
                Step(
                    "Marker map",
                    "fprime-health/records/trace.tsv",
                    3,
                    3,
                    "An authored mapping links the design ID to ISF-HTH-002. The trace points to the tester at line 175 and to row 1 of the mapped report, counting from zero.",
                ),
                Step(
                    "Test call",
                    "fprime-health/records/markers.json",
                    15,
                    22,
                    "The GoogleTest wrapper starts at line 12 and calls warningTlm at line 14. Inspect the tester body separately: the return at line 181 precedes its assertions, and the C++ files remain pinned upstream references outside the local excerpts.",
                ),
                Step(
                    "GoogleTest XML",
                    "fprime-health/records/native/health.xml",
                    5,
                    5,
                    "The report identifies the wrapper without confirming which assertions ran, so its completed status remains compatible with returning early.",
                ),
            ],
        },
    ),
    (
        "cfs-monitor",
        Trail {
            anchor: "wrap-trace",
            question: "Trace 16-bit counter rollover before and after the patch",
            requirement: "REQ-MON-4",
            open: "The host supplies the message ID through a stub. Compare the local wrap result with the separate cSB4311 row marked not tested before relying on the flight service.",
            steps: &[
                Step(
                    "NASA service",
                    "cfs-monitor/excerpt/docs/cFE_FunctionalRequirements.csv",
                    533,
                    533,
                    "The core Flight Executive must supply the message ID. The local monitor uses that ID to pick the stream whose counter it checks.",
                ),
                Step(
                    "Local rule",
                    "cfs-monitor/requirements.md",
                    23,
                    23,
                    "The monitor adds a 16-bit increment limit as a local requirement separate from NASA’s service obligations.",
                ),
                Step(
                    "C test",
                    "cfs-monitor/app/tests.c",
                    37,
                    44,
                    "The second sample wraps from 65,534 to 2. That increment of four is legal. The next increment, from 2 to 7, exceeds the limit.",
                ),
                Step(
                    "Before patch",
                    "cfs-monitor/records/before/gcc/tests.xml",
                    18,
                    23,
                    "CTest records the failed assertion for the second report. The old comparison treated every decrease as suspicious.",
                ),
                Step(
                    "C patch",
                    "cfs-monitor/change/counter-wrap.patch",
                    6,
                    9,
                    "The patch drops the decrease check. Narrowing the difference to 16 bits before comparing it with the limit allows the wrap.",
                ),
                Step(
                    "After patch",
                    "cfs-monitor/records/after/gcc/tests.xml",
                    18,
                    21,
                    "The same CTest case now completes without the failure. Compare the local result with the service assumption below.",
                ),
                Step(
                    "Service gap",
                    "cfs-monitor/records/after/trace.tsv",
                    5,
                    5,
                    "The trace lists no test for the service itself. A passing use of the stub cannot fill that gap.",
                ),
            ],
        },
    ),
    (
        "isolette",
        Trail {
            anchor: "alarm-trace",
            question: "Trace upper-endpoint alarm retention across the patch",
            requirement: "REQ_MA_3",
            open: "The local model uses one temperature reading. A fault that corrupts that shared reading could still mislead both heater and alarm. Test the installed warning path independently.",
            steps: &[
                Step(
                    "Local rule",
                    "isolette/requirements.rst",
                    21,
                    26,
                    "This paraphrase points to the INSPECTA model. At either endpoint the previous alarm command must survive.",
                ),
                Step(
                    "Regression",
                    "isolette/crate/src/tests.rs",
                    26,
                    31,
                    "The test starts with each previous command. Starting only with the alarm off would hide an unwanted reset.",
                ),
                Step(
                    "Before patch",
                    "isolette/regression.txt",
                    1,
                    4,
                    "Running the corrected test against the baseline exposes Off where the alarm should stay On.",
                ),
                Step(
                    "Rust patch",
                    "isolette/change/upper-endpoint.patch",
                    4,
                    11,
                    "The added comparison preserves the previous command at the upper endpoint as well as the lower one.",
                ),
                Step(
                    "After patch",
                    "isolette/after/tests.txt",
                    5,
                    5,
                    "The corrected code passes the regression; the test observes the returned command without verifying audible annunciation at the bedside.",
                ),
            ],
        },
    ),
    (
        "score-delivery",
        Trail {
            anchor: "default-trace",
            question: "Trace default-value priority to the C++ opening policy",
            requirement: "SUP_DEFAULT",
            open: "Inspect the receiver’s actual opening policy and try a missing key against the installed store. Neither the Rust test nor the packet examination records that read.",
            steps: &[
                Step(
                    "Supplier rule",
                    "score-delivery/delivery/after/requirements.rst",
                    32,
                    36,
                    "The supplier adds a priority rule to the upstream retrieval requirement. An explicitly written zero counts as a value.",
                ),
                Step(
                    "Rust lookup",
                    "score-delivery/delivery/after/lib.rs",
                    5,
                    8,
                    "The function receives values after loading. It cannot determine whether the receiver opened the default store.",
                ),
                Step(
                    "Supplier tests",
                    "score-delivery/delivery/after/lib.rs",
                    15,
                    27,
                    "Compare a written zero with a missing key. Only the missing key can select the supplied 42.",
                ),
                Step(
                    "Test output",
                    "score-delivery/delivery/after/tests.txt",
                    3,
                    5,
                    "The three recorded cases exercise the supplied options. They do not open a C++ store.",
                ),
                Step(
                    "S-CORE API",
                    "score-delivery/excerpt/persistency/score/kvs/kvs_types.h",
                    90,
                    99,
                    "The upstream C++ interface permits ignoring defaults. Under that policy an existing default need never reach the lookup.",
                ),
            ],
        },
    ),
];

fn trail(id: &str) -> Result<&'static Trail> {
    TRAILS
        .iter()
        .find_map(|(name, trail)| (*name == id).then_some(trail))
        .with_context(|| format!("missing source trail for {id}"))
}

// A supplied atlas has its own inventory. Do not silently attach these line
// numbers and interpretations to a different, internally consistent edition.
pub(super) fn pins() -> Result<Value> {
    critx_wire::parse_unique_json(include_bytes!(concat!(
        env!("OUT_DIR"),
        "/examples/projects/corpus/SHA256SUMS.json"
    )))?
    .get_mut("sha256")
    .map(Value::take)
    .context("missing project digests")
}

pub(super) fn reading(id: &str, corpus: &BTreeMap<String, Vec<u8>>, pins: &Value) -> Result<Value> {
    let trail = trail(id)?;
    let original = |path: &str| -> Result<&[u8]> {
        let bytes = corpus
            .get(path)
            .with_context(|| format!("missing source for {}: {path}", trail.requirement))?;
        ensure!(
            pins.get(path).and_then(Value::as_str) == Some(regen_core::sha256(bytes).as_str()),
            "source edition differs: {path}"
        );
        Ok(bytes)
    };
    // A report's own digest cannot establish its links to the recorded run.
    if id == "fprime-health" {
        for path in [
            "fprime-health/provenance.json",
            "fprime-health/mapping.json",
            "fprime-health/records/findings.json",
            "fprime-health/records/native/run.json",
        ] {
            original(path)?;
        }
    }
    let mut steps = Vec::with_capacity(trail.steps.len());
    for &Step(role, path, first, last, note) in trail.steps {
        let text = std::str::from_utf8(original(path)?)?;
        let mut lines = text.split_inclusive('\n');
        let mut advance = |mut offset, count| -> Result<usize> {
            for _ in 0..count {
                offset += lines
                    .next()
                    .with_context(|| format!("missing lines {first}–{last} of {path}"))?
                    .len();
            }
            Ok(offset)
        };
        ensure!(
            first >= 1 && last >= first,
            "invalid line range {first}–{last} in {path}"
        );
        let start = advance(0, first - 1)?;
        let end = advance(start, last - first + 1)?;
        let excerpt = text.get(start..end).context("invalid source excerpt")?;
        // Drop just the last terminator. All interior CRLFs and blank lines
        // belong to the quotation, even though HTML normalizes them for display.
        let quote = excerpt
            .strip_suffix("\r\n")
            .or_else(|| excerpt.strip_suffix('\n'))
            .unwrap_or(excerpt);
        steps.push(json!({
            "role": role, "source": path, "first_line": first, "last_line": last,
            "sha256": pins.get(path), "quote": quote, "interpretation": note,
        }));
    }
    Ok(json!({
        "project": id, "anchor": trail.anchor, "question": trail.question,
        "requirement": trail.requirement, "unobserved": trail.open,
        "steps": steps,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, path::Path};

    #[test]
    fn rejects_a_different_report_even_when_the_selected_test_name_survives() -> Result<()> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/projects/corpus");
        let project = "cfs-monitor";
        let mut files = BTreeMap::new();
        for step in trail(project)?.steps {
            files.insert(step.1.to_owned(), fs::read(root.join(step.1))?);
        }
        let pins = pins()?;
        let baseline = "cfs-monitor/records/before/gcc/tests.xml";
        let corrected = "cfs-monitor/records/after/gcc/tests.xml";
        let prior = files.get(baseline).context("baseline report")?.clone();
        files.insert(corrected.to_owned(), prior);
        let refusal = reading(project, &files, &pins)
            .err()
            .context("wrong report was credited")?;
        assert!(refusal.to_string().contains(corrected));
        Ok(())
    }
}
