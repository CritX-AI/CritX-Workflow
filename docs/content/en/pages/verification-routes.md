+++
title = "Verification routes for C, C++, and Rust"
description = "Choose checks for your tool or safety-critical target."
assurance = ["critx-workflow:G28", "critx-workflow:G29", "critx-workflow:G33", "assurance:ProjectModes", "assurance:Recipes"]
template = "page.html"
slug = "verification-routes"
nav = "verification-routes"
+++

:::lead
Choose checks that expose the failure your requirement rules out. A passing host test can establish that a decoder rejects a malformed length on that host. A claim about the deployed controller also depends on the target integer widths, byte order, compiler options and interface that delivered the length.
:::

Workflow inspects your source layout and prepares a verification recipe. You can start with an installed CLI and a source directory. Planning requires no running agent, build service or installed prover. Running a step requires its toolchain, inputs and selected execution environment.

:::heading level=2 id=quickstart
Inspect an existing checkout without changing its build
:::

From the parent directory of a C, C++ or Rust checkout named `firmware`, keep the assessment in a separate directory. These commands work in a POSIX shell and PowerShell.

```sh
critx-workflow --root firmware project attach --overlay assessment --domain safety-critical --strength V4
critx-workflow --root firmware --overlay assessment repo-graph build
critx-workflow --root firmware --overlay assessment project recipe --output baseline
```

1. Read `assessment/project.json` for the canonical subject, detected languages, build systems and gaps. Attachment compares the tree before and after writing the external files.
2. Inspect `assessment/.critx/repo-graph.json` for the affected sources. Keep the same subject and overlay together on subsequent calls.
3. Inspect `assessment/baseline/verification-recipe.json` and `inventory.json`. This first bundle contains inputs. Without a recorded report the corresponding observation remains open.

:::heading level=2 id=choose
Choose where to keep verification state
:::

Use one of these entry points for each project. A tool defaults to V3 and a safety-critical system to V4. A requirement can select a different strength from V2 through V5. State the property and justify that selection in the [assurance argument](/workflow/assurance-driven-development/).

```regen-diagram
{
  "format":"regen.diagram/1", "id":"project-evidence", "title":"Project inputs and offline examination",
  "interactive": false,
  "description":"The onboarding mode determines where state lives. Each evidence directory contains its own inventory and originals.",
  "root":"overview", "views":[{
    "id":"overview", "title":"Project inputs and offline examination", "size":"fit",
    "description":"The onboarding mode determines where state lives. Each evidence directory contains its own inventory and originals.",
    "layout":{"kind":"architecture","direction":"down"},
    "nodes":[
      {"id":"new","label":"New build","technical":"project init"},
      {"id":"migrate","label":"Existing build","technical":"project migrate"},
      {"id":"attach","label":"Read-only subject","technical":"project attach --overlay"},
      {"id":"root","label":"Selected workspace","technical":"Subject and state","focal":true},
      {"id":"recipe","label":"Steps and reports","technical":"project recipe"},
      {"id":"measurement","label":"Target samples","technical":"project measurement"},
      {"id":"pair","label":"Probe comparison","technical":"project equivalence"},
      {"id":"examiner","label":"Offline examination","technical":"critx-cert verify","focal":true}
    ],
    "edges":[
      {"id":"new-root","from":"new","to":"root"},
      {"id":"migrate-root","from":"migrate","to":"root"},
      {"id":"attach-root","from":"attach","to":"root"},
      {"id":"root-recipe","from":"root","to":"recipe"},
      {"id":"root-measurement","from":"root","to":"measurement"},
      {"id":"root-pair","from":"root","to":"pair"},
      {"id":"recipe-examiner","from":"recipe","to":"examiner"},
      {"id":"measurement-examiner","from":"measurement","to":"examiner"},
      {"id":"pair-examiner","from":"pair","to":"examiner"}
    ]
  }]
}
```

### Start with a new project

```sh
critx-workflow --root decoder project init --lang rust --domain tool --strength V3 --guidelines critx-guidelines
critx-workflow --root controller project init --lang c --domain safety-critical --strength V5
critx-workflow --root gateway project init --lang cpp --domain safety-critical --strength V4
```

