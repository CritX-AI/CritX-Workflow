//! B21/DBC01,04,07,08,09,13 pure supplied-byte regression definitions.
//! Fixtures are authored local data, never native capture/import observations.
use super::*;
use regen_core::{
    ArtifactStorage, BindingStorage, NeverCancel,
    contracts::{DbCell, DbName, Disposition, TableId},
};
use serde_json::{Value, json};
use std::sync::atomic::{AtomicBool, Ordering};

fn budget() -> Budget<'static> {
    Budget::new(Limits::default(), &NeverCancel).unwrap()
}

fn canonical(value: &Value) -> Vec<u8> {
    let bytes = serde_json::to_vec(value).unwrap();
    regen_db::json::parse(&bytes, &budget(), false)
        .unwrap()
        .canonical(Limits::default().schema_bytes)
        .unwrap()
}

fn binding(id: &str) -> BindingStorage {
    BindingStorage::new(
        id,
        "1.0.0",
        regen_core::sha256(regen_db::provider::PROFILES_BYTES),
    )
    .unwrap()
}

fn pg(name: &str) -> Value {
    let mut value = json!({"engine":"postgresql","namespace":"pg_catalog","name":name});
    match name {
        "numeric" => {
            value["precision"] = Value::Null;
            value["scale"] = Value::Null;
        }
        "varchar" => {
            value["length"] = Value::Null;
        }
        "timestamp" | "timestamptz" => {
            value["precision"] = json!(6);
        }
        _ => {}
    }
    value
}

struct Fixture {
    schema: Vec<u8>,
    stream: Vec<u8>,
    schema_reference: ArtifactStorage,
    stream_reference: ArtifactStorage,
    table_id: String,
    rows: u64,
}

impl Fixture {
    fn new(types: &[Value], rows: Vec<Vec<Value>>) -> Self {
        Self::native(
            regen_db::PG,
            types,
            json!({"engine":"postgresql","relation_kind":"ordinary","persistence":"permanent"}),
            rows,
        )
    }

    fn native(profile: &str, types: &[Value], flags: Value, rows: Vec<Vec<Value>>) -> Self {
        let table_id = regen_db::table_id("public", "items").unwrap();
        let schema = canonical(
            &json!({"format":"regen.db.schema/1","profile":profile,"tables":[{
                "id":table_id,"schema_name":"public","table_name":"items",
                "columns":types.iter().enumerate().map(|(ordinal, ty)| json!({
                    "name":format!("value-{ordinal}"),"ordinal":ordinal,"nullable":true,"native_type":ty
                })).collect::<Vec<_>>(), "constraints":[], "flags":flags
            }]}),
        );
        let mut encoded: Vec<_> = rows.iter().map(|row| canonical(&json!(row))).collect();
        encoded.sort();
        let stream: Vec<_> = encoded.into_iter().flatten().collect();
        let schema_reference = ArtifactStorage::capture(
            "schema-input",
            "schema",
            "application/json",
            binding(profile),
            &schema,
        )
        .unwrap();
        let stream_reference = ArtifactStorage::capture(
            "table-input",
            &table_id,
            "application/x-ndjson",
            binding(regen_db::LAYOUT),
            &stream,
        )
        .unwrap();
        Self {
            schema,
            stream,
            schema_reference,
            stream_reference,
            table_id,
            rows: rows.len() as u64,
        }
    }

    /// Change fixture bytes and their declared byte binding together, so native
    /// grammar/type failures cannot be hidden behind an unrelated stale hash.
    fn stream_bytes(&mut self, bytes: Vec<u8>) {
        self.stream = bytes;
        self.stream_reference = ArtifactStorage::capture(
            "table-input",
            &self.table_id,
            "application/x-ndjson",
            binding(regen_db::LAYOUT),
            &self.stream,
        )
        .unwrap();
    }

    fn schema_value(&mut self, value: Value) {
        self.schema = canonical(&value);
        self.schema_reference = ArtifactStorage::capture(
            "schema-input",
            "schema",
            "application/json",
            binding(regen_db::PG),
            &self.schema,
        )
        .unwrap();
    }

