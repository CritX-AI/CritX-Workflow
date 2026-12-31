#![cfg(feature = "durable")]
//! The fixture publisher is test-only. The dashboard receives Observe, never Manage.
use critx_dash::{
    Current, Observe, Page, Viewer,
    durable::{RoundScope, capture},
};
use critx_duroxide::{NativeSelection, OpenProvider};
use critx_state::{
    governance::{Governance, HostTrust},
    ledger::{LedgerSnapshot, Permission, permission_scope},
    records,
};
use critx_wire::Digest;
use std::collections::BTreeSet;
/// Verifies: AC-06-1, AC-06-2. Requires a new schema in a disposable test database.
/// Verifies: AC-06-3 (with the CLI fixture).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires an isolated PostgreSQL connection file and an absent test schema"]
async fn changing_journal_preserves_the_old_page() -> Result<(), Box<dyn std::error::Error>> {
    let url = std::fs::read_to_string(std::env::var("CRITX_DUROXIDE_TEST_PG_URL_FILE")?)?;
    let product = std::env::var_os("WORKFLOW_DASH_TEST_CLI");
    let fixture = std::env::var_os("WORKFLOW_DASH_TEST_ROOT").map(std::path::PathBuf::from);
    let namespace = std::env::var("CRITX_DUROXIDE_TEST_PG_SCHEMA")?;
    let selection = NativeSelection::new(
        url.trim().into(),
        namespace.clone(),
        // The product observer binds its credential file; the standalone provider fixture uses a synthetic binding.
        if product.is_some() && fixture.is_some() {
            Digest::from_bytes(url.as_bytes())
        } else {
            Digest::from_bytes(b"fixture-isolated-native-binding")
        },
        Digest::from_bytes(b"fixture-isolated-retained-history"),
        "fixture-ledger".into(),
        "fixture-mission".into(),
        10,
    )?;
    let identity = selection.identity().clone();
    let trust = HostTrust::default();
    let owner = if product.is_some() {
        format!(
            "local-uid-{}",
            String::from_utf8(std::process::Command::new("id").arg("-u").output()?.stdout)?.trim()
        )
    } else {
        "owner".into()
    };
    trust.enroll(&owner, Some(&owner), u64::MAX, 1)?;
    let a = trust.authenticate(&owner, 1, 10, 1, 1)?;
    let g = Governance::initialize("fixture-mission", &a, trust, 10)?;
    let scope = |d, permission| {
        permission_scope(
            "fixture-mission",
            "fixture-ledger",
            &identity,
            d,
            permission,
        )
    };
    let manage = g.authorize(&a, &scope(None, Permission::Manage), 10)?;
    let auth = selection.bootstrap_authority(&g, &manage, 10)?;
    let provider = OpenProvider::bootstrap(selection, auth, &g, 10).await?;
    let mut ledger: LedgerSnapshot = records::decode(include_bytes!(
        "../../critx-state/tests/fixtures/execution.json"
    ))?;
    ledger.store = "fixture-ledger".into();
    ledger.mission = g.mission().id.clone();
    ledger
        .operations
        .get_mut("first")
        .unwrap()
        .authority
        .mission = ledger.mission.clone();
    ledger.provider = identity.clone();
    if let (Some(_), Some(root)) = (&product, &fixture) {
        let b = std::fs::read(root.join("plan.json"))?;
        let conn = critx_wire::Bytes::of(critx_wire::Key::parse("connection")?, url.as_bytes());
        let gov = records::encode(g.mission())?;
        let governance = critx_wire::Bytes::of(critx_wire::Key::parse("mission.json")?, &gov);
        let dir = root
            .parent()
            .ok_or("fixture parent")?
            .join("config/critx-workflow");
        std::fs::create_dir_all(&dir)?;
        std::fs::write(dir.join("connection"), &url)?;
        std::fs::write(dir.join("mission.json"), gov)?;
        let plan = ledger.operations.get_mut("first").unwrap();
        plan.plan.digest = Digest::from_bytes(&b);
        plan.plan.bytes = b.len() as u64;
        let rr = critx_wire::RecordRef {
            key: critx_wire::Key::parse("plan.json")?,
            sha256: critx_wire::sha256_hex(&b),
            byte_len: b.len() as u64,
            format: critx_protocol::Plan::FORMAT.into(),
        };
        let config = serde_json::json!({"namespace":namespace,"credential":conn,"governance":governance,"store":"fixture-ledger","history":Digest::from_bytes(b"fixture-isolated-retained-history"),"rounds":{"r7":{"plan":rr,"operations":["first-operation","retry-operation"]}}});
        std::fs::write(
            dir.join(format!(
                "dash-{}.json",
                critx_wire::sha256_hex(root.canonicalize()?.as_os_str().as_encoded_bytes())
            )),
            critx_wire::canonical_json_bytes(&config)?,
        )?;
    }
    let first = ledger.operations["first"].clone();
    let digest = first.plan.digest.clone();
    ledger.revision = 4;
    ledger.last_scope = scope(Some(&digest), Permission::Admit);
    let observe = g.authorize(&a, &scope(Some(&digest), Permission::Observe), 10)?;
    let table = format!("{}.critx_ledger", identity.namespace);
    let pool = sqlx::PgPool::connect(url.trim())
        .await
        .map_err(|_| "test database connection")?;
    let b = records::encode(&ledger)?;
    let prior = Digest::from_bytes(&b);
    sqlx::query(&format!(
        "INSERT INTO {table}(id,revision,digest,body) VALUES ($1,4,$2,$3)"
    ))
    .bind(&ledger.store)
    .bind(prior.as_str())
    .bind(b)
    .execute(&pool)
    .await
    .map_err(|_| "seed isolated ledger")?;
    let required = [("cell", "linux"), ("mac", "aarch64-apple-darwin")].map(|(id, target)| {
        critx_protocol::Cell {
            id: id.into(),
            units: vec!["fixture".into()],
            suite: "fixture".into(),
            target: target.into(),
            features: vec![],
        }
    });
    let ops = BTreeSet::from([first.operation_id.clone(), "retry-operation".into()]);
    let runtime = tokio::runtime::Handle::current();
    let v = Viewer::new(
        |_: Option<&critx_dash::RunId>| {
            let r = runtime.block_on(capture(
                &provider,
                RoundScope {
                    id: "r7",
                    plan: &digest,
                    required: &required,
                    operations: &ops,
                },
                &g,
                &observe,
                10,
            ))?;
            Ok(Current {
                head: Some(critx_wire::sha256_hex(b"unchanged head")),
                records: vec![],
                rounds: Some(vec![r]),
            })
        },
        1,
    );
    let page = |p| {
        serde_json::json!(
            tokio::task::block_in_place(|| v.snapshot(Some(&"r7".into()), p)).unwrap()
        )
    };
    struct Product {
        process: std::process::Child,
        url: String,
    }
    impl Drop for Product {
        fn drop(&mut self) {
            let _ = self.process.kill();
            let _ = self.process.wait();
        }
    }
    impl Product {
        fn get(&self, path: &str) -> Result<serde_json::Value, Box<dyn std::error::Error>> {
            let out = std::process::Command::new("curl")
                .args(["-fsS", "--max-time", "10", &format!("{}{path}", self.url)])
                .output()?;
            Ok(serde_json::from_slice(&out.stdout)?)
        }
    }
    let cli = if let (Some(binary), Some(root)) = (product, fixture) {
        use std::io::BufRead;
        let mut process = std::process::Command::new(binary)
            .args(["dash", "--run", "r7"])
            .current_dir(&root)
            .env("XDG_CONFIG_HOME", root.parent().unwrap().join("config"))
            .stdout(std::process::Stdio::piped())
            .spawn()?;
        let mut line = String::new();
        std::io::BufReader::new(process.stdout.take().unwrap()).read_line(&mut line)?;
        let app = Product {
            process,
            url: line.trim().trim_end_matches("?run=r7").into(),
        };
        assert!(app.url.starts_with("http://127.0.0.1:"));
        let observation = app.get("api/runs/r7")?;
        assert_eq!(observation["counts"]["deferred"], 1, "{observation}");
        for path in [
            "/__regen/dash/v1/engine/action",
            "/__regen/dash/v1/engine/reconcile",
            "/__regen/dash/v1/requests/reconcile",
        ] {
            let code = std::process::Command::new("curl")
                .args([
                    "-sS",
                    "-o",
                    "/dev/null",
                    "-w",
                    "%{http_code}",
                    "-X",
                    "POST",
                    &format!("{}{}", app.url, path.trim_start_matches('/')),
                ])
                .output()?;
            assert_eq!(code.stdout, b"404");
        }
        assert_eq!(app.get("api/runs/r7")?["sequence"], observation["sequence"]);
        Some(app)
    } else {
        None
    };
    let old = page(Page::default());
    assert_eq!(old["status"], "current");
    assert_eq!(old["counts"]["deferred"], 1);
    let old_history = old["rows"][0]["history_snapshot"].as_str().unwrap();
    let mut retry = first;
    retry.attempt = "second".into();
    retry.operation_id = "retry-operation".into();
    retry.request = "retry".into();
    retry.activities.get_mut("verify").unwrap().run_id = "second-run".into();
    ledger.operations.insert(retry.attempt.clone(), retry);
    ledger.parent = Some(prior);
    ledger.revision = 5;
    let b = records::encode(&ledger)?;
    let next = Digest::from_bytes(&b);
    let updated = sqlx::query(&format!(
        "UPDATE {table} SET revision=5,digest=$1,body=$2 WHERE id=$3 AND revision=4"
    ))
    .bind(next.as_str())
    .bind(b)
    .bind(&ledger.store)
    .execute(&pool)
    .await
    .map_err(|_| "append isolated attempt")?;
    assert_eq!(updated.rows_affected(), 1);
    let fresh = page(Page::default());
    assert_eq!(fresh["sequence"], 5);
    if let Some(app) = &cli {
        assert_eq!(app.get("api/runs/r7")?["sequence"], 5);
    }
    assert_eq!(fresh["head"], old["head"]);
    assert_eq!(
        v.history(&old_history.into(), &"cell".into(), Page::default())
            .unwrap()
            .total,
        1
    );
    assert_eq!(
        v.history(
            &fresh["rows"][0]["history_snapshot"]
                .as_str()
                .unwrap()
                .into(),
            &"cell".into(),
            Page::default()
        )
        .unwrap()
        .total,
        2
    );
    let old_mac = page(Page {
        cursor: Some(old["next"].as_str().unwrap().into()),
    });
    assert_eq!(old_mac["sequence"], 4);
    assert_eq!(old_mac["rows"][0]["state"], "deferred");
    // Make only this freshly bootstrapped fixture unavailable, not the PG service.
    sqlx::query(&format!("ALTER TABLE {table} RENAME TO fixture_offline"))
        .execute(&pool)
        .await
        .map_err(|_| "isolate observer outage")?;
    let stale = page(Page::default());
    assert_eq!(stale["status"], "stale");
    if let Some(app) = &cli {
        assert_eq!(app.get("api/runs/r7")?["status"], "stale");
    }
    assert_eq!(stale["snapshot"], fresh["snapshot"]);
    sqlx::query(&format!(
        "ALTER TABLE {}.fixture_offline RENAME TO critx_ledger",
        identity.namespace
    ))
    .execute(&pool)
    .await
    .map_err(|_| "restore isolated fixture")?;
    pool.close().await;
    Ok(())
}
