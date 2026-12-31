#!/bin/sh
set -eu
cd "$(dirname "$0")"
mkdir -p build
${CC:-gcc} -std=c11 -O2 -Wall -Wextra -Werror -Wconversion -Wsign-conversion -Wshadow -Wpedantic -fno-common monitor.c test_monitor.c -o build/test_monitor
./build/test_monitor
python3 dma_model.py
