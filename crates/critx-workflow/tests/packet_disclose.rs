//! Public projections omit internal bytes, digests, annotations and openings.
mod packet_support;
use critx_wire::{
    Digest, canonical_value_bytes,
    packet::{Binder, Disclosure, element_digests},
};
use critx_workflow::packet::disclose::*;
use packet_support::*;
use serde_json::{Value, json};
const ENTRY: &str = "packet.json";
fn hex(b: &[u8]) -> String {
    critx_wire::sha256_hex(b).to_string()
}
fn read_packet(bytes: &[u8]) -> critx_wire::W<critx_wire::packet::Packet> {
    critx_wire::read_packet(bytes, None, &Default::default())
}
fn run(f: &Fixture, p: &DiscloseParameters) -> Result<PublicPacket, critx_wire::Refusal> {
    let mut n = 0u8;
    f.with_set(|r, s| {
        disclose(r, s, p, &mut || {
            n = n.wrapping_add(1);
            [n; 32]
        })
    })
}
fn disclosed(f: &Fixture) -> PublicPacket {
    run(f, &Default::default()).unwrap()
}
const LOG: &[u8] = b"restricted build log: host alpha-17\n";
const NOTES: &[u8] = b"Reviewer notes by Jane Example, 12 Sample Road\n";

fn case() -> Value {
    json!({
        "title": "Kernel case",
        "author": {"name": "Jane Example", "mail": "jane@example.invalid"},
        "budget": {"amount": "4242-internal-figure"},
        "nodes": [{"id": "G-1", "statement": "The kernel admits."}],
    })
}

/// A private packet with one restricted file, one internal file and one
/// public JSON file with an internal and a restricted region.
fn private() -> Fixture {
    let mut fixture = small();
    fixture
        .file(
            "log",
            "record",
            "build-log",
            "logs/build.log",
            LOG,
            Value::Null,
        )
        .file(
            "notes",
            "record",
            "review-notes",
            "notes.txt",
            NOTES,
            Value::Null,
        )
        .json_file("case", "case", "argument", "case.json", &case(), declared())
        .relation("r-log", "kernel", "kernel", "depends_on", "log")
        .relation("r-case", "case", "case", "supported_by", "run");
    fixture.occurrence("log")["disclosure"] = json!("restricted");
    fixture.occurrence("notes")["disclosure"] = json!("internal");
    fixture.occurrence("case")["regions"] = json!([
        {"pointer": "/author", "class": "internal"},
        {"pointer": "/budget/amount", "class": "restricted"},
    ]);
    fixture
}

fn file<'a>(packet: &'a PublicPacket, key: &str) -> &'a [u8] {
    &packet
        .files
        .iter()
        .find(|file| file.key == key)
        .unwrap_or_else(|| panic!("no public file {key}"))
        .bytes
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

