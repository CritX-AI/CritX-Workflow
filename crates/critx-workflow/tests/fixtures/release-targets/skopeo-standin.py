#!/usr/bin/env python3
"""Read the scripted tag listing or the raw manifest from the probe's scratch directory."""
import json
from pathlib import Path
import sys

repo = 'registry.example/atlas'
if sys.argv[1:] == ['list-tags', f'docker://{repo}']:
    print(json.dumps({'Repository': repo, 'Tags': Path('tags').read_text().splitlines()}))
elif sys.argv[1:] == ['inspect', '--raw', f'docker://{repo}:v1.0.0']:
    sys.stdout.buffer.write(Path('manifest').read_bytes())
else:
    sys.exit(2)
