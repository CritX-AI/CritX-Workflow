//! Explicit native operator CLI; paths/credentials never come from artifact JSON.
#[path = "../stack.rs"]
mod stack;

use critx_workflow::terminal;
use std::process::ExitCode;

fn deliver(value: impl std::fmt::Display, status: u8) -> ExitCode {
    ExitCode::from(terminal::operator_output(
        std::io::stdout().lock(),
        env!("CARGO_BIN_NAME"),
        value,
        status,
    ))
}

fn usage(error: &clap::Error) -> ExitCode {
    ExitCode::from(terminal::operator_usage(
        error,
        env!("CARGO_BIN_NAME"),
        std::io::stderr(),
    ))
}

#[cfg(all(feature = "durable-release", unix))]
mod supported {
    use super::{ExitCode, deliver};
    use clap::{Parser, Subcommand, ValueEnum};
    use critx_state::runtime::{ArtifactBinding, ControlAction};
    use critx_wire::Digest;
    use critx_workflow::native::release::{
        Candidate, MAX_CANDIDATE, OperatorOptions, ReleaseAction, ReleaseHost,
    };
    use std::{
        io::Read,
        path::{Path, PathBuf},
    };
    #[derive(Parser)]
    #[command(
        version,
        about = "Run a release round, check a combined candidate, or promote one local file. Local promotion requires operator approval, not a lifecycle authorization."
    )]
    struct Args {
        /// Private release enrollment (or `CRITX_RELEASE_STATE_DIR` for train commands).
        #[arg(long)]
        state_dir: Option<PathBuf>,
        /// Private file containing a PostgreSQL URL or `sqlite:///absolute/path.db` (or `CRITX_RELEASE_DATABASE_URL_FILE`).
        #[arg(long)]
        database_url_file: Option<PathBuf>,
        #[command(subcommand)]
        command: Selection,
    }
    #[derive(Subcommand)]
    enum Selection {
        #[command(flatten)]
        Portable(super::Portable),
        #[command(flatten)]
        Native(Command),
    }
    #[derive(Clone, Copy, ValueEnum)]
    enum Selected {
        Release,
        Rollback,
    }
    impl From<Selected> for ReleaseAction {
        fn from(s: Selected) -> Self {
            match s {
                Selected::Release => Self::Release,
                Selected::Rollback => Self::Rollback,
            }
        }
    }
    #[derive(Clone, Copy, ValueEnum)]
    enum Control {
        Pause,
        Resume,
        Cancel,
    }
    #[derive(Subcommand)]
    enum Command {
        /// Explicit fresh-schema DDL and actual native private-root enrollment.
        Bootstrap {
            /// Absolute private directory for local promotion.
            #[arg(long)]
            destination: PathBuf,
            /// Enrollment expiry, in milliseconds since the Unix epoch.
            #[arg(long)]
            expires_at_ms: u64,
        },
        /// Intake already-built exact bytes and actual recorded check/review bytes.
        Create {
            /// Unique request ID for this candidate.
            #[arg(long)]
            request: String,
            /// Already-built regular file (at most 1 MiB).
            #[arg(long)]
            candidate: PathBuf,
            /// Recorded check JSON, a regular file of at most 1 MiB.
            #[arg(long)]
            check: PathBuf,
            /// Recorded review JSON, a regular file of at most 1 MiB.
            #[arg(long)]
            review: PathBuf,
        },
        /// Record the operator's domain decision AND separately scoped effect approval.
        Approve {
            /// Select the local operation to approve.
            #[arg(long, value_enum, default_value = "release")]
            selected: Selected,
            /// Expected candidate digest (sha256: followed by 64 lowercase hex digits).
            #[arg(long)]
            candidate_digest: String,
            /// Approval expiry, in milliseconds since the Unix epoch.
            #[arg(long)]
            expires_at_ms: u64,
            /// Record that the operator accepts this candidate.
            #[arg(long, required = true)]
            domain_accepted: bool,
            /// Approve the local filesystem effects of this operation.
            #[arg(long, required = true)]
            approve_local_effects: bool,
        },
        /// Submit the original selected plan, retaining its identity on unknown ack.
        Run {
            /// Select the approved local operation.
            #[arg(long, value_enum, default_value = "release")]
            selected: Selected,
            /// Seconds to observe the worker (0–300).
            #[arg(long, default_value_t = 10)]
            wait_seconds: u64,
        },
        /// Show the recorded decision and observed state without starting a worker.
        Inspect {
            /// Select the operation whose history to show.
            #[arg(long, value_enum, default_value = "release")]
            selected: Selected,
        },
        /// Continue the original runtime, never create another workflow identity.
        Resume {
            /// Select the operation to resume.
            #[arg(long, value_enum, default_value = "release")]
            selected: Selected,
            /// Original request ID.
            #[arg(long)]
            request: String,
            /// Expected digest of the current operation state.
            #[arg(long)]
            expected_state: String,
            /// Seconds to observe the resumed worker (0–300).
            #[arg(long, default_value_t = 10)]
            wait_seconds: u64,
        },
        /// Pause, resume or cancel the selected original operation.
        Control {
            /// Select the operation to control.
            #[arg(long, value_enum, default_value = "release")]
            selected: Selected,
            /// Control action on the original operation.
            #[arg(long, value_enum)]
            action: Control,
            /// Original request ID.
            #[arg(long)]
            request: String,
            /// Expected digest of the current operation state.
            #[arg(long)]
            expected_state: String,
        },
        /// Reconcile the original request with retained provider history.
        Reconcile {
            /// Select the operation whose history to reconcile.
            #[arg(long, value_enum, default_value = "release")]
            selected: Selected,
            /// Original request ID.
            #[arg(long)]
            request: String,
        },
        /// Keep exactly this retained worker/runtime alive for a bounded interval.
        Recover {
            /// Seconds to keep the original worker running (0–300).
            #[arg(long, default_value_t = 10)]
            wait_seconds: u64,
        },
        /// Bounded inspect-only stdio MCP attached to this same native enrollment.
        #[cfg(feature = "mcp")]
        Mcp,
    }
    #[derive(Debug, thiserror::Error)]
    #[error("{0}")]
    pub(super) struct InputError(String);

    fn input(path: &Path) -> Result<Vec<u8>, InputError> {
        let io = |e: std::io::Error| InputError(format!("{}: {e}", path.display()));
        let metadata = std::fs::symlink_metadata(path).map_err(io)?;
        if !metadata.is_file()
            || metadata.file_type().is_symlink()
            || metadata.len() > MAX_CANDIDATE as u64
        {
            return Err(InputError(format!(
                "{}: supply a regular file of at most {MAX_CANDIDATE} bytes",
                path.display()
            )));
        }
        let mut bytes = Vec::new();
        std::fs::File::open(path)
            .map_err(io)?
            .take(MAX_CANDIDATE as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(io)?;
        if bytes.len() > MAX_CANDIDATE {
            return Err(InputError(format!(
                "{}: input exceeds {MAX_CANDIDATE} bytes",
                path.display()
            )));
        }
        Ok(bytes)
    }
    fn binding(id: &str, format: &str, bytes: &[u8]) -> ArtifactBinding {
        ArtifactBinding {
            id: id.into(),
            format: format.into(),
            digest: Digest::from_bytes(bytes),
            bytes: bytes.len() as u64,
        }
    }
    fn digest(s: &str) -> Result<Digest, InputError> {
        Digest::parse(s).map_err(|_| {
            InputError(
                "invalid digest: expected sha256: followed by 64 lowercase hex digits".into(),
            )
        })
    }
    pub(super) fn run() -> Result<ExitCode, Box<dyn std::error::Error + Send + Sync>> {
        let a = match Args::try_parse() {
            Ok(args) => args,
            Err(error) => return Ok(super::usage(&error)),
        };
        let runtime = tokio::runtime::Runtime::new().map_err(|error| {
            InputError(format!(
                "cannot start runtime: {error}; check local thread and I/O resources"
            ))
        })?;
        let command = match a.command {
            Selection::Portable(super::Portable::Train {
                operation: super::Train::Round(command),
            }) => {
                let root = a
                    .state_dir
                    .or_else(|| std::env::var_os("CRITX_RELEASE_STATE_DIR").map(PathBuf::from));
                let database = a.database_url_file.or_else(|| {
                    std::env::var_os("CRITX_RELEASE_DATABASE_URL_FILE").map(PathBuf::from)
                });
                let response = runtime.block_on(Box::pin(
                    critx_workflow::native::release::train_host::TrainHost::execute(
                        root.zip(database)
                            .map(|(root, credential_file)| OperatorOptions {
                                root,
                                credential_file,
                            }),
                        &command,
                    ),
                ));
                return Ok(deliver(
                    &response.document,
                    u8::try_from(response.exit_code()).unwrap_or(2),
                ));
            }
            Selection::Portable(train) => return Ok(train.run()),
            Selection::Native(command) => command,
        };
        let options = OperatorOptions {
            root: a
                .state_dir
                .ok_or_else(|| InputError("supply --state-dir before the command".into()))?,
            credential_file: a.database_url_file.ok_or_else(|| {
                InputError("supply --database-url-file before the command".into())
            })?,
        };
        #[cfg(feature = "mcp")]
        if matches!(command, Command::Mcp) {
            let host = runtime.block_on(ReleaseHost::open(options))?;
            let inspector = critx_workflow::mcp::ReleaseInspection::new(host);
            return Ok(ExitCode::from(inspector.serve_stdio(runtime)));
        }
        runtime.block_on(run_native(options, command))
    }

    async fn run_native(
        options: OperatorOptions,
        command: Command,
    ) -> Result<ExitCode, Box<dyn std::error::Error + Send + Sync>> {
        if let Command::Bootstrap {
            destination,
            expires_at_ms,
        } = &command
        {
            ReleaseHost::bootstrap(options, destination.clone(), *expires_at_ms).await?;
            return Ok(deliver(
                r#"{"format":"critx-workflow.release-bootstrap/1","initialized":true}"#,
                0,
            ));
        }
        if let Command::Inspect { selected } = &command
            && let Some(view) = ReleaseHost::inspect_fresh(&options, (*selected).into())?
        {
            return Ok(deliver(view, 0));
        }
        let mut host = ReleaseHost::open(options).await?;
        match &command {
            Command::Run { selected, .. } => host.preflight((*selected).into(), None).await?,
            Command::Resume {
                selected,
                expected_state,
                ..
            }
            | Command::Control {
                selected,
                expected_state,
                ..
            } => {
                host.preflight((*selected).into(), Some(&digest(expected_state)?))
                    .await?;
            }
            Command::Reconcile { selected, request }
                if host.original_request((*selected).into())? != *request =>
            {
                return Err("original release request mismatch".into());
            }
            _ => {}
        }
        if matches!(
            &command,
            Command::Run { .. }
                | Command::Resume { .. }
                | Command::Control { .. }
                | Command::Reconcile { .. }
                | Command::Recover { .. }
        ) {
            host.start().await?;
        }
        let result = execute(&mut host, command).await?;
        host.shutdown().await?;
        Ok(deliver(serde_json::to_string_pretty(&result)?, 0))
    }

    async fn execute(
        host: &mut ReleaseHost,
        command: Command,
    ) -> Result<serde_json::Value, Box<dyn std::error::Error + Send + Sync>> {
        let result = match command {
            Command::Create {
                request,
                candidate,
                check,
                review,
            } => {
                let bytes = input(&candidate)?;
                let check_bytes = input(&check)?;
                let review_bytes = input(&review)?;
                let c = Candidate {
                    format: "critx-workflow.release-candidate/1".into(),
                    request,
                    artifact: binding("candidate", "application/octet-stream", &bytes),
                    bytes,
                    check: binding("recorded-check", "application/json", &check_bytes),
                    check_bytes,
                    review: binding("recorded-review", "application/json", &review_bytes),
                    review_bytes,
                };
                serde_json::json!({"candidate_digest":host.create(c)?,"build_executed_by_release_runtime":false})
            }
            Command::Approve {
                selected,
                candidate_digest,
                expires_at_ms,
                domain_accepted,
                approve_local_effects,
            } => {
                serde_json::json!({"plan_digest":host.approve(selected.into(),&digest(&candidate_digest)?,expires_at_ms,domain_accepted,approve_local_effects)?})
            }
            Command::Run {
                selected,
                wait_seconds,
            } => {
                host.submit(selected.into()).await?;
                host.wait(wait_seconds).await?;
                host.inspect(selected.into()).await?
            }
            Command::Inspect { selected } => host.inspect(selected.into()).await?,
            Command::Resume {
                selected,
                request,
                expected_state,
                wait_seconds,
            } => {
                host.control(
                    selected.into(),
                    &request,
                    ControlAction::Resume,
                    &digest(&expected_state)?,
                )
                .await?;
                host.wait(wait_seconds).await?;
                host.inspect(selected.into()).await?
            }
            Command::Control {
                selected,
                action,
                request,
                expected_state,
            } => {
                host.control(
                    selected.into(),
                    &request,
                    match action {
                        Control::Pause => ControlAction::Pause,
                        Control::Resume => ControlAction::Resume,
                        Control::Cancel => ControlAction::Cancel,
                    },
                    &digest(&expected_state)?,
                )
                .await?
            }
            Command::Reconcile { selected, request } => {
                host.reconcile(selected.into(), &request).await?
            }
            Command::Recover { wait_seconds } => {
                host.wait(wait_seconds).await?;
                serde_json::json!({"original_history_reopened":true,"replacement_submission":false})
            }
            Command::Bootstrap { .. } => unreachable!("bootstrap handled before open"),
            #[cfg(feature = "mcp")]
            Command::Mcp => unreachable!("MCP handled before worker activation"),
        };
        Ok(result)
    }

    #[test]
    fn command_input_errors_are_visible_but_driver_details_stay_private() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("candidate");
        assert!(super::diagnostic(&input(&file).unwrap_err()).contains("candidate"));
        std::fs::File::create(&file)
            .unwrap()
            .set_len(MAX_CANDIDATE as u64 + 1)
            .unwrap();
        assert!(super::diagnostic(&input(&file).unwrap_err()).contains(&MAX_CANDIDATE.to_string()));
        assert!(super::diagnostic(&digest("bad").unwrap_err()).contains("invalid digest"));
        assert!(
            !super::diagnostic(&std::io::Error::other("driver secret")).contains("driver secret")
        );
    }
}
#[cfg(all(feature = "durable-release", unix))]
fn diagnostic(error: &(dyn std::error::Error + 'static)) -> String {
    if let Some(input) = error.downcast_ref::<supported::InputError>() {
        input.to_string()
    } else if let Some(native) = error.downcast_ref::<critx_workflow::native::Error>() {
        format!("{native}; preserve original request and reconcile")
    } else if let Some(rendering) = error.downcast_ref::<regen_core::Error>() {
        format!(
            "rendering refused ({}); preserve original native state",
            rendering.code
        )
    } else {
        "native permission, identity, expected state, original history or bounded input unavailable; preserve original request and reconcile".into()
    }
}

fn main() -> ExitCode {
    stack::on_workflow_stack(run)
}

#[cfg(all(feature = "durable-release", unix))]
#[inline(never)]
fn run() -> ExitCode {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tracing_subscriber::fmt::{format, writer::MakeWriterExt};
    // Duroxide otherwise installs a stdout logger. Driver events can include
    // credentials and request bodies; expose severity and target, never fields.
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn"));
    let events = AtomicUsize::new(0);
    let writer = std::io::stderr.with_filter(move |_| {
        match events.fetch_add(1, Ordering::Relaxed) {
            0..32 => true,
            32 => {
                terminal::diagnostic("warning: release host omitted further driver events; inspect round status for the outcome");
                false
            }
            _ => false,
        }
    });
    if tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_ansi(false)
        .log_internal_errors(false)
        .fmt_fields(format::debug_fn(|out, field, _value| {
            if field.name() == "message" {
                write!(
                    out,
                    "release driver event; inspect the original round status"
                )
            } else {
                Ok(())
            }
        }))
        .with_writer(writer)
        .try_init()
        .is_err()
    {
        terminal::diagnostic(
            "critx-workflow-release: native diagnostic routing unavailable; check the runtime configuration",
        );
        return ExitCode::FAILURE;
    }
    match supported::run() {
        Ok(status) => status,
        Err(error) => {
            terminal::diagnostic(format_args!(
                "critx-workflow-release: {}",
                diagnostic(error.as_ref())
            ));
            ExitCode::FAILURE
        }
    }
}

#[cfg(not(all(feature = "durable-release", unix)))]
#[derive(clap::Parser)]
#[command(
    version,
    about = "Check a local combined release candidate; publishes nothing."
)]
struct Release {
    #[command(subcommand)]
    command: Portable,
}
#[derive(clap::Subcommand)]
enum Portable {
    /// Prepare, run or observe a release.
    Train {
        #[command(subcommand)]
        operation: Train,
    },
}
#[derive(clap::Subcommand)]
enum Train {
    #[command(flatten)]
    Local(critx_workflow::lifecycle::train::Operation),
    #[command(flatten)]
    Round(RoundCommand),
}
#[cfg(all(feature = "durable-release", unix))]
use critx_workflow::native::release::command::RoundCommand;
#[cfg(not(all(feature = "durable-release", unix)))]
#[path = "../native/release/command.rs"]
mod command;
#[cfg(not(all(feature = "durable-release", unix)))]
use command::RoundCommand;

#[cfg(not(all(feature = "durable-release", unix)))]
#[inline(never)]
fn run() -> ExitCode {
    use clap::Parser;
    match Release::try_parse() {
        Ok(args) => args.command.run(),
        Err(error) => usage(&error),
    }
}
impl Portable {
    fn run(self) -> ExitCode {
        let Self::Train { operation } = self;
        let operation = match operation {
            Train::Local(op) => op,
            Train::Round(command) => {
                let detail = "use a Linux or macOS installation built with durable-release";
                return deliver(
                    serde_json::json!({"ok":false,"command":command.name(),"error":{"code":"unsupported_host","message":detail,"where":command.round(),"next":{"action":"needs_operator","detail":detail}}}),
                    2,
                );
            }
        };
        match operation.execute() {
            Ok(answer) => deliver(answer, 0),
            Err(error) => {
                terminal::diagnostic(format_args!("train: {error}"));
                ExitCode::from(2)
            }
        }
    }
}
