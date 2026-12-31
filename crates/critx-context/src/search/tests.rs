#![expect(
    clippy::unwrap_used,
    reason = "J-TEST: known range and hit positions in synthetic sources"
)]
use crate::*;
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
#[test]
fn expand_clamps_utf8_and_authenticates_the_requested_object() {
    let mut store = archive();
    let mut writer = begin_observation(&mut store).unwrap();
    writer.append("⛄ok🌎end".as_bytes()).unwrap();
    let receipt = writer.finish(None, Completeness::Complete).unwrap();
    let capture = store.resolve(&receipt.manifest).unwrap();
    let page = peek_text(&store, &capture, 0, 6).unwrap();
    assert_eq!(page.text, "⛄ok");
    assert_eq!(page.evidence.bytes, 5);
    assert_eq!(
        page.evidence.authenticated_chunks.first(),
        Some(&receipt.raw_sha256)
    );
    assert!(extract_to_file(&store, &capture, 0, 1, std::path::Path::new("relative")).is_err());
    assert_eq!(page.next_offset, Some(5));
    assert!(peek_text(&store, &capture, 1, 6).is_err());
    for id in [&receipt.manifest, &receipt.raw_sha256] {
        let mut q = ExpandQuery {
            chunk_or_manifest: id.clone(),
            offset: 4,
            before: 3,
            after: usize::MAX,
            max_bytes: 6,
        };
        let result = context_expand(&store, &q).unwrap();
        assert_eq!(
            (
                result.start_byte_offset,
                result.end_byte_offset,
                result.text.as_str()
            ),
            (3, 5, "ok")
        );
        q.offset = usize::MAX;
        assert!(context_expand(&store, &q).is_err());
        q.offset = 1;
        q.max_bytes = MAX_RANGE_BYTES + 1;
        assert!(matches!(context_expand(&store, &q), Err(Error::Budget(_))));
    }
}

#[cfg(feature = "sqlite-index")]
fn query(text: &str) -> SearchQuery {
    SearchQuery {
        query: text.into(),
        session: Some("s".into()),
        limit: 20,
    }
}

#[cfg(feature = "sqlite-index")]
#[test]
#[expect(
    clippy::indexing_slicing,
    reason = "J-TEST: asserted hit counts in a fixed corpus"
)]
fn porter_trigram_fusion_literal_and_rebuild() {
    use serde_json::json;
    let mut store = archive();
    let reference = store
        .capture(
            &CanonicalCapture::from_messages(&[
                json!({"role":"user","content":"the boxes arrived"}),
                json!({"role":"user","content":"indexBoxSuffix :: OK"}),
                json!({"role":"user","content":"box"}),
            ])
            .unwrap(),
        )
        .unwrap();
    let hits = context_search(&store, &query("box")).unwrap();
    assert_eq!(hits.len(), 3);
    assert_eq!(hits.iter().filter(|h| h.score > 0.03).count(), 2);
    assert_eq!(hits.last().unwrap().message_ordinal, Some(1));
    let stem = context_search(&store, &query("arriving")).unwrap();
    assert_eq!(stem[0].raw_byte_len, 7);
    assert_eq!(stem[0].manifest, reference.manifest);
    assert_eq!(context_search(&store, &query("::")).unwrap().len(), 1);
    assert_eq!(context_search(&store, &query("ok")).unwrap().len(), 1);
    let mut other = query("box");
    other.session = Some("other".into());
    assert!(context_search(&store, &other).unwrap().is_empty());
    let mut writer = begin_observation(&mut store).unwrap();
    let text = format!("{}uniqueSuffix", "a".repeat(CHUNK_BYTES - 3));
    writer.append(text.as_bytes()).unwrap();
    let receipt = writer.finish(None, Completeness::Complete).unwrap();
    let hits = context_search(&store, &query("unique")).unwrap();
    assert_eq!(hits.len(), 1);
    let hit = &hits[0];
    assert_eq!(hit.manifest, receipt.manifest);
    assert_eq!(hit.raw_byte_offset, CHUNK_BYTES - 3);
    assert_eq!(hit.authenticated_chunks.len(), 2);
    assert_eq!(hit.message_ordinal, None);
    assert_eq!(hit.raw_byte_len, 6);
    assert_eq!(
        context_expand(
            &store,
            &ExpandQuery {
                chunk_or_manifest: hit.manifest.clone(),
                offset: hit.raw_byte_offset,
                before: 0,
                after: 6,
                max_bytes: 6
            }
        )
        .unwrap()
        .text,
        "unique"
    );
    assert!(context_search(&store, &query(&"x".repeat(257))).is_err());
}

