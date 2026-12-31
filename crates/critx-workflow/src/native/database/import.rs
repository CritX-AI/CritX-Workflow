// SPDX-License-Identifier: SUL-1.0
use super::pg_driver as postgres;
use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use regen_core::contracts::*;
use regen_db::codec;
use std::io::BufReader;

const MARKER: &str = "critx_import_request_marker";
const MIGRATION_POLICY:&[u8]=b"critx.db.fresh-target/1\nengine-specific ordinary tables and explicit keys; empty target only; no migration; target-local unique request marker; reconcile original target without replay\n";
/// A plan can only be created from a validated package and an inspected native
/// fresh target. Its private bindings cannot be manufactured by deserialization.
pub struct ImportPlan {
    pub(crate) value: Json,
    pub(crate) bytes: Vec<u8>,
    pub(crate) input: String,
    pub(crate) target: String,
    pub(crate) generation: String,
    pub(crate) head: String,
    pub(crate) request: String,
    pub(crate) profile: String,
    pub(crate) authority_scope: Vec<u8>,
}
impl std::fmt::Debug for ImportPlan {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ImportPlan").finish_non_exhaustive()
    }
}
impl ImportPlan {
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }
    pub fn value(&self) -> &Json {
        &self.value
    }
    pub fn request_id(&self) -> &str {
        &self.request
    }
    pub fn authority_scope_bytes(&self) -> &[u8] {
        &self.authority_scope
    }
    fn check(
        &self,
        package: &CapturePackage,
        target: &str,
        generation: &str,
        auth: &Authority<'_>,
        budget: &Budget<'_>,
    ) -> Result<()> {
        package.verify(budget)?;
        if target != self.target
            || generation != self.generation
            || regen_core::sha256(&package.snapshot.canonical(budget.limits.control_bytes)?)
                != self.input
            || package.schema.profile()? != self.profile
        {
            return Err(invalid(
                "target_conflict",
                "plan/input/target/generation mismatch",
            ));
        }
        auth.check(
            target,
            Action::ExternalOperation,
            &self.bytes,
            Some(&format!("native:database:{target}")),
        )
    }
}
/// Commit observation is separate from independent readback. `committed` never
/// means schema/row equivalence. Unresolved acknowledgements require reconcile.
pub struct ImportObservation {
    pub receipt: Json,
    pub evidence: Json,
    pub committed: bool,
}
impl std::fmt::Debug for ImportObservation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ImportObservation")
            .field("committed", &self.committed)
            .finish_non_exhaustive()
    }
}
fn target(binding: &str, generation: &str, profile: &str, head: &str) -> Json {
    Json::object([
        ("binding_id", Json::string(binding)),
        (
            "target_class",
            Json::string(if profile == regen_db::SQLITE {
                "fresh_logical_database"
            } else {
                "fresh_schema"
            }),
        ),
        ("generation", Json::string(generation)),
        ("schema_sha256", Json::string(regen_core::sha256(b""))),
        ("head_sha256", Json::string(head)),
    ])
}
fn plan(
    package: &CapturePackage,
    request: &str,
    id: &str,
    binding: &str,
    generation: &str,
    head: &str,
    budget: &Budget<'_>,
) -> Result<ImportPlan> {
    package.verify(budget)?;
    if !regen_core::valid_id(request) || !regen_core::valid_id(id) {
        return Err(invalid(
            "duplicate_identity",
            "unique import request/plan ID required",
        ));
    }
    let mut operations = Vec::new();
    let schema_sha = package.snapshot.get("schema")?.get("sha256")?.as_str()?;
    for table in package.schema.tables()? {
        safe_application_table(table)?;
        let table_id = table.get("id")?;
        operations.push(operation(
            "create_table",
            table_id,
            schema_sha,
            Json::Null,
            0,
        )?);
        for c in table.get("constraints")?.as_array()? {
            operations.push(operation(
                match c.get("kind")?.as_str()? {
                    "primary_key" => "create_primary_key",
                    "unique" => "create_unique_key",
                    "foreign_key" => "create_foreign_key",
                    _ => {
                        return Err(regen_db::unsupported(
                            "unsupported_schema_object",
                            "import constraint",
                        ));
                    }
                },
                table_id,
                schema_sha,
                Json::Null,
                0,
            )?);
        }
        let entry = package
            .snapshot
            .get("tables")?
            .as_array()?
            .iter()
            .find(|v| v.get("id").is_ok_and(|id| id == table_id))
            .ok_or_else(|| invalid("inconsistent_snapshot", "input table population"))?;
        operations.push(operation(
            "insert_rows",
            table_id,
            schema_sha,
            entry.get("artifact")?.clone(),
            entry.get("rows")?.as_u64()?,
        )?);
        operations.push(operation(
            "verify_target",
            table_id,
            schema_sha,
            Json::Null,
            entry.get("rows")?.as_u64()?,
        )?);
    }
    let input = regen_core::sha256(&package.snapshot.canonical(budget.limits.control_bytes)?);
    let profile = package.schema.profile()?.to_owned();
    let target = target(binding, generation, &profile, head);
    let authority_document = Json::object([
        (
            "resource",
            Json::string(format!("native:database:{binding}")),
        ),
        ("action", Json::string("external_operation")),
        (
            "destination",
            Json::string(format!("native:database:{binding}")),
        ),
        ("input_sha256", Json::string(&input)),
        ("request_id", Json::string(request)),
    ]);
    let authority_bytes = authority_document.canonical(budget.limits.control_bytes)?;
    let authority_ref = artifact(
        "import-authority-scope",
        "import-authority-scope",
        "critx.db.authority-scope/1",
        &authority_bytes,
    )?;
    let native = capture_native(package, budget)?;
    let mut compatible = vec![package::binding(
        if profile == regen_db::SQLITE {
            "sqlite-native-import"
        } else {
            "postgresql-17-native-import"
        },
        MIGRATION_POLICY,
    )];
    for key in ["library", "driver", "locale"] {
        compatible.push(native.get(key)?.clone());
    }
    let value = Json::object([
        ("format", Json::string("regen.db.import-plan/1")),
        ("request_id", Json::string(request)),
        ("plan_id", Json::string(id)),
        ("input_sha256", Json::string(&input)),
        ("profile", Json::string(&profile)),
        ("schema_sha256", Json::string(schema_sha)),
        ("target", target),
        ("compatible_versions", Json::Array(compatible)),
        ("operations", Json::Array(operations)),
        ("exclusions", package.snapshot.get("omissions")?.clone()),
        (
            "authority_scope",
            Json::object([
                ("artifact", authority_ref),
                (
                    "schema",
                    package::binding("critx.db.authority-scope/1", MIGRATION_POLICY),
                ),
            ]),
        ),
        (
            "migration_policy",
            package::binding("critx.db.fresh-target/1", MIGRATION_POLICY),
        ),
    ]);
    let bytes = value.canonical(budget.limits.control_bytes)?;
    Ok(ImportPlan {
        value,
        bytes,
        input,
        target: binding.into(),
        generation: generation.into(),
        head: head.into(),
        request: request.into(),
        profile,
        authority_scope: authority_bytes,
    })
}
fn capture_native(package: &CapturePackage, budget: &Budget<'_>) -> Result<Json> {
    codec::artifact(package.snapshot.get("capture_receipt")?)?.with_view(|a| {
        let output = package
            .generation
            .get(a.id.0)
            .ok_or_else(|| invalid("inconsistent_snapshot", "capture receipt unavailable"))?;
        if !output.metadata.matches(a) {
            return Err(invalid(
                "inconsistent_snapshot",
                "capture receipt identity changed",
            ));
        }
        let bytes = output.read_bytes(budget.limits.control_bytes, budget.cancellation)?;
        let receipt = regen_db::json::parse(&bytes, budget, true)?;
        regen_db::records::receipt(&receipt, budget)?;
        Ok(receipt.get("native")?.clone())
    })
}
fn pg_compatible(
    client: &mut postgres::Client,
    package: &CapturePackage,
    budget: &Budget<'_>,
) -> Result<()> {
    budget.check()?;
    let mut tx = client
        .build_transaction()
        .isolation_level(postgres::IsolationLevel::RepeatableRead)
        .read_only(true)
        .start()?;
    pg::timeouts(&mut tx, budget.limits)?;
    let (actual, _) = pg::identity(&mut tx)?;
    tx.commit()?;
    if capture_native(package, budget)? != actual {
        return Err(regen_db::unsupported(
            "unsupported_type",
            "PostgreSQL import requires exact captured native version/build/driver/encoding/locale compatibility",
        ));
    }
    Ok(())
}

