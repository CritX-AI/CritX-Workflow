"""Mixed-source activation fixtures; no installer or Cargo execution."""
from contextlib import ExitStack
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import activation
import environment_core as core
import environment_tools as tools


@unittest.skipIf(os.name == 'nt', 'POSIX command-alias fixture; native Windows activation needs on-target proof')
class ActivationSelection(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory(prefix='critx-activation-')
        self.addCleanup(self.temporary.cleanup)
        self.base = Path(self.temporary.name).resolve()
        self.ctx = core.Context(core.default_profile(str(self.base / 'profile')), HERE / 'setup.py')
        self.ctx.approved = True
        core.private_directory(self.ctx.root)
        self.external = self.base / 'external'
        self.external.mkdir(mode=0o700)
        self.cargo_home = self.external / 'cargo'
        self.rustup_home = self.external / 'rustup'
        cargo_bin = self.cargo_home / 'bin'
        cargo_bin.mkdir(parents=True, mode=0o700)
        self.rustup_home.mkdir(mode=0o700)
        manager = cargo_bin / 'rustup'
        manager.write_text('fixture manager; never executed')
        manager.chmod(0o700)
        for name in ('cargo', 'rustc', 'rustfmt', 'cargo-fmt', 'cargo-clippy', 'clippy-driver'):
            os.link(manager, cargo_bin / name)
        self.paths = {}
        self.references = {}
        for name, executable in (('uv', 'uv'), ('node', 'node'), ('nextest', 'cargo-nextest')):
            directory = self.external / name
            directory.mkdir(mode=0o700)
            path = directory / executable
            path.write_text('fixture ' + name + '; never executed')
            path.chmod(0o700)
            self.paths[name] = path
            self.references[name] = {'path': str(path), 'sha256': core.sha256(path), 'launch_dir': str(directory)}
        self.paths['rust'] = manager
        self.references['rust'] = {'path': str(manager), 'sha256': core.sha256(manager), 'launch_dir': str(cargo_bin),
            'environment': {'CARGO_HOME': str(self.cargo_home), 'RUSTUP_HOME': str(self.rustup_home), 'RUSTUP_TOOLCHAIN': '1.100.0-x86_64-unknown-linux-gnu'},
            'companions': {'rustup': {'path': str(manager), 'sha256': core.sha256(manager)}}}
        python_dir = self.external / 'versioned-python'
        python_dir.mkdir(mode=0o700)
        (python_dir / 'python3.14').symlink_to(Path(sys.executable).resolve())
        self.paths['python'] = Path(sys.executable).resolve()
        self.references['python'] = {'path': str(self.paths['python']), 'sha256': core.sha256(self.paths['python']), 'launch_dir': str(python_dir)}
        self.stack = ExitStack()
        self.addCleanup(self.stack.close)
        self.stack.enter_context(patch.object(tools, 'selection', side_effect=lambda c, name: self.references.get(name)))
        self.stack.enter_context(patch.object(tools, 'steps', side_effect=lambda c: [
            core.Step(name, name, '', lambda c, name=name: core.Probe('ready', 'Controlled external fixture', {'path': str(self.paths[name])}))
            for name in self.paths]))

    def test_reuse_preserves_homes_and_exposes_versioned_python_without_copying_it(self):
        before = {name: core.sha256(path) for name, path in self.paths.items()}
        activation.apply(self.ctx)
        state = json.loads((self.ctx.root / 'activation-binding.json').read_text())
        self.assertEqual(state['environment']['CARGO_HOME'], str(self.cargo_home))
        self.assertEqual(state['environment']['RUSTUP_HOME'], str(self.rustup_home))
        self.assertEqual(state['environment']['RUSTUP_TOOLCHAIN'], '1.100.0-x86_64-unknown-linux-gnu')
        self.assertFalse((self.ctx.root / 'rustup').exists())
        self.assertFalse((self.ctx.root / 'python').exists())
        shell = '. "$1"; python3 -I -B -c "$2" "$3"'
        program = 'import json,os,sys; print(json.dumps([sys.executable,os.environ["CARGO_HOME"],sys.argv[1]]))'
        argument = 'value with spaces; not a command'
        run = subprocess.run(['/bin/sh', '-c', shell, 'fixture', str(self.ctx.root / 'activate.sh'), program, argument], capture_output=True, text=True, timeout=10)
        self.assertEqual(run.returncode, 0, run.stderr)
        observed = json.loads(run.stdout)
        self.assertTrue(os.path.samefile(observed[0], self.paths['python']))
        self.assertEqual(observed[1:], [str(self.cargo_home), argument])
        self.assertEqual({name: core.sha256(path) for name, path in self.paths.items()}, before)
        self.assertEqual(activation.probe(self.ctx).status, 'ready')

    def test_changed_external_selection_does_not_keep_old_activation_ready(self):
        activation.apply(self.ctx)
        self.paths['node'].write_text('changed fixture; never executed')
        self.assertEqual(activation.probe(self.ctx).status, 'blocked')

    def test_changed_generated_alias_is_not_executed_or_overwritten(self):
        activation.apply(self.ctx)
        helper = self.ctx.root / 'commands/python3'
        helper.write_text('changed helper; never executed')
        self.assertEqual(activation.probe(self.ctx).status, 'blocked')
        with self.assertRaises(core.SetupError):
            activation.apply(self.ctx)
        self.assertEqual(helper.read_text(), 'changed helper; never executed')

    def test_unsafe_or_incomplete_proxy_selection_is_not_activated(self):
        (self.cargo_home / 'bin/cargo').unlink()
        with self.assertRaises(core.SetupError):
            activation.apply(self.ctx)
        self.assertFalse((self.ctx.root / 'activate.sh').exists())

    def test_unapproved_activation_never_writes_refs_or_aliases(self):
        self.ctx.approved = False
        with self.assertRaises(core.SetupError):
            activation.apply(self.ctx)
        self.assertEqual(list(self.ctx.root.iterdir()), [])


if __name__ == '__main__':
    unittest.main()
