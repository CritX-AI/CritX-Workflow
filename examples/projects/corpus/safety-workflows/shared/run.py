#!/usr/bin/env python3
"""Execute host examples and transform observations into a traceable evidence pack."""
from __future__ import annotations

import argparse
import copy
import datetime as dt
import json
import platform
import re
import shutil
import subprocess
import sys
from pathlib import Path

from engine import (affected_nodes, changed_files, file_digest, fingerprints, release_gate,
                    stale_nodes, validate_graph)

ROOT = Path(__file__).resolve().parents[1]
PROJECTS = {"satellite": "space", "automotive": "automotive", "medical": "medical", "amr": "industrial_robot"}
SOURCE_SUFFIXES = {".c", ".h", ".rs", ".toml", ".lock", ".json", ".csv", ".py", ".sh", ".md", ".yaml", ".yml"}
EXCLUDED_DIRS = {"build", "_build", ".build", "target", "__pycache__", "evidence", "results", "outputs", ".git"}


def source_manifest(folder: Path) -> dict[str, str]:
    return {str(path.relative_to(ROOT)): file_digest(path)
            for path in sorted(folder.rglob("*"))
            if path.is_file() and path.suffix in SOURCE_SUFFIXES
            and not EXCLUDED_DIRS.intersection(path.relative_to(folder).parts)}


def build_manifest(folder: Path) -> dict[str, str]:
    return {str(path.relative_to(ROOT)): file_digest(path)
            for directory in (folder / "build", folder / "target") if directory.exists()
            for path in sorted(directory.rglob("*"))
            if path.is_file() and path.suffix not in {".log", ".txt"}}


def load_requirements(path: Path) -> tuple[list[dict], list[str]]:
    try:
        items = json.loads(path.read_text())
    except (OSError, ValueError) as error:
        return [], [f"cannot read requirements: {error}"]
    if not isinstance(items, list):
        return [], ["requirements root must be an array"]
    errors, ids = [], set()
    for item in items:
        if not isinstance(item, dict):
            errors.append("requirement must be an object")
            continue
        for key in ("id", "text", "verification", "scope", "status"):
            if not item.get(key):
                errors.append(f"requirement {item.get('id', '?')} missing {key}")
        rid = item.get("id")
        if not isinstance(rid, str):
            errors.append("requirement id must be a string")
        elif rid in ids:
            errors.append(f"duplicate requirement id {rid}")
        else:
            ids.add(rid)
        verification = item.get("verification")
        if not isinstance(verification, (str, list)) or (isinstance(verification, list) and
                any(not isinstance(test, str) for test in verification)):
            errors.append(f"{rid}: verification must be a test name or array of names")
    return [item for item in items if isinstance(item, dict)], errors


def version(command: str) -> dict:
    executable = shutil.which(command)
    if not executable:
        return {"available": False}
    result = subprocess.run([executable, "--version"], capture_output=True, text=True, timeout=10, check=False)
    return {"available": True, "path": executable, "version": (result.stdout or result.stderr).splitlines()[0]}


def run_project(project: str, output: Path) -> dict:
    folder = ROOT / project
    manifest = source_manifest(folder)
    requirements, schema_errors = load_requirements(folder / "requirements.json")
    start = dt.datetime.now(dt.timezone.utc).isoformat()
    try:
        process = subprocess.run(["bash", "run.sh"], cwd=folder, capture_output=True,
                                 text=True, timeout=180, check=False)
        returncode, stdout, stderr = process.returncode, process.stdout, process.stderr
    except (OSError, subprocess.TimeoutExpired) as error:
        returncode, stdout, stderr = 125, "", str(error)
    status = "passed" if returncode == 0 else "unavailable" if returncode == 77 else "failed"
    after = source_manifest(folder)
    changed = changed_files(manifest, after)
    if changed or schema_errors:
        status = "failed"
    passed_tests = sorted(set(re.findall(r"^PASS\s+([A-Za-z0-9_.:-]+)\s*$", stdout, flags=re.MULTILINE)))
    if status == "passed" and not passed_tests:
        schema_errors.append("successful process emitted no named PASS observations")
        status = "failed"
    observations = []
    for requirement in requirements:
        tests = requirement.get("verification", [])
        tests = [tests] if isinstance(tests, str) else tests
        if not isinstance(tests, list):
            tests = []
        missing = [name for name in tests if name not in passed_tests]
        observed = bool(tests) and not missing and status in ("passed", "unavailable")
        observations.append({"requirement_id": requirement.get("id"), "text": requirement.get("text"),
                             "domain": PROJECTS[project], "scope": requirement.get("scope"),
                             "declared_status": requirement.get("status"), "tests": tests,
                             "observation": "HOST_TEST_OBSERVED" if observed else "NOT_EVIDENCED",
                             "missing_tests": missing,
                             "assessment": "Independent adequacy assessment and target closure are not established."})
    (output / f"{project}.stdout.txt").write_text(stdout)
    (output / f"{project}.stderr.txt").write_text(stderr)
    return {"project": project, "domain": PROJECTS[project], "command": ["bash", "run.sh"],
            "working_directory": project, "started_utc": start,
            "completed_utc": dt.datetime.now(dt.timezone.utc).isoformat(), "exit_code": returncode,
            "status": status, "source_hashes": manifest, "source_changed_during_run": changed,
            "host_build_artifact_hashes": build_manifest(folder),
            "schema_errors": schema_errors, "passed_tests": passed_tests,
            "stdout": {"file": f"{project}.stdout.txt", "sha256": file_digest(output / f"{project}.stdout.txt")},
            "stderr": {"file": f"{project}.stderr.txt", "sha256": file_digest(output / f"{project}.stderr.txt")},
            "requirements": observations}


