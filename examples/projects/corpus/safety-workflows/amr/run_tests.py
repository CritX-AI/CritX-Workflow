import sys
import unittest
import test_envelope
import test_metrics


class NamedResult(unittest.TextTestResult):
    def addSuccess(self, test):
        super().addSuccess(test)
        print("PASS " + test._testMethodName, flush=True)


result = unittest.TextTestRunner(stream=sys.stdout, verbosity=2, resultclass=NamedResult).run(
    unittest.TestSuite([unittest.defaultTestLoader.loadTestsFromModule(test_envelope),
                        unittest.defaultTestLoader.loadTestsFromModule(test_metrics)]))
sys.exit(0 if result.wasSuccessful() else 1)
