#![allow(clippy::unwrap_used, clippy::panic)]
#[path = "support/store_parent.rs"]
mod store_parent;
use critx_protocol::review::Review;
use critx_state::review::ReviewContext;
use critx_state::{Error, governance::*, records::*, review::ReviewStore, store::*};
use critx_wire::Digest;

const REVIEW: &[u8] = include_bytes!("../../critx-review/tests/fixtures/review-r1.json");

struct HostPolicy;
impl ReviewContext for HostPolicy {
    fn check(
        &self,
        review: &Review,
        bytes: &[u8],
        actor: &str,
        mission: &str,
    ) -> critx_state::Result<std::collections::BTreeMap<String, Digest>> {
        if bytes != REVIEW
            || review.work_id != mission
            || !review.actors.iter().any(|a| a.user == actor)
        {
            return Err(Error::Denied);
        }
        Ok(std::collections::BTreeMap::new())
    }
}

#[test]
fn declaration_persistence_requires_exact_host_admission_and_current_native_capability() {
    let path = store_parent::fixture().unwrap();
    let trust = HostTrust::default();
    trust
        .enroll("reviewer", Some("human-reviewer"), 1000, 1)
        .unwrap();
    let actor = trust.authenticate("reviewer", 1, 10, 1, 1).unwrap();
    let mut g = Governance::initialize("delivery", &actor, trust.clone(), 10).unwrap();
    let bytes = REVIEW;
    let binding = DecisionBinding {
        mission_revision: 1,
        artifact: Digest::from_bytes(bytes),
        action: Action::Review,
        destination: None,
        policy_generation: 1,
        entity_generation: 1,
    };
    g.set_gate(
        &actor,
        Gate {
            id: "review-gate".into(),
            selector: Selector::Principal {
                id: "reviewer".into(),
            },
            binding,
            author: "reviewer".into(),
            separate_author: false,
            require_ai_evidence: true,
        },
        10,
    )
    .unwrap();
    let gate = g.mission().gates["review-gate"].clone();
    let binding = gate.binding.clone();
    let actor = trust
        .authenticate(
            "reviewer",
            1,
            10,
            g.mission().policy_generation,
            g.mission().entity_generation,
        )
        .unwrap();
    let incomplete = br#"{"format":"critx.review/1","subject":"reviewed originals"}"#;
    let mut invalid = binding.clone();
    invalid.artifact = Digest::from_bytes(incomplete);
    assert!(matches!(
        trust.attest_semantic_review(
            &g,
            &actor,
            &HostPolicy,
            incomplete,
            invalid,
            Digest::from_bytes(b"test evaluator"),
            Digest::from_bytes(b"test config"),
            10,
            11,
        ),
        Err(Error::Refusal(e)) if e.code == critx_wire::Code::MalformedInput
    ));
    // The test host explicitly attests this synthetic declaration admission. It
    // neither represents a production B12 analysis nor changes its blocking frontier.
    let admission = trust
        .attest_semantic_review(
            &g,
            &actor,
            &HostPolicy,
            bytes,
            binding.clone(),
            Digest::from_bytes(b"test evaluator"),
            Digest::from_bytes(b"test config"),
            10,
            11,
        )
        .unwrap();
    let vote = g
        .approve(
            &actor,
            &gate,
            Validity {
                not_before: 0,
                expires: 1000,
                revoked: false,
            },
            10,
        )
        .unwrap();
    assert!(
        !g.evaluate_gate(&gate, std::slice::from_ref(&vote), None, 10)
            .unwrap()
    );
    let evidence = trust
        .attest_gate_evidence(&g, &admission, &gate, 10, 11)
        .unwrap();
    assert!(
        g.evaluate_gate(&gate, std::slice::from_ref(&vote), Some(&evidence), 10)
            .unwrap()
    );
    assert!(
        !g.evaluate_gate(&gate, &[vote], Some(&evidence), 11)
            .unwrap()
    );
    let scope = Scope {
        mission: "delivery".into(),
        resource: "review-state".into(),
        action: Action::Review,
        destination: None,
        artifact: Some(binding.artifact.clone()),
    };
    let cap = g.authorize(&actor, &scope, 10).unwrap();
    let mut store = ReviewStore::open(&path, "review-state").unwrap();
    let prepared = store
        .prepare_decision("decision", None, bytes, &admission, &cap, &g, 10)
        .unwrap();
    let mut native = FileStore::open(&path, "review-state", StoreKind::Review).unwrap();
    assert!(matches!(
        native.commit(prepared.request(&g, 11)),
        Err(Error::Denied)
    ));
    let receipt = match native.commit(prepared.request(&g, 10)).unwrap() {
        Publication::Published(r) => r,
        _ => panic!(),
    };
    assert_eq!(
        store.read(&receipt.head).unwrap().decisions["decision"].actor,
        "reviewer"
    );
    assert!(matches!(
        native.commit(prepared.request(&g, 10)).unwrap(),
        Publication::Replayed(_)
    ));
    let changed = b"changed originals";
    assert!(
        store
            .prepare_decision(
                "changed",
                Some(&receipt.head),
                changed,
                &admission,
                &cap,
                &g,
                10
            )
            .is_err()
    );
    let other = HostTrust::default();
    other
        .enroll("reviewer", Some("human-reviewer"), 1000, 1)
        .unwrap();
    assert!(
        other
            .attest_semantic_review(
                &g,
                &actor,
                &HostPolicy,
                bytes,
                binding,
                Digest::from_bytes(b"e"),
                Digest::from_bytes(b"c"),
                10,
                11
            )
            .is_err()
    );
    trust.revoke("reviewer").unwrap();
    assert!(
        store
            .commit_decision(
                "revoked",
                Some(&receipt.head),
                bytes,
                &admission,
                &cap,
                &g,
                10
            )
            .is_err()
    );
    drop(native);
    drop(store);
    path.close().unwrap();
}
