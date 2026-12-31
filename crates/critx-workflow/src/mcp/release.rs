//! Read-only inspection of the release host attached by the native operator.
use super::*;
use crate::native::release::{ReleaseAction, ReleaseHost};
use std::sync::Arc;
#[derive(Clone)]
pub struct ReleaseInspection {
    host: Option<Arc<ReleaseHost>>,
    tool_router: ToolRouter<Self>,
}
#[derive(Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
enum Action {
    Release,
    Rollback,
}
#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReleaseRead {
    selected: Action,
}
#[tool_router]
impl ReleaseInspection {
    pub fn new(host: ReleaseHost) -> Self {
        Self {
            host: Some(Arc::new(host)),
            tool_router: Self::tool_router(),
        }
    }
    /// Serve only the inspector on its own runtime; no release worker is started.
    #[must_use]
    pub fn serve_stdio(self, runtime: tokio::runtime::Runtime) -> u8 {
        u8::from(run_stdio(runtime, self) != 0)
    }

    #[tool(
        name = "critx_release_inspect",
        description = "Inspect one attached release or rollback without executing it.",
        annotations(read_only_hint = true)
    )]
    async fn inspect(&self, Parameters(p): Parameters<ReleaseRead>) -> CallToolResult {
        let Some(host) = &self.host else {
            return CallToolResult::structured_error(
                serde_json::json!({"error":"release_read_unavailable"}),
            );
        };
        match host
            .inspect(match p.selected {
                Action::Release => ReleaseAction::Release,
                Action::Rollback => ReleaseAction::Rollback,
            })
            .await
        {
            Ok(v) => CallToolResult::structured(v),
            Err(_) => CallToolResult::structured_error(
                serde_json::json!({"error":"release_read_unavailable"}),
            ),
        }
    }
}
#[tool_handler]
impl ServerHandler for ReleaseInspection {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build()).with_server_info(
            Implementation::new("critx-workflow-release", env!("CARGO_PKG_VERSION")),
        )
    }
}

#[test]
fn broken_release_stdout_exits_with_stdin_open() -> Result<(), Box<dyn std::error::Error>> {
    use std::{process::Stdio, time::Duration};
    use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};

    const CHILD: &str = "CRITX_TEST_RELEASE_STDIO";
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    if std::env::var_os(CHILD).is_some() {
        let inspector = ReleaseInspection {
            host: None,
            tool_router: ReleaseInspection::tool_router(),
        };
        std::process::exit(i32::from(inspector.serve_stdio(runtime)));
    }
    let check = async {
        let mut child = tokio::process::Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                "mcp::release::broken_release_stdout_exits_with_stdin_open",
            ])
            .env(CHILD, "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()?;
        let mut input = child.stdin.take().ok_or("stdin")?;
        let mut replies = BufReader::new(child.stdout.take().ok_or("stdout")?).lines();
        let init = serde_json::json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
            "protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"client","version":"1"}
        }});
        input.write_all(format!("{init}\n").as_bytes()).await?;
        // Skip the libtest preamble, then close only the reply channel.
        loop {
            let line = replies.next_line().await?.ok_or("missing handshake")?;
            if line.contains("\"protocolVersion\"") {
                break;
            }
        }
        drop(replies);
        input
            .write_all(
                b"{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n\
                  {\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/list\"}\n",
            )
            .await?;
        let result = child.wait_with_output().await?;
        assert_eq!(result.status.code(), Some(1));
        assert!(String::from_utf8(result.stderr)?.contains("transport_failed"));
        drop(input);
        Ok::<_, Box<dyn std::error::Error>>(())
    };
    runtime.block_on(async { tokio::time::timeout(Duration::from_secs(10), check).await })?
}

#[cfg(test)]
#[tokio::test]
async fn served_release_inspection_is_read_only() -> Result<(), Box<dyn std::error::Error>> {
    use rmcp::{ServiceExt, model::CallToolRequestParams};
    let (reader, writer) = tokio::io::duplex(65536);
    let server = tokio::spawn(async move {
        ReleaseInspection {
            host: None,
            tool_router: ReleaseInspection::tool_router(),
        }
        .serve(writer)
        .await
        .unwrap()
        .waiting()
        .await
    });
    let client = ().serve(reader).await?;
    let peer = client.peer_info().ok_or("missing release server info")?;
    let info = peer
        .server_info
        .as_ref()
        .ok_or("missing release implementation")?;
    assert_eq!(info.name, "critx-workflow-release");
    assert_eq!(info.version, env!("CARGO_PKG_VERSION"));
    let tools = client.list_tools(None).await?.tools;
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0].name, "critx_release_inspect");
    assert_eq!(
        tools[0].annotations.as_ref().and_then(|a| a.read_only_hint),
        Some(true)
    );
    let read = client
        .call_tool(
            CallToolRequestParams::new("critx_release_inspect")
                .with_arguments(rmcp::object!({"selected":"release"})),
        )
        .await?;
    assert_eq!(
        read.structured_content.unwrap()["error"],
        "release_read_unavailable"
    );
    client.cancel().await?;
    server.await??;
    Ok(())
}
