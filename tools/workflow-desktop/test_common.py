import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

from common import (DesktopError, FORMAT, binding, load_config,
                    private_file, run, save_json, strict_json, verify_binding)


class CustodyTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(dir=Path(__file__).resolve().parent)
        self.root = Path(self.temp.name)
        self.root.chmod(0o700)

    def tearDown(self):
        self.temp.cleanup()

    def file(self, name, raw=b"bounded input\n"):
        path = self.root / name
        path.parent.mkdir(parents=True, exist_ok=True, mode=0o700)
        path.write_bytes(raw)
        path.chmod(0o600)
        return path

    def test_duplicate_member_and_nonfinite_refuse_before_selection(self):
        for raw in ('{"release":null,"release":{}}', '{"value":NaN}', b'\xff'):
            with self.assertRaises(DesktopError):
                strict_json(raw)

    def test_private_inputs_refuse_public_permissions_links_and_traversal(self):
        original = self.file("private.json")
        original.chmod(0o644)
        with self.assertRaises(DesktopError):
            private_file(original)
        original.chmod(0o600)
        alias = self.root / "alias"
        alias.symlink_to(original)
        with self.assertRaises(DesktopError):
            private_file(alias)
        os.link(original, self.root / "hardlink")
        with self.assertRaises(DesktopError):
            private_file(original)
        with self.assertRaises(DesktopError):
            private_file(str(self.root) + "/child/../private.json")

    def test_changed_selected_bytes_cannot_launch_under_prior_identity(self):
        path = self.file("tool", b"original")
        selected = binding(path)
        path.write_bytes(b"replaced")
        with self.assertRaises(DesktopError):
            verify_binding(selected)

    def test_create_only_configuration_preserves_original(self):
        path = self.root / "decision.json"
        save_json(path, {"original_request": "one"})
        with self.assertRaises(FileExistsError):
            save_json(path, {"original_request": "two"})
        self.assertEqual(json.loads(path.read_bytes()), {"original_request": "one"})
        self.assertEqual(path.stat().st_mode & 0o777, 0o600)


class LaunchBoundaryTests(unittest.TestCase):
    def test_child_failure_is_not_success_or_retry(self):
        result = run([sys.executable, "-c", "import sys; print('bounded'); sys.exit(7)"])
        self.assertEqual((result.returncode, result.stdout), (7, b"bounded\n"))

    def test_output_limit_and_timeout_stop_owned_process(self):
        with self.assertRaises(DesktopError):
            run([sys.executable, "-c", "import sys; sys.stdout.buffer.write(b'x' * (1048576 + 1))"])
        with self.assertRaises((DesktopError, subprocess.TimeoutExpired)):
            run([sys.executable, "-c", "import time; time.sleep(60)"], timeout=0.1)


if __name__ == "__main__":
    unittest.main()
