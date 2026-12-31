//! Adapt exact originals, not an examination or its return envelope.
mod packet_support;
use critx_wire::{
    Bytes, Key, canonical_value_bytes,
    packet::{Binder, DerivationRelation},
};
use critx_workflow::packet::{adapt::*, requirements::*};
use packet_support::*;
use serde_json::{Value, json};
fn hex(b: &[u8]) -> String {
    critx_wire::sha256_hex(b).to_string()
}
fn requirements() -> Value {
    json!({
        "items": {
            "REQ-1": {"key": "admit", "title": "The kernel admits"},
            "REQ-2": {"key": "refuse", "title": "The kernel refuses"},
        },
        "meta": {"project": "example"},
    })
}

fn with_requirements() -> Fixture {
    let mut fixture = small();
    fixture.json_file(
        "reqs",
        "requirement",
        "requirements",
        "reqs.json",
        &requirements(),
        declared(),
    );
    fixture
}

fn conversion(verdict: &str, restored: bool) -> Fixture {
    let original = br#"{"name":"example","size":3}"#;
    let derivative = b"name = \"example\"\nsize = 3\n";
    let mut fixture = Fixture::new();
    fixture.file(
        "plan-json",
        "policy",
        "plan",
        "plan.json",
        original,
        declared(),
    );
    fixture.file(
        "plan-toml",
        "policy",
        "plan",
        "plan.toml",
        derivative,
        declared(),
    );
    let output = |bytes: &[u8]| json!({"id": "result", "role": "primary", "media_type": "application/toml", "bytes": bytes.len(), "sha256": hex(bytes), "display_name": null});
    let inventory = json!({"format": "regen.outputs/1", "request_id": "format-1", "entries": [{"artifact": output(derivative), "kind": "primary_required"}], "inverse_mode": "primary_output_only"});
    fixture.json_file(
        "inventory",
        "evidence",
        "conversion-inventory",
        "records/format-inventory.json",
        &inventory,
        declared(),
    );
    let back: &[u8] = if restored {
        original
    } else {
        br#"{"name":"example","size":3.0}"#
    };
    let roundtrip = json!({
        "format": "regen.roundtrip/1",
        "input": {"path": "plan.json", "sha256": hex(original), "bytes": original.len()},
        "relation": {"selected": "json-values", "verdict": verdict},
        "forward_output": output(derivative),
        "reconstructed_output": output(back),
    });
    fixture.json_file(
        "roundtrip",
        "evidence",
        "conversion-roundtrip",
        "records/regen-roundtrip.json",
        &roundtrip,
        declared(),
    );
    fixture.file(
        "dispositions",
        "evidence",
        "conversion-dispositions",
        "records/format-dispositions.json",
        br#"{"format":"regen.dispositions/1","units":[]}"#,
        declared(),
    );
    fixture.root("plan-toml");
    fixture
}

fn conversion_input() -> Value {
    json!({
        "derivation": {"occurrence": "plan-derivation", "path": "records/plan-derivation.json"},
        "original": {"occurrence": "plan-json", "path": "plan.json"},
        "derivative": {"occurrence": "plan-toml", "path": "plan.toml"},
        "inventory": {"occurrence": "inventory", "path": "records/format-inventory.json"},
        "roundtrip": {"occurrence": "roundtrip", "path": "records/regen-roundtrip.json"},
        "dispositions": {"occurrence": "dispositions", "path": "records/format-dispositions.json"},
    })
}

