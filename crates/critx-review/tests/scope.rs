use critx_protocol::review::graph::*;
use critx_wire::sha256_digest;
use serde_json::{Value, json};
#[test]
fn construct_public_scope_views() {
    let digest = sha256_digest(b"source");
    let bytes = include_bytes!("fixtures/review/graph.synthetic.json");
    let mut value: Value = serde_json::from_slice(bytes).unwrap();
    let graph =
        ReviewDocument::new(ReviewRecordKind::Graph, value.clone(), sha256_digest(bytes)).unwrap();
    let mut budget = ReviewBudget::new(ReviewLimits::default(), &|| false).unwrap();
    let g = Graph::new(&graph, &mut budget).unwrap();
    assert!(
        g.change_impact(&g, false, &mut budget)
            .unwrap()
            .changed_occurrence_ids
            .is_empty()
    );
    value["created_at"] = json!("2025-02-30T00:00:00Z");
    assert!(ReviewDocument::new(ReviewRecordKind::Graph, value, digest.clone()).is_err());
    for (kind, bytes) in [
        (
            ReviewRecordKind::Traversal,
            include_bytes!("fixtures/review/traversal.synthetic.json").as_slice(),
        ),
        (
            ReviewRecordKind::Risk,
            include_bytes!("fixtures/review/risk.synthetic.json").as_slice(),
        ),
    ] {
        let mut v: Value = serde_json::from_slice(bytes).unwrap();
        let view = ReviewDocument::new(kind, v.clone(), sha256_digest(bytes)).unwrap();
        assert_eq!(view.raw_sha256(), &sha256_digest(bytes));
        v["scope"] = json!(false);
        assert!(matches!(ReviewDocument::new(kind, v, digest.clone()),
            Err(ReviewError::Invalid { code: "review_view_shape", id }) if id == "/scope"));
    }
    let mut v: Value = serde_json::from_slice(bytes).unwrap();
    v["closure"]["unknown_dependencies"] = json!([{"extra~/":true}]);
    assert!(
        matches!(ReviewDocument::new(ReviewRecordKind::Graph, v, digest.clone()),
        Err(ReviewError::Invalid { code: "review_view_shape", id }) if id == "/closure/unknown_dependencies/0/extra~0~1")
    );
    let gaps = json!({"record_id":"g","format":"gaps/1","revision":1,"risk_digest":digest,
        "gap_ids":vec!["g";10_001],"obligation_ids":[]});
    assert!(
        matches!(ReviewDocument::new(ReviewRecordKind::Gaps, gaps, digest.clone()),
        Err(ReviewError::Invalid { code: "review_view_shape", id }) if id == "/gap_ids")
    );
    let rule = json!({"format":"policy/1","record_id":"p","mission_id":"m","review_id":"r","revision":1,"graph_digest":digest,"scope_canonical_sha256":digest,"obligations":[{"obligation_id":"o","policy_rule_id":"r","type":"mandatory_review","class":"non_waivable","criterion":"reviewed_units","subject_digest":digest,"occurrence_ids":["a"],"selector_ids":[],"gap_ids":[],"required_evidence_methods":[],"allowed_alternative_methods":[],"require_human":true,"minimum_principals":1,"require_distinct_people":false,"max_age_seconds":60}]});
    assert_eq!(
        Policy::new(rule, digest.clone()).unwrap().obligations()[0].obligation_id,
        "o"
    );
    let u = |end| InventoryUnit {
        id: "u".into(),
        syntax: UnitSyntax::JsonPointer,
        expression: "/a".into(),
        start: 0,
        end,
    };
    assert!(UnitInventory::new(digest.clone(), vec![u(0)]).is_err());
    let units = UnitInventory::new(digest, vec![u(1)]).unwrap();
    let held = [SourceArtifact {
        record_id: "s",
        format: "text",
        bytes: b"x",
        units: Some(&units),
        projection: None,
    }];
    SourceSet::new(&held).unwrap();
}
