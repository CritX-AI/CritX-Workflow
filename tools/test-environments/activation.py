"""Session activation for explicitly bound managed and reused native tools."""
from __future__ import annotations

import json
import os
from pathlib import Path
import shlex
import shutil

from environment_core import Probe, SetupError, check_path, sha256, strict_json
import environment_tools as tools


def _same(path, expected):
    try:
        return Path(path).is_file() and os.path.samefile(path, expected)
    except OSError:
        return False


def _layout(ctx, references, paths):
    suffix = '.exe' if ctx.system == 'windows' else ''
    rust = references['rust']
    rust_dir = Path(rust['launch_dir']) if rust else ctx.root / 'cargo/bin'
    manager = Path(rust['companions']['rustup']['path']) if rust else tools.selected(ctx, 'rustup')
    if not manager:
        raise SetupError('Selected Rust installation has no bound rustup manager')
    wanted = {name: (paths[tool], paths[tool]) for name, tool in
              [('uv', 'uv'), ('node', 'node'), ('cargo-nextest', 'nextest')]}
    for name in (('python',) if ctx.system == 'windows' else ('python3', 'python')):
        wanted[name] = (paths['python'], paths['python'])
    for name in ('cargo', 'rustc', 'rustfmt', 'cargo-fmt', 'cargo-clippy', 'clippy-driver', 'rustup'):
        entry = rust_dir / (name + suffix)
        if not _same(entry, manager):
            raise SetupError('Rustup command does not resolve to the selected manager: ' + str(entry))
        wanted[name] = (entry, manager)
    directories = [ctx.root / 'bin', rust_dir]
    directories += [Path(references[name]['launch_dir']) if references[name] else paths[name].parent
                    for name in ('uv', 'python', 'node', 'nextest')]
    directories = list(dict.fromkeys(str(path) for path in directories))
    remaining = dict(wanted)
    prefix = []
    # A directory may contain another tool's older version. Only expose it after
    # the selected version of every conflicting command is already ahead of it.
    while remaining:
        progress = False
        for directory in directories:
            if directory in prefix:
                continue
            found = {name: shutil.which(name, path=directory) for name in remaining}
            if any(path and not _same(path, remaining[name][1]) for name, path in found.items()):
                continue
            matched = [name for name, path in found.items() if path]
            if matched:
                prefix.append(directory)
                for name in matched:
                    remaining.pop(name)
                progress = True
        if not progress:
            break
    helpers = {}
    if remaining:
        if ctx.system == 'windows':
            raise SetupError('Selected Windows command directories conflict or lack native aliases: ' + ', '.join(remaining) + '. Use compatible installation directories or a fresh --managed-only root; no wrong executable is activated.')
        helper_dir = ctx.root / 'commands'
        for name, (entry, _) in remaining.items():
            path = helper_dir / name
            helpers[str(path)] = '#!/bin/sh\nexec ' + shlex.quote(str(entry)) + ' "$@"\n'
        prefix.insert(0, str(helper_dir))
    return prefix, helpers


