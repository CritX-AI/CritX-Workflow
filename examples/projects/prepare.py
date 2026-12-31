"""Prepare the monitor baseline or repeat a recorded integration in a fresh checkout."""
import argparse
import hashlib
import json
from pathlib import Path
import shutil
import subprocess

ROOT = Path(__file__).resolve().parents[2]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('project', choices=['monitor', 'isolette', 'cfs-monitor', 'score-delivery'])
    parser.add_argument('destination', type=Path)
    parser.add_argument('--workflow', default='critx-workflow')
    args = parser.parse_args()
    source = Path(__file__).parent.resolve() / 'corpus' / args.project
    work = args.destination.resolve()
    work.mkdir()

    def run(*cmd):
        return subprocess.check_output(cmd, cwd=work, stdin=subprocess.DEVNULL, timeout=90)

    def git(*cmd):
        return run('git', '-c', 'user.name=Example', '-c', 'user.email=example@invalid',
                   '-c', 'commit.gpgsign=false', '-c', 'core.autocrlf=false', *cmd)

    def workflow(*cmd):
        try:
            return json.loads(run(args.workflow, *cmd))['result']
        except subprocess.CalledProcessError as error:
            raise SystemExit(error.output.decode()) from error

    git('init', '-q', '-b', 'main')
    shutil.copyfile(ROOT / 'critx-guidelines.lock', work / 'critx-guidelines.lock')
    if args.project == 'monitor':
        corpus = ROOT / 'examples/projects/corpus'
        for name in ('satellite', 'shared'):
            shutil.copytree(corpus / 'safety-workflows' / name, work / name)
        shutil.copyfile(corpus / 'LICENSE', work / 'LICENSE')
        shutil.copyfile(ROOT / 'examples/projects/monitor.md', work / 'monitor.md')
        git('add', '--', '.')
        git('commit', '-qm', 'Monitor and evidence reader baseline')
        return

    shutil.copytree(ROOT / 'examples/reviewed-heading/.critx', work / '.critx')
    (work / 'tools').mkdir()
    for name in ('json-syntax.toml', 'no-error-findings.policy.json'):
        shutil.copyfile(ROOT / 'crates/critx-runners/catalog/tools' / name, work / 'tools' / name)
    # Freeze this attempt against the installed definition. The recorded plan and
    # receipt keep the definition that the earlier checkout actually ran.
    plan = json.loads((source / 'workflow/plan.json').read_bytes())
    for criterion in plan['criteria']:
        for check in criterion['checks']:
            definition = check['definition']
            if definition['key'] == 'tools/json-syntax.toml':
                tool = (work / 'tools/json-syntax.toml').read_bytes()
                definition.update(byte_len=len(tool), sha256=hashlib.sha256(tool).hexdigest())
    (work / 'plan.json').write_bytes(json.dumps(plan, indent=2).encode() + b'\n')
    receipt = (source / 'workflow/subject.json').read_bytes()
    for path, digest in json.loads(receipt)['files'].items():
        if Path(path).is_absolute() or '..' in Path(path).parts:
            raise ValueError(f'Use a path inside the project: {path}')
        data = (source / path).read_bytes()
        if hashlib.sha256(data).hexdigest() != digest:
            raise ValueError(f'Restore the recorded {path} before repeating the check.')
        target = work / path
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(data)
    patch, = (source / 'change').glob('*.patch')
    git('apply', '--reverse', str(patch))
    (work / 'subject.json').write_text('{}\n')
    git('add', '--', '.')
    git('commit', '-qm', args.project)
    frozen = workflow('work', 'reviewed', 'plan.json', '--base', 'HEAD')
    git('apply', str(patch))
    (work / 'subject.json').write_bytes(receipt)
    result = workflow('run', args.project)
    review = workflow('review', args.project)
    print(json.dumps({'freeze': frozen, 'run': result, 'review': review}, indent=2))


if __name__ == '__main__':
    main()
