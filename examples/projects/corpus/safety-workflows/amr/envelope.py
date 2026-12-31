"""Host reference model of an AMR operating-envelope and lifecycle gate.

Not a safety controller. Authenticated release metadata and observations are
assumed inputs. All distances/speeds are integer mm and mm/s, times are ms.
"""
from dataclasses import dataclass


def ceil_div(n: int, d: int) -> int:
    return (n + d - 1) // d


def clearance_mm(speed_mm_s: int) -> int:
    """Synthetic conservative approach model, not a normative formula.

    Reaction=150 ms; minimum braking=1000 mm/s²; person approach=1600 mm/s;
    uncertainty=300 mm. Independent safe-speed monitoring must bound speed.
    """
    if type(speed_mm_s) is not int or not 0 <= speed_mm_s <= 1000:
        raise ValueError("speed outside validated envelope")
    robot_reaction = ceil_div(speed_mm_s * 150, 1000)
    robot_braking = ceil_div(speed_mm_s * speed_mm_s, 2000)
    person_approach = ceil_div(1600 * (150 + speed_mm_s), 1000)
    return robot_reaction + robot_braking + person_approach + 300


@dataclass(frozen=True)
class Inputs:
    requested_speed: int = 1000
    measured_speed: int = 0
    clearance: int = 3000
    scanner_age_ms: int = 0
    payload_kg: int = 100
    cycle_ms: int = 20
    bumper_clear: bool = True
    floor_qualified: bool = True
    localization_valid: bool = True
    battery_healthy: bool = True
    release_approved: bool = True
    config_compatible: bool = True
    maintenance_current: bool = True
    station_clear: bool = True


@dataclass(frozen=True)
class Decision:
    allowed: bool
    reason: str
    required_clearance_mm: int


def validate(i: Inputs) -> str:
    integer_fields = ("requested_speed", "measured_speed", "clearance",
                      "scanner_age_ms", "payload_kg", "cycle_ms")
    boolean_fields = ("bumper_clear", "floor_qualified", "localization_valid",
                      "battery_healthy", "release_approved", "config_compatible",
                      "maintenance_current", "station_clear")
    if not isinstance(i, Inputs):
        return "invalid_input"
    if any(type(getattr(i, k)) is not int for k in integer_fields):
        return "invalid_input"
    if any(type(getattr(i, k)) is not bool for k in boolean_fields):
        return "invalid_input"
    if not (0 <= i.requested_speed <= 1000 and 0 <= i.measured_speed <= 1000):
        return "speed_limit"
    if not (0 <= i.clearance <= 30000 and 0 <= i.scanner_age_ms <= 100):
        return "scanner_invalid_or_stale"
    if not 0 <= i.payload_kg <= 150:
        return "payload_limit"
    if not 0 <= i.cycle_ms <= 20:
        return "deadline_missed"
    for name in boolean_fields:
        if not getattr(i, name):
            return name
    if i.clearance < clearance_mm(max(i.requested_speed, i.measured_speed)):
        return "protective_field"
    return "clear"


class EnvelopeGate:
    def __init__(self) -> None:
        self.locked = True
        self.retired = False

    def acknowledge_reset(self, i: Inputs, manual_ack: bool) -> bool:
        """Reset only at standstill, with explicit acknowledgement and safe inputs."""
        if self.retired or manual_ack is not True or validate(i) != "clear":
            return False
        if i.measured_speed != 0:
            return False
        self.locked = False
        return True

    def retire(self) -> None:
        self.retired = True
        self.locked = True

    def evaluate(self, i: Inputs) -> Decision:
        if self.retired:
            return Decision(False, "retired", 0)
        problem = validate(i)
        if problem != "clear":
            self.locked = True
            return Decision(False, problem, 0)
        required = clearance_mm(max(i.requested_speed, i.measured_speed))
        if self.locked:
            return Decision(False, "manual_reset_required", required)
        return Decision(True, "permit", required)
