// SPDX-License-Identifier: SUL-1.0
//! Executable isolated native-consumer fixtures, not providers or observations
//! from source inspection. Every database/checkout is an explicitly new fixture;
//! PostgreSQL requires two operator-provided disposable database credentials.
use super::*;
use std::{
    fs::{self, OpenOptions},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};
fn new_directory(path: &Path) -> Result<()> {
    if !path.is_absolute() {
        return Err(invalid(
            "unsafe_target",
            "absolute new disposable fixture directory required",
        ));
    }
    let mut builder = fs::DirBuilder::new();
    builder.mode(0o700);
    builder.create(path).map_err(db_error)
}
fn save(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .map_err(db_error)?;
    file.write_all(bytes)
        .and_then(|()| file.sync_all())
        .map_err(db_error)
}
fn ensure(value: bool, reason: &str) -> Result<()> {
    if value {
        Ok(())
    } else {
        Err(invalid("inconsistent_snapshot", reason))
    }
}
fn policy_bytes(profile: &str, limits: Limits) -> Result<Vec<u8>> {
    let value = serde_json::json!({"format":"regen.db.codec-policy/1","canonicalization":regen_db::CANONICAL,"specification":{"sha256":regen_core::sha256(regen_db::provider::SPECIFICATION_BYTES),"bytes":regen_db::provider::SPECIFICATION_BYTES.len()},"type_profile":profile,"schemas":[{"id":"urn:regen:contract:common:1","version":"1.0.0","sha256":regen_core::sha256(regen_core::COMMON_SCHEMA_BYTES)}],"ordering":"utf8_keys_tables_tuple_complete_row_bytes_duplicates_retained","escaping":"quote_backslash_controls_u00xx_other_scalars_literal","numeric":"tagged_exact_decimal_ieee_bits_canonical_nan","unicode":"scalar_exact_no_normalization","permitted_losses":["nan_payload"],"reconstruction_support":"primary_output_only","limits":limits});
    let cancel = regen_core::NeverCancel;
    let budget = Budget::new(limits, &cancel)?;
    let value = metadata(&value, limits.control_bytes)?;
    let bytes = value.canonical(limits.control_bytes)?;
    regen_db::provider::validate_codec_policy(&bytes, &budget)?;
    Ok(bytes)
}
fn sqlite_binding(
    id: &str,
    path: &Path,
    mode: Mode,
    selection: Vec<Relation>,
    policy: &Path,
    build: &SqliteBuild,
) -> Result<NativeBinding> {
    let m = fs::symlink_metadata(path).map_err(db_error)?;
    Ok(NativeBinding {
        id: id.into(),
        generation: format!("fixture-{id}-generation"),
        mode,
        selection,
        policy: policy.into(),
        connection: ConnectionSpec::Sqlite {
            path: path.into(),
            device: m.dev(),
            inode: m.ino(),
            version: build.version.clone(),
            source_id: build.source_id.clone(),
        },
    })
}
fn relation(schema: &str, table: &str) -> Relation {
    Relation {
        schema: schema.into(),
        table: table.into(),
    }
}
fn baseline_flow(
    host: &mut NativeAuthority,
    source: &NativeBinding,
    target: &NativeBinding,
) -> Result<Json> {
    let cancel = regen_core::NeverCancel;
    let (_, limits) = policy(source, host)?;
    let budget = Budget::new(limits, &cancel)?;
    let mut spool = storage(host, "fixture-baseline", limits)?;
    let original = capture(host, source, "fixture-source-capture", &mut spool, &cancel)?;
    original.verify(&budget)?;
    let recoded = original.reencode(&mut spool, &budget)?;
    ensure(
        compare_recapture(&original, &recoded, &budget)?
            .iter()
            .all(|c| c.schema_equal && c.rows_equal),
        "fixture typed codec roundtrip differs",
    )?;
    export(host, "source-package", &original, &spool, &budget)?;
    let plan = match &target.connection {
        ConnectionSpec::Sqlite {
            path,
            version,
            source_id,
            ..
        } => SqliteTarget::enroll(
            rusqlite::Connection::open(path).map_err(db_error)?,
            &target.id,
            &target.generation,
            SqliteBuild {
                version: version.clone(),
                source_id: source_id.clone(),
            },
        )?
        .plan(
            &original,
            "fixture-import-request",
            "fixture-import-plan",
            &budget,
        )?,
        ConnectionSpec::Postgresql {
            credential_file,
            schema,
        } => PostgresTarget::enroll(
            pg_connect(credential_file, host.custody.uid, false)?,
            &target.id,
            &target.generation,
            schema,
        )?
        .plan(
            &original,
            "fixture-import-request",
            "fixture-import-plan",
            &budget,
        )?,
    };
    host.custody
        .save_bytes("fixture-import-plan.json", plan.bytes(), false)
        .map_err(db_error)?;
    host.custody
        .save_bytes(
            "fixture-import-authority-scope.json",
            plan.authority_scope_bytes(),
            false,
        )
        .map_err(db_error)?;
    ensure(
        target_apply(host, target, &plan, &original, &budget, false, &cancel).is_err(),
        "fixture import unexpectedly accepted without exact ExternalOperation authority",
    )?;
    host.authorize_import(&plan, now_ms()?.checked_add(120_000).ok_or_else(limit)?)?;
    ensure(
        !target_apply(host, target, &plan, &original, &budget, true, &cancel)?.committed,
        "empty original target unexpectedly has marker",
    )?;
    // Deliberately discard the successful caller acknowledgement. Reconciliation
    // reads the real committed target; no second apply or synthetic marker.
    let acknowledged = target_apply(host, target, &plan, &original, &budget, false, &cancel)?;
    ensure(
        acknowledged.committed,
        "fixture native transaction did not acknowledge commit",
    )?;
    drop(acknowledged);
    let reconciled = target_apply(host, target, &plan, &original, &budget, true, &cancel)?;
    ensure(
        reconciled.committed,
        "fixture lost-caller-ack marker reconciliation failed",
    )?;
    host.custody
        .save_bytes(
            "fixture-reconciliation.json",
            &reconciled.receipt.canonical(limits.control_bytes)?,
            false,
        )
        .map_err(db_error)?;
    host.custody
        .save_bytes(
            "fixture-commit-observation.json",
            &reconciled.evidence.canonical(limits.control_bytes)?,
            false,
        )
        .map_err(db_error)?;
    ensure(
        target_apply(host, target, &plan, &original, &budget, false, &cancel).is_err(),
        "fixture original plan replay unexpectedly succeeded",
    )?;
    let readback = NativeBinding {
        id: "fixture-independent-readback".into(),
        generation: target.generation.clone(),
        mode: Mode::Source,
        connection: clone_connection(&target.connection),
        selection: source.selection.clone(),
        policy: source.policy.clone(),
    };
    let reconstruction = capture(host, &readback, "fixture-recapture", &mut spool, &cancel)?;
    let compared = compare_recapture(&original, &reconstruction, &budget)?;
    ensure(
        compared.iter().all(|c| c.schema_equal && c.rows_equal),
        "fixture independent native recapture differs",
    )?;
    export(
        host,
        "reconstructed-package",
        &reconstruction,
        &spool,
        &budget,
    )?;
    let verification =
        verification::record(&original, &reconstruction, &compared, &mut spool, &budget)?;
    verification.save(&host.custody.root, "fixture-evidence", &spool, &budget)?;
    host.custody
        .save_bytes("fixture-verification.json", &verification.record, false)
        .map_err(db_error)?;
    Ok(Json::object([
        (
            "source_logical_digest",
            Json::string(original.logical_digest()?),
        ),
        (
            "recapture_logical_digest",
            Json::string(reconstruction.logical_digest()?),
        ),
        (
            "compared_tables",
            regen_db::codec::number(compared.len() as u64)?,
        ),
        (
            "compared_rows",
            regen_db::codec::number(compared.iter().map(|c| c.compared_rows).sum())?,
        ),
        (
            "lost_ack_boundary",
            Json::string(
                "successful caller receipt deliberately discarded; real original target marker read; no transport fault qualification",
            ),
        ),
        (
            "inverse",
            Json::string("separately authorized native transactional engine subset"),
        ),
        ("result", Json::string("pass")),
    ]))
}
fn clone_connection(c: &ConnectionSpec) -> ConnectionSpec {
    match c {
        ConnectionSpec::Sqlite {
            path,
            device,
            inode,
            version,
            source_id,
        } => ConnectionSpec::Sqlite {
            path: path.clone(),
            device: *device,
            inode: *inode,
            version: version.clone(),
            source_id: source_id.clone(),
        },
        ConnectionSpec::Postgresql {
            credential_file,
            schema,
        } => ConnectionSpec::Postgresql {
            credential_file: credential_file.clone(),
            schema: schema.clone(),
        },
    }
}
/// Real SQLite capture/import/readback fixture. Source, target and custody are
/// new files; exact runtime version/source ID are retained privately.
pub(crate) fn sqlite_smoke(directory: &Path) -> Result<Json> {
    new_directory(directory)?;
    let root = directory.join("authority");
    NativeAuthority::initialize(&root, "native-db-fixture")?;
    let mut host = NativeAuthority::load(&root)?;
    let limits = Limits::default();
    let build = SqliteBuild::observe()?;
    let source_path = directory.join("source.sqlite");
    let source = rusqlite::Connection::open(&source_path).map_err(db_error)?;
    source.execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE a_empty(id INT NOT NULL PRIMARY KEY) STRICT, WITHOUT ROWID; CREATE TABLE b_values(n,i INTEGER,r REAL,t TEXT,b BLOB); CREATE TABLE c_parent(id INT NOT NULL CONSTRAINT parent_key PRIMARY KEY, label TEXT UNIQUE); CREATE TABLE d_child(id INT NOT NULL PRIMARY KEY, parent INT, CONSTRAINT child_parent FOREIGN KEY(PARENT) REFERENCES C_PARENT ON UPDATE CASCADE ON DELETE RESTRICT DEFERRABLE INITIALLY DEFERRED); INSERT INTO c_parent VALUES(1,'parent'); INSERT INTO d_child VALUES(1,1)").map_err(db_error)?;
    let text = "é e\u{301}\0\r\n\t'; DROP TABLE c_parent;--";
    for _ in 0..2 {
        source
            .execute(
                "INSERT INTO b_values VALUES(NULL,?1,?2,?3,?4)",
                rusqlite::params![i64::MIN, -0.0f64, text, [0u8, 255].as_slice()],
            )
            .map_err(db_error)?;
    }
    source
        .execute(
            "INSERT INTO b_values VALUES(NULL,?1,?2,?3,?4)",
            rusqlite::params![i64::MAX, 1.5f64, "", Vec::<u8>::new()],
        )
        .map_err(db_error)?;
    drop(source);
    let target_path = directory.join("target.sqlite");
    drop(rusqlite::Connection::open(&target_path).map_err(db_error)?);
    let policy = directory.join("codec-policy.json");
    save(&policy, &policy_bytes(regen_db::SQLITE, limits)?)?;
    let selection = ["a_empty", "b_values", "c_parent", "d_child"]
        .iter()
        .map(|t| relation("main", t))
        .collect::<Vec<_>>();
    let source = sqlite_binding(
        "fixture-sqlite-source",
        &source_path,
        Mode::Source,
        selection.clone(),
        &policy,
        &build,
    )?;
    let target = sqlite_binding(
        "fixture-sqlite-target",
        &target_path,
        Mode::FreshTarget,
        selection,
        &policy,
        &build,
    )?;
    host.custody
        .save(&binding_name(&source.id)?, &source, false)
        .map_err(db_error)?;
    host.custody
        .save(&binding_name(&target.id)?, &target, false)
        .map_err(db_error)?;
    let baseline = baseline_flow(&mut host, &source, &target)?;
    // Exercise the actual configured cell bound without first raising this reader's process-wide high-water mark.
    let limits = Limits {
        decoded_cell_bytes: 4096,
        ..limits
    };
    let policy = directory.join("bounded-codec-policy.json");
    save(&policy, &policy_bytes(regen_db::SQLITE, limits)?)?;
    let cancel = regen_core::NeverCancel;
    let budget = Budget::new(limits, &cancel)?;
    let mut spool = storage(&host, "fixture-forbidden", limits)?;
    let writer = rusqlite::Connection::open(&source_path).map_err(db_error)?;
    writer.execute_batch("CREATE TABLE shadow_records(fence INT,operation_id TEXT,effect_receipt BLOB); INSERT INTO shadow_records VALUES(1,'native-operation',X'00'); CREATE TABLE with_default(v INT DEFAULT 1); CREATE TABLE with_check(v INT CHECK(v>0)); CREATE TABLE with_generated(v INT, g INT GENERATED ALWAYS AS(v+1)); CREATE TABLE with_auto(id INTEGER PRIMARY KEY AUTOINCREMENT); CREATE TABLE indexed(v TEXT); CREATE INDEX custom_idx ON indexed(v); CREATE VIEW a_view AS SELECT v FROM indexed; CREATE TABLE with_trigger(v INT); CREATE TRIGGER trigger_value AFTER INSERT ON with_trigger BEGIN SELECT 1; END; CREATE TABLE nonfinite(v REAL); INSERT INTO nonfinite VALUES(1e999); CREATE TABLE oversize(v TEXT)").map_err(db_error)?;
    let mut oversized = String::from("x\0");
    oversized.extend(std::iter::repeat_n('a', limits.decoded_cell_bytes as usize));
    writer
        .execute("INSERT INTO oversize VALUES(?1)", [&oversized])
        .map_err(db_error)?;
    drop(oversized);
    drop(writer);
    let mut forbidden = Vec::new();
    for (table, expected) in [
        ("with_default", "unsupported_schema_object"),
        ("with_check", "unsupported_schema_object"),
        ("with_generated", "unsupported_schema_object"),
        ("with_auto", "unsupported_schema_object"),
        ("indexed", "unsupported_schema_object"),
        ("a_view", "unsupported_schema_object"),
        ("with_trigger", "unsupported_schema_object"),
        ("nonfinite", "unsupported_type"),
        ("oversize", "limit_exceeded"),
    ] {
        let b = sqlite_binding(
            &format!("fixture-{table}"),
            &source_path,
            Mode::Source,
            vec![relation("main", table)],
            &policy,
            &build,
        )?;
        let result = capture(
            &host,
            &b,
            &format!("fixture-reject-{table}"),
            &mut spool,
            &cancel,
        );
        let error = result.err().ok_or_else(|| {
            invalid(
                "inconsistent_snapshot",
                "forbidden native SQLite fixture unexpectedly captured",
            )
        })?;
        if error.code != expected {
            return Err(invalid(
                "inconsistent_snapshot",
                format!(
                    "SQLite fixture {table}: expected {expected}, observed {}",
                    error.code
                ),
            ));
        }
        forbidden.push(Json::object([
            ("case", Json::string(table)),
            ("observed_code", Json::string(error.code)),
        ]));
    }
    let shadow = sqlite_binding(
        "fixture-shadow",
        &source_path,
        Mode::Source,
        vec![relation("main", "shadow_records")],
        &policy,
        &build,
    )?;
    let shadow = capture(
        &host,
        &shadow,
        "fixture-shadow-diagnostic",
        &mut spool,
        &cancel,
    )?;
    let fresh_path = directory.join("forbidden-target.sqlite");
    let target = SqliteTarget::enroll(
        rusqlite::Connection::open(&fresh_path).map_err(db_error)?,
        "fixture-forbidden-target",
        "fixture-forbidden-generation",
        build,
    )?;
    let code = target
        .plan(
            &shadow,
            "fixture-forbidden-import",
            "fixture-forbidden-plan",
            &budget,
        )
        .err()
        .ok_or_else(|| {
            invalid(
                "unsafe_target",
                "disguised runtime table unexpectedly admitted for reconstruction",
            )
        })?
        .code;
    ensure(
        code == "unsafe_target",
        "disguised runtime state did not fail closed",
    )?;
    Ok(Json::object([
        ("format", Json::string("critx.native.db.fixture/1")),
        ("engine", Json::string("sqlite")),
        ("baseline", baseline),
        ("forbidden", Json::Array(forbidden)),
        ("disguised_runtime_state", Json::string(code)),
    ]))
}
struct Flag(Arc<AtomicBool>);
impl Cancellation for Flag {
    fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}
