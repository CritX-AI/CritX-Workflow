#![cfg(feature = "cli")]

#[test]
fn portable_skills_fit_the_agent_context_budget() {
    for (name, bytes) in [
        ("critx", include_str!("../../../skills/critx/SKILL.md")),
        (
            "critx-assurance",
            include_str!("../../../skills/critx-assurance/SKILL.md"),
        ),
        (
            "replay",
            include_str!("../../../skills/critx-assurance/references/replay.md"),
        ),
    ] {
        assert!(bytes.len() < 4096, "{name}: {} bytes", bytes.len());
    }
}

#[test]
fn skill_commands_are_accepted_by_the_parser() {
    let examples: serde_json::Value = serde_json::from_slice(include_bytes!(
        "../../../skills/critx/examples/commands.json"
    ))
    .unwrap();
    for ex in examples["commands"].as_array().unwrap() {
        let args = ex["arguments"].as_array().unwrap();
        let result = std::process::Command::new(env!("CARGO_BIN_EXE_critx-workflow"))
            .args(args.iter().map(|v| v.as_str().unwrap()))
            .arg("--help")
            .output()
            .unwrap();
        assert!(result.status.success());
    }
}
