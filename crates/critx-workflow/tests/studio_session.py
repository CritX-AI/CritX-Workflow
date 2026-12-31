"""Product-path session credit: run with a review-enabled CLI and an empty fixture directory."""
import hashlib
import json
import os
from pathlib import Path
import signal
import subprocess
import sys
from contextlib import contextmanager
from http.cookiejar import CookieJar
from urllib.request import urlopen, Request, build_opener, HTTPCookieProcessor
from urllib.error import HTTPError

binary, directory = (Path(p).resolve() for p in sys.argv[1:3])
repo = directory / 'work'
repo.mkdir(parents=True)
env = dict(os.environ, XDG_STATE_HOME=str(directory / 'state'), XDG_CONFIG_HOME=str(directory / 'config'),
           GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull, GIT_TEMPLATE_DIR="")
person = sys.argv[3] if len(sys.argv)>3 else 'reviewer'
config = directory/'config/critx-workflow'
config.mkdir(parents=True)
switch = person == '--configure-after'
effective = switch or person == '--effective-account'
if effective:
    import pwd
    person=pwd.getpwuid(os.geteuid()).pw_name
else:
    (config/'reviewer.json').write_text(json.dumps({'person':person}))
openers = directory / 'openers'
openers.mkdir()
for name in ['xdg-open','open']:
    (openers/name).symlink_to('/bin/true')
env['PATH'] = str(openers) + os.pathsep + env['PATH']
fixtures = Path(__file__).parent / 'fixtures/lifecycle'
for k in ['plan.json', 'chapter.md']:
    (repo/k).write_bytes((fixtures/k).read_bytes())
if effective and not switch:
    plan=json.loads((repo/'plan.json').read_bytes())
    next(r for r in plan['routes'] if r['subject']=='delivery')['reviewer']=person
    (repo/'plan.json').write_text(json.dumps(plan))
(repo/'critx-guidelines.lock').write_bytes((fixtures.parents[4]/'critx-guidelines.lock').read_bytes())

def run(argv):
    return subprocess.check_output(argv,cwd=repo,env=env,text=True)

def cli(*args):
    v=json.loads(subprocess.run([binary,*args],cwd=repo,env=env,capture_output=True,check=False).stdout)
    assert v['ok'],v
    return v['result']

for args in [['init','-q','-b','main'], ['add','.'], ['-c','user.name=Fixture','-c','user.email=f@example.invalid','-c','commit.gpgsign=false','commit','-qm','fixture'],['update-ref','refs/remotes/origin/main','HEAD']]:
    run(['git',*args])
@contextmanager
def studio(*extra, target=('chapter','--studio')):
    srv=subprocess.Popen([binary,'review',*target,*extra],cwd=repo,env=env,stdout=subprocess.PIPE,text=True)
    try:
        launch=srv.stdout.readline().strip()
        url,token=launch.split('#t=')
        cookies=CookieJar()
        browser=build_opener(HTTPCookieProcessor(cookies))
        def post(path,body):
            req=Request(url+path,data=json.dumps(body).encode(),headers={'Origin':url.rstrip('/'),'Content-Type':'application/json'})
            with browser.open(req,timeout=10) as reply: return json.load(reply)
        post('session',token)
        with browser.open(url+'api/state',timeout=10) as reply: state=json.load(reply)
        def act(**a):
            nonlocal state
            if a:
                state=post('api/action',dict(a,revision=state['revision']))
            else:
                with browser.open(url+'api/state',timeout=10) as reply: state=json.load(reply)
            return state
        def picture(name,remark,expected):
            if '--pictures' in sys.argv[4:]:
                from studio_pictures import capture
                capture(directory,name,url,next(iter(cookies)),remark,expected)
        act.picture=picture
        yield state, act
    finally:
        srv.send_signal(signal.SIGINT)
        srv.wait(timeout=10)
        print(srv.stdout.read().strip())