Each command creates the root if necessary, writes `.critx/project.json`, prepares private work, review and evidence directories, and writes `verification-recipe.json`. The first command requires a Guidelines Git checkout named `critx-guidelines`. Omit that option to defer the lock. Initialization checks for file collisions before publishing. Use `--force` only when replacing scaffold files, including build manifests, is intended.

Rust receives a workspace lint baseline, a toolchain pin and a nextest CI profile. C and C++ receive a CMake project, configure, build and test presets, and a clang-tidy configuration. Use `--lang polyglot` for both sets. Safety-critical projects and targets of V4 or V5 also receive `proof-tools.toml`. Add production targets, tests and proof harnesses before collecting results.

### Migrate a working build

```sh
critx-workflow --root service project migrate --domain tool --target-strength V3 --output adoption
critx-workflow --root service project recipe --from adoption --output first-review
```

Migration leaves Cargo, CMake and Make build files intact. Read the summary and `gap_steps` in `service/adoption/migration-plan.json`. Compare the detected tests, analysis configuration and proof sources with the actual CI commands. The scan recognizes Unity headers, fuzz directories and fuzz harness markers. A `Gap` title marks a proposed step for which the scan lacked support. A detected marker also needs a run before it can support a claim.

The directory includes the recipe, `lint-ratchet.policy.json` and `lint-context.template.json`. Omit both `--output adoption` and `--from adoption` to keep these files at the project root. With an overlay, relative output directories start there.

:::details summary="Keep legacy diagnostics visible while rejecting new ones"

1. Select the reviewed base revision, target, packages, feature set and analyzer version. Retain the original diagnostic stream and the mapping that produced the SARIF view. For Clippy, the installed mapping is `clippy-jsonl.toml`.
2. Fill the lint context with the current report and justification class bindings, the target and features, item source ranges and suppressions. Populate `baseline` from the reviewed sites, identified by lint, package, file and item. The template's empty fields require real observations.
3. For a compatible CERT installation, assess the bound report with the `lint-ratchet` preset. The inventory must include the mapping, context and every original they reference.

```sh
critx-cert assess clippy.jsonl --input inventory.json --reader sarif@2.1.0 --preset lint-ratchet --mapping clippy-jsonl.toml --lint-context lint.json --format text
```

A new site fails even when another site disappears. Remove a fixed site from the baseline in the same revision. Missing target or item coverage leaves the site unexamined. The stage policy checks invocation completion. The baseline comparison requires the context as well.

:::

### Keep all Workflow writes outside the subject

