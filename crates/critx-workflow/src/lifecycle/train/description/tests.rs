use crate::release_description::Refusal;
use crate::release_description::{RELEASE_FORMATS, ReleaseDescription};
use critx_wire::{Key, RecordRef, sha256_hex};
use serde_json::{Value, json};
use std::collections::BTreeSet;

type Result<T, E = Box<dyn std::error::Error>> = std::result::Result<T, E>;
const ATLAS: &[u8] = include_bytes!("../../../../tests/fixtures/release-description/atlas.json");
const SUITE: &[u8] = include_bytes!("../../../../tests/fixtures/release-description/suite.json");
const REPAIRS: &str = include_str!("../../../../tests/fixtures/release-description/repairs.tsv");
type Codes = BTreeSet<&'static str>;

#[test]
fn fixtures_freeze_independently_of_member_order() -> Result<()> {
    for (bytes, digest) in [
        (
            ATLAS,
            "51b273346f978f8ebc5bbac62fa189d42f4d22d6994d5a93034ab2cc2e0926e9",
        ),
        (
            SUITE,
            "523eeb3f4bf0c555234a5591a15b32793eef7ab958bb835d83b9927e86b73d26",
        ),
    ] {
        let first = ReleaseDescription::read(bytes)?;
        let mut reordered: Value = serde_json::from_slice(bytes)?;
        reverse_lists(&mut reordered);
        let second = ReleaseDescription::read(&serde_json::to_vec_pretty(&reordered)?)?;
        let sorted = ReleaseDescription::read(first.canonical())?;
        assert_eq!(first.digest().as_str(), digest);
        assert_eq!(sorted.digest(), second.digest());
        assert_eq!(first.canonical(), second.canonical());
        assert_eq!(first.canonical(), sorted.canonical());
        assert_eq!(first.needs(), sorted.needs());
    }
    let mut r: Value = serde_json::from_slice(ATLAS)?;
    append(&mut r, "/steps/13/needs", json!("build"))?;
    append(&mut r, "/steps/13/inputs", json!("guide"))?;
    append(&mut r, "/validation/clean-install/needs", json!("release"))?;
    let digest = read(&r)?;
    reverse_lists(&mut r);
    assert_eq!(digest.digest(), read(&r)?.digest());
    Ok(())
}

fn reverse_lists(v: &mut Value) {
    match v {
        Value::Array(a) => {
            a.reverse();
            a.iter_mut().for_each(reverse_lists);
        }
        Value::Object(o) => o.values_mut().for_each(reverse_lists),
        _ => {}
    }
}
fn place(v: &mut Value, path: &str, value: Value) -> Result<()> {
    *v.pointer_mut(path).ok_or("test member")? = value;
    Ok(())
}
fn append(v: &mut Value, path: &str, value: Value) -> Result<()> {
    v.pointer_mut(path)
        .and_then(Value::as_array_mut)
        .ok_or("test array")?
        .push(value);
    Ok(())
}
fn read(v: &Value) -> Result<ReleaseDescription> {
    Ok(ReleaseDescription::read(&serde_json::to_vec(v)?)?)
}
fn repair(e: &Refusal, code: &str, pointer: &str) -> &'static str {
    assert_eq!((e.code, e.pointer.as_str()), (code, pointer), "{e}");
    let expected = format!("{code}\t{}", e.next);
    assert!(REPAIRS.lines().any(|line| line == expected), "{e}");
    e.code
}
fn refused(v: &Value, code: &str, pointer: &str) -> Result<Refusal> {
    let e = ReleaseDescription::read(&serde_json::to_vec(v)?)
        .err()
        .ok_or("accepted invalid description")?;
    repair(&e, code, pointer);
    Ok(e)
}

