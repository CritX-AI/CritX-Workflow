#![cfg(feature = "multi-user")]
#![allow(clippy::unwrap_used)]
use critx_state::{Error, governance::*, records::*};
use critx_wire::Digest;
use std::collections::BTreeSet;
fn valid() -> Validity {
    Validity {
        not_before: 0,
        expires: 1000,
        revoked: false,
    }
}
fn fresh(t: &HostTrust, g: &Governance, p: &str) -> AuthenticatedPrincipal {
    t.authenticate(
        p,
        1,
        10,
        g.mission().policy_generation,
        g.mission().entity_generation,
    )
    .unwrap()
}
fn setup() -> (HostTrust, Governance) {
    let t = HostTrust::default();
    t.enroll("owner", Some("human-owner"), 1000, 1).unwrap();
    let a = t.authenticate("owner", 1, 10, 1, 1).unwrap();
    let mut g = Governance::initialize("mission", &a, t.clone(), 10).unwrap();
    g.enable_team(&a, 10).unwrap();
    let a = fresh(&t, &g, "owner");
    g.define_role(&a, "reviewer", 10).unwrap();
    for (p, h) in [
        ("one", "same-human"),
        ("two", "same-human"),
        ("three", "other-human"),
    ] {
        t.enroll(p, Some(h), 1000, 1).unwrap();
        let a = fresh(&t, &g, "owner");
        g.add_principal(
            &a,
            Principal {
                id: p.into(),
                kind: PrincipalKind::Human,
                human: Some(h.into()),
                active: true,
                generation: 1,
            },
            10,
        )
        .unwrap();
        let a = fresh(&t, &g, "owner");
        g.set_membership(
            &a,
            Membership {
                principal: p.into(),
                roles: BTreeSet::from(["reviewer".into()]),
                validity: valid(),
            },
            10,
        )
        .unwrap();
    }
    (t, g)
}
fn scope(action: Action) -> Scope {
    Scope {
        mission: "mission".into(),
        resource: "gate".into(),
        action,
        destination: None,
        artifact: Some(Digest::from_bytes(b"exact file set")),
    }
}
fn grant(id: &str, subject: Subject, effect: Effect, scope: Scope) -> Grant {
    Grant {
        id: id.into(),
        issuer: "owner".into(),
        subject,
        scope,
        effect,
        validity: valid(),
        policy_generation: 0,
        entity_generation: 0,
    }
}
#[test]
fn casbin_defaults_deny_and_deny_overrides_owner_allow() {
    let (t, mut g) = setup();
    let p = fresh(&t, &g, "one");
    assert!(matches!(
        g.authorize(&p, &scope(Action::Read), 10),
        Err(Error::Denied)
    ));
    let a = fresh(&t, &g, "owner");
    g.issue_grant(
        &a,
        grant(
            "deny-owner",
            Subject::Principal("owner".into()),
            Effect::Deny,
            scope(Action::Read),
        ),
        10,
    )
    .unwrap();
    let a = fresh(&t, &g, "owner");
    assert!(matches!(
        g.authorize(&a, &scope(Action::Read), 10),
        Err(Error::Denied)
    ));
    assert!(g.authorize(&a, &scope(Action::ArchiveRead), 10).is_ok());
    assert_eq!(
        critx_state::team::model_digest(),
        Digest::from_bytes(critx_state::team::MODEL.as_bytes())
    );
}
#[test]
fn role_grant_uses_current_membership_policy_and_revocation() {
    let (t, mut g) = setup();
    let a = fresh(&t, &g, "owner");
    g.issue_grant(
        &a,
        grant(
            "allow-role",
            Subject::Role("reviewer".into()),
            Effect::Allow,
            scope(Action::Read),
        ),
        10,
    )
    .unwrap();
    let p = fresh(&t, &g, "one");
    let cap = g.authorize(&p, &scope(Action::Read), 10).unwrap();
    let a = fresh(&t, &g, "owner");
    g.set_membership(
        &a,
        Membership {
            principal: "one".into(),
            roles: BTreeSet::new(),
            validity: valid(),
        },
        10,
    )
    .unwrap();
    assert!(matches!(
        g.recheck(&cap, &scope(Action::Read), 10),
        Err(Error::StaleAuthorization)
    ));
    let p = fresh(&t, &g, "one");
    assert!(g.authorize(&p, &scope(Action::Read), 10).is_err());
    let a = fresh(&t, &g, "owner");
    g.revoke_grant(&a, "allow-role", 10).unwrap();
    let p = fresh(&t, &g, "two");
    assert!(g.authorize(&p, &scope(Action::Read), 10).is_err());
}
#[test]
fn distinct_human_quorum_does_not_count_two_accounts_or_duplicate_votes() {
    let (t, mut g) = setup();
    let a = fresh(&t, &g, "owner");
    g.issue_grant(
        &a,
        grant(
            "review",
            Subject::Role("reviewer".into()),
            Effect::Allow,
            scope(Action::Review),
        ),
        10,
    )
    .unwrap();
    let b = DecisionBinding {
        mission_revision: g.mission().revision,
        artifact: Digest::from_bytes(b"exact file set"),
        action: Action::Review,
        destination: None,
        policy_generation: g.mission().policy_generation,
        entity_generation: g.mission().entity_generation,
    };
    let gate = Gate {
        id: "gate".into(),
        selector: Selector::Role {
            id: "reviewer".into(),
            distinct_humans: 2,
        },
        binding: b,
        author: "owner".into(),
        separate_author: true,
        require_ai_evidence: false,
    };
    let owner = fresh(&t, &g, "owner");
    g.set_gate(&owner, gate, 10).unwrap();
    let gate = g.mission().gates["gate"].clone();
    let p = fresh(&t, &g, "one");
    let q = fresh(&t, &g, "two");
    let r = fresh(&t, &g, "three");
    let pv = g.approve(&p, &gate, valid(), 10).unwrap();
    let qv = g.approve(&q, &gate, valid(), 10).unwrap();
    let rv = g.approve(&r, &gate, valid(), 10).unwrap();
    assert!(
        !g.evaluate_gate(&gate, &[pv.clone(), pv.clone(), qv.clone()], None, 10)
            .unwrap()
    );
    assert!(
        g.evaluate_gate(&gate, &[pv.clone(), qv, rv.clone()], None, 10)
            .unwrap()
    );
    t.revoke("three").unwrap();
    assert!(!g.evaluate_gate(&gate, &[pv, rv], None, 10).unwrap());
    let mut authored = gate;
    authored.author = "two".into();
    authored.selector = Selector::Role {
        id: "reviewer".into(),
        distinct_humans: 1,
    };
    let owner = fresh(&t, &g, "owner");
    g.set_gate(&owner, authored, 10).unwrap();
    let authored = g.mission().gates["gate"].clone();
    let p = fresh(&t, &g, "one");
    assert!(
        !g.evaluate_gate(
            &authored,
            &[g.approve(&p, &authored, valid(), 10).unwrap()],
            None,
            10
        )
        .unwrap()
    );
}
#[test]
fn owner_cannot_self_escalate_and_last_owner_removal_holds() {
    let (t, mut g) = setup();
    let a = fresh(&t, &g, "owner");
    assert!(
        g.set_membership(
            &a,
            Membership {
                principal: "owner".into(),
                roles: BTreeSet::from(["owner".into(), "reviewer".into()]),
                validity: valid()
            },
            10
        )
        .is_err()
    );
    assert!(
        g.set_membership(
            &a,
            Membership {
                principal: "owner".into(),
                roles: BTreeSet::new(),
                validity: valid()
            },
            10
        )
        .is_err()
    );
    assert!(g.deactivate(&a, "owner", 10).is_err());
    assert_eq!(g.mission().owners(10).count(), 1);
}

