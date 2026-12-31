//! A graph view preserves the exact selected occurrences and relations.
mod packet_support;
use packet_support::*;
fn hex(bytes: &[u8]) -> String {
    critx_wire::sha256_hex(bytes).to_string()
}
use critx_wire::packet::element_digests;
use critx_workflow::packet::project::*;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
fn derived(f: &Fixture) -> Value {
    f.with_set(|r, s| project(r, s, &Default::default()))
        .unwrap()
}
/// An identifier of the graph contract: `^[A-Za-z0-9][A-Za-z0-9._:/-]{0,127}$`.
fn id(value: &Value) -> bool {
    value.as_str().is_some_and(|text| {
        (1..=128).contains(&text.len())
            && text.as_bytes()[0].is_ascii_alphanumeric()
            && text
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"._:/-".contains(&byte))
    })
}

fn keys(value: &Value) -> BTreeSet<&str> {
    value
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect()
}

fn binding(value: &Value) {
    assert_eq!(keys(value), BTreeSet::from(["id", "sha256", "version"]));
    assert!(id(&value["id"]));
    assert_eq!(value["version"], "1.0.0");
    let digest = value["sha256"].as_str().unwrap();
    assert!(
        digest.len() == 64
            && digest
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    );
}

/// The closed shape of `graph.schema.json` and the admission rules of the
/// graph reader that a document of the `engine` layer has to meet: the
/// required members and no other, the vocabularies, distinct identities,
/// declared ends, a subject of the graph's layer, references without
/// prerequisites or evidence, and one definition per transformation.
fn assert_graph_contract(graph: &Value) {
    assert_eq!(
        keys(graph),
        BTreeSet::from(["edges", "format", "id", "layer", "nodes", "title"])
    );
    assert_eq!(graph["format"], "regen.graph/1");
    assert!(id(&graph["id"]));
    assert!(graph["title"].is_string());
    assert_eq!(graph["layer"], "engine");
    assert!(graph["nodes"].as_array().unwrap().len() <= 4_096);
    assert!(graph["edges"].as_array().unwrap().len() <= 16_384);
    let mut nodes = BTreeSet::new();
    for node in graph["nodes"].as_array().unwrap() {
        assert_eq!(
            keys(node),
            BTreeSet::from(["availability", "id", "label", "subject"])
        );
        assert!(id(&node["id"]));
        assert!(
            nodes.insert(node["id"].as_str().unwrap()),
            "duplicate occurrence"
        );
        assert!(node["label"].is_string());
        assert!(
            ["available", "unavailable", "unknown", "unsupported"]
                .contains(&node["availability"].as_str().unwrap())
        );
        let subject = &node["subject"];
        assert_eq!(
            keys(subject),
            BTreeSet::from(["kind", "native_id", "observation", "owner"])
        );
        assert_eq!(subject["kind"], "engine");
        assert!(!subject["native_id"].as_str().unwrap().is_empty());
        binding(&subject["owner"]);
        let observation = &subject["observation"];
        assert_eq!(
            keys(observation),
            BTreeSet::from([
                "bytes",
                "display_name",
                "id",
                "media_type",
                "profile",
                "role",
                "sha256"
            ])
        );
        assert!(id(&observation["id"]) && id(&observation["role"]));
        assert!(observation["bytes"].as_u64().unwrap() <= 1_073_741_824);
        assert_eq!(observation["sha256"].as_str().unwrap().len(), 64);
        assert_eq!(observation["media_type"], "application/json");
        assert!(!observation["display_name"].as_str().unwrap().contains('/'));
        binding(&observation["profile"]);
    }
    let mut edges = BTreeSet::new();
    let mut transformations: BTreeMap<&str, &Value> = BTreeMap::new();
    for edge in graph["edges"].as_array().unwrap() {
        assert_eq!(
            keys(edge),
            BTreeSet::from([
                "evidence",
                "from",
                "from_port",
                "id",
                "prerequisites",
                "relation",
                "to",
                "to_port",
                "transformation"
            ])
        );
        assert!(id(&edge["id"]) && id(&edge["from_port"]) && id(&edge["to_port"]));
        assert!(edges.insert(edge["id"].as_str().unwrap()), "duplicate edge");
        let (from, to) = (edge["from"].as_str().unwrap(), edge["to"].as_str().unwrap());
        assert!(nodes.contains(from) && nodes.contains(to), "dangling edge");
        let relation = edge["relation"].as_str().unwrap();
        assert!(
            [
                "derivation",
                "configuration",
                "template",
                "model",
                "policy",
                "reference"
            ]
            .contains(&relation)
        );
        assert_eq!(edge["prerequisites"], json!([]));
        assert_eq!(edge["evidence"], json!([]));
        let transformation = &edge["transformation"];
        assert_eq!(
            keys(transformation),
            BTreeSet::from([
                "comparator",
                "declared_losses",
                "id",
                "inverse",
                "operation",
                "profile",
                "qualification",
                "resources"
            ])
        );
        let name = transformation["id"].as_str().unwrap();
        assert!(
            id(&transformation["id"]) && !nodes.contains(name),
            "a transformation is not an occurrence"
        );
        binding(&transformation["operation"]);
        binding(&transformation["profile"]);
        for constraint in ["inverse", "comparator", "qualification"] {
            assert_eq!(
                keys(&transformation[constraint]),
                BTreeSet::from(["availability", "binding", "detail"])
            );
            assert_eq!(transformation[constraint]["availability"], "unknown");
            assert!(transformation[constraint]["binding"].is_null());
        }
        // A transformation occurrence that is used again is the same one.
        assert_eq!(
            *transformations.entry(name).or_insert(transformation),
            transformation
        );
    }
}