Use the [attachment commands](#quickstart) for a supplier checkout, an immutable release tree or a project whose tool setup must stay unchanged. Choose disjoint directories without symbolic links. An overlay inside the subject, an ancestor of it or the subject itself is refused.

Set `CRITX_OVERLAY_DIR` to reuse a selection in one shell. An explicit `--overlay` takes precedence. Remove the setting when switching projects.

```sh
export CRITX_OVERLAY_DIR="$PWD/assessment"
critx-workflow --root firmware repo-graph overview
unset CRITX_OVERLAY_DIR
```

```powershell
$env:CRITX_OVERLAY_DIR = Join-Path $PWD 'assessment'
critx-workflow --root firmware repo-graph overview
Remove-Item Env:CRITX_OVERLAY_DIR
```

Source files, manifests and tests come from the subject. Workflow keeps its lock, work records, graph, annotations, rendered views, ADD outputs and recipe in the overlay. Run external build commands in a separate build copy or runner workspace. Shell redirection and a compiler invoked directly have their own output paths.

:::heading level=2 id=strength
Match the method to the claim
:::

[CritX guidelines](https://critx.ai/guidelines/verification/) define the strength of the evidence. Workflow records the requested strength per step. The [work profile](/workflow/workflows/) governs planning, dispatch and review. A completed step supports only the property and domain its results establish.

| Strength | Dependable tool development | Safety-critical systems engineering |
| --- | --- | --- |
| ![](/workflow/assets/ranks/v1.svg) `V1` | Review the format, rejection rules and compatibility contract independently. | Review the system requirement, failure response and assumptions about hardware. |
| ![](/workflow/assets/ranks/v2.svg) `V2` | Compare specified inputs and golden outputs and reconcile the test list. | Check requirement-derived cases at the selected interface and retain the target identity. |
| ![](/workflow/assets/ranks/v3.svg) `V3` | Partition the input space, exercise every boundary and combine fuzzing with analysis. | Include timing boundaries, fault injection, target cells and deployment configuration. |
| ![](/workflow/assets/ranks/v4.svg) `V4` | Prove parser bounds over a stated input size with Kani or CBMC. | Model the transition bound, show each required property is reachable and discharge unwinding assertions. |
| ![](/workflow/assets/ranks/v5.svg) `V5` | Discharge source-derived obligations or prove a model and exhaustively compare the implementation. | Relate the contract to the system requirement and verify its preconditions at the physical interface. |

**Verification strengths:** ![](/workflow/assets/ranks/v1.svg) `V1` — Reviewed; ![](/workflow/assets/ranks/v2.svg) `V2` — Example-tested; ![](/workflow/assets/ranks/v3.svg) `V3` — Systematically tested; ![](/workflow/assets/ranks/v4.svg) `V4` — Bounded proof; ![](/workflow/assets/ranks/v5.svg) `V5` — Tied model or deductive proof.

:::heading level=2 id=tests
Reconcile tests and analyze the production configuration
:::

Before execution, record the required test IDs for each target and build configuration independently of runner discovery. Compare this list by identity with discovery and the JUnit report from the same attempt. A filter that removes a test before discovery can leave both outputs in agreement. Keep missing members unresolved and ignored outcomes unknown. An empty or entirely ignored suite supplies no observed pass. Retain skips, failures, retries and the tool exit status alongside the report.

### C and C++

For a CMake project with test targets registered through CTest, run the following in a writable build copy with CMake 3.25 or later. The generated configure preset requests a compilation database. Use a generator that emits it.

```sh
cmake --preset verify
cmake --build --preset verify
ctest --test-dir build --show-only=json-v1
ctest --test-dir build --output-on-failure --no-tests=error --output-junit report.xml
clang-tidy -p build src/decoder.c
cppcheck --project=build/compile_commands.json --xml --xml-version=2 --error-exitcode=1 2> cppcheck.xml
```

Select the production translation unit for clang-tidy. Check the include paths, macros and compiler target in the database. Repeat for affected C++ units. The CTest command writes JUnit to `build/report.xml`. For native CTest XML use the `ctest-xml` reader on a compatible examiner. Select `junit` for JUnit output.

For a C++ GoogleTest executable, compare `--gtest_list_tests` with `--gtest_output=xml:report.xml` using the same filter. Map parameterized test names consistently across the binary and CTest. A cross-compiled binary must run in its intended environment. Carry host simulation and target results in separate cells.

### Rust

Use the pinned toolchain and cached dependencies. Install nextest for the CI profile and a compatible nightly with Miri for the interpreter step. Run from the writable workspace root.

```sh
cargo nextest list --workspace --all-targets --offline --message-format json
cargo nextest run --workspace --all-targets --offline --profile ci --no-tests=fail
cargo test --doc --workspace --offline
cargo clippy --workspace --all-targets --offline --message-format=json
cargo +nightly miri test --workspace --offline
```

Keep nextest discovery and `.test-chain-nextest/ci/junit.xml` together. Record doctests separately. Retain the Clippy JSON Lines stream and invocation status for SARIF mapping. Miri exercises the paths the selected tests reach. Use target runs for foreign functions, interrupts and device behavior outside that model.

### Select checks for a change

In a catalog workspace, use the `cli` feature and run `critx-workflow verify --incremental --base HEAD --plan-only`. The plan traces changed inputs to suites and gates. A partial graph or an unowned changed file widens the selection. Inspect the fallback reasons before narrowing the plan with `--stages`, `--targets` or `--suites`.

Remove `--plan-only` to start the selected campaign. A local run needs the matching runner toolchain, offline dependencies and, on Linux, the guarded validation script and user service manager. Use `critx-workflow verify status RUN` to check the retained inventory. Exit 0 reports a plan, a settled selection or an unchanged comparison. Exit 1 indicates pending or incomplete work. Exit 2 indicates a refusal. After correcting a missing input, use `critx-workflow verify --incremental --resume-from latest` to compare each cell and recheck its originals.

For projects that use a Cargo overlay, the cell identity includes its resolved path providers. A changed provider source invalidates reuse even when the workspace and lockfile stay fixed. A null `providers_sha256` means the runner could not capture the full inventory. The cell then needs a fresh run.

For a full selection, use `critx-workflow verify --mode release --json` on a clean, complete Git tree. The Rust controller leaves unavailable transports and outstanding gates pending. Use the campaign guide in `tools/test-environments/X64-CAMPAIGN.md` for the existing multi-host procedure. Both domain acceptance and release authorization remain separate decisions.

:::heading level=2 id=formal
Check bounds and proof obligations
:::

For V4, choose a harness that calls the production function. Declare the input encoding, maximum length or number of transitions, environment assumptions and assertions. Use a separate reachability check for assumptions that could exclude the failing path.

```sh
cargo kani --harness check_decoder --default-unwind 8
cbmc proofs/harness.c src/decoder.c --unwind 8 --unwinding-assertions --json-ui
```

Replace the harness and bound with those justified by your property. The scaffold's bound of eight is a starting value. An insufficient bound, unreachable assertion or unmodeled compiler behavior leaves a gap. Preserve property IDs, reachability results and unwind status in the Kani or CBMC report.

:::details summary="V5 contracts, solver results and the production agreement check"

For C, state the valid memory ranges, arithmetic model and postconditions in ACSL. For C++ or Rust, a separate Lean 4 model needs a mechanical link to the production kernel. For SMT, derive the formula from the source obligation and retain the derivation and solver pin.

```sh
frama-c -wp -wp-rte src/decoder.c
lake build
z3 -smt2 proofs/obligations.smt2
```

Inspect every Frama-C WP obligation and runtime precondition. For Z3, check that the submitted query encodes the negation of the claimed property. A timeout or `unknown` leaves the obligation open. A successful build alone cannot supply a proof receipt.

Under `CX-VERIFY-TIE`, enumerate the entire claimed finite domain through both the Lean evaluator and a harness linked to the production C, C++ or Rust implementation. Compare input encodings, returned values, state transitions and every rejection. Record the domain cardinality, examined count, mismatches and both implementation digests. Check the theorem's dependencies for admitted axioms. A single disagreement defeats transfer over that domain.

Keep an untied theorem as documentation. Sampled comparisons support V2 for the observed cases or V3 when they systematically cover declared classes. Preserve the checker-produced `critx-proof-receipt/1` and its supporting originals. A console transcript alone cannot substitute for that record.

:::

:::heading level=2 id=stage
Stage the recipe and examine its originals
:::

A recipe describes steps. Workflow runs installed suites through [frozen cells](/workflow/workflows/). For project-specific tools, retain the original outputs from the selected runner or build. Check the step IDs, arguments, input scope and readers before supplying outputs. For the attached C project above, place the JUnit and cppcheck reports in `assessment` and use a fresh destination.

```sh
critx-workflow --root firmware --overlay assessment project recipe --output delivery --record-output ctest=report.xml --record-output cppcheck=cppcheck.xml
cd assessment/delivery
critx-cert audit inventory.json
critx-cert verify verification-recipe.json --reader critx.verification-recipe/1 --input inventory.json
```

Workflow stages the exact originals, binds each supplied report under `supplier/` and records the inventory length and SHA-256 in the canonical recipe. Keep the recipe beside its inventory to avoid a circular digest. An omitted report remains unrecorded. Workflow leaves `executed`, `certified` and `authorized` false.

For every V5 step, supply two `critx-proof-receipt/1` originals. The proof and the `exhaustive-agreement` result must bind the same model and inputs. For example, use `--report lean:proof=proof.json --report lean:agreement=agreement.json`. Include the statement, model, configuration, implementation, tool and execution originals in the step inputs so CERT can check both receipts.

Use a CERT build whose capabilities include the recipe reader and the repeat command. Verification examines the supplied bytes offline. For independent repetition, pass `--tool <DRIVER>=<ABS_EXECUTABLE>` for each selected driver. Verify the executable pin on the recipient host and use a clean execution environment. The recipe cannot grant execution authority. To repeat only the CTest step, substitute your local executable path below.

```sh
critx-cert repeat --help
critx-cert repeat verification-recipe.json --input inventory.json --allow-exec --step ctest --tool ctest=/opt/cmake/bin/ctest
```

Compare the repeat observation with the recorded result for the same property, input digest, target and bound. Preserve divergent attempts and any missing evidence in the [handoff](/workflow/handoff/). Domain acceptance and publication remain separate decisions.

:::heading level=2 id=measurement
Bind target samples to a measured environment
:::

Use `project measurement` when a requirement limits a quantity observed on a simulator, bench or device. Supply the actual image, stimulus and sample stream as regular files under the selected root. An attached overlay takes precedence for each key. Use a fresh output directory for each run.

Set `--environment` to the environment that produced the samples. Set `--required-environment` from the requirement. In increasing order, the levels are `sil_simulation`, `hil_bench` and `embedded_target`. An omitted floor imposes no minimum. Staging preserves an unmet floor so that a simulator run cannot silently count as a bench run.

For a response limit of 12.5 µs, a CSV stream with the header `seq,timestamp_us,response_us` and at least two samples, use the following command from the directory containing the originals.

```sh
critx-workflow project measurement --id response --environment hil_bench --required-environment hil_bench --target-id board-2 --clock-domain monotonic_us --artifact controller.bin --stimulus steps.jsonl --samples samples.csv --channel response:response_us:us:10:2:0..125:R1 --output measured
```

Repeat `--channel ID:COL:UNIT:SCALE:MIN_SAMPLES:[MIN]..[MAX][:REQ1,REQ2]` for each channel. Both bounds are inclusive integers in units of `1/SCALE`. A scale of 10 makes 125 represent 12.5. Use `..125` for an upper bound alone or `0..` for a lower bound alone. Choose a power of ten from 1 through 1,000,000,000 and a positive sample count. Use distinct channel IDs. Reserve the sequence and timestamp fields for ordering.

The defaults are `--stream-format telemetry_csv --sequence-column seq --timestamp-column timestamp_us`. Select `--stream-format jsonl` for one JSON object per line. Record the actual clock domain and check its continuity before comparing timestamps across a reset.

Workflow writes `measured/target-measurement.json` and `measured/inventory.json` beside copies of the three originals at their relative keys. The declaration binds the inventory length and SHA-256. To examine it offline, check that `critx-cert capabilities` lists the reader under `purposes.verify`.

```sh
critx-cert audit measured/inventory.json
critx-cert verify target-measurement.json --reader critx.target-measurement/1 --input measured/inventory.json
```

An inventory audit checks the bytes. Examine the stream, sample counts, environment and limits with the matching reader before crediting a measurement. Target qualification, certification and authorization remain false.

:::heading level=2 id=equivalence
Compare a release build with an instrumented build
:::

Replay the same stimulus corpus on the original and instrumented binaries. Record one JSON object per stimulus in each trace, in corpus order. Each row identifies the `stimulus_id`, decision, outputs, final state, fault latch and exit code. Record `elapsed_us` for a timing comparison. Probe counts and runtime can differ even when the functional result agrees.

Use `project equivalence` only for probes that share no mutable control state and allocate nothing in the control loop. Selecting the sink declares both conditions. Inspect the probe implementation separately. Workflow refuses identical artifact digests, including copies under different filenames.

```sh
critx-workflow project equivalence --id probes --environment hil_bench --instrumentation-kind tracing --probe-sink ring_buffer --uninstrumented-artifact controller.bin --instrumented-artifact traced.bin --stimulus-corpus steps.jsonl --uninstrumented-trace base.jsonl --instrumented-trace traced.jsonl --deadline-us 15 --max-overhead-us 2 --requirement-id R1 --output paired
critx-cert audit paired/inventory.json
critx-cert verify instrumentation-equivalence.json --reader critx.instrumentation-equivalence/1 --input paired/inventory.json
```

This comparison allows 2 µs of overhead and requires both builds to meet a 15 µs deadline. Supplying both limits requires the instrumented build to meet the deadline by default. For an exploratory comparison outside `CX-VERIFY-EQUIV`, pass `--allow-instrumented-over-deadline` and retain the `policy_warning` with the result. Omit both limits for a functional comparison alone. Use `--required-environment` for the same minimum as the measurement and repeat `--requirement-id` for additional links.

Inspect the five originals against the inventory and use a CERT build with the `critx.instrumentation-equivalence/1` reader. A matching decision with a changed latch still defeats functional equivalence. Passing the sampled timing checks leaves worst-case execution time, certification and release authorization open. For structured agent requests, see [CLI and MCP](/workflow/cli-and-mcp/#target-records).