if '--draft-session' in sys.argv:
    session=fixtures.parents[3]/'critx-review/tests/fixtures/session'
    draft=repo/'draft.md'
    before=(session/'draft.md').read_bytes()
    draft.write_bytes(before)
    for name in ['review.json','source.json']:
        (repo/name).write_bytes((session/name).read_bytes())
    stub=session.parent/'review_studio_agent.py'
    (config/'review-agents.toml').write_text(f"""[[harnesses]]
id='fixture'
adapter='acp'
command='python3'
args=['-B',{json.dumps(str(stub))},'generic-review','one ; $HOME','*']
[[harnesses.models]]
id='fixture/custom'
label='Fixture'
efforts=['medium']
default_effort='medium'
""")
    with studio('--import','review.json',target=('draft.md',)) as (_,act):
        act(type='save')
    with studio(target=('draft.md',)) as (state,act):
        assert state['actor']['user']==person
        mutate='--mutate' in sys.argv
        assert state['mutate']==mutate
        cell=next(e['id'] for b in state['documents'][0]['blocks'] for e in b['elements'] if e['text']=='Pending')
        act(type='decide',select={'ids':['readiness']},decision='accept')
        act(type='comment',document='draft.md',target=cell,text='Please confirm the date.')
        state=act(type='ask',task='propose',document='draft.md',target=cell,request='Clarify the state.')
        note=next(n for n in state['remarks'] if n.get('proposal'))
        assert note['proposal']['suggestion']['replacement']=='Scheduled'
        a=act(type='save')['receipt']
        first=json.loads(Path(a['path']).read_bytes())
        assert (repo/first['subjects'][0]['original']['key']).read_bytes()==before
        assert not a['changed_subjects']
        if mutate:
            act(type='decide',select={'ids':[note['id']]},decision={'apply':{'proposals':{note['id']:note['proposal']['id']}}})
        b=act(type='save')['receipt']
        assert b['revision']==a['revision']+1 and a['path']!=b['path']
        assert first['dispositions'][0]['action']=='accept'
        saved=json.loads(Path(b['path']).read_bytes())
        assert saved['comments'] and saved['proposals']
        if mutate:
            assert Path(b['subjects'][0]['blob']).read_bytes()==before.replace(b'Pending',b'Scheduled')
            state=act()
            scheduled=next(e['id'] for block in state['documents'][0]['blocks'] for e in block['elements'] if e['text']=='Scheduled')
            act(type='edit',document='draft.md',target=scheduled,text='Confirmed')
            c=act(type='save')['receipt']
            assert c['revision']==b['revision']+1 and c['changed_subjects']
            edited=json.loads(Path(c['path']).read_bytes())
            assert edited['subjects']!=saved['subjects']
            assert Path(c['subjects'][0]['blob']).read_bytes()==before.replace(b'Pending',b'Confirmed')
        else:
            assert not b['changed_subjects'] and saved['subjects']==first['subjects']
        assert draft.read_bytes()==before
    sys.exit(0)

def package_result(result,name):
    work=repo/'.critx/work'/result['work_id']
    inventory=repo/result['snapshot']['key']
    package={e['key']:(work/'blobs'/e['sha256']).read_bytes() for e in json.loads(inventory.read_bytes())['entries']}
    if 'WORKFLOW_REVIEW_FIXTURES' in env:
        out=Path(env['WORKFLOW_REVIEW_FIXTURES'])/name
        out.mkdir(parents=True)
        (out/inventory.name).write_bytes(inventory.read_bytes())
        for k,data in package.items():
            (out/k).parent.mkdir(parents=True,exist_ok=True)
            (out/k).write_bytes(data)
        out.with_suffix('.decide.json').write_text(json.dumps({'ok':True,'command':'decide','result':result}))
    return package

def examination(result,package):
    return next(json.loads(data) for k,data in package.items() if f"/examination/review-{result['id']}-" in k)

if '--earlier-delivery' in sys.argv:
    cli('work','mission','plan.json')
    with studio() as (state,act):
        act(type='judge',unit=state['units'][0]['id'],verdict='clean')
        a=json.loads(Path(act(type='save')['receipt']['path']).read_bytes())
    (repo/'chapter.md').write_text('# Changed heading\n\nDifferent passage.\n')
    cli('review','chapter')
    result=cli('decide','chapter')
    package=package_result(result,'earlier-delivery')
    examined=json.loads(package[result['examined_review']['key']])
    old,=examined['judgements']
    assert old['revision']['sha256']==a['judgements'][0]['revision']['sha256']
    assert '/review-context/' in old['revision']['key']
    assert package[old['revision']['key']]==(fixtures/'chapter.md').read_bytes()
    requirements=json.loads(package[result['requirements']['key']])
    current,=(r['unit']['id'] for r in requirements['units'] if r['judge'])
    rows=examination(result,package)['obligations']
    assert any((r['target'],r['criterion'],r['outcome'],r['reason'])==(current,'review-unit','unknown','never_judged') for r in rows)
    assert not any(r['criterion']=='judgement' and r['target']==current for r in rows)
    sys.exit(0)

