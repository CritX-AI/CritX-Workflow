"""Exercise platform applicability independently of the machine executing the suite."""
import contextlib
import importlib.util
import io
import json
from pathlib import Path
import unittest
from unittest.mock import patch

spec = importlib.util.spec_from_file_location("guards", Path(__file__).resolve().parents[1] / "catalog/tools/python-guards.py")
guards = importlib.util.module_from_spec(spec)
# build.rs embeds every entry in catalog/tools as a file.
with patch("sys.dont_write_bytecode", True):
    spec.loader.exec_module(guards)


class Population(unittest.TestCase):
    def test_platform_omissions_are_not_passes(self):
        class Case(unittest.TestCase):
            def __init__(self, name):
                super().__init__()
                self.name = name

            def id(self):
                return self.name

            def runTest(self):
                pass

        for platform in ("win32", "darwin", "linux"):
            with patch.object(unittest.defaultTestLoader, "loadTestsFromNames", return_value=unittest.TestSuite([Case("always"), Case(guards.LINUX_CASE)])) as load:
                out = io.StringIO()
                with contextlib.redirect_stdout(out), contextlib.redirect_stderr(io.StringIO()):
                    self.assertEqual(guards.main(platform), 0)
                report = json.loads(out.getvalue())
                self.assertEqual(report["tests"], 2 if platform == "linux" else 1)
                modules = ["test_check_guide_pages", "test_documentation", "test_documentation_map",
                           "test_documentation_notices"]
                omitted = [] if platform == "linux" else [guards.LINUX_CASE]
                if platform == "win32":
                    omitted.insert(0, "test_documentation_cache")
                else:
                    modules.insert(1, "test_documentation_cache")
                load.assert_called_once_with(modules)
                self.assertEqual(report["cfg_absent"], omitted)


if __name__ == "__main__":
    unittest.main()
