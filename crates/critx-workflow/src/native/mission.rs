//! Operator commands for a single enrolled workstation history.
mod activities;
mod control;

use super::{
    custody::{self, Custody},
    decode,
};
use clap::{Args, Subcommand};
use critx_duroxide::{
    EngineeringMissionHost, Error, MissionCursor, SqliteProvider, SqliteSelection,
    engineering::{self, DelegateReceipt, MissionIntent, MissionStep, StageReceipt},
    mission,
};
use critx_wire::Digest;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const LIMIT: usize = 512 * 1024;

#[derive(Debug, Args)]
pub struct Options {
    /// Absolute database path in a private directory.
    #[arg(long, global = true)]
    sqlite: Option<String>,
    #[command(subcommand)]
    action: Action,
}

#[derive(Debug, Subcommand)]
enum Action {
    /// Create a new journal and enroll its independent history binding.
    Bootstrap,
    /// Compute the identifier for a linked Git worktree.
    Worktree { path: PathBuf },
    /// Run until interrupted, or drain through one request.
    Worker {
        /// Local JSON registrations for the catalog, delegate and context archive.
        #[arg(long)]
        registry: Option<PathBuf>,
        #[arg(long, default_value_t = 1)]
        concurrency: u16,
        #[arg(long, default_value_t = 5000)]
        grace_ms: u64,
        #[arg(long)]
        until: Option<String>,
    },
    #[command(flatten)]
    Control(Control),
}

#[derive(Debug, Clone, Subcommand, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
enum Control {
    /// Submit a mission, verify-campaign, delegated-work or context-compact plan.
    Submit {
        #[arg(long)]
        request: String,
        #[arg(long,value_parser=read_plan,value_name="JSON")]
        plan: MissionIntent,
    },
    Status {
        request: String,
    },
    Wait {
        request: String,
        #[arg(long,default_value_t=300,value_parser=clap::value_parser!(u64).range(1..=86400))]
        seconds: u64,
    },
    Watch {
        request: String,
        #[arg(long, default_value_t = 0)]
        after: u64,
    },
    Receipt {
        request: String,
        key: Digest,
    },
    Branch {
        request: String,
        #[arg(long)]
        checkpoint: Digest,
        #[arg(long)]
        new_request: String,
        #[arg(long)]
        worktree: PathBuf,
    },
    Steer {
        request: String,
        #[arg(long)]
        direction: Digest,
    },
    Wake {
        request: String,
        #[arg(long)]
        key: Digest,
        #[arg(long)]
        revision: u64,
    },
    Cancel {
        request: String,
    },
    Reconcile {
        request: String,
        #[arg(long, requires = "receipt")]
        fence: Option<Digest>,
        #[arg(long,requires="fence",value_parser=read_receipt,value_name="JSON")]
        receipt: Option<Resolution>,
    },
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(untagged)]
enum Resolution {
    Stage(StageReceipt),
    Runner(Box<critx_runners::engine::StageReceipt>),
    Delegate(DelegateReceipt),
}