    fn with_inputs(&self, consume: impl FnOnce(SuppliedArtifact<'_>, &[SuppliedTable<'_>])) {
        self.schema_reference.with_view(|schema_reference| {
            self.stream_reference.with_view(|stream_reference| {
                let id = TableId(&self.table_id);
                let schema_name = DbName("public");
                let table_name = DbName("items");
                let table = DbTableArtifact {
                    id: &id,
                    schema_name: &schema_name,
                    table_name: &table_name,
                    rows: self.rows,
                    artifact: stream_reference,
                };
                let tables = [SuppliedTable {
                    binding: &table,
                    bytes: &self.stream,
                }];
                consume(
                    SuppliedArtifact {
                        reference: schema_reference,
                        bytes: &self.schema,
                    },
                    &tables,
                );
            });
        });
    }

    fn rejected(&self) -> regen_core::Error {
        let mut error = None;
        self.with_inputs(|schema, tables| {
            error = DatabaseStream::acquire(schema, tables, Limits::default(), &NeverCancel).err();
        });
        error.expect("the full population must reject")
    }
}

fn with_pair(
    first: &Fixture,
    second_bytes: &[u8],
    second_rows: u64,
    consume: impl FnOnce(SuppliedArtifact<'_>, &[SuppliedTable<'_>]),
) {
    let second_id = regen_db::table_id("public", "later").unwrap();
    let mut value: Value = serde_json::from_slice(&first.schema).unwrap();
    let mut second_schema = value["tables"][0].clone();
    second_schema["id"] = json!(second_id);
    second_schema["table_name"] = json!("later");
    value["tables"].as_array_mut().unwrap().push(second_schema);
    let schema_bytes = canonical(&value);
    let schema_storage = ArtifactStorage::capture(
        "schema-input",
        "schema",
        "application/json",
        binding(regen_db::PG),
        &schema_bytes,
    )
    .unwrap();
    let second_storage = ArtifactStorage::capture(
        "second-input",
        &second_id,
        "application/x-ndjson",
        binding(regen_db::LAYOUT),
        second_bytes,
    )
    .unwrap();
    first.with_inputs(|_, first_tables| {
        schema_storage.with_view(|schema_reference| {
            second_storage.with_view(|second_reference| {
                let id = TableId(&second_id);
                let schema_name = DbName("public");
                let table_name = DbName("later");
                let second = DbTableArtifact {
                    id: &id,
                    schema_name: &schema_name,
                    table_name: &table_name,
                    rows: second_rows,
                    artifact: second_reference,
                };
                let tables = [
                    SuppliedTable {
                        binding: first_tables[0].binding,
                        bytes: first_tables[0].bytes,
                    },
                    SuppliedTable {
                        binding: &second,
                        bytes: second_bytes,
                    },
                ];
                consume(
                    SuppliedArtifact {
                        reference: schema_reference,
                        bytes: &schema_bytes,
                    },
                    &tables,
                );
            });
        });
    });
}

