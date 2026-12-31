"""Run with a mutate-enabled Workflow CLI. Uses only synthetic cases and local stdio."""
from contextlib import contextmanager
import hashlib
from http.cookiejar import CookieJar
import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import tempfile
from urllib.error import HTTPError
from urllib.request import build_opener, HTTPCookieProcessor, Request


def fixture(directory):
    root = directory / 'work'
    root.mkdir()
    config = directory / 'config/critx-workflow'
    config.mkdir(parents=True)
    (config / 'reviewer.json').write_text('{"person":"synthetic"}')
    agent = Path(__file__).resolve().parents[2] / 'critx-review/tests/fixtures/review_studio_agent.py'
    (config / 'review-agents.toml').write_text(f'''[[harnesses]]
id='fixture'
adapter='acp'
command={json.dumps(sys.executable)}
args=['-B',{json.dumps(str(agent))},'generic-argument','one ; $HOME','*']
[[harnesses.models]]
id='fixture/custom'
label='Fixture'
efforts=['medium']
default_effort='medium'
''')
    case = root / 'assurance-case.json'
    case.write_text(json.dumps({
        'format': 'critx.assurance-case/2',
        'case': {'id': 'limits', 'title': 'Alarm limits', 'subject': 'Test controller',
                 'revision': {'number': 1, 'predecessor_sha256': None}, 'root_goal': 'G1', 'modules': []},
        'nodes': [{'id': 'G1', 'kind': 'goal', 'claim_kind': 'design_goal', 'statement': 'An alarm signals a limit violation.',
                   'status': 'planned', 'undeveloped': True, 'uninstantiated': False}],
        'links': [], 'authority_boundary': {'domain_acceptance': False, 'external_authority': False}}))
    return case


@contextmanager
def studio(binary, source, *args):
    base = source.parent.parent
    env = dict(os.environ, HOME=str(base), XDG_CONFIG_HOME=str(base / 'config'),
               XDG_STATE_HOME=str(base / 'state'), XDG_CACHE_HOME=str(base / 'cache'), PATH=str(base))
    server = subprocess.Popen([binary, 'review', source.name, *args], cwd=source.parent,
                              env=env, stdout=subprocess.PIPE, text=True)
    try:
        url, token = server.stdout.readline().strip().split('#t=')
        client = build_opener(HTTPCookieProcessor(CookieJar()))

        def call(route, data=None, code=200):
            req = Request(url + route, None if data is None else json.dumps(data).encode(),
                          {'Origin': url.rstrip('/'), 'Content-Type': 'application/json'})
            try:
                with client.open(req, timeout=10) as response:
                    assert code == response.status, route
                    return json.load(response)
            except HTTPError as error:
                assert code == error.code, error.read()
                return json.load(error)

        assert call('api/state', code=403)['code'] == 'session_required'
        call('session', token)
        call('session', token, 403)
        yield call
    finally:
        server.send_signal(signal.SIGINT)
        server.wait(timeout=10)
        assert server.returncode == 0


def exercise(binary, base):
    case = fixture(base)
    before = case.read_bytes()
    with studio(binary, case, '--studio') as call:
        state = call('api/state')
        assert 'diagram' in state['argument'], state['argument']

        def act(kind, code=200, **args):
            return call('api/action', dict(args, type=kind, revision=state['revision']), code)

        def ask(request, code=200):
            return act('ask_argument', code, request=request, selection=state['settings']['defaults'])

        for request in ['Malformed', 'Oversize', 'Forge', 'Unknown', 'Stale', 'Refuse']:
            assert ask(request, 400)['error'], request
        assert call('api/state')['revision'] == state['revision']
        act('edit', 400, document=case.name, target='document', text='{}')
        preview = ask('Add')
        assert any('Gacp' in row for row in preview['changes'])
        act('dismiss_argument', preview=preview['preview'])
        act('apply_argument', 409, preview=preview['preview'])
        preview = ask('Add')
        state = act('apply_argument', preview=preview['preview'])
        added = state['argument']
        assert added['impact']['goals'] == ['Gacp']
        assert added['case']['revision']['predecessor_sha256'] == 'sha256:' + hashlib.sha256(before).hexdigest()
        preview = ask('Remove')
        state = act('undo')
        assert state['argument']['impact']['goals'] == ['G1']
        state = act('redo')
        act('apply_argument', 409, preview=preview['preview'])
        preview = ask('Remove')
        assert any('Lacp' in row for row in preview['changes'])
        state = act('apply_argument', preview=preview['preview'])
        assert state['argument']['case']['revision']['predecessor_sha256'] == added['sha256']
        assert state['argument']['impact']['goals'] == ['G1']
        case.write_bytes(before + b'\n')
        assert act('save', 409)['code'] == 'file_changed'
        case.write_bytes(before)
        state = act('save')
        saved = json.loads(Path(state['receipt']['path']).read_bytes())
        assert not saved['judgements'] and not saved['dispositions'] and len(saved['edits']) == 2
        assert case.read_bytes() == before
    with studio(binary, case) as call:
        resumed = call('api/state')
        assert resumed['argument']['sha256'] == state['argument']['sha256']
        assert resumed['argument']['case']['revision']['number'] == 3
        assert case.read_bytes() == before
    print('Argument studio: ACP, refusals, preview, history, stale file and save/reopen passed.')


