"""Create a small local Git project for the reviewed-heading example."""
import json
from pathlib import Path
import shutil
import subprocess
import sys

sample = Path(__file__).resolve().parent
repo = sample.parents[1]
project = Path(sys.argv[1]).resolve()
project.mkdir()  # Never overwrite an earlier run.
shutil.copytree(sample / '.critx', project / '.critx')
for source in (sample / 'plan.json', sample / 'subject.json', repo / 'critx-guidelines.lock'):
    shutil.copyfile(source, project / source.name)
target = {'linux': 'x86_64-unknown-linux-gnu', 'darwin': 'aarch64-apple-darwin',
          'win32': 'x86_64-pc-windows-msvc'}[sys.platform]
plan_file = project / 'plan.json'
plan = json.loads(plan_file.read_bytes())
cell = plan['cells'][0]
cell['id'] = cell['id'].replace(cell['target'], target)
cell['target'] = target
plan['criteria'][0]['claim']['targets'] = [target]
plan_file.write_bytes(json.dumps(plan, indent=2).encode() + b'\n')
(project / 'tools').mkdir()
for name in ('json-syntax.toml', 'no-error-findings.policy.json'):
    shutil.copyfile(repo / 'crates/critx-runners/catalog/tools' / name, project / 'tools' / name)
for args in (['init', '-q', '-b', 'main'], ['add', '--', '.'], ['commit', '-qm', 'Example heading']):
    subprocess.run(['git', '-c', 'user.name=Example', '-c', 'user.email=example@example.invalid',
                    '-c', 'commit.gpgsign=false', '-c', 'core.autocrlf=false', *args], cwd=project, check=True)