def plan(ctx):
    references = {}
    paths = {}
    identities = {}
    for step in tools.steps(ctx):
        result = step.probe(ctx)
        if result.status != 'ready':
            raise SetupError(step.key + ': ' + result.detail + '; select/install it before activation')
        reference = tools.selection(ctx, step.key)
        path = Path(result.metrics['path'])
        paths[step.key] = path
        references[step.key] = reference
        identities[step.key] = {'path': str(path), 'sha256': sha256(path),
                                'origin': 'external' if reference else 'managed',
                                'reference': reference}
    rust_env = references['rust']['environment'] if references['rust'] else {
        'CARGO_HOME': str(ctx.root / 'cargo'), 'RUSTUP_HOME': str(ctx.root / 'rustup'),
        'RUSTUP_TOOLCHAIN': tools.catalog(ctx)['versions']['rust']}
    values = {**rust_env, 'CARGO_BUILD_JOBS': '4', 'NEXTEST_TEST_THREADS': str(ctx.profile['test_threads']),
              'RAYON_NUM_THREADS': '4', 'TOKIO_WORKER_THREADS': '4', 'CARGO_TARGET_DIR': str(ctx.root / 'targets'),
              'UV_PYTHON_INSTALL_DIR': str(ctx.root / 'python'), 'UV_CACHE_DIR': str(ctx.root / 'cache/uv')}
    prefix, helpers = _layout(ctx, references, paths)
    search = os.pathsep.join(prefix)
    if ctx.system == 'windows':
        quote = lambda value: "'" + value.replace("'", "''") + "'"
        content = '# Session only. Native SDK/developer-environment selection remains separate.\n'
        content += '\n'.join('$env:' + key + ' = ' + quote(value) for key, value in values.items())
        content += '\n$env:PATH = ' + quote(search) + ' + [IO.Path]::PathSeparator + $env:PATH\n'
        path = ctx.root / 'activate.ps1'
    else:
        content = '# Session only; no global toolchain, manager configuration or shell startup changes.\n'
        content += '\n'.join('export ' + key + '=' + shlex.quote(value) for key, value in values.items())
        content += '\nexport PATH=' + shlex.quote(search) + ':"$PATH"\n'
        path = ctx.root / 'activate.sh'
    return {'path': path, 'content': content, 'helpers': helpers, 'tools': identities,
            'environment': values, 'uv': paths['uv'], 'python': paths['python']}


def probe(ctx):
    path = ctx.root / ('activate.ps1' if ctx.system == 'windows' else 'activate.sh')
    state = ctx.root / 'activation-binding.json'
    if not path.is_file() or not state.is_file():
        return Probe('missing', 'Select the matching existing tools or install the gaps, then write session-only activation')
    check_path(path); check_path(state)
    binding = strict_json(state.read_bytes())
    if binding.get('sha256') != sha256(path) or binding.get('catalog_sha256') != sha256(ctx.here / 'catalog.json'):
        return Probe('blocked', 'Activation script/catalog changed; it is not silently replaced')
    if binding.get('format') == 'critx.setup-activation/2':
        expected = plan(ctx)
        if binding.get('tools') != expected['tools'] or path.read_text() != expected['content']:
            return Probe('blocked', 'Selected tool identities or activation paths changed; inspect and select a fresh environment revision')
        if set(binding.get('helpers', {})) != set(expected['helpers']):
            return Probe('blocked', 'Activation helper population changed')
        for filename, content in expected['helpers'].items():
            helper = check_path(filename)
            if not helper.is_file() or sha256(helper) != binding['helpers'][filename] or helper.read_text() != content or not os.access(helper, os.X_OK):
                return Probe('blocked', 'Activation helper changed or is not executable')
    elif 'format' in binding or any(tools.selection(ctx, step.key) for step in tools.steps(ctx)):
        return Probe('blocked', 'Historical managed activation does not bind reused tools; choose a new environment revision')
    return Probe('ready', 'Session activation is bound to the selected tools; no global defaults were modified',
                 {'path': str(path), 'sha256': sha256(path), 'environment': binding.get('environment', {})})


def apply(ctx):
    if not ctx.approved:
        raise SetupError('Activation requires explicit approval')
    selected = plan(ctx)
    path = selected['path']
    if path.exists():
        if probe(ctx).status != 'ready' or path.read_text() != selected['content']:
            raise SetupError('Existing activation differs; retain it and select a fresh environment revision')
        return
    tools.write_launcher(ctx, selected['uv'], selected['python'])
    helpers = {}
    for filename, content in selected['helpers'].items():
        helper = check_path(filename)
        if helper.exists():
            if helper.read_text() != content:
                raise SetupError('An unrelated file occupies an activation helper path')
        else:
            ctx.write_private(helper, content)
        helper.chmod(0o700)
        helpers[filename] = sha256(helper)
    ctx.write_private(path, selected['content'])
    ctx.write_private(ctx.root / 'activation-binding.json', json.dumps({
        'format': 'critx.setup-activation/2', 'sha256': sha256(path),
        'catalog_sha256': sha256(ctx.here / 'catalog.json'), 'tools': selected['tools'],
        'environment': selected['environment'], 'helpers': helpers}, indent=2) + '\n')
