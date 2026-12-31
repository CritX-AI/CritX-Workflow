# Factory tote AMR lifecycle example

This isolated, offline Python reference model checks an operating envelope and
lifecycle interlocks. It is **not deployable safety software**. The independent
scanner, safety controller, brakes, authentication and persistent retirement
records are assumptions, not implementations here.

Run from the package root with Python 3.10 or newer:

```sh
bash amr/run.sh
```

Or, from this folder, run `bash run.sh`. There are no external packages.
`run.sh` compiles Python bytecode, executes 17 named unit/property tests, and
verifies one public-metric reconstruction test. Successful tests emit
`PASS test_name`; any failure exits nonzero. The exhaustive monotonicity check
covers every integer speed from 0 through 1000 mm/s. Tests cover boundaries,
malformed values, stale data, missed deadlines, measured-speed mismatch,
manual reset, invalid release/maintenance metadata and retirement.

`scenario.md` describes the full lifecycle and required target validation.
`requirements.json` traces the nine implemented host requirements to named
tests. `public_events.json` and `public_metrics.json` are explicitly synthetic
illustrative lifecycle records, separate from actual test outcomes. Recompute
with `python3 metrics.py`; the shared engine retains actual run results.

Validation performed in this workspace: all 17 unit/property tests and metric
reconstruction passed. No physical stopping-distance, diagnostic coverage,
performance-level, cybersecurity, clinical or statutory conformity validation
is represented by that result. A real gate must receive authenticated bounded
inputs and have persistent lifecycle state, temporal sequencing and a target
implementation with independent assessment. Python is used only for the host
reference model and oracle, outside the deployed safety channel.
