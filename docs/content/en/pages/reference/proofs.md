+++
title = "Check a proof claim"
description = "Locate the predicate and its harness before crediting a proof."
assurance = ["critx-workflow:G22", "critx-workflow:G29", "assurance:Recipes"]
template = "page.html"
slug = "reference/proofs"
nav = "reference"
+++

Match the claimed property to the predicate the harness calls. Check the assumptions, input domain and bound against the change, then identify the source revision and verifier result. A digest check can establish that the inputs match even when the verifier has never run.

## Trace a result to the implementation

1. Locate the harness in the proof record and inspect its calls into the shipped code. Check which inputs the harness assumes away and which outcomes it asserts.
2. Run `python3 ci/proof-digests.py` from the Workflow checkout to compare input digests and harness names with the recorded rows. If the inputs changed, identify the affected harnesses before reusing a result.
3. Read the recorded outcome for those inputs. Check that the unwinding assertions passed and the cover witness reached the condition under review. A missing run or a failed unwinding assertion leaves the property open.

The Review harness in `crates/critx-review/src/reduction.rs` assumes an admissible labeling. Kani verified that items with different labels share no touched support for up to three items, three support rows and two touched identifiers at unwind 5. The cover witness reaches two differently labeled items, each with a distinct touched occurrence. Packet decisions and judgment selection fall outside this proof.

