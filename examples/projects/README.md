# Engineering projects and open-source integrations

This corpus supplies four cyber-physical incident projects and four pinned open-source integration walkthroughs with recorded ReGen conversion chains, host test records, and offline examination bundles. [Build the offline manual](../../docs/README.md) and open `examples/index.html` or `integrations/index.html`, or start with the [monitor and evidence reader](monitor.md).

## Engineering projects

Each synthetic incident pairs a runnable component with requirements, narrative context, and original host records.

| Project | Focus | Primary files |
| --- | --- | --- |
| Time Out of Orbit | Rejecting repeated sensor acquisitions carried in fresh packets | [Satellite](corpus/safety-workflows/satellite), [ReqIF](requirements/satellite/satellite.reqif) |
| The Minority Retort | Arbitrating planner trajectories and latching the surviving channel | [Motorway function](corpus/safety-workflows/automotive), [integration contracts](corpus/safety-workflows/automotive/integration_contracts.json) |
| A Scanner, Darkly | Separating scan and acquisition epochs across a restart | [MRI gate](corpus/safety-workflows/medical), [C and Rust host results](corpus/safety-workflows/evidence/medical.stdout.txt) |
| A Maze of Shifting Floors | Bounding stopping clearance after floor-traction and maintenance changes | [Factory robot](corpus/safety-workflows/amr), [event ledger](corpus/safety-workflows/amr/public_events.json) |

Run the [component checks](corpus/safety-workflows/guide/verification.md) inside a **copy** of `corpus/safety-workflows` outside this checkout so build products and regenerated evidence leave the pinned corpus intact. Archived paths in the nested bundle README reflect the standalone layout; use the built manual for navigation.

## Open-source integrations

Each integration isolates a concrete software boundary against pinned upstream sources; recorded checks describe only the scoped examples, not the fitness of a fielded system.

| Project | Focus | Primary files |
| --- | --- | --- |
| [Isolette](corpus/isolette), Medical | Retaining an active alarm across upper-limit temperature hysteresis (`°C` display in the manual walkthrough) | [Rust decision](corpus/isolette/crate/src/lib.rs), [trace](corpus/isolette/after/trace.tsv), [assurance case](../assurance-case/case.json), [recorded review](corpus/isolette/workflow/studio-review.json) |
| [cFS monitor](corpus/cfs-monitor), Space | Handling 16-bit counter rollover in C while keeping 17 stubbed NASA cFE service assumptions (`cSB`, `cTIME`, `EVS`, `cTBL`) separate from the 10 local monitor requirements | [C implementation](corpus/cfs-monitor/app/decision.c), [service assumptions and tests](corpus/cfs-monitor/records/after/trace.tsv) |
| [F Prime Health](corpus/fprime-health), Space | Tracing ping timeouts and checking whether `WarningTlm` reaches its assertions | [C++ component design](corpus/fprime-health/excerpt/Svc/Health/docs/sdd.md), [optional test trace](corpus/fprime-health/records/trace.tsv) |
| [S-CORE delivery](corpus/score-delivery), Automotive | Comparing Rust default-value priority with the upstream C++ store opening policy | [Rust change](corpus/score-delivery/change/lookup.patch), [C++ API](corpus/score-delivery/excerpt/persistency/score/kvs/kvs.h), [receiver packet](../packet/packet.json) |

In `cfs-monitor`, local GCC, Clang (ASan/UBSan), CBMC, and CTest checks verify only the host monitor logic against stubbed interfaces; the 17 untested cFE Software Bus, Time, Event Services, and Table Services behaviors stay explicitly marked `not tested` in `trace.tsv` until exercised against real executive services.

## Verify pinned files and conversion chains

Run `python3 -IB examples/projects/verify.py` from the repository root with Python 3.11 or later. Each `SHA256SUMS.json` binds every regular file under its directory (excluding local `.dd-12/.gitignore` and `.dd-12/.cargo/config.toml` Cargo overlays beside nested manifests), and each `provenance.json` distinguishes shipped excerpts from upstream references (the six INSPECTA SysML files and F Prime's `HealthTester.cpp` are pinned references rather than vendored copies; FAA handbook IDs accompany paraphrases in [requirements.rst](corpus/isolette/requirements.rst)).

The manual pairs `corpus/` with `requirements/<id>/` (override via `--atlas-root` and `--example-formats`). Isolette and S-CORE delivery also include offline CERT assessment and examination receipts.

To replay all eight project conversion chains using ReGen 2.2.0 built with `csv,rst,reqif,sysml,imports`, pass an absolute path to a trusted `regen` binary:

```sh
python3 -IB examples/projects/verify.py --regen /absolute/path/to/regen
```

Each `chain.json` names exact inputs, side files, expected outputs, and measurements. The verifier runs every edge on a fresh input copy without a shell, checking installed products by SHA-256 and comparing measurement values, denominators, states, units, scope, and basis across editions (serialized version 1 record byte sizes and comparator wording may differ). Conversion counts describe what an edge carried, dropped, or transformed, not requirement satisfaction. For cFE, CSV-to-table conversion precedes editorial numbering (`ROW_001` through `ROW_596`) with JSON-string fields before row mapping.

## Repeat a recorded change

On Linux `x86_64` with Git, Python 3, and `critx-workflow` on `PATH`, prepare a fresh trial checkout outside this repository:

```sh
python3 -IB examples/projects/prepare.py isolette ../isolette-trial
```

Substitute `cfs-monitor` or `score-delivery` for `isolette` (F Prime Health is a reading integration and requires no trial plan). Preparation checks source and report digests, reconstructs the baseline, freezes the reviewed plan, applies the patch, runs `json-syntax` on `subject.json`, and saves an unjudged review. Compiler, test, and proof reports originate from pinned runs; files under `workflow/` are illustrative records and never represent a real reviewer's approval.

The `cfs-monitor` package binds the superseded Python scanner: examine it with `critx-runners check examples/projects/corpus/cfs-monitor/workflow/package/a1-json-syntax.json`, or run the installed native scanner via `critx-runners run json-syntax --workspace examples/projects/corpus/cfs-monitor/workflow/package --out ../monitor-recheck`. To run the C tests directly, configure and build `corpus/cfs-monitor/app` with CMake and run CTest.

## Credits and notices

The [engineering bundle](corpus/safety-workflows), [stories and artwork](corpus/html-redesign/projects), and four requirement chains originate from Workflow `b73bd5270534855437cc01eaddd8447ada126ae2` (edition `0.4.0-rc.2`, [Sustainable Use License 1.0](corpus/LICENSE)); the manual retitles *A Scanner, Clearly* as *A Scanner, Darkly* and reflects a later MRI host run. The interactive comparisons derive from `examples/flagships/<id>/story.json` in ReGen `7c21fb5aa30f95101150910598b5f68ea7a7371c` and compare selected values against recorded thresholds offline without executing upstream code.

First-party Workflow material is licensed under the [repository license](../../LICENSE) (copyright Jan Toennemann `<jt@critx.ai>`). ReGen sources and records retain [Apache-2.0](corpus/LICENSE-APACHE). Third-party attributions live in the [INSPECTA](corpus/isolette/NOTICE), [cFE](corpus/cfs-monitor/excerpt/NOTICE.txt), [F Prime](corpus/fprime-health/excerpt/NOTICE.txt), [S-CORE](corpus/score-delivery/excerpt/score/NOTICE), and [persistency](corpus/score-delivery/excerpt/persistency/NOTICE) notices; these examples carry no affiliation with or endorsement from upstream projects.
