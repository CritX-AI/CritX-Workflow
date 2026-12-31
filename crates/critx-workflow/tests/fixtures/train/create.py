"""Make six small offline checkouts in a new directory. Requires Git on PATH."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys


def canonical(obj):
    return json.dumps(obj, sort_keys=True, separators=(",", ":")).encode()


def write(path, data):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(data.encode() if isinstance(data, str) else data)


def git(repo, *args):
    env = dict(os.environ, GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull, GIT_TEMPLATE_DIR="",
               GIT_AUTHOR_DATE="2001-01-01T00:00:00Z", GIT_COMMITTER_DATE="2001-01-01T00:00:00Z")
    return subprocess.check_output(["git", "-C", repo, "-c", "user.name=Fixture", "-c",
                                    "user.email=fixture@example.invalid", "-c", "core.autocrlf=false",
                                    "-c", "commit.gpgsign=false", *args], env=env, text=True).strip()


def main(root, second):
    if not shutil.which("git"):
        sys.exit("Git is required to create the six release-train fixture repositories")
    root.mkdir()  # Never reuse or modify existing repositories.
    suite_dir = Path(__file__).resolve().parents[4] / 'critx-runners/catalog/suites'
    import tomllib
    regen = tomllib.loads((suite_dir / 'regen-default.toml').read_text())
    units = {'critx-foundation': ['critx-wire', 'critx-protocol'], 'critx-workflow': ['critx-workflow', 'critx-review'],
             'critx-cert': ['critx-cert'], 'regen': regen['packages']}
    pins = {}
    def commit(repo):
        git(repo, 'init', '-q', '--object-format=sha1', '--template=')
        git(repo, 'add', '.')
        git(repo, 'commit', '-qm', 'Fixture')
        git(repo, 'update-ref', 'refs/remotes/origin/main', 'HEAD')
        pins[repo.name] = git(repo, 'rev-parse', 'HEAD')
    guide = root / 'critx-guidelines'
    write(guide / 'guidelines.json', canonical({'name':guide.name,'version':'1.0.0'}))
    source = Path(__file__).resolve().parents[3] / 'tests/fixtures/lifecycle/release.json'
    lock = dict(commit='0'*40, version='1.0.0', policy_sha256='a'*64, inventory_sha256='b'*64)
    write(guide / 'critx-guidelines.lock', canonical(lock)); commit(guide)
    lock['commit'] = pins[guide.name]
    for repo, members in units.items():
        base = root / repo
        write(base / 'critx-guidelines.lock', canonical(lock))
        if repo == 'critx-workflow':
            write(base/'rust-toolchain.toml', (suite_dir.parents[3]/'rust-toolchain.toml').read_bytes())
            write(base/'crates/critx-runners/catalog/suites/regen-requirements-cli.toml',
                  Path(__file__).with_name('regen-requirements-cli.toml').read_bytes())
            write(base/'crates/critx-runners/catalog/suites/regen-default.toml',
                  (suite_dir/'regen-default.toml').read_bytes())
        write(base / 'Cargo.toml', '[workspace]\nresolver="3"\nmembers='+json.dumps(members)+'\n[workspace.package]\nversion="1.0.0"\n')
        locked = ['version = 4\n']
        for name in sorted(members):
            dep = {'critx-protocol':'critx-wire','regen-build':'regen-core'}.get(name)
            version = '0.1.0' if name=='critx-review' else '1.0.0'
            manifest='[package]\nname='+json.dumps(name)+'\nedition="2024"\n'+('version="0.1.0"\n' if name=='critx-review' else 'version.workspace=true\n')
            row=f'\n[[package]]\nname = "{name}"\nversion = "{version}"\n'
            if dep:
                manifest+=f'[dependencies]\n{dep} = {{ path="../{dep}", version="=1.0.0" }}\n'; row+=f'dependencies = ["{dep}"]\n'
            src = '// second build\n' if second and name == 'regen-core' else ''
            write(base/name/'Cargo.toml',manifest); write(base/name/'src/lib.rs',src); locked.append(row)
        write(base/'Cargo.lock',''.join(locked)); commit(base)
    write(root/'out/bin/tool', pins['regen'])
    base = root/'critx-integrations'
    write(base/'critx-guidelines.lock',canonical(lock)); write(base/'plugins/sample/compat.json',canonical(dict(format='critx.integration-compat/1',id='sample-plugin',version='1.0.0',required=[dict(product='critx-workflow',range=dict(exact='1.0.0'))],optional=[])));commit(base)
    plan=json.loads(source.read_bytes()); plan['observed_commits']=pins; plan['release'].update(scope='combined',train='selected/train.json');plan['scope']['outputs'].append('selected/train.json');plan['cells']=[]
    for target in regen['targets'][:2]:
        feature_id=hashlib.sha256(b'[true,[]]').hexdigest()[:12]
        plan['cells'].append(dict(id=f"regen-default-{regen['revision']}-{target}-{feature_id}",target=target,units=sorted(regen['packages']),features=[],suite='regen-default'))
    write(root/'source.json',canonical(plan)); write(root/'critx-guidelines.lock',canonical(lock))
    # Portable supplied plan for the prepare/assess example; not a fulfilled decision.
    frozen=json.loads((Path(__file__).resolve().parents[4]/'critx-state/tests/fixtures/lifecycle/plan-r1.json').read_bytes());frozen.update(plan)
    frozen['context']['guidelines']=dict(key='critx-guidelines.lock',byte_len=len(canonical(lock)),sha256=hashlib.sha256(canonical(lock)).hexdigest())
    write(root/'plan.json',canonical(frozen))


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('root', type=Path)
    parser.add_argument('--second', action='store_true', help='change the pinned build input')
    args = parser.parse_args()
    main(args.root, args.second)