if '--waiver-orders' in sys.argv:
    def import_waiver(work,review):
        u,=review['units']
        review['actors'].append({'id':'reader','user':'Reader','kind':'person'})
        review['waivers'].append({'actor':'reader','unit':u['id'],'revision':u['anchor']['revision'],
            'item_sha256':u['item_sha256'],'class':'mechanical','reason':'Imported claim'})
        (repo/'waiver.json').write_text(json.dumps(review))
        cli('review',work,'--draft','waiver.json')

    def outcome(work,name):
        result=cli('decide',work)
        package=package_result(result,name)
        assert 'earns no credit' not in result['reason']
        credit=next(json.loads(b) for k,b in package.items() if '/review-credit/' in k and result['id'] in k)
        assert credit['independent_route_met'] and [a['basis'] for a in credit['acts']]==['local-session']
        rows=examination(result,package)['obligations']
        assert any(r['criterion']=='judgement' and r['outcome']=='pass' for r in rows)
        assert not any(r['criterion']=='review-unit' for r in rows)
        return result['state'],result['reason'],result['results']

    for work in ['judgement-first','waiver-first']:
        plan=json.loads((fixtures/'plan.json').read_bytes())
        plan['work_id']=work
        (repo/'plan.json').write_text(json.dumps(plan))
        cli('work','mission','plan.json')
        initial=cli('review',work)
        if work=='waiver-first':
            import_waiver(work,json.loads((repo/initial['review']['key']).read_bytes()))
            reason=cli('decide',work)['reason']
            assert 'chapter.md: ' in reason and 'Reader’s waiver 0 has no host statement' in reason
            assert 'reviewer judges this item in critx-workflow review WORK --studio with person set to reviewer in reviewer.json.' in reason
        with studio(target=(work,'--studio')) as (state,act):
            assert state['actor']['user']=='reviewer'
            act(type='judge',unit=state['units'][0]['id'],verdict='clean')
            saved=act(type='save')['receipt']
        if work=='judgement-first':
            control=outcome(work,'judgement-only')
            import_waiver(work,json.loads(Path(saved['path']).read_bytes()))
        assert outcome(work,work)==control
    sys.exit(0)


cli('work','mission','plan.json')
initial=cli('review','chapter')
imported=json.loads((repo/initial['review']['key']).read_bytes())
original=imported['subjects'][0]['original']
source=json.dumps({'format':'critx.inventory/1','entries':[original]},separators=(',',':')).encode()
(repo/'source.json').write_bytes(source)
imported.update(actors=[{'id':'reader','user':'Reader','kind':'person'}], origins=[{'id':'notes','actor':'reader','run_id':'draft','source':{'key':'source.json','format':'critx.inventory/1','sha256':hashlib.sha256(source).hexdigest(),'byte_len':len(source)}}],remarks=[{'id':'note','origin':'notes','kind':'finding','severity':'blocking','text':'Check the heading.','anchor':{'document':'chapter.md','revision':original,'target':{'kind':'quote','quote':'Record handling'}},'evidence':[]}])
imported['remarks'].append(dict(imported['remarks'][0],id='second',text='Check the appendix.'))
imported['remarks'].append(dict(imported['remarks'][0],id='minor',severity='minor',text='Check spelling.'))
imported['remarks'].append(dict(imported['remarks'][0],id='stated',kind='review finding',unit=imported['units'][0]['id'],cites=['minor'],text='The reviewer stated blocking.'))
(repo/'notes.json').write_text(json.dumps(imported))
# A re-made rejection of the person's own finding is a withdrawal. It does
# not require entitlement to dispose of Reader's other findings.
with studio() as (state,_):
    imported['actors'].append(state['actor'])
    imported['origins'].append(dict(imported['origins'][0],id='second-origin',actor=state['actor']['id']))
    next(n for n in imported['remarks'] if n['id']=='second')['origin']='second-origin'
    (repo/'notes.json').write_text(json.dumps(imported))

with studio('--import','notes.json') as (state,act):
    unit=state['units'][0]['id']
    assert state['actor']['user']==person
    try: act(type='waive',unit=unit,reason='Mechanical',**{'class':'mechanical'})
    except HTTPError as e: assert json.load(e)['code']=='waiver_unavailable'
    else: raise AssertionError('Workflow accepted a waiver')
    act(type='judge',unit=unit,verdict='finding',remarks=['note'])
    state=act(type='save')
