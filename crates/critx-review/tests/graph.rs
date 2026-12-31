use critx_protocol::review::graph::{ReviewRecordKind as Kind, *};
use critx_wire::sha256_digest;
use serde_json::{Value, json};

fn budget() -> ReviewBudget<'static> {
    ReviewBudget::new(ReviewLimits::default(), &|| false).unwrap()
}
fn document(kind: Kind, value: &Value) -> Result<ReviewDocument, ReviewError> {
    let digest = sha256_digest(value.to_string().as_bytes());
    ReviewDocument::new(kind, value.clone(), digest)
}
fn sources() -> Vec<SourceArtifact<'static>> {
    vec![
        SourceArtifact {
            units: None,
            projection: None,
            record_id: "fixture-source",
            format: "text/1",
            bytes: b"abcdef",
        },
        SourceArtifact {
            units: None,
            projection: None,
            record_id: "fixture-summary",
            format: "text/1",
            bytes: b"summary",
        },
        SourceArtifact {
            units: None,
            projection: None,
            record_id: "fixture-config",
            format: "fixture-config/1",
            bytes: b"{}",
        },
        SourceArtifact {
            units: None,
            projection: None,
            record_id: "fixture-inventory",
            format: "fixture-inventory/1",
            bytes: b"inventory",
        },
        SourceArtifact {
            units: None,
            projection: None,
            record_id: "fixture-adapter",
            format: "fixture-adapter/1",
            bytes: b"adapter",
        },
        SourceArtifact {
            units: None,
            projection: None,
            record_id: "fixture-model",
            format: "fixture-model/1",
            bytes: b"model",
        },
        SourceArtifact {
            units: None,
            projection: None,
            record_id: "fixture-provider",
            format: "fixture-provider/1",
            bytes: b"provider",
        },
        SourceArtifact {
            units: None,
            projection: None,
            record_id: "fixture-prompt",
            format: "text/1",
            bytes: b"prompt",
        },
    ]
}
fn bind(value: &mut Value, sources: &[SourceArtifact<'_>]) {
    match value {
        Value::Object(object) => {
            if object.contains_key("digest")
                && let Some(source) = sources.iter().find(|source| {
                    object["record_id"] == source.record_id && object["format"] == source.format
                })
            {
                object.insert("digest".into(), json!(sha256_digest(source.bytes)));
            }
            if let Some(id) = object.get("occurrence_id").and_then(Value::as_str) {
                let source = match id {
                    "source-a" | "source-b" => Some(0),
                    "summary" => Some(1),
                    _ => None,
                };
                if object.contains_key("artifact_digest")
                    && let Some(index) = source
                {
                    object.insert(
                        "artifact_digest".into(),
                        json!(sha256_digest(sources[index].bytes)),
                    );
                }
            }
            for child in object.values_mut() {
                bind(child, sources);
            }
        }
        Value::Array(values) => {
            for child in values {
                bind(child, sources);
            }
        }
        _ => {}
    }
}
fn fixture() -> (Value, Value, Vec<SourceArtifact<'static>>) {
    let sources = sources();
    let mut graph: Value =
        serde_json::from_str(include_str!("fixtures/review/graph.synthetic.json")).unwrap();
    let mut traversal: Value =
        serde_json::from_str(include_str!("fixtures/review/traversal.synthetic.json")).unwrap();
    bind(&mut graph, &sources);
    bind(&mut traversal, &sources);
    // Unknown graph closure means even the typed denominator is not established.
    traversal["coverage"]["typed_obligations"][0]["population"]["total"] = Value::Null;
    traversal["coverage"]["typed_obligations"][0]["population"]["basis"] = json!("unknown");
    (graph, traversal, sources)
}
fn bind_graph(traversal: &mut Value, graph: &ReviewDocument) {
    traversal["graph"]["digest"] = json!(graph.raw_sha256());
}
fn code(error: ReviewError) -> &'static str {
    match error {
        ReviewError::Invalid { code, .. } => code,
        other => panic!("unexpected: {other}"),
    }
}

