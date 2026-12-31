# SPDX-License-Identifier: SUL-1.0
import runpy
import sys
import tempfile
import unittest
from pathlib import Path


first_use = runpy.run_path(str(Path(__file__).with_name("first-use.py")))
extended = first_use["windows_extended_path"]
scratch_directory = first_use["scratch_directory"]


class FirstUseCleanup(unittest.TestCase):
    def test_windows_drive_and_unc_cleanup_paths(self):
        for path, want in [
            (r"C:/trial/../first use", r"\\?\C:\first use"),
            (r"\\server\share\first use", r"\\?\UNC\server\share\first use"),
            (r"\\?\C:\first use", r"\\?\C:\first use"),
        ]:
            with self.subTest(path=path):
                self.assertEqual(extended(path), want)

    @unittest.skipUnless(sys.platform == "win32", "requires Windows path handling")
    def test_cleanup_removes_evidence_beyond_max_path(self):
        with tempfile.TemporaryDirectory() as root:
            local = Path(root)
            with scratch_directory(local) as scratch:
                self.assertEqual(scratch.parent, local)
                report = Path(extended(scratch)) / ("a" * 180) / ("b" * 64 + ".json")
                report.parent.mkdir()
                report.write_bytes(b"{}")
            self.assertFalse(scratch.exists())


if __name__ == "__main__":
    unittest.main()