root=repo/'.critx/work/chapter'
def manifest(decision):
    return json.loads((repo/decision['snapshot']['key']).read_bytes())['entries']
def member(decision, prefix):
    return next(json.loads((root/'blobs'/b['sha256']).read_bytes()) for b in manifest(decision) if ('/'+prefix+'/') in b['key'] and (prefix!='examination' or decision['id'] in b['key']))
def credit(decision):
    row=member(decision,'review-credit')
    assert row['acts'][0]['basis']=='local-session' and row['acts'][0]['identity_source']==('effective-account' if effective else 'host-config'),row
    assert row['independent_route_met']==(not effective and person=='reviewer'),row
    if effective:
        assert 'judge these items again' in decision['reason'] and 'no admitted approving critic' in decision['reason'],decision
    elif person!='reviewer':
        assert 'with person set to reviewer in reviewer.json' in decision['reason'],decision
    return row['review']
first=cli('decide','chapter')
original_save=credit(first)
assert any(r['criterion']=='judgement' and r['outcome']=='pass' for r in member(first,'examination')['obligations'])
export=Path(state['receipt']['path'])
previous=json.loads(export.read_bytes())
# Unpublished successor fixtures cannot replace the review bound into the examination.
for close in [False,True]:
    row=json.loads(export.read_bytes()); row['revision']+=1
    if close:
        row['dispositions'].append({'id':'closing','actor':state['actor']['id'],'remark':'second','action':{'resolve':{'reason':'Closed','support':{'disposition':'prior'}}}})
    else: row['remarks']=[n for n in row['remarks'] if n['id']!='second']
    stray=export.with_name(f"review-r{row['revision']}.json")
    stray.write_text(json.dumps(row))
    decision=cli('decide','chapter')
    assert decision['ignored_review_files']==[str(stray.relative_to(repo))]
    assert credit(decision)==original_save and all(b['key']!=str(stray.relative_to(repo)) for b in manifest(decision))
    stray.unlink()
with studio() as (_,act):
    act(type='decide',select={'ids':['note']},decision={'reject':{'reason':'Checked the heading.'}})
with studio() as (state,act):
    note=next(r for r in state['remarks'] if r['id']=='note')
    assert note['closed'] and not note.get('claimed_via') and note['decided_by']==person
    act.picture('reopened-decision','note',f'Rejected by {person}')
    state=act(type='save')
    import fcntl
    with (root/'.lock').open() as lock:
        fcntl.flock(lock,fcntl.LOCK_EX|fcntl.LOCK_NB)
        assert act()['units'][0]['judged']
        try: act(type='save')
        except HTTPError as e: assert json.load(e)['error']=='Workflow is running a command on this work. Try again when it finishes.'
        else: raise AssertionError('save accepted while work busy')
export=Path(state['receipt']['path']); saved=export.read_bytes()
review=json.loads(saved)
finding=lambda r:next(n for n in r['remarks'] if n.get('cites')==['note'])
assert next(n for n in review['remarks'] if n['id']=='stated')['severity']=='blocking'
assert finding(previous)['severity']=='blocking' and finding(review)['severity']!='blocking'
assert credit(cli('decide','chapter'))['sha256']==hashlib.sha256(saved).hexdigest()
# A stale or edited session cache may not rewrite an already published remark.
import sqlite3
cache=next((root/'sessions').rglob('*.sqlite3'))
with sqlite3.connect(cache) as db:
    step,body=db.execute('select step,body from review_history where step=(select step from review_cursor)').fetchone()
    row=json.loads(body); finding(row)['text']='A different finding'
    db.execute('update review_history set body=? where step=?',(json.dumps(row).encode(),step))
with studio() as (_,act):
    try: act(type='save')
    except HTTPError as e: assert finding(row)['id'] in json.load(e)['error']
    else: raise AssertionError('published finding was replaced')
with sqlite3.connect(cache) as db:
    wrong_scope=json.loads(body)
    wrong_scope['scope'].pop('plan')
    db.execute('update review_history set body=? where step=?',(json.dumps(wrong_scope).encode(),step))
with studio() as (_,act):
    try: act(type='save')
    except HTTPError as e: assert 'plan opened in this studio' in json.load(e)['error']
    else: raise AssertionError('cache selected a different review scope')
with sqlite3.connect(cache) as db:
    db.execute('update review_history set body=? where step=?',(body,step))