#[cfg(feature = "sqlite-index")]
#[test]
#[expect(
    clippy::indexing_slicing,
    reason = "J-TEST: exact raw hit offset is the property under test"
)]
fn pi_hits_reference_the_original_jsonl() {
    let mut store = archive();
    let bytes=b"{\"type\":\"session\",\"version\":3,\"id\":\"pi\",\"timestamp\":\"2026-01-02T03:04:05Z\",\"cwd\":\"/project\"}\r\n{\"id\":\"a\",\"type\":\"message\",\"parentId\":null,\"message\":{\"role\":\"user\",\"content\":\"needle\"}}\n";
    let receipt = capture_pi_jsonl(&mut store, bytes, PiCaptureMode::FullTree).unwrap();
    let mut q = query("needle");
    q.session = Some("pi".into());
    let hits = context_search(&store, &q).unwrap();
    assert_eq!(hits.len(), 1);
    let hit = &hits[0];
    assert_eq!(hit.manifest, receipt.raw.manifest);
    assert_eq!(
        &bytes[hit.raw_byte_offset..hit.raw_byte_offset + hit.raw_byte_len],
        b"needle"
    );
}

#[test]
fn expand_refuses_invalid_continuations() {
    let mut store = archive();
    let mut writer = begin_observation(&mut store).unwrap();
    writer.append(&[0x80, b'x']).unwrap();
    let receipt = writer.finish(None, Completeness::HostVisibleOnly).unwrap();
    let q = ExpandQuery {
        chunk_or_manifest: receipt.manifest,
        offset: 0,
        before: 0,
        after: 2,
        max_bytes: 2,
    };
    assert!(matches!(context_expand(&store, &q), Err(Error::Capture)));
}

#[cfg(feature = "sqlite-index")]
#[test]
fn current_stamp_with_missing_rows_is_a_refusal() {
    let mut store = archive();
    let mut writer = begin_observation(&mut store).unwrap();
    writer.append(b"something to find").unwrap();
    writer.finish(Some(0), Completeness::Complete).unwrap();
    let q = query("something");
    assert_eq!(context_search(&store, &q).unwrap().len(), 1);
    store
        .search_index
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .execute("DELETE FROM docs", [])
        .unwrap();
    assert!(matches!(
        context_search(&store, &q),
        Err(Error::SearchIndex)
    ));
}

#[test]
fn expand_never_skips_invalid_bytes_or_stops_inside_a_scalar() {
    for (bytes, after) in [
        (&[0xc3, 0xa9, 0x80, b'o', b'k'][..], 4),
        (&[0xe2, 0x98, 0x83, 0x80][..], 3),
        ("🌎".as_bytes(), 1),
        ("🌎".as_bytes(), 0),
        (&[b'a', 0xff][..], 0),
    ] {
        let mut store = archive();
        let mut writer = begin_observation(&mut store).unwrap();
        writer.append(bytes).unwrap();
        let receipt = writer.finish(None, Completeness::Complete).unwrap();
        let query = ExpandQuery {
            chunk_or_manifest: receipt.manifest,
            offset: 1,
            before: 0,
            after,
            max_bytes: 8,
        };
        assert!(matches!(
            context_expand(&store, &query),
            Err(Error::Capture)
        ));
    }
}

#[cfg(feature = "sqlite-index")]
#[test]
fn stemmed_offsets_ignore_literal_highlight_markers() {
    let mut store = archive();
    let mut writer = begin_observation(&mut store).unwrap();
    writer.append(b"\x01x\x02 arrived").unwrap();
    writer.finish(None, Completeness::Complete).unwrap();
    let hits = context_search(&store, &query("arriving")).unwrap();
    let hit = hits.first().unwrap();
    assert_eq!((hit.raw_byte_offset, hit.raw_byte_len), (4, 7));
}