#[test]
fn dbc01_native_cells_keep_null_false_zero_empty_precision_scale_and_source_ordinals() {
    let types = [
        pg("text"),
        pg("bool"),
        pg("int8"),
        pg("numeric"),
        pg("text"),
        pg("bytea"),
    ];
    let row = vec![
        json!({"t":"null"}),
        json!({"t":"bool","v":false}),
        json!({"t":"int","v":"9007199254740993"}),
        json!({"c":"12300","e":-4,"t":"decimal"}),
        json!({"t":"text","v":""}),
        json!({"t":"bytes","v":""}),
    ];
    let fixture = Fixture::new(&types, vec![row.clone(), row]);
    fixture.with_inputs(|schema, tables| {
        let stream =
            DatabaseStream::acquire(schema, tables, Limits::default(), &NeverCancel).unwrap();
        assert_eq!(stream.table_digests()[0].rows, 2);
        assert_eq!(stream.table_digests()[0].bytes, fixture.stream.len() as u64);
        assert_eq!(
            stream.table_digests()[0].sha256,
            regen_core::sha256(&fixture.stream)
        );
        assert_eq!(stream.schema().bytes, fixture.schema);
        let mut count = 0;
        let mut offset = 0;
        stream
            .visit(|occurrence| {
                assert_eq!(occurrence.stream_ordinal, 0);
                assert_eq!(occurrence.row_ordinal, count);
                assert_eq!(occurrence.byte_offset, offset as u64);
                assert_eq!(occurrence.table.id.0, fixture.table_id);
                assert_eq!(
                    occurrence.schema.reference.sha256.0,
                    regen_core::sha256(&fixture.schema)
                );
                assert_eq!(
                    occurrence.encoded_row,
                    &fixture.stream[offset..offset + occurrence.encoded_row.len()]
                );
                assert_eq!(occurrence.row.0.len(), 6);
                assert!(matches!(occurrence.row.0[0], DbCell::V0(_)));
                assert!(matches!(occurrence.row.0[1], DbCell::V1(v) if !v.v.0));
                assert!(matches!(occurrence.row.0[2], DbCell::V2(v) if v.v == "9007199254740993"));
                assert!(
                    matches!(occurrence.row.0[3], DbCell::V3(v) if v.c.0 == "12300" && v.e == -4)
                );
                assert!(matches!(occurrence.row.0[4], DbCell::V6(v) if v.v.is_empty()));
                assert!(matches!(occurrence.row.0[5], DbCell::V7(v) if v.v.is_empty()));
                assert!(occurrence.row.0.get(6).is_none()); // missing is not SQL NULL
                count += 1;
                offset += occurrence.encoded_row.len();
                Ok(())
            })
            .unwrap();
        assert_eq!(count, 2);
        assert_eq!(offset, fixture.stream.len());
    });
    let zero = Fixture::new(&[pg("int8")], vec![vec![json!({"t":"int","v":"0"})]]);
    zero.with_inputs(|schema, tables| {
        DatabaseStream::acquire(schema, tables, Limits::default(), &NeverCancel)
            .unwrap()
            .visit(|row| {
                assert!(matches!(row.row.0[0], DbCell::V2(value) if value.v == "0"));
                Ok(())
            })
            .unwrap();
    });
}

#[test]
fn dbc01_empty_table_is_present_and_cannot_be_dropped() {
    let fixture = Fixture::new(&[pg("int8")], vec![]);
    fixture.with_inputs(|schema, tables| {
        let stream =
            DatabaseStream::acquire(schema, tables, Limits::default(), &NeverCancel).unwrap();
        assert_eq!(stream.table_digests().len(), 1);
        assert_eq!(stream.table_digests()[0].rows, 0);
        assert_eq!(stream.table_digests()[0].bytes, 0);
        assert_eq!(stream.table_digests()[0].sha256, regen_core::sha256(b""));
        assert!(stream.table_binding(0).is_some());
        assert!(stream.table_binding(1).is_none());
        stream
            .visit(|_| panic!("empty table must not invent a row"))
            .unwrap();
        assert!(DatabaseStream::acquire(schema, &[], Limits::default(), &NeverCancel).is_err());
    });
}

