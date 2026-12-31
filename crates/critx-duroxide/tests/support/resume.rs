//! Seed the lost-reply boundary, then publish recovery through the normal PG publisher.
#![allow(clippy::unwrap_used, clippy::expect_used)]
mod connection;
#[path = "../../../critx-runners/tests/support/mod.rs"]
mod support;
use super::*;
use crate::{NativeSelection, budget::Agreement};
use critx_runners::engine::CompiledPlan;
use critx_state::ledger::permission_scope;
use std::sync::Arc;

struct ResumeHost(RunContext);
impl NativeActivities for ResumeHost {
    fn now_ms(&self) -> u64 {
        81
    }
    fn context(&self, attempt: &str) -> Result<RunContext> {
        let c = &self.0;
        assert_eq!(attempt, c.plan.plan().attempt);
        Ok(RunContext {
            plan: c.plan.clone(),
            registry: c.registry.clone(),
            runtime: c.runtime.clone(),
            governance: c.governance.clone(),
            preferences: c.preferences.clone(),
            gates: c.gates.clone(),
            read: c.read.clone(),
            observe: c.observe.clone(),
            admit: c.admit.clone(),
            execute: c.execute.clone(),
            sources: c.sources.clone(),
        })
    }
    fn activity(&self, _: &str) -> Option<Arc<dyn NativeActivity>> {
        panic!("collecting a previously completed run must not dispatch an effect")
    }
}

