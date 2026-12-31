#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
mkdir -p build
cc="${CC:-gcc}"
"$cc" -std=c11 -Wall -Wextra -Werror -Wconversion -Wshadow -pedantic \
    -Iposix posix/clock_adapter.c tests/test_clock.c -o build/test_clock
./build/test_clock
if ! command -v cargo >/dev/null 2>&1; then
    printf '%s\n' 'SKIP rust_compiler_unavailable: Rust source supplied but tests NOT executed'
    exit 77
fi
cargo test --locked --offline > build/rust-tests.log 2>&1 || { cat build/rust-tests.log; exit 1; }
cat build/rust-tests.log
# Emit only names that Cargo actually reported as passing.
python3 - <<'PY'
from pathlib import Path
import re
for name in re.findall(r'^test tests::([a-z0-9_]+) \.\.\. ok$', Path('build/rust-tests.log').read_text(), re.M):
    print('PASS ' + name)
PY
cargo build --release --locked --offline