// Restore only the exact original privately retained plan; rederive the entire
// fixed operation inventory from its original sealed input. No target mutation,
// freshness reset, grant construction, retry or replay occurs here.
pub(crate) fn restore_plan(
    bytes: &[u8],
    package: &CapturePackage,
    binding: &str,
    generation: &str,
    budget: &Budget<'_>,
) -> Result<ImportPlan> {
    let v = regen_db::json::parse(bytes, budget, true)?;
    let target = v.get("target")?;
    if target.get("binding_id")?.as_str()? != binding
        || target.get("generation")?.as_str()? != generation
    {
        return Err(invalid(
            "target_conflict",
            "original retained plan target/generation mismatch",
        ));
    }
    let restored = plan(
        package,
        v.get("request_id")?.as_str()?,
        v.get("plan_id")?.as_str()?,
        binding,
        generation,
        target.get("head_sha256")?.as_str()?,
        budget,
    )?;
    if restored.bytes != bytes {
        return Err(invalid(
            "canonicalization_mismatch",
            "retained import plan differs from fixed native operation inventory",
        ));
    }
    Ok(restored)
}
fn operation(kind: &str, id: &Json, schema: &str, input: Json, rows: u64) -> Result<Json> {
    Ok(Json::object([
        ("kind", Json::string(kind)),
        ("table_id", id.clone()),
        ("schema_sha256", Json::string(schema)),
        ("input", input),
        ("rows", codec::number(rows)?),
    ]))
}
pub(crate) fn artifact(id: &str, role: &str, profile: &str, bytes: &[u8]) -> Result<Json> {
    let a = Json::object([
        ("id", Json::string(id)),
        ("role", Json::string(role)),
        ("media_type", Json::string("application/json")),
        (
            "profile",
            package::binding(profile, regen_db::provider::PROFILES_BYTES),
        ),
        ("bytes", codec::number(bytes.len() as u64)?),
        ("sha256", Json::string(regen_core::sha256(bytes))),
        ("display_name", Json::Null),
    ]);
    codec::artifact(&a)?;
    Ok(a)
}
fn observation(
    plan: &ImportPlan,
    disposition: &str,
    method: &str,
    actual: Option<&str>,
    budget: &Budget<'_>,
) -> Result<ImportObservation> {
    let evidence = Json::object([
        ("format", Json::string("critx.db.commit-observation/1")),
        ("method", Json::string(method)),
        ("request_id", Json::string(&plan.request)),
        ("plan_sha256", Json::string(regen_core::sha256(&plan.bytes))),
        ("input_sha256", Json::string(&plan.input)),
        ("target_binding_id", Json::string(&plan.target)),
        ("target_generation", Json::string(&plan.generation)),
        ("observed_marker", actual.map_or(Json::Null, Json::string)),
        ("observed_at", Json::string(timestamp()?)),
    ]);
    let ebytes = evidence.canonical(budget.limits.control_bytes)?;
    let receipt = Json::object([
        ("format", Json::string("regen.db.import-receipt/1")),
        (
            "plan",
            artifact(
                "import-plan",
                "import-plan",
                "regen.db.import-plan/1",
                &plan.bytes,
            )?,
        ),
        ("request_id", Json::string(&plan.request)),
        ("input_sha256", Json::string(&plan.input)),
        ("target", plan.value.get("target")?.clone()),
        ("disposition", Json::string(disposition)),
        (
            "commit_observation",
            Json::Array(vec![artifact(
                "commit-observation",
                "commit-observation",
                "critx.db.commit-observation/1",
                &ebytes,
            )?]),
        ),
        (
            "post_target",
            if disposition == "committed" {
                let mut t = plan.value.get("target")?.clone();
                if let Json::Object(v) = &mut t {
                    v.insert(
                        "head_sha256".into(),
                        Json::string(regen_core::sha256(&ebytes)),
                    );
                }
                t
            } else {
                Json::Null
            },
        ),
        ("recapture", Json::Null),
        ("verification", Json::Null),
        ("diagnostics", Json::Array(vec![])),
    ]);
    Ok(ImportObservation {
        receipt,
        evidence,
        committed: disposition == "committed",
    })
}
fn sqlite_head(connection: &rusqlite::Connection) -> Result<String> {
    let exists: bool = connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM main.sqlite_schema WHERE substr(name,1,7)<>'sqlite_')",
            [],
            |r| r.get(0),
        )
        .map_err(db_error)?;
    let application: i64 = connection
        .query_row("PRAGMA application_id", [], |r| r.get(0))
        .map_err(db_error)?;
    let version: i64 = connection
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .map_err(db_error)?;
    if exists || application != 0 || version != 0 {
        return Err(invalid(
            "migration_required",
            "existing SQLite target contains schema/application state; separately admitted migration required",
        ));
    }
    sqlite_identity_head(connection)
}
fn sqlite_identity_head(connection: &rusqlite::Connection) -> Result<String> {
    use std::os::unix::fs::MetadataExt;
    let path = connection.path().filter(|p| !p.is_empty()).ok_or_else(|| {
        invalid(
            "unsafe_target",
            "fresh target must be an explicitly owned file-backed SQLite database",
        )
    })?;
    let metadata = std::fs::symlink_metadata(path).map_err(db_error)?;
    if !metadata.is_file() || metadata.file_type().is_symlink() {
        return Err(invalid(
            "unsafe_target",
            "original regular SQLite target required",
        ));
    }
    let native = format!(
        "sqlite-original-target:{}:{}:{path}",
        metadata.dev(),
        metadata.ino()
    );
    Ok(regen_core::sha256(native.as_bytes()))
}
impl SqliteTarget {
    pub fn plan(
        &self,
        package: &CapturePackage,
        request: &str,
        id: &str,
        budget: &Budget<'_>,
    ) -> Result<ImportPlan> {
        if package.schema.profile()? != regen_db::SQLITE {
            return Err(regen_db::unsupported(
                "unsupported_type",
                "SQLite engine-specific import requires SQLite profile",
            ));
        }
        native_memory(budget.limits)?;
        for table in package.schema.tables()? {
            safe_application_table(table)?;
        }
        self.build.check(&self.connection)?;
        let tx = self.connection.unchecked_transaction().map_err(db_error)?;
        let head = sqlite_head(&tx)?;
        let p = plan(
            package,
            request,
            id,
            &self.binding,
            &self.generation,
            &head,
            budget,
        )?;
        tx.commit().map_err(db_error)?;
        Ok(p)
    }
    pub fn apply(
        &mut self,
        plan: &ImportPlan,
        package: &CapturePackage,
        auth: &Authority<'_>,
        budget: &Budget<'_>,
        cancel: &(dyn Cancellation + Sync),
    ) -> Result<ImportObservation> {
        plan.check(package, &self.binding, &self.generation, auth, budget)?;
        let commit_started = std::cell::Cell::new(false);
        let result = sqlite::guarded(
            &mut self.connection,
            budget.limits,
            cancel,
            |connection, clock| {
                // Acquire write reservation before checking freshness; no TOCTOU.
                let tx = rusqlite::Transaction::new_unchecked(
                    connection,
                    rusqlite::TransactionBehavior::Immediate,
                )
                .map_err(db_error)?;
                tx.execute_batch("PRAGMA defer_foreign_keys=ON")
                    .map_err(db_error)?;
                if sqlite_head(&tx)? != plan.head {
                    return Err(invalid(
                        "target_conflict",
                        "SQLite fresh target head changed",
                    ));
                }
                tx.execute_batch(&format!("CREATE TABLE {MARKER}(request_id TEXT PRIMARY KEY,target_binding TEXT NOT NULL,target_generation TEXT NOT NULL,plan_sha256 TEXT NOT NULL,input_sha256 TEXT NOT NULL) STRICT")).map_err(db_error)?;
                for table in package.schema.tables()? {
                    clock.statement();
                    safe_application_table(table)?;
                    tx.execute_batch(&create_table(table, regen_db::SQLITE, true)?)
                        .map_err(db_error)?;
                }
                for (table, entry) in package
                    .schema
                    .tables()?
                    .iter()
                    .zip(package.snapshot.get("tables")?.as_array()?)
                {
                    budget.check()?;
                    let sql = insert_sql(table, regen_db::SQLITE)?;
                    let mut stmt = tx.prepare(&sql).map_err(db_error)?;
                    let a = codec::artifact(entry.get("artifact")?)?;
                    a.with_view(|a| {
                        let stream = codec::ArtifactStream::new(package, a, budget)?;
                        let mut stream = BufReader::with_capacity(8192, stream);
                        codec::decode_borrowed_table(
                            &mut stream,
                            table,
                            regen_db::SQLITE,
                            budget,
                            |row| {
                                budget.check()?;
                                native_memory(budget.limits)?;
                                auth.check(
                                    &self.binding,
                                    Action::ExternalOperation,
                                    &plan.bytes,
                                    Some(&format!("native:database:{}", self.binding)),
                                )?;
                                let values = row
                                    .0
                                    .iter()
                                    .map(|cell| sqlite_value(cell))
                                    .collect::<Result<Vec<_>>>()?;
                                clock.statement();
                                stmt.execute(rusqlite::params_from_iter(values.iter()))
                                    .map_err(db_error)?;
                                clock.idle();
                                Ok(())
                            },
                        )?;
                        stream.get_mut().finish()
                    })?;
                }
                tx.execute(
                    &format!("INSERT INTO {MARKER} VALUES(?1,?2,?3,?4,?5)"),
                    rusqlite::params![
                        plan.request,
                        plan.target,
                        plan.generation,
                        regen_core::sha256(&plan.bytes),
                        plan.input
                    ],
                )
                .map_err(db_error)?;
                budget.check()?;
                native_memory(budget.limits)?;
                auth.check(
                    &self.binding,
                    Action::ExternalOperation,
                    &plan.bytes,
                    Some(&format!("native:database:{}", self.binding)),
                )?;
                clock.statement();
                commit_started.set(true);
                match tx.commit() {
                    Ok(()) => observation(
                        plan,
                        "committed",
                        "sqlite transaction commit acknowledged",
                        Some(&regen_core::sha256(&plan.bytes)),
                        budget,
                    ),
                    Err(_) => observation(
                        plan,
                        "unresolved",
                        "SQLite commit response unavailable; inspect original marker without replay",
                        None,
                        budget,
                    ),
                }
            },
        );
        match result {
            Err(_) if commit_started.get() => observation(
                plan,
                "unresolved",
                "commit_unknown: original SQLite request marker must be reconciled without replay",
                None,
                budget,
            ),
            other => other,
        }
    }
    pub fn reconcile(
        &self,
        plan: &ImportPlan,
        auth: &Authority<'_>,
        budget: &Budget<'_>,
    ) -> Result<ImportObservation> {
        auth.check(
            &self.binding,
            Action::ExternalOperation,
            &plan.bytes,
            Some(&format!("native:database:{}", self.binding)),
        )?;
        if plan.target != self.binding || plan.generation != self.generation {
            return Err(invalid(
                "target_conflict",
                "original target generation required",
            ));
        }
        if sqlite_identity_head(&self.connection)? != plan.head {
            return Err(invalid(
                "target_conflict",
                "original native SQLite file target changed; no replay",
            ));
        }
        let exists: i64 = self
            .connection
            .query_row(
                "SELECT count(*) FROM main.sqlite_schema WHERE type='table' AND name=?1",
                [MARKER],
                |r| r.get(0),
            )
            .map_err(db_error)?;
        if exists == 0 {
            return observation(
                plan,
                "unresolved",
                "original SQLite target has no request marker; no replay authorized",
                None,
                budget,
            );
        }
        let marker:std::result::Result<(String,String,String,String),_>=self.connection.query_row(&format!("SELECT target_binding,target_generation,plan_sha256,input_sha256 FROM {MARKER} WHERE request_id=?1"),[&plan.request],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?)));
        match marker {
            Ok((binding, generation, digest, input))
                if binding == plan.target
                    && generation == plan.generation
                    && digest == regen_core::sha256(&plan.bytes)
                    && input == plan.input =>
            {
                observation(
                    plan,
                    "committed",
                    "original SQLite target/request marker read",
                    Some(&digest),
                    budget,
                )
            }
            Ok(_) => observation(
                plan,
                "conflict",
                "original request marker binding conflict",
                None,
                budget,
            ),
            Err(rusqlite::Error::QueryReturnedNoRows) => observation(
                plan,
                "unresolved",
                "original request marker absent; no replay authorized",
                None,
                budget,
            ),
            Err(_) => observation(
                plan,
                "unresolved",
                "original request marker unavailable; no replay authorized",
                None,
                budget,
            ),
        }
    }
}
fn sqlite_value(cell: &DbCell<'_>) -> Result<rusqlite::types::Value> {
    use rusqlite::types::Value;
    Ok(match cell {
        DbCell::V0(_) => Value::Null,
        DbCell::V2(v) => Value::Integer(v.v.parse().map_err(db_error)?),
        DbCell::V5(v) => Value::Real(f64::from_bits(
            u64::from_str_radix(v.bits, 16).map_err(db_error)?,
        )),
        DbCell::V6(v) => Value::Text(v.v.into()),
        DbCell::V7(v) => Value::Blob(STANDARD.decode(v.v).map_err(db_error)?),
        _ => {
            return Err(regen_db::unsupported(
                "unsupported_type",
                "non-SQLite cell in SQLite import",
            ));
        }
    })
}
fn names(v: &Json) -> Result<String> {
    v.as_array()?
        .iter()
        .map(|v| quote(v.as_str()?))
        .collect::<Result<Vec<_>>>()
        .map(|v| v.join(","))
}
fn table_relation(t: &Json) -> Result<Relation> {
    Ok(Relation {
        schema: t.get("schema_name")?.as_str()?.into(),
        table: t.get("table_name")?.as_str()?.into(),
    })
}
fn create_table(table: &Json, profile: &str, foreign: bool) -> Result<String> {
    let mut defs = Vec::new();
    for c in table.get("columns")?.as_array()? {
        let ty = c.get("native_type")?;
        let native = if profile == regen_db::SQLITE {
            quote(ty.get("declared_type")?.as_str()?).or_else(|_| {
                if ty.get("declared_type")?.as_str()?.is_empty() {
                    Ok(String::new())
                } else {
                    Err(limit())
                }
            })?
        } else {
            pg_type(ty)?
        };
        defs.push(format!(
            "{} {}{}",
            quote(c.get("name")?.as_str()?)?,
            native,
            if c.get("nullable")?.as_bool()? {
                ""
            } else {
                " NOT NULL"
            }
        ));
    }
    for c in table.get("constraints")?.as_array()? {
        if foreign || c.get("kind")?.as_str()? != "foreign_key" {
            defs.push(constraint(c, profile)?);
        }
    }
    let mut sql = format!(
        "CREATE {}TABLE {} ({})",
        if profile == regen_db::PG
            && table.get("flags")?.get("persistence")?.as_str()? == "unlogged"
        {
            "UNLOGGED "
        } else {
            ""
        },
        qualified(&table_relation(table)?)?,
        defs.join(",")
    );
    if profile == regen_db::SQLITE {
        let flags = table.get("flags")?;
        if flags.get("strict")?.as_bool()? {
            sql.push_str(" STRICT");
        }
        if flags.get("without_rowid")?.as_bool()? {
            if flags.get("strict")?.as_bool()? {
                sql.push(',');
            }
            sql.push_str(" WITHOUT ROWID");
        }
    }
    Ok(sql)
}
fn constraint(c: &Json, profile: &str) -> Result<String> {
    let prefix = format!("CONSTRAINT {} ", quote(c.get("name")?.as_str()?)?);
    let cols = names(c.get("columns")?)?;
    Ok(format!(
        "{prefix}{}",
        match c.get("kind")?.as_str()? {
            "primary_key" => format!("PRIMARY KEY ({cols})"),
            "unique" => format!(
                "UNIQUE{} ({cols})",
                if profile == regen_db::PG && !c.get("nulls_distinct")?.as_bool()? {
                    " NULLS NOT DISTINCT"
                } else {
                    ""
                }
            ),
            "foreign_key" => {
                let target = if profile == regen_db::SQLITE {
                    quote(c.get("referenced_table")?.as_str()?)?
                } else {
                    qualified(&Relation {
                        schema: c.get("referenced_schema")?.as_str()?.into(),
                        table: c.get("referenced_table")?.as_str()?.into(),
                    })?
                };
                let action = |key| -> Result<&'static str> {
                    Ok(match c.get(key)?.as_str()? {
                        "no_action" => "NO ACTION",
                        "restrict" => "RESTRICT",
                        "cascade" => "CASCADE",
                        "set_null" => "SET NULL",
                        "set_default" => "SET DEFAULT",
                        _ => {
                            return Err(regen_db::unsupported(
                                "unsupported_schema_object",
                                "FK action",
                            ));
                        }
                    })
                };
                format!(
                    "FOREIGN KEY ({cols}) REFERENCES {target} ({}) MATCH {} ON UPDATE {} ON DELETE {} {} {}",
                    names(c.get("referenced_columns")?)?,
                    if c.get("match")?.as_str()? == "full" {
                        "FULL"
                    } else {
                        "SIMPLE"
                    },
                    action("on_update")?,
                    action("on_delete")?,
                    if c.get("deferrable")?.as_bool()? {
                        "DEFERRABLE"
                    } else {
                        "NOT DEFERRABLE"
                    },
                    if c.get("initially_deferred")?.as_bool()? {
                        "INITIALLY DEFERRED"
                    } else {
                        "INITIALLY IMMEDIATE"
                    }
                )
            }
            _ =>
                return Err(regen_db::unsupported(
                    "unsupported_schema_object",
                    "import constraint"
                )),
        }
    ))
}
fn pg_type(ty: &Json) -> Result<String> {
    let n = ty.get("name")?.as_str()?;
    let mut out = format!("pg_catalog.{}", quote(n)?);
    match n {
        "numeric" => {
            if !matches!(ty.get("precision")?, Json::Null) {
                out.push_str(&format!(
                    "({},{})",
                    ty.get("precision")?.as_i64()?,
                    ty.get("scale")?.as_i64()?
                ));
            }
        }
        "varchar" => {
            if !matches!(ty.get("length")?, Json::Null) {
                out.push_str(&format!("({})", ty.get("length")?.as_i64()?));
            }
        }
        "timestamp" | "timestamptz" => {
            out.push_str(&format!("({})", ty.get("precision")?.as_i64()?))
        }
        _ => {}
    }
    Ok(out)
}
fn insert_sql(table: &Json, profile: &str) -> Result<String> {
    let cols = table.get("columns")?.as_array()?;
    let names = cols
        .iter()
        .map(|c| quote(c.get("name")?.as_str()?))
        .collect::<Result<Vec<_>>>()?
        .join(",");
    let params = (1..=cols.len())
        .map(|i| {
            if profile == regen_db::SQLITE {
                format!("?{i}")
            } else {
                format!("${i}")
            }
        })
        .collect::<Vec<_>>()
        .join(",");
    Ok(format!(
        "INSERT INTO {} ({names}) VALUES ({params})",
        qualified(&table_relation(table)?)?
    ))
}