def recovery(binary, base, readonly):
    case = fixture(base)
    original = case.read_bytes()
    with studio(binary, case, '--studio') as call:
        state = call('api/state')

        def act(kind, code=200, **args):
            return call('api/action', dict(args, type=kind, revision=state['revision']), code)

        if readonly:
            state = act('comment', document=case.name, target='document', text='Synthetic note')
        else:
            preview = act('preview_argument', changes=[dict(op='update', id='G1', statement='Saved claim')])
            state = act('apply_argument', preview=preview['preview'])
        state = act('save')
        digest = state['argument']['sha256']
    for cached, broken in [(True, b'<<<<<<< conflict'), (False, b'{"format":"other"}')]:
        case.write_bytes(broken)
        if not cached:
            sessions, = (case.parent / '.critx/work').glob('*/sessions')
            sessions.rename(sessions.with_name('offline-cache'))
        with studio(binary, case, *([] if cached else ['--studio'])) as call:
            state = call('api/state')
            assert state['argument']['sha256'] == digest and state['mutate'] != readonly
            assert state['outside'] == [case.name]
            text = dict(document=case.name, target='document')
            act('edit', 400, **text, text='{}')
            assert 'Argument' in act('ask', 400, **text, task='propose', request='Add')['error']
            act('write_file', 400, document=case.name)
            if not readonly:
                for kind, args in [('restore_text', dict(document=case.name, remarks=[])),
                                   ('revert', dict(remark='old')),
                                   ('decide', dict(select={'ids': []}, decision={'apply': {'proposals': {}}}))]:
                    assert 'Argument' in act(kind, 400, **args)['error']
                assert act('preview_argument', 409, changes=[dict(op='remove', id='G1')])['code'] == 'file_changed'
            assert act('save', 409)['code'] == 'file_changed'
            outside = act('outside_file', document=case.name)
            assert act('use_outside', 400, document=case.name, sha256=outside['sha256'])['code'] == 'argument_edit'
            assert case.read_bytes() == broken
            assert call('api/state')['argument']['sha256'] == digest
            if not cached:
                case.write_bytes(original + b'\n')
                outside = act('outside_file', document=case.name)
                state = act('use_outside', document=case.name, sha256=outside['sha256'])
                assert state['argument']['sha256'] == 'sha256:' + outside['sha256']
                assert not state['outside']
                state = act('save')
                assert case.read_bytes() == original + b'\n'
    # A different ordinary review keeps its text until the checked import.
    case = case.with_name('other.json')
    case.write_text('ordinary draft')
    with studio(binary, case) as call:
        state = call('api/state')
        state = act('save')
    case.write_bytes(original)
    with studio(binary, case, '--studio') as call:
        state = call('api/state')
        assert 'argument' not in state
        state = act('save')
        outside = act('outside_file', document=case.name)
        state = act('use_outside', document=case.name, sha256=outside['sha256'])
        assert state['argument']['case']['root_goal'] == 'G1'
        state = act('undo')
        assert 'argument' not in state
        state = act('redo')
        assert state['argument']['case']['root_goal'] == 'G1'
        act('edit', 400, document=case.name, target='document', text='{}')
    print('Retained format, raw guards, checked recovery with and without SQLite, ordinary draft and undo/redo passed.')


