//! Local runner CLI. Examination never takes the dispatch path.
use clap::{Parser, Subcommand};
use critx_runners::{Limits, Report, Result, RunOptions, VerifyOptions};
use std::{
    io::{self, Write},
    path::PathBuf,
    process::ExitCode,
    time::Duration,
};
#[derive(Parser)]
#[command(
    version,
    about = "Run installed verification suites or examine recorded evidence"
)]
struct Cli {
    #[command(subcommand)]
    command: Cmd,
    /// Maximum inventoried files.
    #[arg(long, global = true)]
    max_files: Option<usize>,
    /// Maximum bytes in one artifact.
    #[arg(long, global = true)]
    max_file_bytes: Option<u64>,
    /// Maximum total artifact bytes.
    #[arg(long, global = true)]
    max_total_bytes: Option<u64>,
}
#[derive(Subcommand)]
enum Cmd {
    /// List installed suites, targets and operations.
    Capabilities,
    /// Examine a record and its bound files without launching tools.
    Check {
        record: PathBuf,
        /// Directory against which to resolve record bindings.
        #[arg(long)]
        root: Option<PathBuf>,
    },
    /// Run a named suite, or select affected suites for this host.
    Run {
        suite: Option<String>,
        /// Existing directory for disposable build and execution files.
        #[arg(long)]
        scratch: Option<PathBuf>,
        /// Memory ceiling in MiB (default 8192; Windows caps the default at half available memory).
        /// Applied by a Windows job or bounded Linux cgroup/systemd scope. On macOS and
        /// Linux without either mechanism only the process group and deadline are enforced.
        #[arg(long)]
        memory_mib: Option<u64>,
        /// Workspace-relative changed path; repeat for each path.
        #[arg(long = "changed")]
        changed: Vec<String>,
        /// Source checkout or component workspace.
        #[arg(long, default_value = ".")]
        workspace: PathBuf,
        /// New directory for retained evidence.
        #[arg(long)]
        out: Option<PathBuf>,
        /// Cargo source and patch overrides for this attempt.
        #[arg(long)]
        cargo_config: Option<PathBuf>,
        /// Deadline per stage, in seconds.
        #[arg(long, default_value_t = 1800)]
        seconds: u64,
    },
    /// Compare inventoried package checks against the installed definitions.
    Verify {
        package: PathBuf,
        /// New directory for retained evidence.
        #[arg(long)]
        out: Option<PathBuf>,
        /// Compare the exact source inventory bytes with this SHA-256.
        #[arg(long)]
        expected_inventory_sha256: Option<String>,
        /// Select an installed verification matrix by name.
        #[arg(long)]
        preset: Option<String>,
        /// Use the required cells of this frozen critx.plan/1 instead of a preset.
        #[arg(long, conflicts_with = "preset")]
        plan: Option<PathBuf>,
        /// Build and test verified package sources. Cargo resolves dependencies offline, but this is not a sandbox: build scripts, procedural macros and tests run with your account's file and network access.
        #[arg(long)]
        allow_package_code: bool,
    },
    /// Package the selected stage and the other stages of its attempt.
    Package { run: PathBuf, destination: PathBuf },
}
fn output(p: Option<PathBuf>) -> Result<PathBuf> {
    match p {
        Some(d) => Ok(d),
        None => Ok(std::env::current_dir()?.join(format!(
            "critx-evidence-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_err(io::Error::other)?
                .as_nanos()
        ))),
    }
}
fn invoke(cli: Cli) -> Result<Report> {
    let mut l = Limits::default();
    if let Some(n) = cli.max_files {
        l.artifacts.max_files = n
    }
    if let Some(n) = cli.max_file_bytes {
        l.artifacts.max_file_bytes = n
    }
    if let Some(n) = cli.max_total_bytes {
        l.artifacts.max_total_bytes = n
    }
    match cli.command {
        Cmd::Capabilities => Ok(Report {
            exit: 0,
            detail: critx_runners::capabilities(),
        }),
        Cmd::Check { record, root } => critx_runners::check_at(&record, root.as_deref(), &l),
        Cmd::Run {
            suite,
            workspace,
            out,
            cargo_config,
            seconds,
            scratch,
            memory_mib,
            changed,
        } => {
            let out = output(out)?;
            let mut o = RunOptions::new(&workspace, &out);
            o.cargo_config = cargo_config.as_deref();
            o.limits = l;
            o.deadline = Duration::from_secs(seconds);
            o.scratch = scratch.as_deref();
            if let Some(mib) = memory_mib {
                o.memory_bytes =
                    Some(mib.checked_mul(1 << 20).filter(|n| *n > 0).ok_or_else(|| {
                        critx_runners::Error::Input("invalid memory bound".into())
                    })?);
            }
            o.changed = (!changed.is_empty()).then_some(&changed);
            match suite {
                Some(id) => critx_runners::run(&id, &o),
                None => critx_runners::run_selected(&o),
            }
        }
        Cmd::Verify {
            package,
            out,
            expected_inventory_sha256,
            preset,
            plan,
            allow_package_code,
        } => critx_runners::verify(
            &package,
            &output(out)?,
            &VerifyOptions {
                expected_inventory_sha256: expected_inventory_sha256.as_deref(),
                preset: preset.as_deref(),
                plan: plan.as_deref(),
                allow_package_code,
                limits: l,
            },
        ),
        Cmd::Package { run, destination } => Ok(Report {
            exit: 0,
            detail: serde_json::json!(critx_runners::package_run(&run, &destination, &l)?),
        }),
    }
}
fn main() -> ExitCode {
    on_workflow_stack(run)
}

