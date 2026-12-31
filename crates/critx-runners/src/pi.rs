//! Run one Pi prompt in a private, bounded process group.
#![forbid(unsafe_code)]
use crate::{Result, refusal};
use std::{
    env,
    fs::{self, File},
    io::{self, Read, Seek, Write},
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Stdio},
    sync::mpsc::{self, Receiver},
    thread,
    time::{Duration, Instant},
};
use tempfile::TempDir;

const MAX_BYTES: usize = 8 * 1024 * 1024;
const MAX_PROMPT: usize = 1024 * 1024;
const POLL: Duration = Duration::from_millis(10);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PiMode {
    ReadOnly,
    Json,
    Rpc,
    Session,
}

/// Executable, workspace and extension are trusted host choices. Prompts go only to stdin.
#[derive(Clone, Debug)]
pub struct PiRunner {
    pub executable: PathBuf,
    pub cwd: PathBuf,
    pub mode: PiMode,
    pub extension: Option<PathBuf>,
    pub timeout: Duration,
    pub grace: Duration,
    /// Per stream, including stderr. Any excess refuses the attempt.
    pub output_limit: usize,
}

#[derive(Debug)]
pub struct PiSessionFile {
    pub session_id: String,
    pub jsonl: Vec<u8>,
}

#[derive(Debug)]
pub struct PiOutput {
    pub status: ExitStatus,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub sessions: Vec<PiSessionFile>,
}

fn invalid(reason: &'static str) -> crate::Error {
    refusal("pi_refused", "pi", "/runner", reason)
}

fn limit(budget: &'static str, observed: u64, ceiling: u64, next: &'static str) -> crate::Error {
    crate::Error::Limit {
        budget,
        observed,
        ceiling,
        next,
    }
}

impl PiRunner {
    #[must_use]
    pub fn new(executable: PathBuf, cwd: PathBuf, mode: PiMode) -> Self {
        Self {
            executable,
            cwd,
            mode,
            extension: None,
            timeout: Duration::from_mins(15),
            grace: Duration::from_secs(2),
            output_limit: MAX_BYTES,
        }
    }

