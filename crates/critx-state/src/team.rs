//! Private Casbin instance: no caller model, matcher registration or disable switch.
use crate::records::{Effect, Mission, PrincipalKind, Scope, Subject};
use crate::{Error, Result};
use casbin::{CoreApi, DefaultModel, Enforcer, Model, NullAdapter};
use critx_wire::{Digest, canonical_json_bytes};
use std::{
    future::Future,
    task::{Context, Poll, Waker},
};

pub const MODEL: &str = include_str!("team-model.conf");
pub fn model_digest() -> Digest {
    Digest::from_bytes(MODEL.as_bytes())
}
static MODEL_TEMPLATE: std::sync::LazyLock<Option<DefaultModel>> =
    std::sync::LazyLock::new(|| ready(DefaultModel::from_str(MODEL)).ok());

pub(crate) fn enforce(
    m: &Mission,
    principal: &str,
    scope: &Scope,
    now: u64,
    owner_allow: bool,
) -> Result<bool> {
    let mut model = MODEL_TEMPLATE.as_ref().ok_or(Error::Indeterminate)?.clone();
    let object = Digest::from_bytes(&canonical_json_bytes(scope)?).into_string();
    let subject = format!("principal:{principal}");
    if owner_allow {
        model.add_policy(
            "p",
            "p",
            vec![
                subject.clone(),
                m.id.clone(),
                object.clone(),
                "access".into(),
                "allow".into(),
            ],
        );
    }
    for p in m
        .principals
        .values()
        .filter(|p| p.active && p.kind == PrincipalKind::Human)
    {
        if let Some(member) = m.memberships.get(&p.id).filter(|v| v.validity.current(now)) {
            for role in &member.roles {
                model.add_policy(
                    "g",
                    "g",
                    vec![
                        format!("principal:{}", p.id),
                        format!("role:{role}"),
                        m.id.clone(),
                    ],
                );
            }
        }
    }
    for g in m.grants.values().filter(|g| {
        g.scope == *scope
            && g.validity.current(now)
            && g.policy_generation == m.policy_generation
            && g.entity_generation == m.entity_generation
    }) {
        let sub = match &g.subject {
            Subject::Principal(p) => format!("principal:{p}"),
            Subject::Role(r) => format!("role:{r}"),
        };
        model.add_policy(
            "p",
            "p",
            vec![
                sub,
                m.id.clone(),
                object.clone(),
                "access".into(),
                match g.effect {
                    Effect::Allow => "allow",
                    Effect::Deny => "deny",
                }
                .into(),
            ],
        );
    }
    // With owned DefaultModel + NullAdapter, new_raw is an in-memory ready future.
    // An upstream change that starts yielding holds authorization, never blocks a
    // runtime or creates an implicit IO/executor dependency.
    let future = Enforcer::new_raw(model, NullAdapter);
    let mut future = std::pin::pin!(future);
    let mut context = Context::from_waker(Waker::noop());
    let mut enforcer = match future.as_mut().poll(&mut context) {
        Poll::Ready(Ok(v)) => v,
        _ => return Err(Error::Indeterminate),
    };
    enforcer
        .build_role_links()
        .map_err(|_| Error::Indeterminate)?;
    if !enforcer.is_enabled() {
        return Err(Error::Indeterminate);
    }
    enforcer
        .enforce((subject, m.id.clone(), object, "access"))
        .map_err(|_| Error::Indeterminate)
}

fn ready<T>(future: impl Future<Output = casbin::Result<T>>) -> Result<T> {
    let mut future = std::pin::pin!(future);
    let mut context = Context::from_waker(Waker::noop());
    match future.as_mut().poll(&mut context) {
        Poll::Ready(Ok(value)) => Ok(value),
        _ => Err(Error::Indeterminate),
    }
}