#[test]
fn only_the_ordered_transfer_pair_can_share_a_destination() -> Result<()> {
    let mut r: Value = serde_json::from_slice(ATLAS)?;
    place(&mut r, "/steps/7/kind", json!("transfer.create"))?;
    let close = json!({"id":"cleanup","kind":"transfer.delete","needs":["release"],"inputs":[],
        "outputs":[],"params":{"source":"atlas"},"authority":"publisher","destination":"release"});
    append(&mut r, "/steps", close.clone())?;
    let admitted = read(&r)?;
    reverse_lists(&mut r);
    assert_eq!(read(&r)?.digest(), admitted.digest());
    reverse_lists(&mut r);
    let mut third = close;
    place(&mut third, "/id", json!("extra"))?;
    append(&mut r, "/steps", third)?;
    refused(&r, "coordinate_writer", "/steps/17/destination")?;
    r.pointer_mut("/steps")
        .and_then(Value::as_array_mut)
        .ok_or("steps")?
        .pop();
    let destination = r.pointer("/destinations/release").ok_or("release")?.clone();
    r.pointer_mut("/destinations")
        .and_then(Value::as_object_mut)
        .ok_or("destinations")?
        .insert("alias".into(), destination);
    r.pointer_mut("/authorities")
        .and_then(Value::as_object_mut)
        .ok_or("authorities")?
        .insert("other".into(), json!({"role":"release-owner"}));
    for (field, value) in [
        ("destination", json!("alias")),
        ("authority", json!("other")),
        ("kind", json!("transfer.create")),
        ("needs", json!([])),
    ] {
        let mut bad = r.clone();
        place(&mut bad, &format!("/steps/16/{field}"), value)?;
        refused(&bad, "coordinate_writer", "/steps/16/destination")?;
    }
    Ok(())
}

#[test]
fn dispatch_and_observation_after_the_tag() -> Result<()> {
    let mut record: Value = serde_json::from_slice(ATLAS)?;
    let dest = record
        .pointer_mut("/destinations")
        .and_then(Value::as_object_mut)
        .ok_or("destinations")?;
    dest.insert(
        "publish-run".into(),
        json!({"target":"jobs","coordinate":"atlas/tagged","audience":"public"}),
    );
    append(
        &mut record,
        "/steps",
        json!({"id":"publish","kind":"ci.dispatch","needs":["tag"],"inputs":[],"outputs":[],"params":{"source":"atlas"},"destination":"publish-run","authority":"publisher"}),
    )?;
    append(
        &mut record,
        "/steps",
        json!({"id":"published-jobs","kind":"ci.observe","needs":["publish"],"inputs":[],"outputs":[],"params":{"source":"atlas"}}),
    )?;
    append(&mut record, "/batches/packages/steps", json!("publish"))?;
    let r = read(&record)?;
    assert_eq!(
        r.digest().as_str(),
        "90b22ad1b01a5969f437620f17986ffad71fd736bd19b695efdbd78c2e29f155"
    );
    assert!(r.needs().get("publish").is_some_and(|p| p.contains("tag")));
    assert!(r.derived().iter().any(|e| e.step == "open-guide"
        && e.predecessor == "deploy"
        && e.scope == "guide"
        && e.required_kind == "worker.deploy"));
    assert!(!r.derived().iter().any(|e| e.step == "tag"));
    // Of the push and the later dispatch, only the push can precede jobs.
    place(&mut record, "/steps/5/needs", json!([]))?;
    assert!(
        read(&record)?
            .derived()
            .iter()
            .any(|e| e.step == "jobs" && e.predecessor == "push")
    );
    place(&mut record, "/steps/5/needs", json!(["push"]))?;
    place(&mut record, "/steps/6/needs", json!([]))?;
    let e = refused(&record, "required_predecessor", "/steps/6/needs")?;
    assert!(!e.detail.contains("published-jobs"));
    for word in ["tag", "jobs", "ci.observe"] {
        assert!(e.detail.contains(word));
    }
    Ok(())
}

