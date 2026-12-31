#!/usr/bin/env python3
"""Capture a scripted review of the Isolette patch in a temporary Git checkout."""
import argparse
import hashlib
import json
import os
from http.cookiejar import CookieJar
from pathlib import Path
import select
import shutil
import signal
import subprocess
import sys
import tempfile
from urllib.error import HTTPError
from urllib.request import build_opener, HTTPCookieProcessor, ProxyHandler, Request

ROOT = Path(__file__).resolve().parents[2]
DEST = ROOT / 'docs/public/review-example'
AGENT = ROOT / 'crates/critx-review/tests/fixtures/isolette_review_agent.py'
PROJECT = ROOT / 'examples/projects/corpus/isolette'
PERSON = 'Scripted reviewer'
PROPOSE = 'Explain why equality matters in a comment.'
LIB = 'crate/src/lib.rs'
TESTS = 'crate/src/tests.rs'
NOTES = {
    LIB: ('endpoint', 'sample == high', 'Keep both comparisons. At 39 °C with an active alarm, clearing here would signal recovery too soon. Explain the whole-degree assumption beside this branch.'),
    TESTS: ('equal-limits', '39, previous', 'Both previous commands are covered at 39 °C. The constructor also permits equal limits. Name the harness that covers that case or add a regression check.'),
}


def packed(value):
    return json.dumps(value, ensure_ascii=False, sort_keys=True, separators=(',', ':'))


