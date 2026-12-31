import unittest
from metrics import calculate


class MetricsTests(unittest.TestCase):
    def test_public_metrics_missing_exposure_unknown(self):
        value = calculate({"period":"2026-10", "events":[]})
        rate = value["metrics"]["injuries_per_operating_hour"]
        self.assertIsNone(rate["denominator"])
        self.assertEqual(rate["exposure_status"], "unknown")

    def test_public_metrics_reject_unimplemented_correction(self):
        with self.assertRaises(ValueError):
            calculate({"period":"2026-10", "events":[{"kind":"correction"}]})