#[test]
fn dbc13_all_other_native_pg_variants_remain_typed_with_explicit_nan_loss() {
    let text = "DROP TABLE items; -- e\u{301}\r\n𝄞";
    let lexical_json = " {\"n\":9007199254740993,\"n\":1e1000} ";
    let types = [
        pg("float4"),
        pg("float8"),
        pg("text"),
        pg("bytea"),
        pg("uuid"),
        pg("date"),
        pg("timestamp"),
        pg("timestamptz"),
        pg("json"),
        pg("jsonb"),
    ];
    let row = vec![
        json!({"bits":"7fc00000","t":"float","width":32}),
        json!({"bits":"8000000000000000","t":"float","width":64}),
        json!({"t":"text","v":text}),
        json!({"t":"bytes","v":"AP8="}),
        json!({"t":"uuid","v":"00112233-4455-6677-8899-aabbccddeeff"}),
        json!({"days":"0","t":"date"}),
        json!({"t":"timestamp","us":"-1"}),
        json!({"t":"instant","us":"0"}),
        json!({"t":"json","v":lexical_json}),
        json!({"t":"jsonb","v":{"kind":"array","value":[{"kind":"null"},
            {"kind":"decimal","value":{"c":"9007199254740993","e":0}}]}}),
    ];
    let fixture = Fixture::new(&types, vec![row]);
    fixture.with_inputs(|schema, tables| {
        let stream = DatabaseStream::acquire(schema, tables, Limits::default(), &NeverCancel).unwrap();
        assert!(stream.table_digests()[0].losses.nan_payload);
        stream.visit(|row| {
            assert!(matches!(row.row.0[0], DbCell::V4(v) if v.bits == "7fc00000"));
            assert!(matches!(row.row.0[1], DbCell::V5(v) if v.bits == "8000000000000000"));
            assert!(matches!(row.row.0[2], DbCell::V6(v) if v.v == text));
            assert!(matches!(row.row.0[3], DbCell::V7(v) if v.v == "AP8="));
            assert!(matches!(row.row.0[4], DbCell::V8(v) if v.v == "00112233-4455-6677-8899-aabbccddeeff"));
            assert!(matches!(row.row.0[5], DbCell::V9(v) if v.days == "0"));
            assert!(matches!(row.row.0[6], DbCell::V10(v) if v.us == "-1"));
            assert!(matches!(row.row.0[7], DbCell::V11(v) if v.us == "0"));
            assert!(matches!(row.row.0[8], DbCell::V12(v) if v.v == lexical_json));
            match row.row.0[9] {
                DbCell::V13(v) => match v.v {
                    regen_core::contracts::JsonbNode::V4(array) => {
                        assert!(matches!(array.value[0], regen_core::contracts::JsonbNode::V0(_)));
                        assert!(matches!(array.value[1], regen_core::contracts::JsonbNode::V3(v)
                            if v.value.c.0 == "9007199254740993" && v.value.e == 0));
                    }
                    _ => panic!("native JSONB array expected"),
                },
                _ => panic!("native JSONB cell expected"),
            }
            Ok(())
        }).unwrap();
    });
}

#[test]
fn dbc04_sqlite_mixed_storage_classes_are_not_inferred_or_coerced() {
    let ty = json!({"engine":"sqlite","declared_type":"","affinity":"BLOB","strict_type":null});
    let fixture = Fixture::native(
        regen_db::SQLITE,
        &[ty],
        json!({"engine":"sqlite","strict":false,"without_rowid":false,
            "rowid_behavior":"outside_reconstruction_scope"}),
        vec![
            vec![json!({"t":"null"})],
            vec![json!({"t":"int","v":"0"})],
            vec![json!({"bits":"8000000000000000","t":"float","width":64})],
            vec![json!({"t":"text","v":"false"})],
            vec![json!({"t":"bytes","v":"AA=="})],
        ],
    );
    fixture.with_inputs(|schema, tables| {
        let stream =
            DatabaseStream::acquire(schema, tables, Limits::default(), &NeverCancel).unwrap();
        let mut classes = Vec::new();
        stream
            .visit(|row| {
                classes.push(match row.row.0[0] {
                    DbCell::V0(_) => "null",
                    DbCell::V2(_) => "int",
                    DbCell::V5(_) => "real",
                    DbCell::V6(_) => "text",
                    DbCell::V7(_) => "blob",
                    _ => panic!("invented SQLite type"),
                });
                Ok(())
            })
            .unwrap();
        classes.sort();
        assert_eq!(classes, ["blob", "int", "null", "real", "text"]);
    });
}

