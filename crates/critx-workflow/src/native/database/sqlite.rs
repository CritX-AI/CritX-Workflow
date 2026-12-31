// SPDX-License-Identifier: SUL-1.0
use super::cells::Scalar;
use super::*;
use regen_db::schema::Schema;
use rusqlite::{Connection, OpenFlags, limits::Limit, types::ValueRef};
use std::{
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

/// Exact library source identity admitted by the native host, including a fixed
/// descendant's source ID. This record cannot open or authorize a database.
#[derive(Clone, Debug)]
pub struct SqliteBuild {
    pub version: String,
    pub source_id: String,
}
impl SqliteBuild {
    pub fn observe() -> Result<Self> {
        let connection = Connection::open_in_memory().map_err(db_error)?;
        let source_id = connection
            .query_row("SELECT sqlite_source_id()", [], |r| r.get(0))
            .map_err(db_error)?;
        Ok(Self {
            version: rusqlite::version().into(),
            source_id,
        })
    }
    pub(crate) fn check(&self, connection: &Connection) -> Result<()> {
        let source: String = connection
            .query_row("SELECT sqlite_source_id()", [], |r| r.get(0))
            .map_err(db_error)?;
        let version = rusqlite::version();
        if version != self.version
            || source != self.source_id
            || rusqlite::version_number() < 3_051_003
        {
            return Err(regen_db::unsupported(
                "unsupported_type",
                "exact admitted SQLite 3.51.3 or fixed descendant required",
            ));
        }
        Ok(())
    }
}
/// Nonserializable enrollment of an explicit existing read-only native handle.
pub struct SqliteSource {
    pub(crate) connection: Connection,
    pub(crate) binding: String,
    selection: Selection,
    build: SqliteBuild,
}
impl std::fmt::Debug for SqliteSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SqliteSource").finish_non_exhaustive()
    }
}
impl SqliteSource {
    /// Operator boundary: no URI, immutable flag, extension loading or ambient
    /// path discovery. Symlinks and nonregular source files are rejected.
    pub fn open(
        path: &Path,
        binding: &str,
        selection: Selection,
        build: SqliteBuild,
    ) -> Result<Self> {
        if !path.is_absolute()
            || path
                .to_str()
                .is_none_or(|p| p.starts_with("file:") || p.contains('\0'))
        {
            return Err(invalid(
                "unsafe_target",
                "absolute non-URI native SQLite file required",
            ));
        }
        let metadata = std::fs::symlink_metadata(path).map_err(db_error)?;
        if !metadata.is_file() || metadata.file_type().is_symlink() {
            return Err(invalid(
                "unsafe_target",
                "regular native SQLite source required",
            ));
        }
        let connection = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY
                | OpenFlags::SQLITE_OPEN_NO_MUTEX
                | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )
        .map_err(db_error)?;
        Self::enroll(connection, binding, selection, build)
    }
    pub fn enroll(
        connection: Connection,
        binding: &str,
        selection: Selection,
        build: SqliteBuild,
    ) -> Result<Self> {
        if !regen_core::valid_id(binding)
            || !connection
                .is_readonly(rusqlite::MAIN_DB)
                .map_err(db_error)?
        {
            return Err(invalid(
                "trust_required",
                "already authorized read-only main SQLite handle required",
            ));
        }
        native_connection(&connection)?;
        connection
            .set_limit(
                Limit::SQLITE_LIMIT_LENGTH,
                Limits::default().encoded_row_bytes as i32,
            )
            .map_err(db_error)?;
        connection
            .set_limit(
                Limit::SQLITE_LIMIT_SQL_LENGTH,
                Limits::default().schema_bytes as i32,
            )
            .map_err(db_error)?;
        build.check(&connection)?;
        let mut dbs = connection
            .prepare("PRAGMA database_list")
            .map_err(db_error)?;
        let mut rows = dbs.query([]).map_err(db_error)?;
        while let Some(row) = rows.next().map_err(db_error)? {
            let name: String = row.get(1).map_err(db_error)?;
            if name != "main" {
                return Err(invalid(
                    "unsafe_target",
                    "attached SQLite databases not admitted",
                ));
            }
        }
        drop(rows);
        drop(dbs);
        connection.execute_batch("PRAGMA query_only=ON; PRAGMA trusted_schema=OFF; PRAGMA temp_store=MEMORY; PRAGMA cache_size=-2048; PRAGMA mmap_size=0").map_err(db_error)?;
        if selection.relations.iter().any(|r| r.schema != "main") {
            return Err(regen_db::unsupported(
                "unsupported_schema_object",
                "only explicitly selected main SQLite relations",
            ));
        }
        Ok(Self {
            connection,
            binding: binding.into(),
            selection,
            build,
        })
    }
    pub fn selection(&self) -> &Selection {
        &self.selection
    }
    pub fn capture(
        &mut self,
        request: &CaptureRequest,
        authority: &Authority<'_>,
        policy: &[u8],
        storage: &mut CaptureStorage,
        cancel: &(dyn Cancellation + Sync),
    ) -> Result<CapturePackage> {
        request.admit(&self.binding, &self.selection, regen_db::SQLITE, authority)?;
        self.build.check(&self.connection)?;
        let budget = CaptureBudget::new(request.limits, cancel)?;
        let started = timestamp()?;
        let selection = &self.selection;
        let build = &self.build;
        guarded(
            &mut self.connection,
            request.limits,
            cancel,
            |connection, clock| {
                let tx = connection.unchecked_transaction().map_err(db_error)?;
                let schema_version: i64 = tx
                    .query_row("PRAGMA schema_version", [], |r| r.get(0))
                    .map_err(db_error)?;
                let data_version: i64 = tx
                    .query_row("PRAGMA data_version", [], |r| r.get(0))
                    .map_err(db_error)?;
                let schema = introspect(&tx, selection, &budget, clock)?;
                let mut expected = Vec::with_capacity(schema.tables()?.len());
                let mut expected_rows = 0u64;
                for (r, table) in selection.relations.iter().zip(schema.tables()?) {
                    clock.statement();
                    let lengths = table
                        .get("columns")?
                        .as_array()?
                        .iter()
                        .map(|c| {
                            Ok(format!(
                                "COALESCE(length(CAST({} AS BLOB)),0)",
                                quote(c.get("name")?.as_str()?)?
                            ))
                        })
                        .collect::<Result<Vec<_>>>()?;
                    let sql = format!(
                        "SELECT count(*),COALESCE(max(max({},0)),0),COALESCE(max({}),0) FROM {}",
                        lengths.join(","),
                        lengths.join("+"),
                        qualified(r)?
                    );
                    let (count, cell, row): (i64, i64, i64) = tx
                        .query_row(&sql, [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                        .map_err(db_error)?;
                    if count < 0
                        || count as u64 > request.limits.rows
                        || cell < 0
                        || cell as u64 > request.limits.decoded_cell_bytes
                        || row < 0
                        || row as u64 > budget.codec.working_bytes()? / 4
                    {
                        return Err(limit());
                    }
                    expected.push(count as u64);
                    expected_rows = expected_rows.checked_add(count as u64).ok_or_else(limit)?;
                    if expected_rows > request.limits.rows {
                        return Err(limit());
                    }
                }
                let mut counts = vec![0u64; expected.len()];
                let evidence = Json::object([
                    ("schema_version", Json::Integer(schema_version)),
                    ("data_version", Json::Integer(data_version)),
                    ("read_only", Json::Bool(true)),
                    ("source_id", Json::string(&build.source_id)),
                    (
                        "scope",
                        Json::string("one main database bounded read transaction"),
                    ),
                ]);
                let native = native_identity(build)?;
                // Keep one prepared statement/stream per selected table. SQLite's
                // VM steps lazily; the native length limit precedes row allocation.
                let mut statements = Vec::new();
                for r in &selection.relations {
                    statements.push(
                        tx.prepare(&format!(
                            "SELECT {} FROM {}",
                            columns(&schema, r)?,
                            qualified(r)?
                        ))
                        .map_err(db_error)?,
                    );
                }
                let mut streams = statements
                    .iter_mut()
                    .map(|s| s.query([]).map_err(db_error))
                    .collect::<Result<Vec<_>>>()?;
                clock.idle();
                let mut active = None;
                let package = package::capture(
                    request,
                    selection,
                    schema,
                    native,
                    evidence,
                    &started,
                    policy,
                    storage,
                    &budget,
                    |i, t| {
                        authority.check(&self.binding, Action::Read, request.bytes(), None)?;
                        budget.check()?;
                        if active != Some(i) {
                            clock.statement();
                            active = Some(i);
                        }
                        let Some(row) = streams[i].next().map_err(db_error)? else {
                            clock.idle();
                            if counts[i] != expected[i] {
                                return Err(invalid(
                                    "inconsistent_snapshot",
                                    "SQLite count/stream disagreement",
                                ));
                            }
                            return Ok(None);
                        };
                        counts[i] = counts[i].checked_add(1).ok_or_else(limit)?;
                        let mut values = Vec::with_capacity(t.get("columns")?.as_array()?.len());
                        let mut bytes = 0u64;
                        for j in 0..t.get("columns")?.as_array()?.len() {
                            let value = row.get_ref(j).map_err(db_error)?;
                            let scalar = match value {
                                ValueRef::Null => Scalar::Null,
                                ValueRef::Integer(v) => Scalar::Int(v.to_string()),
                                ValueRef::Real(v) => {
                                    if !v.is_finite() {
                                        return Err(regen_db::unsupported(
                                            "unsupported_type",
                                            "SQLite real must be finite",
                                        ));
                                    }
                                    Scalar::Float(v.to_bits(), 64)
                                }
                                ValueRef::Text(v) => {
                                    admit_cell(v, &mut bytes, &budget.codec)?;
                                    Scalar::Text(std::str::from_utf8(v).map_err(|_| {
                                        regen_db::unsupported(
                                            "unsupported_type",
                                            "SQLite text is not UTF-8",
                                        )
                                    })?)
                                }
                                ValueRef::Blob(v) => {
                                    admit_cell(v, &mut bytes, &budget.codec)?;
                                    Scalar::Bytes(v)
                                }
                            };
                            values.push(scalar);
                        }
                        Ok(Some(cells::encode(
                            &values,
                            t,
                            regen_db::SQLITE,
                            &budget.codec,
                        )?))
                    },
                )?;
                drop(streams);
                drop(statements);
                if tx
                    .query_row("PRAGMA schema_version", [], |r| r.get::<_, i64>(0))
                    .map_err(db_error)?
                    != schema_version
                {
                    return Err(invalid(
                        "schema_changed",
                        "SQLite schema changed inside capture",
                    ));
                }
                budget.check()?;
                authority.check(&self.binding, Action::Read, request.bytes(), None)?;
                clock.statement();
                tx.commit().map_err(db_error)?;
                Ok(package)
            },
        )
    }
}
pub(crate) struct StatementClock {
    started: Instant,
    deadline: Arc<std::sync::atomic::AtomicU64>,
    statement_ms: u64,
}
impl StatementClock {
    pub(crate) fn statement(&self) {
        self.deadline.store(
            self.started.elapsed().as_millis() as u64 + self.statement_ms,
            Ordering::Release,
        );
    }
    pub(crate) fn idle(&self) {
        self.deadline.store(u64::MAX, Ordering::Release);
    }
}
pub(crate) fn guarded<T>(
    connection: &mut Connection,
    limits: Limits,
    cancel: &(dyn Cancellation + Sync),
    f: impl FnOnce(&Connection, &StatementClock) -> Result<T>,
) -> Result<T> {
    connection
        .busy_timeout(Duration::from_millis(limits.lock_wait_ms))
        .map_err(db_error)?;
    connection
        .set_limit(
            Limit::SQLITE_LIMIT_LENGTH,
            i32::try_from(limits.encoded_row_bytes.min(limits.rss_bytes / 4))
                .map_err(|_| limit())?,
        )
        .map_err(db_error)?;
    connection
        .set_limit(Limit::SQLITE_LIMIT_ATTACHED, 0)
        .map_err(db_error)?;
    let interrupted = Arc::new(AtomicBool::new(false));
    let progress = interrupted.clone();
    connection
        .progress_handler(1000, Some(move || progress.load(Ordering::Acquire)))
        .map_err(db_error)?;
    let done = AtomicBool::new(false);
    let started = Instant::now();
    let clock = StatementClock {
        started,
        deadline: Arc::new(std::sync::atomic::AtomicU64::new(limits.statement_ms)),
        statement_ms: limits.statement_ms,
    };
    let result = std::thread::scope(|scope| {
        let interrupted = &interrupted;
        let done = &done;
        let deadline = clock.deadline.clone();
        scope.spawn(move || {
            while !done.load(Ordering::Acquire) {
                let elapsed = started.elapsed().as_millis();
                if cancel.is_cancelled()
                    || elapsed >= u128::from(limits.capture_ms)
                    || elapsed >= u128::from(deadline.load(Ordering::Acquire))
                {
                    interrupted.store(true, Ordering::Release);
                    break;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        });
        let result = f(connection, &clock);
        done.store(true, Ordering::Release);
        result
    });
    connection
        .progress_handler(0, None::<fn() -> bool>)
        .map_err(db_error)?;
    if cancel.is_cancelled() {
        return Err(regen_core::Error::new(
            regen_core::contracts::Disposition::Cancelled,
            "cancelled",
            "native SQLite operation cancelled",
        ));
    }
    if interrupted.load(Ordering::Acquire) {
        return Err(regen_core::Error::new(
            regen_core::contracts::Disposition::Timeout,
            "timeout",
            "native SQLite statement/capture deadline",
        ));
    }
    result
}
fn admit_cell(v: &[u8], bytes: &mut u64, budget: &Budget<'_>) -> Result<()> {
    *bytes = bytes.checked_add(v.len() as u64).ok_or_else(limit)?;
    if v.len() as u64 > budget.limits.decoded_cell_bytes || *bytes > budget.working_bytes()? / 4 {
        return Err(limit());
    }
    Ok(())
}
pub(crate) fn native_identity(build: &SqliteBuild) -> Result<Json> {
    Ok(Json::object([
        ("engine", Json::string("sqlite")),
        ("version", Json::string(&build.version)),
        (
            "library",
            package::binding("sqlite-library", build.source_id.as_bytes()),
        ),
        (
            "driver",
            package::binding(
                "rusqlite-0.41.0",
                b"rusqlite=0.41.0;default-features=false;hooks,limits",
            ),
        ),
        (
            "locale",
            package::binding(
                "sqlite-binary-utf8",
                b"SQLite BINARY/UTF-8; no custom collation admitted",
            ),
        ),
    ]))
}
fn affinity(s: &str) -> &'static str {
    let s = s.to_ascii_uppercase();
    if s.contains("INT") {
        "INTEGER"
    } else if ["CHAR", "CLOB", "TEXT"].iter().any(|v| s.contains(v)) {
        "TEXT"
    } else if s.is_empty() || s.contains("BLOB") {
        "BLOB"
    } else if ["REAL", "FLOA", "DOUB"].iter().any(|v| s.contains(v)) {
        "REAL"
    } else {
        "NUMERIC"
    }
}
pub(crate) fn columns(schema: &Schema, r: &Relation) -> Result<String> {
    let table = schema
        .tables()?
        .iter()
        .find(|t| {
            t.get("schema_name")
                .and_then(Json::as_str)
                .is_ok_and(|s| s == r.schema)
                && t.get("table_name")
                    .and_then(Json::as_str)
                    .is_ok_and(|s| s == r.table)
        })
        .ok_or_else(|| invalid("schema_changed", "selected table absent"))?;
    table
        .get("columns")?
        .as_array()?
        .iter()
        .map(|c| quote(c.get("name")?.as_str()?))
        .collect::<Result<Vec<_>>>()
        .map(|c| c.join(","))
}
pub(crate) fn introspect(
    connection: &Connection,
    selection: &Selection,
    budget: &CaptureBudget<'_>,
    clock: &StatementClock,
) -> Result<Schema> {
    let mut tables = Vec::new();
    for r in &selection.relations {
        budget.check()?;
        clock.statement();
        use rusqlite::OptionalExtension;
        let sql: Option<Option<String>> = connection
            .query_row(
                "SELECT sql FROM main.sqlite_schema WHERE type='table' AND name=?1",
                [&r.table],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_error)?;
        let sql = sql.flatten();
        let sql = sql.ok_or_else(|| {
            regen_db::unsupported(
                "unsupported_schema_object",
                "ordinary declared SQLite table required",
            )
        })?;
        let (mut constraints, parsed, strict, without) =
            sqlite_ddl::parse(&sql, r, budget.codec.limits)?;
        // Explicit catalog object closure: custom indexes/triggers are not
        // silently omitted from a reconstruction-capable capture.
        let bad:i64=connection.query_row("SELECT count(*) FROM main.sqlite_schema WHERE tbl_name=?1 AND (type='trigger' OR (type='index' AND sql IS NOT NULL))",[&r.table],|r|r.get(0)).map_err(db_error)?;
        if bad != 0 {
            return Err(regen_db::unsupported(
                "unsupported_schema_object",
                "SQLite custom index or trigger",
            ));
        }
        let mut stmt=connection.prepare("SELECT cid,name,type,\"notnull\",dflt_value,pk,hidden FROM pragma_table_xinfo(?1,'main') ORDER BY cid").map_err(db_error)?;
        let mut rows = stmt.query([&r.table]).map_err(db_error)?;
        let mut cols = Vec::new();
        while let Some(row) = rows.next().map_err(db_error)? {
            if cols.len() as u64 >= budget.codec.limits.columns {
                return Err(limit());
            }
            let cid: i64 = row.get(0).map_err(db_error)?;
            let name: String = row.get(1).map_err(db_error)?;
            let declared: String = row.get(2).map_err(db_error)?;
            let notnull: bool = row.get(3).map_err(db_error)?;
            let default: Option<String> = row.get(4).map_err(db_error)?;
            let pk: i64 = row.get(5).map_err(db_error)?;
            let hidden: i64 = row.get(6).map_err(db_error)?;
            if hidden != 0 || default.is_some() {
                return Err(regen_db::unsupported(
                    "unsupported_schema_object",
                    "SQLite generated/hidden column or default",
                ));
            }
            let p = parsed
                .get(cols.len())
                .ok_or_else(|| invalid("schema_changed", "SQLite DDL/catalog column population"))?;
            if cid != cols.len() as i64 || p.0 != name || (!p.2 && !notnull) {
                return Err(invalid(
                    "schema_changed",
                    "SQLite DDL/catalog column disagreement",
                ));
            }
            let nullable = !(notnull || pk > 0 && (strict || without));
            let ty = Json::object([
                ("engine", Json::string("sqlite")),
                ("declared_type", Json::string(&declared)),
                ("affinity", Json::string(affinity(&declared))),
                (
                    "strict_type",
                    if strict {
                        Json::string(declared.to_ascii_uppercase())
                    } else {
                        Json::Null
                    },
                ),
            ]);
            cols.push(Json::object([
                ("name", Json::string(name)),
                ("ordinal", Json::Integer(cid)),
                ("native_type", ty),
                ("nullable", Json::Bool(nullable)),
            ]));
        }
        if cols.len() != parsed.len() {
            return Err(invalid(
                "schema_changed",
                "SQLite column count disagreement",
            ));
        }
        let names = cols
            .iter()
            .map(|c| c.get("name").and_then(Json::as_str).map(str::to_owned))
            .collect::<Result<Vec<_>>>()?;
        for c in &mut constraints {
            let refs = resolved_columns(c.get("columns")?, &names)?;
            if let Json::Object(c) = c {
                c.insert("columns".into(), Json::Array(refs));
            }
        }
        tables.push(Json::object([
            ("id", Json::string(regen_db::table_id(&r.schema, &r.table)?)),
            ("schema_name", Json::string(&r.schema)),
            ("table_name", Json::string(&r.table)),
            ("columns", Json::Array(cols)),
            ("constraints", Json::Array(constraints)),
            (
                "flags",
                Json::object([
                    ("engine", Json::string("sqlite")),
                    ("strict", Json::Bool(strict)),
                    ("without_rowid", Json::Bool(without)),
                    (
                        "rowid_behavior",
                        Json::string("outside_reconstruction_scope"),
                    ),
                ]),
            ),
        ]));
    }
    let mut keys = std::collections::BTreeMap::new();
    for table in &tables {
        let primary = table
            .get("constraints")?
            .as_array()?
            .iter()
            .find(|c| {
                c.get("kind")
                    .and_then(Json::as_str)
                    .is_ok_and(|s| s == "primary_key")
            })
            .map(|c| {
                c.get("columns")
                    .and_then(Json::as_array)
                    .map(<[Json]>::to_vec)
            })
            .transpose()?;
        let schema = table.get("schema_name")?.as_str()?;
        let name = table.get("table_name")?.as_str()?;
        let columns = table
            .get("columns")?
            .as_array()?
            .iter()
            .map(|c| c.get("name").and_then(Json::as_str).map(str::to_owned))
            .collect::<Result<Vec<_>>>()?;
        keys.insert(
            (schema.to_ascii_lowercase(), name.to_ascii_lowercase()),
            (schema.to_owned(), name.to_owned(), primary, columns),
        );
    }
    for table in &mut tables {
        if let Json::Object(table) = table
            && let Some(Json::Array(constraints)) = table.get_mut("constraints")
        {
            for c in constraints {
                if c.get("kind")?.as_str()? == "foreign_key" {
                    let key = (
                        c.get("referenced_schema")?.as_str()?.to_ascii_lowercase(),
                        c.get("referenced_table")?.as_str()?.to_ascii_lowercase(),
                    );
                    let (schema, name, primary, columns) = keys.get(&key).ok_or_else(|| {
                        regen_db::unsupported(
                            "unsupported_schema_object",
                            "foreign-key target outside explicit selected relation closure",
                        )
                    })?;
                    let refs = if c.get("referenced_columns")?.as_array()?.is_empty() {
                        primary.as_ref().ok_or_else(||regen_db::unsupported("unsupported_schema_object","implicit SQLite foreign key requires selected declared primary key"))?.clone()
                    } else {
                        resolved_columns(c.get("referenced_columns")?, columns)?
                    };
                    if let Json::Object(c) = c {
                        c.insert("referenced_schema".into(), Json::string(schema));
                        c.insert("referenced_table".into(), Json::string(name));
                        c.insert("referenced_columns".into(), Json::Array(refs));
                    }
                }
            }
        }
    }
    Schema::admit(
        Json::object([
            ("format", Json::string("regen.db.schema/1")),
            ("profile", Json::string(regen_db::SQLITE)),
            ("tables", Json::Array(tables)),
        ]),
        &budget.codec,
        false,
    )
}
fn resolved_columns(value: &Json, names: &[String]) -> Result<Vec<Json>> {
    value
        .as_array()?
        .iter()
        .map(|v| {
            let name = v.as_str()?;
            names
                .iter()
                .find(|n| n.eq_ignore_ascii_case(name))
                .map(Json::string)
                .ok_or_else(|| {
                    invalid(
                        "schema_changed",
                        "SQLite declared key references an unknown native column",
                    )
                })
        })
        .collect()
}
#[expect(
    unsafe_code,
    reason = "J-PLATFORM: SQLite exposes immutable/nolock URI and extension-loading controls only through its native handle API"
)]
fn native_connection(connection: &Connection) -> Result<()> {
    // SAFETY: The owned Connection remains live for the complete FFI calls; SQLite owns
    // the returned filename and parameter pointers. No pointer escapes and no
    // SQL, VFS registration or extension code is obtained from input evidence.
    unsafe {
        let handle = connection.handle();
        let filename = rusqlite::ffi::sqlite3_db_filename(handle, c"main".as_ptr());
        if filename.is_null() || *filename == 0 {
            return Err(invalid(
                "unsafe_target",
                "explicit file-backed main database required",
            ));
        }
        for name in [c"immutable", c"nolock"] {
            if rusqlite::ffi::sqlite3_uri_boolean(filename, name.as_ptr(), 0) != 0 {
                return Err(invalid(
                    "unsafe_target",
                    "immutable/nolock live SQLite capture is forbidden",
                ));
            }
        }
        if !rusqlite::ffi::sqlite3_uri_parameter(filename, c"vfs".as_ptr()).is_null() {
            return Err(invalid(
                "unsafe_target",
                "custom SQLite VFS URI outside native profile",
            ));
        }
        if rusqlite::ffi::sqlite3_db_config(
            handle,
            rusqlite::ffi::SQLITE_DBCONFIG_ENABLE_LOAD_EXTENSION,
            0,
            std::ptr::null_mut::<i32>(),
        ) != rusqlite::ffi::SQLITE_OK
        {
            return Err(invalid(
                "unsafe_target",
                "native SQLite extension loading could not be disabled",
            ));
        }
    }
    Ok(())
}
/// Writable handle is enrolled separately; importing never upgrades a source.
pub struct SqliteTarget {
    pub(crate) connection: Connection,
    pub(crate) binding: String,
    pub(crate) generation: String,
    pub(crate) build: SqliteBuild,
}
impl std::fmt::Debug for SqliteTarget {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SqliteTarget").finish_non_exhaustive()
    }
}
impl SqliteTarget {
    pub fn enroll(
        connection: Connection,
        binding: &str,
        generation: &str,
        build: SqliteBuild,
    ) -> Result<Self> {
        if connection
            .is_readonly(rusqlite::MAIN_DB)
            .map_err(db_error)?
            || !regen_core::valid_id(binding)
            || !regen_core::valid_id(generation)
        {
            return Err(invalid(
                "trust_required",
                "separately authorized writable SQLite target handle required",
            ));
        }
        build.check(&connection)?;
        native_connection(&connection)?;
        connection
            .busy_timeout(Duration::from_millis(Limits::default().lock_wait_ms))
            .map_err(db_error)?;
        connection
            .set_limit(
                Limit::SQLITE_LIMIT_LENGTH,
                Limits::default().encoded_row_bytes as i32,
            )
            .map_err(db_error)?;
        connection
            .set_limit(
                Limit::SQLITE_LIMIT_SQL_LENGTH,
                Limits::default().schema_bytes as i32,
            )
            .map_err(db_error)?;
        connection
            .execute_batch("PRAGMA trusted_schema=OFF; PRAGMA foreign_keys=ON")
            .map_err(db_error)?;
        Ok(Self {
            connection,
            binding: binding.into(),
            generation: generation.into(),
            build,
        })
    }
}