#[test]
fn duplicate_content_keeps_occurrence_authority_and_partial_coverage_separate()
-> Result<(), ReviewError> {
    let (graph, mut traversal, held) = fixture();
    let graph_doc = document(Kind::Graph, &graph)?;
    bind_graph(&mut traversal, &graph_doc);
    let graph = Graph::new(&graph_doc, &mut budget()).unwrap();
    let declaration = document(Kind::Traversal, &traversal)?;
    let sources = SourceSet::new(&held).unwrap();
    let result = graph
        .analyze_traversal(&declaration, &sources, &mut budget())
        .unwrap();
    assert!(result.claims_match(), "{:?}", result.claim_mismatches);
    assert_eq!(
        result.coverage.artifact_occurrences,
        Population {
            known: 4,
            total: None,
            reviewed: 1,
            basis: "unknown"
        }
    );
    assert_eq!(result.coverage.units.reviewed, 2);
    assert_eq!(result.coverage.edges.reviewed, 0);
    assert_eq!(
        result
            .reviewed_occurrences()
            .iter()
            .copied()
            .collect::<Vec<_>>(),
        ["summary"]
    );
    assert_eq!(result.depths[1].minimum_distances["source-a"], 2);
    assert!(result.frontier.contains(&Frontier {
        root_id: "summary",
        target_kind: "node",
        target_id: "source-b",
        reason: "inaccessible"
    }));
    assert_eq!(result.authentication, "not_established");
    Ok(())
}

#[test]
fn opening_paths_never_counts_as_review_and_false_claims_are_visible() -> Result<(), ReviewError> {
    let (graph, mut traversal, held) = fixture();
    for declaration in traversal["reviewed_units"].as_array_mut().unwrap() {
        declaration["level"] = json!("not_examined");
        declaration["conclusion"] = Value::Null;
    }
    let graph_doc = document(Kind::Graph, &graph)?;
    bind_graph(&mut traversal, &graph_doc);
    let graph = Graph::new(&graph_doc, &mut budget()).unwrap();
    let declaration = document(Kind::Traversal, &traversal)?;
    let sources = SourceSet::new(&held).unwrap();
    let result = graph
        .analyze_traversal(&declaration, &sources, &mut budget())
        .unwrap();
    assert_eq!(result.coverage.artifact_occurrences.reviewed, 0);
    assert_eq!(result.coverage.units.reviewed, 0);
    assert!(!result.claims_match());
    assert!(
        result
            .frontier
            .iter()
            .any(|item| item.target_id == "summary" && item.reason == "unreviewed")
    );
    Ok(())
}

#[test]
fn missing_source_and_transformation_evidence_are_not_fabricated() -> Result<(), ReviewError> {
    let (graph, mut traversal, mut held) = fixture();
    held.retain(|source| {
        source.record_id != "fixture-summary" && source.record_id != "fixture-model"
    });
    let graph_doc = document(Kind::Graph, &graph)?;
    bind_graph(&mut traversal, &graph_doc);
    let graph = Graph::new(&graph_doc, &mut budget()).unwrap();
    let declaration = document(Kind::Traversal, &traversal)?;
    let sources = SourceSet::new(&held).unwrap();
    let result = graph
        .analyze_traversal(&declaration, &sources, &mut budget())
        .unwrap();
    assert_eq!(result.coverage.artifact_occurrences.reviewed, 0);
    for id in ["summary", "summarize"] {
        assert!(
            result
                .frontier
                .iter()
                .any(|item| item.target_id == id && item.reason == "missing")
        );
    }
    Ok(())
}

#[test]
fn utf8_ranges_reject_split_codepoints_and_missing_universe_stays_unknown()
-> Result<(), ReviewError> {
    let (mut graph, _, mut held) = fixture();
    held[0].bytes = "éclair".as_bytes();
    bind(&mut graph, &held);
    graph["units"][0]["selection"] = json!({"kind":"utf8_range","start":1,"end":3});
    let doc = document(Kind::Graph, &graph)?;
    let indexed = Graph::new(&doc, &mut budget()).unwrap();
    let sources = SourceSet::new(&held).unwrap();
    assert_eq!(
        code(
            indexed
                .selector_range(&graph["units"][0], &sources)
                .unwrap_err()
        ),
        "invalid_utf8_source_range"
    );
    let mut unit = graph["units"][0].clone();
    unit["selection"] = json!({"kind":"unit","unit_id":"unit-a","universe":{"kind":"inventory","record_id":"absent","format":"critx-review-unit-inventory/1","digest":sha256_digest(b"absent")}});
    assert_eq!(indexed.selector_range(&unit, &sources).unwrap(), None);
    Ok(())
}