#[test]
fn disclose_writes_no_withheld_bytes() {
    let fixture = private();
    let packet = disclosed(&fixture);
    // The files: the manifest, the disclosure record, the four public files
    // copied byte for byte, and the projection of the case.
    let keys: Vec<&str> = packet.files.iter().map(|file| file.key.as_str()).collect();
    assert_eq!(
        keys,
        [
            "packet.json",
            "disclosure.json",
            "spec.md",
            "src/kernel.rs",
            "runs/kernel.txt",
            "logo.bin",
            "case.json.public.json"
        ]
    );
    for key in ["spec.md", "src/kernel.rs", "runs/kernel.txt", "logo.bin"] {
        assert_eq!(file(&packet, key), fixture.files[key].as_slice(), "{key}");
    }
    // No file of a withheld occurrence, and no byte of what was withheld.
    let secrets: [&[u8]; 6] = [
        LOG,
        b"alpha-17",
        NOTES,
        b"Jane Example",
        b"jane@example.invalid",
        b"4242-internal-figure",
    ];
    for public in &packet.files {
        assert!(!["logs/build.log", "notes.txt", "case.json"].contains(&public.key.as_str()));
        for secret in secrets {
            assert!(
                !contains(&public.bytes, secret),
                "{} holds {:?}",
                public.key,
                String::from_utf8_lossy(secret)
            );
        }
    }
    // The openings record is returned apart from the packet and is not one of its files.
    assert!(matches!(
        critx_wire::read_binder(
            critx_wire::packet::OPENINGS_FORMAT,
            &packet.openings,
            None,
            &Default::default()
        ),
        Ok(Binder::Openings(_))
    ));
    assert!(
        packet
            .files
            .iter()
            .all(|public| public.bytes != packet.openings)
    );
    assert!(
        packet
            .files
            .iter()
            .all(|public| !contains(&public.bytes, b"critx-wire.openings/1"))
    );

    // Outside the withheld regions the projection is the original.
    let projected: Value = serde_json::from_slice(file(&packet, "case.json.public.json")).unwrap();
    assert_eq!(projected["title"], "Kernel case");
    assert_eq!(projected["nodes"], case()["nodes"]);
    let author = &projected["author"]["critx-wire.withheld"];
    assert_eq!(author["class"], "internal");
    let content = canonical_value_bytes(&case()["author"]).unwrap();
    // The case is the third occurrence that draws a salt: after the notes.
    assert_eq!(
        author["commitment"],
        commitment(&[2; 32], &Digest::from_bytes(&content)).to_string()
    );
    assert_eq!(
        projected["budget"]["amount"]["critx-wire.withheld"]["class"],
        "restricted"
    );
    assert_eq!(projected["author"].as_object().unwrap().len(), 1);
}
#[test]
fn disclose_public_manifest_has_no_internal_digest() {
    let fixture = private();
    let packet = disclosed(&fixture);
    let manifest = read_packet(file(&packet, ENTRY)).unwrap();
    assert!(manifest.is_public());
    let notes = manifest.occurrence("notes").unwrap();
    // An internal occurrence keeps its identifier, kind, role and path, with
    // a commitment and neither digest nor length.
    assert_eq!((notes.bytes, notes.sha256.clone()), (None, None));
    assert_eq!(
        (
            notes.kind.as_str(),
            notes.role.as_str(),
            notes.path.as_str()
        ),
        ("record", "review-notes", "notes.txt")
    );
    let withheld = notes.withheld.as_ref().unwrap();
    assert_eq!(withheld.class, Disclosure::Internal);
    // The notes draw the first salt.
    assert_eq!(
        withheld.commitment.as_ref().unwrap(),
        &commitment(&[1; 32], &Digest::from_bytes(NOTES))
    );
    // No public byte states the digest of the internal file.
    for public in &packet.files {
        assert!(
            !contains(&public.bytes, hex(NOTES).as_bytes()),
            "{}",
            public.key
        );
        assert!(
            !contains(&public.bytes, hex(NOTES).to_uppercase().as_bytes()),
            "{}",
            public.key
        );
    }
    // A restricted occurrence keeps its declared length and digest.
    let log = manifest.occurrence("log").unwrap();
    assert_eq!(
        (log.bytes, log.sha256.as_ref().map(ToString::to_string)),
        (Some(LOG.len() as u64), Some(sha(LOG)))
    );
    assert_eq!(log.withheld.as_ref().unwrap().class, Disclosure::Restricted);
    assert!(log.withheld.as_ref().unwrap().commitment.is_none());
    // A public occurrence is as it was.
    let private_manifest = read_packet(&serde_json::to_vec(&fixture.manifest()).unwrap()).unwrap();
    for id in ["spec", "kernel", "run", "logo"] {
        assert_eq!(manifest.occurrence(id), private_manifest.occurrence(id));
    }
    // The original of the projected case stays in the table beside its
    // projection, withheld as internal because a region is internal, and
    // every relation row stays as it is.
    let original = manifest.occurrence("case").unwrap();
    assert_eq!(
        original.withheld.as_ref().unwrap().class,
        Disclosure::Internal
    );
    assert!(original.sha256.is_none() && original.bytes.is_none());
    let projection = manifest.occurrence("case.public").unwrap();
    assert_eq!(
        (projection.kind.as_str(), projection.path.as_str()),
        ("report", "case.json.public.json")
    );
    assert_eq!(
        projection.sha256.as_ref().unwrap().to_string(),
        sha(file(&packet, "case.json.public.json"))
    );
    assert_eq!(
        &manifest.relations[..private_manifest.relations.len()],
        private_manifest.relations.as_slice()
    );
    let row = manifest.relations.last().unwrap();
    assert_eq!(
        (
            row.id.as_str(),
            row.carrier.as_str(),
            row.source.as_str(),
            row.relation.as_str(),
            row.target.as_str()
        ),
        (
            "case.public.projects",
            "case.public",
            "case.public",
            "projects",
            "case"
        )
    );
    assert_eq!(manifest.roots, private_manifest.roots);
    assert_eq!(manifest.id, private_manifest.id);
}