def markdown(report: dict) -> str:
    lines = ["# Host evidence and outstanding assurance", "", "Synthetic demonstration. Host observations are not certification, target timing evidence, or deployment authorization.", "",
             "| Component | Run status | Named host tests | Requirement links observed |", "|---|---|---:|---:|"]
    for run in report["runs"]:
        observed = sum(req["observation"] == "HOST_TEST_OBSERVED" for req in run["requirements"])
        lines.append(f"| {run['project']} | {run['status']} (exit {run['exit_code']}) | {len(run['passed_tests'])} | {observed}/{len(run['requirements'])} |")
    lines += ["", "## Requirement trace", "", "A link records a named host test observation only. It does not judge whether the requirement or test is sufficient.", "",
              "| Domain | Requirement | Test names | Observation |", "|---|---|---|---|"]
    for run in report["runs"]:
        for requirement in run["requirements"]:
            tests = ", ".join(requirement["tests"]).replace("|", "\\|")
            lines.append(f"| {run['domain']} | {requirement['requirement_id']} | {tests} | {requirement['observation']} |")
    lines += ["", "## Release decision", "", "**BLOCKED**", ""]
    lines += ["- " + reason for reason in report["release_gate"]["reasons"]]
    lines += ["", "## Change impact example", "", "Changing the synthetic freshness threshold invalidates: " + ", ".join(report["change_impact_demo"]["stale_nodes"]) + ".",
              "The unchanged hazard and requirement remain unchanged; the architecture implementation, test and result must be reviewed or regenerated.", "",
              "The JSON manifest includes content hashes and the tool environment. Hashes alone do not prove authorship, independent review, clock trust, append-only retention, or authenticity."]
    return "\n".join(lines) + "\n"


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path, default=ROOT / "evidence")
    args = parser.parse_args()
    output = args.output.resolve()
    output.mkdir(parents=True, exist_ok=True)
    self_check = subprocess.run(["bash", "shared/run_tests.sh"], cwd=ROOT, capture_output=True,
                                text=True, timeout=60, check=False)
    (output / "shared.stdout.txt").write_text(self_check.stdout)
    (output / "shared.stderr.txt").write_text(self_check.stderr)
    graph = json.loads((ROOT / "shared/fixtures/trace_graph.json").read_text())
    if validate_graph(graph):
        raise ValueError(validate_graph(graph))
    before = fingerprints(graph)
    changed = copy.deepcopy(graph)
    changed["nodes"][0]["content"]["age_limit_ms"] += 1
    runs = [run_project(project, output) for project in PROJECTS]
    requirement_ids = [req["requirement_id"] for run in runs for req in run["requirements"]]
    duplicated = sorted({rid for rid in requirement_ids if requirement_ids.count(rid) > 1})
    proposal = json.loads((ROOT / "shared/fixtures/ai_proposal.json").read_text())
    report = {"schema_version": 1, "synthetic": True, "qualification_status": "unqualified demonstration",
              "created_utc": dt.datetime.now(dt.timezone.utc).isoformat(),
              "environment": {"platform": platform.platform(), "python": sys.version,
                              "tools": {tool: version(tool) for tool in ("gcc", "cargo", "rustc")}},
              "engine_hashes": source_manifest(ROOT / "shared"), "runs": runs,
              "engine_self_tests": {"command": ["bash", "shared/run_tests.sh"],
                                    "exit_code": self_check.returncode,
                                    "status": "passed" if self_check.returncode == 0 else "failed",
                                    "stdout_sha256": file_digest(output / "shared.stdout.txt"),
                                    "stderr_sha256": file_digest(output / "shared.stderr.txt")},
              "duplicate_requirement_ids": duplicated,
              "change_impact_demo": {"before": before, "after": fingerprints(changed),
                                     "stale_nodes": stale_nodes(changed, before),
                                     "affected_nodes": affected_nodes(graph, ["SAT-SRC-1"])},
              "release_gate": release_gate(runs, [proposal])}
    (output / "manifest.json").write_text(json.dumps(report, indent=2) + "\n")
    (output / "traceability.md").write_text(markdown(report))
    for run in runs:
        print(f"{run['project']}: {run['status']}; {len(run['passed_tests'])} named host tests; exit {run['exit_code']}")
    print("RELEASE: BLOCKED; see evidence/traceability.md and manifest.json")
    if self_check.returncode != 0 or duplicated or any(run["status"] == "failed" for run in runs):
        return 1
    if any(run["status"] == "unavailable" for run in runs):
        return 77
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