#[test]
fn element_rows_bind_original_values() {
    let f = with_requirements();
    let rows = f
        .with_set(|_, s| json_elements("reqs.json", "/items/*", "req.", Some("/key"), s))
        .unwrap();
    assert_eq!(rows["occurrence"]["elements"][0]["id"], "req.admit");
    assert_eq!(
        rows["occurrence"]["elements"][1]["sha256"],
        sha(&canonical_value_bytes(&requirements()["items"]["REQ-2"]).unwrap())
    );
    assert!(
        f.with_set(|_, s| json_elements("reqs.json", "/absent/*", "", None, s))
            .is_err()
    );
}
#[test]
fn a_conversion_must_match_its_actual_primary_output_and_reconstructed_input() {
    let input: Conversion = serde_json::from_value(conversion_input()).unwrap();
    for (verdict, restored, expected) in [
        ("pass", true, DerivationRelation::ValueNormalization),
        ("fail", true, DerivationRelation::ExplicitProjection),
        ("pass", false, DerivationRelation::ExplicitProjection),
    ] {
        let mut f = conversion(verdict, restored);
        let v = f.with_set(|_, s| regen_conversion(&input, s)).unwrap();
        let b = canonical_value_bytes(&v["derivation"]).unwrap();
        let Binder::Derivation(record) = critx_wire::read_binder(
            critx_wire::packet::DERIVATION_FORMAT,
            &b,
            None,
            &Default::default(),
        )
        .unwrap() else {
            panic!("expected derivation")
        };
        assert_eq!(record.relation, expected);
        assert_eq!(record.original.sha256.to_string(), f.digest("plan-json"));
        f.files.insert("plan.toml".into(), b"changed".to_vec());
        assert_eq!(
            f.with_set(|_, s| regen_conversion(&input, s))
                .unwrap_err()
                .code,
            critx_wire::Code::BindingMismatch
        );
    }
}
#[test]
fn requirements_and_packet_outline_preserve_item_ids() {
    let mut f = small();
    let view =
        json!({"items":{"REQ-1":{"type":"requirement","attributes":{}}},"links":{},"documents":[]});
    let b = canonical_value_bytes(&view).unwrap();
    f.file(
        "reqs",
        "report",
        "requirements",
        "requirements.json",
        &b,
        declared(),
    );
    let raw = Bytes::of(Key::parse("requirements.json").unwrap(), &b);
    let imported = f
        .with_set(|_, s| regen_requirements(&raw, "reqs", &[], s))
        .unwrap();
    assert_eq!(imported["occurrence"]["elements"][0]["id"], "reqs.REQ-1");
    let exported = f.with_set(|r, s| requirements_view(r, s, None)).unwrap();
    let v: Value = serde_json::from_str(exported["view"].as_str().unwrap()).unwrap();
    assert!(v["items"].get("kernel").is_some());
}

#[test]
fn adapter_limits_refuse_an_oversized_valid_population() {
    use critx_wire::packet::MAX_ELEMENTS;
    let mut f = Fixture::new();
    let view = json!({"items":(0..=MAX_ELEMENTS).map(|i|(format!("i{i}"),json!({"type":"requirement"}))).collect::<serde_json::Map<_,_>>()});
    let bytes = canonical_value_bytes(&view).unwrap();
    f.file("v", "requirement", "view", "v.json", &bytes, declared());
    let b = Bytes::of(Key::parse("v.json").unwrap(), &bytes);
    assert!(
        f.with_set(|_, s| regen_requirements(&b, "r", &[], s))
            .unwrap_err()
            .pointer
            .contains("out_of_bounds")
    );
    assert!(
        f.with_set(|_, s| json_elements("v.json", "/items/*", "r", None, s))
            .unwrap_err()
            .pointer
            .contains("out_of_bounds")
    );
}

const VIEW: &str = concat!(
    r#"{"items":{"LOCK-R02":{"type":"requirement","title":"Lock state report","attributes":{"priority":2}},"#,
    r#""LOCK-R01":{"type":"requirement","text":[{"e":"p","c":["The controller shall engage the lock."]}]},"#,
    r#""test lock/engages":{"type":"verification"},"Controller":{"type":"part"}},"#,
    r#""links":{"verifies":{"test lock/engages":{"LOCK-R01":{},"LOCK-R02":{"sysml":{"same_connection":true}}}},"#,
    r#""satisfies":{"Controller":{"LOCK-R01":{}}},"derives":{"LOCK-R02":{"LOCK-R01":{}}}},"#,
    r#""documents":[{"id":"lock","outline":[]}]}"#,
    "\n"
);

fn with_view(view: &str) -> Fixture {
    let mut fixture = small();
    fixture.file(
        "lock",
        "requirement",
        "requirements",
        "view/result.json",
        view.as_bytes(),
        declared(),
    );
    fixture
}

