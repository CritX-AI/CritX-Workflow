"""Check the exact example population, excerpt pins and local decision citations."""
import argparse
import hashlib
import json
from pathlib import Path
import shlex
import shutil
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parent


def verify(folder, packages=()):
    inventory = folder / 'SHA256SUMS.json'
    expected = json.loads(inventory.read_bytes())['sha256']
    files = {}
    for path in folder.rglob('*'):
        if path.is_symlink():
            raise ValueError(f'Unexpected symlink: {path}')
        if path.is_file() and path != inventory:
            key = path.relative_to(folder).as_posix()
            package, _, leaf = key.partition('/.dd-12/')
            if package in packages and leaf in (
                '.gitignore', '.cargo/config.toml'
            ):
                continue
            with path.open('rb') as stream:
                files[key] = hashlib.file_digest(stream, 'sha256').hexdigest()
    if files != expected:
        names = sorted(set(files) ^ set(expected) | {k for k in files if files[k] != expected.get(k)})
        raise ValueError(f'Restore the pinned files under {folder}: {names}')
    return files


def check_trace_samples(folder):
    for path in sorted(folder.glob('*/*/regen-trace.json')):
        name = path.relative_to(folder).as_posix()
        layers = json.loads(path.read_bytes())['layers']
        if not layers:
            raise ValueError(f'No trace layers in {name}')
        for index, layer in enumerate(layers):
            totals = layer['totals']
            listed, elements = totals['listed'], totals['elements']
            if (type(listed) is not int or type(elements) is not int
                    or not 0 <= listed <= elements or len(layer['elements']) != listed):
                raise ValueError(f'Invalid trace population in {name}, layer {index}')
            if name == 'cfs-monitor/reqif/regen-trace.json' and index == 0 and (listed, elements) != (98, 11337):
                raise ValueError(f'Recheck the documented sample in {name}')
            if listed < elements:
                print(f'{name} layer {index} lists {listed:,} of {elements:,} elements. '
                      'Use the full measurement for population counts.')


def observations(record):
    """The serialized record size and comparator wording changed between editions."""
    fields = ('value', 'of', 'state', 'unit', 'scope', 'checked_by', 'basis', 'form')
    values = {}
    for metric in record['metrics']:
        name = metric['id']
        if name == 'size.record_bytes' and record['format'] == 'regen.transformation-metrics/1':
            continue
        if name in values:
            raise ValueError(f'Duplicate measurement: {name}')
        values[name] = tuple(metric.get(field) for field in fields)
    if not {'coverage.typed_values', 'loss.units'} <= values.keys():
        raise ValueError('Missing coverage or loss observation')
    return values


def example_options(command, step, files):
    # These are examples for readers, not shell programs. Admit only named
    # local inputs and the two operations in a chain; allocate every output.
    program, operation, *args = shlex.split(command)
    if program != 'regen' or operation not in ('measure', 'convert'):
        raise ValueError(f'Unexpected example operation in {step["label"]}')
    measure_only = []
    opts = {}
    tokens = iter(args)
    for flag in tokens:
        if flag in ('--trace', '--inverse') and operation == 'measure' and flag not in measure_only:
            measure_only.append(flag)
            continue
        value = next(tokens, '')
        if (flag in opts or not value or value.startswith('-') or
                flag not in ('--from', '--to', '--input', '--destination', '--capacity',
                             '--conversion', '--needs-config', '--mapping', '--loss', '--output')):
            raise ValueError(f'Unexpected example option {flag} in {step["label"]}')
        if flag in ('--input', '--destination', '--needs-config', '--mapping', '--loss') and value not in files.values():
            raise ValueError(f'Undeclared example file: {value}')
        opts[flag] = value
    source, target = ('from', 'to') if operation == 'measure' else ('to', 'read_back')
    if (opts['--input'], opts['--destination']) != (files[step[source]], files[step[target]]):
        raise ValueError(f'Command disagrees with step {step["label"]}')
    opts.pop('--output')
    return operation, [item for pair in opts.items() for item in pair], measure_only, opts['--destination']