#[test]
fn dbc08_truncated_noncanonical_mixed_unsorted_and_missing_cells_fail_before_visiting() {
    for bytes in [
        b"[{\"t\":\"int\",\"v\":\"1\"}]".as_slice(), // final LF missing
        b"[{\"t\":\"int\",\"v\":\"1\"}]\r\n",
        b"[{\"t\":\"int\",\"v\":\"1\"}]\n{",
        b"[{\"t\":\"int\",\"v\":\"1\",\"v\":\"2\"}]\n",
        b"[{\"t\":\"text\",\"v\":\"1\"}]\n", // mixed native type
        b"[]\n",                             // missing is not NULL
        b"[{\"t\":\"int\",\"v\":\"2\"}]\n[{\"t\":\"int\",\"v\":\"1\"}]\n",
        b" [{\"t\":\"int\",\"v\":\"1\"}]\n",
        b"\n",
        b"\xff\n",
    ] {
        let mut fixture = Fixture::new(&[pg("int8")], vec![vec![json!({"t":"int","v":"1"})]]);
        fixture.stream_bytes(bytes.to_vec());
        fixture.rejected(); // no visitor capability can be obtained
    }
}

#[test]
fn dbc08_exact_byte_count_profile_and_schema_bindings_fail_closed() {
    let mut fixture = Fixture::new(&[pg("int8")], vec![vec![json!({"t":"int","v":"1"})]]);
    let exact_value_byte = fixture.stream.len() - 5;
    fixture.stream[exact_value_byte] = b'2'; // valid native row, stale digest, same length
    assert_eq!(fixture.rejected().disposition, Disposition::InvalidInput);
    fixture.stream.push(b'\n'); // stale declared length
    fixture.rejected();
    let mut fixture = Fixture::new(&[pg("int8")], vec![]);
    fixture.rows = 1;
    fixture.rejected();
    let mut fixture = Fixture::new(&[pg("int8")], vec![]);
    let mut value: Value = serde_json::from_slice(&fixture.schema).unwrap();
    value["tables"][0]["columns"][0]["ordinal"] = json!(1);
    fixture.schema_value(value);
    fixture.rejected();
    let mut fixture = Fixture::new(&[pg("int8")], vec![]);
    fixture.stream_reference = ArtifactStorage::capture(
        "table-input",
        &fixture.table_id,
        "application/x-ndjson",
        BindingStorage::new(regen_db::LAYOUT, "1.0.0", "0".repeat(64)).unwrap(),
        b"",
    )
    .unwrap();
    fixture.rejected();
    let mut fixture = Fixture::new(&[pg("int8")], vec![]);
    fixture.stream_reference = ArtifactStorage::capture(
        "schema-input",
        &fixture.table_id,
        "application/x-ndjson",
        binding(regen_db::LAYOUT),
        b"",
    )
    .unwrap();
    assert_eq!(fixture.rejected().code, "duplicate_identity");
    let mut fixture = Fixture::new(&[pg("int8")], vec![]);
    fixture.stream_reference = ArtifactStorage::capture(
        "table-input",
        "wrong-table-role",
        "application/x-ndjson",
        binding(regen_db::LAYOUT),
        b"",
    )
    .unwrap();
    assert_eq!(fixture.rejected().code, "inconsistent_snapshot");
    let mut fixture = Fixture::new(&[pg("int8")], vec![]);
    fixture.stream_reference = ArtifactStorage::capture(
        "table-input",
        &fixture.table_id,
        "application/x-ndjson",
        BindingStorage::new(
            regen_db::LAYOUT,
            "2.0.0",
            regen_core::sha256(regen_db::provider::PROFILES_BYTES),
        )
        .unwrap(),
        b"",
    )
    .unwrap();
    assert_eq!(fixture.rejected().code, "canonicalization_mismatch");
    let mut fixture = Fixture::new(&[pg("int8")], vec![]);
    let mut value: Value = serde_json::from_slice(&fixture.schema).unwrap();
    value["profile"] = json!("regen.db.unknown/1");
    fixture.schema_value(value);
    assert_eq!(fixture.rejected().disposition, Disposition::Unsupported);
}