#[test]
fn adapt_regen_requirements_gives_one_element_per_item_and_one_row_per_link() {
    let fixture = with_view(VIEW);
    let key = Key::parse("view/result.json").unwrap();
    let binding = Bytes::of(key, VIEW.as_bytes());
    let derived = fixture
        .with_set(|_, s| regen_requirements(&binding, "lock", &[], s))
        .unwrap();
    let occurrence = &derived["occurrence"];
    assert_eq!(
        (occurrence["id"].as_str(), occurrence["path"].as_str()),
        (Some("lock"), Some("view/result.json"))
    );
    assert_eq!(occurrence["sha256"], fixture.digest("lock"));
    // One element per item, in the view's order, named by the rule: a
    // character outside the identifier alphabet is one `_`, and the pointer
    // escapes the key. The kind is from the item's type; `requirement` is
    // the occurrence's and is not repeated.
    let elements: Vec<(&str, &str, Option<&str>)> = occurrence["elements"]
        .as_array()
        .unwrap()
        .iter()
        .map(|element| {
            (
                element["id"].as_str().unwrap(),
                element["pointer"].as_str().unwrap(),
                element["kind"].as_str(),
            )
        })
        .collect();
    assert_eq!(
        elements,
        [
            ("lock.LOCK-R02", "/items/LOCK-R02", None),
            ("lock.LOCK-R01", "/items/LOCK-R01", None),
            (
                "lock.test_lock_engages",
                "/items/test lock~1engages",
                Some("evidence")
            ),
            ("lock.Controller", "/items/Controller", Some("source")),
        ]
    );
    let view: Value = serde_json::from_str(VIEW).unwrap();
    assert_eq!(
        occurrence["elements"][0]["sha256"],
        sha(&canonical_value_bytes(&view["items"]["LOCK-R02"]).unwrap())
    );
    // One row per link, in the view's order, numbered within its relation
    // and carried by the occurrence that holds the view.
    let rows: Vec<Vec<&str>> = derived["relations"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| {
            ["id", "carrier", "source", "relation", "target"]
                .iter()
                .map(|member| row[*member].as_str().unwrap())
                .collect()
        })
        .collect();
    assert_eq!(
        rows,
        [
            [
                "lock.verifies.1",
                "lock",
                "lock.test_lock_engages",
                "verifies",
                "lock.LOCK-R01"
            ],
            [
                "lock.verifies.2",
                "lock",
                "lock.test_lock_engages",
                "verifies",
                "lock.LOCK-R02"
            ],
            [
                "lock.satisfies.1",
                "lock",
                "lock.Controller",
                "satisfies",
                "lock.LOCK-R01"
            ],
            [
                "lock.derives_from.1",
                "lock",
                "lock.LOCK-R02",
                "derives_from",
                "lock.LOCK-R01"
            ],
        ]
    );
    assert_eq!(
        derived["link_types"],
        json!({
            "verifies": {"relation": "verifies", "links": 2},
            "satisfies": {"relation": "satisfies", "links": 1},
            "derives": {"relation": "derives_from", "links": 1},
        })
    );
    // The format member of one link is counted, not carried.
    assert_eq!(
        derived["not_carried"],
        json!({"format_members_of_links": 1})
    );
    assert_eq!(
        derived["part_d"],
        json!({"rows_outside_the_kind_table": []})
    );

    for (text, fault) in [
        (VIEW.replace("verifies", "foreign"), "link_type"),
        (
            VIEW.replace("Controller\":{\"LOCK-R01", "Controller\":{\"LOCK-R09"),
            "link_end",
        ),
        (
            VIEW.replace("Controller\":{\"type", "test_lock engages\":{\"type"),
            "identifier_collision",
        ),
    ] {
        let f = with_view(&text);
        let b = Bytes::of(Key::parse("view/result.json").unwrap(), text.as_bytes());
        assert!(
            f.with_set(|_, s| regen_requirements(&b, "lock", &[], s))
                .unwrap_err()
                .pointer
                .contains(fault)
        );
    }
}
#[test]
fn adapt_requirements_view_holds_every_occurrence_and_relation_once() {
    // A packet of three files whose text is small enough to state in full.
    let mut tiny = Fixture::new();
    tiny.file(
        "spec",
        "requirement",
        "specification",
        "spec.md",
        b"shall\n",
        declared(),
    )
    .file(
        "kernel",
        "source",
        "kernel",
        "src/kernel.rs",
        b"fn admit() {}\n",
        declared(),
    )
    .file("note", "record", "note", "note.bin", &[0, 1], Value::Null)
    .relation("r1", "note", "kernel", "satisfies", "spec")
    .relation("r2", "kernel", "kernel", "depends_on", "spec")
    .relation("r3", "spec", "spec", "depends_on", "note")
    .root("kernel");
    let derived = tiny.with_set(|r, s| requirements_view(r, s, None)).unwrap();
    let attributes = |id: &str, role: &str, path: &str, bytes: usize| {
        format!(
            r#""role":"{role}","path":"{path}","bytes":{bytes},"sha256":"{}","disclosure":"public""#,
            tiny.digest(id)
        )
    };
    // Compact, the members in the order of the rule, one final line feed.
    // Link types by their earliest source in the outline, then by the fixed
    // order; `carried_by` joins a source to a carrier that is another file.
    let expected = [
        r#"{"items":{"#.to_owned(),
        format!(
            r#""spec":{{"type":"requirement","attributes":{{{},"reader":"declared"}}}},"#,
            attributes("spec", "specification", "spec.md", 6)
        ),
        format!(
            r#""kernel":{{"type":"source","attributes":{{{},"reader":"declared","root":true}}}},"#,
            attributes("kernel", "kernel", "src/kernel.rs", 14)
        ),
        format!(
            r#""note":{{"type":"record","attributes":{{{},"opaque":true}}}}}},"#,
            attributes("note", "note", "note.bin", 2)
        ),
        r#""links":{"depends_on":{"spec":{"note":{}},"kernel":{"spec":{}}},"#.to_owned(),
        r#""satisfies":{"kernel":{"spec":{}}},"carried_by":{"kernel":{"note":{}}}},"#.to_owned(),
        r#""documents":[{"id":"packet.fixture","title":"Packet fixture","#.to_owned(),
        r#""outline":[{"item":"spec"},{"item":"kernel"},{"item":"note"}]}]}"#.to_owned(),
        "\n".to_owned(),
    ]
    .concat();
    let text = derived["view"].as_str().unwrap();
    assert_eq!(text, expected);
    assert_eq!(derived["bytes"], text.len());
    assert_eq!(derived["sha256"], sha(text.as_bytes()));
    assert_eq!(
        (
            derived["items"].as_u64(),
            derived["links"].as_u64(),
            derived["carried_by"].as_u64()
        ),
        (Some(3), Some(3), Some(1))
    );
}