#[test]
fn observe_an_existing_commit_or_order_a_new_repository_before_push() -> Result<()> {
    let mut r: Value = serde_json::from_slice(ATLAS)?;
    place(&mut r, "/steps/5/needs", json!([]))?;
    let push = r
        .pointer_mut("/steps")
        .and_then(Value::as_array_mut)
        .ok_or("steps")?
        .remove(4);
    r.pointer_mut("/batches")
        .and_then(Value::as_object_mut)
        .ok_or("batches")?
        .remove("source");
    let existing = read(&r)?;
    assert!(existing.needs().get("jobs").is_some_and(BTreeSet::is_empty));
    append(&mut r, "/steps", push)?;
    let create = json!({"id":"create","kind":"repo.create","needs":[],"inputs":[],"outputs":[],
        "params":{"source":"atlas"},"authority":"publisher","destination":"new"});
    let dest = r
        .pointer_mut("/destinations")
        .and_then(Value::as_object_mut)
        .ok_or("destinations")?;
    dest.insert(
        "new".into(),
        json!({"target":"git","coordinate":"repo","audience":"public"}),
    );
    append(&mut r, "/steps", create)?;
    assert!(read(&r)?.derived().iter().any(|e| e.step == "push"
        && e.predecessor == "create"
        && e.required_kind == "repo.create"
        && e.scope == "atlas"));
    place(&mut r, "/steps/13/kind", json!("visibility.set"))?;
    let visibility = read(&r)?;
    assert!(
        visibility
            .derived()
            .iter()
            .any(|e| e.step == "open-guide" && e.predecessor == "create")
    );
    // The existing image needs no image push. Likewise a site needs no redeployment.
    place(&mut r, "/steps/13/kind", json!("access.set"))?;
    place(&mut r, "/steps/12/kind", json!("access.set"))?;
    assert!(
        read(&r)?
            .needs()
            .get("open-guide")
            .is_some_and(BTreeSet::is_empty)
    );
    // A dispatch and push with no authored order relative to jobs are ambiguous.
    place(&mut r, "/steps/6/kind", json!("ci.dispatch"))?;
    let err = refused(&r, "required_predecessor", "/steps/4/needs")?;
    assert!(err.detail.contains("push") && err.detail.contains("release"));
    Ok(())
}

#[test]
fn missing_reversed_and_cross_scope_predecessors() -> Result<()> {
    let mut r: Value = serde_json::from_slice(ATLAS)?;
    place(&mut r, "/steps/15/params/unit", json!("guide"))?;
    let e = refused(&r, "required_predecessor", "/steps/12/needs")?;
    assert!(e.detail.contains("lock.resolve") && e.detail.contains("atlas-cli"));
    place(&mut r, "/steps/15/params/unit", json!("atlas-cli"))?;
    place(&mut r, "/steps/13/needs", json!(["open-guide"]))?;
    let e = refused(&r, "required_predecessor", "/steps/14/needs")?;
    for word in [
        "open-guide",
        "deploy",
        "worker.deploy",
        "comes after",
        "Add one before open-guide",
    ] {
        assert!(e.detail.contains(word));
    }
    place(&mut r, "/steps/13/needs", json!([]))?;
    place(&mut r, "/steps/6/needs", json!([]))?;
    place(&mut r, "/steps/5/needs", json!(["tag"]))?;
    let e = refused(&r, "required_predecessor", "/steps/6/needs")?;
    assert_eq!(
        e.detail,
        "tag (git.tag) requires ci.observe in atlas before it. The only match, jobs, comes after tag. Add one before tag."
    );
    Ok(())
}

#[test]
fn visibility_selects_one_source_or_one_unit() -> Result<()> {
    let mut r: Value = serde_json::from_slice(ATLAS)?;
    place(&mut r, "/steps/14/kind", json!("visibility.set"))?;
    place(
        &mut r,
        "/steps/14/params",
        json!({"source":"atlas","unit":"guide"}),
    )?;
    refused(&r, "params_selector", "/steps/14/params")?;
    place(&mut r, "/steps/14/params", json!({"source":"atlas"}))?;
    assert!(
        read(&r)?
            .needs()
            .get("open-guide")
            .is_some_and(|p| p.contains("scan"))
    );
    place(&mut r, "/steps/14/params", json!({"unit":"guide"}))?;
    place(&mut r, "/steps/13/kind", json!("image.push"))?;
    assert!(
        read(&r)?
            .needs()
            .get("open-guide")
            .is_some_and(|p| p.contains("deploy"))
    );
    Ok(())
}

