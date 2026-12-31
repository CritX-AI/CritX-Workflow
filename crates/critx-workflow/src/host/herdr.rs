//! Notify a running herdr pane. The plugin installer belongs to Integrations.

use std::{path::PathBuf, time::Duration};

use serde_json::Value;

use super::{Arguments, probe};

pub(crate) const PLUGIN_ID: &str = "critx.suite";
const CALL_LIMIT: Duration = Duration::from_secs(3);

/// The herdr executable a pane or plugin command should call back into.
pub(crate) fn binary() -> PathBuf {
    std::env::var_os("HERDR_BIN_PATH").map_or_else(|| PathBuf::from("herdr"), PathBuf::from)
}

/// Whether this process runs inside a herdr pane with a known workspace.
fn workspace() -> Option<String> {
    (std::env::var("HERDR_ENV").as_deref() == Ok("1"))
        .then(|| std::env::var("HERDR_WORKSPACE_ID").ok())
        .flatten()
        .filter(|id| !id.is_empty())
}

fn call(argv: &[&str]) -> bool {
    let argv: Vec<String> = argv.iter().map(|part| (*part).to_owned()).collect();
    probe(&binary(), &argv, CALL_LIMIT).is_some_and(|result| result.code == Some(0))
}

/// Show `critx=<value>` for the calling pane's workspace. Display only; a
/// missing herdr or a failed call changes nothing and is not an error.
pub(crate) fn report_token(value: &str) {
    if let Some(workspace) = workspace() {
        let token = format!("critx={value}");
        call(&[
            "workspace",
            "report-metadata",
            "--source",
            PLUGIN_ID,
            "--token",
            &token,
            &workspace,
        ]);
    }
}

/// One notification, only from inside a herdr pane.
pub(crate) fn notify(title: &str, body: &str, sound: &str) {
    if workspace().is_some() {
        call(&[
            "notification",
            "show",
            title,
            "--body",
            body,
            "--sound",
            sound,
        ]);
    }
}

/// Run a registration command (its first word is replaced by [`binary`]).
pub(crate) fn apply(command: &[String]) -> bool {
    command.split_first().is_some_and(|(_, argv)| {
        probe(&binary(), argv, Duration::from_secs(20)).is_some_and(|result| result.code == Some(0))
    })
}

/// Whether herdr lists the plugin; `None` when herdr could not be asked.
pub(crate) fn registered() -> Option<bool> {
    let argv = ["plugin", "list", "--plugin", PLUGIN_ID, "--json"].map(String::from);
    let result = probe(&binary(), &argv, CALL_LIMIT)?;
    (result.code == Some(0)).then(|| result.stdout.contains(PLUGIN_ID))
}

/// `host herdr-event`: herdr created a worktree workspace; show its token.
/// The event arrives in `HERDR_PLUGIN_EVENT_JSON`; only names are read.
pub(crate) fn event(args: &[String]) -> Result<u8, String> {
    Arguments::parse(args, &["--root"], &[])?;
    let event: Value = std::env::var("HERDR_PLUGIN_EVENT_JSON")
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or(Value::Null);
    let text = |pointers: &[&str]| {
        pointers
            .iter()
            .find_map(|pointer| event.pointer(pointer).and_then(Value::as_str))
            .map(str::to_owned)
    };
    let label = text(&[
        "/data/label",
        "/data/branch",
        "/label",
        "/branch",
        "/data/workspace/label",
    ]);
    if let Some(label) = label {
        report_token(&format!("{label} new"));
        status_line!("critx={label} new");
    }
    Ok(0)
}
