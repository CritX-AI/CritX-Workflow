import unittest
from dataclasses import replace
from envelope import EnvelopeGate, Inputs, clearance_mm


class EnvelopeTests(unittest.TestCase):
    def setUp(self):
        self.i = Inputs()
        self.g = EnvelopeGate()

    def arm(self):
        self.assertTrue(self.g.acknowledge_reset(self.i, True))

    def test_boot_inhibits_motion(self):
        self.assertFalse(self.g.evaluate(self.i).allowed)

    def test_manual_reset_at_standstill(self):
        self.assertFalse(self.g.acknowledge_reset(self.i, False))
        self.assertFalse(self.g.acknowledge_reset(replace(self.i, measured_speed=1), True))
        self.arm()
        self.assertTrue(self.g.evaluate(self.i).allowed)

    def test_calculated_distance(self):
        self.assertEqual(clearance_mm(1000), 2790)
        self.assertEqual(clearance_mm(300), 1110)
        self.assertEqual(clearance_mm(0), 540)

    def test_distance_boundary(self):
        self.arm()
        self.assertTrue(self.g.evaluate(replace(self.i, clearance=2790)).allowed)
        self.assertFalse(self.g.evaluate(replace(self.i, clearance=2789)).allowed)

    def test_no_automatic_restart(self):
        self.arm()
        self.g.evaluate(replace(self.i, bumper_clear=False))
        self.assertEqual(self.g.evaluate(self.i).reason, "manual_reset_required")

    def test_stale_scanner_boundary(self):
        self.arm()
        self.assertTrue(self.g.evaluate(replace(self.i, scanner_age_ms=100)).allowed)
        self.assertFalse(self.g.evaluate(replace(self.i, scanner_age_ms=101)).allowed)

    def test_actual_speed_dominates_command(self):
        self.arm()
        self.assertFalse(self.g.evaluate(replace(self.i, requested_speed=300,
                                                 measured_speed=1000, clearance=1200)).allowed)

    def test_speed_and_payload_boundary(self):
        self.arm()
        self.assertTrue(self.g.evaluate(replace(self.i, payload_kg=150)).allowed)
        for changes in ({"payload_kg":151},{"payload_kg":-1},
                        {"requested_speed":1001},{"measured_speed":1001},
                        {"requested_speed":-1}):
            with self.subTest(changes=changes):
                self.assertFalse(self.g.evaluate(replace(self.i, **changes)).allowed)

    def test_deadline_miss(self):
        self.arm()
        self.assertEqual(self.g.evaluate(replace(self.i, cycle_ms=21)).reason, "deadline_missed")

    def test_release_compatibility_and_maintenance(self):
        for field in ("release_approved", "config_compatible", "maintenance_current"):
            with self.subTest(field=field):
                self.g = EnvelopeGate()
                self.arm()
                self.assertFalse(self.g.evaluate(replace(self.i, **{field:False})).allowed)
                self.assertFalse(self.g.acknowledge_reset(replace(self.i, **{field:False}), True))

    def test_environment_interlocks(self):
        for field in ("floor_qualified", "localization_valid", "battery_healthy",
                      "station_clear", "bumper_clear"):
            with self.subTest(field=field):
                self.g = EnvelopeGate()
                self.arm()
                self.assertFalse(self.g.evaluate(replace(self.i, **{field:False})).allowed)

    def test_retirement_irreversible(self):
        self.arm()
        self.g.retire()
        self.assertFalse(self.g.acknowledge_reset(self.i, True))
        self.assertEqual(self.g.evaluate(self.i).reason, "retired")

    def test_malformed_fail_closed(self):
        for malformed in (None, replace(self.i, requested_speed=True),
                          replace(self.i, clearance=float("nan")),
                          replace(self.i, release_approved="yes")):
            with self.subTest(malformed=malformed):
                self.arm()
                self.assertFalse(self.g.evaluate(malformed).allowed)

    def test_monotonic_clearance(self):
        previous = clearance_mm(0)
        for speed in range(1,1001):
            current = clearance_mm(speed)
            self.assertGreaterEqual(current, previous)
            previous = current

    def test_out_of_domain_formula_rejected(self):
        for invalid in (-1, 1001, True, 1.5):
            with self.subTest(invalid=invalid), self.assertRaises(ValueError):
                clearance_mm(invalid)


if __name__ == "__main__":
    unittest.main(verbosity=2)