fn read(path: &Path) -> Result<Vec<u8>> {
    let meta = fs::metadata(path)?;
    if !meta.is_file() || meta.len() > LIMIT as u64 {
        return Err("expected regular file up to 512 KiB".into());
    }
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(LIMIT as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > LIMIT {
        return Err("file exceeds 512 KiB".into());
    }
    Ok(bytes)
}
fn read_receipt(path: &str) -> std::result::Result<Resolution, String> {
    read(Path::new(path))
        .and_then(|b| Ok(decode(&b, LIMIT)?))
        .map_err(|e| e.to_string())
}
fn read_plan(path: &str) -> std::result::Result<MissionIntent, String> {
    plan(Path::new(path)).map_err(|e| e.to_string())
}
fn plan(path: &Path) -> Result<MissionIntent> {
    let mut value: Value = decode(&read(path)?, LIMIT)?;
    let fields = value
        .as_object_mut()
        .ok_or("expected mission JSON object")?;
    if let Some(format) = fields.remove("format") {
        let name = format.as_str().ok_or("expected mission format string")?;
        if name != mission::MISSION {
            let body = fields.remove("step").ok_or("expected single step")?;
            let step = match name {
                engineering::VERIFY => MissionStep::VerifyCampaign(serde_json::from_value(body)?),
                engineering::DELEGATE => MissionStep::DelegatedWork(serde_json::from_value(body)?),
                engineering::COMPACT => MissionStep::ContextCompact(serde_json::from_value(body)?),
                _ => return Err("unknown engineering plan format".into()),
            };
            if fields.insert("steps".into(), json!([step])).is_some() {
                return Err("duplicate mission steps".into());
            }
        }
    }
    Ok(serde_json::from_value(value)?)
}

impl Control {
    fn request(&self) -> &str {
        match self {
            Self::Submit { request, .. }
            | Self::Status { request }
            | Self::Wait { request, .. }
            | Self::Watch { request, .. }
            | Self::Receipt { request, .. }
            | Self::Branch { request, .. }
            | Self::Steer { request, .. }
            | Self::Wake { request, .. }
            | Self::Cancel { request }
            | Self::Reconcile { request, .. } => request,
        }
    }
    async fn apply(&self, host: &EngineeringMissionHost, private: &Path) -> Result<Value> {
        if let Self::Submit { request, plan } = self {
            return Ok(json!(host.submit(request, plan)?));
        }
        let h = host.handle(self.request())?;
        match self {
            Self::Submit { .. } => return Err(Error::Conflict.into()),
            Self::Status { .. } => {}
            Self::Wait { seconds, .. } => {
                let status =
                    tokio::time::timeout(Duration::from_secs(*seconds), host.wait(&h)).await??;
                return Ok(json!({"handle":h,"status":status}));
            }
            Self::Watch { after, .. } => return Ok(json!(host.watch(&h, MissionCursor(*after))?)),
            Self::Receipt { key, .. } => return Ok(decode(&host.receipt(&h, key)?, LIMIT)?),
            Self::Branch {
                checkpoint,
                new_request,
                worktree,
                ..
            } => return Ok(json!(host.branch(&h, checkpoint, new_request, worktree)?)),
            Self::Steer { direction, .. } => host.steer(&h, direction)?,
            Self::Wake { key, revision, .. } => host.wake(&h, key, *revision)?,
            Self::Cancel { .. } => host.cancel(&h)?,
            Self::Reconcile { fence, receipt, .. } => match (fence, receipt) {
                (Some(key), Some(Resolution::Stage(r))) if key == &r.fence => {
                    if r.verdict != engineering::Verdict::Refused
                        && activities::reopen(private, key)?.0 != *r
                    {
                        return Err(Error::Conflict.into());
                    }
                    host.reconcile_attempt(&h, key, r)?;
                }
                (Some(key), Some(Resolution::Runner(r))) => {
                    let (compact, recorded) = activities::reopen(private, key)?;
                    if *r != recorded {
                        return Err(Error::Conflict.into());
                    }
                    host.reconcile_attempt(&h, key, &compact)?;
                }
                (Some(key), Some(Resolution::Delegate(r))) if key == &r.fence => {
                    host.reconcile_delegate(&h, r)?;
                }
                (None, None) => {
                    host.reconcile(&h)?;
                }
                _ => return Err(Error::Conflict.into()),
            },
        }
        Ok(json!({"handle":h,"status":host.status(&h)?}))
    }
}

/// # Errors
/// Refuses malformed files, conflicting histories and unresolved worker operations.
pub fn run(mut options: Options) -> Result<Value> {
    if let Action::Worktree { path } = &options.action {
        return Ok(json!({"worktree":mission::worktree_id(path)?}));
    }
    let path = options
        .sqlite
        .ok_or("mission requires --sqlite /absolute/path.db")?;
    let path = Path::new(path.strip_prefix("sqlite://").unwrap_or(&path));
    let create = matches!(options.action, Action::Bootstrap);
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or("expected database name")?;
    let root = Custody::open(
        path.parent().ok_or("expected private database directory")?,
        create,
    )?;
    let sidecar = format!("{name}.history");
    let history = if create {
        custody::random()?
    } else {
        root.load(&sidecar, 128)?
    };
    let selection = SqliteSelection::new(
        path,
        "critx_workstation".into(),
        Digest::from_bytes(path.as_os_str().as_encoded_bytes()),
        history.clone(),
        "engineering".into(),
        "missions".into(),
    )?;
    if create {
        if path.try_exists()? {
            return Err(Error::Conflict.into());
        }
        root.save(&sidecar, &history, false)?;
        SqliteProvider::bootstrap(selection)?;
        return Ok(json!({"history":history}));
    }
    if let Action::Control(Control::Branch { worktree, .. }) = &mut options.action {
        *worktree = worktree.canonicalize()?;
    }
    let socket = root.root.join(format!("{name}.sock"));
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(dispatch(selection, &socket, history, options.action))
}

async fn dispatch(
    selection: SqliteSelection,
    socket: &Path,
    history: Digest,
    action: Action,
) -> Result<Value> {
    let store = match SqliteProvider::open(selection) {
        Ok(db) => db,
        Err(Error::Busy) => match action {
            Action::Control(command) => return control::send(socket, &history, &command).await,
            _ => return Err(Error::Busy.into()),
        },
        Err(e) => return Err(e.into()),
    };
    let host = EngineeringMissionHost::new(Arc::new(store));
    let private = socket.parent().ok_or(Error::Storage)?;
    match action {
        Action::Worker {
            registry,
            concurrency,
            grace_ms,
            until,
        } => {
            let native = activities::open(registry.as_deref(), private)?;
            control::serve(
                socket,
                history,
                &host,
                native,
                concurrency,
                grace_ms,
                until.as_deref(),
            )
            .await
        }
        Action::Control(command) => {
            if let Control::Wait { request, .. } = &command {
                let status = host.status(&host.handle(request)?)?;
                if !status.terminal() && status != critx_duroxide::MissionStatus::HeldUnknown {
                    return Err(
                        "no active worker for this history. Run mission worker --until REQUEST"
                            .into(),
                    );
                }
            }
            command.apply(&host, private).await
        }
        _ => Err(Error::Invalid("mission command").into()),
    }
}

#[test]
fn missing_workstation_database_never_replaces_enrolled_history() -> Result<()> {
    let private = super::release::private_tempdir()?;
    let path = private.path().join("work.db");
    let options = |action| Options {
        sqlite: Some(path.display().to_string()),
        action,
    };
    run(options(Action::Bootstrap))?;
    let history = private.path().join("work.db.history");
    let original = fs::read(&history)?;
    fs::remove_file(&path)?;
    assert!(
        run(options(Action::Control(Control::Status {
            request: "old".into()
        })))
        .is_err()
    );
    assert!(run(options(Action::Bootstrap)).is_err());
    assert_eq!(fs::read(history)?, original);
    assert!(!path.exists());
    Ok(())
}