#[test]
fn refuses_unverified_and_publicly_leaked_digests() {
    let mut f = private();
    f.files.remove("notes.txt");
    assert!(run(&f, &Default::default()).is_err());
    let mut f = private();
    f.file(
        "leak",
        "record",
        "public",
        "leak.txt",
        hex(NOTES).to_uppercase().as_bytes(),
        Value::Null,
    );
    assert!(
        run(&f, &Default::default())
            .unwrap_err()
            .pointer
            .contains("internal_digest")
    );
}
#[test]
fn refuses_roots_overlapping_regions_and_existing_destination() {
    let mut f = private();
    f.root("notes");
    assert!(
        run(&f, &Default::default())
            .unwrap_err()
            .pointer
            .contains("internal_root")
    );
    let mut f = private();
    f.occurrence("case")["regions"] = json!([{"pointer":"/author","class":"internal"},{"pointer":"/author/name","class":"restricted"}]);
    assert!(run(&f, &Default::default()).is_err());
    assert!(
        run(
            &private(),
            &DiscloseParameters {
                output_exists: true,
                ..Default::default()
            }
        )
        .unwrap_err()
        .pointer
        .contains("output_exists")
    );
}

fn binder(format: &str, b: &[u8]) -> critx_wire::W<Binder> {
    critx_wire::read_binder(format, b, None, &Default::default())
}
fn refusal(f: &Fixture) -> String {
    run(f, &Default::default()).unwrap_err().pointer
}
#[test]
fn disclose_lists_every_omission() {
    let fixture = private();
    let packet = disclosed(&fixture);
    let Ok(Binder::Disclosure(disclosure)) = binder(
        critx_wire::packet::DISCLOSURE_FORMAT,
        file(&packet, "disclosure.json"),
    ) else {
        panic!("the disclosure record is a binder record");
    };
    // The private manifest is bound by a commitment the openings open.
    let private_manifest = &serde_json::to_vec(&fixture.manifest()).unwrap();
    let Ok(Binder::Openings(openings)) =
        binder(critx_wire::packet::OPENINGS_FORMAT, &packet.openings)
    else {
        panic!("the openings record is a binder record");
    };
    assert_eq!(openings.original.sha256.to_string(), sha(private_manifest));
    assert_eq!(openings.original.bytes, private_manifest.len() as u64);
    assert_eq!(
        disclosure.original,
        commitment(&openings.original.salt, &openings.original.sha256)
    );
    assert_eq!(openings.original.salt[0], 5);
    for public in &packet.files {
        assert!(!contains(&public.bytes, hex(private_manifest).as_bytes()));
    }
    let listed: Vec<(&str, Option<&str>, &str)> = disclosure
        .omissions
        .iter()
        .map(|omission| {
            (
                omission.occurrence.as_str(),
                omission.pointer.as_deref(),
                omission.class.as_str(),
            )
        })
        .collect();
    // Every withheld occurrence and region has exactly one entry.
    assert_eq!(
        listed,
        [
            ("log", None, "restricted"),
            ("notes", None, "internal"),
            ("case", Some("/author"), "internal"),
            ("case", Some("/budget/amount"), "restricted"),
            ("case", None, "internal"),
        ]
    );
    let by = |occurrence: &str, pointer: Option<&str>| {
        disclosure
            .omissions
            .iter()
            .find(|omission| {
                omission.occurrence == occurrence && omission.pointer.as_deref() == pointer
            })
            .unwrap()
    };
    let log = by("log", None);
    assert_eq!(
        (log.bytes, log.sha256.as_ref().map(ToString::to_string)),
        (Some(LOG.len() as u64), Some(sha(LOG)))
    );
    assert!(log.commitment.is_none());
    let notes = by("notes", None);
    assert!(notes.bytes.is_none() && notes.sha256.is_none() && notes.commitment.is_some());
    let author = by("case", Some("/author"));
    assert!(author.bytes.is_none() && author.sha256.is_none() && author.commitment.is_some());
    let amount = by("case", Some("/budget/amount"));
    let content = canonical_value_bytes(&json!("4242-internal-figure")).unwrap();
    assert_eq!(amount.sha256.as_ref().unwrap().to_string(), sha(&content));
    assert_eq!(amount.bytes, Some(content.len() as u64));
    assert!(amount.commitment.is_some());

    // The counts are the reader's check that nothing was dropped without a trace.
    let manifest = read_packet(file(&packet, ENTRY)).unwrap();
    let withheld = manifest
        .occurrences
        .iter()
        .filter(|entry| entry.withheld.is_some())
        .count();
    assert_eq!(
        withheld,
        disclosure
            .omissions
            .iter()
            .filter(|omission| omission.pointer.is_none())
            .count()
    );
    // The disclosure record is an occurrence of the public packet of kind `policy`.
    let entry = manifest.occurrence("disclosure").unwrap();
    assert_eq!(
        (entry.kind.as_str(), entry.path.as_str()),
        ("policy", "disclosure.json")
    );
    assert_eq!(
        entry.sha256.as_ref().unwrap().to_string(),
        sha(file(&packet, "disclosure.json"))
    );

    // The openings: one for every commitment, with the salt that was drawn.
    assert_eq!(
        openings.disclosure.sha256.to_string(),
        sha(file(&packet, "disclosure.json"))
    );
    let opened: Vec<(&str, Option<&str>, u8)> = openings
        .openings
        .iter()
        .map(|opening| {
            (
                opening.occurrence.as_str(),
                opening.pointer.as_deref(),
                opening.salt[0],
            )
        })
        .collect();
    assert_eq!(
        opened,
        [
            ("notes", None, 1),
            ("case", Some("/author"), 2),
            ("case", Some("/budget/amount"), 3),
            ("case", None, 4)
        ]
    );
    for opening in &openings.openings {
        let omission = by(&opening.occurrence, opening.pointer.as_deref());
        assert_eq!(
            omission.commitment.as_ref().unwrap(),
            &commitment(&opening.salt, &opening.sha256)
        );
    }
    assert_eq!(openings.openings[0].sha256.to_string(), sha(NOTES));
    assert_eq!(openings.openings[0].bytes, NOTES.len() as u64);
}
#[test]
fn disclose_refuses_a_relation_to_an_element_of_an_internal_original() {
    // The case has an internal region, so its original is withheld as
    // internal and keeps no element declarations. An element of it at a
    // public pointer, named by a relation row, would be an undeclared end
    // of that row in the public manifest.
    let mut fixture = private();
    let document = case();
    let (digests, frame) = element_digests(&document, &[("case-nodes", "/nodes")]).unwrap();
    fixture.occurrence("case")["elements"] =
        json!([{"id": "case-nodes", "pointer": "/nodes", "sha256": digests[0]}]);
    fixture.occurrence("case")["frame_sha256"] = json!(frame);
    // Unrelated, the element is simply not published.
    let packet = disclosed(&fixture);
    let manifest = read_packet(file(&packet, ENTRY)).unwrap();
    let original = manifest.occurrence("case").unwrap();
    assert!(original.elements.is_empty() && original.frame_sha256.is_none());
    for public in &packet.files {
        assert!(
            !contains(
                &public.bytes,
                digests[0]
                    .to_string()
                    .trim_start_matches("sha256:")
                    .as_bytes()
            ),
            "{}",
            public.key
        );
    }
    // Related, the projection is refused at the row.
    fixture.relation("r-node", "case", "case-nodes", "supported_by", "run");
    let index = fixture.relations.len() - 1;
    assert_eq!(
        refusal(&fixture),
        format!("/relations/{index}: internal_element_related")
    );
    // The same row to an element of a file withheld as restricted is kept.
    let mut restricted = fixture.clone();
    restricted.occurrence("case")["regions"] =
        json!([{"pointer": "/budget/amount", "class": "restricted"}]);
    let packet = disclosed(&restricted);
    let manifest = read_packet(file(&packet, ENTRY)).unwrap();
    assert_eq!(manifest.occurrence("case").unwrap().elements.len(), 1);
}
/// The bytes with every occurrence of `from` replaced by `to`, of the same
/// length.
fn replaced(bytes: &[u8], from: &str, to: &str) -> Vec<u8> {
    let (from, to) = (from.as_bytes(), to.as_bytes());
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index..].starts_with(from) {
            out.extend_from_slice(to);
            index += from.len();
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    out
}