#[tokio::test]
#[ignore = "requires an isolated loopback PostgreSQL database"]
async fn expired_durable_round_reopens_collects_and_retires()
-> Result<(), Box<dyn std::error::Error>> {
    let schema = format!(
        "{}_resume_{}",
        std::env::var("CRITX_DUROXIDE_TEST_PG_SCHEMA")?,
        std::process::id()
    );
    let select = || {
        NativeSelection::new(
            connection::fixture_url(),
            schema.clone(),
            Digest::from_bytes(b"resume-binding"),
            Digest::from_bytes(b"resume-history"),
            "ledger".into(),
            "examination".into(),
            10,
        )
    };
    let selection = select()?;
    let mut f = support::Fixture::new();
    f.plan.provider = selection.identity().clone();
    f.runtime.provider = f.plan.provider.clone();
    f.plan.expires_at_ms = 80;
    f.plan.authority.expires_at_ms = 70;
    f.grant(Permission::Admit, 1000);
    f.grant(Permission::Execute, 1000);
    let actor = f.actor();
    let registry = f.registry();
    let original = f.compile(&registry)?;
    let digest = original.binding().digest.clone();
    let cap = |p| {
        f.governance
            .authorize(&actor, &original.required_scope(p), 10)
    };
    let (admit, execute, read, observe) = (
        cap(Permission::Admit)?,
        cap(Permission::Execute)?,
        cap(Permission::Read)?,
        cap(Permission::Observe)?,
    );
    let manage = f.governance.authorize(
        &actor,
        &permission_scope(
            "examination",
            "ledger",
            &f.runtime.provider,
            None,
            Permission::Manage,
        ),
        10,
    )?;
    let auth = selection.bootstrap_authority(&f.governance, &manage, 10)?;
    let provider = OpenProvider::bootstrap(selection, auth, &f.governance, 10).await?;
    let completed = f.result("a", true);
    let mut op = original.admission().initial(&admit, 10)?;
    let a = op.activities.get_mut("a").unwrap();
    a.state = ExecutionState::Unknown;
    a.reconciliation = ReconciliationState::Required;
    a.delivery = 1;
    a.admitted_fence = 1;
    a.fence = 2;
    a.started_at_ms = Some(11);
    a.atomic_deadline_ms = Some(70);
    a.authority_binding = Some(execute.binding().clone());
    derive_operation(&mut op)?;
    let mut agreement = Agreement::new(op.attempt.clone(), digest.clone());
    for id in op.activities.keys() {
        agreement
            .activities
            .insert(id.clone(), crate::budget::ENGINE_HOLD);
    }
    let snap = LedgerSnapshot {
        format: execution::FORMAT.into(),
        store: f.plan.ledger.clone(),
        mission: f.plan.authority.mission.clone(),
        provider: f.plan.provider.clone(),
        revision: 4,
        parent: Some(Digest::from_bytes(b"previous snapshot")),
        next_fence: 2,
        last_request: "recover".into(),
        last_scope: observe.scope().clone(),
        intent: Digest::from_bytes(b"lost-reply"),
        operations: BTreeMap::from([(op.attempt.clone(), op)]),
    };
    let body = state::encode(&snap)?;
    let mut tx = provider.provider.pool().begin().await?;
    sqlx::query(&format!(
        "INSERT INTO {schema}.critx_ledger VALUES ('ledger',4,$1,$2)"
    ))
    .bind(Digest::from_bytes(&body).as_str())
    .bind(body)
    .execute(&mut *tx)
    .await?;
    for (r, b) in original.admission().journal_objects() {
        sqlx::query(&format!(
            "INSERT INTO {schema}.critx_objects VALUES ($1,$2) ON CONFLICT DO NOTHING"
        ))
        .bind(r.digest.as_str())
        .bind(b)
        .execute(&mut *tx)
        .await?;
    }
    sqlx::query(&format!("INSERT INTO {schema}.critx_outbox(instance,binding,phase,payload,budget) VALUES ('original',$1,'acknowledged','original',$2)"))
        .bind(digest.as_str().as_bytes()).bind(agreement.encode()?).execute(&mut *tx).await?;
    tx.commit().await?;
    drop(original);
    drop(provider);
    f.held
        .retain(|(r, _)| r.id != "plan.json" && !r.id.starts_with("catalog/"));
    let reopened = OpenProvider::open(select()?).await?;
    let limits = Default::default();
    let now = 81;
    assert!(reopened.inspect(&f.governance, &read, now).await.is_err());
    let wrong = Digest::from_bytes(b"other plan");
    let other_read = f.governance.authorize(
        &actor,
        &permission_scope(
            "examination",
            "ledger",
            &f.runtime.provider,
            Some(&wrong),
            Permission::Read,
        ),
        now,
    )?;
    assert!(
        reopened
            .reopen_admission("attempt", &wrong, &f.governance, &other_read, now, &limits)
            .await
            .is_err()
    );
    assert!(
        reopened
            .reopen_admission("attempt", &digest, &f.governance, &other_read, now, &limits)
            .await
            .is_err()
    );
    let writer = reopened.lock().await?;
    let admission = tokio::time::timeout(
        std::time::Duration::from_secs(3),
        reopened.reopen_admission("attempt", &digest, &f.governance, &read, now, &limits),
    )
    .await??;
    drop(writer);
    let plan = CompiledPlan::compile_admission(
        admission,
        &limits,
        &f.sources(),
        &registry,
        &f.runtime,
        &f.plan.semantic_preferences,
        &f.governance,
        now,
    )?;
    let host = ResumeHost(RunContext {
        plan: Arc::new(plan),
        registry: Arc::new(registry),
        runtime: Arc::new(f.runtime),
        preferences: f.plan.semantic_preferences,
        governance: Arc::new(f.governance),
        gates: Arc::from([]),
        sources: Arc::from([]),
        admit,
        execute,
        read,
        observe,
    });
    let c = &host.0;
    assert!(c.recheck(Permission::Execute, &c.execute, now).is_err());
    settle(
        &reopened,
        &host,
        c,
        "a",
        2,
        NativeSettlement {
            reconcile: true,
            source: execution::effect::ObserverMechanism::Handler {
                capability: c.plan.plan().stages[0].capability.clone(),
            },
            outcome: ActivityOutcome::Run {
                record: completed,
                completed_at_ms: Some(12),
                artifacts: vec![],
            },
        },
    )
    .await?;
    retire_expired(&reopened, &host, c).await?;
    let op = reopened
        .observe_operation("attempt", &digest, &c.governance, &c.observe, now)
        .await?;
    assert!(op.state.terminal());
    assert_eq!(op.activities["a"].state, ExecutionState::Succeeded);
    for id in ["b", "c"] {
        assert_eq!(op.activities[id].state, ExecutionState::Skipped);
        assert_eq!(op.activities[id].delivery, 0);
    }
    Ok(())
}