#[test]
fn cyclic_derivation_rejects_but_reference_cycles_are_reported() -> Result<(), ReviewError> {
    let (mut graph, _, _) = fixture();
    let mut edge = graph["edges"][0].clone();
    edge["edge_id"] = json!("loop-input");
    edge["from"] = json!("summary");
    edge["role"] = json!("feedback");
    graph["nodes"][4]["inputs"]
        .as_array_mut()
        .unwrap()
        .push(json!({"occurrence_id":"summary","role":"feedback"}));
    graph["edges"].as_array_mut().unwrap().push(edge);
    let doc = document(Kind::Graph, &graph)?;
    assert_eq!(
        code(Graph::new(&doc, &mut budget()).unwrap_err()),
        "derivation_cycle"
    );
    let (mut graph, _, _) = fixture();
    for (id, from, to) in [
        ("ref-a", "source-a", "source-b"),
        ("ref-b", "source-b", "source-a"),
    ] {
        graph["edges"].as_array_mut().unwrap().push(json!({"edge_id":id,"from":from,"to":to,"relation":"reference","observation":"observed","role":"reference","mapping_ids":[],"evidence":[]}));
    }
    let doc = document(Kind::Graph, &graph)?;
    let graph = Graph::new(&doc, &mut budget()).unwrap();
    assert_eq!(
        graph.reference_components()[0].occurrences,
        ["source-a", "source-b"]
    );
    Ok(())
}

#[test]
fn diamond_uses_minimum_derivation_hops_not_path_length_or_configuration() -> Result<(), ReviewError>
{
    let (mut graph, _, _) = fixture();
    let mut middle = graph["nodes"][2].clone();
    middle["occurrence_id"] = json!("middle");
    let mut first = graph["nodes"][4].clone();
    first["occurrence_id"] = json!("first");
    first["inputs"] = json!([{"occurrence_id":"source-a","role":"implementation"}]);
    first["outputs"] = json!([{"occurrence_id":"middle","role":"summary"}]);
    graph["nodes"]
        .as_array_mut()
        .unwrap()
        .extend([middle, first]);
    graph["nodes"][4]["inputs"]
        .as_array_mut()
        .unwrap()
        .push(json!({"occurrence_id":"middle","role":"via-middle"}));
    for (id, from, to, role) in [
        ("via-in", "source-a", "first", "implementation"),
        ("via-out", "first", "middle", "summary"),
        ("via-final", "middle", "summarize", "via-middle"),
    ] {
        graph["edges"].as_array_mut().unwrap().push(json!({"edge_id":id,"from":from,"to":to,"relation":"derived","observation":"observed","role":role,"mapping_ids":[],"evidence":[]}));
    }
    let doc = document(Kind::Graph, &graph)?;
    let graph = Graph::new(&doc, &mut budget()).unwrap();
    let distances = graph.distances("summary", &mut budget()).unwrap();
    assert_eq!(distances["source-a"], 2);
    assert_eq!(distances["first"], 3);
    assert!(!distances.contains_key("config"));
    Ok(())
}

#[test]
fn cancellation_is_not_a_success_and_work_limits_retain_unknown_frontier() -> Result<(), ReviewError>
{
    let (graph, mut traversal, held) = fixture();
    let doc = document(Kind::Graph, &graph)?;
    bind_graph(&mut traversal, &doc);
    let graph = Graph::new(&doc, &mut budget()).unwrap();
    let traversal = document(Kind::Traversal, &traversal)?;
    let sources = SourceSet::new(&held).unwrap();
    let mut cancelled = ReviewBudget::new(ReviewLimits::default(), &|| true).unwrap();
    assert!(matches!(
        graph.analyze_traversal(&traversal, &sources, &mut cancelled),
        Err(ReviewError::Cancelled)
    ));
    let mut limited = ReviewBudget::new(
        ReviewLimits {
            max_steps: 1,
            max_frontier: 2,
        },
        &|| false,
    )
    .unwrap();
    let result = graph
        .analyze_traversal(&traversal, &sources, &mut limited)
        .unwrap();
    assert_eq!(result.incomplete_reason, Some("steps"));
    assert_eq!(result.frontier.len(), 2);
    assert!(
        result
            .frontier
            .iter()
            .all(|item| item.reason == "limit_exceeded")
    );
    assert_eq!(result.coverage.artifact_occurrences.total, None);
    assert!(!result.claims_match());
    Ok(())
}