#[test]
fn dbc04_unsupported_executable_schema_and_noncanonical_nan_are_not_repaired() {
    let mut fixture = Fixture::new(&[pg("interval")], vec![]);
    assert_eq!(fixture.rejected().disposition, Disposition::Unsupported);
    let mut value: Value = serde_json::from_slice(&fixture.schema).unwrap();
    value["tables"][0]["columns"][0]["native_type"] = pg("text");
    value["tables"][0]["trigger"] = json!("DROP TABLE items");
    fixture.schema_value(value);
    assert_eq!(fixture.rejected().disposition, Disposition::Unsupported);
    let mut fixture = Fixture::new(
        &[pg("float8")],
        vec![vec![
            json!({"bits":"7ff0000000000001","t":"float","width":64}),
        ]],
    );
    fixture.rejected();
    fixture
        .stream_bytes(b"[{\"bits\":\"7ff8000000000000\",\"t\":\"float\",\"width\":64}]\n".to_vec());
    fixture.with_inputs(|schema, tables| {
        assert!(
            DatabaseStream::acquire(schema, tables, Limits::default(), &NeverCancel)
                .unwrap()
                .table_digests()[0]
                .losses
                .nan_payload
        );
    });
}

struct Cancel(AtomicBool);
impl Cancellation for Cancel {
    fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

#[test]
fn dbc08_bounds_cancellation_and_visitor_errors_remain_non_success() {
    let fixture = Fixture::new(
        &[pg("text")],
        vec![
            vec![json!({"t":"text","v":"abcdef"})],
            vec![json!({"t":"text","v":"ghijkl"})],
        ],
    );
    fixture.with_inputs(|schema, tables| {
        for limits in [
            Limits {
                rows: 1,
                ..Limits::default()
            },
            Limits {
                input_resource_bytes: schema.bytes.len() as u64,
                ..Limits::default()
            },
            Limits {
                encoded_row_bytes: 8,
                ..Limits::default()
            },
            Limits {
                decoded_cell_bytes: 2,
                ..Limits::default()
            },
            Limits {
                artifacts: 1,
                ..Limits::default()
            },
        ] {
            let error = DatabaseStream::acquire(schema, tables, limits, &NeverCancel)
                .err()
                .unwrap();
            assert_eq!(error.disposition, Disposition::LimitExceeded);
        }
        let cancellation = Cancel(AtomicBool::new(true));
        assert_eq!(
            DatabaseStream::acquire(schema, tables, Limits::default(), &cancellation)
                .err()
                .unwrap()
                .disposition,
            Disposition::Cancelled
        );
        cancellation.0.store(false, Ordering::Relaxed);
        let stream =
            DatabaseStream::acquire(schema, tables, Limits::default(), &cancellation).unwrap();
        let error = stream
            .visit(|_| Err(invalid("consumer_rejected", "typed report rejected row")))
            .unwrap_err();
        assert_eq!(error.code, "consumer_rejected");
        let mut visited = 0;
        let error = stream
            .visit(|_| {
                visited += 1;
                cancellation.0.store(true, Ordering::Relaxed);
                Ok(())
            })
            .unwrap_err();
        assert_eq!(error.disposition, Disposition::Cancelled);
        assert_eq!(visited, 1);
        assert!(
            stream
                .visit(|_| panic!("cancelled visit must not dispatch"))
                .is_err()
        );
    });
}

#[test]
fn dbc08_complete_multiple_streams_bind_order_population_and_aggregate_limits() {
    let first = Fixture::new(&[pg("int8")], vec![vec![json!({"t":"int","v":"1"})]]);
    let second = b"[{\"t\":\"int\",\"v\":\"2\"}]\n";
    with_pair(&first, second, 1, |schema, tables| {
        let stream =
            DatabaseStream::acquire(schema, tables, Limits::default(), &NeverCancel).unwrap();
        assert_eq!(stream.table_digests().len(), 2);
        let mut coordinates = Vec::new();
        stream
            .visit(|row| {
                coordinates.push((row.stream_ordinal, row.row_ordinal, row.byte_offset));
                assert_eq!(
                    row.table.artifact.id.0,
                    if row.stream_ordinal == 0 {
                        "table-input"
                    } else {
                        "second-input"
                    }
                );
                Ok(())
            })
            .unwrap();
        assert_eq!(coordinates, [(0, 0, 0), (1, 0, 0)]);
        let reversed = [
            SuppliedTable {
                binding: tables[1].binding,
                bytes: tables[1].bytes,
            },
            SuppliedTable {
                binding: tables[0].binding,
                bytes: tables[0].bytes,
            },
        ];
        assert!(
            DatabaseStream::acquire(schema, &reversed, Limits::default(), &NeverCancel).is_err()
        );
        assert!(
            DatabaseStream::acquire(schema, &tables[..1], Limits::default(), &NeverCancel).is_err()
        );
        let error = DatabaseStream::acquire(
            schema,
            tables,
            Limits {
                rows: 1,
                ..Limits::default()
            },
            &NeverCancel,
        )
        .err()
        .unwrap();
        assert_eq!(error.disposition, Disposition::LimitExceeded);
        let error = DatabaseStream::acquire(
            schema,
            tables,
            Limits {
                input_resource_bytes: (schema.bytes.len() + first.stream.len()) as u64,
                ..Limits::default()
            },
            &NeverCancel,
        )
        .err()
        .unwrap();
        assert_eq!(error.disposition, Disposition::LimitExceeded);
    });
    // A fully valid first stream is not a visitor capability if a later stream
    // has a mixed type, incorrect count or missing terminal LF.
    for (bytes, rows) in [
        (b"[{\"t\":\"text\",\"v\":\"2\"}]\n".as_slice(), 1),
        (second.as_slice(), 2),
        (b"[{\"t\":\"int\",\"v\":\"2\"}]".as_slice(), 1),
    ] {
        with_pair(&first, bytes, rows, |schema, tables| {
            assert!(
                DatabaseStream::acquire(schema, tables, Limits::default(), &NeverCancel).is_err()
            );
        });
    }
}

#[test]
fn dbc04_native_width_binary_spelling_and_sqlite_nonfinite_are_not_coerced() {
    Fixture::new(&[pg("int2")], vec![vec![json!({"t":"int","v":"32768"})]]).rejected();
    Fixture::new(&[pg("bytea")], vec![vec![json!({"t":"bytes","v":"AP9="})]]).rejected();
    let ty = json!({"engine":"sqlite","declared_type":"REAL","affinity":"REAL","strict_type":null});
    let fixture = Fixture::native(
        regen_db::SQLITE,
        &[ty],
        json!({"engine":"sqlite","strict":false,"without_rowid":false,
            "rowid_behavior":"outside_reconstruction_scope"}),
        vec![vec![
            json!({"bits":"7ff0000000000000","t":"float","width":64}),
        ]],
    );
    assert_eq!(fixture.rejected().disposition, Disposition::Unsupported);
}

struct Chunked<'a> {
    fixture: &'a Fixture,
    changed: std::cell::Cell<bool>,
    maximum_request: std::cell::Cell<usize>,
}
impl regen_core::ArtifactReader for Chunked<'_> {
    fn read_at(
        &self,
        artifact: &regen_core::contracts::ArtifactRef<'_>,
        offset: u64,
        output: &mut [u8],
    ) -> std::result::Result<usize, regen_core::ReadError> {
        if !self.fixture.stream_reference.matches(artifact) {
            return Err(regen_core::ReadError::UnknownHandle);
        }
        self.maximum_request
            .set(self.maximum_request.get().max(output.len()));
        let offset = usize::try_from(offset).map_err(|_| regen_core::ReadError::OutOfBounds)?;
        let rest = self
            .fixture
            .stream
            .get(offset..)
            .ok_or(regen_core::ReadError::OutOfBounds)?;
        let count = rest.len().min(output.len()).min(3);
        output[..count].copy_from_slice(&rest[..count]);
        if self.changed.get() {
            for byte in &mut output[..count] {
                if *byte == b'1' {
                    *byte = b'2';
                }
            }
        }
        Ok(count)
    }
}