impl PostgresTarget {
    pub fn plan(
        &mut self,
        package: &CapturePackage,
        request: &str,
        id: &str,
        budget: &Budget<'_>,
    ) -> Result<ImportPlan> {
        if package.schema.profile()? != regen_db::PG {
            return Err(regen_db::unsupported(
                "unsupported_type",
                "PostgreSQL engine-specific import requires PostgreSQL profile",
            ));
        }
        native_memory(budget.limits)?;
        for table in package.schema.tables()? {
            safe_application_table(table)?;
        }
        if package.schema.tables()?.iter().any(|t| {
            t.get("schema_name")
                .and_then(Json::as_str)
                .is_ok_and(|s| s != self.schema)
        }) {
            return Err(regen_db::unsupported(
                "unsupported_schema_object",
                "fresh target schema must preserve every original selected schema name",
            ));
        }
        pg_compatible(&mut self.client, package, budget)?;
        let row=self.client.query_one("SELECT current_setting('server_version_num')::int,EXISTS(SELECT 1 FROM pg_namespace WHERE nspname=$1)",&[&self.schema]).map_err(db_error)?;
        let version: i32 = row.get(0);
        let exists: bool = row.get(1);
        if version / 10000 != 17 {
            return Err(regen_db::unsupported(
                "unsupported_type",
                "PostgreSQL 17 target required",
            ));
        }
        if exists {
            return Err(invalid(
                "migration_required",
                "existing target schema requires separately admitted migration; never auto-migrate",
            ));
        }
        let head = pg_identity_head(&self.client, &self.schema);
        plan(
            package,
            request,
            id,
            &self.binding,
            &self.generation,
            &head,
            budget,
        )
    }
    pub fn apply(
        &mut self,
        plan: &ImportPlan,
        package: &CapturePackage,
        auth: &Authority<'_>,
        budget: &Budget<'_>,
        cancel: &(dyn Cancellation + Sync),
    ) -> Result<ImportObservation> {
        plan.check(package, &self.binding, &self.generation, auth, budget)?;
        if pg_identity_head(&self.client, &self.schema) != plan.head {
            return Err(invalid(
                "target_conflict",
                "original native PostgreSQL target identity changed",
            ));
        }
        let token = self.client.cancel_token();
        let done = std::sync::atomic::AtomicBool::new(false);
        let began = Instant::now();
        std::thread::scope(|scope| {
            let done = &done;
            let capture_ms = budget.limits.capture_ms;
            scope.spawn(move || {
                while !done.load(std::sync::atomic::Ordering::Acquire) {
                    if cancel.is_cancelled()
                        || began.elapsed().as_millis() >= u128::from(capture_ms)
                    {
                        let _ = token.cancel_query(postgres::NoTls);
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
            });
            let result = (|| {
                pg_compatible(&mut self.client, package, budget)?;
                let mut tx = self
                    .client
                    .build_transaction()
                    .isolation_level(postgres::IsolationLevel::Serializable)
                    .read_only(false)
                    .start()
                    .map_err(db_error)?;
                pg::timeouts(&mut tx, budget.limits)?;
                let exists: bool = tx
                    .query_one(
                        "SELECT EXISTS(SELECT 1 FROM pg_namespace WHERE nspname=$1)",
                        &[&self.schema],
                    )
                    .map_err(db_error)?
                    .get(0);
                if exists {
                    return Err(invalid(
                        "target_conflict",
                        "original fresh PostgreSQL schema precondition changed",
                    ));
                }
                tx.batch_execute(&format!("CREATE SCHEMA {}", quote(&self.schema)?))
                    .map_err(db_error)?;
                let marker = format!("{}.{}", quote(&self.schema)?, quote(MARKER)?);
                tx.batch_execute(&format!("CREATE TABLE {marker}(request_id pg_catalog.text PRIMARY KEY,target_binding pg_catalog.text NOT NULL,target_generation pg_catalog.text NOT NULL,plan_sha256 pg_catalog.text NOT NULL,input_sha256 pg_catalog.text NOT NULL)")).map_err(db_error)?;
                for table in package.schema.tables()? {
                    budget.check()?;
                    safe_application_table(table)?;
                    tx.batch_execute(&create_table(table, regen_db::PG, false)?)
                        .map_err(db_error)?;
                }
                for (table, entry) in package
                    .schema
                    .tables()?
                    .iter()
                    .zip(package.snapshot.get("tables")?.as_array()?)
                {
                    let statement = tx
                        .prepare(&insert_sql(table, regen_db::PG)?)
                        .map_err(db_error)?;
                    let a = codec::artifact(entry.get("artifact")?)?;
                    a.with_view(|a| {
                        let stream = codec::ArtifactStream::new(package, a, budget)?;
                        let mut stream = BufReader::with_capacity(8192, stream);
                        codec::decode_borrowed_table(
                            &mut stream,
                            table,
                            regen_db::PG,
                            budget,
                            |row| {
                                budget.check()?;
                                native_memory(budget.limits)?;
                                auth.check(
                                    &self.binding,
                                    Action::ExternalOperation,
                                    &plan.bytes,
                                    Some(&format!("native:database:{}", self.binding)),
                                )?;
                                let values = row
                                    .0
                                    .iter()
                                    .zip(table.get("columns")?.as_array()?)
                                    .map(|(cell, column)| {
                                        pg_value(cell, column.get("native_type")?, budget)
                                    })
                                    .collect::<Result<Vec<_>>>()?;
                                let parameters = values
                                    .iter()
                                    .map(|v| v as &(dyn postgres::types::ToSql + Sync))
                                    .collect::<Vec<_>>();
                                tx.execute(&statement, &parameters).map_err(db_error)?;
                                Ok(())
                            },
                        )?;
                        stream.get_mut().finish()
                    })?;
                }
                // Every FK is installed and validated after all bounded rows;
                // cycles need no altered original deferral/enforcement semantics.
                for table in package.schema.tables()? {
                    for c in table.get("constraints")?.as_array()? {
                        if c.get("kind")?.as_str()? == "foreign_key" {
                            tx.batch_execute(&format!(
                                "ALTER TABLE {} ADD {}",
                                qualified(&table_relation(table)?)?,
                                constraint(c, regen_db::PG)?
                            ))
                            .map_err(db_error)?;
                        }
                    }
                }
                tx.execute(
                    &format!("INSERT INTO {marker} VALUES($1,$2,$3,$4,$5)"),
                    &[
                        &plan.request,
                        &plan.target,
                        &plan.generation,
                        &regen_core::sha256(&plan.bytes),
                        &plan.input,
                    ],
                )
                .map_err(db_error)?;
                budget.check()?;
                native_memory(budget.limits)?;
                auth.check(
                    &self.binding,
                    Action::ExternalOperation,
                    &plan.bytes,
                    Some(&format!("native:database:{}", self.binding)),
                )?;
                match tx.commit() {
                    Ok(()) => observation(
                        plan,
                        "committed",
                        "PostgreSQL transaction commit acknowledged",
                        Some(&regen_core::sha256(&plan.bytes)),
                        budget,
                    ),
                    Err(_) => observation(
                        plan,
                        "unresolved",
                        "PostgreSQL commit response unavailable; inspect original marker without replay",
                        None,
                        budget,
                    ),
                }
            })();
            done.store(true, std::sync::atomic::Ordering::Release);
            result
        })
    }
    pub fn reconcile(
        &mut self,
        plan: &ImportPlan,
        auth: &Authority<'_>,
        budget: &Budget<'_>,
    ) -> Result<ImportObservation> {
        auth.check(
            &self.binding,
            Action::ExternalOperation,
            &plan.bytes,
            Some(&format!("native:database:{}", self.binding)),
        )?;
        if plan.target != self.binding || plan.generation != self.generation {
            return Err(invalid(
                "target_conflict",
                "original target generation required",
            ));
        }
        if pg_identity_head(&self.client, &self.schema) != plan.head {
            return Err(invalid(
                "target_conflict",
                "original native PostgreSQL target identity changed; no replay",
            ));
        }
        let marker = format!("{}.{}", quote(&self.schema)?, quote(MARKER)?);
        let mut tx = self
            .client
            .build_transaction()
            .isolation_level(postgres::IsolationLevel::RepeatableRead)
            .read_only(true)
            .start()
            .map_err(db_error)?;
        pg::timeouts(&mut tx, budget.limits)?;
        let exists: bool = tx
            .query_one("SELECT to_regclass($1) IS NOT NULL", &[&marker])
            .map_err(db_error)?
            .get(0);
        if !exists {
            return observation(
                plan,
                "unresolved",
                "original PostgreSQL target has no marker; no replay authorized",
                None,
                budget,
            );
        }
        let row=tx.query_opt(&format!("SELECT target_binding,target_generation,plan_sha256,input_sha256 FROM {marker} WHERE request_id=$1"),&[&plan.request]).map_err(db_error)?;
        let Some(row) = row else {
            return observation(
                plan,
                "unresolved",
                "original request marker absent; no replay authorized",
                None,
                budget,
            );
        };
        let binding: String = row.get(0);
        let generation: String = row.get(1);
        let digest: String = row.get(2);
        let input: String = row.get(3);
        if binding == plan.target
            && generation == plan.generation
            && digest == regen_core::sha256(&plan.bytes)
            && input == plan.input
        {
            observation(
                plan,
                "committed",
                "original PostgreSQL target/request marker read",
                Some(&digest),
                budget,
            )
        } else {
            observation(
                plan,
                "conflict",
                "original request marker binding conflict",
                None,
                budget,
            )
        }
    }
}
fn pg_identity_head(client: &postgres::Client, schema: &str) -> String {
    regen_core::sha256(format!("absent-pg-schema:{}:{schema}\n", client.identity()).as_bytes())
}
struct Parameter(Option<Vec<u8>>);
impl std::fmt::Debug for Parameter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Parameter").finish_non_exhaustive()
    }
}
impl postgres::types::ToSql for Parameter {
    fn to_sql(
        &self,
        _: &postgres::types::Type,
        out: &mut bytes::BytesMut,
    ) -> std::result::Result<postgres::types::IsNull, Box<dyn std::error::Error + Sync + Send>>
    {
        match &self.0 {
            None => Ok(postgres::types::IsNull::Yes),
            Some(v) => {
                out.extend_from_slice(v);
                Ok(postgres::types::IsNull::No)
            }
        }
    }
    fn accepts(_: &postgres::types::Type) -> bool {
        true
    }
    postgres::types::to_sql_checked!();
}
fn pg_value(cell: &DbCell<'_>, ty: &Json, budget: &Budget<'_>) -> Result<Parameter> {
    let n = ty.get("name")?.as_str()?;
    Ok(Parameter(Some(match cell {
        DbCell::V0(_) => return Ok(Parameter(None)),
        DbCell::V1(v) => vec![u8::from(v.v.0)],
        DbCell::V2(v) => {
            let i: i64 = v.v.parse().map_err(db_error)?;
            match n {
                "int2" => i16::try_from(i).map_err(db_error)?.to_be_bytes().to_vec(),
                "int4" => i32::try_from(i).map_err(db_error)?.to_be_bytes().to_vec(),
                "int8" => i.to_be_bytes().to_vec(),
                _ => {
                    return Err(regen_db::unsupported(
                        "unsupported_type",
                        "integer native width",
                    ));
                }
            }
        }
        DbCell::V3(v) => numeric_parameter(v.c.0, v.e, budget)?,
        DbCell::V4(v) => u32::from_str_radix(v.bits, 16)
            .map_err(db_error)?
            .to_be_bytes()
            .to_vec(),
        DbCell::V5(v) => u64::from_str_radix(v.bits, 16)
            .map_err(db_error)?
            .to_be_bytes()
            .to_vec(),
        DbCell::V6(v) => v.v.as_bytes().to_vec(),
        DbCell::V7(v) => STANDARD.decode(v.v).map_err(db_error)?,
        DbCell::V8(v) => {
            let h = v.v.replace('-', "");
            (0..16)
                .map(|i| u8::from_str_radix(&h[i * 2..i * 2 + 2], 16).map_err(db_error))
                .collect::<Result<_>>()?
        }
        DbCell::V9(v) => v
            .days
            .parse::<i32>()
            .map_err(db_error)?
            .to_be_bytes()
            .to_vec(),
        DbCell::V10(v) => {
            v.us.parse::<i64>()
                .map_err(db_error)?
                .to_be_bytes()
                .to_vec()
        }
        DbCell::V11(v) => {
            v.us.parse::<i64>()
                .map_err(db_error)?
                .to_be_bytes()
                .to_vec()
        }
        DbCell::V12(v) => v.v.as_bytes().to_vec(),
        DbCell::V13(v) => {
            let mut out = vec![1];
            jsonb_parameter(v.v, &mut out, budget, 0)?;
            out
        }
    })))
}
fn numeric_parameter(coefficient: &str, exponent: i64, budget: &Budget<'_>) -> Result<Vec<u8>> {
    if exponent.unsigned_abs() > budget.limits.exponent_abs {
        return Err(limit());
    }
    let scale = if exponent < 0 {
        exponent.unsigned_abs()
    } else {
        0
    };
    let negative = coefficient.starts_with('-');
    let mut digits = coefficient.trim_start_matches('-').to_owned();
    if digits.len() as u64 > budget.limits.coefficient_digits {
        return Err(limit());
    }
    // The admitted column's negative scale preserves a positive cell exponent.
    // PostgreSQL's binary dscale is nonnegative: expand only the wire coefficient.
    if exponent > 0 {
        digits.extend(std::iter::repeat_n('0', exponent as usize));
    }
    if digits.len() as u64 <= scale {
        digits.insert_str(0, &"0".repeat((scale + 1 - digits.len() as u64) as usize));
    }
    let integer = digits.len() - scale as usize;
    let left = (4 - integer % 4) % 4;
    let right = (4 - scale as usize % 4) % 4;
    digits.insert_str(0, &"0".repeat(left));
    digits.push_str(&"0".repeat(right));
    let mut groups = digits
        .as_bytes()
        .chunks(4)
        .map(|s| {
            std::str::from_utf8(s)
                .map_err(db_error)?
                .parse::<u16>()
                .map_err(db_error)
        })
        .collect::<Result<Vec<_>>>()?;
    let mut weight = ((integer + left) / 4) as i16 - 1;
    let leading = groups
        .iter()
        .position(|group| *group != 0)
        .unwrap_or(groups.len());
    groups.drain(..leading);
    weight -= leading as i16;
    while groups.last() == Some(&0) {
        groups.pop();
    }
    if groups.is_empty() {
        weight = 0;
    }
    let mut out = Vec::with_capacity(8 + groups.len() * 2);
    out.extend_from_slice(&(groups.len() as i16).to_be_bytes());
    out.extend_from_slice(&weight.to_be_bytes());
    out.extend_from_slice(
        &(if negative && coefficient != "-0" {
            0x4000u16
        } else {
            0
        })
        .to_be_bytes(),
    );
    out.extend_from_slice(&(scale as i16).to_be_bytes());
    for group in groups {
        out.extend_from_slice(&group.to_be_bytes());
    }
    Ok(out)
}
fn jsonb_parameter(
    node: &JsonbNode<'_>,
    out: &mut Vec<u8>,
    budget: &Budget<'_>,
    depth: u64,
) -> Result<()> {
    budget.check()?;
    if depth > budget.limits.depth {
        return Err(limit());
    }
    match node {
        JsonbNode::V0(_) => out.extend_from_slice(b"null"),
        JsonbNode::V1(v) => out.extend_from_slice(if v.value.0 { b"true" } else { b"false" }),
        JsonbNode::V2(v) => serde_json::to_writer(&mut *out, v.value).map_err(db_error)?,
        JsonbNode::V3(v) => {
            out.extend_from_slice(v.value.c.0.as_bytes());
            out.push(b'e');
            out.extend_from_slice(v.value.e.to_string().as_bytes());
        }
        JsonbNode::V4(v) => {
            out.push(b'[');
            for (i, n) in v.value.iter().enumerate() {
                if i > 0 {
                    out.push(b',');
                }
                jsonb_parameter(n, out, budget, depth + 1)?;
            }
            out.push(b']');
        }
        JsonbNode::V5(v) => {
            out.push(b'{');
            for (i, e) in v.value.iter().enumerate() {
                if i > 0 {
                    out.push(b',');
                }
                serde_json::to_writer(&mut *out, e.key).map_err(db_error)?;
                out.push(b':');
                jsonb_parameter(e.value, out, budget, depth + 1)?;
            }
            out.push(b'}');
        }
    }
    if out.len() as u64 > budget.limits.decoded_cell_bytes {
        return Err(limit());
    }
    Ok(())
}