#[test]
fn changed_input_invalidates_unchanged_summary_but_not_unrelated_sibling() -> Result<(), ReviewError>
{
    let (before, _, _) = fixture();
    let mut after = before.clone();
    after["revision"] = json!(2);
    after["nodes"][0]["role"] = json!("changed-meaning");
    let before_doc = document(Kind::Graph, &before)?;
    let after_doc = document(Kind::Graph, &after)?;
    let before = Graph::new(&before_doc, &mut budget()).unwrap();
    let after = Graph::new(&after_doc, &mut budget()).unwrap();
    let impact = before.change_impact(&after, false, &mut budget()).unwrap();
    assert_eq!(
        impact
            .changed_occurrence_ids
            .into_iter()
            .collect::<Vec<_>>(),
        ["source-a"]
    );
    assert_eq!(
        impact
            .affected_occurrence_ids
            .into_iter()
            .collect::<Vec<_>>(),
        ["source-a", "summarize", "summary"]
    );
    Ok(())
}

fn policy_view(value: &Value) -> Result<Policy, ReviewError> {
    Policy::new(
        value.clone(),
        sha256_digest(&serde_json::to_vec(value).unwrap()),
    )
}

#[test]
fn identity_and_authority_rules_cannot_be_downgraded_to_waivable_gaps() {
    for kind in [
        "identity",
        "authority",
        "integrity",
        "schema",
        "operand_destination",
        "prohibited_operation",
        "independent_human",
        "mandatory_review",
    ] {
        let policy = json!({"format":"critx-review-policy/1","record_id":"policy","revision":1,"mission_id":"fixture-mission","review_id":"fixture-review","graph_digest":sha256_digest(b"graph"),"scope_canonical_sha256":sha256_digest(b"scope"),"obligations":[{"obligation_id":"rule","type":kind,"policy_rule_id":"native-rule","class":"justifiable_review_gap","criterion":"qualified_evidence","subject_digest":sha256_digest(b"subject"),"occurrence_ids":[],"selector_ids":[],"gap_ids":[],"required_evidence_methods":["validated_test"],"allowed_alternative_methods":["validated_test"],"require_human":false,"minimum_principals":0,"require_distinct_people":false,"max_age_seconds":60}]});
        assert_eq!(
            code(policy_view(&policy).unwrap_err()),
            "non_waivable_policy_downgrade"
        );
    }
}