def replay(binary, folder, inventory):
    binary = binary.resolve(strict=True)
    products = measured = 0
    for path in sorted(folder.glob('*/chain.json')):
        chain = json.loads(path.read_bytes())
        files = {f['id']: f['path'] for f in chain['files']}
        with tempfile.TemporaryDirectory(prefix='critx-example-') as name:
            root = Path(name)
            for key in files.values():
                if Path(key).name != key or f'{path.parent.name}/{key}' not in inventory:
                    raise ValueError(f'Unbound project file: {key}')
                shutil.copyfile(path.parent / key, root / key)
            for step in chain['steps']:
                commands = [example_options(line, step, files) for line in step['command']
                            if line != 'mkdir -p out/measure']
                required = ['measure', 'convert'] if 'read_back' in step else ['measure']
                if [cmd[0] for cmd in commands] != required:
                    raise ValueError(f'Missing or out-of-order operation in {path}: {step["label"]}')
                for operation, options, measure_only, expected in commands:
                    options.extend(['--evidence', 'none'])
                    digest = inventory[f'{path.parent.name}/{expected}']
                    if operation == 'measure':
                        metrics = path.parent / step['metrics']
                        if metrics.relative_to(folder).as_posix() not in inventory:
                            raise ValueError(f'Unbound measurement: {metrics}')
                        out = f'measure-{measured}'
                        subprocess.run([binary, 'measure', *options, *measure_only, '--output', out],
                                       cwd=root, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, check=True, timeout=60)
                        before = json.loads(metrics.read_bytes())
                        after = json.loads((root / out / 'regen-metrics.json').read_bytes())
                        if (before['output']['sha256'] != digest or after['output']['sha256'] != digest
                                or observations(before) != observations(after)):
                            raise ValueError(f'Changed measurement: {metrics}')
                        measured += 1
                    out = f'convert-{products}'
                    subprocess.run([binary, 'convert', *options, '--output', out], cwd=root,
                                   stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, check=True, timeout=60)
                    with (root / out / expected).open('rb') as stream:
                        if hashlib.file_digest(stream, 'sha256').hexdigest() != digest:
                            raise ValueError(f'Different product: {path.parent.name}/{expected}')
                    products += 1
    print(f'Replayed {products} products and compared {measured} sets of observations.')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--regen', type=Path, help='also replay the pinned conversion examples with this executable')
    args = parser.parse_args()
    files = verify(ROOT / 'corpus', ('isolette/crate', 'score-delivery/crate', 'safety-workflows/medical'))
    formats = verify(ROOT / 'requirements')
    check_trace_samples(ROOT / 'requirements')
    bundle = ROOT / 'corpus/safety-workflows'
    for name, digest in json.loads((bundle / 'bundle-manifest.json').read_bytes())['sha256'].items():
        if files.get('safety-workflows/' + name) != digest:
            raise ValueError(f'Original engineering file differs: {name}')
    for project in ('isolette', 'cfs-monitor', 'fprime-health', 'score-delivery'):
        source = ROOT / 'corpus' / project
        for row in json.loads((source / 'provenance.json').read_bytes()):
            if row['use'] == 'reference':
                continue
            repo = row['upstream'].split('/')[-1] + '/' if project == 'score-delivery' else ''
            name = f"{project}/excerpt/{repo}{row['path']}"
            if files.get(name) != row['sha256']:
                raise ValueError(f'Excerpt differs from provenance: {name}')
        if project == 'fprime-health':
            continue
        decision = json.loads((source / 'workflow/decision.json').read_bytes())
        if decision['receipt'] != files[project + '/workflow/receipt.json']:
            raise ValueError(f'{project}: decision cites another receipt')
        if cert := decision.get('cert'):
            if files.get(project + '/' + cert['key']) != cert['sha256']:
                raise ValueError(f'{project}: decision cites another examination')
    print(f'Verified {len(files)} project files and {len(formats)} conversion files.')
    if args.regen:
        replay(args.regen, ROOT / 'requirements', formats)


if __name__ == '__main__':
    main()