fn train_binding_uses_the_declared_version_and_key(codes: &mut Codes) -> Result<()> {
    let mut r = RecordRef {
        key: Key::parse("selected/train.json")?,
        byte_len: 0,
        sha256: sha256_hex(b""),
        format: "critx.release-train/1".into(),
    };
    let one = ReleaseDescription::read(ATLAS)?;
    one.check_train(None)?;
    codes.insert(repair(
        &one.check_train(Some(&r)).err().ok_or("unfixed train")?,
        "unexpected_train",
        "",
    ));
    let six = ReleaseDescription::read(SUITE)?;
    codes.insert(repair(
        &six.check_train(None).err().ok_or("missing train")?,
        "missing_train",
        "/train",
    ));
    six.check_train(Some(&r))?;
    r.format = "critx.release-train/2".into();
    let refusal = six.check_train(Some(&r)).err().ok_or("wrong reader")?;
    codes.insert(repair(&refusal, "train_version", "/train/format"));
    let mut intent = six.intent().clone();
    *intent.pointer_mut("/train/format").ok_or("train format")? = json!(r.format);
    let mixed = ReleaseDescription::read(&serde_json::to_vec(&intent)?)?;
    mixed.check_train(Some(&r))?;
    r.key = Key::parse("other.json")?;
    codes.insert(repair(
        &mixed.check_train(Some(&r)).err().ok_or("wrong key")?,
        "train_key",
        "/train/key",
    ));
    Ok(())
}

fn duplicate_json_member_is_not_last_wins(codes: &mut Codes) -> Result<()> {
    let e = ReleaseDescription::read(br#"{"id":"one","id":"two"}"#)
        .err()
        .ok_or("duplicate member")?;
    codes.insert(repair(&e, "duplicate_member", "/id"));
    let syntax = ReleaseDescription::read(b"{\n  \"id\": \"atlas\"\n  \"bad\": false\n}")
        .err()
        .ok_or("missing comma")?;
    codes.insert(repair(&syntax, "json", ""));
    assert!(syntax.detail.contains("line 3, byte column 3"), "{syntax}");
    Ok(())
}

#[test]
fn registered_readers_match_foundation_ownership() {
    for &(id, owner, _) in RELEASE_FORMATS {
        if owner == "critx-workflow" {
            assert!(
                critx_protocol::REFERENCE_FORMATS.contains(&(id, owner)),
                "{id}"
            );
        } else {
            assert!(
                critx_protocol::formats().any(|f| f.id == id && f.owner == owner),
                "{id}"
            );
        }
    }
}

// Each edit changes one author choice in the known-good single-product description.
fn refusals_locate_the_member_and_offer_a_repair(codes: &mut Codes) -> Result<()> {
    type Case<'a> = (&'a str, &'a str, Option<Value>, &'a str, &'a str);
    let atlas: Value = serde_json::from_slice(ATLAS)?;
    let rows: Vec<Case<'_>> = serde_json::from_slice(include_bytes!(
        "../../../../tests/fixtures/release-description/refusals.json"
    ))?;
    for (parent, field, value, code, pointer) in rows {
        let mut record = atlas.clone();
        let object = record
            .pointer_mut(parent)
            .and_then(Value::as_object_mut)
            .ok_or("test parent")?;
        if let Some(v) = value {
            object.insert(field.into(), v);
        } else {
            object.remove(field);
        }
        codes.insert(refused(&record, code, pointer)?.code);
    }
    Ok(())
}

fn byte_name_string_and_collection_limits(codes: &mut Codes) -> Result<()> {
    let mut bytes = ATLAS.to_vec();
    bytes.resize(1 << 20, b' ');
    ReleaseDescription::read(&bytes)?;
    bytes.push(b' ');
    codes.insert(repair(
        &ReleaseDescription::read(&bytes)
            .err()
            .ok_or("overlong file")?,
        "description_bytes",
        "",
    ));
    let mut r: Value = serde_json::from_slice(ATLAS)?;
    for (field, limit, code) in [
        ("/id", 128, "name_bytes"),
        ("/units/guide/path", 1024, "string_bytes"),
    ] {
        place(&mut r, field, json!("a".repeat(limit)))?;
        read(&r)?;
        place(&mut r, field, json!("a".repeat(limit + 1)))?;
        codes.insert(refused(&r, code, field)?.code);
        place(&mut r, field, json!("atlas"))?;
    }
    read_at_collection_limits(&r)?;
    for (field, code) in [
        ("steps", "steps_limit"),
        ("checks", "checks_limit"),
        ("batches", "batches_limit"),
        ("destinations", "destinations_limit"),
        ("units", "units_limit"),
    ] {
        let mut v = r.clone();
        let rows = if field == "steps" {
            Value::Array(vec![Value::Null; 4097])
        } else {
            Value::Object((0..4097).map(|i| (i.to_string(), Value::Null)).collect())
        };
        let path = format!("/{field}");
        place(&mut v, &path, rows)?;
        codes.insert(refused(&v, code, &path)?.code);
    }
    Ok(())
}

