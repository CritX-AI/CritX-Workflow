// SPDX-License-Identifier: SUL-1.0
//! Actual disposable SQLite consumers and frozen native-boundary regressions.
//! PostgreSQL/Git execution remains explicit in the native_database example.
use super::*;
use std::io;
use std::sync::atomic::{AtomicU64, Ordering};

pub(super) fn observe_peak(peak: u64, ceiling: u64) {
    static HIGH: AtomicU64 = AtomicU64::new(0);
    if peak > HIGH.fetch_max(peak, Ordering::Relaxed) {
        let margin = i128::from(ceiling) - i128::from(peak);
        eprintln!("SQLite admission: VmHWM={peak} limit={ceiling} margin={margin} bytes");
    }
}

#[test]
fn rss_ceiling_includes_the_last_byte() -> Result<()> {
    let ceiling = Limits::default().rss_bytes;
    admit_peak(ceiling, ceiling)?;
    assert_eq!(
        admit_peak(ceiling + 1, ceiling).err().map(|e| e.code),
        Some("limit_exceeded")
    );
    native_memory(Limits {
        rss_bytes: u64::MAX,
        ..Limits::default()
    })?;
    let small = Limits {
        rss_bytes: 1,
        ..Limits::default()
    };
    assert_eq!(
        native_memory(small).err().map(|e| e.code),
        Some("limit_exceeded")
    );
    Ok(())
}

#[test]
#[cfg_attr(
    debug_assertions,
    ignore = "the unoptimized test executable is too large for the whole-process RSS ceiling; run the release selection with `bash ci/workflow-native-database.sh`"
)]
fn sqlite_authorized_capture_fresh_import_reconcile_and_independent_readback() -> io::Result<()> {
    // Native DB admission observes process-wide peak RSS. Other parallel tests
    // deliberately exercise much larger profiles, so this bounded consumer
    // needs its own process rather than a relaxed production memory ceiling.
    if std::env::var_os("CRITX_NATIVE_DATABASE_TEST_CHILD").is_none() {
        let output = std::process::Command::new(std::env::current_exe()?)
            .arg("--exact")
            .arg("native::database::tests::sqlite_authorized_capture_fresh_import_reconcile_and_independent_readback")
            .args(["--include-ignored", "--nocapture", "--test-threads=1"])
            .env("CRITX_NATIVE_DATABASE_TEST_CHILD", "1")
            .output()?;
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success()
                && stdout.trim_end().lines().next_back().is_some_and(|line| {
                    line.starts_with("test result: ok. 1 passed; 0 failed; 0 ignored;")
                }),
            "isolated native DB consumer did not pass exactly one test:\n{stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        eprint!("{}", String::from_utf8_lossy(&output.stderr));
        return Ok(());
    }
    let nonce = crate::native::custody::random().expect("native fixture nonce");
    let directory =
        std::env::temp_dir().join(format!("critx-native-db-test-{}", &nonce.as_str()[7..39]));
    let result =
        command::fixtures::sqlite_smoke(&directory).expect("isolated actual SQLite fixture");
    assert_eq!(
        result
            .get("baseline")
            .unwrap()
            .get("result")
            .unwrap()
            .as_str()
            .unwrap(),
        "pass"
    );
    assert_eq!(
        result
            .get("disguised_runtime_state")
            .unwrap()
            .as_str()
            .unwrap(),
        "unsafe_target"
    );
    let wrapper = std::fs::read(directory.join("authority/fixture-verification.json")).unwrap();
    let receipt: serde_json::Value = serde_json::from_slice(&wrapper).unwrap();
    assert_eq!(receipt["format"], "regen.db.verification/1");
    assert_eq!(receipt["codec_policy"]["id"], "regen.db.codec-policy/1");
    assert!(!receipt["cases"].as_array().unwrap().is_empty());
    assert!(receipt["assurance"]["inverse"].is_null());
    assert!(receipt["assurance"]["comparator"].is_null());
    let sources = receipt["assurance"]["source_inventory"].as_array().unwrap();
    assert_eq!(sources.first().unwrap()["role"], "schema");
    assert_eq!(sources.last().unwrap()["role"], "snapshot");
    let dimensions = receipt["assurance"]["provider"]["dimensions"]
        .as_array()
        .unwrap();
    for dimension in ["semantic_round_trip", "input_isolation"] {
        assert!(
            dimensions
                .iter()
                .any(|d| d["dimension"] == dimension && d["verdict"] == "unsupported")
        );
    }
    assert!(
        receipt["assurance"]["host"]["byte_comparisons"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["dimension"] == "host_byte_round_trip" && d["verdict"] == "unsupported")
    );
    let bundle = directory.join("authority/fixture-evidence");
    let input: serde_json::Value =
        serde_json::from_slice(&std::fs::read(bundle.join("input.json")).unwrap()).unwrap();
    assert_eq!(input["format"], VERIFICATION_INPUT_FORMAT);
    assert_eq!(input["report"], "native-verification");
    assert_eq!(input["manifest"], "experiment-manifest");
    let mappings = input["artifacts"].as_array().unwrap();
    for role in [
        "implementation-package",
        "adapter-descriptor",
        "runtime-closure",
        "native-recapture-observation",
        "source-units",
    ] {
        assert!(
            mappings.iter().any(|m| m["artifact"]["role"] == role),
            "missing exact {role} custody"
        );
    }
    // The wrapper embeds the owning report's original bytes, not a reconstructed
    // value or native DB03 result dressed as a ReGen inverse experiment.
    let document =
        regen_formats::json::Document::parse(&wrapper, &regen_core::contracts::Limits::bounded())
            .unwrap();
    let span = document.root().field("assurance").unwrap().span.clone();
    assert_eq!(
        &wrapper[span],
        std::fs::read(bundle.join("assurance-report.bin")).unwrap()
    );
    // Fixture bytes remain under the unique operator-owned directory as exact
    // evidence; no broad cleanup or unrelated file deletion is performed here.
    Ok(())
}
#[test]
fn source_policy_rejects_duplicates_and_request_carries_no_connection() {
    let limits = Limits::default();
    let r = Relation {
        schema: "main".into(),
        table: "application".into(),
    };
    assert_eq!(
        Selection::new(vec![r.clone(), r.clone()], limits)
            .err()
            .unwrap()
            .code,
        "duplicate_identity"
    );
    let selection = Selection::new(vec![r], limits).unwrap();
    let request = CaptureRequest::new(
        "native-test-request",
        "opaque-source",
        &selection,
        regen_db::SQLITE,
        limits,
    )
    .unwrap();
    let text = std::str::from_utf8(request.bytes()).unwrap();
    assert!(!text.contains("password"));
    assert!(!text.contains("SELECT"));
    assert!(!text.contains("file:"));
}
#[test]
fn debug_redacts_native_identities_and_cell_payloads() {
    let limits = Limits::default();
    let relation = Relation {
        schema: "private_schema".into(),
        table: "private_table".into(),
    };
    assert!(!format!("{relation:?}").contains("private"));
    let selection = Selection::new(vec![relation], limits).unwrap();
    assert!(!format!("{selection:?}").contains("private"));
    let request = CaptureRequest::new(
        "private-request",
        "private-source",
        &selection,
        regen_db::SQLITE,
        limits,
    )
    .unwrap();
    assert!(!format!("{request:?}").contains("private"));
    let policy = git::GitPolicy {
        package_roots: vec!["private/package".into()],
        codec_policy_sha256: regen_core::sha256(b"private-policy"),
        allow_complete_package_deletion: false,
    };
    assert!(!format!("{policy:?}").contains("private"));
    for scalar in [
        cells::Scalar::Text("private-payload"),
        cells::Scalar::Bytes(b"private-payload"),
        cells::Scalar::Json("{\"private\":\"payload\"}"),
    ] {
        assert!(!format!("{scalar:?}").contains("private"));
    }
}
#[test]
fn sqlite_parser_keeps_named_keys_and_rejects_executable_schema_classes() {
    let relation = Relation {
        schema: "main".into(),
        table: "app".into(),
    };
    let limits = Limits::default();
    let (keys,_,strict,without)=sqlite_ddl::parse("CREATE TABLE app(id INT NOT NULL CONSTRAINT app_key PRIMARY KEY, value TEXT UNIQUE) STRICT, WITHOUT ROWID",&relation,limits).unwrap();
    assert!(strict && without);
    assert_eq!(keys.len(), 2);
    for sql in [
        "CREATE TABLE app(id INTEGER PRIMARY KEY AUTOINCREMENT)",
        "CREATE TABLE app(id INT DEFAULT 1)",
        "CREATE TABLE app(id INT CHECK(id>0))",
        "CREATE TABLE app(id INT COLLATE NOCASE)",
        "CREATE TABLE app(id INT GENERATED ALWAYS AS(1))",
    ] {
        assert_eq!(
            sqlite_ddl::parse(sql, &relation, limits)
                .err()
                .unwrap()
                .code,
            "unsupported_schema_object"
        );
    }
}