[Foundation](https://github.com/CritX-AI/CritX-Foundation) owns `critx-wire` and `critx-protocol`: its Kani harnesses verify bounded implementation properties, and the Lean project at `crates/critx-wire/proofs/lean/` models named wire properties (requiring separate evidence of agreement with the code). Neither establishes host execution, independent review, or release authority.

## Candidate and release checks

Select the activity that exercises the claimed behavior on the intended target. A Linux cross-build for Windows cannot replace a Windows test. Keep discovery, execution and examination records together so a recipient can [trace the result](/workflow/evidence/).

| Activity | What to run or examine |
| --- | --- |
| Requirement trace | `python3 ci/check_trace.py` (Python 3.11+ and Git) matches tags in tracked Rust sources against the modules, test paths, and limits in `docs/requirements.md`. Add `--regen REGEN_BIN --cert CERT_BIN` (ReGen with `imports`, CERT with `cli`) to import tables, compare IDs and source/map bindings, and audit scratch copies; neither mode joins tags to discovered tests or results, checks freshness, or establishes achieved strength or product-wide coverage. |
| Documentation, glossary, and drift | Build the manual with `cargo run --locked -p critx-regen --features render -- --source docs --output OUT --offline`. CI checks the manual, identity colors, and monospace typography, opens the example projects and recorded review in Chromium and Firefox on Linux, and runs `python3 ci/first-use.py` against the printed walkthrough. |
| Rust formatting | `cargo fmt --all -- --check` on the pinned toolchain. |
| Rust lints | On Linux x86_64, `python3 ci/lint-sites.py --base REV` checks all workspace targets across default features, `--no-default-features`, the combined CLI/MCP/review/archive/signing/host feature set without defaults, and all features. CI uses the branch point with the default branch as `REV`; `--config PATH` selects a Cargo overlay and `--write` regenerates `ci/lint-sites.tsv`. No crate's lint total may exceed its total at `REV`, and every added row requires review even when the total holds. Without a base record for the same profiles, the check compares current sites against the checked-in record only (an unavailable revision fails). Windows-only and macOS-only code, `cfg(kani)` harnesses, `vendor/duroxide-pg-0.1.35`, and Cargo's own manifest warnings sit outside the record, so absence here never proves a fix. |
| Dependency policy | `cargo deny --locked check advisories bans licenses sources` examines the all-features graph. Check the registry source, version and checksum for Foundation, CERT and ReGen in `Cargo.lock`. The vendored fork `vendor/duroxide-pg-0.1.35` stays a path dependency with `CRITX-PROVENANCE.json` naming the upstream archive. Duplicate versions warn, an unused license allowance fails, and every run must record the lock SHA-256 and advisory database revision. |
| Linux nextest | CI's named feature selections build, list, and execute nextest and doctests; inspect selection, passed, and skipped counts alongside the exit code. |
| Native portable suites | The runner catalog identifies suite, target, and feature selection; native results cover only the selected Linux x86_64, Windows x64, or macOS arm64 cell. |
| Native extended suites | Run applicable extended catalog cells on their native systems; hosted builds, local smoke tests, and missing cells confer no credit for an unexecuted extended suite. |
| Kani | Kani 0.68.0 verified all eight harnesses within their recorded bounds. See `crates/critx-{review,workflow}/proofs/results.json` for the five harnesses in proof workspaces and `crates/critx-{duroxide,workflow}/proofs/production.json` for the three in production crates. `python3 ci/proof-digests.py` checks input digests and matches shipped harness names to record rows without running Kani. |
| Lean build and Lean–Rust agreement | This workspace ships no Lean model or agreement set; Foundation maintains its models separately. |
| Miri | Miri covers none of the allowlisted sites (exact selections and first observed limitations appear below); the POSIX file store uses safe Rust APIs. |
| Fuzz | `python3 fuzz/run.py all --jobs 4 --output NEW_DIR` runs 3,600 seconds per reader by default in sessions up to 1,200 seconds (select one reader instead of `all`; `--seconds 60` is a change check only). On Linux x86_64, use `nightly-2026-11-15`, `cargo-fuzz` 0.13.1, and Clang's libFuzzer runtime, passing `--config PATH` for sibling path dependencies and allowing 8 GiB for the build plus 1,536 MiB per fuzzer with headroom (8 GiB for four); `--runner PREFIX ...` encloses an entire batch. Each `result.json` records budget, executions, elapsed time, job count, and corpus/artifact digests, and incomplete targets earn no pass credit. |
| Independent delivered review | Examine a review of delivered bytes from the required independent route; neither this CI workflow nor a saved actor name establishes independence. |
| GSN draft inspection | [`critx-workflow assurance-case-inspect CASE`](/workflow/assurance-driven-development/) inspects workspace structure, evidence and projection feasibility. A valid incomplete draft can succeed. |
| Independent GSN completeness | [`critx-cert assurance-case-check CASE --input INVENTORY`](https://critx.ai/cert/assurance-cases/) examines the supplied originals without Workflow or a producer. Use the case key relative to the inventory directory. Exit 0 requires a passing, complete argument; exit 1 reports unknown or unmet requirements; exit 2 indicates refusal or usage error. |

### Repeat the Miri selections

Use `MIRIFLAGS=-Zmiri-disable-isolation cargo +nightly-2026-11-15 miri`, followed by the arguments below, from a checkout with the Cargo overlay configured. A run selecting zero tests does not exercise the site.

Miri builds with debug assertions, so the Linux SQLite selection below reports the fixture as ignored and exercises nothing. To run the fixture in an optimized build, use [`workflow-native-database`](/workflow/contributing/).

| Site | Arguments | Observed result |
| --- | --- | --- |
| Windows runner stage | `test --locked --offline --target x86_64-pc-windows-msvc --no-default-features -p critx-runners --test windows_stage exit_output_and_binary_stdin -- --exact` | Stopped at `CreateDirectoryW` before launch. |
| Windows state store | `test --locked --offline --target x86_64-pc-windows-msvc -p critx-state --lib store::windows::roots::profile_or_selected_local_state_only -- --exact` | OS error 50; execution of `GetDriveTypeW` not established. |
| Linux SQLite | `test --locked --offline -p critx-workflow --features native-database --lib native::database::tests::sqlite_authorized_capture_fresh_import_reconcile_and_independent_readback -- --exact` | Stopped at `posix_spawnattr_init`. With `CRITX_NATIVE_DATABASE_TEST_CHILD=1` set and `-Zmiri-env-forward=CRITX_NATIVE_DATABASE_TEST_CHILD` added to `MIRIFLAGS`, the fixture child failed admission with `inconsistent_snapshot`. |
| macOS process listing | `run --locked --offline --target aarch64-apple-darwin -p critx-workflow --no-default-features --features cli,host --bin critx-workflow -- host processes --json` | Stopped at `posix_spawnattr_init`; the portable test uses fake process queries rather than libproc. |

### Fuzz campaign boundaries

`json_scan` runs both scanner modes on the same bytes. It checks that they agree on syntax and that `json-syntax` returns no duplicate count. `report_paths` feeds report bytes directly into runner path substitution without launching a tool. `context_import` feeds a framed transfer manifest and object bodies to an in-memory receiver with a synthetic grant pinning the manifest for the test without exercising host authorization. `decision`, `plan`, and `receipt` provide three seed corpora for the same `check_at` reader rather than three independent parsers.

The 65,536-byte mutation cap exercises nesting-depth checks without reaching default JSON limits (64 MiB per input, 8 MiB per string, 4,194,304 nodes, or 1,048,576 container entries); for progress records it reaches the 4,096-entry and depth limits without reaching the 1 MiB input, 65,536-byte string, or 65,536-node limits, and the campaign does not exercise maximum transfer size or full-size context chunks.
