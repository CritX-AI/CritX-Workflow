//! Only short queries return bytes. The worker's answer is a private deliverable.
use super::{Agent, Result, Speed, table::Resolved};
use serde_json::Value;
use std::{env, fs::File, io::Write, path::Path, process::Stdio, time::Duration};
use tokio::{io::AsyncReadExt, process::Command};

pub(super) fn executable(path: &Path) -> bool {
    let Ok(meta) = path.metadata() else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o111 == 0 {
            return false;
        }
    }
    meta.is_file()
}

fn command(program: &str) -> Result<Command> {
    let mut cmd = if Path::new(program).is_absolute() {
        Command::new(program)
    } else {
        let exe = format!("{program}{}", env::consts::EXE_SUFFIX);
        let path = env::split_paths(&env::var_os("PATH").unwrap_or_default())
            .filter(|p| p.is_absolute())
            .map(|p| p.join(&exe))
            .find(|p| executable(p))
            .ok_or_else(|| format!("install {program} on PATH"))?;
        Command::new(path)
    };
    cmd.stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(unix)]
    cmd.process_group(0);
    for (key, _) in env::vars_os() {
        let k = key.to_string_lossy();
        if matches!(
            k.as_ref(),
            "GIT_ALTERNATE_OBJECT_DIRECTORIES"
                | "GIT_CEILING_DIRECTORIES"
                | "GIT_COMMON_DIR"
                | "GIT_CONFIG"
                | "GIT_CONFIG_COUNT"
                | "GIT_CONFIG_PARAMETERS"
                | "GIT_DIR"
                | "GIT_DISCOVERY_ACROSS_FILESYSTEM"
                | "GIT_GRAFT_FILE"
                | "GIT_IMPLICIT_WORK_TREE"
                | "GIT_INDEX_FILE"
                | "GIT_NAMESPACE"
                | "GIT_NO_REPLACE_OBJECTS"
                | "GIT_OBJECT_DIRECTORY"
                | "GIT_PREFIX"
                | "GIT_REPLACE_REF_BASE"
                | "GIT_SHALLOW_FILE"
                | "GIT_WORK_TREE"
        ) || k.starts_with("GIT_CONFIG_KEY_")
            || k.starts_with("GIT_CONFIG_VALUE_")
        {
            cmd.env_remove(key);
        }
    }
    Ok(cmd)
}

async fn execute(
    cmd: &mut Command,
    seconds: u64,
    mut answer: Option<&mut File>,
    interrupt: impl Future<Output = std::io::Result<()>>,
) -> std::io::Result<(u8, Vec<u8>)> {
    let mut child = cmd.spawn()?;
    let mut bytes = Vec::new();
    let outcome: std::io::Result<u8> = tokio::select! {
        result = async {
            if let Some(mut pipe) = child.stdout.take() {
                if let Some(file) = &mut answer {
                    let mut buf = [0; 8192];
                    let mut total = 0;
                    loop {
                        let n = pipe.read(&mut buf).await?;
                        if n == 0 { break; }
                        total += n;
                        if total > 64 * 1024 * 1024 {
                            return Err(std::io::Error::other("worker answer exceeds 64 MiB; inspect partial output.log"));
                        }
                        file.write_all(buf.split_at(n).0)?;
                    }
                    file.flush()?;
                } else {
                    const MAX: u64 = 1024 * 1024;
                    if pipe.take(MAX + 1).read_to_end(&mut bytes).await? as u64 > MAX {
                        return Err(std::io::Error::other("query output exceeds 1 MiB"));
                    }
                }
            }
            let status = child.wait().await?;
            let code = status.code();
            #[cfg(unix)]
            let code = {
                use std::os::unix::process::ExitStatusExt;
                code.or_else(|| status.signal().map(|signal| 128 + signal))
            };
            Ok(code.and_then(|n| u8::try_from(n).ok()).unwrap_or(1))
        } => result,
        () = tokio::time::sleep(Duration::from_secs(seconds)) => Err(std::io::ErrorKind::TimedOut.into()),
        _ = interrupt => Err(std::io::ErrorKind::Interrupted.into()),
    };
    if outcome.is_err() {
        #[cfg(unix)]
        if let Some(pid) = child
            .id()
            .and_then(|id| i32::try_from(id).ok())
            .and_then(rustix::process::Pid::from_raw)
        {
            let _ = rustix::process::kill_process_group(pid, rustix::process::Signal::KILL);
        }
        let _ = child.kill().await;
    }
    Ok((outcome?, bytes))
}