def boundaries(binary, base):
    case = fixture(base)
    evidence = case.parent / 'limit.txt'
    evidence.write_bytes(b'limit')
    cite = dict(path=evidence.name, sha256='sha256:' + hashlib.sha256(b'limit').hexdigest())
    binding = {**cite, 'kind': 'observed', 'dimension': 'observed_execution',
               'class': 'technical_check', 'property': 'Limit'}

    def add(id, kind, parent='G1', **fields):
        return dict(op='add', id=id, kind=kind, parent=parent, link='L'+id, statement=id, **fields)

    def connect(id, parent, child, kind='supported_by'):
        return {'op': 'connect', 'id': id, 'from': parent, 'to': child, 'kind': kind}

    def remove(id):
        return dict(op='remove', id=id)

    with studio(binary, case) as call:
        state = call('api/state')

        def act(kind, code=200, **args):
            return call('api/action', dict(args, type=kind, revision=state['revision']), code)

        def ask(changes, code=400):
            return act('ask_argument', code, request='Batch ' + json.dumps(changes),
                       selection=state['settings']['defaults'])

        initial = [dict(op='module', id='M', title='Other'),
                   add('Parent', 'goal', claim_kind='design_goal'),
                   add('Gap', 'goal', 'Parent', claim_kind='design_goal'),
                   add('Strategy', 'strategy'),
                   add('Good', 'goal', 'Strategy', claim_kind='observed'),
                   add('Missing', 'goal', 'Strategy', claim_kind='design_goal'),
                   add('Sn', 'solution', 'Good', evidence=binding),
                   add('Away', 'away_goal', away=dict(module='M', goal='Top')),
                   add('Other', 'module', away=dict(module='M'))]
        preview = act('preview_argument', changes=initial)
        evidence.write_bytes(b'changed')
        assert 'SHA-256' in act('apply_argument', 400, preview=preview['preview'])['error']
        act('dismiss_argument', preview=preview['preview'])
        evidence.write_bytes(b'limit')
        preview = act('preview_argument', changes=initial)
        state = act('apply_argument', preview=preview['preview'])
        preview = ask([add('Tmp', 'context')], 200)
        evidence.write_bytes(b'changed')
        assert 'SHA-256' in act('apply_argument', 400, preview=preview['preview'])['error']
        evidence.write_bytes(b'limit')
        state = act('apply_argument', preview=preview['preview'])
        state = act('undo')
        for child in ['Away', 'Other', 'Sn', 'Good', 'Strategy']:
            change = connect('New', 'Parent', child)
            manual = act('preview_argument', changes=[change])
            assert not manual['impact']['support']['Parent']
            act('dismiss_argument', preview=manual['preview'])
            assert ask([change])['code'] == 'argument_edit'
        for batch in [[remove('Missing')], [remove('Gap'), add('Gap', 'context')],
                      [add('Tmp', 'context'), remove('Tmp'), add('LTmp', 'assumption')],
                      [add('Tmp', 'context'), {'op':'move','id':'LTmp','from':'Parent','to':'Away'}, remove('Tmp')]]:
            assert ask(batch)['code'] == 'argument_edit'
        doc = json.loads(case.read_bytes())
        doc['nodes'].append(dict(id='C', kind='context', statement='Conditions', status='planned',
                                 undeveloped=False, uninstantiated=False, cites=[cite]))
        doc['links'].append({k:v for k,v in connect('LC','G1','C','in_context_of').items() if k != 'op'})
        case.write_text(json.dumps(doc))
        state = act('use_outside', document=case.name, sha256=act('outside_file', document=case.name)['sha256'])
        attach = [add('P', 'goal', claim_kind='observed'), connect('X','P','C','in_context_of')]
        assert ask(attach)['code'] == 'argument_edit'
        preview = act('preview_argument', changes=attach)
        state = act('apply_argument', preview=preview['preview'])
        state = act('save')
        evidence.write_bytes(b'changed')
        assert 'SHA-256' in act('write_file', 400, document=case.name)['error']
        assert 'SHA-256' in act('save', 400)['error']
        assert json.loads(case.read_bytes()) == doc
    print('ACP branch and identity refusals, manual connections, evidence drift, retry, dismissal and write guards passed.')


if __name__ == '__main__':
    cli = Path(sys.argv[1]).resolve()
    readonly = sys.argv[2:] == ['readonly']
    if not readonly:
        for check in [exercise, boundaries]:
            with tempfile.TemporaryDirectory() as tmp:
                check(cli, Path(tmp))
    with tempfile.TemporaryDirectory() as tmp:
        recovery(cli, Path(tmp), readonly)