#[test]
fn disclose_public_bytes_do_not_depend_on_internal_content() {
    // Two private packets that differ only inside the internal file and
    // inside the internal region of the public JSON file.
    let first = private();
    let mut second = private();
    let notes = b"Reviewer notes by Joan Example, 12 Sample Road\n";
    assert_eq!(notes.len(), NOTES.len());
    second.files.insert("notes.txt".into(), notes.to_vec());
    second.occurrence("notes")["sha256"] = json!(sha(notes));
    let mut document = case();
    document["author"]["name"] = json!("Joan Example");
    let bytes = canonical_value_bytes(&document).unwrap();
    second.files.insert("case.json".into(), bytes.clone());
    second.occurrence("case")["sha256"] = json!(sha(&bytes));
    second.occurrence("case")["bytes"] = json!(bytes.len());
    // Disclosed with one salt source, the public packets differ in their
    // commitments only. A file that holds commitments is named in the
    // manifest by its digest, so that digest is replaced with them.
    let normalized = |fixture: &Fixture| -> Vec<(String, Vec<u8>)> {
        let packet = disclosed(fixture);
        let Ok(Binder::Openings(openings)) =
            binder(critx_wire::packet::OPENINGS_FORMAT, &packet.openings)
        else {
            panic!("the openings record is a binder record");
        };
        let mut commitments: Vec<String> = openings
            .openings
            .iter()
            .map(|opening| commitment(&opening.salt, &opening.sha256).to_string())
            .collect();
        commitments
            .push(commitment(&openings.original.salt, &openings.original.sha256).to_string());
        let placeholder = format!("sha256:{}", "0".repeat(64));
        let without = |bytes: &[u8]| {
            commitments.iter().fold(bytes.to_vec(), |bytes, committed| {
                replaced(&bytes, committed, &placeholder)
            })
        };
        let mut digests = Vec::new();
        let mut files: Vec<(String, Vec<u8>)> = packet
            .files
            .iter()
            .map(|file| {
                let bytes = without(&file.bytes);
                if bytes != file.bytes {
                    digests.push((sha(&file.bytes), sha(&bytes)));
                }
                (file.key.clone(), bytes)
            })
            .collect();
        for (key, bytes) in &mut files {
            if key == ENTRY {
                for (before, after) in &digests {
                    *bytes = replaced(bytes, before, after);
                }
            }
        }
        files
    };
    let (one, other) = (normalized(&first), normalized(&second));
    assert_eq!(
        one.iter().map(|(key, _)| key.as_str()).collect::<Vec<_>>(),
        other
            .iter()
            .map(|(key, _)| key.as_str())
            .collect::<Vec<_>>()
    );
    for ((key, left), (_, right)) in one.iter().zip(&other) {
        assert!(left == right, "{key} depends on internal content");
    }
    // The packets themselves are not equal: their commitments differ.
    assert_ne!(disclosed(&first).files, disclosed(&second).files);
}
#[test]
fn disclose_carries_the_annotations_of_public_objects_only() {
    let fixture = private();
    let mut manifest = fixture.manifest();
    manifest["extensions"] = json!({"vendor": {"note": "packet note"}});
    for occurrence in manifest["occurrences"].as_array_mut().unwrap() {
        let id = occurrence["id"].as_str().unwrap().to_owned();
        occurrence["extensions"] =
            json!({"vendor": {"note": format!("internal remark on <{id}>")}});
    }
    for relation in manifest["relations"].as_array_mut().unwrap() {
        relation["extensions"] = json!({"vendor": {"note": "row note"}});
    }
    let mut f = fixture.clone();
    f.occurrences = manifest["occurrences"].as_array().unwrap().clone();
    f.relations = manifest["relations"].as_array().unwrap().clone();
    let packet = disclosed(&f);
    let public = read_packet(file(&packet, ENTRY)).unwrap();

    assert!(
        public
            .relations
            .iter()
            .filter(|row| row.id.starts_with("r-"))
            .all(|row| row.extensions.is_some())
    );
    for id in ["spec", "kernel", "run", "logo"] {
        assert!(public.occurrence(id).unwrap().extensions.is_some(), "{id}");
    }
    for id in ["log", "notes", "case"] {
        assert!(public.occurrence(id).unwrap().extensions.is_none(), "{id}");
        let remark = format!("internal remark on <{id}>");
        for public in &packet.files {
            assert!(
                !contains(&public.bytes, remark.as_bytes()),
                "{} holds the remark on {id}",
                public.key
            );
        }
    }
    assert!(contains(file(&packet, ENTRY), b"internal remark on <spec>"));
    // The disclosure record says which entries lost an annotation.
    let Binder::Disclosure(record) = binder(
        critx_wire::packet::DISCLOSURE_FORMAT,
        file(&packet, "disclosure.json"),
    )
    .unwrap() else {
        panic!("the disclosure record is a disclosure record");
    };
    let dropped: Vec<&str> = record
        .omissions
        .iter()
        .filter(|omission| omission.annotations)
        .map(|omission| omission.occurrence.as_str())
        .collect();
    assert_eq!(dropped, ["log", "notes", "case"]);
    assert!(
        record
            .omissions
            .iter()
            .all(|omission| !omission.annotations || omission.pointer.is_none())
    );
    let written: Value = serde_json::from_slice(file(&packet, "disclosure.json")).unwrap();
    for omission in written["omissions"].as_array().unwrap() {
        let whole = omission.get("pointer").is_none();
        assert_eq!(omission.get("annotations"), whole.then_some(&json!(true)));
    }
    // Without an annotation nothing is said, and the member is `true` or
    // absent and never on a region.
    let plain = disclosed(&fixture);
    let record: Value = serde_json::from_slice(file(&plain, "disclosure.json")).unwrap();
    assert!(
        record["omissions"]
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r.get("annotations").is_none())
    );
}
#[test]
fn disclose_refuses_a_public_table_that_exceeds_the_bounds() {
    // 255 occurrences leave no room for the disclosure record.
    let mut fixture = Fixture::new();
    for index in 0..255 {
        fixture.file(
            &format!("o{index}"),
            "record",
            "log",
            &format!("o{index}.log"),
            b"",
            Value::Null,
        );
    }
    fixture.root("o0");
    assert_eq!(
        run(&fixture, &Default::default()).unwrap_err().code,
        critx_wire::Code::Limit
    );
    fixture.occurrences.pop();
    assert!(run(&fixture, &Default::default()).is_ok());
}
#[test]
fn disclose_refuses_regions_that_meet() {
    let with = |regions: Value| {
        let mut fixture = private();
        fixture.occurrence("case")["regions"] = regions;
        refusal(&fixture)
    };
    // One pointer below another, above another, and at another.
    for regions in [
        json!([{"pointer": "/author", "class": "internal"}, {"pointer": "/author/name", "class": "internal"}]),
        json!([{"pointer": "/budget/amount", "class": "restricted"}, {"pointer": "/budget", "class": "internal"}]),
        json!([{"pointer": "/author", "class": "internal"}, {"pointer": "/author", "class": "restricted"}]),
        json!([{"pointer": "/nodes/0", "class": "restricted"}, {"pointer": "/title", "class": "restricted"}, {"pointer": "/nodes/0/id", "class": "internal"}]),
    ] {
        let record = with(regions);
        assert_eq!(record, "/occurrences/6/regions: regions_meet");
    }
    // A pointer that does not resolve.
    for pointer in [
        "/absent",
        "/nodes/7",
        "/nodes/00",
        "/author/name/first",
        "/title~2",
    ] {
        let record = with(json!([{"pointer": pointer, "class": "internal"}]));
        assert_eq!(
            record,
            "/occurrences/6/regions/0/pointer: region_unresolved"
        );
    }
    // Regions of a file that is not JSON.
    let mut text = private();
    text.occurrence("spec")["regions"] = json!([{"pointer": "/author", "class": "internal"}]);
    assert!(refusal(&text).contains("region_unresolved"));
    // Disjoint regions, with an escaped name and an array index, are projected.
    let mut escaped = private();
    let document = json!({"a/b": {"x~y": 1}, "list": [10, 20, 30]});
    let bytes = canonical_value_bytes(&document).unwrap();
    escaped.occurrence("case")["sha256"] = json!(sha(&bytes));
    escaped.occurrence("case")["bytes"] = json!(bytes.len());
    escaped.files.insert("case.json".into(), bytes);
    escaped.occurrence("case")["regions"] = json!([
        {"pointer": "/a~1b/x~0y", "class": "internal"},
        {"pointer": "/list/1", "class": "restricted"},
    ]);
    let packet = disclosed(&escaped);
    let projected: Value = serde_json::from_slice(file(&packet, "case.json.public.json")).unwrap();
    assert!(projected["a/b"]["x~y"]["critx-wire.withheld"].is_object());
    assert_eq!(projected["list"][0], 10);
    assert!(projected["list"][1]["critx-wire.withheld"].is_object());
    assert_eq!(projected["list"][2], 30);
}
#[test]
fn disclose_the_original_of_an_internal_region_is_internal() {
    // The case has an internal region: its original is withheld as an
    // internal occurrence is, by a salted commitment.
    let fixture = private();
    let packet = disclosed(&fixture);
    let manifest = read_packet(file(&packet, ENTRY)).unwrap();
    let case = manifest.occurrence("case").unwrap();
    let withheld = case.withheld.as_ref().unwrap();
    assert_eq!(withheld.class, Disclosure::Internal);
    assert!(withheld.commitment.is_some());
    assert!(case.sha256.is_none() && case.bytes.is_none() && case.frame_sha256.is_none());
    // No public byte holds the original's digest, in either spelling.
    let original = &fixture.files["case.json"];
    for public in &packet.files {
        assert!(
            !contains(&public.bytes, hex(original).as_bytes()),
            "{}",
            public.key
        );
    }
    // Its opening is in the openings record, after those of its regions.
    let Ok(Binder::Openings(openings)) =
        binder(critx_wire::packet::OPENINGS_FORMAT, &packet.openings)
    else {
        panic!("the openings record is a binder record");
    };
    let opening = openings
        .openings
        .iter()
        .find(|opening| opening.occurrence == "case" && opening.pointer.is_none())
        .unwrap();
    assert_eq!(opening.sha256.to_string(), sha(original));
    assert_eq!(
        withheld.commitment.as_ref(),
        Some(&commitment(&opening.salt, &opening.sha256))
    );
    assert!(case.regions.is_empty());
    // With restricted regions only, the original stays restricted, with
    // its digest.
    let mut restricted = private();
    restricted.occurrence("case")["regions"] =
        json!([{"pointer": "/budget/amount", "class": "restricted"}]);
    let packet = disclosed(&restricted);
    let manifest = read_packet(file(&packet, ENTRY)).unwrap();
    let case = manifest.occurrence("case").unwrap();
    assert_eq!(
        case.withheld.as_ref().unwrap().class,
        Disclosure::Restricted
    );
    assert_eq!(
        case.sha256.as_ref().map(ToString::to_string),
        Some(sha(&restricted.files["case.json"]))
    );
}

