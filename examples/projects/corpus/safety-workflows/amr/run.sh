#!/bin/sh
set -eu
cd "$(dirname "$0")"
python3 -m py_compile envelope.py test_envelope.py metrics.py
python3 run_tests.py
python3 metrics.py --verify
