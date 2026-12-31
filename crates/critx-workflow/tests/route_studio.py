"""Inspect published issues, or close a fixture finding in the private studio."""
import json
import os
import subprocess
import sys
from pathlib import Path
from http.cookiejar import CookieJar
from urllib.request import HTTPCookieProcessor, Request, build_opener

closing = sys.argv[2:] == ['--close']
if closing:
    config = Path(os.environ['XDG_CONFIG_HOME']) / 'critx-workflow'
    config.mkdir(exist_ok=True)
    (config / 'reviewer.json').write_text('{"person":"Fixture reviewer"}')

with subprocess.Popen([sys.argv[1], 'review', 'mission', '--studio'],
                      env=dict(os.environ, PATH=''), stdout=subprocess.PIPE, text=True) as server:
    try:
        url, token = server.stdout.readline().strip().split('#t=')
        client = build_opener(HTTPCookieProcessor(CookieJar()))
        def post(path, body):
            request = Request(url + path, data=json.dumps(body).encode(),
                              headers={'Origin': url.rstrip('/'), 'Content-Type': 'application/json'})
            with client.open(request, timeout=10) as reply:
                return json.load(reply)
        post('session', token)
        with client.open(url + 'api/state', timeout=10) as reply:
            state = json.load(reply)
        if closing:
            existing = {r['id'] for r in state['remarks']}
            state = post('api/action', dict(type='judge', revision=state['revision'],
                         unit=state['units'][0]['id'], verdict='finding', remarks=['deferred']))
            finding, = (r['id'] for r in state['remarks'] if r['id'] not in existing)
            state = post('api/action', dict(type='decide', revision=state['revision'],
                         select={'ids':[finding]}, decision={'reject':{'reason':'Fixture withdrawal'}}))
            state = post('api/action', dict(type='save', revision=state['revision']))
            row = next(r for r in state['remarks'] if r['id'] == finding)
            assert row['closed']
            print(json.dumps(dict(remark=finding, decision=row['decision']['id'],
                                  claimed_by=state['actor']['user'], via='not checked without a review session')))
        else:
            print(json.dumps(state['published_route_issues']))
    finally:
        server.terminate()