#[test]
fn disclose_refuses_conflicting_projection_names() {
    for (id, path) in [
        ("disclosure", "file"),
        ("other", "disclosure.json"),
        ("case.public", "file"),
    ] {
        let mut f = private();
        f.file(id, "report", "figure", path, b"x", Value::Null);
        assert!(refusal(&f).contains("name_conflict"));
    }
}
fn examination(
    f: &Fixture,
    packet: Option<(&PublicPacket, &[u8])>,
) -> critx_cert::ExamResult<critx_cert::Examination> {
    use critx_wire::{ArtifactSet, Bytes, Key, SealedArtifact};
    let mut files = f.files.clone();
    files.insert(ENTRY.into(), serde_json::to_vec(&f.manifest()).unwrap());
    let mut sel = critx_cert::Selection {
        packet_level: Some(critx_wire::packet::Level::Declared),
        ..Default::default()
    };
    if let Some((p, openings)) = packet {
        files = p
            .files
            .iter()
            .map(|file| (file.key.clone(), file.bytes.clone()))
            .collect();
        let manifest = serde_json::to_vec(&f.manifest()).unwrap();
        for path in ["logs/build.log", "notes.txt", "case.json", ENTRY] {
            let k = format!("private/{path}");
            let bytes = if path == ENTRY {
                &manifest
            } else {
                &f.files[path]
            };
            sel.withheld
                .insert(Key::parse(path)?, Bytes::of(Key::parse(&k)?, bytes));
            files.insert(k, bytes.clone());
        }
        files.insert("openings".into(), openings.to_vec());
        sel.openings = Some(critx_cert::reference(
            &Bytes::of(Key::parse("openings")?, openings),
            critx_wire::packet::OPENINGS_FORMAT,
        ));
    }
    sel.subjects.push(critx_cert::reference(
        &Bytes::of(Key::parse(ENTRY)?, &files[ENTRY]),
        critx_wire::packet::PACKET_FORMAT,
    ));
    let held: Vec<_> = files
        .iter()
        .map(|(k, b)| SealedArtifact { key: k, bytes: b })
        .collect();
    let mut views = critx_protocol::BindingViews::default();
    views.sets.insert(
        critx_protocol::ViewId::Delivery,
        ArtifactSet::new(&held, Default::default())?,
    );
    critx_cert::examine(
        critx_cert::Purpose::Analyze,
        &sel,
        views,
        &Default::default(),
    )
}
#[test]
fn disclose_openings_reproduce_the_private_outcomes() {
    for defective in [false, true] {
        let mut f = private();
        if defective {
            f.relation("r-ghost", "kernel", "kernel", "depends_on", "notes");
            f.roots.push("absent".into());
        }
        let p = disclosed(&f);
        let original = examination(&f, None).unwrap();
        let opened = examination(&f, Some((&p, &p.openings))).unwrap();
        // Openings establish byte identity. A public closure remains withheld until its
        // verified private manifest and private members are supplied to the closure reader.
        let public = read_packet(file(&p, ENTRY)).unwrap();
        let mut recovered = f.clone();
        recovered.files.clear();
        for occ in read_packet(&serde_json::to_vec(&f.manifest()).unwrap())
            .unwrap()
            .occurrences
        {
            let projected = public.occurrence(&occ.id).unwrap();
            let bytes = if projected.withheld.is_some() {
                &f.files[&occ.path]
            } else {
                file(&p, &occ.path)
            };
            recovered.files.insert(occ.path, bytes.to_vec());
        }
        let replay = examination(&recovered, None).unwrap();
        for row in original
            .obligations
            .iter()
            .filter(|r| r.criterion == "occurrence")
        {
            assert!(
                opened
                    .obligations
                    .iter()
                    .any(|r| r.criterion == row.criterion
                        && r.target == row.target
                        && r.outcome == row.outcome)
            );
        }
        for row in &original.obligations {
            assert!(
                replay
                    .obligations
                    .iter()
                    .any(|r| r.criterion == row.criterion
                        && r.target == row.target
                        && r.outcome == row.outcome),
                "{row:?}"
            );
        }
        if defective {
            assert!(!original.complete());
        }
    }
}
#[test]
fn opening_that_does_not_match_is_refused() {
    let f = private();
    let p = disclosed(&f);
    for (ptr, value, where_) in [
        ("/openings/0/salt", json!("00".repeat(32)), "/openings/0"),
        ("/openings/0/sha256", json!(sha(b"other")), "/openings/0"),
        ("/openings/1/salt", json!("00".repeat(32)), "/openings/1"),
        ("/openings/2/sha256", json!(sha(b"1")), "/openings/2"),
        ("/openings/0/occurrence", json!("log"), "/openings/0"),
        ("/openings/1/pointer", json!("/title"), "/openings/1"),
        ("/original/salt", json!("00".repeat(32)), "/original"),
        ("/original/sha256", json!(sha(b"other")), "/original"),
        ("/disclosure/sha256", json!(sha(b"other")), "/disclosure"),
    ] {
        let mut v: Value = serde_json::from_slice(&p.openings).unwrap();
        *v.pointer_mut(ptr).unwrap() = value;
        assert_eq!(
            examination(&f, Some((&p, &serde_json::to_vec(&v).unwrap())))
                .unwrap_err()
                .pointer,
            where_
        );
    }
    for path in ["notes.txt", "logs/build.log"] {
        let mut f = f.clone();
        f.files.insert(path.into(), b"other".to_vec());
        assert_eq!(
            examination(&f, Some((&p, &p.openings)))
                .unwrap_err()
                .pointer,
            "/packet_withheld"
        );
    }
}
#[test]
fn disclose_refuses_what_it_cannot_project() {
    let p = disclosed(&private());
    let held: Vec<_> = p
        .files
        .iter()
        .map(|f| critx_wire::SealedArtifact {
            key: &f.key,
            bytes: &f.bytes,
        })
        .collect();
    let set = critx_wire::ArtifactSet::new(&held, Default::default()).unwrap();
    let r = critx_cert::reference(
        &critx_wire::Bytes::of(critx_wire::Key::parse(ENTRY).unwrap(), file(&p, ENTRY)),
        critx_wire::packet::PACKET_FORMAT,
    );
    assert_eq!(
        disclose(&r, &set, &Default::default(), &mut || [0; 32])
            .unwrap_err()
            .pointer,
        "/occurrences: already_public"
    );
    let mut changed = private();
    changed.files.insert("spec.md".into(), b"changed".to_vec());
    assert_eq!(refusal(&changed), "/occurrences/0: file_unverified");
    let mut taken = private();
    taken.file(
        "disclosure",
        "report",
        "figure",
        "figure.bin",
        b"x",
        Value::Null,
    );
    let projected = run(
        &taken,
        &DiscloseParameters {
            record_id: "public-disclosure".into(),
            record_path: "public/disclosure.json".into(),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(
        projected
            .files
            .iter()
            .any(|f| f.key == "public/disclosure.json")
    );
    // Inside a withheld file the digest is not public.
    let mut inside = private();
    inside.file(
        "private-index",
        "record",
        "index",
        "private.txt",
        hex(NOTES).as_bytes(),
        Value::Null,
    );
    inside.occurrence("private-index")["disclosure"] = json!("restricted");
    assert!(run(&inside, &Default::default()).is_ok());
    // And inside a withheld region of a public file it is not public either.
    let mut region = private();
    let mut document = case();
    document["author"]["notes_sha256"] = json!(sha(NOTES));
    let bytes = canonical_value_bytes(&document).unwrap();
    region.occurrence("case")["sha256"] = json!(sha(&bytes));
    region.occurrence("case")["bytes"] = json!(bytes.len());
    region.files.insert("case.json".into(), bytes);
    assert!(run(&region, &Default::default()).is_ok());
}

#[test]
fn disclose_restricted_root_remains_accounted() {
    let mut f = private();
    f.root("log");
    let p = disclosed(&f);
    let m = read_packet(file(&p, ENTRY)).unwrap();
    assert!(m.roots.contains(&"log".into()));
    assert_eq!(
        m.occurrence("log")
            .unwrap()
            .withheld
            .as_ref()
            .unwrap()
            .class,
        Disclosure::Restricted
    );
}