pub(super) async fn git(cwd: &Path, args: &[&str]) -> Result<Option<String>> {
    let mut cmd = command("git")?;
    cmd.current_dir(cwd)
        .env("GIT_NO_LAZY_FETCH", "1")
        .args(args)
        .stdout(Stdio::piped());
    let (code, bytes) = execute(&mut cmd, 30, None, tokio::signal::ctrl_c()).await?;
    if code != 0 {
        return Ok(None);
    }
    Ok(Some(
        String::from_utf8(bytes)?
            .trim_end_matches(['\r', '\n'])
            .to_owned(),
    ))
}

pub(super) async fn quota(group: Option<&str>) -> Option<(String, f64)> {
    let mut cmd = command("agy").ok()?;
    cmd.args(["usage", "--json"]).stdout(Stdio::piped());
    let (0, bytes) = execute(&mut cmd, 10, None, tokio::signal::ctrl_c())
        .await
        .ok()?
    else {
        return None;
    };
    let data: Value = serde_json::from_slice(&bytes).ok()?;
    let groups = data.pointer("/command/data/groups")?.as_array()?;
    let selected = match (group, groups.as_slice()) {
        (Some(name), _) => groups.iter().find(|g| g["name"] == name)?,
        (None, [only]) => only,
        (None, _) => return None,
    };
    let buckets = selected["buckets"].as_array()?;
    if buckets.is_empty() {
        return None;
    }
    let remaining = buckets.iter().try_fold(1.0_f64, |min, b| {
        let value = b["remaining_fraction"].as_f64()?;
        (0.0..=1.0).contains(&value).then(|| min.min(value))
    })?;
    Some((selected["name"].as_str()?.into(), remaining))
}

struct Proxy(std::process::Child);
impl Drop for Proxy {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            use rustix::process::{Pid, Signal, kill_process_group, test_kill_process_group};
            let group = Pid::from_child(&self.0);
            if test_kill_process_group(group).is_ok() {
                let _killed = kill_process_group(group, Signal::KILL);
            }
        }
        let _killed = self.0.kill();
        let _reaped = self.0.wait();
    }
}