#[test]
fn adapt_reads_a_packet_in_the_vocabulary_of_its_profile() {
    // The adapters that read a manifest take the key of the profile's
    // bytes; without it the names of a profile are no names.
    let profile = json!({"format": "critx-wire.profile/1", "id": "example.profile",
        "kinds": [{"name": "formal-model", "base": "source"}],
        "relations": [], "statements": [], "readers": [], "namespaces": []});
    let mut fixture = small();
    fixture.json_file(
        "profile",
        "policy",
        "profile",
        "profile.json",
        &profile,
        declared(),
    );
    fixture
        .file(
            "model",
            "formal-model",
            "model",
            "model.lean",
            b"theorem a",
            declared(),
        )
        .manifest_profile("profile");
    let tmp = tempfile::tempdir().unwrap();
    let root = critx_workflow::RepositoryRoot::open_absolute(tmp.path()).unwrap();
    for (k, b) in fixture.files.iter() {
        let p = tmp.path().join(k);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, b).unwrap();
    }
    std::fs::write(
        tmp.path().join("packet.json"),
        fixture.manifest().to_string(),
    )
    .unwrap();
    let mut req = json!({"format":"critx-wire.adapt-input/1","adapter":"requirements-view","packet":"packet.json"});
    let path = tmp.path().join("request.json");
    std::fs::write(&path, req.to_string()).unwrap();
    assert!(critx_workflow::packet::adapt_file(&root, "request.json").is_err());
    req["profile"] = json!("profile.json");
    std::fs::write(&path, req.to_string()).unwrap();
    let result = critx_workflow::packet::adapt_file(&root, "request.json").unwrap();
    assert!(result["view"].as_str().unwrap().contains("formal-model"));
}

#[test]
fn adapt_writes_nothing() {
    let mut conversion_request = conversion_input();
    conversion_request["adapter"] = json!("regen-conversion");
    for (fixture, mut request) in [
        (conversion("pass", true), conversion_request),
        (
            with_requirements(),
            json!({"adapter":"json-elements","file":"reqs.json","pattern":"/items/*","id":{"prefix":"req.","member":"/key"}}),
        ),
        (
            with_view(VIEW),
            json!({"adapter":"regen-requirements","view":"view/result.json","occurrence":"lock"}),
        ),
        (
            small(),
            json!({"adapter":"requirements-view","packet":"packet.json"}),
        ),
    ] {
        let d = tempfile::tempdir().unwrap();
        let root = critx_workflow::RepositoryRoot::open_absolute(d.path()).unwrap();
        request["format"] = json!("critx-wire.adapt-input/1");
        let manifest = fixture.manifest().to_string().into_bytes();
        let mut files: std::collections::BTreeMap<std::path::PathBuf, _> = fixture
            .files
            .into_iter()
            .map(|(key, bytes)| (key.into(), bytes))
            .collect();
        files.insert("packet.json".into(), manifest);
        files.insert("request.json".into(), request.to_string().into_bytes());
        for (k, b) in &files {
            let file = d.path().join(k);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, b).unwrap();
        }
        let result = critx_workflow::packet::adapt_file(&root, "request.json").unwrap();
        assert!(result.is_object());
        let mut pending = vec![d.path().to_path_buf()];
        let mut read = 0;
        while let Some(dir) = pending.pop() {
            for e in std::fs::read_dir(dir).unwrap() {
                let path = e.unwrap().path();
                if path.is_dir() {
                    pending.push(path);
                } else {
                    let rel = path.strip_prefix(d.path()).unwrap();
                    assert_eq!(std::fs::read(&path).unwrap(), files[rel]);
                    read += 1;
                }
            }
        }
        assert_eq!(read, files.len());
    }
}
