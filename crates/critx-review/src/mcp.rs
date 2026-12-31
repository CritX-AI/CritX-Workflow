// SPDX-License-Identifier: Apache-2.0
//! Workflow MCP review policy shared by ACP, the Studio proxy and standalone servers.

use serde_json::{Map, Value};

/// Allowed action names for tools with an action discriminator.
#[must_use]
pub fn read_actions(name: &str) -> Option<&'static [&'static str]> {
    match name {
        // merge_plan runs Git's merge-tree and commit-tree in a writable scratch repository.
        "critx_repo_graph" => Some(&[
            "brief",
            "diff",
            "partition",
            "overview",
            "query",
            "path",
            "check",
            "impact",
            "sbom",
        ]),
        "critx_workflow_add" => Some(&["status", "check"]),
        "critx_workflow_infra" => Some(&["verify"]),
        "critx_workflow_verify" => Some(&["plan", "status"]),
        "critx_workflow_review" => Some(&["inspect"]),
        _ => None,
    }
}

/// Names admitted by a read-only Workflow session.
#[must_use]
pub fn read_tool(name: &str) -> bool {
    read_actions(name).is_some()
        || matches!(
            name,
            "critx_workflow_capabilities"
                | "critx_context"
                | "context_search"
                | "context_expand"
                | "critx_native_validate"
                | "critx_workflow_assurance_set_plan"
                | "critx_workflow_assurance_case_inspect"
                | "critx_workflow_assurance_case_plan"
                | "critx_workflow_assurance_set_check"
                | "critx_workflow_gsn"
        )
}

/// Check the original arguments before dispatching a multiplexed tool.
#[must_use]
pub fn read_request(name: &str, args: &Map<String, Value>) -> bool {
    if let Some(actions) = read_actions(name)
        && !args
            .get("action")
            .and_then(Value::as_str)
            .is_some_and(|action| actions.contains(&action))
    {
        return false;
    }
    match name {
        "critx_workflow_infra" => !args.contains_key("apply"),
        "critx_workflow_add" | "critx_repo_graph" => ["output", "render_dir", "regen"]
            .iter()
            .all(|key| !args.contains_key(*key)),
        "critx_context" => {
            // The native tool takes the original JSON as a string. Status lists captures.
            let Some(request) = args.get("request").and_then(Value::as_str) else {
                return false;
            };
            let limits = critx_wire::JsonLimits {
                max_bytes: 8 << 20,
                // Portable inspect carries a bounded batch of message objects.
                max_depth: 8,
                ..critx_wire::JsonLimits::default()
            };
            args.len() == 1
                && critx_wire::parse_bounded_json(request.as_bytes(), limits).is_ok_and(|inner| {
                    matches!(
                        inner.get("action").and_then(Value::as_str),
                        Some("search" | "expand" | "status" | "inspect")
                    )
                })
        }
        _ => read_tool(name),
    }
}

#[test]
fn studio_queries_exclude_writes() {
    for name in [
        "critx_workflow_capabilities",
        "critx_workflow_assurance_case_inspect",
        "critx_workflow_assurance_case_plan",
        "critx_workflow_assurance_set_plan",
        "critx_workflow_assurance_set_check",
        "critx_workflow_gsn",
        "critx_native_validate",
        "context_search",
        "context_expand",
    ] {
        assert!(read_request(name, &Map::new()), "{name}");
    }
    for (name, reads) in [
        ("critx_workflow_review", &["inspect"][..]),
        ("critx_workflow_add", &["status", "check"]),
        ("critx_workflow_infra", &["verify"]),
        ("critx_workflow_verify", &["plan", "status"]),
        (
            "critx_repo_graph",
            &[
                "brief",
                "diff",
                "partition",
                "overview",
                "query",
                "path",
                "check",
                "impact",
                "sbom",
            ],
        ),
    ] {
        assert_eq!(read_actions(name), Some(reads));
        assert!(read_tool(name));
        assert!(!read_request(name, &Map::new()));
        for action in reads.iter().chain(&[
            "save",
            "bundle",
            "policy",
            "init",
            "setup",
            "teardown",
            "build",
            "overlay",
            "merge_plan",
            "run",
            "unknown",
        ]) {
            let args = Map::from_iter([("action".into(), Value::from(*action))]);
            assert_eq!(
                read_request(name, &args),
                reads.contains(action),
                "{name} {action}"
            );
        }
    }
    for action in [
        "search",
        "expand",
        "status",
        "inspect",
        "capture",
        "capture_pi",
        "fold",
        "checkpoint",
        "cancel",
        "verify",
        "peek_text",
        "summary_dag",
    ] {
        let request = serde_json::json!({"action":action,"messages":[{"text":"sample"}]});
        let args = Map::from_iter([("request".into(), Value::from(request.to_string()))]);
        assert_eq!(
            read_request("critx_context", &args),
            matches!(action, "search" | "expand" | "status" | "inspect")
        );
    }
    for name in [
        "unknown",
        "critx_memory",
        "critx_workflow_run",
        "critx_workflow_project",
        "critx_workflow_assurance_set_refresh",
    ] {
        assert!(!read_request(name, &Map::new()));
    }
}
