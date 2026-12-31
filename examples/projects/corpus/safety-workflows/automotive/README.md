# Automotive supervisor example

Start with [scenario.md](scenario.md). Build and run offline:

```sh
./run.sh
```

Requires a POSIX shell and GCC with C11 and UndefinedBehaviorSanitizer support.
No external packages, network access or live vehicle connection are used.
The runner prints `PASS test_name` for eight groups and fails immediately on
an assertion or sanitizer error. It also exercises 1,024 independent fault
histories. The executable is created in `build/test_supervisor`.

`requirements.json` maps the demonstrated component requirements to named tests.
`integration_contracts.json` records unresolved cross-layer SEooC obligations.
`sources.json` records public primary-source standards and regulatory scope
references checked on 2026-11-06. `test-results.txt` records this package's
initial host run; rerun and bind results to source/toolchain hashes before use.

All inputs, budgets, supplier manual names and vehicle details are synthetic.
Authentication is an input contract, not an implemented cryptographic check.
The two input pointers represent decoded, immutable packet snapshots owned by
the caller. The receiver is single-threaded; synchronization and OS scheduling
are outside this component. The modular timestamp implementation assumes no
unobserved whole-counter wrap within a session and a valid common clock domain.
The expected epoch must change before sequence/time ambiguity can arise.

`AUTO_EMERGENCY_REQUEST` requests a separately designed vehicle safety function.
The code does not calculate trajectories, control actuators, prove hard timing,
implement an OTA transaction, establish SEooC integration compliance or grant
permission to drive. All production release gates remain open.