/// Independent typed DB03 comparison over a separately authorized recapture.
/// This returns dimension-specific observations, never a verified boolean.
pub fn compare_recapture(
    source: &CapturePackage,
    recapture: &CapturePackage,
    budget: &Budget<'_>,
) -> Result<Vec<regen_db::compare::Comparison>> {
    source.verify(budget)?;
    recapture.verify(budget)?;
    if source.schema.profile()? != recapture.schema.profile()?
        || source.schema.tables()?.len() != recapture.schema.tables()?.len()
    {
        return Err(invalid(
            "inconsistent_snapshot",
            "recapture profile/table population differs",
        ));
    }
    let mut results = Vec::new();
    for ((left, right), (le, re)) in source
        .schema
        .tables()?
        .iter()
        .zip(recapture.schema.tables()?)
        .zip(
            source
                .snapshot
                .get("tables")?
                .as_array()?
                .iter()
                .zip(recapture.snapshot.get("tables")?.as_array()?),
        )
    {
        let la = codec::artifact(le.get("artifact")?)?;
        let ra = codec::artifact(re.get("artifact")?)?;
        let result = la.with_view(|la| {
            ra.with_view(|ra| {
                let mut l =
                    BufReader::with_capacity(8192, codec::ArtifactStream::new(source, la, budget)?);
                let mut r = BufReader::with_capacity(
                    8192,
                    codec::ArtifactStream::new(recapture, ra, budget)?,
                );
                let result = regen_db::compare::rows(
                    &mut l,
                    &mut r,
                    left,
                    right,
                    source.schema.profile()?,
                    budget,
                )?;
                l.get_mut().finish()?;
                r.get_mut().finish()?;
                Ok(result)
            })
        })?;
        results.push(result);
    }
    Ok(results)
}
