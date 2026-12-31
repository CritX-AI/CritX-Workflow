"""Execute applicable documentation guards; stdout is the population report."""
import contextlib
import json
import sys
import unittest

MODULES = ("test_check_guide_pages", "test_documentation_cache", "test_documentation",
           "test_documentation_map", "test_documentation_notices")
LINUX_CASE = "test_documentation.DocumentationBoundary.test_exact_case_output_requires_explicit_scope_and_preserves_both_targets"


def cases(suite):
    for test in suite:
        if isinstance(test, unittest.TestSuite):
            yield from cases(test)
        else:
            yield test


def main(platform):
    omitted = [m for m in MODULES if platform == "win32" and m == "test_documentation_cache"]
    with contextlib.redirect_stdout(sys.stderr):
        loaded = unittest.defaultTestLoader.loadTestsFromNames([m for m in MODULES if m not in omitted])
        selected = unittest.TestSuite()
        members = []
        for test in cases(loaded):
            if test.id() == LINUX_CASE and platform != "linux":
                omitted.append(test.id())
            else:
                members.append(test.id())
                selected.addTest(test)
        result = unittest.TextTestRunner(verbosity=2).run(selected)
    complete = bool(result.testsRun and result.wasSuccessful() and not result.skipped)
    print(json.dumps(dict(tests=result.testsRun, members=members, cfg_absent=omitted,
                          failures=len(result.failures), errors=len(result.errors),
                          skipped=[(t.id(), why) for t, why in result.skipped], complete=complete)))
    return 0 if complete else 1


if __name__ == "__main__":
    sys.path.insert(0, ".")
    sys.exit(main(sys.platform))