def refused(*args):
    result=subprocess.run([binary,*args],cwd=repo,env=env,text=True,capture_output=True,timeout=10)
    assert result.returncode!=0,(args,result.stdout)
    return result.stdout+result.stderr

for change in ['omit','text','severity']:
    row=json.loads(saved)
    n=next(n for n in row['remarks'] if n['id']=='second')
    if change=='omit': row['remarks'].remove(n)
    else: n[change]='changed' if change=='text' else 'minor'
    (repo/'claimed.json').write_text(json.dumps(row))
    assert 'published remark second' in refused('review','chapter','--draft','claimed.json')
row=json.loads(saved)
row['dispositions'].append({'id':'claim','remark':'second','actor':state['actor']['id'],'action':{'reject':{'reason':'Checked'}}})
row['comments'].append({'id':'external','target':{'remark':'second'},'actor':'reader','text':'Keep this published comment.'})
(repo/'claimed.json').write_text(json.dumps(row))
claim=cli('review','chapter','--draft','claimed.json')
decision=cli('decide','chapter')
assert credit(decision)==claim['review']
assert any(o['target']=='second' and o['outcome']=='fail' for o in member(decision,'examination')['obligations'])
assert decision['unreceipted_closures']==[dict(remark='second',decision='claim',claimed_by=person,via='the command line')]
assert f'claimed by {person} through the command line' in decision['reason']
assert '..' not in decision['reason']
path=repo/claim['review']['key']
contents=path.read_bytes()
path.unlink()
try:
    missing=cli('decide','chapter')
    reason=missing['reason']
    assert missing['published_review_missing']==claim['review']['key'] and claim['review']['key'] in reason
    for args in [('review','chapter'),('review','chapter','--studio')]:
        assert claim['review']['key'] in refused(*args)
finally: path.write_bytes(contents)
with studio() as (state,act):
    note=next(r for r in state['remarks'] if r['id']=='second')
    assert not note['closed'] and note['claimed_via']=='the command line' and note['decision']['actor']!=state['actor']['id']
    assert any(c['comment']['id']=='external' for c in state['comments'])
    act.picture('claimed-decision','second',f'Claimed by {person} through the command line; not counted')
    assert not state['undo']
    try: act(type='undo')
    except HTTPError as e: assert json.load(e)['code']=='history_end'
    else: raise AssertionError('Undo crossed the publication')
    act.picture('history-floor',None,'Continued from published revision')
    prior=next(n for n in state['remarks'] if n['id']=='note')['decision']['id']
    trial=act(type='decide',select={'ids':['second']},replaces={'second':note['decision']},
              decision={'resolve':{'reason':'Different issue','support':{'disposition':prior}}})
    assert not next(n for n in trial['remarks'] if n['id']=='second')['closed']
    act.picture('unsupported-resolution','second','still open: the supporting decision does not close this issue')
    act(type='undo')
    act(type='comment',document='chapter.md',target='document',text='Unsaved before CLI save.')
    other=json.loads(path.read_bytes())
    local=act(type='decide',select={'ids':['minor']},decision={'reject':{'reason':'Spelling checked'}})
    ordinal=next(n['decision']['id'] for n in local['remarks'] if n['id']=='minor')
    other['dispositions'].append(dict(id=ordinal,remark='stated',actor='reader',action='accept'))
    other['comments'].append(dict(row['comments'][-1],id='external2',text='Published while this tab was open.'))
    (repo/'claimed.json').write_text(json.dumps(other))
    cli('review','chapter','--draft','claimed.json')
    act(type='decide',select={'ids':['second']},replaces={'second':note['decision']},decision=note['action'])
    state=act(type='save')
    assert {c['comment']['text'] for c in state['comments']} >= {'Unsaved before CLI save.','Published while this tab was open.'}
    act.picture('save-after-publication','second','Checked')
    act.picture('replaced-claim-history',None,f'instead of the claim by {person} through the command line')
    assert next(n for n in state['remarks'] if n['id']=='second')['closed']
    minor=next(n for n in state['remarks'] if n['id']=='minor')
    assert minor['closed'] and not minor.get('claimed_via') and minor['decision']['id']!=ordinal
    assert next(n['decision']['id'] for n in state['remarks'] if n['id']=='stated')==ordinal
    decided=cli('decide','chapter')
    assert 'unreceipted_closures' not in decided
    assert any(o['target']=='second' and o['outcome']=='pass' for o in member(decided,'examination')['obligations'])