async fn start_proxy(speed: Option<Speed>) -> Result<(String, Proxy)> {
    use std::net::{Ipv4Addr, TcpListener};
    let address = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?.local_addr()?;
    let mut server = command("claude-code-proxy")?.into_std();
    if let Some(tier) = speed.and_then(Speed::codex_tier) {
        server.env("CCP_CODEX_SERVICE_TIER", tier);
    } else {
        server.env_remove("CCP_CODEX_SERVICE_TIER");
    }
    server
        .args([
            "serve",
            "--port",
            &address.port().to_string(),
            "--no-monitor",
        ])
        .stdout(Stdio::null());
    let mut proxy = Proxy(server.spawn()?);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    while tokio::time::Instant::now() < deadline {
        if proxy.0.try_wait()?.is_some() {
            return Err("claude-code-proxy exited before readiness".into());
        }
        if matches!(
            tokio::time::timeout_at(deadline, tokio::net::TcpStream::connect(address)).await,
            Ok(Ok(_))
        ) {
            return Ok((format!("http://{address}"), proxy));
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    Err("claude-code-proxy did not become ready on loopback".into())
}

async fn route_claude(
    cmd: &mut Command,
    configured: Option<&str>,
    speed: Option<Speed>,
) -> Result<Option<Proxy>> {
    let url = super::variable("CRITX_CLAUDE_PROXY_URL")?;
    let launcher = super::variable("CRITX_CLAUDE_PROXY")?;
    if launcher
        .as_deref()
        .is_some_and(|s| s != "claude-code-proxy")
        || url.as_deref().is_some_and(|s| !super::table::loopback(s))
    {
        return Err(
            "use CRITX_CLAUDE_PROXY=claude-code-proxy or a loopback CRITX_CLAUDE_PROXY_URL".into(),
        );
    }
    let endpoint = url
        .as_deref()
        .or_else(|| configured.filter(|s| super::table::loopback(s)));
    let (base, guard) = if let Some(endpoint) = endpoint {
        (endpoint.to_owned(), None)
    } else if configured.is_some() || launcher.is_some() {
        let (base, server) = start_proxy(speed).await?;
        (base, Some(server))
    } else {
        return Ok(None);
    };
    cmd.env("ANTHROPIC_BASE_URL", base)
        .env("ANTHROPIC_AUTH_TOKEN", "critx-proxy")
        .env("ANTHROPIC_API_KEY", "critx-proxy")
        .env("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1")
        .env("NO_PROXY", "127.0.0.1")
        .env("no_proxy", "127.0.0.1");
    Ok(guard)
}

pub(super) async fn launch(
    role: &Resolved<'_>,
    argv: &[String],
    cwd: &Path,
    dir: &Path,
) -> Result<u8> {
    let agent = role.agent;
    let mut log = File::create(dir.join("output.log"))?;
    let (program, options) = argv.split_first().ok_or("missing worker executable")?;
    let mut cmd = command(program)?;
    cmd.args(options)
        .stdout(Stdio::piped())
        .stderr(Stdio::from(File::create(dir.join("stderr.log"))?));
    // Other CritX tools interpret this variable as a checkout, never a rule file.
    if env::var_os("CRITX_GUIDELINES").is_some_and(|p| Path::new(&p).is_file()) {
        cmd.env_remove("CRITX_GUIDELINES");
    }
    if role.isolated {
        cmd.env("CRITX_HOOKS", "off")
            .env("CRITX_MEMORY_MODE", "none")
            .env("CRITX_NATIVE_MEMORY", "off")
            .env("OMP_MEMORY_BACKEND", "off");
    }
    if agent == Agent::Pi && role.isolated {
        cmd.env_remove("NECRO_PI_CONTEXT_MODE");
    }
    // Mission cancellation sends TERM to the delegate group. Its worker and
    // proxy each own a separate group, so keep listening across both launches.
    #[cfg(unix)]
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    let interrupt = async {
        #[cfg(unix)]
        tokio::select! {
            result = tokio::signal::ctrl_c() => result,
            _ = term.recv() => Ok(()),
        }
        #[cfg(not(unix))]
        tokio::signal::ctrl_c().await
    };
    tokio::pin!(interrupt);
    let _proxy = if agent == Agent::Claude {
        tokio::select! {
            result = route_claude(&mut cmd, role.proxy, role.speed) => result?,
            _ = &mut interrupt => return Ok(130),
        }
    } else {
        None
    };
    let isolated;
    if matches!(agent, Agent::Agy | Agent::Codex | Agent::Vibe) && role.isolated {
        isolated = tempfile::tempdir()?;
        cmd.current_dir(isolated.path());
    } else if agent == Agent::Claude && role.isolated {
        cmd.current_dir(dir)
            .env("CLAUDE_CODE_DISABLE_AUTO_MEMORY", "1");
    } else {
        cmd.current_dir(cwd);
    }
    // These workers receive their own deadline. Let them flush their output first.
    let grace = if matches!(agent, Agent::Agy | Agent::Omp | Agent::Vibe) && role.seconds >= 60 {
        5
    } else {
        0
    };
    let code = match execute(&mut cmd, role.seconds + grace, Some(&mut log), interrupt).await {
        Ok((code, _)) => code,
        Err(e) if e.kind() == std::io::ErrorKind::TimedOut => {
            critx_workflow::terminal::diagnostic(format_args!(
                "delegate: {} timed out after {}; inspect any partial work before continuing",
                agent.name(),
                role.max_time
            ));
            124
        }
        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => 130,
        Err(e) => return Err(e.into()),
    };
    if code == 0
        && log.metadata()?.len() == 0
        && (role.isolated || !dir.join("report.md").is_file())
    {
        return Err(
            "worker returned no answer; inspect the selected role and worker configuration".into(),
        );
    }
    Ok(code)
}