#[test]
fn dbc08_reader_fragmentation_keeps_exact_ranges_and_rechecks_changed_bytes() {
    let fixture = Fixture::new(&[pg("int8")], vec![vec![json!({"t":"int","v":"1"})]; 2]);
    let reader = Chunked {
        fixture: &fixture,
        changed: std::cell::Cell::new(false),
        maximum_request: std::cell::Cell::new(0),
    };
    fixture.with_inputs(|schema, tables| {
        let references = [tables[0].binding];
        let stream = ReaderDatabaseStream::acquire(
            schema,
            &references,
            &reader,
            Limits::default(),
            &NeverCancel,
        )
        .unwrap();
        let mut staged = Vec::new();
        stream
            .visit(|row| {
                assert_eq!(row.stream_ordinal, 0);
                assert_eq!(
                    row.byte_offset,
                    row.row_ordinal * (fixture.stream.len() as u64 / 2)
                );
                assert_eq!(row.encoded_bytes, fixture.stream.len() as u64 / 2);
                assert!(matches!(row.row.0[0], DbCell::V2(v) if v.v == "1"));
                staged.push(row.row_ordinal);
                Ok(())
            })
            .unwrap();
        assert_eq!(staged, [0, 1]);
        assert!(reader.maximum_request.get() <= 8192);
        reader.changed.set(true);
        staged.clear();
        let result = stream.visit(|row| {
            staged.push(row.row_ordinal);
            Ok(())
        });
        if result.is_err() {
            staged.clear();
        } // consumer's commit boundary
        assert!(result.is_err());
        assert!(staged.is_empty());
        assert!(
            ReaderDatabaseStream::acquire(
                schema,
                &references,
                &reader,
                Limits::default(),
                &NeverCancel
            )
            .is_err()
        );
    });
}

