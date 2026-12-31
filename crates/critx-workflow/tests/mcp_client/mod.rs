use rmcp::{ServiceExt, model::CallToolRequestParams, transport::async_rw::AsyncRwTransport};
use serde_json::Value;
use std::{error::Error, path::Path, process::Stdio, time::Duration};
use tokio::{process::Command, time::timeout};

pub type Client = rmcp::service::RunningService<rmcp::RoleClient, ()>;

pub async fn connect(
    arguments: &[&std::ffi::OsStr],
    config: &Path,
) -> Result<(Client, tokio::process::Child), Box<dyn Error>> {
    connect_command(
        Command::new(env!("CARGO_BIN_EXE_critx-workflow-mcp")).args(arguments),
        config,
    )
    .await
}

pub async fn connect_command(
    command: &mut Command,
    config: &Path,
) -> Result<(Client, tokio::process::Child), Box<dyn Error>> {
    let mut child = command
        .envs(crate::git_env::ENV)
        .env("XDG_CONFIG_HOME", config)
        .env("XDG_STATE_HOME", config.join("state"))
        .env_remove("OMP_PROFILE")
        .env_remove("PI_PROFILE")
        .env_remove("CRITX_NATIVE_MEMORY")
        .env_remove("CRITX_MEMORY_MODE")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let input = child.stdin.take().ok_or("missing stdin")?;
    let output = child.stdout.take().ok_or("missing stdout")?;
    let client = timeout(
        Duration::from_secs(10),
        ().serve(AsyncRwTransport::new_client(output, input)),
    )
    .await??;
    Ok((client, child))
}

/// The record a tool returned, as the bytes a terminal would print, and `isError`.
pub async fn called(
    client: &Client,
    tool: &'static str,
    arguments: Value,
) -> Result<(String, bool), Box<dyn Error>> {
    let arguments = arguments
        .as_object()
        .cloned()
        .ok_or("arguments must be an object")?;
    let result = client
        .call_tool(CallToolRequestParams::new(tool).with_arguments(arguments))
        .await?;
    let record = result
        .structured_content
        .ok_or("missing structured content")?;
    Ok((
        serde_json::to_string(&record)?,
        result.is_error == Some(true),
    ))
}
