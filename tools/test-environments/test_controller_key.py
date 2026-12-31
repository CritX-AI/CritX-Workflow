"""Controller-key custody and invocation tests; no network or user-home changes."""
import base64
import hashlib
import json
import os
from pathlib import Path
import shutil
import stat
import struct
import sys
import tempfile
import unittest
from unittest.mock import patch

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import controller_key as keys
import environment_core as core


class ControllerKeyTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory(prefix="critx-controller-key-")
        self.addCleanup(self.temporary.cleanup)
        self.base = Path(self.temporary.name).resolve()
        self.number = 0
        self.ctx = self.context()
        blob = struct.pack(">I", 11) + b"ssh-ed25519" + struct.pack(">I", 32) + bytes(range(32))
        self.public = b"ssh-ed25519 " + base64.b64encode(blob) + b" test-controller\n"
        self.private = b"isolated custody fixture, not a usable credential\n"

    def context(self):
        self.number += 1
        ctx = core.Context(core.default_profile(str(self.base / f"root {self.number}")), HERE / "setup.py")
        ctx.env["HOME"] = str(self.base)
        ctx.env["USERPROFILE"] = str(self.base)
        ctx.env.pop("SSH_AUTH_SOCK", None)
        ctx.note = lambda text: None
        return ctx

    def pair(self, ctx):
        directory = ctx.root / "ssh"
        ctx.write_private(directory / keys.PRIVATE_NAME, self.private)
        ctx.write_private(directory / keys.PUBLIC_NAME, self.public)

    def admitted(self, ctx=None):
        ctx = ctx or self.ctx
        ctx.approved = True
        self.pair(ctx)
        binding = {"format": keys.FORMAT, "private_sha256": hashlib.sha256(self.private).hexdigest(),
                   "public_sha256": hashlib.sha256(self.public).hexdigest(),
                   "invocation": "explicit-empty-passphrase"}
        ctx.write_private(ctx.root / "ssh" / keys.BINDING_NAME, json.dumps(binding))
        ctx.approved = False
        return ctx


    def test_absent_identity_is_read_only(self):
        self.assertIsNone(keys.identity(self.ctx))
        self.assertFalse(self.ctx.root.exists())
        self.assertEqual(self.ctx.commands, [])

    def test_unapproved_generation_never_starts(self):
        self.ctx.key_no_passphrase = True
        with patch.object(self.ctx, "change") as change, patch.object(self.ctx, "interact") as interact:
            with self.assertRaisesRegex(core.SetupError, "approval"):
                keys.generate(self.ctx)
        change.assert_not_called()
        interact.assert_not_called()
        self.assertFalse(self.ctx.root.exists())

    def test_noninteractive_default_refuses_before_creating_files(self):
        self.ctx.approved = True
        with patch.object(keys.sys.stdin, "isatty", return_value=False), patch.object(self.ctx, "change") as change, patch.object(self.ctx, "interact") as interact:
            with self.assertRaisesRegex(core.SetupError, "--key-no-passphrase"):
                keys.generate(self.ctx)
        self.assertFalse(self.ctx.root.exists())
        change.assert_not_called()
        interact.assert_not_called()

    def test_terminal_stdout_is_also_required(self):
        self.ctx.approved = True
        with patch.object(keys.sys.stdin, "isatty", return_value=True), patch.object(keys.sys.stdout, "isatty", return_value=False):
            with self.assertRaisesRegex(core.SetupError, "interactive terminal"):
                keys.generate(self.ctx)
        self.assertFalse(self.ctx.root.exists())

    def test_native_prompt_path_never_supplies_a_passphrase(self):
        self.ctx.approved = True
        with patch.object(keys.sys.stdin, "isatty", return_value=True), patch.object(keys.sys.stdout, "isatty", return_value=True), patch.object(self.ctx, "which", return_value="/native/ssh-keygen"), patch.object(self.ctx, "interact", side_effect=lambda *a, **k: self.pair(self.ctx)) as interact, patch.object(self.ctx, "change") as change:
            keys.generate(self.ctx)
        command = interact.call_args.args[0]
        self.assertNotIn("-N", command)
        self.assertNotIn("-P", command)
        self.assertEqual(command[:3], ["/native/ssh-keygen", "-t", "ed25519"])
        change.assert_not_called()
        self.assertEqual(keys.probe(self.ctx).metrics["invocation"], "native-passphrase-prompt")

    def test_explicit_empty_passphrase_uses_bounded_change(self):
        self.ctx.approved = True
        self.ctx.key_no_passphrase = True
        with patch.object(keys.sys.stdin, "isatty", return_value=False), patch.object(self.ctx, "which", return_value="/native/ssh-keygen"), patch.object(self.ctx, "change", side_effect=lambda *a, **k: self.pair(self.ctx)) as change, patch.object(self.ctx, "interact") as interact:
            keys.generate(self.ctx)
        self.assertEqual(change.call_args.args[0][-2:], ["-N", ""])
        interact.assert_not_called()
        self.assertEqual(keys.identity(self.ctx), self.ctx.root / "ssh" / keys.PRIVATE_NAME)

    def test_missing_native_tool_does_not_create_state(self):
        self.ctx.approved = True
        self.ctx.key_no_passphrase = True
        with patch.object(self.ctx, "which", return_value=None):
            self.assertEqual(keys.probe(self.ctx).status, "blocked")
            with self.assertRaisesRegex(core.SetupError, "native OpenSSH"):
                keys.generate(self.ctx)
        self.assertFalse(self.ctx.root.exists())

    def test_existing_generated_key_is_not_overwritten(self):
        self.admitted()
        self.ctx.approved = True
        before = (self.ctx.root / "ssh" / keys.PRIVATE_NAME).read_bytes()
        with patch.object(self.ctx, "change") as change, patch.object(self.ctx, "interact") as interact:
            with self.assertRaisesRegex(core.SetupError, "already exists"):
                keys.generate(self.ctx)
        self.assertEqual((self.ctx.root / "ssh" / keys.PRIVATE_NAME).read_bytes(), before)
        change.assert_not_called()
        interact.assert_not_called()

    def test_existing_or_partial_keys_are_not_adopted(self):
        for names in ((), (keys.PRIVATE_NAME,), (keys.PUBLIC_NAME,), (keys.BINDING_NAME,), (keys.PRIVATE_NAME, keys.PUBLIC_NAME), ("unrelated",)):
            with self.subTest(names=names):
                ctx = self.context()
                ctx.approved = True
                core.private_directory(ctx.root / "ssh")
                for name in names:
                    ctx.write_private(ctx.root / "ssh" / name, "retained")
                with self.assertRaisesRegex(core.SetupError, "Partial or unrecognized"):
                    keys.identity(ctx)
                with self.assertRaises(core.SetupError):
                    keys.generate(ctx)
                self.assertEqual({p.name for p in (ctx.root / "ssh").iterdir()}, set(names))

    def test_native_failure_retains_partial_outputs_and_refuses_retry(self):
        self.ctx.approved = True
        self.ctx.key_no_passphrase = True
        def fail(*args, **kwargs):
            self.ctx.write_private(self.ctx.root / "ssh" / keys.PRIVATE_NAME, self.private)
            raise core.SetupError("native failed")
        with patch.object(self.ctx, "which", return_value="/native/ssh-keygen"), patch.object(self.ctx, "change", side_effect=fail) as change:
            with self.assertRaisesRegex(core.SetupError, "native failed"):
                keys.generate(self.ctx)
            with self.assertRaisesRegex(core.SetupError, "Partial or unrecognized"):
                keys.generate(self.ctx)
        self.assertEqual(change.call_count, 1)
        self.assertEqual((self.ctx.root / "ssh" / keys.PRIVATE_NAME).read_bytes(), self.private)
        self.assertFalse((self.ctx.root / "ssh" / keys.BINDING_NAME).exists())

    def test_changed_key_or_binding_is_refused(self):
        for name, replacement in ((keys.PRIVATE_NAME, b"changed private"), (keys.PUBLIC_NAME, self.public + b"\n"), (keys.BINDING_NAME, b'{"format":"foreign"}')):
            with self.subTest(name=name):
                ctx = self.admitted(self.context())
                (ctx.root / "ssh" / name).write_bytes(replacement)
                with self.assertRaises(core.SetupError):
                    keys.identity(ctx)

    def test_public_key_must_be_one_ed25519_line(self):
        for raw in (b"\n" + self.public, self.public + b"\n", b"command=restricted " + self.public,
                    self.public.replace(b"ssh-ed25519", b"ssh-rsa", 1), b"\v" + self.public):
            with self.subTest(raw=raw):
                with self.assertRaises(core.SetupError):
                    keys._public(raw)

    def test_malformed_public_key_is_refused_even_with_matching_hash(self):
        ctx = self.admitted()
        path = ctx.root / "ssh" / keys.PUBLIC_NAME
        bad = b"ssh-ed25519 " + base64.b64encode(b"not an SSH key") + b"\n"
        path.write_bytes(bad)
        binding_path = ctx.root / "ssh" / keys.BINDING_NAME
        binding = json.loads(binding_path.read_text())
        binding["public_sha256"] = hashlib.sha256(bad).hexdigest()
        binding_path.write_text(json.dumps(binding))
        with self.assertRaises(core.SetupError):
            keys.identity(ctx)

    @unittest.skipIf(os.name == "nt", "POSIX mode and owner fixture")
    def test_unsafe_permissions_and_owner_are_refused(self):
        for name, mode in (("", 0o755), (keys.PRIVATE_NAME, 0o644), (keys.PUBLIC_NAME, 0o666), (keys.BINDING_NAME, 0o644)):
            with self.subTest(name=name):
                ctx = self.admitted(self.context())
                (ctx.root / "ssh" / name).chmod(mode)
                with self.assertRaises(core.SetupError):
                    keys.identity(ctx)
        self.admitted()
        with patch.object(keys.os, "getuid", return_value=os.getuid() + 1):
            with self.assertRaises(core.SetupError):
                keys.identity(self.ctx)

    @unittest.skipIf(os.name == "nt", "POSIX link and special-file fixture")
    def test_linked_and_nonregular_files_are_refused(self):
        for kind in ("symlink", "hardlink", "directory", "fifo"):
            with self.subTest(kind=kind):
                ctx = self.admitted(self.context())
                target = self.base / ("personal-" + kind)
                target.write_bytes(b"untouched personal fixture")
                target.chmod(0o600)
                path = ctx.root / "ssh" / keys.PRIVATE_NAME
                path.unlink()
                if kind == "symlink":
                    path.symlink_to(target)
                elif kind == "hardlink":
                    os.link(target, path)
                elif kind == "directory":
                    path.mkdir(mode=0o700)
                else:
                    os.mkfifo(path, mode=0o600)
                with self.assertRaises(core.SetupError):
                    keys.identity(ctx)
                self.assertEqual(target.read_bytes(), b"untouched personal fixture")

    def test_probe_reports_public_only_handoff_and_no_auth_claim(self):
        self.admitted()
        result = keys.probe(self.ctx)
        self.assertEqual(result.status, "ready")
        self.assertTrue(result.metrics["fingerprint"].startswith("SHA256:"))
        self.assertEqual(result.metrics["authentication"], "not_checked")
        self.assertIn(str(self.ctx.root / "ssh" / keys.PUBLIC_NAME), result.metrics["public_transfer"])
        self.assertEqual(result.metrics["ssh_add"], ["ssh-add", str(keys.identity(self.ctx))])
        self.assertIn("IdentitiesOnly=yes", result.metrics["use_identity"])
        self.assertNotIn(self.private.decode().strip(), json.dumps(result.metrics))
        self.assertNotIn("private_sha256", result.metrics)

    @unittest.skipUnless(shutil.which("ssh-keygen"), "native ssh-keygen unavailable")
    def test_real_explicit_empty_passphrase_generation(self):
        self.ctx.approved = True
        self.ctx.key_no_passphrase = True
        with patch.object(keys.sys.stdin, "isatty", return_value=False):
            keys.generate(self.ctx)
        path = keys.identity(self.ctx)
        self.assertEqual(path, self.ctx.root / "ssh" / keys.PRIVATE_NAME)
        if os.name != "nt":
            self.assertEqual(stat.S_IMODE(path.stat().st_mode), 0o600)
            self.assertEqual(stat.S_IMODE(path.parent.stat().st_mode), 0o700)
        self.assertEqual({p.name for p in path.parent.iterdir()}, keys.NAMES)
        self.assertEqual(keys.probe(self.ctx).metrics["invocation"], "explicit-empty-passphrase")
        self.assertFalse((self.base / ".ssh").exists())
        self.assertNotIn("argv", self.ctx.commands[0])
        self.assertNotIn("stdout", self.ctx.commands[0])
        self.assertNotIn("stderr", self.ctx.commands[0])


if __name__ == "__main__":
    unittest.main()
