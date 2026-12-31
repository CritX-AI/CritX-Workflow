#!/usr/bin/env python3
"""Read the fixture registry's raw manifest; never invoke an image tool."""
import json
from pathlib import Path
import sys

repository = 'ghcr.io/critx-ai/regen'
manifest = Path(__file__).parent / 'served' / 'manifest'
if sys.argv[1:] == ['list-tags', f'docker://{repository}']:
    print(json.dumps({'Repository': repository, 'Tags': ['v1.0.0'] if manifest.is_file() else []}))
elif sys.argv[1:] == ['inspect', '--raw', f'docker://{repository}:v1.0.0'] and manifest.is_file():
    sys.stdout.buffer.write(manifest.read_bytes())
else:
    sys.exit(1)
