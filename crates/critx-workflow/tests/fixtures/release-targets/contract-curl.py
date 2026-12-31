#!/usr/bin/env python3
"""Read-only registry transport for the two-crate publication fixture."""
import hashlib
import json
from pathlib import Path
import sys

args = sys.argv[1:]
def option(key):
    return args[args.index(key) + 1]

assert option('--request') == 'GET'
base = 'http://registry.test/'
url = option('--url')
assert url.startswith(base)
path = url[len(base):]
version = '1.0.0'
status, body = 404, b''
for name in ('regen-a', 'regen-b'):
    index = f're/ge/{name}'
    api = f'api/v1/crates/{name}/{version}'
    download = f'archive/{name}/{version}'
    if path not in (index, api, download):
        continue
    archive = Path(__file__).parent / 'served' / f'{name}-{version}.crate'
    if archive.is_file():
        data = archive.read_bytes()
        checksum = hashlib.sha256(data).hexdigest()
        status = 200
        if path == index:
            body = json.dumps({'name': name, 'vers': version, 'cksum': checksum}).encode() + b'\n'
        elif path == api:
            body = json.dumps({'version': {'crate': name, 'num': version, 'checksum': checksum}}).encode()
        else:
            body = data
    break
else:
    sys.exit('unexpected registry coordinate')
Path(option('--output')).write_bytes(body)
Path(option('--dump-header')).write_bytes(f'HTTP/1.1 {status}\r\n\r\n'.encode())
print(status)
