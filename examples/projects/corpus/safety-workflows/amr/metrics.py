"""Recompute intentionally synthetic public process metrics from retained events."""
import json
import sys
from pathlib import Path

ROOT = Path(__file__).parent


def calculate(data=None):
    if data is None:
        data = json.loads((ROOT / "public_events.json").read_text())
    events = data["events"]
    if any(e["kind"] == "correction" for e in events):
        raise ValueError("correction supersession is a production requirement, not implemented in this demo")
    def ratio(kind, field):
        selected = [e for e in events if e["kind"] == kind]
        return {"numerator": sum(e[field] is True for e in selected),
                "denominator": len(selected), "unit": "items"}
    exposure = [e["hours"] for e in events if e["kind"] == "exposure"]
    hours = sum(exposure) if exposure else None
    exposure_status = "observed" if exposure else "unknown"
    return {
        "synthetic": True,
        "period": data["period"],
        "scope": "Illustrative lifecycle events, not results from this code's host tests or a deployed fleet",
        "metrics": {
            "requirements_with_linked_evidence": ratio("requirement", "linked"),
            "requirements_with_passing_verification": ratio("requirement", "passed"),
            "changes_independently_reviewed": ratio("change", "reviewed"),
            "releases_authorized": ratio("release", "authorized"),
            "maintenance_completed_when_due": ratio("maintenance", "completed"),
            "retirements_with_revocation": ratio("retirement", "revoked"),
            "protective_stops_per_operating_hour": {
                "numerator": sum(e["count"] for e in events if e["kind"] == "protective_stop"),
                "denominator": hours, "unit": "stops/hour", "exposure_status": exposure_status},
            "injuries_per_operating_hour": {
                "numerator": sum(e["count"] for e in events if e["kind"] == "injury"),
                "denominator": hours, "unit": "injuries/hour", "exposure_status": exposure_status},
            "open_critical_findings": {
                "numerator": sum(e["open"] is True for e in events if e["kind"] == "critical_finding"),
                "denominator": sum(e["kind"] == "critical_finding" for e in events),
                "unit": "findings"}
        },
        "accountability": {"owner": "Synthetic AMR safety lead role", "cadence": "monthly",
                           "corrections": "Production requirement: append superseding correction and retain prior digest. Demo rejects correction events because supersession is not implemented.",
                           "publication_rule": "No personnel identity, exploit recipe, live route or raw camera data",
                           "limitations": "Missing exposure is reported unknown; zero injuries does not prove safety"}
    }


if __name__ == "__main__":
    calculated = calculate()
    if "--verify" in sys.argv:
        recorded = json.loads((ROOT / "public_metrics.json").read_text())
        if calculated != recorded:
            raise SystemExit("FAIL test_public_metrics_reproducible")
        print("PASS test_public_metrics_reproducible")
    else:
        print(json.dumps(calculated, indent=2))
