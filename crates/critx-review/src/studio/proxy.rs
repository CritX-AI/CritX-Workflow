//! Keep a host-selected Claude proxy alive only for the current turn.
use super::{AgentChild, Preset, Result, failed};
use std::{
    net::{Ipv4Addr, TcpListener, TcpStream},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

pub(super) fn attach(cmd: &mut Command, preset: &Preset) -> Result<Option<AgentChild>> {
    let Some(address) = preset.proxy.as_deref() else {
        return Ok(None);
    };
    let mut guard = None;
    let base = if address == "claude-code-proxy" {
        let unavailable =
            || failed("Cannot start claude-code-proxy. Check the host configuration.");
        let program = crate::presets::resolve_program(address).ok_or_else(unavailable)?;
        let addr = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .and_then(|l| l.local_addr())
            .map_err(|_error| unavailable())?;
        let mut server = Command::new(program);
        super::reviewer_environment(&mut server);
        server.current_dir(cmd.get_current_dir().ok_or_else(unavailable)?);
        if let Some(tier) = preset.speed.and_then(|s| s.tier(true)) {
            server.env("CCP_CODEX_SERVICE_TIER", tier);
        } else {
            server.env_remove("CCP_CODEX_SERVICE_TIER");
        }
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut server, 0);
        let mut child = AgentChild(
            server
                .args(["serve", "--port", &addr.port().to_string(), "--no-monitor"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|_error| unavailable())?,
        );
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            if child
                .0
                .try_wait()
                .map_err(|_error| unavailable())?
                .is_some()
                || Instant::now() >= deadline
            {
                return Err(unavailable());
            }
            if TcpStream::connect_timeout(&addr, Duration::from_millis(100)).is_ok() {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        guard = Some(child);
        format!("http://{addr}")
    } else {
        address.to_owned()
    };
    cmd.env("ANTHROPIC_BASE_URL", base)
        .env("ANTHROPIC_AUTH_TOKEN", "critx-proxy")
        .env("ANTHROPIC_API_KEY", "critx-proxy")
        .env("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1")
        .env("NO_PROXY", "127.0.0.1")
        .env("no_proxy", "127.0.0.1");
    Ok(guard)
}