fn read_at_collection_limits(r: &Value) -> Result<()> {
    // Two records fit within the independent file-size limit.
    let mut writes = r.clone();
    let mut checks = r.clone();
    let mut steps = Vec::new();
    let mut destinations = serde_json::Map::new();
    let mut batches = serde_json::Map::new();
    let mut units = serde_json::Map::new();
    let mut obligations = serde_json::Map::new();
    for i in 0..4096 {
        let id = i.to_string();
        steps.push(
            json!({"id":id,"kind":"worker.deploy","params":{"unit":"guide"},
            "inputs":[],"outputs":[],"needs":[],"authority":"publisher","destination":id}),
        );
        destinations.insert(
            id.clone(),
            json!({"target":"w","coordinate":id,"audience":"p"}),
        );
        batches.insert(id.clone(), json!({"steps":[id]}));
        units.insert(
            id.clone(),
            json!({"repo":"atlas","kind":"artifact","path":id,"uses":["tested"]}),
        );
        obligations.insert(
            id.clone(),
            json!({"suite":"s","target":"t","features":[],
            "units":[id],"predicate":"pass","freshness":"inputs"}),
        );
    }
    place(&mut writes, "/steps", steps.into())?;
    place(&mut writes, "/batches", batches.into())?;
    place(&mut writes, "/destinations", destinations.into())?;
    place(&mut writes, "/validation", json!({}))?;
    read(&writes)?;
    place(&mut checks, "/steps", json!([]))?;
    place(&mut checks, "/batches", json!({}))?;
    place(&mut checks, "/validation", json!({}))?;
    place(&mut checks, "/units", units.into())?;
    place(&mut checks, "/checks", obligations.into())?;
    read(&checks)?;
    Ok(())
}

#[test]
fn pages_match_fixture_and_emitted_repairs() -> Result<()> {
    let pages =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/content/en/pages");
    let reference = std::fs::read_to_string(pages.join("reference.md"))?;
    let (_, block) = reference.split_once("```json\n").ok_or("Atlas example")?;
    let (example, _) = block.split_once("\n```").ok_or("end of Atlas example")?;
    assert_eq!(
        serde_json::from_str::<Value>(example)?,
        serde_json::from_slice::<Value>(ATLAS)?
    );

    let limits = std::fs::read_to_string(pages.join("release-description-limits.md"))?;
    let (_, table) = limits
        .split_once("| Refusal | What to change |\n| --- | --- |\n")
        .ok_or("refusals table")?;
    let rows = table
        .lines()
        .take_while(|line| line.starts_with('|'))
        .map(|line| {
            line.strip_prefix("| `")?
                .strip_suffix(" |")?
                .split_once("` | ")
        })
        .collect::<Option<Vec<_>>>()
        .ok_or("refusal row")?;
    let repairs = REPAIRS
        .lines()
        .skip(1)
        .map(|row| row.split_once('\t'))
        .collect::<Option<Vec<_>>>()
        .ok_or("repair row")?;
    assert_eq!(rows, repairs);

    let mut codes = Codes::new();
    refusals_locate_the_member_and_offer_a_repair(&mut codes)?;
    train_binding_uses_the_declared_version_and_key(&mut codes)?;
    duplicate_json_member_is_not_last_wins(&mut codes)?;
    byte_name_string_and_collection_limits(&mut codes)?;
    // Valid author JSON cannot induce a serializer failure. Exercise its production repair.
    codes.insert(repair(&super::canonical_refusal(), "canonical", ""));
    assert_eq!(
        rows.iter().map(|(code, _)| *code).collect::<BTreeSet<_>>(),
        codes
    );
    Ok(())
}

#[test]
fn logical_keys_and_names_exclude_options_and_urls() -> Result<()> {
    let mut r: Value = serde_json::from_slice(ATLAS)?;
    for value in [
        "bad name",
        "tab\t",
        "--force",
        "what?",
        "k=v",
        "x#y",
        "a%b",
        "a@b",
        "https:/host",
        "a\\b",
    ] {
        for (path, code) in [
            ("/id", "logical_name"),
            ("/destinations/main/coordinate", "logical_key"),
        ] {
            place(&mut r, path, json!(value))?;
            refused(&r, code, path)?;
            place(&mut r, path, json!("atlas"))?;
        }
    }
    Ok(())
}
