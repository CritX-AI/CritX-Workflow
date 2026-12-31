"""Operator-flow regressions with isolated action fixtures; no native Mac contact."""
import base64
import hashlib
from contextlib import ExitStack, redirect_stderr, redirect_stdout
import io
import json
import os
from pathlib import Path
import platform
import shlex
import subprocess
import struct
import sys
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import environment_core as core
import setup as wizard
import environment_tools as tools


def public_key():
    body = struct.pack('>I', 11) + b'ssh-ed25519' + struct.pack('>I', 32) + bytes(range(32))
    return 'ssh-ed25519 ' + base64.b64encode(body).decode() + ' controller-fixture'


@unittest.skipIf(os.name == 'nt', 'POSIX native-Mac flow fixture; no Windows ACL emulation')
class SetupUX(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory(prefix='critx-ux-test-')
        self.addCleanup(self.temporary.cleanup)
        self.base = Path(self.temporary.name).resolve()
        self.stack = ExitStack()
        self.addCleanup(self.stack.close)
        self.stack.enter_context(patch.object(core, 'system_name', return_value='macos'))
        self.stack.enter_context(patch.object(wizard, 'system_name', return_value='macos'))
        self.profile = core.default_profile(str(self.base / 'tools'))
        self.profile['mac_user'] = 'example-runner'
        self.ctx = core.Context(self.profile, HERE / 'setup.py')

    def action(self, name, dependencies=()):
        path = self.ctx.root / name
        return core.Step(name, name, 'Isolated test action; no vendor installer',
                         lambda c: core.Probe('ready' if path.exists() else 'missing', 'Fixture installation state'),
                         lambda c: c.write_private(path, 'installed'), dependencies=dependencies)

    def test_local_configuration_asks_nothing(self):
        with patch('builtins.input', side_effect=AssertionError('unexpected setup question')):
            configured = wizard.configure(dict(self.profile))
        self.assertEqual(configured, self.profile)
        self.assertFalse(self.ctx.root.exists())

    def test_mac_remote_configuration_never_requests_windows_cidr_or_sources(self):
        prompts = []
        def answer(prompt):
            prompts.append(prompt)
            return public_key()
        with patch('builtins.input', side_effect=answer), redirect_stdout(io.StringIO()):
            configured = wizard.configure(dict(self.profile), remote_access=True)
        self.assertEqual(configured['ssh_public_key'], public_key())
        self.assertEqual(configured['ssh_source_cidr'], '')
        self.assertEqual(configured['sources_root'], '')
        self.assertTrue(prompts)
        self.assertFalse(any('CIDR' in prompt or 'Windows' in prompt or 'source root' in prompt for prompt in prompts))

    def test_bad_public_input_can_be_skipped_without_echoing_it(self):
        accidental_secret = 'accidental-private-material-not-a-file'
        output = io.StringIO()
        with patch('builtins.input', side_effect=[accidental_secret, '']), redirect_stdout(output):
            configured = wizard.configure(dict(self.profile), remote_access=True)
        self.assertEqual(configured['ssh_public_key'], '')
        self.assertNotIn(accidental_secret, output.getvalue())
        self.assertFalse(self.ctx.root.exists())

    def test_explicit_windows_flag_on_mac_is_refused(self):
        with redirect_stderr(io.StringIO()), self.assertRaises(SystemExit) as error:
            wizard.arguments(['doctor', '--ssh-source-cidr', '192.0.2.1/32'])
        self.assertEqual(error.exception.code, 2)

    def test_existing_flat_checkout_layout_is_accepted(self):
        source = self.base / 'sources'
        for name in ('regen', 'critx-workflow', 'critx-cert'):
            directory = source / name
            directory.mkdir(parents=True)
            (directory / 'Cargo.toml').write_text('[workspace]\n')
            (directory / 'Cargo.lock').write_text('version = 4\n')
        self.ctx.profile['sources_root'] = str(source)
        self.assertEqual(wizard.sources(self.ctx).status, 'ready')
        (source / 'critx-cert/Cargo.lock').unlink()
        self.assertEqual(wizard.sources(self.ctx).status, 'missing')

    def test_default_doctor_never_probes_optional_remote_prerequisites(self):
        def remote_probe(c):
            self.fail('Default local setup contacted an SSH prerequisite')
        backend = SimpleNamespace(
            steps=lambda c: [core.Step('macos-platform', 'Native Mac', '', lambda c: core.Probe('ready', 'Fixture')),
                             core.Step('macos-remote-login', 'Remote Login', '', remote_probe, group='remote')],
            metrics=lambda c: {'fixture': 'Mac report scenario, not a live observation', 'memory_page_bytes': 16384})
        stdout = io.StringIO()
        with patch.object(wizard, 'load_profile', return_value=dict(self.profile)), \
             patch.object(wizard.importlib, 'import_module', return_value=backend), \
             patch.object(tools, 'steps', return_value=[core.Step(name, name, '', lambda c: core.Probe('ready', 'Fixture')) for name in wizard.TOOL_ACTIONS[:-1]]), \
             patch.object(wizard.activation, 'probe', return_value=core.Probe('ready', 'Fixture')), \
             redirect_stdout(stdout), redirect_stderr(io.StringIO()):
            code = wizard.main(['doctor', '--json'])
        report = json.loads(stdout.getvalue())
        self.assertEqual(code, 0)
        self.assertTrue(report['scopes']['local']['ready'])
        self.assertIsNone(report['scopes']['remote']['ready'])
        self.assertIsNone(report['scopes']['sources']['ready'])
        self.assertEqual(report['format'], 'critx.setup-observation/3')
        self.assertFalse(self.ctx.root.exists())

    def test_selected_remote_failure_does_not_relabel_local_readiness(self):
        registry = [core.Step('local', 'Local', '', lambda c: core.Probe('ready', 'Fixture')),
                    core.Step('login', 'Login', '', lambda c: core.Probe('unknown', 'Needs native administrator observation'), group='remote')]
        selected, remote = wizard.select_steps(self.ctx, registry, wizard.arguments(['doctor', '--remote-access']))
        result = wizard.scope_summary([wizard.probe_step(self.ctx, step) for step in selected])
        self.assertTrue(remote)
        self.assertTrue(result['local']['ready'])
        self.assertFalse(result['remote']['ready'])

    def test_batch_approval_does_not_authorize_optional_ssh(self):
        selected = [self.action('uv'), self.action('python', ('uv',)),
                    core.Step('remote-change', 'Remote', 'Separate service approval',
                              lambda c: core.Probe('missing', 'Fixture'),
                              lambda c: c.write_private(c.root / 'ssh-enabled', 'bad'), group='remote')]
        outcomes = []
        answers = iter(['y', 'n'])
        with patch('builtins.input', side_effect=lambda prompt: next(answers)), redirect_stdout(io.StringIO()), redirect_stderr(io.StringIO()):
            wizard.run_actions(self.ctx, selected, SimpleNamespace(mode='wizard', approve=[]), outcomes)
        self.assertTrue((self.ctx.root / 'uv').exists())
        self.assertTrue((self.ctx.root / 'python').exists())
        self.assertFalse((self.ctx.root / 'ssh-enabled').exists())
        self.assertEqual({item['id'] for item in outcomes}, {'uv', 'python'})

    def test_declining_the_bundle_creates_no_setup_root(self):
        outcomes = []
        with patch('builtins.input', return_value=''), redirect_stdout(io.StringIO()):
            wizard.run_actions(self.ctx, [self.action('uv'), self.action('python', ('uv',))],
                               SimpleNamespace(mode='wizard', approve=[]), outcomes)
        self.assertFalse(self.ctx.root.exists())
        self.assertEqual(outcomes, [])

    def test_missing_dependency_is_not_installed_without_approval(self):
        outcomes = []
        with redirect_stderr(io.StringIO()):
            wizard.run_actions(self.ctx, [self.action('uv'), self.action('python', ('uv',))],
                               SimpleNamespace(mode='apply', approve=['python']), outcomes)
        self.assertFalse(self.ctx.root.exists())
        self.assertEqual(outcomes[0]['result'], 'blocked')

    def test_failed_action_stops_the_approved_bundle(self):
        def fail(c):
            raise core.SetupError('Native installer fixture failed')
        first = self.action('uv')
        first.apply = fail
        outcomes = []
        with patch('builtins.input', return_value='y'), redirect_stdout(io.StringIO()), redirect_stderr(io.StringIO()):
            wizard.run_actions(self.ctx, [first, self.action('python', ('uv',))],
                               SimpleNamespace(mode='wizard', approve=[]), outcomes)
        self.assertEqual(outcomes[0]['result'], 'failed')
        self.assertFalse((self.ctx.root / 'python').exists())

    def test_small_byte_measurements_are_not_rounded_to_zero_gib(self):
        self.assertEqual(wizard.format_bytes(16384), '16.00 KiB')
        output = io.StringIO()
        with redirect_stderr(output):
            wizard.show([], {'memory_page_bytes': 16384, 'memory_total_bytes': 16 * 2**30})
        self.assertIn('16.00 KiB', output.getvalue())
        self.assertIn('16.00 GiB', output.getvalue())
        self.assertNotIn('0.00 GiB', output.getvalue())

    def test_mac_target_does_not_probe_windows_from_controller(self):
        def windows_probe(c):
            self.fail('A Mac-only selection probed Windows')
        ctx = SimpleNamespace(system='linux', profile=dict(self.profile))
        registry = [core.Step('windows-ssh', 'Windows', '', windows_probe, group='remote'),
                    core.Step('mac-ssh', 'Mac', '', lambda c: core.Probe('ready', 'Fixture request'), group='remote')]
        with patch.object(wizard, 'system_name', return_value='linux'):
            args = wizard.arguments(['doctor', '--check-remotes', '--remote-target', 'mac'])
        selected, remote = wizard.select_steps(ctx, registry, args)
        rows = [wizard.probe_step(ctx, step) for step in selected]
        self.assertTrue(remote)
        self.assertEqual([row['id'] for row in rows], ['mac-ssh'])

    def test_explicit_apply_completion_is_separate_from_environment_readiness(self):
        backend = SimpleNamespace(
            steps=lambda c: [core.Step('macos-platform', 'Native Mac', '', lambda c: core.Probe('ready', 'Fixture'))],
            metrics=lambda c: {'fixture': 'Isolated action outcome, not native Mac installation'})
        tool_steps = [self.action(name, ('uv',) if name == 'python' else ()) for name in wizard.TOOL_ACTIONS[:-1]]
        stdout = io.StringIO()
        with patch.object(wizard, 'load_profile', return_value=dict(self.profile)), \
             patch.object(wizard.importlib, 'import_module', return_value=backend), \
             patch.object(tools, 'steps', return_value=tool_steps), \
             redirect_stdout(stdout), redirect_stderr(io.StringIO()):
            code = wizard.main(['apply', '--approve', 'uv', '--json'])
        report = json.loads(stdout.getvalue())
        self.assertEqual(code, 0)
        self.assertTrue(report['requested_actions_ready'])
        self.assertFalse(report['setup_ready'])
        self.assertTrue((self.ctx.root / 'uv').exists())
        self.assertFalse((self.ctx.root / 'python').exists())

    def test_historical_reports_are_not_reclassified_into_new_scopes(self):
        with self.assertRaises(core.SetupError):
            wizard.html_report({'format': 'critx.setup-observation/1'})

    def test_declared_source_root_refuses_even_a_bound_existing_launcher(self):
        native = {'Linux': 'linux', 'Darwin': 'macos'}.get(platform.system())
        arch = {'x86_64': 'x86_64', 'arm64': 'aarch64', 'aarch64': 'aarch64'}.get(platform.machine())
        if not native or not arch:
            self.skipTest('Unsupported native launcher fixture')
        source = self.base / 'product-sources'
        root = source / 'tools'
        (root / 'bin').mkdir(parents=True, mode=0o700)
        (root / 'python').mkdir(mode=0o700)
        sentinel = self.base / 'untrusted-launcher-ran'
        uv = root / 'bin/uv'
        python = root / 'python/fixture'
        uv.write_bytes(b'fixture executable, not run')
        python.write_text('#!/bin/sh\nprintf bad > ' + shlex.quote(str(sentinel)) + '\n')
        uv.chmod(0o700)
        python.chmod(0o700)
        target = native + '-' + arch
        archive_hash = next(line.split('\t')[2] for line in (HERE / 'bootstrap-assets.tsv').read_text().splitlines() if line.startswith(target + '\t'))
        record = ['critx.setup-launcher/1', target, hashlib.sha256(uv.read_bytes()).hexdigest(),
                  archive_hash, hashlib.sha256(python.read_bytes()).hexdigest(), 'python/fixture']
        (root / 'launcher.tsv').write_text('\t'.join(record) + '\n')
        alias = self.base / 'product-alias'
        alias.symlink_to(source, target_is_directory=True)
        for declared in (source, alias):
            with self.subTest(source=declared):
                run = subprocess.run(['/bin/bash', str(HERE / 'bootstrap.sh'), '--platform', native,
                                      '--root', str(root), '--sources-root', str(declared), '--bootstrap-python'],
                                     capture_output=True, text=True, timeout=10)
                self.assertEqual(run.returncode, 2)
                self.assertFalse(sentinel.exists())
        profile = core.default_profile(str(source / 'new-tools'))
        profile['sources_root'] = str(alias)
        ctx = core.Context(profile, HERE / 'setup.py')
        with self.assertRaises(core.SetupError):
            wizard.prepare_root(ctx)
        self.assertFalse(ctx.root.exists())


if __name__ == '__main__':
    unittest.main()
