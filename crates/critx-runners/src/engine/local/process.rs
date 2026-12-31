//! Bounded control-plane process I/O. Container descendants are stopped through
//! the qualified runtime, not inferred stopped from this process group's exit.
use super::{LocalError, Result};
use rustix::{
    fs::{OFlags, fcntl_getfl, fcntl_setfl},
    process::{Pid, Signal, kill_process_group},
};
use std::{
    io::{ErrorKind, Read},
    os::{
        fd::AsFd,
        unix::process::{CommandExt, ExitStatusExt},
    },
    process::{Command, Stdio},
    time::{Duration, Instant},
};

#[derive(Debug)]
pub(crate) struct Captured {
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub exit: Option<i32>,
    pub signal: Option<i32>,
    pub interrupted: bool,
    pub overflow: bool,
    pub reaped: bool,
}

/// A shared budget: stdout and stderr cannot each consume the combined ceiling.
#[derive(Debug)]
pub(crate) struct LogBudget {
    remaining: usize,
}
impl LogBudget {
    pub fn new(bytes: u64) -> Result<Self> {
        Ok(Self {
            remaining: usize::try_from(bytes).map_err(|_| LocalError::Bound("log allocation"))?,
        })
    }
    pub fn append(&mut self, destination: &mut Vec<u8>, bytes: &[u8]) -> bool {
        let count = bytes.len().min(self.remaining);
        destination.extend_from_slice(&bytes[..count]);
        self.remaining -= count;
        count == bytes.len()
    }
}
fn nonblocking(fd: &impl AsFd) -> Result<()> {
    fcntl_setfl(fd, fcntl_getfl(fd)? | OFlags::NONBLOCK)?;
    Ok(())
}
fn drain(
    reader: &mut impl Read,
    output: &mut Vec<u8>,
    budget: &mut LogBudget,
) -> Result<(bool, bool)> {
    // A finite per-tick quantum prevents a noisy child from starving control polls.
    let mut buffer = [0u8; 16 * 1024];
    for _ in 0..4 {
        match reader.read(&mut buffer) {
            Ok(0) => return Ok((true, false)),
            Ok(n) => {
                if !budget.append(output, &buffer[..n]) {
                    return Ok((false, true));
                }
            }
            Err(error) if error.kind() == ErrorKind::WouldBlock => break,
            Err(error) if error.kind() == ErrorKind::Interrupted => continue,
            Err(error) => return Err(error.into()),
        }
    }
    Ok((false, false))
}
pub(crate) trait ProcessControl {
    fn live(&mut self) -> impl Future<Output = bool> + Send;
}
pub(crate) struct Uncontrolled;
impl ProcessControl for Uncontrolled {
    async fn live(&mut self) -> bool {
        true
    }
}
struct ClientGuard {
    child: std::process::Child,
    pid: Pid,
    armed: bool,
}
impl Drop for ClientGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = kill_process_group(self.pid, Signal::KILL);
            let _ = self.child.try_wait();
        }
    }
}