#[test]
fn postgres_negative_declared_scale_preserves_native_decimal_value() {
    // Actual PostgreSQL 17 numeric_send packets for numeric(6,-2): dscale=0,
    // not the declared -2. The owning codec requires coefficient * 10^2.
    let never = regen_core::NeverCancel;
    let budget = Budget::new(Limits::default(), &never).unwrap();
    let ty = Json::object([
        ("engine", Json::string("postgresql")),
        ("namespace", Json::string("pg_catalog")),
        ("name", Json::string("numeric")),
        ("precision", Json::Integer(6)),
        ("scale", Json::Integer(-2)),
    ]);
    for (raw, expected) in [
        (&[0, 2, 0, 1, 0, 0, 0, 0, 0, 123, 17, 148][..], "12345"),
        (&[0, 2, 0, 1, 64, 0, 0, 0, 0, 123, 17, 148][..], "-12345"),
        (&[0, 0, 0, 0, 0, 0, 0, 0][..], "0"),
    ] {
        let cells::Scalar::Decimal(coefficient, exponent) = pg::decode(raw, &ty, &budget).unwrap()
        else {
            panic!("native numeric lost its type")
        };
        assert_eq!(coefficient, expected);
        assert_eq!(exponent, 2);
    }
    assert!(pg::decode(&[0, 2, 0, 1, 0, 0, 0, 0, 0, 123, 17, 149], &ty, &budget).is_err());
}
