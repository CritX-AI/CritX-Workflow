# Portable MRI acquisition quality gate

Synthetic isolated example. No clinical use, exposure control or diagnostic claims.

Read `scenario.md` for the intended-use boundary, derivation of hardware requirements,
AI-assisted workflow, standards baseline, target verification and release gates.

## Build and verify

Prerequisites: GCC (C11), Python 3 and Rust/Cargo 1.74 or newer. No third-party Rust
crates or network are required. Select and pin a qualified/assessed compiler, RTOS
SDK, target and flags separately for a real device.

```sh
bash run.sh
```

The script first compiles/runs the C POSIX adapter tests. It then runs
`cargo test --locked --offline` and `cargo build --release --locked --offline`.
All executed named tests print `PASS test_name`. Missing Cargo is explicitly
reported as `SKIP rust_compiler_unavailable` and exit 77. Other failures return
nonzero. The C test is not a substitute for executing the Rust implementation.

The recorded host run passed all 13 checks, including four C11 clock checks
and nine Rust gate tests. The offline release build of `scanner_quality_gate`
also succeeded. Target restart timing and clinical validation remain open.

## Scope

- `src/lib.rs`: no_std safe Rust frame-metadata gate and nine named unit tests.
- `posix/clock_adapter.c`: checked POSIX CLOCK_MONOTONIC conversion helper.
- `tests/test_clock.c`: four C test groups.
- `requirements.json`: proposed component requirements mapped to named tests.
- `sources.json`: official source register; accessed 6 November 2026.

Accepting a frame never proves a complete, clinically valid volume. The final
volume commit and suppression of every partial product after failure remain
explicit reconstruction/display integration obligations.

The Rust gate and C adapter are separately buildable units, not a completed FFI
integration. Production glue, RT middleware, FPGA, RTOS BSP, cryptography, image
reconstruction, patient workflow, clinical tests and hardware remain out of scope.
The scenario explicitly defines their integration obligations.
