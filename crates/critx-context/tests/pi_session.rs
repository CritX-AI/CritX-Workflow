#![expect(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "J-TEST: synthetic archives and JSONL fixtures"
)]
use critx_context::{
    Archive, Binding, MemoryStorage, PiCaptureMode::*, Scope, ScopeKind, capture_pi_jsonl,
};
use serde_json::{Value, json};

fn archive() -> Archive<MemoryStorage> {
    Archive::create(
        MemoryStorage::new(),
        Binding::writable(
            Scope {
                installation: "test".into(),
                subject: ScopeKind::Session("s".into()),
            },
            "nonce".into(),
        )
        .unwrap(),
    )
    .unwrap()
}
fn session(version: u64, lines: &[Value]) -> Vec<u8> {
    std::iter::once(json!({"type":"session","version":version,"timestamp":"2026-01-02T03:04:05Z","id":"p","cwd":"/project"}))
        .chain(lines.iter().cloned()).map(|v|v.to_string()).collect::<Vec<_>>().join("\r\n").into_bytes()
}
fn leaf(id: &str) -> critx_context::PiCaptureMode {
    ActiveLeaf {
        leaf_id: Some(id.into()),
    }
}

#[test]
fn branch_compaction_edits_and_original_spans() {
    let bytes = session(
        3,
        &[
            json!({"id":"a","parentId":null,"type":"message","message":{"role":"user","content":"first å"}}),
            json!({"id":"b","parentId":"a","type":"message","message":{"role":"assistant","content":[],"model":"m"}}),
            json!({"id":"x","parentId":"b","type":"context_edit","targetId":"b","replacement":null}),
            json!({"id":"c","parentId":"b","type":"message","message":{"role":"system","content":"old"}}),
            json!({"id":"d","parentId":"c","type":"compaction","firstKeptEntryId":"b","summary":"past","systemMessage":{"role":"system","content":"current"}}),
            json!({"id":"e","parentId":"d","type":"branch_summary","fromId":"x","summary":"left"}),
            json!({"id":"f","parentId":"e","type":"context_edit","targetId":"b","replacement":"earlier"}),
            json!({"id":"g","parentId":"f","type":"context_edit","targetId":"b","replacement":"last"}),
            json!({"id":"h","parentId":"g","type":"custom_message","customType":"notice","content":"extra","display":false}),
            json!({"id":"i","parentId":"h","type":"context_edit","targetId":"h","replacement":null}),
            json!({"id":"j","parentId":"i","type":"compaction","firstKeptEntryId":"j","summary":"all"}),
            json!({"id":"k","parentId":"j","type":"message","message":{"role":"system","content":"after"}}),
        ],
    );
    let mut store = archive();
    let tree = capture_pi_jsonl(&mut store, &bytes, FullTree).unwrap();
    assert_eq!(tree.projected.len(), 12);
    assert_eq!(
        store.read_range(&tree.raw, 0, bytes.len()).unwrap().bytes,
        bytes
    );
    for e in &tree.entries {
        let v: Value =
            serde_json::from_slice(&bytes[e.raw_byte_offset..e.raw_byte_offset + e.raw_byte_len])
                .unwrap();
        assert_eq!(v["id"], e.entry_id);
    }
    let before = capture_pi_jsonl(&mut store, &bytes, leaf("b")).unwrap();
    assert_eq!(before.projected[1].value["content"], json!([]));
    assert_eq!(
        capture_pi_jsonl(&mut store, &bytes, leaf("x"))
            .unwrap()
            .projected
            .len(),
        1
    );
    let branch = capture_pi_jsonl(&mut store, &bytes, leaf("h")).unwrap();
    assert_eq!(
        branch
            .projected
            .iter()
            .map(|e| e.value["role"].as_str().unwrap())
            .collect::<Vec<_>>(),
        [
            "system",
            "compactionSummary",
            "assistant",
            "branchSummary",
            "custom"
        ]
    );
    let edited = &branch.projected[2];
    assert_eq!(
        edited.value["content"],
        json!([{"type":"text","text":"last"}])
    );
    assert_eq!(edited.value["model"], "m");
    assert_eq!(edited.provenance.entry_id, "b");
    assert_eq!(edited.edit.as_ref().unwrap().entry_id, "g");
    let captured = store
        .project(branch.capture.as_ref().unwrap(), None)
        .unwrap();
    assert_eq!(
        captured.messages[2]["critxSource"]["provenance"]["raw_prefix_sha256"],
        critx_wire::sha256_hex(
            &bytes[..edited.provenance.raw_byte_offset + edited.provenance.raw_byte_len]
        )
        .to_string()
    );
    assert_eq!(
        capture_pi_jsonl(&mut store, &bytes, leaf("i"))
            .unwrap()
            .projected
            .len(),
        4
    );
    let last = capture_pi_jsonl(&mut store, &bytes, ActiveLeaf { leaf_id: None }).unwrap();
    assert_eq!(last.projected.len(), 2);
    assert_eq!(last.projected[0].value["summary"], "all");
    assert_eq!(last.projected[1].value["content"], "after");
}

