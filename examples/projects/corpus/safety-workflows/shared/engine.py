"""Small deterministic evidence transform. This is not a qualification tool."""
from __future__ import annotations

import hashlib
import json
from pathlib import Path

DOMAINS = {"space", "automotive", "medical", "industrial_robot"}
KINDS = {"source", "hazard", "requirement", "architecture", "verification", "artifact", "ai_proposal"}


def digest(value: object) -> str:
    return hashlib.sha256(json.dumps(value, sort_keys=True, separators=(",", ":"),
                                     ensure_ascii=False).encode("utf-8")).hexdigest()


def file_digest(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def changed_files(before: dict[str, str], after: dict[str, str]) -> list[str]:
    """Retain additions and deletions, not only mutations to existing inputs."""
    return sorted(path for path in set(before) | set(after) if before.get(path) != after.get(path))


def validate_graph(graph: dict) -> list[str]:
    errors: list[str] = []
    nodes = graph.get("nodes", [])
    if not isinstance(nodes, list) or not nodes:
        return ["graph.nodes must be a nonempty list"]
    indexed = {}
    for node in nodes:
        if not isinstance(node, dict):
            errors.append("node must be an object")
            continue
        nid = node.get("id")
        if not isinstance(nid, str) or not nid:
            errors.append("node lacks stable id")
            continue
        if nid in indexed:
            errors.append(f"duplicate id: {nid}")
        indexed[nid] = node
        if node.get("domain") not in DOMAINS:
            errors.append(f"{nid}: explicit domain required")
        if node.get("kind") not in KINDS:
            errors.append(f"{nid}: unsupported kind")
        if not isinstance(node.get("depends_on", []), list):
            errors.append(f"{nid}: depends_on must be a list")
    for nid, node in indexed.items():
        dependencies = node.get("depends_on", [])
        if not isinstance(dependencies, list):
            continue
        for dependency in dependencies:
            if not isinstance(dependency, str) or dependency not in indexed:
                errors.append(f"{nid}: orphan dependency {dependency}")
            elif indexed[dependency].get("domain") != node.get("domain"):
                errors.append(f"{nid}: cross-domain assurance mapping to {dependency}")
        if node.get("kind") == "requirement":
            kinds = {indexed[d].get("kind") for d in dependencies if isinstance(d, str) and d in indexed}
            if "hazard" not in kinds:
                errors.append(f"{nid}: requirement lacks hazard rationale")
    visiting, done = set(), set()

    def walk(nid: str) -> None:
        if nid in visiting:
            errors.append(f"dependency cycle at {nid}")
            return
        if nid in done:
            return
        visiting.add(nid)
        deps = indexed[nid].get("depends_on", [])
        if isinstance(deps, list):
            for dep in deps:
                if isinstance(dep, str) and dep in indexed:
                    walk(dep)
        visiting.remove(nid)
        done.add(nid)
    for nid in indexed:
        walk(nid)
    return sorted(set(errors))


def fingerprints(graph: dict) -> dict[str, str]:
    errors = validate_graph(graph)
    if errors:
        raise ValueError("; ".join(errors))
    indexed = {node["id"]: node for node in graph["nodes"]}
    result: dict[str, str] = {}

    def fingerprint(nid: str) -> str:
        if nid not in result:
            node = indexed[nid]
            upstream = {dep: fingerprint(dep) for dep in sorted(node.get("depends_on", []))}
            result[nid] = digest({"record": node, "upstream": upstream})
        return result[nid]
    for nid in indexed:
        fingerprint(nid)
    return result


def affected_nodes(graph: dict, changed_ids: list[str]) -> list[str]:
    errors = validate_graph(graph)
    if errors:
        raise ValueError("; ".join(errors))
    known = {node["id"] for node in graph["nodes"]}
    if not set(changed_ids) <= known:
        raise ValueError("change includes unknown ids")
    affected = set(changed_ids)
    while True:
        previous = affected.copy()
        for node in graph["nodes"]:
            if affected.intersection(node.get("depends_on", [])):
                affected.add(node["id"])
        if affected == previous:
            break
    return sorted(affected)


def stale_nodes(graph: dict, prior_fingerprints: dict[str, str]) -> list[str]:
    current = fingerprints(graph)
    changed = {nid for nid, value in current.items() if prior_fingerprints.get(nid) != value}
    # Removed obligations/results must remain visible in the change record.
    removed = set(prior_fingerprints) - set(current)
    return sorted(changed | removed)


def ai_proposal_errors(proposal: dict) -> list[str]:
    """Audit fields are declarations, not proof of independence or authenticity."""
    required = ["id", "model", "model_version", "prompt_hash", "input_hashes",
                "raw_output_hash", "human_status", "reviewer", "independent_check"]
    errors = [f"AI proposal missing {key}" for key in required if not proposal.get(key)]
    if proposal.get("human_status") != "approved":
        errors.append("AI proposal has not been approved")
    if proposal.get("independent_check") != "passed":
        errors.append("AI proposal lacks an independent output check")
    for key in ("prompt_hash", "raw_output_hash"):
        val = proposal.get(key, "")
        if not isinstance(val, str) or len(val) != 64 or any(c not in "0123456789abcdef" for c in val):
            errors.append(f"AI proposal invalid {key}")
    inputs = proposal.get("input_hashes")
    if not isinstance(inputs, dict) or not inputs:
        errors.append("AI proposal input_hashes must be a nonempty mapping")
    else:
        for name, val in inputs.items():
            if (not isinstance(name, str) or not name or not isinstance(val, str)
                    or len(val) != 64 or any(c not in "0123456789abcdef" for c in val)):
                errors.append("AI proposal input_hashes contains an invalid entry")
    return errors


def release_gate(host_runs: list[dict], ai_proposals: list[dict]) -> dict:
    reasons = ["No trusted signature verifier or independent assessor approvals are installed in this demonstration.",
               "Target timing, hardware fault injection, system validation and deployment rehearsal evidence are absent."]
    for run in host_runs:
        if run["status"] != "passed":
            reasons.append(f"{run['project']}: host run {run['status']}")
    for proposal in ai_proposals:
        reasons.extend(ai_proposal_errors(proposal))
    return {"decision": "BLOCKED", "production_authorization": False, "reasons": reasons}
