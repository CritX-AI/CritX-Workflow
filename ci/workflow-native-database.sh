#!/usr/bin/env bash
set -euo pipefail

fixture=native::database::tests::sqlite_authorized_capture_fresh_import_reconcile_and_independent_readback
selection=(--release --lib --locked --offline -p critx-workflow --no-default-features --features native-database
           --target x86_64-unknown-linux-gnu --config-file ci/nextest.toml --test-threads 2 --retries 0 --no-tests=fail "$@")

# An exact, nonempty run is required even if other database tests are still selected.
cargo nextest run "${selection[@]}" -E "test(=$fixture)" --success-output immediate
cargo nextest run "${selection[@]}" -E "test(/^native::database::/) - test(=$fixture)"
