#![allow(clippy::unwrap_used)]
#[path = "support/store_parent.rs"]
mod store_parent;
use critx_state::records::{Action, Effect, Grant, Scope, Subject, Validity};
use critx_state::{
    governance::{Governance, HostTrust},
    store::{FileStore, StateStore, StoreKind},
};
fn scope(action: Action) -> Scope {
    Scope {
        mission: "mission".into(),
        resource: "workspace".into(),
        action,
        destination: None,
        artifact: None,
    }
}
#[test]
fn continuous_native_lease_stops_at_disjoint_deny_interval_and_enrollment_expiry() {
    // Workflow uses milliseconds, including the interval handed to authorize_until.
    let trust = HostTrust::default();
    trust.enroll("owner", Some("human"), 100_000, 1).unwrap();
    let actor = trust.authenticate("owner", 1, 1_000, 1, 1).unwrap();
    let mut g = Governance::initialize("mission", &actor, trust.clone(), 1_000).unwrap();
    g.issue_grant(
        &actor,
        Grant {
            id: "bounded-deny".into(),
            issuer: "owner".into(),
            subject: Subject::Principal("owner".into()),
            scope: scope(Action::Review),
            effect: Effect::Deny,
            validity: Validity {
                not_before: 20_000,
                expires: 30_000,
                revoked: false,
            },
            policy_generation: 1,
            entity_generation: 1,
        },
        1_000,
    )
    .unwrap();
    let actor = trust
        .authenticate(
            "owner",
            1,
            1_000,
            g.mission().policy_generation,
            g.mission().entity_generation,
        )
        .unwrap();
    assert!(g.authorize(&actor, &scope(Action::Review), 1_000).is_ok());
    assert!(g.authorize(&actor, &scope(Action::Review), 40_000).is_ok());
    assert!(
        g.authorize_until(&actor, &scope(Action::Review), 1_000, 40_000)
            .is_err()
    );
    assert!(
        g.authorize_until(&actor, &scope(Action::Review), 1_000, 20_000)
            .is_ok()
    );
    assert!(
        g.authorize_until(&actor, &scope(Action::Review), 20_000, 21_000)
            .is_err()
    );
    assert!(
        g.authorize_until(&actor, &scope(Action::Review), 30_000, 100_000)
            .is_ok()
    );
    assert!(
        g.authorize_until(&actor, &scope(Action::Review), 30_000, 100_001)
            .is_err()
    );
    trust.revoke("owner").unwrap();
    assert!(
        g.authorize_until(&actor, &scope(Action::Review), 30_000, 40_000)
            .is_err()
    );
}
#[test]
fn coupled_native_snapshot_requires_exact_review_scope_not_other_native_write_authority() {
    let root = store_parent::fixture().unwrap();
    let trust = HostTrust::default();
    trust.enroll("owner", Some("human"), 100_000, 1).unwrap();
    let actor = trust.authenticate("owner", 1, 1_000, 1, 1).unwrap();
    let g = Governance::initialize("mission", &actor, trust, 1_000).unwrap();
    let store = FileStore::open(&root, "workspace", StoreKind::ReviewModel).unwrap();
    let read = g.authorize(&actor, &scope(Action::Read), 1_000).unwrap();
    assert!(store.review_model_transaction(|publish|publish(&read,&g,1_000),|_|Ok((Some(serde_json::json!({"state":"authored","head":"bound","receipt":"same snapshot"})),()))).is_err());
    assert!(store.head().unwrap().is_none());
    let review = g.authorize(&actor, &scope(Action::Review), 1_000).unwrap();
    let value = serde_json::json!({"state":"authored","head":"bound","receipt":"same snapshot"});
    store
        .review_model_transaction(
            |publish| publish(&review, &g, 1_000),
            |_| Ok((Some(value.clone()), ())),
        )
        .unwrap();
    let head = store.head().unwrap().unwrap();
    let reopened = FileStore::open(&root, "workspace", StoreKind::ReviewModel).unwrap();
    let authorization_called = std::cell::Cell::new(false);
    let (readback, publication) = reopened
        .review_model_transaction(
            |_| {
                authorization_called.set(true);
                Err(critx_state::Error::Denied)
            },
            |held| Ok((None, held.cloned())),
        )
        .unwrap();
    assert!(
        !authorization_called.get(),
        "read cannot invoke mutation authorization"
    );
    assert_eq!(readback, Some(value));
    assert!(publication.is_none());
    assert_eq!(reopened.head().unwrap(), Some(head));
    root.close().unwrap();
}
