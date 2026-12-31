# AI assisted safety critical engineering examples

Four self-contained synthetic engineering projects share a deterministic evidence workflow. Start with `../index.html` in a browser. The current publication and editable presentation sources are in the parent atlas bundle. The source scenarios are in each project folder. No device is connected and no release is authorized.

## Build and verify

Use a Linux or compatible POSIX development host with Bash, GCC (including UBSan runtime for the automotive example), Python 3.10 or later, and Cargo/Rust 1.74 or later for the medical crate. The demonstration has no downloaded runtime or library dependencies. `Cargo.lock` is included. Production compiler qualification, exact target SDK/BSP and scheduling evidence are separate obligations.

```sh
bash shared/run_tests.sh
python3 shared/run.py
```

Before rebuilding, `python3 verify_bundle.py` checks the delivered file hashes against `bundle-manifest.json`; rebuilding intentionally changes some recorded outputs. Run the build commands from the extracted `safety-workflows` directory. Each project can also be built independently with `bash <project>/run.sh`. The shared runner rebuilds every component, records actual outcomes and writes `evidence/manifest.json`, `evidence/traceability.md`, and raw logs.

- Exit **0**: all component host commands completed.
- Exit **77**: a prerequisite is unavailable; partial observed evidence remains recorded.
- Exit **1**: a build, test, schema or input-integrity check failed.

All outcomes leave the production release gate **BLOCKED**. The recorded runs cover 46 passing component test groups. A separate MRI run passed four C11 clock checks and nine Rust gate tests and built the release library. The shared engine has 14 passing negative/boundary tests. A test group may contain many assertions; these counts are not coverage or fault-detection claims.

## Project map

| Directory | Implementation | Scenario and larger assurance boundary |
|---|---|---|
| `satellite/` | C freshness/failover monitor and deployment state model; Python DMA race model | GEO anomaly triage, controlled mitigation, target and operations qualification |
| `automotive/` | C metadata and integration-contract supervisor | L3 multi-ECU MRM, safety/security timing and supplier assumption closure |
| `medical/` | Rust `no_std` metadata gate; separately tested C POSIX clock adapter | Portable low-field MRI; explicit RTOS, FFI, hardware and clinical obligations |
| `amr/` | Python operating-envelope/lifecycle reference model and public metrics | Factory robot from requirements to retirement and public accountability |
| `shared/` | Python trace/freshness/AI-proposal checks and component runner | Common information model, evidence provenance and blocked release decision |
| `evidence/` | Observed results and content hashes | Actual host evidence, incomplete Rust verification and outstanding target gates |
| `guide/` | Editable guide generator, diagram sources and figures | Offline visual guide and documentation-generation inputs |

## Evidence interpretation

`requirements.json` maps a deliberately limited set of component requirements to named tests. A matched test name is a recorded host observation, not acceptance of a full requirement or proof that all hazards have been addressed. `sources.json` identifies public primary standards and regulatory references, with scope/status limitations. Normative clause mapping requires controlled licensed texts and a product-specific assessment.

The shared AI-candidate record is a fabricated provenance fixture. The pack does not claim to have captured the complete provenance of its own authoring conversation and does not call a live AI service. It demonstrates how a transformation engine would reject an unapproved output and invalidate stale evidence. A real model or requirements-system adapter belongs upstream of those gates.

Re-running overwrites the local evidence outputs. Archive each run in a separate authenticated, retention-controlled location before reuse in a real process. Local hashes do not supply signatures, immutability or trusted chronology. The included host executables, where present, are illustrative build outputs; rebuild them on the local host.

## Rebuild the current guide

The engineering examples need none of the documentation tools. From the atlas bundle root, optional HTML regeneration requires Python 3.10+, Pandoc and Graphviz:

```sh
python3 html-redesign/build.py
```

The current result is `html-redesign/safety-engineering-guide.html`. The shipped `../index.html` is a copy of that generated baseline. After an intentional revision, copy the rebuilt HTML to the bundle root and create a new package/checksum inventory. Read the root README for guide and agent-workflow verification. Historical PDF/HTML publications and their legacy generators are omitted to avoid confusing the current evidence presentation.

The shared engineering runner and recorded results are unchanged by this publication update. Hashes describe supplied bytes, not signatures, trusted chronology or permission to release.
