//! Local operator dispatch, independent of lifecycle operations and MCP.
macro_rules! table_line {
    ($($arg:tt)+) => {
        critx_workflow::terminal::output(critx_workflow::terminal::line(format_args!($($arg)+)))?
    };
}

mod process;
mod state;
mod table;
mod worker;

use clap::{Args, Subcommand};
use sha2::{Digest, Sha256};
use std::{
    env,
    path::{Path, PathBuf},
};
use table::{Agent, Speed, Table};

type Result<T, E = Box<dyn std::error::Error>> = std::result::Result<T, E>;

#[derive(Debug, Args)]
pub(super) struct Delegate {
    #[arg(
        long,
        global = true,
        value_name = "FILE",
        help = "Trusted role table (otherwise CRITX_DELEGATION_CONFIG)"
    )]
    config: Option<PathBuf>,
    /// Calling harness, independent of the worker assigned to a role.
    #[arg(long, global = true)]
    host: Option<Agent>,
    /// Select a preset for this invocation; auto bypasses the saved pin.
    #[arg(long, global = true, value_name = "NAME|auto")]
    preset: Option<String>,
    #[command(subcommand)]
    action: Action,
}

#[derive(Debug, Subcommand)]
enum Action {
    /// Show effective roles without starting a worker.
    Roles,
    /// List presets, save one for this host, or clear the pin with auto.
    Models {
        #[arg(value_name = "NAME|auto")]
        name: Option<String>,
    },
    /// Launch a worker on a copied brief and wait for its exit.
    Run(Run),
    /// Show recent runs, oldest first.
    List {
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
    /// Show one run record by unique name or substring.
    Status { run: String },
}

#[derive(Debug, Args)]
struct Run {
    role: String,
    /// Markdown task, inputs and expected result.
    #[arg(long, value_name = "FILE")]
    brief: PathBuf,
    /// Worker row from repo-graph partition. Execute in a private projection.
    #[arg(long)]
    fence: Option<PathBuf>,
    /// Working directory; writes require a linked worktree under a write root.
    #[arg(long, default_value = ".", value_name = "DIR")]
    cwd: PathBuf,
    #[arg(long, value_name = "ID")]
    model: Option<String>,
    #[arg(long, value_name = "LEVEL")]
    effort: Option<String>,
    /// GPT service tier, overriding `CRITX_DELEGATION_SPEED` and the role table.
    #[arg(long, value_name = "MODE")]
    speed: Option<Speed>,
    /// Positive duration in seconds, minutes or hours (e.g. 10m).
    #[arg(long, value_name = "T")]
    max_time: Option<String>,
    /// Short run name (default: brief file stem).
    #[arg(long)]
    name: Option<String>,
}

struct Selection {
    config: PathBuf,
    config_sha256: String,
    host: Agent,
    host_source: &'static str,
    preset: String,
    preset_source: &'static str,
}

fn variable(key: &str) -> Result<Option<String>> {
    match env::var(key) {
        Ok(value) if !value.trim().is_empty() => Ok(Some(value)),
        Err(env::VarError::NotPresent) => Ok(None),
        _ => Err(format!("set {key} to a nonempty UTF-8 value or unset it").into()),
    }
}

fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

impl Delegate {
    #[tokio::main(flavor = "current_thread")]
    pub(super) async fn execute(self, root: &Path) -> Result<u8> {
        let config = match self.config {
            Some(path) => path,
            None => variable("CRITX_DELEGATION_CONFIG")?
                .ok_or("pass --config FILE or set CRITX_DELEGATION_CONFIG")?
                .into(),
        };
        let config = config
            .canonicalize()
            .map_err(|e| format!("config {}: {e}", config.display()))?;
        let bytes = state::read(&config, 1024 * 1024)?;
        let mut table = Table::parse(&bytes).map_err(|e| format!("{}: {e}", config.display()))?;
        if matches!(self.action, Action::Roles | Action::Run(_)) {
            table.set_runtime(Speed::from_env()?, table::ClaudeProxyEnv::from_env());
        }
        let state = state::State::open(root, &table.defaults)?;
        // Recorded runs do not depend on today's host or the validity of an old pin.
        let change = match &self.action {
            Action::List { limit } => return state.history(None, *limit).map(|()| 0),
            Action::Status { run } => return state.history(Some(run), 1).map(|()| 0),
            Action::Models { name } => name.as_deref(),
            Action::Roles | Action::Run(_) => None,
        };
        let (host, host_source) = table::host(self.host, table.defaults.host)?;
        let profile = table.select(host)?;
        let pin = state.pin(&config, host)?;
        let (preset, preset_source) =
            Self::select_preset(self.preset, change, host, &profile, &pin)?;
        let overrides = profile.presets.get(&preset).ok_or("missing preset")?;
        let selection = Selection {
            config,
            config_sha256: digest(&bytes),
            host,
            host_source,
            preset,
            preset_source,
        };
        if let Action::Run(args) = &self.action {
            let role = table.resolve(&args.role, overrides.get(&args.role), Some(args))?;
            return worker::run(args, role, &table.defaults, &selection, &state).await;
        }
        if let Some(name) = change {
            state.set_pin(&pin, name).await?;
        }
        table_line!("# {}", selection.config.display());
        table_line!(
            "# host={} host_source={host_source} preset={} source={preset_source}",
            host.name(),
            selection.preset
        );
        if matches!(self.action, Action::Roles) {
            for (name, base) in &table.roles {
                let role = table.resolve(name, overrides.get(name), None)?;
                table_line!(
                    "{name:18} {:6} {:34} {:7} {:5} {:8} {:9} {}",
                    role.agent.name(),
                    role.target(),
                    role.effort,
                    role.access,
                    if role.isolated { "isolated" } else { "context" },
                    role.speed.map_or("-", Speed::name),
                    base.summary.as_deref().unwrap_or_default()
                );
            }
        } else {
            if let Some(name) = change {
                table_line!("# pin={name}");
            }
            for name in profile.presets.keys() {
                table_line!(
                    "{} {name}{}",
                    if *name == selection.preset { "*" } else { " " },
                    if *name == profile.default {
                        " (default)"
                    } else {
                        ""
                    }
                );
            }
        }
        Ok(0)
    }

    fn select_preset(
        requested: Option<String>,
        change: Option<&str>,
        host: Agent,
        profile: &table::Host,
        pin: &Path,
    ) -> Result<(String, &'static str)> {
        let check = |s: &str| -> Result<()> {
            if s != "auto" && !profile.presets.contains_key(s) {
                return Err(format!(
                    "unknown {} preset {s:?}; choose from {} or use auto",
                    host.name(),
                    profile
                        .presets
                        .keys()
                        .cloned()
                        .collect::<Vec<_>>()
                        .join(", ")
                )
                .into());
            }
            Ok(())
        };
        if let Some(name) = change {
            check(name)?;
        }
        let (mut preset, source) = if let Some(value) = requested {
            (value, "cli")
        } else if let Some(value) = variable("CRITX_DELEGATION_PRESET")? {
            (value, "env")
        } else if let Some(name) = change {
            (name.into(), if name == "auto" { "default" } else { "pin" })
        } else if pin.try_exists()? {
            let saved = String::from_utf8(state::read(pin, 128)?)?;
            if saved == "auto" {
                return Err("invalid pin; clear with delegate models auto".into());
            }
            (saved, "pin")
        } else {
            (profile.default.clone(), "default")
        };
        check(&preset)?;
        if preset == "auto" {
            preset.clone_from(&profile.default);
        }
        Ok((preset, source))
    }
}