#[test]
fn dbc08_reader_stream_can_exceed_rss_without_a_table_allocation() {
    use sha2::{Digest as _, Sha256};
    struct Repeated {
        row: Vec<u8>,
        length: u64,
        reference: ArtifactStorage,
    }
    impl regen_core::ArtifactReader for Repeated {
        fn read_at(
            &self,
            artifact: &regen_core::contracts::ArtifactRef<'_>,
            offset: u64,
            buffer: &mut [u8],
        ) -> std::result::Result<usize, regen_core::ReadError> {
            if !self.reference.matches(artifact) {
                return Err(regen_core::ReadError::UnknownHandle);
            }
            if offset > self.length {
                return Err(regen_core::ReadError::OutOfBounds);
            }
            let count = (self.length - offset).min(buffer.len() as u64) as usize;
            for (i, output) in buffer[..count].iter_mut().enumerate() {
                *output = self.row[((offset + i as u64) % self.row.len() as u64) as usize];
            }
            Ok(count)
        }
    }
    let mut fixture = Fixture::new(&[pg("text")], vec![]);
    let row = canonical(&json!([{"t":"text","v":"x".repeat(224)}]));
    let rows = 280_000u64;
    let length = row.len() as u64 * rows;
    assert!(length > Limits::default().rss_bytes);
    let mut hash = Sha256::new();
    for _ in 0..rows {
        hash.update(&row);
    }
    let mut metadata = serde_json::to_value(&fixture.stream_reference).unwrap();
    metadata["bytes"] = json!(length);
    metadata["sha256"] = json!(format!("{:x}", hash.finalize()));
    fixture.stream_reference = serde_json::from_value(metadata).unwrap();
    fixture.rows = rows;
    let reader = Repeated {
        row,
        length,
        reference: fixture.stream_reference.clone(),
    };
    fixture.with_inputs(|schema, tables| {
        let references = [tables[0].binding];
        let stream = ReaderDatabaseStream::acquire(
            schema,
            &references,
            &reader,
            Limits::default(),
            &NeverCancel,
        )
        .unwrap();
        let mut count = 0;
        stream
            .visit(|row| {
                assert_eq!(row.row_ordinal, count);
                count += 1;
                Ok(())
            })
            .unwrap();
        assert_eq!(count, rows);
        assert_eq!(stream.table_digests()[0].bytes, length);
    });
}