    fn command(&self, root: &Path, intercept: bool) -> Result<Command> {
        if self.extension.is_some() && (self.mode == PiMode::ReadOnly || intercept) {
            return Err(invalid(
                "Use one context extension and disable all extensions for read-only work.",
            ));
        }
        if !self.executable.is_absolute()
            || !self.cwd.is_absolute()
            || self.extension.as_ref().is_some_and(|p| !p.is_absolute())
        {
            return Err(invalid(
                "Supply absolute paths for the Pi executable, workspace and optional extension.",
            ));
        }
        let mut command = Command::new(&self.executable);
        command
            .current_dir(&self.cwd)
            .args([
                "--offline",
                "--no-skills",
                "--no-extensions",
                "--no-prompt-templates",
            ])
            .arg("--agent-dir")
            .arg(root.join("agent"));
        for (key, _) in env::vars_os() {
            if key
                .as_encoded_bytes()
                .get(..4)
                .is_some_and(|p| p.eq_ignore_ascii_case(b"GIT_"))
            {
                command.env_remove(key);
            }
        }
        if self.mode == PiMode::ReadOnly {
            command
                .args([
                    "-p",
                    "--no-session",
                    "--no-mcp",
                    "--no-context-files",
                    "--no-approve",
                    "--tools",
                    "read,grep,find,ls",
                ])
                .env("CRITX_MEMORY_MODE", "none")
                .env("CRITX_HOOKS", "off")
                .env_remove("NECRO_PI_CONTEXT_MODE");
        } else {
            command.arg("--session-dir").arg(root.join("sessions"));
            match self.mode {
                PiMode::Json => command.args(["--mode", "json"]),
                PiMode::Rpc => command.args(["--mode", "rpc"]),
                PiMode::Session | PiMode::ReadOnly => command.arg("-p"),
            };
            if let Some(extension) = &self.extension {
                command.arg("-e").arg(extension);
            }
        }
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }
        Ok(command)
    }

    fn validate_launch(&self, prompt: &str) -> Result<()> {
        if prompt.len() > MAX_PROMPT {
            return Err(limit(
                "pi.prompt_bytes",
                prompt.len() as u64,
                MAX_PROMPT as u64,
                "Use a nonempty prompt up to 1 MiB.",
            ));
        }
        if prompt.trim().is_empty() {
            return Err(invalid(
                "Supply a Pi prompt containing non-whitespace text.",
            ));
        }
        if self.output_limit == 0 {
            return Err(invalid("Set output_limit to at least one byte per stream."));
        }
        if self.output_limit > MAX_BYTES {
            return Err(limit(
                "pi.output_limit",
                self.output_limit as u64,
                MAX_BYTES as u64,
                "Set output_limit to 1 byte through 8 MiB per stream.",
            ));
        }
        if self.timeout.is_zero() {
            return Err(invalid("Set a positive Pi timeout."));
        }
        if self.timeout > Duration::from_hours(24) {
            return Err(limit(
                "pi.timeout_ns",
                nanos(self.timeout),
                nanos(Duration::from_hours(24)),
                "Set a positive timeout up to one day.",
            ));
        }
        if self.grace > Duration::from_secs(30) {
            return Err(limit(
                "pi.grace_ns",
                nanos(self.grace),
                nanos(Duration::from_secs(30)),
                "Set grace to at most 30 seconds.",
            ));
        }
        Ok(())
    }

    /// # Errors
    /// Refuses conflicting interceptors, excessive budgets, bad paths or launch failures.
    pub fn start(&self, prompt: &str) -> Result<PiProcess> {
        self.validate_launch(prompt)?;
        let root = tempfile::Builder::new().prefix("pi-").tempdir()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(root.path(), fs::Permissions::from_mode(0o700))?;
        }
        let mut command = self.command(
            root.path(),
            env::var_os("NECRO_PI_CONTEXT_MODE").is_some_and(|v| !v.is_empty()),
        )?;
        for dir in ["agent", "sessions"] {
            fs::create_dir(root.path().join(dir))?;
        }
        // One prompt record, then EOF for orderly RPC shutdown. Private stdin
        // avoids argv option / @file expansion and an unbounded blocking write.
        let mut input = tempfile::tempfile_in(root.path())?;
        if self.mode == PiMode::Rpc {
            input.write_all(&critx_wire::canonical_json_bytes(
                &serde_json::json!({"id":"prompt-1","type":"prompt","message":prompt}),
            )?)?;
            input.write_all(b"\n")?;
        } else {
            input.write_all(prompt.as_bytes())?;
        }
        input.rewind()?;
        let child = command
            .stdin(input)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let mut guard = Guard {
            child,
            stopped: false,
        };
        let stdout = drain(
            guard
                .child
                .stdout
                .take()
                .ok_or_else(|| invalid("Attach Pi stdout."))?,
            self.output_limit,
        )?;
        let stderr = drain(
            guard
                .child
                .stderr
                .take()
                .ok_or_else(|| invalid("Attach Pi stderr."))?,
            self.output_limit,
        )?;
        Ok(PiProcess {
            guard,
            root,
            started: Instant::now(),
            timeout: self.timeout,
            grace: self.grace,
            stdout,
            stderr,
            mode: self.mode,
        })
    }

    /// # Errors
    /// Returns launch, timeout, capture and session-discovery failures.
    pub fn run(&self, prompt: &str) -> Result<PiOutput> {
        self.start(prompt)?.wait()
    }
}

fn nanos(duration: Duration) -> u64 {
    u64::try_from(duration.as_nanos()).unwrap_or(u64::MAX)
}