fn sqlite_concurrency(directory: &Path) -> Result<Json> {
    new_directory(directory)?;
    let root = directory.join("authority");
    NativeAuthority::initialize(&root, "native-db-concurrency-fixture")?;
    let host = NativeAuthority::load(&root)?;
    let path = directory.join("concurrent.sqlite");
    let writer = rusqlite::Connection::open(&path).map_err(db_error)?;
    writer.execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE data(epoch INT, payload BLOB); WITH RECURSIVE n(x) AS(SELECT 1 UNION ALL SELECT x+1 FROM n WHERE x<100000) INSERT INTO data SELECT 0,zeroblob(16) FROM n").map_err(db_error)?;
    drop(writer);
    let limits = Limits::default();
    let build = SqliteBuild::observe()?;
    let policy = directory.join("codec-policy.json");
    save(&policy, &policy_bytes(regen_db::SQLITE, limits)?)?;
    let binding = sqlite_binding(
        "concurrent-source",
        &path,
        Mode::Source,
        vec![relation("main", "data")],
        &policy,
        &build,
    )?;
    let mut spool = storage(&host, "concurrent", limits)?;
    let stop = Arc::new(AtomicBool::new(false));
    let stop_writer = stop.clone();
    let writer_path = path.clone();
    // A finite adversarial writer keeps the fixture itself bounded: a retained
    // reader snapshot can otherwise grow WAL/MVCC state until the server fills.
    let writer = std::thread::spawn(move || -> Result<u64> {
        let writer = rusqlite::Connection::open(writer_path).map_err(db_error)?;
        writer
            .busy_timeout(Duration::from_secs(2))
            .map_err(db_error)?;
        let mut commits = 0;
        let mut epoch = 1;
        while commits < 4 && !stop_writer.load(Ordering::Acquire) {
            writer
                .execute("UPDATE data SET epoch=?1", [epoch])
                .map_err(db_error)?;
            commits += 1;
            epoch = 1 - epoch;
        }
        Ok(commits)
    });
    let never = regen_core::NeverCancel;
    let captured = capture(&host, &binding, "concurrent-capture", &mut spool, &never);
    stop.store(true, Ordering::Release);
    let writer_commits = writer
        .join()
        .map_err(|_| invalid("inconsistent_snapshot", "fixture writer panicked"))??;
    let package = captured?;
    ensure(
        writer_commits > 0,
        "fixture concurrent writer committed no SQLite update",
    )?;
    let budget = Budget::new(limits, &never)?;
    let table = &package.schema.tables()?[0];
    let a =
        regen_db::codec::artifact(package.snapshot.get("tables")?.as_array()?[0].get("artifact")?)?;
    let mut first = None;
    let mut rows = 0u64;
    a.with_view(|a| {
        let mut stream = std::io::BufReader::with_capacity(
            8192,
            regen_db::codec::ArtifactStream::new(&package, a, &budget)?,
        );
        regen_db::codec::decode_borrowed_table(
            &mut stream,
            table,
            regen_db::SQLITE,
            &budget,
            |r| {
                let regen_core::contracts::DbCell::V2(v) = &r.0[0] else {
                    return Err(invalid(
                        "inconsistent_snapshot",
                        "fixture epoch is not native integer",
                    ));
                };
                let epoch = v.v.parse::<i64>().map_err(db_error)?;
                if let Some(first) = first {
                    ensure(first == epoch, "mixed-time SQLite native capture")?;
                } else {
                    first = Some(epoch);
                }
                rows += 1;
                Ok(())
            },
        )?;
        stream.get_mut().finish()
    })?;
    ensure(rows == 100000, "SQLite consistency fixture lost rows")?;
    let flag = Arc::new(AtomicBool::new(false));
    let trigger = flag.clone();
    let cancel = Flag(flag);
    let began = Instant::now();
    let cancellation = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(10));
        trigger.store(true, Ordering::Release);
    });
    let result = capture(&host, &binding, "cancelled-capture", &mut spool, &cancel);
    cancellation.join().map_err(|_| {
        invalid(
            "inconsistent_snapshot",
            "fixture cancellation actor panicked",
        )
    })?;
    let error = result.err().ok_or_else(|| {
        invalid(
            "inconsistent_snapshot",
            "native fixture unexpectedly completed before cancellation",
        )
    })?;
    ensure(
        error.disposition == regen_core::contracts::Disposition::Cancelled,
        "native fixture did not acknowledge cancellation",
    )?;
    ensure(
        began.elapsed().as_millis() <= u128::from(limits.cancel_grace_ms),
        "native SQLite cancellation exceeded grace",
    )?;
    Ok(Json::object([
        ("snapshot_rows", regen_db::codec::number(rows)?),
        ("snapshot_epoch", Json::Integer(first.unwrap_or(-1))),
        (
            "concurrent_writer_commits",
            regen_db::codec::number(writer_commits)?,
        ),
        ("cancellation_code", Json::string(error.code)),
        (
            "cancellation_elapsed_ms",
            regen_db::codec::number(began.elapsed().as_millis() as u64)?,
        ),
    ]))
}
fn pg_fixture(
    directory: &Path,
    source_credentials: &Path,
    target_credentials: &Path,
    schema: &str,
) -> Result<Json> {
    new_directory(directory)?;
    identifier(schema, Limits::default())?;
    let root = directory.join("authority");
    NativeAuthority::initialize(&root, "native-pg-fixture")?;
    let mut host = NativeAuthority::load(&root)?;
    let mut client = pg_connect(source_credentials, host.custody.uid, false)?;
    let mut tx = client
        .build_transaction()
        .isolation_level(postgres::IsolationLevel::Serializable)
        .read_only(false)
        .start()?;
    let exists: bool = tx
        .query_one(
            "SELECT EXISTS(SELECT 1 FROM pg_namespace WHERE nspname=$1)",
            &[&schema],
        )?
        .get(0);
    ensure(
        !exists,
        "fixture source schema must be absent in an explicitly disposable source database",
    )?;
    let s = quote(schema)?;
    tx.batch_execute(&format!("CREATE SCHEMA {s}; CREATE TABLE {s}.a_empty(id int NOT NULL PRIMARY KEY); CREATE TABLE {s}.b_values(b bool,i2 int2,i4 int4,i8 int8,n numeric(20,4),unconstrained numeric,negative_scale numeric(6,-2),f4 float4,f8 float8,t text,v varchar(32),bytes bytea,u uuid,d date,ts timestamp(6),instant timestamptz(3),j json,jb jsonb); CREATE TABLE {s}.c_parent(id int NOT NULL PRIMARY KEY,label text UNIQUE NULLS NOT DISTINCT); CREATE TABLE {s}.d_child(id int NOT NULL PRIMARY KEY,parent int, CONSTRAINT child_parent FOREIGN KEY(parent) REFERENCES {s}.c_parent(id) ON UPDATE CASCADE ON DELETE RESTRICT DEFERRABLE INITIALLY DEFERRED); INSERT INTO {s}.c_parent VALUES(1,'parent'); INSERT INTO {s}.d_child VALUES(1,1); INSERT INTO {s}.b_values VALUES(true,-32768,-2147483648,-9223372036854775808,1.2300,-0.00100,12300,'-0','NaN',E'é e\\u0301\\r\\n','varchar',decode('00ff','hex'),'00112233-4455-6677-8899-aabbccddeeff','2000-01-01','1999-12-31 23:59:59.999999','2000-01-01 00:00:00.123+00',' {{\"x\":1,\"x\":2}} ','{{\"é\":1.000,\"nested\":[null,true,\"text\"]}}'); INSERT INTO {s}.b_values SELECT * FROM {s}.b_values; INSERT INTO {s}.b_values VALUES(false,32767,2147483647,9223372036854775807,-1.2300,1.00,0,'NaN','-Infinity','',NULL,''::bytea,NULL,'1999-12-31','2000-01-01','1999-12-31 23:59:59.999+00','null','null'); INSERT INTO {s}.b_values DEFAULT VALUES"))?;
    tx.commit()?;
    drop(client);
    let nested = format!("{}null{}", "[".repeat(64), "]".repeat(64));
    let mut deep = pg_connect(source_credentials, host.custody.uid, false)?;
    let mut deep_tx = deep
        .build_transaction()
        .isolation_level(postgres::IsolationLevel::Serializable)
        .read_only(false)
        .start()?;
    let insert = format!("INSERT INTO {s}.b_values(jb) VALUES($1::text::jsonb)");
    let statement = deep_tx.prepare(&insert)?;
    deep_tx.execute(&statement, &[&nested])?;
    let mut large = String::with_capacity(65539);
    large.push('"');
    large.extend(std::iter::repeat_n('x', 65537));
    large.push('"');
    deep_tx.execute(&statement, &[&large])?;
    deep_tx.commit()?;
    drop(deep);
    let limits = Limits::default();
    let policy = directory.join("codec-policy.json");
    save(&policy, &policy_bytes(regen_db::PG, limits)?)?;
    let selection = ["a_empty", "b_values", "c_parent", "d_child"]
        .iter()
        .map(|t| relation(schema, t))
        .collect::<Vec<_>>();
    let source = NativeBinding {
        id: "fixture-pg-source".into(),
        generation: "fixture-pg-source-generation".into(),
        mode: Mode::Source,
        connection: ConnectionSpec::Postgresql {
            credential_file: source_credentials.into(),
            schema: schema.into(),
        },
        selection: selection.clone(),
        policy: policy.clone(),
    };
    let target = NativeBinding {
        id: "fixture-pg-target".into(),
        generation: "fixture-pg-target-generation".into(),
        mode: Mode::FreshTarget,
        connection: ConnectionSpec::Postgresql {
            credential_file: target_credentials.into(),
            schema: schema.into(),
        },
        selection,
        policy,
    };
    host.custody
        .save(&binding_name(&source.id)?, &source, false)
        .map_err(db_error)?;
    host.custody
        .save(&binding_name(&target.id)?, &target, false)
        .map_err(db_error)?;
    let baseline = baseline_flow(&mut host, &source, &target)?;
    let live = pg_live_checks(&host, source_credentials, schema, &source.policy)?;
    Ok(Json::object([
        ("format", Json::string("critx.native.db.fixture/1")),
        ("engine", Json::string("postgresql")),
        ("baseline", baseline),
        ("live_checks", live),
    ]))
}
fn pg_live_checks(
    host: &NativeAuthority,
    credentials: &Path,
    schema: &str,
    policy_path: &Path,
) -> Result<Json> {
    let limits = Limits::default();
    let s = quote(schema)?;
    let mut client = pg_connect(credentials, host.custody.uid, false)?;
    let mut tx = client
        .build_transaction()
        .isolation_level(postgres::IsolationLevel::Serializable)
        .read_only(false)
        .start()?;
    tx.batch_execute(&format!("CREATE TABLE {s}.concurrent(epoch int,payload bytea); INSERT INTO {s}.concurrent SELECT 0,decode('00000000000000000000000000000000','hex') FROM generate_series(1,100000); CREATE TABLE {s}.oversize(v text); INSERT INTO {s}.oversize SELECT repeat('x',8388609); CREATE TABLE {s}.array_value(v int[]); CREATE DOMAIN {s}.native_domain AS int; CREATE TABLE {s}.domain_value(v {s}.native_domain); CREATE TYPE {s}.native_enum AS ENUM('x'); CREATE TABLE {s}.enum_value(v {s}.native_enum); CREATE TABLE {s}.with_default(v int DEFAULT 1); CREATE TABLE {s}.with_check(v int CHECK(v>0)); CREATE TABLE {s}.with_generated(v int GENERATED ALWAYS AS(1) STORED); CREATE TABLE {s}.with_identity(v int GENERATED ALWAYS AS IDENTITY); CREATE TABLE {s}.indexed(v text); CREATE INDEX native_custom_index ON {s}.indexed(v); CREATE VIEW {s}.a_view AS SELECT v FROM {s}.indexed; CREATE TABLE {s}.with_trigger(v int); CREATE TRIGGER fixture_trigger BEFORE UPDATE ON {s}.with_trigger FOR EACH ROW EXECUTE FUNCTION pg_catalog.suppress_redundant_updates_trigger(); CREATE TABLE {s}.shadow_records(lease_version int,operation_id text,effect_receipt bytea)"))?;
    tx.commit()?;
    drop(client);
    let binding = |id: &str, table: &str| NativeBinding {
        id: id.into(),
        generation: format!("fixture-{id}-generation"),
        mode: Mode::Source,
        connection: ConnectionSpec::Postgresql {
            credential_file: credentials.into(),
            schema: schema.into(),
        },
        selection: vec![relation(schema, table)],
        policy: policy_path.into(),
    };
    let source = binding("fixture-pg-concurrent-source", "concurrent");
    let mut spool = storage(host, "fixture-pg-live", limits)?;
    let stop = Arc::new(AtomicBool::new(false));
    let writer_stop = stop.clone();
    let credential_file = credentials.to_owned();
    let uid = host.custody.uid;
    let writer_schema = s.clone();
    let writer = std::thread::spawn(move || -> Result<u64> {
        let mut client = pg_connect(&credential_file, uid, false)?;
        let mut commits = 0;
        let mut epoch = 1;
        while commits < 4 && !writer_stop.load(Ordering::Acquire) {
            let mut tx = client
                .build_transaction()
                .isolation_level(postgres::IsolationLevel::ReadCommitted)
                .read_only(false)
                .start()?;
            tx.execute(
                &format!("UPDATE {writer_schema}.concurrent SET epoch=$1"),
                &[&epoch],
            )?;
            tx.commit()?;
            commits += 1;
            epoch = 1 - epoch;
        }
        Ok(commits)
    });
    let never = regen_core::NeverCancel;
    let captured = capture(
        host,
        &source,
        "fixture-pg-consistent-capture",
        &mut spool,
        &never,
    );
    stop.store(true, Ordering::Release);
    let commits = writer.join().map_err(|_| {
        invalid(
            "inconsistent_snapshot",
            "fixture PostgreSQL writer panicked",
        )
    })??;
    let package = captured?;
    ensure(
        commits > 0,
        "fixture concurrent writer committed no PostgreSQL update",
    )?;
    let budget = Budget::new(limits, &never)?;
    let table = &package.schema.tables()?[0];
    let a =
        regen_db::codec::artifact(package.snapshot.get("tables")?.as_array()?[0].get("artifact")?)?;
    let mut first = None;
    let mut rows = 0u64;
    a.with_view(|a| {
        let mut stream = std::io::BufReader::with_capacity(
            8192,
            regen_db::codec::ArtifactStream::new(&package, a, &budget)?,
        );
        regen_db::codec::decode_borrowed_table(&mut stream, table, regen_db::PG, &budget, |r| {
            let regen_core::contracts::DbCell::V2(v) = &r.0[0] else {
                return Err(invalid(
                    "inconsistent_snapshot",
                    "fixture PostgreSQL epoch is not native integer",
                ));
            };
            let epoch = v.v.parse::<i64>().map_err(db_error)?;
            if let Some(first) = first {
                ensure(first == epoch, "mixed-time PostgreSQL native capture")?;
            } else {
                first = Some(epoch);
            }
            rows += 1;
            Ok(())
        })?;
        stream.get_mut().finish()
    })?;
    ensure(rows == 100000, "PostgreSQL consistency fixture lost rows")?;
    let flag = Arc::new(AtomicBool::new(false));
    let trigger = flag.clone();
    let cancel = Flag(flag);
    let began = Instant::now();
    let actor = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(10));
        trigger.store(true, Ordering::Release);
    });
    let result = capture(
        host,
        &source,
        "fixture-pg-cancelled-capture",
        &mut spool,
        &cancel,
    );
    actor.join().map_err(|_| {
        invalid(
            "inconsistent_snapshot",
            "fixture PostgreSQL cancellation actor panicked",
        )
    })?;
    let error = result.err().ok_or_else(|| {
        invalid(
            "inconsistent_snapshot",
            "PostgreSQL native capture unexpectedly completed before cancellation",
        )
    })?;
    ensure(
        error.disposition == regen_core::contracts::Disposition::Cancelled,
        "native PostgreSQL capture did not acknowledge cancellation",
    )?;
    let elapsed = began.elapsed().as_millis();
    ensure(
        elapsed <= u128::from(limits.cancel_grace_ms),
        "native PostgreSQL cancellation exceeded grace",
    )?;
    let cancellation_code = error.code;
    let mut forbidden = Vec::new();
    for (table, expected) in [
        ("oversize", "limit_exceeded"),
        ("array_value", "unsupported_type"),
        ("domain_value", "unsupported_type"),
        ("enum_value", "unsupported_type"),
        ("with_default", "unsupported_schema_object"),
        ("with_check", "unsupported_schema_object"),
        ("with_generated", "unsupported_schema_object"),
        ("with_identity", "unsupported_schema_object"),
        ("indexed", "unsupported_schema_object"),
        ("a_view", "unsupported_schema_object"),
        ("with_trigger", "unsupported_schema_object"),
    ] {
        let source = binding(&format!("fixture-pg-reject-{table}"), table);
        let error = capture(
            host,
            &source,
            &format!("fixture-pg-reject-{table}"),
            &mut spool,
            &never,
        )
        .err()
        .ok_or_else(|| {
            invalid(
                "inconsistent_snapshot",
                "forbidden native PostgreSQL fixture unexpectedly captured",
            )
        })?;
        ensure(
            error.code == expected,
            "forbidden PostgreSQL fixture returned wrong stable code",
        )?;
        forbidden.push(Json::object([
            ("case", Json::string(table)),
            ("observed_code", Json::string(error.code)),
        ]));
    }
    let shadow = binding("fixture-pg-shadow", "shadow_records");
    let shadow = capture(
        host,
        &shadow,
        "fixture-pg-shadow-diagnostic",
        &mut spool,
        &never,
    )?;
    let empty_schema = format!("{schema}_forbidden");
    let mut target = PostgresTarget::enroll(
        pg_connect(credentials, host.custody.uid, false)?,
        "fixture-pg-forbidden-target",
        "fixture-pg-forbidden-generation",
        &empty_schema,
    )?;
    let error = target
        .plan(
            &shadow,
            "fixture-pg-forbidden-import",
            "fixture-pg-forbidden-plan",
            &budget,
        )
        .err()
        .ok_or_else(|| {
            invalid(
                "unsafe_target",
                "disguised PostgreSQL runtime import plan unexpectedly admitted",
            )
        })?;
    let rejected = error.code == "unsafe_target";
    ensure(
        rejected,
        "disguised PostgreSQL runtime import did not return unsafe_target",
    )?;
    Ok(Json::object([
        ("snapshot_rows", regen_db::codec::number(rows)?),
        ("snapshot_epoch", Json::Integer(first.unwrap_or(-1))),
        (
            "concurrent_writer_commits",
            regen_db::codec::number(commits)?,
        ),
        ("cancellation_code", Json::string(cancellation_code)),
        (
            "cancellation_elapsed_ms",
            regen_db::codec::number(elapsed as u64)?,
        ),
        ("forbidden", Json::Array(forbidden)),
        ("disguised_runtime_rejected", Json::Bool(rejected)),
    ]))
}
/// Run actual fixture operations. No database/server/checkout is discovered and
/// the function never prints credentials, coordinates or machine paths.
pub fn run(args: Vec<OsString>) -> u8 {
    use clap::{Arg, Command};
    let arg = |s: &'static str| Arg::new(s).long(s).required(true).num_args(1);
    let command = Command::new("native_database")
        .subcommand_required(true)
        .subcommand(Command::new("sqlite").arg(arg("directory")))
        .subcommand(
            Command::new("postgresql")
                .arg(arg("directory"))
                .arg(arg("source-credentials"))
                .arg(arg("target-credentials"))
                .arg(arg("schema")),
        )
        .subcommand(
            Command::new("git")
                .arg(arg("directory"))
                .arg(arg("git"))
                .arg(arg("package")),
        );
    let m = match command.try_get_matches_from(args) {
        Ok(m) => m,
        Err(e) => return crate::terminal::usage(&e, std::io::stderr()),
    };
    let result = (|| -> Result<Json> {
        let (name, m) = m
            .subcommand()
            .ok_or_else(|| invalid("unsupported_type", "fixture command"))?;
        let v = |id: &str| {
            m.get_one::<String>(id)
                .map(String::as_str)
                .ok_or_else(|| invalid("unsupported_type", "fixture option"))
        };
        let directory = Path::new(v("directory")?);
        match name {
            "sqlite" => {
                let smoke = sqlite_smoke(directory)?;
                let concurrent = sqlite_concurrency(&directory.join("concurrency"))?;
                Ok(Json::object([
                    ("native", smoke),
                    ("concurrency", concurrent),
                ]))
            }
            "postgresql" => pg_fixture(
                directory,
                Path::new(v("source-credentials")?),
                Path::new(v("target-credentials")?),
                v("schema")?,
            ),
            "git" => git_fixture(directory, Path::new(v("git")?), Path::new(v("package")?)),
            _ => Err(invalid("unsupported_type", "fixture command")),
        }
    })();
    match result {
        Ok(result) => match result.canonical(1 << 20) {
            Ok(bytes) => crate::terminal::native_output(&bytes, b""),
            Err(e) => {
                crate::terminal::diagnostic(format_args!(
                    "database fixture: {}: {}",
                    e.code, e.message
                ));
                2
            }
        },
        Err(e) => {
            crate::terminal::diagnostic(format_args!(
                "database fixture: {}: {}",
                e.code, e.message
            ));
            2
        }
    }
}
// These fixture-writer commands are deliberately separate from TrustedIndex:
// only this explicit disposable-fixture entry point stages/commits local data.
fn fixture_git(git: &Path, work: &Path, args: &[&str], input: Option<&[u8]>) -> Result<Vec<u8>> {
    use std::process::{Command, Stdio};
    let mut command = Command::new(git);
    command
        .current_dir(work)
        .env_clear()
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("LC_ALL", "C")
        .env("PATH", "/usr/bin:/bin")
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "commit.gpgSign=false",
            "-c",
            "gc.auto=0",
            "-c",
            "maintenance.auto=false",
            "-c",
            "filter.native-fixture.required=false",
            "-c",
            "filter.native-fixture.clean=",
            "-c",
            "user.name=Native DB fixture",
            "-c",
            "user.email=native-fixture@example.invalid",
        ])
        .args(args)
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = command.spawn().map_err(db_error)?;
    if let Some(input) = input {
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| invalid("inconsistent_snapshot", "fixture Git stdin missing"))?;
        stdin.write_all(input).map_err(db_error)?;
    }
    let output = child.wait_with_output().map_err(db_error)?;
    if !output.status.success() {
        return Err(invalid(
            "inconsistent_snapshot",
            format!(
                "explicit disposable-fixture Git writer {} failed ({})",
                args.first().copied().unwrap_or("unknown"),
                output.status
            ),
        ));
    }
    if output.stdout.len() > 1 << 20 {
        return Err(limit());
    }
    Ok(output.stdout)
}
fn fixture_oid(git: &Path, work: &Path, bytes: &[u8]) -> Result<String> {
    let bytes = fixture_git(git, work, &["hash-object", "-w", "--stdin"], Some(bytes))?;
    let oid = std::str::from_utf8(&bytes).map_err(db_error)?.trim();
    if ![40, 64].contains(&oid.len()) || !oid.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(invalid(
            "inconsistent_snapshot",
            "fixture Git object identity",
        ));
    }
    Ok(oid.into())
}
fn index_blob(git: &Path, work: &Path, path: &str, bytes: &[u8], mode: &str) -> Result<()> {
    let oid = fixture_oid(git, work, bytes)?;
    fixture_git(
        git,
        work,
        &[
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("{mode},{oid},{path}"),
        ],
        None,
    )?;
    Ok(())
}
fn acquire_fixture_package(
    directory: &Path,
    storage: &mut CaptureStorage,
    budget: &Budget<'_>,
) -> Result<CapturePackage> {
    let root = HostRoot::authorize(directory)?;
    let inventory = root.capture("inventory.json", budget.limits.control_bytes)?;
    let value = regen_db::json::parse(&inventory, budget, false)?;
    let mut refs = Vec::new();
    let mut sources = std::collections::BTreeMap::new();
    for entry in value.get("entries")?.as_array()? {
        let a = regen_db::codec::artifact(entry.get("artifact")?)?;
        sources.insert(a.id().into(), package::artifact_filename(a.id())?);
        refs.push(a);
    }
    let metadata = refs.iter().collect::<Vec<_>>();
    let reader = regen_core::with_artifact_views(&metadata, |refs| {
        root.open_artifacts(&refs.iter().collect::<Vec<_>>(), &sources, &storage.limits)
    })?;
    CapturePackage::acquire(&inventory, &reader, storage, budget)
}
fn fixture_check(
    host: &NativeAuthority,
    git: &Path,
    work: &Path,
    policy: git::GitPolicy,
    storage: &mut CaptureStorage,
    budget: &Budget<'_>,
) -> Result<git::GitObservation> {
    let binary = native::binary().map_err(db_error)?;
    let binary = binary
        .as_str()
        .strip_prefix("sha256:")
        .ok_or_else(|| invalid("trust_required", "fixture checker binary identity"))?;
    let git_digest = Digest::from_reader(File::open(git).map_err(db_error)?).map_err(db_error)?;
    let git_digest = git_digest
        .as_str()
        .strip_prefix("sha256:")
        .ok_or_else(|| invalid("trust_required", "fixture Git identity"))?;
    let checker = git::TrustedIndex::enroll(
        git,
        git_digest,
        &work.join(".git"),
        work,
        "fixture-git-index",
        policy,
        binary,
        budget,
        Arc::new(regen_core::NeverCancel),
    )?;
    let cap = host.capability(
        "fixture-git-index",
        Action::Read,
        checker.request_bytes(),
        None,
    )?;
    checker.check(
        &Authority {
            governance: &host.governance,
            capability: &cap,
        },
        storage,
        budget.limits,
    )
}
fn git_fixture(directory: &Path, git: &Path, input: &Path) -> Result<Json> {
    ensure(
        git.is_absolute() && input.is_absolute(),
        "explicit absolute fixture Git and already-captured package required",
    )?;
    new_directory(directory)?;
    let root = directory.join("authority");
    NativeAuthority::initialize(&root, "native-git-fixture")?;
    let host = NativeAuthority::load(&root)?;
    let limits = Limits::default();
    let never = regen_core::NeverCancel;
    let budget = Budget::new(limits, &never)?;
    let mut spool = storage(&host, "git-fixture", limits)?;
    let package = acquire_fixture_package(input, &mut spool, &budget)?;
    let work = directory.join("checkout");
    new_directory(&work)?;
    fixture_git(
        git,
        &work,
        &["init", "--initial-branch=fixture", "--template=", "."],
        None,
    )?;
    let destinations = package
        .generation
        .outputs()
        .iter()
        .map(|a| {
            Ok((
                a.metadata.id().into(),
                package::artifact_filename(a.metadata.id())?,
            ))
        })
        .collect::<Result<Vec<_>>>()?;
    package::install(
        &HostRoot::authorize(&work)?,
        &package,
        &destinations,
        "db",
        &spool,
    )?;
    save(
        &work.join("db/inventory.json"),
        &package.generation.inventory_json()?,
    )?;
    fixture_git(git, &work, &["add", "--", "db"], None)?;
    let policy = git::GitPolicy {
        package_roots: vec!["db".into()],
        codec_policy_sha256: package
            .generation
            .get("codec-policy")
            .ok_or_else(|| invalid("inconsistent_snapshot", "fixture policy absent"))?
            .metadata
            .digest()
            .into(),
        allow_complete_package_deletion: false,
    };
    let added = fixture_check(&host, git, &work, policy.clone(), &mut spool, &budget)?;
    ensure(
        !added.record.get("staged_blobs")?.as_array()?.is_empty(),
        "fixture initial additions not bound",
    )?;
    host.custody
        .save_bytes(
            "fixture-git-additions.json",
            &added.record.canonical(limits.evidence_bytes)?,
            false,
        )
        .map_err(db_error)?;
    fixture_git(
        git,
        &work,
        &[
            "commit",
            "--no-gpg-sign",
            "--no-verify",
            "-m",
            "Native fixture baseline",
        ],
        None,
    )?;
    let table_id = package.schema.tables()?[0].get("id")?.as_str()?;
    let table_path = format!("db/{}", package::artifact_filename(table_id)?);
    fs::write(work.join(&table_path), b"untrusted worktree bytes\n").map_err(db_error)?;
    save(
        &work.join(".gitattributes"),
        b"db/** filter=native-fixture\n",
    )?;
    fixture_git(
        git,
        &work,
        &["config", "filter.native-fixture.clean", "false"],
        None,
    )?;
    fixture_git(
        git,
        &work,
        &["config", "filter.native-fixture.required", "true"],
        None,
    )?;
    new_directory(&work.join(".git/hooks"))?;
    let hook = work.join(".git/hooks/pre-commit");
    save(
        &hook,
        b"#!/bin/sh\nprintf invoked > hook-was-invoked\nexit 99\n",
    )?;
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o700)).map_err(db_error)?;
    let unchanged = fixture_check(&host, git, &work, policy.clone(), &mut spool, &budget)?;
    ensure(
        !work.join("hook-was-invoked").exists(),
        "checker invoked hook",
    )?;
    ensure(
        unchanged.record.get("staged_blobs")?.as_array()?.is_empty(),
        "worktree unexpectedly substituted for exact index",
    )?;
    let policy_path = "db/codec-policy.json";
    let policy_bytes = package
        .generation
        .get("codec-policy")
        .ok_or_else(|| invalid("inconsistent_snapshot", "fixture policy absent"))?
        .read_bytes(limits.control_bytes, &never)?;
    fixture_git(
        git,
        &work,
        &["update-index", "--force-remove", policy_path],
        None,
    )?;
    let missing = fixture_check(&host, git, &work, policy.clone(), &mut spool, &budget)
        .err()
        .ok_or_else(|| {
            invalid(
                "inconsistent_snapshot",
                "incomplete staged package unexpectedly admitted",
            )
        })?;
    index_blob(git, &work, policy_path, &policy_bytes, "100644")?;
    index_blob(git, &work, &table_path, b"invalid staged row\n", "100644")?;
    let corrupt = fixture_check(&host, git, &work, policy.clone(), &mut spool, &budget)
        .err()
        .ok_or_else(|| {
            invalid(
                "inconsistent_snapshot",
                "invalid exact staged table unexpectedly admitted",
            )
        })?;
    let mut original = Vec::new();
    package.write_artifact(table_id, &mut original, &budget)?;
    index_blob(git, &work, &table_path, &original, "100644")?;
    let mut unsafe_cases = Vec::new();
    index_blob(git, &work, "outside-link", b"db/schema.json", "120000")?;
    let symlink = fixture_check(&host, git, &work, policy.clone(), &mut spool, &budget)
        .err()
        .ok_or_else(|| invalid("unsafe_target", "staged symlink unexpectedly admitted"))?;
    unsafe_cases.push(Json::object([
        ("case", Json::string("symlink")),
        ("observed_code", Json::string(symlink.code)),
    ]));
    fixture_git(
        git,
        &work,
        &["update-index", "--force-remove", "outside-link"],
        None,
    )?;
    let head = fixture_git(git, &work, &["rev-parse", "HEAD"], None)?;
    let head = std::str::from_utf8(&head).map_err(db_error)?.trim();
    fixture_git(
        git,
        &work,
        &[
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("160000,{head},outside-submodule"),
        ],
        None,
    )?;
    let submodule = fixture_check(&host, git, &work, policy.clone(), &mut spool, &budget)
        .err()
        .ok_or_else(|| invalid("unsafe_target", "staged submodule unexpectedly admitted"))?;
    unsafe_cases.push(Json::object([
        ("case", Json::string("submodule")),
        ("observed_code", Json::string(submodule.code)),
    ]));
    fixture_git(
        git,
        &work,
        &["update-index", "--force-remove", "outside-submodule"],
        None,
    )?;
    let oid = fixture_oid(git, &work, b"conflict")?;
    fixture_git(
        git,
        &work,
        &["update-index", "--index-info"],
        Some(format!("100644 {oid} 1\tconflict\n100644 {oid} 2\tconflict\n").as_bytes()),
    )?;
    let conflict = fixture_check(&host, git, &work, policy.clone(), &mut spool, &budget)
        .err()
        .ok_or_else(|| invalid("unsafe_target", "unmerged index unexpectedly admitted"))?;
    unsafe_cases.push(Json::object([
        ("case", Json::string("unmerged")),
        ("observed_code", Json::string(conflict.code)),
    ]));
    fixture_git(
        git,
        &work,
        &["update-index", "--force-remove", "conflict"],
        None,
    )?;
    let escaped = fixture_git(
        git,
        &work,
        &[
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("100644,{oid},../escape"),
        ],
        None,
    );
    ensure(
        escaped.is_err(),
        "fixture Git unexpectedly accepted escaping path",
    )?;
    // Stage the complete deletion directly; porcelain rm consults the deliberately
    // hostile worktree filter. The read-only checker must still never invoke it.
    for (_, path) in &destinations {
        fixture_git(
            git,
            &work,
            &[
                "update-index",
                "--force-remove",
                "--",
                &format!("db/{path}"),
            ],
            None,
        )?;
    }
    fixture_git(
        git,
        &work,
        &["update-index", "--force-remove", "--", "db/inventory.json"],
        None,
    )?;
    let required = fixture_check(&host, git, &work, policy.clone(), &mut spool, &budget)
        .err()
        .ok_or_else(|| {
            invalid(
                "inconsistent_snapshot",
                "required complete package deletion unexpectedly admitted",
            )
        })?;
    let mut deletion_policy = policy;
    deletion_policy.allow_complete_package_deletion = true;
    let deleted = fixture_check(&host, git, &work, deletion_policy, &mut spool, &budget)?;
    ensure(
        deleted
            .record
            .get("staged_blobs")?
            .as_array()?
            .iter()
            .all(|b| {
                b.get("change")
                    .and_then(Json::as_str)
                    .is_ok_and(|s| s == "delete")
            }),
        "exact deletion blob inventory missing",
    )?;
    host.custody
        .save_bytes(
            "fixture-git-complete-deletion.json",
            &deleted.record.canonical(limits.evidence_bytes)?,
            false,
        )
        .map_err(db_error)?;
    Ok(Json::object([
        ("format", Json::string("critx.native.db.git-fixture/1")),
        (
            "addition_blob_count",
            regen_db::codec::number(added.record.get("staged_blobs")?.as_array()?.len() as u64)?,
        ),
        (
            "deletion_blob_count",
            regen_db::codec::number(deleted.record.get("staged_blobs")?.as_array()?.len() as u64)?,
        ),
        ("worktree_substitution", Json::Bool(false)),
        (
            "hook_invoked",
            Json::Bool(work.join("hook-was-invoked").exists()),
        ),
        ("missing_config_code", Json::string(missing.code)),
        ("corrupt_staged_table_code", Json::string(corrupt.code)),
        ("required_deletion_code", Json::string(required.code)),
        ("native_git_refuses_escape", Json::Bool(escaped.is_err())),
        ("unsafe_cases", Json::Array(unsafe_cases)),
    ]))
}