fn on_workflow_stack(work: fn() -> ExitCode) -> ExitCode {
    // CERT's scoped 8 MiB stack covers command parsing as well as dispatch.
    match critx_cert::on_examination_stack(work) {
        Ok(code) => code,
        Err(error) => {
            let _ = writeln!(
                io::stderr().lock(),
                "{}",
                serde_json::json!({"exit":2,"error":{
                    "code":"thread_unavailable","message":error.to_string(),"where":"critx-runners",
                    "next":"check local thread resources before retrying"
                }})
            );
            ExitCode::from(2)
        }
    }
}

#[inline(never)]
fn run() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(error) if !error.use_stderr() => {
            let mut out = io::stdout().lock();
            return if write!(out, "{error}").and_then(|()| out.flush()).is_ok() {
                ExitCode::SUCCESS
            } else {
                output_failed()
            };
        }
        Err(error) => {
            use clap::error::ErrorKind;
            let _ = match error.kind() {
                ErrorKind::MissingRequiredArgument
                | ErrorKind::ArgumentConflict
                | ErrorKind::MissingSubcommand => write!(io::stderr().lock(), "{error}"),
                kind => writeln!(
                    io::stderr().lock(),
                    "critx-runners: {kind}; check options with --help"
                ),
            };
            return ExitCode::from(2);
        }
    };
    match invoke(cli) {
        Ok(r) => {
            let mut out = io::stdout().lock();
            if serde_json::to_writer(&mut out, &r).is_err()
                || out.write_all(b"\n").and_then(|()| out.flush()).is_err()
            {
                return output_failed();
            }
            ExitCode::from(r.exit)
        }
        Err(e) => {
            let _ = writeln!(
                io::stderr().lock(),
                "{}",
                serde_json::json!({"exit":2,"error":e.diagnostic()})
            );
            ExitCode::from(2)
        }
    }
}

fn output_failed() -> ExitCode {
    let _ = writeln!(
        io::stderr().lock(),
        "{}",
        serde_json::json!({"exit":2,"error":{
            "code":"output_failed","message":"could not deliver runner output","where":"stdout",
            "next":"check the destination and inspect any retained attempt before dispatching again"
        }})
    );
    ExitCode::from(2)
}
