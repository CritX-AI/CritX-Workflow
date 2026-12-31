"""Negative tests exercise the transform's trust boundaries."""
import copy
import json
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from engine import (affected_nodes, ai_proposal_errors, changed_files, fingerprints, release_gate,
                    stale_nodes, validate_graph)

FIXTURE = Path(__file__).resolve().parents[1] / "fixtures" / "trace_graph.json"


class EvidenceEngineTests(unittest.TestCase):
    def setUp(self):
        self.graph = json.loads(FIXTURE.read_text())

    def test_valid_graph(self):
        self.assertEqual([], validate_graph(self.graph))

    def test_changed_source_invalidates_downstream_only(self):
        old = fingerprints(self.graph)
        self.graph["nodes"][0]["content"]["age_limit_ms"] = 201
        self.assertEqual(["SAT-ARCH-1", "SAT-EVD-1", "SAT-SRC-1", "SAT-TEST-1"],
                         stale_nodes(self.graph, old))
        self.assertEqual(stale_nodes(self.graph, old), affected_nodes(self.graph, ["SAT-SRC-1"]))

    def test_orphan_requirement_rejected(self):
        self.graph["nodes"][2]["depends_on"] = ["SAT-HZ-MISSING"]
        self.assertTrue(any("orphan" in error for error in validate_graph(self.graph)))

    def test_duplicate_id_rejected(self):
        self.graph["nodes"].append(copy.deepcopy(self.graph["nodes"][0]))
        self.assertTrue(any("duplicate" in error for error in validate_graph(self.graph)))

    def test_cross_domain_safety_classes_not_equated(self):
        self.graph["nodes"][2]["domain"] = "medical"
        self.assertTrue(any("cross-domain" in error for error in validate_graph(self.graph)))

    def test_cycle_rejected(self):
        self.graph["nodes"][0]["depends_on"] = ["SAT-EVD-1"]
        self.assertTrue(any("cycle" in error for error in validate_graph(self.graph)))

    def test_unapproved_ai_output_rejected(self):
        proposal = json.loads((FIXTURE.parent / "ai_proposal.json").read_text())
        self.assertTrue(any("not been approved" in error for error in ai_proposal_errors(proposal)))

    def test_incomplete_ai_provenance_rejected(self):
        self.assertTrue(ai_proposal_errors({"human_status": "approved"}))

    def test_host_pass_never_authorizes_release(self):
        gate = release_gate([{"project": "space", "status": "passed"}], [])
        self.assertEqual("BLOCKED", gate["decision"])
        self.assertFalse(gate["production_authorization"])

    def test_no_change_preserves_fingerprints(self):
        old = fingerprints(self.graph)
        self.assertEqual([], stale_nodes(self.graph, old))

    def test_deleted_baseline_evidence_remains_in_change_record(self):
        old = fingerprints(self.graph)
        self.graph["nodes"] = [node for node in self.graph["nodes"] if node["id"] != "SAT-EVD-1"]
        self.assertEqual([], validate_graph(self.graph))
        self.assertEqual(["SAT-EVD-1"], stale_nodes(self.graph, old))

    def test_ai_input_hashes_must_be_a_hash_mapping(self):
        proposal = json.loads((FIXTURE.parent / "ai_proposal.json").read_text())
        for value in ("not-a-mapping", {}, {"requirements": "not-a-hash"}):
            proposal["input_hashes"] = value
            self.assertTrue(any("input_hashes" in error for error in ai_proposal_errors(proposal)))

    def test_unknown_change_id_rejected(self):
        with self.assertRaises(ValueError):
            affected_nodes(self.graph, ["NONEXISTENT"])

    def test_source_additions_and_deletions_are_detected(self):
        self.assertEqual(["added.rs", "changed.c", "removed.c"],
                         changed_files({"same.h": "s", "changed.c": "old", "removed.c": "r"},
                                       {"same.h": "s", "changed.c": "new", "added.rs": "a"}))


if __name__ == "__main__":
    unittest.main(verbosity=2)
