#!/usr/bin/env python3
"""Verify delivered bytes before rebuilding. Hashes are not signatures."""
from pathlib import Path
import hashlib
import json
import sys

root = Path(__file__).resolve().parent
manifest = json.loads((root / "bundle-manifest.json").read_text())
errors = []
for name, expected in manifest["sha256"].items():
    path = root / name
    if not path.is_file():
        errors.append(f"missing: {name}")
    elif hashlib.sha256(path.read_bytes()).hexdigest() != expected:
        errors.append(f"changed: {name}")
for error in errors:
    print(error)
print(f"{'FAIL' if errors else 'PASS'}: {len(manifest['sha256'])} delivered files checked")
print("This checks content equality only; it is not an authenticity or release check.")
sys.exit(bool(errors))