#[test]
fn independent_human_gate_requires_exact_current_native_evidence_and_distinct_people()
-> Result<(), ReviewError> {
    let (graph, mut traversal, mut held) = fixture();
    for (id, format, bytes) in [
        (
            "fixture-evaluator",
            "fixture-evaluator/1",
            b"evaluator".as_slice(),
        ),
        ("fixture-rules", "fixture-rules/1", b"rules".as_slice()),
        (
            "fixture-risk-config",
            "fixture-config/1",
            b"risk-config".as_slice(),
        ),
        ("native-vote", "native-vote/1", b"native-vote".as_slice()),
        ("native-fail", "native-vote/1", b"native-fail".as_slice()),
        (
            "fixture-destination",
            "fixture-destination/1",
            b"destination".as_slice(),
        ),
    ] {
        held.push(SourceArtifact {
            units: None,
            projection: None,
            record_id: id,
            format,
            bytes,
        });
    }
    let graph_doc = document(Kind::Graph, &graph)?;
    bind_graph(&mut traversal, &graph_doc);
    let graph = Graph::new(&graph_doc, &mut budget()).unwrap();
    let traversal_doc = document(Kind::Traversal, &traversal)?;
    let sources = SourceSet::new(&held).unwrap();
    let checked = graph
        .analyze_traversal(&traversal_doc, &sources, &mut budget())
        .unwrap();
    assert!(checked.claims_match());
    let mut risk: Value =
        serde_json::from_str(include_str!("fixtures/review/risk.synthetic.json")).unwrap();
    bind(&mut risk, &held);
    risk["graph"]["digest"] = json!(graph_doc.raw_sha256());
    risk["traversal"]["digest"] = json!(traversal_doc.raw_sha256());
    risk["findings"] = json!([]);
    risk["compensating_evidence"] = json!([]);
    risk["advisory_assessments"] = json!([]);
    let gap_template = risk["gaps"][0].clone();
    let gaps: Vec<_> = traversal["frontier"]
        .as_array()
        .unwrap()
        .iter()
        .enumerate()
        .map(|(index, frontier)| {
            let mut gap = gap_template.clone();
            gap["gap_id"] = json!(format!("gap-{index}"));
            gap["frontier_ids"] = json!([frontier["frontier_id"]]);
            gap["reason"] = frontier["reason"].clone();
            for key in [
                "occurrence_ids",
                "selector_ids",
                "dependency_ids",
                "missing_transformation_evidence",
            ] {
                gap[key] = json!([]);
            }
            gap
        })
        .collect();
    let gap_ids: Vec<_> = gaps.iter().map(|gap| gap["gap_id"].clone()).collect();
    let human_gaps: Vec<_> = gap_ids.iter().map(|gap| gap.as_str().unwrap()).collect();
    risk["gaps"] = json!(gaps);
    risk["populations"]["typed_obligations"].as_array_mut().unwrap().push(json!({"obligation_type":"configuration","population":{"known":1,"total":null,"unreviewed":1,"missing":0,"basis":"unknown"}}));
    let scope = sha256_digest(&critx_wire::canonical_value_bytes(&risk["scope"]).unwrap());
    let make_rule = |id, kind, class, gaps: Value, methods: Value, human, count| {
        json!({
            "obligation_id":id,"type":kind,"policy_rule_id":id,"class":class,"criterion":"qualified_evidence",
            "subject_digest":graph_doc.raw_sha256(),
            "occurrence_ids":[],"selector_ids":[],"gap_ids":gaps,"required_evidence_methods":methods,
            "allowed_alternative_methods":[],"require_human":human,"minimum_principals":count,"require_distinct_people":human,"max_age_seconds":60
        })
    };
    let policy_value = json!({"format":"critx-review-policy/1","record_id":"policy","revision":1,"mission_id":"fixture-mission","review_id":"fixture-review",
        "graph_digest":graph_doc.raw_sha256(),"scope_canonical_sha256":scope,"obligations":[
        make_rule("human","independent_human","non_waivable",json!(gap_ids),json!(["independent_human"]),true,2),
        make_rule("visible-gaps","reference","advisory",json!(gap_ids),json!([]),false,0)]});
    let policy = policy_view(&policy_value).unwrap();
    risk["policy"] = json!({"kind":"policy","record_id":"policy","revision":1,"format":"critx-review-policy/1","digest":policy.raw_sha256()});
    let decision = json!({"kind":"native_decision","record_id":"native-vote","revision":1,"format":"native-vote/1","digest":sha256_digest(b"native-vote")});
    risk["obligations"] = json!([
        {"obligation_id":"human","type":"independent_human","policy_rule_id":"human","class":"non_waivable","gap_ids":gap_ids,"finding_ids":[],"evidence_ids":[],"disposition":"satisfied","justification":null,"native_decision":decision,"explanation":"Two native principals required."},
        {"obligation_id":"visible-gaps","type":"reference","policy_rule_id":"visible-gaps","class":"advisory","gap_ids":gap_ids,"finding_ids":[],"evidence_ids":[],"disposition":"reported_advisory","justification":null,"native_decision":null,"explanation":"Exact scoped policy reports these gaps, without waiving human approval."}
    ]);
    let now = critx_wire::parse_utc_micros("2026-10-24T00:00:10Z", "now").unwrap();
    let wrong_scope = sha256_digest(b"wrong-scope");
    for case in [
        "valid",
        "expired",
        "wrong-scope",
        "wrong-subject",
        "same-person",
        "agent",
        "not-native",
        "not-distinct",
        "revoked",
        "changed-heads",
        "absent",
        "omitted-fail",
        "stale-label-fail",
        "expired-negative",
        "revoked-negative",
        "foreign-negative",
        "old-head-negative",
    ] {
        let principals = [
            HostPrincipal {
                principal_id: "alice",
                issuer: "directory",
                subject: "alice",
                classification: PrincipalClass::Human,
            },
            HostPrincipal {
                principal_id: "bob",
                issuer: "directory",
                subject: if case == "same-person" {
                    "alice"
                } else {
                    "bob"
                },
                classification: if case == "agent" {
                    PrincipalClass::Agent
                } else {
                    PrincipalClass::Human
                },
            },
        ];
        let mut facts = vec![EvidenceAssessment {
            evidence: &decision,
            subject_digest: if case == "wrong-subject" {
                &wrong_scope
            } else {
                graph_doc.raw_sha256()
            },
            obligation_id: "human",
            method: "independent_human",
            graph_digest: graph_doc.raw_sha256(),
            traversal_digest: traversal_doc.raw_sha256(),
            policy_digest: policy.raw_sha256(),
            scope_canonical_sha256: if case == "wrong-scope" {
                &wrong_scope
            } else {
                &scope
            },
            gap_ids: &human_gaps,
            selector_ids: &[],
            outcome: EvidenceOutcome::Pass,
            basis: if case == "not-native" {
                EvidenceBasis::QualifiedValidation
            } else {
                EvidenceBasis::AuthenticatedNativeDecision
            },
            evaluated_at_micros: now - 1_000_000,
            expires_at_micros: if case == "expired" {
                now
            } else {
                now + 1_000_000
            },
            revoked: case == "revoked",
            current_heads: case != "changed-heads",
            submitted_by: None,
            principals: &principals,
            distinct_people_established: case != "not-distinct",
            submitter_separation_established: false,
        }];
        let negative = json!({"kind":"evidence","record_id":"native-fail","revision":1,"format":"native-vote/1","digest":sha256_digest(b"native-fail")});
        let mut current = risk.clone();
        if case == "stale-label-fail" {
            current["compensating_evidence"] = json!([{
                "evidence_id":"negative","artifact":negative,"method":"independent_assessment",
                "gap_ids":gap_ids,"obligation_ids":["human"],"selector_ids":[],
                "coverage":"Exact negative decision","limitations":"Native fact remains authoritative","freshness":"stale"
            }]);
            current["obligations"][0]["evidence_ids"] = json!(["negative"]);
        }
        if matches!(
            case,
            "omitted-fail"
                | "stale-label-fail"
                | "expired-negative"
                | "revoked-negative"
                | "foreign-negative"
                | "old-head-negative"
        ) {
            facts.push(EvidenceAssessment {
                evidence: &negative,
                subject_digest: graph_doc.raw_sha256(),
                obligation_id: "human",
                method: "independent_assessment",
                graph_digest: graph_doc.raw_sha256(),
                traversal_digest: traversal_doc.raw_sha256(),
                policy_digest: policy.raw_sha256(),
                scope_canonical_sha256: if case == "foreign-negative" {
                    &wrong_scope
                } else {
                    &scope
                },
                gap_ids: &human_gaps,
                selector_ids: &[],
                outcome: EvidenceOutcome::Fail,
                basis: EvidenceBasis::AuthenticatedNativeDecision,
                evaluated_at_micros: now - 1_000_000,
                expires_at_micros: if case == "expired-negative" {
                    now
                } else {
                    now + 1_000_000
                },
                revoked: case == "revoked-negative",
                current_heads: case != "old-head-negative",
                submitted_by: None,
                principals: &principals,
                distinct_people_established: true,
                submitter_separation_established: false,
            });
        }
        let current_doc = document(Kind::Risk, &current)?;
        let evaluator = RiskEvaluator::new(
            &risk["evaluator"]["implementation"],
            &risk["evaluator"]["rules"],
            &risk["evaluator"]["configuration"],
            "2026-10-24T00:00:10Z",
            if case == "absent" { &[] } else { &facts },
        )
        .unwrap();
        let result = evaluator
            .assess(
                &graph,
                &checked,
                &current_doc,
                &policy,
                &sources,
                &mut budget(),
            )
            .unwrap();
        assert_eq!(
            result.required_obligations_satisfied,
            matches!(
                case,
                "valid"
                    | "expired-negative"
                    | "revoked-negative"
                    | "foreign-negative"
                    | "old-head-negative"
            ),
            "{case}: {result:?}"
        );
        if matches!(case, "omitted-fail" | "stale-label-fail") {
            assert_eq!(result.obligations[0].disposition, "unmet");
        }
        assert_eq!(result.authority, "not_established");
    }
    // Bind risk and policy to the replacement graph, but keep the genuine old
    // traversal analysis. Neither repeated occurrence IDs nor matching counts
    // transfer review credit; missing frontier targets must never panic.
    for case in ["revision", "foreign-graph", "missing-frontier-targets"] {
        let mut replacement = graph_doc.value().clone();
        replacement["revision"] = json!(2);
        if case == "foreign-graph" {
            replacement["record_id"] = json!("different-graph");
        }
        if case == "missing-frontier-targets" {
            replacement["nodes"] = json!([replacement["nodes"][2]]);
            replacement["units"] = json!([replacement["units"][2]]);
            replacement["edges"] = json!([]);
            replacement["mappings"] = json!([]);
            replacement["closure"]["declaration"] = json!("declared_complete");
            replacement["closure"]["unknown_dependencies"] = json!([]);
            replacement["closure"]["extraction_limits"] = json!([]);
        }
        let replacement_doc = document(Kind::Graph, &replacement)?;
        let replacement_graph = Graph::new(&replacement_doc, &mut budget()).unwrap();
        let mut replacement_policy = policy_value.clone();
        replacement_policy["graph_digest"] = json!(replacement_doc.raw_sha256());
        let replacement_policy = policy_view(&replacement_policy).unwrap();
        let mut replacement_risk = risk.clone();
        replacement_risk["graph"]["record_id"] = replacement["record_id"].clone();
        replacement_risk["graph"]["revision"] = replacement["revision"].clone();
        replacement_risk["graph"]["digest"] = json!(replacement_doc.raw_sha256());
        replacement_risk["policy"]["digest"] = json!(replacement_policy.raw_sha256());
        let replacement_risk = document(Kind::Risk, &replacement_risk)?;
        let evaluator = RiskEvaluator::new(
            &risk["evaluator"]["implementation"],
            &risk["evaluator"]["rules"],
            &risk["evaluator"]["configuration"],
            "2026-10-24T00:00:10Z",
            &[],
        )
        .unwrap();
        let error = evaluator
            .assess(
                &replacement_graph,
                &checked,
                &replacement_risk,
                &replacement_policy,
                &sources,
                &mut budget(),
            )
            .unwrap_err();
        assert_eq!(code(error), "traversal_graph_mismatch", "{case}");
    }
    for (kind, expected) in [
        ("node", "dangling_reference"),
        ("edge", "dangling_frontier_edge"),
    ] {
        let mut damaged = graph
            .analyze_traversal(&traversal_doc, &sources, &mut budget())
            .unwrap();
        damaged.frontier.insert(Frontier {
            root_id: "summary",
            target_kind: kind,
            target_id: "absent",
            reason: "missing",
        });
        let evaluator = RiskEvaluator::new(
            &risk["evaluator"]["implementation"],
            &risk["evaluator"]["rules"],
            &risk["evaluator"]["configuration"],
            "2026-10-24T00:00:10Z",
            &[],
        )
        .unwrap();
        let risk_doc = document(Kind::Risk, &risk)?;
        let error = evaluator
            .assess(
                &graph,
                &damaged,
                &risk_doc,
                &policy,
                &sources,
                &mut budget(),
            )
            .unwrap_err();
        assert_eq!(code(error), expected);
    }
    Ok(())
}
