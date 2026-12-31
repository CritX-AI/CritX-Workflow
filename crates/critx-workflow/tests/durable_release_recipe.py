#!/usr/bin/env python3
"""Opt-in real ReGen + Workflow + PostgreSQL/Duroxide exercise; never a mock.

Use only disposable native ownership and a fresh database/schema. This script
executes the explicitly selected binaries. It never provisions PG, TLS, keys or
credentials, and deliberately retains its private root for native inspection.
The HTML parser check below is a real bounded synthetic check, not qualification.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import time
from html.parser import HTMLParser


def sha(data):
    return "sha256:" + hashlib.sha256(data).hexdigest()


def write(path, data):
    with path.open("xb") as stream:
        stream.write(data)
        stream.flush()
        os.fsync(stream.fileno())
    path.chmod(0o600)


def exact_files(root):
    return {str(p.relative_to(root)): sha(p.read_bytes())
            for p in root.rglob("*") if p.is_file()}


class CandidateHTML(HTMLParser):
    def __init__(self):
        super().__init__(convert_charrefs=True)
        self.elements = set()
        self.remote = []

    def handle_starttag(self, tag, attrs):
        self.elements.add(tag)
        for name, value in attrs:
            if (name == "src" or tag == "link" and name == "href") and value and value.startswith(("https://", "http://", "//")):
                self.remote.append((tag, name, value))


def main():
    p = argparse.ArgumentParser(description=__doc__)
    for flag in ("regen", "workflow", "release", "root", "database-url-file"):
        p.add_argument("--" + flag, required=True, type=Path)
    p.add_argument("--domain-accept", action="store_true", required=True,
                   help="Explicit operator decision for this public synthetic candidate only")
    p.add_argument("--approve-local-effects", action="store_true", required=True,
                   help="Explicit approval to stage/promote and separately restore this disposable target")
    a = p.parse_args()
    env = dict(os.environ, GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull, GIT_TEMPLATE_DIR="")
    assert os.getuid() == os.geteuid() != 0, "profile requires one non-root local owner"
    for selected in (a.regen, a.workflow, a.release, a.database_url_file, a.root):
        assert selected.is_absolute(), "explicit absolute operator paths required"
    assert not a.root.exists(), "never reuse or reset an existing native root"
    os.umask(0o077)
    a.root.mkdir(mode=0o700)
    evidence = a.root / "evidence"
    evidence.mkdir(mode=0o700)
    target = a.root / "destination"
    target.mkdir(mode=0o700)
    baseline = b"public synthetic enrolled baseline\n"
    write(target / "current", baseline)
    state = a.root / "native-release"
    base = [str(a.release), "--state-dir", str(state), "--database-url-file", str(a.database_url_file)]
    sequence = 0

    def invoke(argv, name, refusal=False, discard_ack=False):
        nonlocal sequence
        sequence += 1
        completed = subprocess.run([str(x) for x in argv], cwd=a.root, env=env,
                                   stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=360)
        # CLI errors intentionally redact native coordinates. No environment or
        # credential file is copied into the public/synthetic evidence closure.
        write(evidence / f"{sequence:02d}-{name}.stdout", completed.stdout)
        write(evidence / f"{sequence:02d}-{name}.stderr", completed.stderr)
        if refusal:
            assert completed.returncode != 0, f"expected refusal: {name}"
            return completed.stderr
        assert completed.returncode == 0, f"{name} unavailable; inspect retained redacted stderr"
        if discard_ack:
            return None  # deliberate caller acknowledgment loss, not a PG fault claim
        return json.loads(completed.stdout)

    init = invoke([a.regen, "init", "--kind", "report", "--output", "candidate", "--root", a.root, "--json"], "regen-init")
    assert isinstance(init, dict)
    build = invoke([a.regen, "run", "--root", a.root / "candidate", "--json"], "regen-run")
    write(a.root / "regen-run.json", json.dumps(build).encode())
    artifact = a.root / "candidate/public/index.html"
    native_render = a.root / "candidate/public/regen-render.json"
    built = artifact.read_bytes()
    assert 0 < len(built) <= 1048576
    html = CandidateHTML()
    html.feed(built.decode("utf-8"))
    assert {"html", "head", "title", "body"}.issubset(html.elements), "real parser shape check"
    assert not html.remote, "selected public synthetic profile is self-contained"
    assert not any(value in built for value in (b"postgres://", b"postgresql://", b"PRIVATE KEY", b"database_url_file"))
    assert isinstance(json.loads(native_render.read_bytes()), dict)
    check = {"format": "critx-workflow.recorded-release-check/1", "candidate_sha256": sha(built),
             "checker": "python3.html.parser", "checks_executed": True,
             "checks": {"utf8": True, "required_document_elements": True,
                        "no_remote_html_resource_loads": True, "no_native_coordinate_markers": True},
             "qualification": "not_performed", "domain_acceptance": "not_recorded"}
    check_path = a.root / "actual-check.json"
    write(check_path, json.dumps(check).encode())
    # Prepare a delivered-change review; the parser check stays a bound observation, not an owner act.
    checkout = a.root / "review-source"
    checkout.mkdir()
    write(checkout / "candidate.html", built)
    write(checkout / "check.json", check_path.read_bytes())
    write(checkout / "critx-guidelines.lock", b"{}")
    write(checkout / "plan.json", json.dumps({"work_id":"candidate","objective":"Inspect the built candidate","domain_owner":"operator","scope":{"subjects":[],"outputs":["candidate.html"],"in":["candidate"],"out":["publication"],"effects":[],"constraints":[],"reversibility":"Delete temporary files"},"criteria":[{"id":"AC-1","condition":"Inspect the candidate","basis":"owner","subject":"candidate.html","claim":"Owner judges the delivery","checks":[]}],"routes":[{"subject":"plan","author":"planner","reviewer":"critic"},{"subject":"delivery","author":"planner","reviewer":"operator"}]}).encode())
    for args in [["init","-q","-b","main"],["add","."],["-c","user.name=Fixture","-c","user.email=fixture@example.invalid","-c","commit.gpgsign=false","commit","-qm","fixture"]]:
        subprocess.run(["git",*args], cwd=checkout, env=env, check=True)
    invoke([a.workflow,"--root",checkout,"work","mission","plan.json","--base","HEAD"],"prepare-review")
    first = invoke([a.workflow,"--root",checkout,"review","candidate"],"review-originals")["result"]["review"]
    draft = json.loads((checkout / first["key"]).read_bytes())
    body = check_path.read_bytes()
    draft["evidence"] = [{"key":"check.json","sha256":hashlib.sha256(body).hexdigest(),"byte_len":len(body)}]
    write(checkout / "draft.json",json.dumps(draft).encode())
    saved = invoke([a.workflow,"--root",checkout,"review","candidate","--draft","draft.json"],"bind-review-evidence")["result"]["review"]
    review_path = checkout / saved["key"]
    expiry = int(time.time() * 1000) + 3600000
    invoke(base + ["bootstrap", "--destination", str(target), "--expires-at-ms", str(expiry)], "native-bootstrap")
    empty = invoke(base + ["inspect"], "enrolled-empty")
    assert empty["decision"] is None and "create" in empty["next"] and "approve" in empty["next"]
    created = invoke(base + ["create", "--request", "public-synthetic", "--candidate", str(artifact), "--check", str(check_path), "--review", str(review_path)], "native-create")
    assert created["build_executed_by_release_runtime"] is False
    candidate_digest = created["candidate_digest"]
    before = exact_files(state)
    invoke(base + ["run", "--wait-seconds", "0"], "unapproved-run-refused", refusal=True)
    assert exact_files(state) == before and (target / "current").read_bytes() == baseline
    approval = ["approve", "--candidate-digest", candidate_digest, "--expires-at-ms", str(expiry), "--domain-accepted", "--approve-local-effects"]
    wrong = approval.copy()
    wrong[wrong.index(candidate_digest)] = "sha256:" + "0" * 64
    invoke(base + wrong, "wrong-candidate-refused", refusal=True)
    assert exact_files(state) == before
    expired = approval.copy()
    expired[expired.index(str(expiry))] = str(int(time.time() * 1000) - 1)
    invoke(base + expired, "expired-approval-refused", refusal=True)
    assert exact_files(state) == before
    invoke(base + approval, "explicit-native-decisions")
    selected = invoke(base + ["inspect"], "native-inspect-unsubmitted")
    assert selected["operation"] is None and selected["original_request"] == "public-synthetic-release"
    assert selected["decision"]["domain_accepted"] is True and selected["decision"]["approve_effects"] is True
    invoke(base + ["run", "--wait-seconds", "60"], "run-caller-drops-ack", discard_ack=True)
    invoke(base + ["recover", "--wait-seconds", "5"], "worker-reopen-original-history")
    observed = invoke(base + ["inspect"], "actual-target-readback")
    assert observed["target_matches_candidate"] and observed["target_matches_approved_destination"]
    assert observed["operation"]["state"] == "succeeded"
    retained = state / "selected-release.json"
    moved = retained.with_suffix(".held")
    retained.rename(moved)
    try:
        reason = invoke(base + ["inspect"], "submitted-missing-decision", refusal=True)
        assert b"original operation unresolved; retain its identity" in reason
    finally:
        moved.rename(retained)
    assert (target / "current").read_bytes() == built
    identity = (observed["attempt"], observed["original_request"], observed["plan_digest"])
    stat = (target / "current").stat()
    invoke(base + ["run", "--wait-seconds", "1"], "duplicate-original-submission")
    again = invoke(base + ["inspect"], "duplicate-readback")
    assert (again["attempt"], again["original_request"], again["plan_digest"]) == identity
    assert (target / "current").stat().st_mtime_ns == stat.st_mtime_ns
    before = exact_files(state)
    invoke(base + ["reconcile", "--request", "not-the-original"], "wrong-original-refused", refusal=True)
    assert exact_files(state) == before
    after_denial = invoke(base + ["inspect"], "wrong-original-unchanged-native-state")
    for field in ("head", "expected_state", "operation"):
        assert after_denial[field] == again[field]
    reconciled = invoke(base + ["reconcile", "--request", observed["original_request"]], "same-original-reconcile")
    assert reconciled["plan_digest"] == observed["plan_digest"] and reconciled["target_matches_candidate"]
    for action in ("pause", "resume", "cancel"):
        invoke(base + ["control", "--action", action, "--request", "stale-" + action,
                       "--expected-state", "sha256:" + "0" * 64], "stale-" + action + "-refused", refusal=True)
        assert (target / "current").read_bytes() == built
        after_denial = invoke(base + ["inspect"], "stale-" + action + "-unchanged-native-state")
        for field in ("head", "expected_state", "operation"):
            assert after_denial[field] == reconciled[field]
    rollback = approval + ["--selected", "rollback"]
    invoke(base + rollback, "separate-rollback-decisions")
    invoke(base + ["run", "--selected", "rollback", "--wait-seconds", "60"], "authorized-baseline-restore")
    restored = invoke(base + ["inspect", "--selected", "rollback"], "rollback-verified-target")
    assert restored["target_matches_approved_destination"] and (target / "current").read_bytes() == baseline
    assert restored["operation"]["state"] == "succeeded"
    # The runtime did not rewrite the explicit operator decision or turn a
    # supplied review into native authority. Retained originals stay inspectable.
    final = invoke(base + ["inspect"], "original-decision-remains-explicit")
    assert final["decision"] == observed["decision"]
    print(json.dumps({"format": "critx.synthetic-release-recipe-result/1", "native_root_retained": str(a.root),
                      "candidate": candidate_digest, "original_request": observed["original_request"],
                      "profile": "trusted-single-user-local-filesystem", "actual_target_and_rollback_observed": True,
                      "pg_commit_ack_fault_injection": False, "caller_ack_deliberately_discarded": True,
                      "independent_qualification": "not_performed"}, indent=2))


if __name__ == "__main__":
    main()