#[test]
fn last_owner_cannot_expire_and_finite_transfer_becomes_durable_across_reload() {
    let (t, mut g) = setup();
    let owner = fresh(&t, &g, "owner");
    let before = g.mission().clone();
    let mut finite = before.memberships["owner"].clone();
    finite.validity.expires = 11;
    assert!(g.set_membership(&owner, finite, 10).is_err());
    assert_eq!(*g.mission(), before);
    let mut malformed = before.clone();
    malformed
        .memberships
        .get_mut("owner")
        .unwrap()
        .validity
        .expires = 11;
    assert!(malformed.validate_at(10, true).is_err());
    assert!(Governance::from_committed(malformed, t.clone(), 10).is_err());
    let replacement = fresh(&t, &g, "one");
    assert_eq!(g.mission().memberships["one"].validity.expires, 1000);
    g.transfer_owner(&owner, &replacement, 10).unwrap();
    assert_eq!(g.mission().memberships["one"].validity.expires, u64::MAX);
    let durable: Mission = decode(&encode(g.mission()).unwrap()).unwrap();
    let loaded = Governance::from_committed(durable, t.clone(), 2000).unwrap();
    assert!(loaded.mission().owners(2000).any(|p| p.id == "one"));
    // Membership durability never extends an enrolled credential's expiry.
    assert!(
        t.authenticate(
            "one",
            1,
            2000,
            loaded.mission().policy_generation,
            loaded.mission().entity_generation
        )
        .is_err()
    );
    t.enroll("one", Some("same-human"), 5000, 2).unwrap();
    let replacement = t
        .authenticate(
            "one",
            2,
            2000,
            loaded.mission().policy_generation,
            loaded.mission().entity_generation,
        )
        .unwrap();
    assert!(
        loaded
            .authorize(&replacement, &scope(Action::Govern), 2000)
            .is_ok()
    );
}