with sqlite3.connect(cache) as db:
    step,body=db.execute('select step,body from review_history join review_cursor using(step)').fetchone()
    damaged=json.loads(body)
    damaged['comments']=[c for c in damaged['comments'] if c['id']!='external2']
    db.execute('update review_history set body=? where step=?',(json.dumps(damaged).encode(),step))
try:
    with studio() as (_,act):
        try: act(type='save')
        except HTTPError as e:
            message=json.load(e)['error']
            assert 'review-r6.json' in message and 'external2' in message,message
        else: raise AssertionError('Saved a successor with a missing published comment')
finally:
    with sqlite3.connect(cache) as db:
        db.execute('update review_history set body=? where step=?',(body,step))
if switch:
    old=state['actor']['id']
    with studio() as (_,act):
        act(type='comment',document='chapter.md',target='document',text='Only as the effective account.')
    (config/'reviewer.json').write_text(json.dumps({'person':'reviewer'}))
    with studio() as (state,act):
        assert state['actor']['id']!=old and any(a['id']==old for a in state['actors'])
        notice=f'Unsaved changes made as {person} stay in that session and are not carried.'
        assert notice in state['history']
        assert not any(c['comment']['text']=='Only as the effective account.' for c in state['comments'])
        act.picture('other-session',None,notice)
        act(type='judge',unit=unit,verdict='clean')
        act(type='save')
    after=cli('decide','chapter')
    assert member(after,'review-credit')['independent_route_met'] and 'judge these items again' not in after['reason']
with studio() as (_,act):
    act(type='comment',document='chapter.md',target='document',text='Only on the old plan.')
    cli('work','mission','plan.json')
    try: act(type='save')
    except HTTPError as e:
        message=json.load(e)['error']
        assert 'revision 2' in message and 'Published remarks carry forward' in message
    else: raise AssertionError('save accepted on old plan')
with studio() as (_,act):
    state=act(type='save')
    binding=Path(state['receipt']['path'])
    carried=json.loads(binding.read_bytes())
    assert not carried['judgements'] and imported['remarks'][0] in carried['remarks']
    assert all(c['text']!='Only on the old plan.' for c in carried['comments'])
    act.picture('revised-plan',None,'Unsaved changes on the earlier plan stay in that session.')
    assert any(o['target']=='note' and o['outcome']=='fail' for o in member(cli('decide','chapter'),'examination')['obligations'])
if not effective and person == 'reviewer' and state['mutate']:
    # A saved Apply is replaced by a new receipted decision, not removed by Undo.
    finding = next(n for n in carried['remarks'] if n['id'] == 'second')
    carried['proposals'].append(dict(id='heading', origin=finding['origin'], target=finding['anchor'],
        expected_sha256=hashlib.sha256(b'Record handling').hexdigest(), suggestion={'replacement':'Handling records'}))
    (repo/'proposal.json').write_text(json.dumps(carried))
    cli('review','chapter','--draft','proposal.json')
    with studio() as (_,act):
        act(type='decide',select={'ids':['second']},decision={'apply':{'proposals':{'second':'heading'}}})
        applied=json.loads(Path(act(type='save')['receipt']['path']).read_bytes())
    with studio() as (state,act):
        reject={'reject':{'reason':'Keep the original heading.'}}
        act(type='revert',remark='second',decision=reject)
        reverted=json.loads(Path(act(type='save')['receipt']['path']).read_bytes())
        assert reverted['dispositions'] == [dict(applied['dispositions'][0],action=reject,actor=state['actor']['id'])]
        first,reverse=reverted['edits']
        assert reverse['before']==first['after'] and reverse['after']['sha256']==first['before']['sha256']
    decided=cli('decide','chapter')
    assert not decided.get('unreceipted_closures')
    assert any(o['target']=='second' and o['outcome']=='pass' for o in member(decided,'examination')['obligations'])
print('Published remarks survived every handoff; the revised plan needs fresh judgements.')
srv=subprocess.Popen([binary,'dash'],cwd=repo,env=env,stdout=subprocess.PIPE,text=True)
try:
    url=srv.stdout.readline().strip()
    with urlopen(url+'api/current',timeout=10) as reply: current=json.load(reply)
    assert current['status']=='current' and current['round_listing']=='unknown',current
    assert any(row.get('format')=='critx.plan/1' for row in current['rows']),current
    print('Dashboard:',current['total'],'records; rounds:',current['round_listing'])
finally:
    srv.terminate();srv.wait(timeout=10)
