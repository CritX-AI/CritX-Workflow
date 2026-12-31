#!/bin/sh
set -eu
cd "$(dirname "$0")"
mkdir -p build
"${CC:-gcc}" -std=c11 -O2 -Wall -Wextra -Werror -Wpedantic -Wconversion -Wshadow \
    -fsanitize=undefined -fno-sanitize-recover=all \
    supervisor.c test_supervisor.c -o build/test_supervisor
./build/test_supervisor