#[test]
fn stable_human_alias_cannot_self_grant_or_self_assign_a_granted_role() {
    let (t, mut g) = setup();
    t.enroll("owner-alias", Some("human-owner"), 1000, 1)
        .unwrap();
    let owner = fresh(&t, &g, "owner");
    g.add_principal(
        &owner,
        Principal {
            id: "owner-alias".into(),
            kind: PrincipalKind::Human,
            human: Some("human-owner".into()),
            active: true,
            generation: 0,
        },
        10,
    )
    .unwrap();
    for (role_id, action) in [
        ("role-request", Action::RequestExecution),
        ("role-disclose", Action::Disclose),
    ] {
        let owner = fresh(&t, &g, "owner");
        assert!(g.authorize(&owner, &scope(action.clone()), 10).is_err());
        let before = g.mission().clone();
        assert!(matches!(
            g.issue_grant(
                &owner,
                grant(
                    "alias-escalation",
                    Subject::Principal("owner-alias".into()),
                    Effect::Allow,
                    scope(action.clone())
                ),
                10
            ),
            Err(Error::Invalid("self escalation"))
        ));
        assert_eq!(*g.mission(), before);
        g.issue_grant(
            &owner,
            grant(
                role_id,
                Subject::Role("reviewer".into()),
                Effect::Allow,
                scope(action),
            ),
            10,
        )
        .unwrap();
        let owner = fresh(&t, &g, "owner");
        assert!(matches!(
            g.set_membership(
                &owner,
                Membership {
                    principal: "owner-alias".into(),
                    roles: BTreeSet::from(["reviewer".into()]),
                    validity: valid(),
                },
                10
            ),
            Err(Error::Invalid("self escalation"))
        ));
        g.revoke_grant(&owner, role_id, 10).unwrap();
    }
    // A distinct owner may assign a role; the original human still cannot then
    // issue an allow grant to a role containing their other account.
    let owner = fresh(&t, &g, "owner");
    let mut membership = g.mission().memberships["three"].clone();
    membership.roles.insert("owner".into());
    g.set_membership(&owner, membership, 10).unwrap();
    let other = fresh(&t, &g, "three");
    g.set_membership(
        &other,
        Membership {
            principal: "owner-alias".into(),
            roles: BTreeSet::from(["reviewer".into()]),
            validity: valid(),
        },
        10,
    )
    .unwrap();
    for (id, action) in [
        ("alias-request", Action::RequestExecution),
        ("alias-disclose", Action::Disclose),
    ] {
        let owner = fresh(&t, &g, "owner");
        assert!(matches!(
            g.issue_grant(
                &owner,
                grant(
                    id,
                    Subject::Role("reviewer".into()),
                    Effect::Allow,
                    scope(action)
                ),
                10
            ),
            Err(Error::Invalid("self escalation"))
        ));
    }
}

#[test]
fn routine_credential_rotation_preserves_principal_policy_grants() {
    let (t, mut g) = setup();
    let owner = fresh(&t, &g, "owner");
    g.issue_grant(
        &owner,
        grant(
            "read",
            Subject::Principal("one".into()),
            Effect::Allow,
            scope(Action::Read),
        ),
        10,
    )
    .unwrap();
    let owner = fresh(&t, &g, "owner");
    let old = g.authorize(&owner, &scope(Action::Govern), 10).unwrap();
    t.enroll("owner", Some("human-owner"), 2000, 2).unwrap();
    assert!(g.recheck(&old, &scope(Action::Govern), 10).is_err());
    let reader = fresh(&t, &g, "one");
    assert!(g.authorize(&reader, &scope(Action::Read), 10).is_ok());
    t.revoke("owner").unwrap();
    assert!(matches!(
        g.authorize(&reader, &scope(Action::Read), 10),
        Err(Error::Indeterminate)
    ));
}