type Output = Receiver<Result<Vec<u8>>>;
fn drain(stream: impl Read + Send + 'static, limit: usize) -> io::Result<Output> {
    let (tx, rx) = mpsc::sync_channel(1);
    thread::Builder::new().spawn(move || {
        let mut bytes = Vec::new();
        let result = stream
            .take(limit as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(crate::Error::from)
            .and_then(|n| {
                if n > limit {
                    Err(crate::pi::limit(
                        "pi.stream_bytes",
                        n as u64,
                        limit as u64,
                        "Reduce output or raise output_limit up to 8 MiB.",
                    ))
                } else {
                    Ok(bytes)
                }
            });
        let _ = tx.send(result);
    })?;
    Ok(rx)
}

#[derive(Debug)]
struct Guard {
    child: Child,
    stopped: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PiSignal {
    Terminate,
    Interrupt,
}

impl Guard {
    #[cfg(unix)]
    fn signal(&self, signal: Option<PiSignal>) -> io::Result<()> {
        use rustix::process::{Pid, Signal, kill_process_group};
        let action = match signal {
            Some(PiSignal::Terminate) => Signal::TERM,
            Some(PiSignal::Interrupt) => Signal::INT,
            None => Signal::KILL,
        };
        match kill_process_group(Pid::from_child(&self.child), action) {
            Ok(()) | Err(rustix::io::Errno::SRCH) => Ok(()),
            Err(e) => Err(e.into()),
        }
    }

    fn reap(&mut self) -> io::Result<ExitStatus> {
        #[cfg(unix)]
        {
            use rustix::process::{Pid, test_kill_process_group};
            if self.child.try_wait()?.is_none()
                || test_kill_process_group(Pid::from_child(&self.child))
                    != Err(rustix::io::Errno::SRCH)
            {
                self.signal(None)?;
            }
        }
        if self.child.try_wait()?.is_none() {
            self.child.kill()?;
        }
        let status = self.child.wait()?;
        self.stopped = true;
        Ok(status)
    }

    fn stop(&mut self, signal: PiSignal, grace: Duration) -> io::Result<ExitStatus> {
        #[cfg(unix)]
        {
            use rustix::process::{Pid, test_kill_process_group};
            self.signal(Some(signal))?;
            let start = Instant::now();
            while start.elapsed() < grace {
                if let Some(status) = self.child.try_wait()?
                    && test_kill_process_group(Pid::from_child(&self.child))
                        == Err(rustix::io::Errno::SRCH)
                {
                    self.stopped = true;
                    return Ok(status);
                }
                thread::sleep(POLL);
            }
        }
        #[cfg(not(unix))]
        let _ = (signal, grace);
        self.reap()
    }
}
impl Drop for Guard {
    fn drop(&mut self) {
        if !self.stopped && self.reap().is_err() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

/// Dropping an unfinished attempt kills the isolated group and reaps its leader.
#[derive(Debug)]
pub struct PiProcess {
    guard: Guard,
    root: TempDir,
    started: Instant,
    timeout: Duration,
    grace: Duration,
    stdout: Output,
    stderr: Output,
    mode: PiMode,
}

impl PiProcess {
    #[must_use]
    pub fn pid(&self) -> u32 {
        self.guard.child.id()
    }

    /// # Errors
    /// Reports a deadline, output overflow, malformed session or failed supervision.
    pub fn wait(self) -> Result<PiOutput> {
        self.wait_with_signal(|| None)
    }

    /// Forward host cancellation, wait for the grace period, then stop remaining children.
    ///
    /// # Errors
    /// Returns the same refusals as `wait`, including failed group termination.
    pub fn wait_with_signal(
        mut self,
        mut signal: impl FnMut() -> Option<PiSignal>,
    ) -> Result<PiOutput> {
        let mut stdout = None;
        let mut stderr = None;
        let status = loop {
            poll(&self.stdout, &mut stdout)?;
            poll(&self.stderr, &mut stderr)?;
            if let Some(s) = signal() {
                break self.guard.stop(s, self.grace)?;
            }
            if self.started.elapsed() >= self.timeout {
                self.guard.stop(PiSignal::Terminate, self.grace)?;
                return Err(limit(
                    "pi.timeout_ns",
                    nanos(self.started.elapsed()),
                    nanos(self.timeout),
                    "Pi timed out. Inspect the worktree before another attempt.",
                ));
            }
            if self.guard.child.try_wait()?.is_some() {
                break self.guard.reap()?;
            }
            thread::sleep(POLL);
        };
        let stdout = finish(&self.stdout, stdout)?;
        let stderr = finish(&self.stderr, stderr)?;
        let sessions = if self.mode == PiMode::ReadOnly {
            Vec::new()
        } else {
            discover(&self.root.path().join("sessions"))?
        };
        if self.mode == PiMode::Session && status.success() && sessions.is_empty() {
            return Err(invalid(
                "Pi did not persist a v3 session. Check the session output.",
            ));
        }
        Ok(PiOutput {
            status,
            stdout,
            stderr,
            sessions,
        })
    }
}

fn poll(rx: &Output, out: &mut Option<Vec<u8>>) -> Result<()> {
    if out.is_none() {
        match rx.try_recv() {
            Ok(bytes) => *out = Some(bytes?),
            Err(mpsc::TryRecvError::Disconnected) => {
                return Err(invalid("Pi stream failed. Check output capture."));
            }
            Err(mpsc::TryRecvError::Empty) => {}
        }
    }
    Ok(())
}

fn finish(rx: &Output, existing: Option<Vec<u8>>) -> Result<Vec<u8>> {
    if let Some(bytes) = existing {
        return Ok(bytes);
    }
    rx.recv_timeout(Duration::from_secs(2))
        .map_err(|_timeout| invalid("Check Pi output pipe closure."))?
}

fn discover(root: &Path) -> Result<Vec<PiSessionFile>> {
    let mut pending = vec![root.to_owned()];
    let mut paths = Vec::new();
    let mut count = 0;
    while let Some(dir) = pending.pop() {
        if !dir.symlink_metadata()?.is_dir() {
            return Err(invalid("Use a private session directory without links."));
        }
        for entry in fs::read_dir(&dir)? {
            count += 1;
            if count > 128 {
                return Err(limit(
                    "pi.session_entries",
                    count,
                    128,
                    "Limit Pi session discovery to 128 entries.",
                ));
            }
            let entry = entry?;
            let ty = entry.file_type()?;
            if ty.is_dir() && dir == root {
                pending.push(entry.path());
            } else if !ty.is_file() {
                return Err(invalid("Use regular files in the Pi session directory."));
            } else if entry.path().extension().is_some_and(|s| s == "jsonl") {
                paths.push(entry.path());
            }
        }
    }
    paths.sort();
    let mut remaining = MAX_BYTES;
    let mut ids = std::collections::BTreeSet::new();
    let mut sessions = Vec::new();
    for path in paths {
        let mut jsonl = Vec::new();
        File::open(path)?
            .take(remaining as u64 + 1)
            .read_to_end(&mut jsonl)?;
        remaining = remaining.checked_sub(jsonl.len()).ok_or_else(|| {
            limit(
                "pi.session_bytes",
                (MAX_BYTES - remaining + jsonl.len()) as u64,
                MAX_BYTES as u64,
                "Limit captured Pi sessions to 8 MiB.",
            )
        })?;
        let first = jsonl.split(|b| *b == b'\n').next().unwrap_or_default();
        let header = critx_wire::parse_bounded_json(
            first,
            critx_wire::JsonLimits {
                max_bytes: 65536,
                max_depth: 8,
                max_nodes: 256,
                max_string_bytes: 8192,
                max_container_entries: 64,
            },
        )?;
        let field = |key: &str| {
            header
                .get(key)
                .and_then(serde_json::Value::as_str)
                .filter(|s| !s.trim().is_empty())
        };
        if field("type") != Some("session")
            || header.get("version").and_then(serde_json::Value::as_u64) != Some(3)
            || field("cwd").is_none()
            || field("timestamp")
                .is_none_or(|v| critx_wire::parse_utc_micros(v, "timestamp").is_err())
        {
            return Err(invalid("Check the Pi v3 JSONL header."));
        }
        let session_id = field("id")
            .ok_or_else(|| invalid("Supply a Pi session ID."))?
            .to_owned();
        if session_id.len() > 4096 {
            return Err(limit(
                "pi.session_id_bytes",
                session_id.len() as u64,
                4096,
                "Use a session ID of at most 4096 bytes.",
            ));
        }
        if !ids.insert(session_id.clone()) {
            return Err(invalid("Use distinct bounded Pi session IDs."));
        }
        sessions.push(PiSessionFile { session_id, jsonl });
    }
    Ok(sessions)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn catalog_and_mutual_exclusion() -> Result<()> {
        assert_eq!(
            crate::catalog::entry("cases/pi-command.toml")?,
            include_bytes!("../catalog/cases/pi-command.toml")
        );
        let root = tempfile::tempdir()?;
        let mut runner =
            PiRunner::new(root.path().join("pi"), root.path().to_owned(), PiMode::Json);
        runner.extension = Some(root.path().join("extension"));
        assert!(runner.command(root.path(), true).is_err());
        let command = runner.command(root.path(), false)?;
        assert!(command.get_args().any(|a| a == "-e"));
        runner.mode = PiMode::ReadOnly;
        assert!(runner.command(root.path(), false).is_err());
        Ok(())
    }
}

#[cfg(test)]
mod process_tests;
