# Build and observed verification

The source bundle includes independent component build scripts, fixed-input fault cases, mapped requirements, raw logs and a common evidence manifest. The current recorded execution is:

| Component | Observed outcome | What remains unproved |
|---|---|---|
| Satellite | 7 named groups passed, including modeled DMA interleaving | Flight driver cause, control stability, target timing, radiation effects and uplink/recovery rehearsal |
| L3 driving | 8 named groups passed, including 1,024 injected histories | Target authentication timing, resource independence, HIL, vehicle MRM and approval |
| Medical | 4 C checks and 9 Rust tests passed, release library built | FFI and RTOS restart timing on hardware, partial-volume suppression, exposure protection and clinical performance |
| AMR | 17 tests and 1 public-metrics reconstruction passed | Safe target implementation, physical stopping, site acceptance and persistent retirement |
| Evidence engine | 14 negative and boundary tests passed | Qualified connectors, authentic approvals, immutable archive and complete change-impact knowledge |

These are different-sized groups, not comparable measures of assurance. The automotive fault histories and AMR speed sweep exercise declared synthetic models. They do not estimate physical fault coverage or operational safety probability.

## Reproduce the host checks

On a POSIX development host with Bash, GCC and Python 3.10+, extract the source bundle and run:

```sh
cd safety-workflows
bash shared/run_tests.sh
python3 shared/run.py
```

For the Rust crate, install an approved Rust/Cargo toolchain meeting the declared Rust 1.74 minimum, then rerun `bash medical/run.sh`. It builds offline with its lockfile and no external dependencies. Production use must select and freeze an assessed exact compiler/target combination rather than accept any compiler above a minimum version.

The integrated runner returns 77 when Cargo is missing. It records the four observed C results without claiming that the medical project passed. Exit 0 means the host commands succeeded; exit 1 means a build/test/schema/integrity failure. **None authorizes a product release.**

## Review the actual records

- `evidence/manifest.json`: source, fixture, build-artifact and log hashes; tool versions; commands; outcomes; trace observations and release blockers.
- `evidence/traceability.md`: requirement-to-test observations, missing evidence and change-impact result.
- `evidence/`: stdout/stderr from the recorded component execution.
- `shared/tests/`: rejection tests for orphan/cyclic/cross-domain graphs, deleted source records, stale fingerprints and unapproved or malformed AI provenance.
- Each project’s `requirements.json`, `scenario.md`, `README.md` and `sources.json`: bounded claims, allocations, required target evidence and baseline references.

The artifacts are deliberately reviewable rather than signed certificates. Production signing, trusted time, separation of duties and retention-controlled storage are explicitly required extensions. Re-running locally overwrites the evidence files; a production archive must retain distinct immutable run records.