/// `poll` is a native control/authority observation, never producer output.
/// Every command has the original atomic deadline and a finite reap deadline.
pub(crate) async fn capture(
    command: &mut Command,
    budget: &mut LogBudget,
    maximum: Duration,
    reap_grace: Duration,
    control: &mut impl ProcessControl,
) -> Result<Captured> {
    let started = Instant::now();
    if maximum.is_zero() || !control.live().await || started.elapsed() >= maximum {
        return Err(LocalError::Invalid(
            "no current atomic execution window before spawn",
        ));
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0);
    let child = command.spawn()?;
    let pid =
        Pid::from_raw(i32::try_from(child.id()).map_err(|_| LocalError::Bound("process id"))?)
            .ok_or(LocalError::Bound("process id"))?;
    let mut client = ClientGuard {
        child,
        pid,
        armed: true,
    };
    let mut stdout = client
        .child
        .stdout
        .take()
        .ok_or(LocalError::Invalid("stdout pipe"))?;
    let mut stderr = client
        .child
        .stderr
        .take()
        .ok_or(LocalError::Invalid("stderr pipe"))?;
    if let Err(error) = nonblocking(&stdout).and_then(|()| nonblocking(&stderr)) {
        let _ = kill_process_group(pid, Signal::KILL);
        let _ = client.child.try_wait();
        return Err(error);
    }
    let mut stop_at = None;
    let mut status = None;
    let mut out_done = false;
    let mut err_done = false;
    let mut result = Captured {
        stdout: Vec::new(),
        stderr: Vec::new(),
        exit: None,
        signal: None,
        interrupted: false,
        overflow: false,
        reaped: false,
    };
    loop {
        let streams = drain(&mut stdout, &mut result.stdout, budget)
            .and_then(|out| drain(&mut stderr, &mut result.stderr, budget).map(|err| (out, err)));
        match streams {
            Ok((out, err)) => {
                out_done |= out.0;
                err_done |= err.0;
                result.overflow |= out.1 || err.1;
            }
            Err(_) => result.interrupted = true,
        }
        let elapsed = started.elapsed();
        if elapsed >= maximum
            || result.overflow
            || !control.live().await
            || started.elapsed() >= maximum
        {
            result.interrupted = true;
        }
        if result.interrupted && stop_at.is_none() {
            // Kill the client group immediately; container stop is a separate runtime operation.
            let _ = kill_process_group(pid, Signal::KILL);
            stop_at = Some(Instant::now());
        }
        if status.is_none() {
            match client.child.try_wait() {
                Ok(value) => status = value,
                Err(_) => {
                    result.interrupted = true;
                }
            }
        }
        if status.is_some() && out_done && err_done {
            break;
        }
        // Exited leaders with inherited open pipes must not hold the runner forever.
        if status.is_some() && stop_at.is_none() {
            stop_at = Some(Instant::now());
        }
        if stop_at.is_some_and(|at| at.elapsed() >= reap_grace) {
            let _ = kill_process_group(pid, Signal::KILL);
            if status.is_none() {
                status = client.child.try_wait()?;
            }
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    result.reaped = status.is_some();
    if let Some(status) = status {
        result.exit = status.code();
        result.signal = status.signal();
    }
    if !out_done || !err_done {
        result.interrupted = true;
    }
    client.armed = false;
    Ok(result)
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    reason = "isolated bounded process regression fixtures"
)]
mod tests {
    use super::*;
    #[test]
    fn stdout_and_stderr_share_one_budget() {
        let mut budget = LogBudget::new(5).unwrap();
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        assert!(budget.append(&mut stdout, b"abc"));
        assert!(!budget.append(&mut stderr, b"def"));
        assert_eq!(stdout, b"abc");
        assert_eq!(stderr, b"de");
        assert!(!budget.append(&mut stdout, b"x"));
    }
    fn child_command(mode: &str) -> Command {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .env_clear()
            .env("CRITX_LOCAL_CHILD_MODE", mode)
            .args([
                "--exact",
                "engine::local::process::tests::test_child",
                "--nocapture",
            ]);
        command
    }
    #[test]
    fn test_child() {
        use std::io::Write;
        match std::env::var("CRITX_LOCAL_CHILD_MODE").ok().as_deref() {
            Some("logs") => {
                let bytes = [b'x'; 8192];
                loop {
                    if std::io::stdout().write_all(&bytes).is_err() {
                        return;
                    }
                    if std::io::stderr().write_all(&bytes).is_err() {
                        return;
                    }
                }
            }
            Some("wait") => loop {
                std::thread::sleep(Duration::from_secs(60));
            },
            _ => {}
        }
    }
    fn run(future: impl Future<Output = ()>) {
        tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap()
            .block_on(future);
    }
    struct Countdown(u32);
    impl ProcessControl for Countdown {
        async fn live(&mut self) -> bool {
            let active = self.0 > 0;
            self.0 = self.0.saturating_sub(1);
            active
        }
    }
    #[test]
    fn real_pipes_cannot_exceed_the_combined_log_bound() {
        run(async {
            let mut budget = LogBudget::new(2048).unwrap();
            let captured = capture(
                &mut child_command("logs"),
                &mut budget,
                Duration::from_secs(5),
                Duration::from_secs(1),
                &mut Uncontrolled,
            )
            .await
            .unwrap();
            assert!(captured.overflow);
            assert!(captured.interrupted);
            assert!(captured.stdout.len() + captured.stderr.len() <= 2048);
            assert!(captured.reaped);
        });
    }
    #[test]
    fn native_cancel_poll_stops_and_reaps_the_client_process_group() {
        run(async {
            let mut budget = LogBudget::new(4096).unwrap();
            let captured = capture(
                &mut child_command("wait"),
                &mut budget,
                Duration::from_secs(5),
                Duration::from_secs(1),
                &mut Countdown(3),
            )
            .await
            .unwrap();
            assert!(captured.interrupted);
            assert!(captured.reaped);
            assert_eq!(captured.signal, Some(9));
        });
    }
    #[test]
    fn wall_timeout_is_finite_and_cannot_produce_a_clean_success() {
        run(async {
            let mut budget = LogBudget::new(4096).unwrap();
            let captured = capture(
                &mut child_command("wait"),
                &mut budget,
                Duration::from_millis(50),
                Duration::from_secs(1),
                &mut Uncontrolled,
            )
            .await
            .unwrap();
            assert!(captured.interrupted);
            assert!(captured.reaped);
            assert_ne!(captured.exit, Some(0));
        });
    }
    #[test]
    fn stale_native_control_rejects_before_attempting_spawn() {
        run(async {
            let mut command = Command::new("/does-not-exist/critx-local-regression");
            let mut budget = LogBudget::new(1024).unwrap();
            assert!(matches!(
                capture(
                    &mut command,
                    &mut budget,
                    Duration::from_secs(1),
                    Duration::from_millis(100),
                    &mut Countdown(0)
                )
                .await,
                Err(LocalError::Invalid(_))
            ));
        });
    }
}
