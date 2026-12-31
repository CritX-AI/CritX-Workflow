#![allow(
    clippy::expect_used,
    reason = "explicit opt-in isolated fixture assertions"
)]
//! Opt-in checks against an isolated PostgreSQL schema. The capture test creates
//! and seeds the schema; the reopen tests read it without starting a worker.
use critx_duroxide::{NativeSelection, OpenProvider};
use critx_wire::Digest;

#[path = "support/connection.rs"]
mod connection;
use connection::fixture_url;
fn selected(binding: &[u8], history: &[u8]) -> NativeSelection {
    let url = fixture_url();
    let schema =
        std::env::var("CRITX_DUROXIDE_TEST_PG_SCHEMA").expect("explicit isolated fixture schema");
    NativeSelection::new(
        url,
        schema,
        Digest::from_bytes(binding),
        Digest::from_bytes(history),
        "fixture-ledger".into(),
        "fixture-mission".into(),
        10,
    )
    .expect("native isolated selection")
}
#[tokio::test]
#[ignore = "requires separately authorized isolated fixture bootstrap; see README"]
async fn verify_only_reopens_exact_retained_history() {
    let first = OpenProvider::open(selected(
        b"fixture-isolated-native-binding",
        b"fixture-isolated-retained-history",
    ))
    .await
    .expect("qualified fixture open");
    let second = OpenProvider::open(selected(
        b"fixture-isolated-native-binding",
        b"fixture-isolated-retained-history",
    ))
    .await
    .expect("same retained fixture reopen");
    assert_eq!(first.identity(), second.identity());
}
#[tokio::test]
#[ignore = "requires separately authorized isolated fixture bootstrap; see README"]
async fn changed_native_history_or_deployment_cannot_rebind_existing_namespace() {
    assert!(
        OpenProvider::open(selected(
            b"wrong-native-binding",
            b"fixture-isolated-retained-history"
        ))
        .await
        .is_err()
    );
    assert!(
        OpenProvider::open(selected(
            b"fixture-isolated-native-binding",
            b"wrong-retained-history"
        ))
        .await
        .is_err()
    );
}

/// Bootstraps a fresh, explicitly selected namespace. Seed only read-side fixture
/// data: this tests capture consistency, not publication or worker execution.
#[tokio::test]
#[ignore = "requires a fresh isolated PG schema"]
async fn plan_capture_returns_all_and_only_matching_attempts_at_one_revision()
-> Result<(), Box<dyn std::error::Error>> {
    use critx_state::{
        governance::{Governance, HostTrust},
        ledger::{LedgerSnapshot, Permission, permission_scope},
        records,
        runtime::ExecutionState,
    };
    let selection = selected(
        b"fixture-isolated-native-binding",
        b"fixture-isolated-retained-history",
    );
    let provider = selection.identity().clone();
    let trust = HostTrust::default();
    trust.enroll("owner", Some("person"), 100, 1)?;
    let actor = trust.authenticate("owner", 1, 10, 1, 1)?;
    let g = Governance::initialize("fixture-mission", &actor, trust, 10)?;
    let scope = |plan: Option<&Digest>, permission| {
        permission_scope(
            "fixture-mission",
            "fixture-ledger",
            &provider,
            plan,
            permission,
        )
    };
    let manage = g.authorize(&actor, &scope(None, Permission::Manage), 10)?;
    let auth = selection.bootstrap_authority(&g, &manage, 10)?;
    let opened = OpenProvider::bootstrap(selection, auth, &g, 10).await?;
    let mut snap: LedgerSnapshot = records::decode(include_bytes!(
        "../../critx-state/tests/fixtures/execution.json"
    ))?;
    snap.store = "fixture-ledger".into();
    snap.mission = g.mission().id.clone();
    snap.operations
        .get_mut("first")
        .expect("fixture")
        .authority
        .mission = snap.mission.clone();
    snap.provider = provider.clone();
    let mut retry = snap.operations["first"].clone();
    let digest = retry.plan.digest.clone();
    let observe = g.authorize(&actor, &scope(Some(&digest), Permission::Observe), 10)?;
    let first = snap.operations.get_mut("first").expect("fixture");
    first.state = ExecutionState::Failed;
    first.activities.get_mut("verify").expect("fixture").state = ExecutionState::Skipped;
    retry.attempt = "second".into();
    retry.operation_id = "second-operation".into();
    retry.request = "retry".into();
    retry.activities.get_mut("verify").expect("fixture").run_id = "second-run".into();
    let mut other = retry.clone();
    other.plan.digest = Digest::from_bytes(b"unrelated plan");
    other.attempt = "other".into();
    other.operation_id = "other-operation".into();
    other.request = "other-request".into();
    snap.operations.insert(other.attempt.clone(), other);
    snap.operations.insert(retry.attempt.clone(), retry);
    snap.revision = 4;
    snap.last_scope = scope(Some(&digest), Permission::Admit);
    let body = records::encode(&snap)?;
    let pool = sqlx::PgPool::connect(&fixture_url())
        .await
        .map_err(|_| "fixture connection")?;
    sqlx::query(&format!(
        "INSERT INTO {}.critx_ledger(id,revision,digest,body) VALUES ($1,$2,$3,$4)",
        provider.namespace
    ))
    .bind(&snap.store)
    .bind(4_i64)
    .bind(Digest::from_bytes(&body).as_str())
    .bind(&body)
    .execute(&pool)
    .await?;
    let capture = opened.capture_plan(&digest, &g, &observe, 10).await?;
    assert_eq!(capture.journal_sequence, 4);
    assert_eq!(
        capture
            .operations
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        ["first", "second"]
    );
    assert!(
        opened
            .capture_operation("other", &digest, &g, &observe, 10)
            .await
            .is_err()
    );
    pool.close().await;
    Ok(())
}
