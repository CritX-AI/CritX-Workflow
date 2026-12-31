#![cfg(feature = "cli")]
//! The projection command reads the bound originals beneath the supplied root.
mod packet_support;
use packet_support::*;
use serde_json::{Value, json};
use std::{fs, process::Command};
#[test]
fn project_scopes_reads_and_keeps_missing_content_unavailable() {
    let dir = tempfile::tempdir().unwrap();
    let f = small();
    for (k, b) in &f.files {
        let path = dir.path().join(k);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, b).unwrap();
    }
    fs::write(
        dir.path().join("packet.json"),
        serde_json::to_vec(&f.manifest()).unwrap(),
    )
    .unwrap();
    fs::remove_file(dir.path().join("logo.bin")).unwrap();
    fs::write(
        dir.path().join("view.json"),
        json!({"kinds":["source"]}).to_string(),
    )
    .unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_critx-workflow"))
        .current_dir(dir.path())
        .args(["packet-project", "packet.json", "--view", "view.json"])
        .output()
        .unwrap();
    let value: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(out.status.success(), "{value}");
    assert_eq!(value["result"]["graph"]["nodes"][0]["id"], "kernel");
    assert_eq!(
        value["result"]["tables"]["occurrences"][3]["bytes_outcome"],
        "fail"
    );
    let out = Command::new(env!("CARGO_BIN_EXE_critx-workflow"))
        .current_dir(dir.path())
        .args(["packet-project", "../packet.json"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
}

#[test]
fn disclosure_and_adaptation_are_command_routes() {
    let d = tempfile::tempdir().unwrap();
    let f = small();
    for (k, b) in &f.files {
        let p = d.path().join(k);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, b).unwrap();
    }
    fs::write(d.path().join("packet.json"), f.manifest().to_string()).unwrap();
    let cmd = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_critx-workflow"))
            .current_dir(d.path())
            .args(args)
            .output()
            .unwrap()
    };
    let result = cmd(&["packet-disclose", "packet.json", "--output", "published"]);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stdout)
    );
    assert!(d.path().join("published/openings.json").is_file());
    assert!(!d.path().join("published/packet/openings.json").exists());
    assert!(
        !cmd(&["packet-disclose", "packet.json", "--output", "published"])
            .status
            .success()
    );
    fs::write(d.path().join("adapt.json"),json!({"format":"critx-wire.adapt-input/1","adapter":"requirements-view","packet":"packet.json"}).to_string()).unwrap();
    let output = cmd(&["packet-adapt", "adapt.json"]);
    let value: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(output.status.success(), "{value}");
    let view: Value = serde_json::from_str(value["result"]["view"].as_str().unwrap()).unwrap();
    assert!(view["items"]["kernel"].is_object());
}

#[test]
fn packet_refusals_report_the_budget_without_disclosing_unknown_fields() {
    let dir = tempfile::tempdir().unwrap();
    let packet = dir.path().join("packet.json");
    fs::write(
        dir.path().join("adapt.json"),
        json!({
            "format":"critx-wire.adapt-input/1","adapter":"requirements-view","packet":"packet.json"
        })
        .to_string(),
    )
    .unwrap();
    let error = |args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_critx-workflow"))
            .current_dir(dir.path())
            .args(args)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2));
        let record: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert!(!record.to_string().contains("private/name"), "{record}");
        record["error"].clone()
    };
    fs::write(
        &packet,
        format!(
            r#"{{"extensions":{{"private/name":{}0{}}}}}"#,
            "[".repeat(65),
            "]".repeat(65)
        ),
    )
    .unwrap();
    let refused = error(&["packet-adapt", "adapt.json"]);
    assert_eq!(refused["code"], "limit");
    assert_eq!(refused["where"]["pointer"], "/limits/packet/max_depth");
    assert_eq!(refused["where"]["node_pointer"], "/extensions");
    fs::write(&packet, br#"{"private/name":0,"private/name":1}"#).unwrap();
    let refused = error(&["packet-disclose", "packet.json", "--output", "public"]);
    assert_eq!(refused["code"], "invalid_input");
}