def capture(binary, work):
    # Studio discovers MCP servers beside the CLI as well as on PATH. The
    # recorded fixture has only its scripted assistant, regardless of the build.
    binary = Path(shutil.copy(binary, work / 'critx-workflow'))
    git = shutil.which('git', path=os.defpath)
    if not git:
        raise RuntimeError('Install Git on the system search path.')
    (work / 'git').symlink_to(git)
    repo = work / 'project'
    repo.mkdir()
    config = work / 'config/critx-workflow'
    config.mkdir(parents=True)
    (config / 'reviewer.json').write_text(packed({'person': PERSON}))
    (config / 'review-agents.toml').write_text(f'''[[harnesses]]
id="example"
adapter="acp"
command={json.dumps(sys.executable)}
args=["-IB",{json.dumps(str(AGENT))}]
[[harnesses.models]]
id="recorder"
label="Recorded assistant"
efforts=["medium"]
default_effort="medium"
''')
    env = dict(HOME=str(work), XDG_STATE_HOME=str(work / 'state'), XDG_CONFIG_HOME=str(work / 'config'),
               PATH=str(work), LC_ALL='C', TZ='UTC',
               GIT_CONFIG_NOSYSTEM='1', GIT_CONFIG_GLOBAL=os.devnull, GIT_TEMPLATE_DIR='',
               GIT_AUTHOR_DATE='2000-01-01T00:00:00Z', GIT_COMMITTER_DATE='2000-01-01T00:00:00Z')
    for name in ['open', 'xdg-open']:
        (work / name).symlink_to('/bin/true')

    def run(*args):
        result = subprocess.run(args, cwd=repo, env=env, capture_output=True, timeout=20)
        if result.returncode:
            raise RuntimeError((result.stderr or result.stdout).decode())
        return result.stdout

    plan = json.loads((PROJECT / 'workflow/plan.json').read_bytes())
    # Review the two Rust edits, not the separate syntax check of the record index.
    plan['scope']['outputs'] = [LIB, TESTS]
    plan['scope']['in'] = [plan['objective']]
    plan['criteria'] = [c for c in plan['criteria'] if c['subject'] == LIB]
    plan['cells'] = []
    plan['routes'] = [dict(subject='plan', author='Example writer', reviewer='Example editor'),
                      dict(subject='delivery', author='Example writer', reviewer=PERSON)]
    (repo / 'plan.json').write_text(packed(plan))
    (repo / 'critx-guidelines.lock').write_bytes((ROOT / 'critx-guidelines.lock').read_bytes())
    (repo / 'crate/src').mkdir(parents=True)
    for path in NOTES:
        (repo / path).write_bytes((PROJECT / path).read_bytes())
    patch = PROJECT / 'change/upper-endpoint.patch'
    run('git', 'init', '-q', '-b', 'main')
    run('git', 'apply', '--reverse', patch)
    run('git', 'add', '--', 'plan.json', 'critx-guidelines.lock', LIB, TESTS)
    run('git', '-c', 'user.name=Example writer', '-c', 'user.email=example@invalid', 'commit', '-qm', 'Isolette baseline')
    run(binary, 'work', 'mission', 'plan.json', '--base', 'HEAD')
    run('git', 'apply', patch)
    initial = json.loads(run(binary, 'review', 'isolette'))['result']
    review = json.loads((repo / initial['review']['key']).read_bytes())
    originals = {s['path']: s['original'] for s in review['subjects']}
    inventory = packed(dict(format='critx.inventory/1', entries=sorted(originals.values(), key=lambda row: row['key']))).encode()
    (repo / 'source.json').write_bytes(inventory)
    review.update(actors=[dict(id='reader', user='Scripted reader', kind='person')], origins=[dict(id='notes', actor='reader',
        run_id='isolette', source=dict(key='source.json', format='critx.inventory/1', sha256=hashlib.sha256(inventory).hexdigest(), byte_len=len(inventory)))],
        remarks=[])
    targets = {}
    for path, (name, marker, note) in NOTES.items():
        data = (repo / path).read_bytes()
        assert data == (PROJECT / path).read_bytes()
        line, = [line for line in data.splitlines(keepends=True) if marker.encode() in line]
        start = data.index(line)
        span = dict(start=start, end=start + len(line))
        targets[path] = f"s{start}-{span['end']}"
        review['remarks'].append(dict(id=name, origin='notes', kind='finding', severity='blocking', text=note,
            anchor=dict(document=path, revision=originals[path], target=dict(kind='span', span=span)), evidence=[]))
    (repo / 'notes.json').write_text(packed(review))
    srv = subprocess.Popen([binary, 'review', 'isolette', '--studio', '--import', 'notes.json'], cwd=repo,
                           env=env, stdout=subprocess.PIPE, text=True, start_new_session=True)
    try:
        if not select.select([srv.stdout], [], [], 20)[0]:
            raise TimeoutError('Studio did not print its launch address.')
        url, token = srv.stdout.readline().strip().split('#t=')
        assert url.startswith('http://127.0.0.1:')
        browser = build_opener(ProxyHandler({}), HTTPCookieProcessor(CookieJar()))

        def get(path):
            with browser.open(url + path, timeout=15) as response:
                return response.read()

        def post(path, body):
            req = Request(url + path, data=packed(body).encode(), headers={'Content-Type': 'application/json', 'Origin': url.rstrip('/')})
            try:
                with browser.open(req, timeout=20) as response:
                    return json.load(response)
            except HTTPError as err:
                raise ValueError(err.read().decode()) from err

        post('session', token)  # The one-use launch credential is never part of the recording.
        state = json.loads(get('api/state'))
        if not state['mutate']:
            raise ValueError('Build the recording CLI with --features review,mutate.')
        tape = dict(initial=state, acts=[])

        def act(**request):
            nonlocal state
            body = dict(request, revision=state['revision'])
            after = post('api/action', body)
            # Store only changed fields. This is a lossless sequence of studio views.
            delta = {k: v for k, v in after.items() if k not in state or v != state[k]}
            tape['acts'].append(dict(request=body, set=delta, unset=sorted(state.keys() - after.keys())))
            state = after

        assert all(d['kind'] == 'code' and d['hunks'] for d in state['documents'])
        for path, target in targets.items():
            for task in ['explain', 'summarise', 'questions', 'propose']:
                act(type='ask', document=path, target=target, task=task, selection=state['settings']['defaults'],
                    remark=None, request=PROPOSE if task == 'propose' else '')
        for unit in state['units']:
            path = unit['document']
            if unit['span']['span'] == next(r['anchor']['target']['span'] for r in review['remarks'] if r['anchor']['document'] == path):
                act(type='judge', unit=unit['id'], verdict='finding', remarks=[NOTES[path][0]])
            else:
                act(type='judge', unit=unit['id'], verdict='clean')
        assert {u['document'] for u in state['units']} == set(NOTES)
        assert sum(a['request'].get('verdict') == 'finding' for a in tape['acts']) == 2, state['units']
        act(type='save')
        tape['record'] = json.loads(Path(state['receipt']['path']).read_bytes())
        # Absolute save paths belong to the temporary fixture, not the public example.
        data = packed(tape).replace(str(repo) + '/', '')
        assert str(work) not in data
        js = get('studio.js')
        assert js == (ROOT / 'crates/critx-review/src/studio/studio.js').read_bytes(), 'Build the CLI from this checkout.'
        files = {'recording.js': ('const reviewRecording = ' + data + ';\n').encode(), 'studio.js': js,
                 'studio.css': get('studio.css').replace(b'url("/fonts/', b'url("fonts/'), 'index.html': page(get('').decode()).encode()}
        for name in ['exo-2-OFL.txt', 'space-grotesk-OFL.txt', 'exo-2-variable.woff2', 'space-grotesk-variable.woff2', 'exo-2-italic-variable.woff2',
                     'terminess-nerd-font-mono-regular.woff2', 'terminess-OFL.txt']:
            files['fonts/' + name] = get('fonts/' + name)
        return files
    finally:
        if srv.poll() is None:
            os.killpg(srv.pid, signal.SIGINT)
            try:
                srv.wait(timeout=5)
            except subprocess.TimeoutExpired:
                os.killpg(srv.pid, signal.SIGKILL)
                srv.wait()