#[test]
fn project_holds_every_occurrence_and_relation_once() {
    let mut fixture = small();
    fixture
        .file(
            "table",
            "report",
            "generated-table",
            "out/table.json",
            b"[]",
            declared(),
        )
        .relation("r-derives", "table", "table", "derives_from", "spec")
        .relation("r-explains", "table", "table", "explains", "kernel")
        // Relations that may cycle, and one row that names its source as its target.
        .relation("r-back", "spec", "spec", "depends_on", "run")
        .relation("r-self", "kernel", "kernel", "depends_on", "kernel");
    fixture.occurrence("table")["media_type"] = json!("application/json");
    // A requirements file with two elements, one of a kind of its own, and
    // relation rows that end in them.
    let document = json!({"items": {"R1": {"t": 1}, "V1": {"t": 2}}});
    fixture.json_file(
        "reqs",
        "requirement",
        "requirements",
        "reqs.json",
        &document,
        declared(),
    );
    let (digests, frame) =
        element_digests(&document, &[("R1", "/items/R1"), ("V1", "/items/V1")]).unwrap();
    fixture.occurrence("reqs")["elements"] = json!([
        {"id": "R1", "pointer": "/items/R1", "sha256": digests[0]},
        {"id": "V1", "pointer": "/items/V1", "sha256": digests[1], "kind": "evidence", "role": "verification-case"},
    ]);
    fixture.occurrence("reqs")["frame_sha256"] = json!(frame);
    fixture
        .relation("r-element", "reqs", "V1", "verifies", "R1")
        .relation("r-kernel-r1", "kernel", "kernel", "satisfies", "R1");
    let derived = &derived(&fixture);
    assert_eq!(keys(derived), BTreeSet::from(["books", "graph", "tables"]));
    let graph = &derived["graph"];
    assert_graph_contract(graph);
    assert_eq!(graph["id"], "fixture");

    // Every occurrence is one node and every relation row one edge, in table order.
    let ids = |rows: &Value| -> Vec<String> {
        rows.as_array()
            .unwrap()
            .iter()
            .map(|row| row["id"].as_str().unwrap().to_owned())
            .collect()
    };
    // An element is a node of its own, after the node of its occurrence.
    let occurrences = ["spec", "kernel", "run", "logo", "table", "reqs"];
    let nodes = ["spec", "kernel", "run", "logo", "table", "reqs", "R1", "V1"];
    let relations = [
        "r-satisfies",
        "r-verifies",
        "r-depends",
        "r-derives",
        "r-explains",
        "r-back",
        "r-self",
        "r-element",
        "r-kernel-r1",
    ];
    assert_eq!(ids(&graph["nodes"]), nodes);
    let node = |id: &str| {
        graph["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|node| node["id"] == id)
            .unwrap()
            .clone()
    };
    // The element's own kind is part of its subject, and its digest was
    // recomputed from the file.
    assert_eq!(node("R1")["subject"]["native_id"], "requirement/R1");
    assert_eq!(node("V1")["subject"]["native_id"], "evidence/V1");
    assert_eq!(node("V1")["availability"], "available");
    let edge = graph["edges"]
        .as_array()
        .unwrap()
        .iter()
        .find(|edge| edge["id"] == "r-element")
        .unwrap();
    assert_eq!(
        (edge["from"].as_str(), edge["to"].as_str()),
        (Some("R1"), Some("V1"))
    );
    assert_eq!(
        derived["tables"]["elements"],
        json!([
            {"id": "R1", "occurrence": "reqs", "pointer": "/items/R1", "sha256": digests[0], "kind": "requirement", "role": "requirements"},
            {"id": "V1", "occurrence": "reqs", "pointer": "/items/V1", "sha256": digests[1], "kind": "evidence", "role": "verification-case"},
        ])
    );
    assert_eq!(ids(&graph["edges"]), relations);
    assert_eq!(ids(&derived["tables"]["occurrences"]), occurrences);
    assert_eq!(ids(&derived["tables"]["relations"]), relations);
    assert_eq!(derived["tables"]["omissions"], json!([]));
    // The roots, each row's carrier and each occurrence's digest are in the
    // tables: the graph carries none of them.
    assert_eq!(derived["tables"]["roots"], json!(fixture.roots));
    assert_eq!(
        keys(&derived["tables"]),
        BTreeSet::from(["elements", "occurrences", "omissions", "relations", "roots"])
    );
    for (row, declared) in derived["tables"]["relations"]
        .as_array()
        .unwrap()
        .iter()
        .zip(&fixture.relations)
    {
        assert_eq!(row["carrier"], declared["carrier"]);
    }
    for (row, declared) in derived["tables"]["occurrences"]
        .as_array()
        .unwrap()
        .iter()
        .zip(&fixture.occurrences)
    {
        assert_eq!(row["sha256"], declared["sha256"]);
    }
    assert_eq!(derived["books"], json!([]));

    // A node is an observation the manifest owns, under the occurrence's
    // identifier, with the kind in its native identifier.
    let manifest = &serde_json::to_vec(&fixture.manifest()).unwrap();
    let kernel = &graph["nodes"][1];
    assert_eq!(kernel["availability"], "available");
    assert_eq!(kernel["label"], "source src/kernel.rs (kernel, public)");
    assert_eq!(
        kernel["subject"],
        json!({
            "kind": "engine",
            "owner": {"id": "critx-wire.packet/1", "version": "1.0.0", "sha256": hex(b"critx-wire.packet/1")},
            "observation": {
                "id": "fixture",
                "role": "packet-manifest",
                "media_type": "application/json",
                "profile": {"id": "critx-wire.packet/1", "version": "1.0.0", "sha256": hex(b"critx-wire.packet/1")},
                "bytes": manifest.len(),
                "sha256": hex(manifest),
                "display_name": "packet.json",
            },
            "native_id": "source/kernel",
        })
    );
    assert_eq!(graph["nodes"][3]["subject"]["native_id"], "report/logo");

    // An edge runs from what is rested on to what rests on it, and keeps the
    // packet's relation name in its transformation.
    let verifies = &graph["edges"][1];
    assert_eq!(
        (verifies["from"].as_str(), verifies["to"].as_str()),
        (Some("kernel"), Some("run"))
    );
    assert_eq!(verifies["relation"], "reference");
    assert_eq!(verifies["transformation"]["id"], "relation:verifies");
    assert_eq!(
        verifies["transformation"]["operation"]["id"],
        "critx-wire.relation/verifies"
    );
    let derives = &graph["edges"][3];
    assert_eq!(
        (derives["from"].as_str(), derives["to"].as_str()),
        (Some("spec"), Some("table"))
    );
    assert_eq!(derives["relation"], "derivation");
    let names: Vec<&str> = graph["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|edge| edge["transformation"]["id"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "relation:satisfies",
            "relation:verifies",
            "relation:depends_on",
            "relation:derives_from",
            "relation:explains",
            "relation:depends_on",
            "relation:depends_on",
            "relation:verifies",
            "relation:satisfies",
        ]
    );
    let kinds: Vec<&str> = graph["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|edge| edge["relation"].as_str().unwrap())
        .collect();
    assert_eq!(
        kinds,
        [
            "reference",
            "reference",
            "reference",
            "derivation",
            "reference",
            "reference",
            "reference",
            "reference",
            "reference"
        ]
    );

    // The rows a report lists.
    assert_eq!(
        derived["tables"]["occurrences"][4],
        json!({
            "id": "table", "kind": "report", "role": "generated-table", "path": "out/table.json",
            "disclosure": "public", "bytes": 2, "sha256": sha(b"[]"), "media_type": "application/json",
            "reader": "declared", "bytes_outcome": "pass",
        })
    );
    assert_eq!(derived["tables"]["occurrences"][3]["opaque"], true);
    assert_eq!(
        derived["tables"]["relations"][3],
        json!({"id": "r-derives", "carrier": "table", "source": "table", "relation": "derives_from", "target": "spec"})
    );
}

#[test]
fn project_reports_the_bytes_outcome_as_availability() {
    let mut fixture = small();
    fixture.files.remove("spec.md");
    fixture.files.insert("logo.bin".into(), vec![1, 2, 3, 4]);
    let derived = derived(&fixture);
    assert_graph_contract(&derived["graph"]);
    let availability: Vec<&str> = derived["graph"]["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|node| node["availability"].as_str().unwrap())
        .collect();
    assert_eq!(
        availability,
        ["unavailable", "available", "available", "unavailable"]
    );
    // The table still states the declared identity, not what was supplied.
    assert_eq!(
        derived["tables"]["occurrences"][0]["sha256"],
        sha(b"the kernel shall admit\n")
    );
    assert_eq!(derived["tables"]["occurrences"][0]["bytes_outcome"], "fail");
}

fn viewed() -> Fixture {
    let mut fixture = small();
    let profile = json!({"format": "critx-wire.profile/1", "id": "example.profile",
        "kinds": [{"name": "formal-model", "base": "source"}],
        "relations": [{"name": "mirrors", "base": "derives_from"}],
        "statements": [], "readers": [], "namespaces": []});
    fixture.json_file(
        "profile",
        "policy",
        "profile",
        "profile.json",
        &profile,
        declared(),
    );
    fixture.file(
        "model",
        "formal-model",
        "model",
        "model.lean",
        b"theorem a",
        declared(),
    );
    let document = json!({"items": {"R1": {"t": 1}, "R2": {"t": 2}}});
    fixture.json_file(
        "reqs",
        "requirement",
        "requirements",
        "reqs.json",
        &document,
        declared(),
    );
    let (digests, frame) =
        element_digests(&document, &[("R1", "/items/R1"), ("R2", "/items/R2")]).unwrap();
    fixture.occurrence("reqs")["elements"] = json!([
        {"id": "R1", "pointer": "/items/R1", "sha256": digests[0]},
        {"id": "R2", "pointer": "/items/R2", "sha256": digests[1]},
    ]);
    fixture.occurrence("reqs")["frame_sha256"] = json!(frame);
    fixture
        .relation("r-mirrors", "kernel", "kernel", "mirrors", "model")
        .relation("r-req", "kernel", "kernel", "satisfies", "R1")
        .manifest_profile("profile");
    fixture
}

fn view_of(f: &Fixture, v: &View) -> Result<Value, critx_wire::Refusal> {
    f.with_set(|r, s| {
        project(
            r,
            s,
            &ProjectParameters {
                view: Some(v),
                ..Default::default()
            },
        )
    })
}
fn ids_of(rows: &Value) -> Vec<String> {
    rows.as_array()
        .unwrap()
        .iter()
        .map(|row| row["id"].as_str().unwrap().to_owned())
        .collect()
}

fn around(occurrence: &str, hops: u64) -> Option<Around> {
    Some(Around {
        occurrence: occurrence.to_owned(),
        hops,
    })
}

fn names(list: &[&str]) -> Option<Vec<String>> {
    Some(list.iter().map(|name| (*name).to_owned()).collect())
}

#[test]
fn project_view_holds_exactly_the_selection() {
    let fixture = viewed();
    let whole = derived(&fixture);
    let (all_nodes, all_edges) = (&whole["graph"]["nodes"], &whole["graph"]["edges"]);
    assert_eq!(
        ids_of(all_nodes),
        [
            "spec", "kernel", "run", "logo", "profile", "model", "reqs", "R1", "R2"
        ]
    );
    assert_eq!(
        ids_of(all_edges),
        [
            "r-satisfies",
            "r-verifies",
            "r-depends",
            "r-mirrors",
            "r-req"
        ]
    );
    // Without a view the projection is whole and states no view.
    assert!(whole.get("view").is_none());

    for (view, nodes, edges) in [
        // A kind as written or by its base: the model is a `source` too.
        (
            View {
                kinds: names(&["source"]),
                ..View::default()
            },
            vec!["kernel", "model"],
            vec!["r-mirrors"],
        ),
        (
            View {
                kinds: names(&["formal-model", "requirement"]),
                elements: true,
                ..View::default()
            },
            vec!["spec", "model", "reqs", "R1", "R2"],
            vec![],
        ),
        // A relation by its base: `mirrors` is a `derives_from`.
        (
            View {
                relations: names(&["derives_from"]),
                ..View::default()
            },
            vec!["spec", "kernel", "run", "logo", "profile", "model", "reqs"],
            vec!["r-mirrors"],
        ),
        // Around the run: one row away is the kernel, two rows away what the
        // kernel rests on; the requirement element stands for its file.
        (
            View {
                around: around("run", 1),
                ..View::default()
            },
            vec!["kernel", "run"],
            vec!["r-verifies"],
        ),
        (
            View {
                around: around("run", 2),
                ..View::default()
            },
            vec!["spec", "kernel", "run", "logo", "model", "reqs"],
            vec!["r-satisfies", "r-verifies", "r-depends", "r-mirrors"],
        ),
        (
            View {
                around: around("run", 2),
                elements: true,
                ..View::default()
            },
            vec!["spec", "kernel", "run", "logo", "model", "reqs", "R1", "R2"],
            vec![
                "r-satisfies",
                "r-verifies",
                "r-depends",
                "r-mirrors",
                "r-req",
            ],
        ),
        // The hops are counted over the rows the view keeps.
        (
            View {
                relations: names(&["satisfies"]),
                around: around("kernel", 1),
                elements: true,
                ..View::default()
            },
            vec!["spec", "kernel", "reqs", "R1", "R2"],
            vec!["r-satisfies", "r-req"],
        ),
        (
            View {
                kinds: names(&["source", "requirement"]),
                around: around("run", 2),
                ..View::default()
            },
            vec!["spec", "kernel", "model", "reqs"],
            vec!["r-satisfies", "r-mirrors"],
        ),
        // An empty view keeps every occurrence and no element.
        (
            View::default(),
            vec!["spec", "kernel", "run", "logo", "profile", "model", "reqs"],
            vec!["r-satisfies", "r-verifies", "r-depends", "r-mirrors"],
        ),
    ] {
        let derived = view_of(&fixture, &view).unwrap();
        let graph = &derived["graph"];
        assert_eq!(ids_of(&graph["nodes"]), nodes, "{view:?}");
        assert_eq!(ids_of(&graph["edges"]), edges, "{view:?}");
        // Each node and edge is the whole's, once, in the whole's order.
        let position =
            |rows: &Value, id: &str| ids_of(rows).iter().position(|known| known == id).unwrap();
        for (list, all) in [(&graph["nodes"], all_nodes), (&graph["edges"], all_edges)] {
            let places: Vec<usize> = ids_of(list).iter().map(|id| position(all, id)).collect();
            assert!(places.windows(2).all(|pair| pair[0] < pair[1]), "{view:?}");
            for (row, place) in list.as_array().unwrap().iter().zip(&places) {
                assert_eq!(row, &all[*place]);
            }
        }
        // No edge has an end that is not drawn.
        let drawn = ids_of(&graph["nodes"]);
        for edge in graph["edges"].as_array().unwrap() {
            for end in ["from", "to"] {
                assert!(
                    drawn.contains(&edge[end].as_str().unwrap().to_owned()),
                    "{view:?}"
                );
            }
        }
        assert_graph_contract(graph);
        // The record states the selection and the counts; the rest is whole.
        assert_eq!(
            derived["view"],
            json!({"selection": view.to_value(), "nodes": nodes.len(), "edges": edges.len(),
                "of_nodes": 9, "of_edges": 5})
        );

        assert_eq!(derived["tables"], whole["tables"]);
        assert_eq!(derived["books"], whole["books"]);
    }
    // The selection as the record states it.
    assert_eq!(
        View {
            kinds: names(&["source"]),
            around: around("run", 2),
            elements: true,
            ..View::default()
        }
        .to_value(),
        json!({"kinds": ["source"], "around": {"occurrence": "run", "hops": 2}, "elements": true})
    );

    // A name or an occurrence the packet does not have refuses the request,
    // placed at the member of the view.
    for (view, code, place) in [
        (
            View {
                kinds: names(&["contract"]),
                ..View::default()
            },
            "view_name_unknown",
            json!({"field": "view", "pointer": "/kinds/0"}),
        ),
        (
            View {
                kinds: names(&["source", "widget"]),
                ..View::default()
            },
            "view_name_unknown",
            json!({"field": "view", "pointer": "/kinds/1"}),
        ),
        (
            View {
                relations: names(&["mirrors", "supersedes"]),
                ..View::default()
            },
            "view_name_unknown",
            json!({"field": "view", "pointer": "/relations/1"}),
        ),
        (
            View {
                around: around("ghost", 1),
                ..View::default()
            },
            "view_occurrence_unknown",
            json!({"field": "view", "pointer": "/around/occurrence"}),
        ),
        (
            View {
                around: around("R1", 1),
                ..View::default()
            },
            "view_occurrence_unknown",
            json!({"field": "view", "pointer": "/around/occurrence"}),
        ),
        (
            View {
                around: around("run", 0),
                ..View::default()
            },
            "out_of_bounds",
            json!({"field": "view", "pointer": "/around/hops"}),
        ),
        (
            View {
                around: around("run", 9),
                ..View::default()
            },
            "out_of_bounds",
            json!({"field": "view", "pointer": "/around/hops"}),
        ),
    ] {
        let error = view_of(&fixture, &view).unwrap_err();
        assert_eq!(
            error.pointer,
            format!(":view#{}: {code}", place["pointer"].as_str().unwrap())
        );
    }
    // The written relation and the written kind are names the packet has.
    let written = View {
        kinds: names(&["formal-model"]),
        relations: names(&["mirrors"]),
        ..View::default()
    };
    assert!(view_of(&fixture, &written).is_ok());

    // The JSON form of a view is read as a closed shape.
    assert_eq!(
        read_view(&json!({"kinds": ["source"], "around": {"occurrence": "run", "hops": 2}, "elements": true})).unwrap(),
        View { kinds: names(&["source"]), around: around("run", 2), elements: true, ..View::default() }
    );
    assert_eq!(read_view(&json!({})).unwrap(), View::default());
    for (value, code, place) in [
        (
            json!({"kinds": ["source"], "colour": "red"}),
            "unknown_member",
            "/colour",
        ),
        (json!({"kinds": []}), "out_of_bounds", "/kinds"),
        (
            json!({"kinds": ["source", "source"]}),
            "duplicate_identifier",
            "/kinds/1",
        ),
        (
            json!({"relations": "satisfies"}),
            "wrong_type",
            "/relations",
        ),
        (
            json!({"around": {"occurrence": "run", "hops": 9}}),
            "invalid_size",
            "/around/hops",
        ),
        (
            json!({"around": {"occurrence": "run", "hops": 0}}),
            "invalid_size",
            "/around/hops",
        ),
        (
            json!({"around": {"occurrence": "run"}}),
            "missing_member",
            "/around/hops",
        ),
        (json!({"elements": "yes"}), "wrong_type", "/elements"),
        (json!(["kinds"]), "wrong_type", "/view"),
    ] {
        let defect = read_view(&value).unwrap_err();
        assert_eq!(defect.pointer, place, "{value}: {code}");
    }
}

#[test]
fn project_shows_withheld_occurrences_as_nodes_without_content() {
    // A public packet: one restricted and one internal occurrence.
    let mut fixture = small();
    fixture
        .file(
            "log",
            "record",
            "build-log",
            "build.log",
            b"restricted log\n",
            Value::Null,
        )
        .file(
            "notes",
            "record",
            "review-notes",
            "notes.txt",
            b"internal notes\n",
            Value::Null,
        )
        .relation("r-log", "kernel", "kernel", "depends_on", "log")
        .relation("r-notes", "kernel", "kernel", "depends_on", "notes");
    fixture.occurrence("log")["disclosure"] = json!("restricted");
    fixture.occurrence("notes")["disclosure"] = json!("internal");
    let packet = fixture
        .with_set(|r, s| {
            critx_workflow::packet::disclose::disclose(r, s, &Default::default(), &mut || [5; 32])
        })
        .unwrap();
    let manifest = packet
        .files
        .iter()
        .find(|f| f.key == "packet.json")
        .unwrap();
    let r = critx_cert::reference(
        &critx_wire::Bytes::of(
            critx_wire::Key::parse("packet.json").unwrap(),
            &manifest.bytes,
        ),
        critx_wire::packet::PACKET_FORMAT,
    );
    let held = packet
        .files
        .iter()
        .map(|f| critx_wire::SealedArtifact {
            key: &f.key,
            bytes: &f.bytes,
        })
        .collect::<Vec<_>>();
    let set = critx_wire::ArtifactSet::new(&held, Default::default()).unwrap();
    let output = project(&r, &set, &Default::default()).unwrap();
    let derived = &output;
    assert_graph_contract(&derived["graph"]);
    let node = |id: &str| {
        derived["graph"]["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|node| node["id"] == id)
            .unwrap()
            .clone()
    };
    // Withheld occurrences are nodes, with their relations, and nothing of their content.
    assert_eq!(node("log")["availability"], "unknown");
    assert_eq!(node("notes")["availability"], "unknown");
    assert_eq!(
        node("notes")["label"],
        "record notes.txt (review-notes, internal)"
    );
    assert_eq!(node("kernel")["availability"], "available");
    assert_eq!(derived["graph"]["nodes"].as_array().unwrap().len(), 7);
    assert_eq!(derived["graph"]["edges"].as_array().unwrap().len(), 5);
    let text = serde_json::to_string(derived).unwrap();
    assert!(
        !text.contains(&hex(b"internal notes\n")),
        "the projection states no digest of an internal occurrence"
    );
    // The rows: what the public manifest states, and the omissions of its disclosure record.
    let rows = derived["tables"]["occurrences"].as_array().unwrap();
    let notes = rows.iter().find(|row| row["id"] == "notes").unwrap();
    assert_eq!(notes["withheld"], "internal");
    assert!(
        notes["commitment"].is_string()
            && notes.get("sha256").is_none()
            && notes.get("bytes").is_none()
    );
    assert_eq!(notes["bytes_outcome"], "unknown");
    let log = rows.iter().find(|row| row["id"] == "log").unwrap();
    assert_eq!(
        (log["withheld"].as_str(), log["sha256"].as_str()),
        (Some("restricted"), Some(sha(b"restricted log\n").as_str()))
    );
    assert_eq!(
        derived["tables"]["omissions"],
        json!([
            {"occurrence": "log", "class": "restricted", "bytes": 15, "sha256": sha(b"restricted log\n")},
            {"occurrence": "notes", "class": "internal", "commitment": notes["commitment"]},
        ])
    );
}

#[test]
fn project_returns_the_book_the_caller_builds_for_each_case() {
    let mut fixture = small();
    let case = json!({"format": "critx.assurance-case/2", "nodes": []});
    fixture.json_file("case", "case", "argument", "case.json", &case, declared());
    fixture.occurrence("case")["format"] = json!("critx.assurance-case/2");
    // A case in another format, and one whose bytes do not verify, get no book.
    fixture.json_file(
        "old",
        "case",
        "argument",
        "old.json",
        &json!({"format": "critx.assurance-case/1"}),
        declared(),
    );
    fixture.occurrence("old")["format"] = json!("critx.assurance-case/1");
    fixture.json_file("lost", "case", "argument", "lost.json", &case, declared());
    fixture.occurrence("lost")["format"] = json!("critx.assurance-case/2");
    fixture.files.remove("lost.json");
    let seen = std::cell::RefCell::new(Vec::new());
    let build = |occurrence: &str, bytes: &[u8]| {
        seen.borrow_mut().push((occurrence.to_owned(), bytes.len()));
        Some(json!({"format": "example.book/1", "views": []}))
    };
    let record = fixture
        .with_set(|r, s| {
            project(
                r,
                s,
                &ProjectParameters {
                    books: Some(&build),
                    ..ProjectParameters::default()
                },
            )
        })
        .unwrap();
    assert_eq!(
        record["books"],
        json!([{"occurrence": "case", "book": {"format": "example.book/1", "views": []}}])
    );
    assert_eq!(
        seen.borrow().as_slice(),
        [("case".to_owned(), fixture.files["case.json"].len())]
    );
    // Without the caller's function there is no book, and a function that
    // cannot build one leaves the case out.
    assert_eq!(derived(&fixture)["books"], json!([]));
    let none = |_: &str, _: &[u8]| None;
    let record = fixture
        .with_set(|r, s| {
            project(
                r,
                s,
                &ProjectParameters {
                    books: Some(&none),
                    ..ProjectParameters::default()
                },
            )
        })
        .unwrap();
    assert_eq!(record["books"], json!([]));
}

#[test]
fn project_refuses_what_the_graph_cannot_name() {
    // The graph admits no identifier that starts with `.`, `_` or `-`.
    let mut occurrence = small();
    occurrence.occurrence("logo")["id"] = json!("_logo");
    occurrence.relations[2]["target"] = json!("_logo");
    let project_error = |f: &Fixture| {
        f.with_set(|r, s| project(r, s, &Default::default()))
            .unwrap_err()
    };
    assert!(
        project_error(&occurrence)
            .pointer
            .contains("/occurrences/3/id")
    );
    let mut relation = small();
    relation.relations[0]["id"] = json!(".r");
    assert!(project_error(&relation).pointer.contains("/relations/0/id"));
    let mut role = small();
    role.occurrence("logo")["role"] = json!("-figure");
    assert!(
        role.with_set(|r, s| project(r, s, &Default::default()))
            .is_ok()
    );
    let bytes = b"[]";
    let set = critx_wire::ArtifactSet::new(
        &[critx_wire::SealedArtifact {
            key: "packet.json",
            bytes,
        }],
        Default::default(),
    )
    .unwrap();
    let r = critx_cert::reference(
        &critx_wire::Bytes::of(critx_wire::Key::parse("packet.json").unwrap(), bytes),
        critx_wire::packet::PACKET_FORMAT,
    );
    assert!(project(&r, &set, &Default::default()).is_err());
    let mut packet = small();
    packet.id = "-packet".into();
    assert!(project_error(&packet).pointer.contains("/id"));
}
#[test]
fn project_refuses_a_relation_that_joins_no_two_nodes() {
    let mut fixture = small();
    fixture.relation("r-ghost", "kernel", "kernel", "depends_on", "ghost");
    assert!(
        fixture
            .with_set(|r, s| project(r, s, &Default::default()))
            .unwrap_err()
            .pointer
            .contains("/relations/3")
    );
}
