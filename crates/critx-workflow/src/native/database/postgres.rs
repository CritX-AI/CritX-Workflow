// SPDX-License-Identifier: SUL-1.0
use super::cells::Scalar;
use super::pg_driver as postgres;
use super::pg_driver::{
    Client, IsolationLevel, Transaction,
    types::{FromSql, Type},
};
use super::*;
use regen_db::schema::Schema;
use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

/// The caller owns connection establishment and credential custody. Enrollment
/// accepts a live explicitly authorized handle, never serialized evidence/DSN.
pub struct PostgresSource {
    pub(crate) client: Client,
    pub(crate) binding: String,
    selection: Selection,
}
impl std::fmt::Debug for PostgresSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PostgresSource").finish_non_exhaustive()
    }
}
impl PostgresSource {
    pub fn enroll(mut client: Client, binding: &str, selection: Selection) -> Result<Self> {
        if !regen_core::valid_id(binding) {
            return Err(invalid("trust_required", "opaque source binding required"));
        }
        let readonly: String = client
            .query_one("SHOW default_transaction_read_only", &[])
            .map_err(db_error)?
            .get(0);
        if readonly != "on" {
            return Err(invalid(
                "trust_required",
                "PostgreSQL capture handle must have read-only transactions enabled natively",
            ));
        }
        Ok(Self {
            client,
            binding: binding.into(),
            selection,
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
        request.admit(&self.binding, &self.selection, regen_db::PG, authority)?;
        let budget = CaptureBudget::new(request.limits, cancel)?;
        let started = timestamp()?;
        let token = self.client.cancel_token();
        let done = AtomicBool::new(false);
        let began = Instant::now();
        std::thread::scope(|scope| {
            let done = &done;
            scope.spawn(move || {
                while !done.load(Ordering::Acquire) {
                    if cancel.is_cancelled()
                        || began.elapsed().as_millis() >= u128::from(request.limits.capture_ms)
                    {
                        let _ = token.cancel_query(postgres::NoTls);
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
            });
            let result = (|| {
                let mut tx = self
                    .client
                    .build_transaction()
                    .isolation_level(IsolationLevel::RepeatableRead)
                    .read_only(true)
                    .start()
                    .map_err(db_error)?;
                timeouts(&mut tx, request.limits)?;
                // LOCK/SET are utility commands: acquire every selected relation
                // before the first snapshot-taking SELECT/catalog observation.
                for relation in &self.selection.relations {
                    budget.check()?;
                    tx.batch_execute(&format!(
                        "LOCK TABLE {} IN ACCESS SHARE MODE",
                        qualified(relation)?
                    ))?;
                }
                let (native, evidence) = identity(&mut tx)?;
                let schema = introspect(&mut tx, &self.selection, &budget)?;
                let mut expected = Vec::with_capacity(schema.tables()?.len());
                let mut expected_rows = 0u64;
                let mut fetches = Vec::with_capacity(schema.tables()?.len());
                for (i, table) in schema.tables()?.iter().enumerate() {
                    let r = &self.selection.relations[i];
                    let columns = table.get("columns")?.as_array()?;
                    // Bound actual built-in binary representations before a
                    // driver may allocate a row packet. Same repeatable snapshot,
                    // no LIMIT/truncation: one oversize row aborts all capture.
                    let lengths = columns
                        .iter()
                        .map(wire_length)
                        .collect::<Result<Vec<_>>>()?;
                    let sql = format!(
                        "SELECT count(*)::bigint,COALESCE(max(GREATEST({})),0)::bigint,COALESCE(max({}),0)::bigint FROM {}",
                        lengths.join(","),
                        lengths.join("+"),
                        qualified(r)?
                    );
                    let size = tx.query_one(&sql, &[]).map_err(db_error)?;
                    let count: i64 = size.get(0);
                    let cell: i64 = size.get(1);
                    let row: i64 = size.get(2);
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
                    tx.batch_execute(&format!(
                        "DECLARE critx_capture_{i} BINARY NO SCROLL CURSOR FOR SELECT {} FROM {}",
                        sqlite::columns(&schema, r)?,
                        qualified(r)?
                    ))
                    .map_err(db_error)?;
                    fetches.push(tx.prepare(&format!("FETCH FORWARD 1 FROM critx_capture_{i}"))?);
                }
                let mut counts = vec![0u64; expected.len()];
                let package = package::capture(
                    request,
                    &self.selection,
                    schema,
                    native,
                    evidence,
                    &started,
                    policy,
                    storage,
                    &budget,
                    |i, t| {
                        budget.check()?;
                        authority.check(&self.binding, Action::Read, request.bytes(), None)?;
                        let Some(row) = tx.query_opt(&fetches[i], &[]).map_err(db_error)? else {
                            if counts[i] != expected[i] {
                                return Err(invalid(
                                    "inconsistent_snapshot",
                                    "PostgreSQL count/stream disagreement",
                                ));
                            }
                            return Ok(None);
                        };
                        counts[i] = counts[i].checked_add(1).ok_or_else(limit)?;
                        let mut values = Vec::with_capacity(t.get("columns")?.as_array()?.len());
                        for (j, column) in t.get("columns")?.as_array()?.iter().enumerate() {
                            let raw: Option<Raw<'_>> = row.try_get(j).map_err(db_error)?;
                            values.push(match raw {
                                None => Scalar::Null,
                                Some(raw) => {
                                    decode(raw.0, column.get("native_type")?, &budget.codec)?
                                }
                            });
                        }
                        Ok(Some(cells::encode(
                            &values,
                            t,
                            regen_db::PG,
                            &budget.codec,
                        )?))
                    },
                )?;
                budget.check()?;
                authority.check(&self.binding, Action::Read, request.bytes(), None)?;
                tx.commit().map_err(db_error)?;
                Ok(package)
            })();
            done.store(true, Ordering::Release);
            if cancel.is_cancelled() {
                return Err(regen_core::Error::new(
                    regen_core::contracts::Disposition::Cancelled,
                    "cancelled",
                    "native PostgreSQL capture cancelled",
                ));
            }
            if began.elapsed().as_millis() >= u128::from(request.limits.capture_ms) {
                return Err(regen_core::Error::new(
                    regen_core::contracts::Disposition::Timeout,
                    "timeout",
                    "native PostgreSQL capture deadline",
                ));
            }
            result
        })
    }
}
pub(crate) fn timeouts(tx: &mut Transaction<'_>, limits: Limits) -> Result<()> {
    tx.batch_execute(&format!("SET LOCAL statement_timeout={}; SET LOCAL lock_timeout={}; SET LOCAL idle_in_transaction_session_timeout={}; SET LOCAL search_path=pg_catalog",limits.statement_ms,limits.lock_wait_ms,limits.capture_ms))?;
    Ok(())
}
pub(crate) fn identity(tx: &mut Transaction<'_>) -> Result<(Json, Json)> {
    let row=tx.query_one("SELECT current_setting('server_version_num')::int,current_setting('server_version'),current_setting('server_encoding'),datcollate,datctype,current_setting('transaction_read_only'),current_setting('transaction_isolation'),pg_current_snapshot()::text,version() FROM pg_database WHERE datname=current_database()",&[]).map_err(db_error)?;
    let number: i32 = row.get(0);
    let version: String = row.get(1);
    let encoding: String = row.get(2);
    let collate: String = row.get(3);
    let ctype: String = row.get(4);
    let readonly: String = row.get(5);
    let isolation: String = row.get(6);
    let snapshot: String = row.get(7);
    let build: String = row.get(8);
    let locale_row=tx.query_one("SELECT datlocprovider::text,COALESCE(datlocale,''),COALESCE(datcollversion,''),COALESCE(pg_database_collation_actual_version(oid),'') FROM pg_database WHERE datname=current_database()",&[])?;
    let provider: String = locale_row.get(0);
    let locale_name: String = locale_row.get(1);
    let recorded_collation: String = locale_row.get(2);
    let actual_collation: String = locale_row.get(3);
    if recorded_collation != actual_collation {
        return Err(regen_db::unsupported(
            "unsupported_schema_object",
            "PostgreSQL recorded/actual database collation versions disagree",
        ));
    }
    if number / 10000 != 17
        || encoding != "UTF8"
        || readonly != "on"
        || isolation != "repeatable read"
        || !build.contains("x86_64")
        || !build.contains("linux")
    {
        return Err(regen_db::unsupported(
            "unsupported_type",
            "PostgreSQL 17 Linux x86_64 UTF8 read-only repeatable-read handle required",
        ));
    }
    let version = version
        .split_whitespace()
        .next()
        .ok_or_else(|| invalid("unsupported_type", "server version"))?;
    let version = if version.matches('.').count() == 1 {
        format!("{version}.0")
    } else {
        version.into()
    };
    let locale = format!(
        "{collate}\n{ctype}\nUTF8\n{provider}\n{locale_name}\n{recorded_collation}\n{actual_collation}"
    );
    let native=Json::object([("engine",Json::string("postgresql")),("version",Json::string(version)),("library",package::binding("postgresql-server",build.as_bytes())),("driver",package::binding("tokio-postgres-0.7.18",b"tokio-postgres=0.7.18; owned Unix transport; bounded frames; binary parameters/results")),("locale",package::binding("postgresql-locale",locale.as_bytes()))]);
    let evidence = Json::object([
        ("snapshot", Json::string(snapshot)),
        ("read_only", Json::Bool(true)),
        ("isolation", Json::string(isolation)),
        ("server_build", Json::string(build)),
        ("encoding", Json::string(encoding)),
        ("collate", Json::string(collate)),
        ("ctype", Json::string(ctype)),
        ("locale_provider", Json::string(provider)),
        ("database_locale", Json::string(locale_name)),
        (
            "recorded_collation_version",
            Json::string(recorded_collation),
        ),
        ("actual_collation_version", Json::string(actual_collation)),
        (
            "scope",
            Json::string("one connection, selected locked ordinary tables, no parallel capture"),
        ),
    ]);
    Ok((native, evidence))
}
pub(crate) fn introspect(
    tx: &mut Transaction<'_>,
    selection: &Selection,
    budget: &CaptureBudget<'_>,
) -> Result<Schema> {
    let mut tables = Vec::new();
    for r in &selection.relations {
        budget.check()?;
        let row=tx.query_one("SELECT c.oid::bigint,c.relkind::text,c.relpersistence::text,c.relispartition,c.relrowsecurity,c.relforcerowsecurity,c.relhassubclass,c.relacl IS NOT NULL FROM pg_class c JOIN pg_namespace n ON n.oid=c.relnamespace WHERE n.nspname=$1 AND c.relname=$2",&[&r.schema,&r.table]).map_err(db_error)?;
        let oid: i64 = row.get(0);
        let kind: String = row.get(1);
        let persistence: String = row.get(2);
        if kind != "r"
            || !["p", "u"].contains(&persistence.as_str())
            || (3..8).any(|i| row.get::<_, bool>(i))
        {
            return Err(regen_db::unsupported(
                "unsupported_schema_object",
                "PostgreSQL nonordinary/partition/inheritance/RLS/explicit privilege relation",
            ));
        }
        let bad:i64=tx.query_one("SELECT (SELECT count(*) FROM pg_trigger WHERE tgrelid=$1::bigint::oid AND NOT tgisinternal)+(SELECT count(*) FROM pg_inherits WHERE inhrelid=$1::bigint::oid)+(SELECT count(*) FROM pg_index i WHERE i.indrelid=$1::bigint::oid AND NOT EXISTS(SELECT 1 FROM pg_constraint c WHERE c.conindid=i.indexrelid AND c.contype IN ('p','u')))",&[&oid]).map_err(db_error)?.get(0);
        if bad != 0 {
            return Err(regen_db::unsupported(
                "unsupported_schema_object",
                "PostgreSQL trigger/inheritance/custom index",
            ));
        }
        let rows=tx.query("SELECT a.attname,a.attnum::int,a.attnotnull,a.atthasdef,a.attidentity::text,a.attgenerated::text,t.typname,n.nspname,t.typtype::text,a.atttypmod::int,a.attcollation::bigint,t.typcollation::bigint,co.collname,cn.nspname FROM pg_attribute a JOIN pg_type t ON t.oid=a.atttypid JOIN pg_namespace n ON n.oid=t.typnamespace LEFT JOIN pg_collation co ON co.oid=a.attcollation LEFT JOIN pg_namespace cn ON cn.oid=co.collnamespace WHERE a.attrelid=$1::bigint::oid AND a.attnum>0 AND NOT a.attisdropped ORDER BY a.attnum",&[&oid]).map_err(db_error)?;
        if rows.is_empty() || rows.len() as u64 > budget.codec.limits.columns {
            return Err(limit());
        }
        let mut columns = Vec::new();
        let mut ordinals = std::collections::BTreeMap::new();
        for (ordinal, row) in rows.iter().enumerate() {
            let name: String = row.get(0);
            let attnum: i32 = row.get(1);
            let notnull: bool = row.get(2);
            let defaults: bool = row.get(3);
            let identity: String = row.get(4);
            let generated: String = row.get(5);
            let ty: String = row.get(6);
            let namespace: String = row.get(7);
            let class: String = row.get(8);
            let modifier: i32 = row.get(9);
            let collation: i64 = row.get(10);
            let default_collation: i64 = row.get(11);
            let collname: Option<String> = row.get(12);
            let collns: Option<String> = row.get(13);
            if defaults || !identity.is_empty() || !generated.is_empty() {
                return Err(regen_db::unsupported(
                    "unsupported_schema_object",
                    "PostgreSQL default/identity/generated expression",
                ));
            }
            if namespace != "pg_catalog" || class != "b" {
                return Err(regen_db::unsupported(
                    "unsupported_type",
                    "PostgreSQL domain/enum/composite/extension type",
                ));
            }
            if collation != 0
                && (collation != default_collation
                    || collname.as_deref() != Some("default")
                    || collns.as_deref() != Some("pg_catalog"))
            {
                return Err(regen_db::unsupported(
                    "unsupported_schema_object",
                    "PostgreSQL unqualified/custom collation",
                ));
            }
            let mut fields = vec![
                ("engine", Json::string("postgresql")),
                ("namespace", Json::string(namespace)),
                ("name", Json::string(&ty)),
            ];
            match ty.as_str() {
                "numeric" => {
                    let precision = if modifier < 0 {
                        Json::Null
                    } else {
                        Json::Integer(((modifier - 4) >> 16 & 65535) as i64)
                    };
                    let scale = if modifier < 0 {
                        Json::Null
                    } else {
                        let s = (modifier - 4) & 2047;
                        Json::Integer(((s ^ 1024) - 1024) as i64)
                    };
                    fields.extend([("precision", precision), ("scale", scale)]);
                }
                "varchar" => fields.push((
                    "length",
                    if modifier < 0 {
                        Json::Null
                    } else {
                        Json::Integer((modifier - 4) as i64)
                    },
                )),
                "timestamp" | "timestamptz" => fields.push((
                    "precision",
                    Json::Integer(if modifier < 0 { 6 } else { modifier as i64 }),
                )),
                _ => {}
            }
            let native = Json::object(fields);
            regen_db::schema::native_type(&native, regen_db::PG, &budget.codec)?;
            ordinals.insert(attnum, name.clone());
            columns.push(Json::object([
                ("name", Json::string(name)),
                ("ordinal", Json::Integer(ordinal as i64)),
                ("native_type", native),
                ("nullable", Json::Bool(!notnull)),
            ]));
        }
        let constraints = constraints(tx, oid, &ordinals, selection)?;
        tables.push(Json::object([
            ("id", Json::string(regen_db::table_id(&r.schema, &r.table)?)),
            ("schema_name", Json::string(&r.schema)),
            ("table_name", Json::string(&r.table)),
            ("columns", Json::Array(columns)),
            ("constraints", Json::Array(constraints)),
            (
                "flags",
                Json::object([
                    ("engine", Json::string("postgresql")),
                    ("relation_kind", Json::string("ordinary")),
                    (
                        "persistence",
                        Json::string(if persistence == "p" {
                            "permanent"
                        } else {
                            "unlogged"
                        }),
                    ),
                ]),
            ),
        ]));
    }
    Schema::admit(
        Json::object([
            ("format", Json::string("regen.db.schema/1")),
            ("profile", Json::string(regen_db::PG)),
            ("tables", Json::Array(tables)),
        ]),
        &budget.codec,
        false,
    )
}
fn constraints(
    tx: &mut Transaction<'_>,
    oid: i64,
    ordinals: &std::collections::BTreeMap<i32, String>,
    selection: &Selection,
) -> Result<Vec<Json>> {
    let rows=tx.query("SELECT c.conname,c.contype::text,c.conkey,c.confrelid::bigint,c.confkey,c.confupdtype::text,c.confdeltype::text,c.confmatchtype::text,c.condeferrable,c.condeferred,c.convalidated,c.coninhcount::int,COALESCE(i.indnullsnotdistinct,false) FROM pg_constraint c LEFT JOIN pg_index i ON i.indexrelid=c.conindid WHERE c.conrelid=$1::bigint::oid ORDER BY c.conname",&[&oid]).map_err(db_error)?;
    if rows.len() > 768 {
        return Err(limit());
    }
    let mut out = Vec::new();
    for row in rows {
        let name: String = row.get(0);
        let kind: String = row.get(1);
        let keys: Option<Vec<i16>> = row.get(2);
        let validated: bool = row.get(10);
        let inherited: i32 = row.get(11);
        if !validated || inherited != 0 || !["p", "u", "f"].contains(&kind.as_str()) {
            return Err(regen_db::unsupported(
                "unsupported_schema_object",
                "PostgreSQL CHECK/exclusion/unvalidated/inherited constraint",
            ));
        }
        let cols = keys
            .ok_or_else(|| invalid("schema_changed", "constraint columns"))?
            .into_iter()
            .map(|k| {
                ordinals
                    .get(&(k as i32))
                    .map(Json::string)
                    .ok_or_else(|| invalid("schema_changed", "constraint column"))
            })
            .collect::<Result<Vec<_>>>()?;
        let mut fields = vec![
            (
                "kind",
                Json::string(match kind.as_str() {
                    "p" => "primary_key",
                    "u" => "unique",
                    _ => "foreign_key",
                }),
            ),
            ("name", Json::string(name)),
            ("columns", Json::Array(cols)),
        ];
        if kind == "u" {
            fields.push(("nulls_distinct", Json::Bool(!row.get::<_, bool>(12))));
        }
        if kind == "f" {
            let target: i64 = row.get(3);
            let reference=tx.query_one("SELECT n.nspname,c.relname FROM pg_class c JOIN pg_namespace n ON n.oid=c.relnamespace WHERE c.oid=$1::bigint::oid",&[&target]).map_err(db_error)?;
            let schema: String = reference.get(0);
            let table: String = reference.get(1);
            if !selection.relations.contains(&Relation {
                schema: schema.clone(),
                table: table.clone(),
            }) {
                return Err(regen_db::unsupported(
                    "unsupported_schema_object",
                    "foreign-key target outside explicit selection",
                ));
            }
            let keys: Option<Vec<i16>> = row.get(4);
            let mut names = Vec::new();
            for key in keys.ok_or_else(|| invalid("schema_changed", "FK columns"))? {
                let name:String=tx.query_one("SELECT attname FROM pg_attribute WHERE attrelid=$1::bigint::oid AND attnum=$2",&[&target,&key]).map_err(db_error)?.get(0);
                names.push(Json::string(name));
            }
            let action = |v: String| -> Result<Json> {
                Ok(Json::string(match v.as_str() {
                    "a" => "no_action",
                    "r" => "restrict",
                    "c" => "cascade",
                    "n" => "set_null",
                    "d" => "set_default",
                    _ => {
                        return Err(regen_db::unsupported(
                            "unsupported_schema_object",
                            "FK action",
                        ));
                    }
                }))
            };
            let matching: String = row.get(7);
            fields.extend([
                ("referenced_schema", Json::string(schema)),
                ("referenced_table", Json::string(table)),
                ("referenced_columns", Json::Array(names)),
                ("on_update", action(row.get(5))?),
                ("on_delete", action(row.get(6))?),
                (
                    "match",
                    Json::string(match matching.as_str() {
                        "s" => "simple",
                        "f" => "full",
                        _ => {
                            return Err(regen_db::unsupported(
                                "unsupported_schema_object",
                                "FK match",
                            ));
                        }
                    }),
                ),
                ("deferrable", Json::Bool(row.get(8))),
                ("initially_deferred", Json::Bool(row.get(9))),
            ]);
        } else if row.get::<_, bool>(8) {
            return Err(regen_db::unsupported(
                "unsupported_schema_object",
                "deferrable primary/unique key not represented by frozen schema",
            ));
        }
        out.push(Json::object(fields));
    }
    Ok(out)
}
fn wire_length(column: &Json) -> Result<String> {
    let name = quote(column.get("name")?.as_str()?)?;
    let function = match column.get("native_type")?.get("name")?.as_str()? {
        "bool" => "boolsend",
        "int2" => "int2send",
        "int4" => "int4send",
        "int8" => "int8send",
        "float4" => "float4send",
        "float8" => "float8send",
        "numeric" => "numeric_send",
        "text" | "varchar" => "textsend",
        "uuid" => "uuid_send",
        "date" => "date_send",
        "timestamp" => "timestamp_send",
        "timestamptz" => "timestamptz_send",
        "json" => "json_send",
        "bytea" => return Ok(format!("COALESCE(octet_length({name}),0)::bigint")),
        "jsonb" => {
            return Ok(format!(
                "COALESCE(octet_length(pg_catalog.jsonb_send({name}))-1,0)::bigint"
            ));
        }
        _ => {
            return Err(regen_db::unsupported(
                "unsupported_type",
                "native wire preflight type",
            ));
        }
    };
    Ok(format!(
        "COALESCE(octet_length(pg_catalog.{function}({name})),0)::bigint"
    ))
}
struct Raw<'a>(&'a [u8]);
impl<'a> FromSql<'a> for Raw<'a> {
    fn from_sql(
        _: &Type,
        raw: &'a [u8],
    ) -> std::result::Result<Self, Box<dyn std::error::Error + Sync + Send>> {
        Ok(Self(raw))
    }
    fn accepts(_: &Type) -> bool {
        true
    }
}
pub(crate) fn decode<'a>(raw: &'a [u8], ty: &Json, budget: &Budget<'_>) -> Result<Scalar<'a>> {
    if raw.len() as u64 > budget.limits.decoded_cell_bytes {
        return Err(limit());
    }
    let text = || {
        std::str::from_utf8(raw).map_err(|_| {
            regen_db::unsupported("unsupported_type", "PostgreSQL UTF8 output required")
        })
    };
    let n = ty.get("name")?.as_str()?;
    let i16v = || -> Result<i16> { Ok(i16::from_be_bytes(raw.try_into().map_err(db_error)?)) };
    let i32v = || -> Result<i32> { Ok(i32::from_be_bytes(raw.try_into().map_err(db_error)?)) };
    let i64v = || -> Result<i64> { Ok(i64::from_be_bytes(raw.try_into().map_err(db_error)?)) };
    Ok(match n {
        "bool" => {
            if !matches!(raw, [0] | [1]) {
                return Err(invalid("unsupported_type", "bool binary"));
            }
            Scalar::Bool(raw[0] != 0)
        }
        "int2" => Scalar::Int(i16v()?.to_string()),
        "int4" => Scalar::Int(i32v()?.to_string()),
        "int8" => Scalar::Int(i64v()?.to_string()),
        "float4" => Scalar::Float(i32v()? as u32 as u64, 32),
        "float8" => Scalar::Float(i64v()? as u64, 64),
        "text" | "varchar" => Scalar::Text(text()?),
        "bytea" => Scalar::Bytes(raw),
        "uuid" => {
            if raw.len() != 16 {
                return Err(invalid("unsupported_type", "UUID binary"));
            }
            let mut text = String::with_capacity(36);
            for (i, b) in raw.iter().enumerate() {
                if [4, 6, 8, 10].contains(&i) {
                    text.push('-');
                }
                text.push(b"0123456789abcdef"[(b >> 4) as usize] as char);
                text.push(b"0123456789abcdef"[(b & 15) as usize] as char);
            }
            Scalar::Uuid(text)
        }
        "date" => {
            let v = i32v()?;
            if v == i32::MIN || v == i32::MAX {
                return Err(regen_db::unsupported(
                    "unsupported_type",
                    "infinite PostgreSQL date",
                ));
            }
            Scalar::Date(v.to_string())
        }
        "timestamp" | "timestamptz" => {
            let v = i64v()?;
            if v == i64::MIN || v == i64::MAX {
                return Err(regen_db::unsupported(
                    "unsupported_type",
                    "infinite PostgreSQL timestamp",
                ));
            }
            if n == "timestamp" {
                Scalar::Timestamp(v.to_string())
            } else {
                Scalar::Instant(v.to_string())
            }
        }
        "json" => Scalar::Json(text()?),
        "jsonb" => {
            if raw.first() != Some(&1) {
                return Err(invalid("unsupported_type", "JSONB binary version"));
            }
            Scalar::Jsonb(std::str::from_utf8(&raw[1..]).map_err(db_error)?)
        }
        "numeric" => {
            let (mut c, mut e) = numeric(raw, budget)?;
            // PostgreSQL's wire dscale is nonnegative even for numeric(p,-s).
            // Restore the admitted declared scale exactly; never round values.
            if let Json::Integer(scale) = ty.get("scale")?
                && *scale < 0
            {
                let target = -*scale;
                let remove = usize::try_from(target - e).map_err(|_| limit())?;
                if c != "0" {
                    let end = c
                        .len()
                        .checked_sub(remove)
                        .filter(|end| *end > usize::from(c.starts_with('-')))
                        .ok_or_else(|| {
                            invalid(
                                "inconsistent_snapshot",
                                "native numeric declared scale disagreement",
                            )
                        })?;
                    if c.as_bytes()[end..].iter().any(|byte| *byte != b'0') {
                        return Err(invalid(
                            "inconsistent_snapshot",
                            "native numeric declared scale disagreement",
                        ));
                    }
                    c.truncate(end);
                }
                e = target;
            }
            Scalar::Decimal(c, e)
        }
        _ => {
            return Err(regen_db::unsupported(
                "unsupported_type",
                "PostgreSQL binary type outside profile",
            ));
        }
    })
}
fn numeric(raw: &[u8], budget: &Budget<'_>) -> Result<(String, i64)> {
    if raw.len() < 8 || raw.len() % 2 != 0 {
        return Err(invalid("unsupported_type", "numeric binary"));
    }
    let get = |i| i16::from_be_bytes([raw[i], raw[i + 1]]);
    let count = get(0);
    let weight = get(2) as i64;
    let sign = u16::from_be_bytes([raw[4], raw[5]]);
    let scale = get(6) as i64;
    if count < 0 || raw.len() != 8 + count as usize * 2 || !matches!(sign, 0 | 0x4000) || scale < 0
    {
        return Err(regen_db::unsupported(
            "unsupported_type",
            "nonfinite/malformed PostgreSQL numeric",
        ));
    }
    if scale as u64 > budget.limits.exponent_abs {
        return Err(limit());
    }
    let integer_groups = (weight + 1).max(0);
    let digits = integer_groups
        .checked_mul(4)
        .and_then(|v| v.checked_add(scale))
        .ok_or_else(limit)?;
    if digits as u64 > budget.limits.coefficient_digits + 4 {
        return Err(limit());
    }
    use std::fmt::Write;
    let mut coefficient = String::with_capacity(digits as usize);
    for position in (-(scale + 3) / 4..integer_groups).rev() {
        let index = weight - position;
        let digit = if index >= 0 && index < i64::from(count) {
            get(8 + index as usize * 2)
        } else {
            0
        };
        if !(0..10000).contains(&digit) {
            return Err(invalid("unsupported_type", "numeric base10000 digit"));
        }
        write!(&mut coefficient, "{digit:04}").map_err(db_error)?;
    }
    let padding = (4 - scale % 4) % 4;
    if padding > 0 {
        let n = coefficient
            .len()
            .checked_sub(padding as usize)
            .ok_or_else(limit)?;
        if coefficient[n..].bytes().any(|b| b != b'0') {
            return Err(invalid("unsupported_type", "numeric scale disagreement"));
        }
        coefficient.truncate(n);
    }
    if coefficient.is_empty() {
        coefficient.push('0');
    }
    let first = coefficient
        .bytes()
        .position(|b| b != b'0')
        .unwrap_or(coefficient.len() - 1);
    coefficient.drain(..first);
    if sign == 0x4000 && coefficient != "0" {
        coefficient.insert(0, '-');
    }
    Ok((coefficient, -scale))
}
/// A distinct mutable target capability. No source handle is upgraded in place.
pub struct PostgresTarget {
    pub(crate) client: Client,
    pub(crate) binding: String,
    pub(crate) generation: String,
    pub(crate) schema: String,
}
impl std::fmt::Debug for PostgresTarget {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PostgresTarget").finish_non_exhaustive()
    }
}
impl PostgresTarget {
    pub fn enroll(client: Client, binding: &str, generation: &str, schema: &str) -> Result<Self> {
        if !regen_core::valid_id(binding) || !regen_core::valid_id(generation) {
            return Err(invalid(
                "trust_required",
                "opaque target generation/binding required",
            ));
        }
        identifier(schema, Limits::default())?;
        if schema == "public" || schema.starts_with("pg_") || schema == "information_schema" {
            return Err(invalid(
                "unsafe_target",
                "fresh separately authorized application schema required",
            ));
        }
        Ok(Self {
            client,
            binding: binding.into(),
            generation: generation.into(),
            schema: schema.into(),
        })
    }
}