def page(html):
    html = html.replace('<meta charset="utf-8">', '''<meta charset="utf-8">
  <link rel="icon" href="data:,">
  <meta http-equiv="Content-Security-Policy" content="connect-src 'none'; form-action 'none'; object-src 'none'; base-uri 'none'">''')
    frame = (Path(__file__).parent / 'frame.html').read_text()
    # The replay uses a fixed appearance and two source files. Keep it self-contained.
    html = html.replace('<script src="/appearance.js"></script>', '').replace('<script src="/inspector.js" defer></script>', '')
    return (html.replace('href="/studio.css"', 'href="studio.css"').replace('href="/fonts/', 'href="fonts/')
            .replace('<script src="/studio.js"', '<link rel="stylesheet" href="example.css">\n  <script src="recording.js" defer></script>\n  <script src="replay.js" defer></script>\n  <script src="studio.js"')
            .replace('</header>', frame.split('<!-- fallback -->')[0] + '</header>')
            .replace('<noscript><p class="frame">The interactive studio requires JavaScript.</p></noscript>', frame.split('<!-- fallback -->')[1]))


if __name__ == '__main__':
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('binary', type=Path)
    p.add_argument('--output', type=Path, default=DEST)
    p.add_argument('--check', action='store_true')
    args = p.parse_args()
    with tempfile.TemporaryDirectory() as folder:
        artifacts = capture(args.binary.resolve(strict=True), Path(folder))
    if args.output.resolve() != DEST.resolve():
        for name in ['replay.js', 'example.css']:
            artifacts[name] = (DEST / name).read_bytes()
    for name, data in artifacts.items():
        target = args.output / name
        if args.check:
            if target.read_bytes() != data:
                sys.exit(f'{name} differs; regenerate the review example.')
        else:
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_bytes(data)
    print(f'{len(artifacts)} studio files {"matched" if args.check else "recorded"}.')