#[test]
fn legacy_linear_and_metadata() {
    let mut store = archive();
    for version in [1, 2] {
        let bytes = session(
            version,
            &[
                json!({"type":"message","message":{"role":"hookMessage","content":"legacy"}}),
                json!({"type":"compaction","summary":"old","firstKeptEntryIndex":0}),
            ],
        );
        let legacy = capture_pi_jsonl(&mut store, &bytes, ActiveLeaf { leaf_id: None }).unwrap();
        assert_eq!(legacy.projected[1].value["role"], "custom");
    }
    let bytes = session(
        3,
        &[
            json!({"type":"model_change","id":"a","parentId":null,"provider":"p","modelId":"m"}),
            json!({"type":"thinking_level_change","id":"b","parentId":"a","thinkingLevel":"high"}),
            json!({"type":"usage","id":"c","parentId":"b","kind":"warm","usage":{"cost":{"total":0.001}}}),
            json!({"type":"custom","id":"d","parentId":"c","customType":"extension"}),
            json!({"type":"label","id":"e","parentId":"d","targetId":"a"}),
            json!({"type":"session_info","id":"f","parentId":"e","name":"title"}),
        ],
    );
    assert_eq!(
        capture_pi_jsonl(&mut store, &bytes, FullTree)
            .unwrap()
            .projected
            .len(),
        6
    );
    assert!(
        capture_pi_jsonl(&mut store, &bytes, ActiveLeaf { leaf_id: None })
            .unwrap()
            .capture
            .is_none()
    );
}

#[test]
fn invalid_trees_are_never_published() {
    let mut store = archive();
    let a =
        json!({"id":"a","parentId":null,"type":"message","message":{"role":"user","content":"hi"}});
    for b in [
        json!({"id":"b","parentId":"b","type":"custom","customType":"x"}),
        json!({"id":"b","parentId":"missing","type":"custom","customType":"x"}),
        json!({"id":"b","parentId":null,"type":"context_edit","targetId":"a","replacement":null}),
        json!({"id":"b","parentId":"a","type":"context_edit","targetId":"a"}),
        json!({"id":"b","parentId":"a","type":"unknown"}),
        json!({"id":"b","parentId":"a","type":"compaction","summary":"bad","firstKeptEntryId":"z"}),
        a.clone(),
    ] {
        assert!(capture_pi_jsonl(&mut store, &session(3, &[a.clone(), b]), leaf("a")).is_err());
    }
    for bad in [
        session(0, &[]),
        session(4, &[]),
        b"{}".to_vec(),
        b"{\"type\":\"session\",\"version\":3}".to_vec(),
        vec![255],
        session(
            3,
            &[
                json!({"type":"session_info","id":"a","parentId":"b","name":"one"}),
                json!({"type":"session_info","id":"b","parentId":"a","name":"two"}),
            ],
        ),
    ] {
        assert!(capture_pi_jsonl(&mut store, &bad, FullTree).is_err());
    }
    assert!(capture_pi_jsonl(&mut store, &session(3, &[a]), leaf("missing")).is_err());
    assert_eq!(store.capture_count(), 0);
}

#[test]
fn append_only_pi_session_preserves_latched_prefix() {
    use critx_context::{PrefixTelemetry, project_latched};
    let mut store = archive();
    let mut entries = Vec::new();
    for n in 0..4 {
        entries.push(json!({"type":"message","id":format!("u{n}"),"parentId":(n>0).then(||format!("a{}",n-1)),
            "message":{"role":"user","content":if n==1{"x".repeat(8192)}else{"hello".into()}}}));
        entries.push(
            json!({"type":"message","id":format!("a{n}"),"parentId":format!("u{n}"),
            "message":{"role":"assistant","content":[],"stopReason":"stop"}}),
        );
    }
    let initial = capture_pi_jsonl(
        &mut store,
        &session(3, &entries),
        ActiveLeaf { leaf_id: None },
    )
    .unwrap();
    let first = project_latched(
        &mut store,
        &initial.capture.unwrap(),
        None,
        1000,
        0,
        PrefixTelemetry::default(),
    )
    .unwrap();
    assert!(first.projection.changed);
    entries.push(json!({"id":"next","parentId":"a3","type":"message","message":{"role":"user","content":"next"}}));
    let next = capture_pi_jsonl(
        &mut store,
        &session(3, &entries),
        ActiveLeaf { leaf_id: None },
    )
    .unwrap();
    assert_ne!(initial.raw.manifest, next.raw.manifest);
    let appended = project_latched(
        &mut store,
        &next.capture.unwrap(),
        Some(&first.receipt),
        1000,
        4096,
        PrefixTelemetry::default(),
    )
    .unwrap();
    assert!(
        appended
            .projection
            .messages
            .starts_with(&first.projection.messages)
    );
    assert_eq!(appended.receipt.telemetry.first_mutated_prefix_offset, None);
}
