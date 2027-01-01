// SPDX-License-Identifier: Apache-2.0

#[path = "roles.rs"]
mod roles;
use regen_core::{Error, Result, sha256};
use roles::Route;
pub use roles::Speed;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
    fs::{self, File},
    io::Read,
    path::{Path, PathBuf},
};

/// Host-owned stdio configuration. HTTP carries only the opt-in flag and server names.
#[derive(Debug, Clone, Serialize)]
pub struct McpServerSpec {
    pub name: String,
    pub command: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
}

impl McpServerSpec {
    pub(crate) fn acp(&self) -> serde_json::Value {
        let env: Vec<_> = self
            .env
            .iter()
            .map(|(name, value)| serde_json::json!({"name":name,"value":value}))
            .collect();
        serde_json::json!({"name":self.name,"command":self.command,"args":self.args,"env":env})
    }
}

/// Names admitted by both the stdio host and ACP notification handling.
/// The host separately checks arguments of tools that multiplex actions.
#[must_use]
pub fn read_tool(server: &str, name: &str) -> bool {
    match server {
        "regen" => matches!(
            name,
            "regen_capabilities"
                | "regen_convert"
                | "regen_rules"
                | "regen_measure"
                | "regen_measure_set"
                | "regen_trace"
                | "regen_model"
                | "regen_map"
                | "regen_source_index"
        ),
        "critx-workflow" => crate::mcp::read_tool(name),
        "critx-cert" => matches!(name, "critx_cert_capabilities" | "critx_cert_evaluate"),
        _ => false,
    }
}

/// Apply the same read-only action filter before execution and when answering ACP permission requests.
#[must_use]
pub fn read_request(server: &str, name: &str, args: &serde_json::Value) -> bool {
    if server == "critx-workflow" {
        return crate::mcp::read_request(name, args.as_object().unwrap_or(&serde_json::Map::new()));
    }
    read_tool(server, name)
}

const MAX_TABLE_BYTES: u64 = 64 << 10;
const CUSTOM: &str = "custom";
const DEFAULT: &str = "default";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Adapter {
    Omp,
    Claude,
    Agy,
    Vibe,
    Codex,
    Pi,
    Acp,
    #[serde(skip_deserializing)]
    Legacy,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Selection {
    pub harness: String,
    pub model: String,
    pub effort: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speed: Option<Speed>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ModelSettings {
    pub(super) id: String,
    pub(super) label: String,
    pub(super) efforts: Vec<String>,
    pub(super) default_effort: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct HarnessSettings {
    pub(super) id: String,
    pub(super) enabled: bool,
    pub(super) models: Vec<ModelSettings>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    #[serde(default)]
    pub enable_mcp: bool,
    pub(super) harnesses: Vec<HarnessSettings>,
    pub defaults: Option<Selection>,
}

#[derive(Debug, Clone, Serialize)]
struct CommandSpec {
    adapter: Adapter,
    command: String,
    args: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    route: Option<Route>,
}

#[derive(Debug, Clone)]
pub struct Config {
    pub(crate) servers: Vec<McpServerSpec>,
    commands: BTreeMap<String, CommandSpec>,
    pub settings: Settings,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Table<S, H> {
    #[serde(default)]
    enable_mcp: bool,
    defaults: Option<S>,
    #[serde(default = "Vec::new")]
    harnesses: Vec<H>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Entry<S, A, M> {
    id: S,
    adapter: Adapter,
    command: S,
    #[serde(default)]
    args: A,
    #[serde(default = "enabled")]
    enabled: bool,
    #[serde(default)]
    models: M,
}

fn enabled() -> bool {
    true
}

const BUILT_INS: &str = r#"
[[harnesses]]
id = "agy"
adapter = "agy"
command = "agy"
args = ["acp", "--include-default-customizations=false"]

[[harnesses.models]]
id = "gemini-4-neon-xhigh"
label = "Gemini 4 Neon Xhigh"
efforts = ["xhigh"]
default_effort = "xhigh"

[[harnesses.models]]
id = "gemini-4-neon-high"
label = "Gemini 4 Neon High"
efforts = ["high"]
default_effort = "high"

[[harnesses.models]]
id = "gemini-4-carbon-high"
label = "Gemini 4 Carbon High"
efforts = ["high"]
default_effort = "high"

[[harnesses.models]]
id = "gemini-4-neon"
label = "Gemini 4 Neon"
efforts = ["low", "medium", "high", "xhigh"]
default_effort = "xhigh"

[[harnesses]]
id = "omp"
adapter = "omp"
command = "omp"

[[harnesses.models]]
id = "openai-codex/gpt-6.3-astra"
label = "GPT 6.3 Astra"
efforts = ["off", "low", "medium", "high", "xhigh", "max"]
default_effort = "high"

[[harnesses.models]]
id = "mistral/mistral-5-0-flash"
label = "Mistral 5.0 Flash"
efforts = ["off", "low", "medium", "high", "max"]
default_effort = "high"

[[harnesses.models]]
id = "openai-codex/gpt-6-sol"
label = "GPT 6 Sol"
efforts = ["off", "low", "medium", "high", "xhigh", "max"]
default_effort = "high"

[[harnesses.models]]
id = "openai-codex/gpt-6-luna"
label = "GPT 6 Luna"
efforts = ["off", "low", "medium", "high", "xhigh", "max"]
default_effort = "high"

[[harnesses]]
id = "vibe"
adapter = "vibe"
command = "vibe-acp"

[[harnesses.models]]
id = "mistral-5-0-flash"
label = "Mistral 5.0 Flash"
efforts = ["low", "medium", "high", "max"]
default_effort = "high"

[[harnesses]]
id = "codex"
adapter = "codex"
command = "codex-acp"

[[harnesses.models]]
id = "gpt-6.3-astra"
label = "GPT 6.3 Astra"
efforts = ["low", "medium", "high", "xhigh", "max"]
default_effort = "high"

[[harnesses.models]]
id = "gpt-6-sol"
label = "GPT 6 Sol"
efforts = ["low", "medium", "high", "xhigh", "max"]
default_effort = "high"

[[harnesses.models]]
id = "gpt-6-luna"
label = "GPT 6 Luna"
efforts = ["low", "medium", "high", "xhigh", "max"]
default_effort = "high"

[[harnesses]]
id = "pi"
adapter = "pi"
command = "pi"

[[harnesses.models]]
id = "gpt-6.3-astra"
label = "GPT 6.3 Astra"
efforts = ["off", "minimal", "low", "medium", "high", "xhigh"]
default_effort = "high"

[[harnesses.models]]
id = "gpt-6-sol"
label = "GPT 6 Sol"
efforts = ["off", "minimal", "low", "medium", "high", "xhigh"]
default_effort = "high"

[[harnesses.models]]
id = "gpt-6-luna"
label = "GPT 6 Luna"
efforts = ["off", "minimal", "low", "medium", "high", "xhigh"]
default_effort = "high"

[[harnesses]]
id = "claude"
adapter = "claude"
command = "claude-agent-acp"

[[harnesses.models]]
id = "claude-opus-5-5"
label = "Claude Opus 5.5"
efforts = ["low", "medium", "high", "xhigh", "max"]
default_effort = "high"

[[harnesses.models]]
id = "claude-sonnet-5-5"
label = "Claude Sonnet 5.5"
efforts = ["low", "medium", "high", "xhigh", "max"]
default_effort = "high"
"#;

fn default_selection(
    settings: &[HarnessSettings],
    commands: &BTreeMap<String, CommandSpec>,
    resolve: impl Fn(&str) -> Option<OsString>,
) -> Option<Selection> {
    let mut enabled = settings
        .iter()
        .filter(|h| h.enabled && !h.models.is_empty());
    let first = enabled.clone().next();
    enabled
        .find(|h| {
            commands.get(&h.id).is_some_and(|c| {
                resolve(&c.command).is_some()
                    || fallback(c.adapter, &c.command).is_some_and(|cli| resolve(cli).is_some())
            })
        })
        .or(first)
        .and_then(|harness| {
            harness.models.first().map(|model| Selection {
                speed: None,
                harness: harness.id.clone(),
                model: model.id.clone(),
                effort: model.default_effort.clone(),
            })
        })
}

impl Config {
    pub fn load(file: Option<&str>, command: Option<&str>) -> Result<Self> {
        match (file, command) {
            (Some(_), Some(_)) => Err(config_error(
                "--agents and --agent-command are mutually exclusive.",
            )),
            (Some(path), None) => {
                let mut bytes = Vec::new();
                let read_error =
                    |error| config_error(format!("Cannot read the ACP agent table: {error}."));
                if !fs::metadata(path).map_err(read_error)?.is_file() {
                    return Err(config_error("The ACP agent table must be a regular file."));
                }
                File::open(path)
                    .and_then(|file| file.take(MAX_TABLE_BYTES + 1).read_to_end(&mut bytes))
                    .map_err(read_error)?;
                if bytes.len() as u64 > MAX_TABLE_BYTES {
                    return Err(Error::limit("The ACP agent table exceeds 64 KiB."));
                }
                Self::parse(
                    std::str::from_utf8(&bytes)
                        .map_err(|_| config_error("The ACP agent table must be UTF-8."))?,
                )
            }
            (None, Some(command)) if command.trim().is_empty() => Ok(Self {
                servers: Vec::new(),
                commands: BTreeMap::new(),
                settings: Settings {
                    enable_mcp: false,
                    harnesses: Vec::new(),
                    defaults: None,
                },
            }),
            (None, Some(command)) => Self::legacy(command),
            (None, None) => Self::parse(BUILT_INS),
        }
    }

    fn parse(text: &str) -> Result<Self> {
        Self::parse_with(text, resolve_program)
    }

    fn parse_with(text: &str, resolve: impl Fn(&str) -> Option<OsString>) -> Result<Self> {
        let Table {
            enable_mcp,
            mut defaults,
            harnesses,
        }: Table<Selection, Entry<String, Vec<String>, Vec<ModelSettings>>> = toml::from_str(text)
            .map_err(|error| config_error(format!("Invalid ACP agent table: {error}.")))?;
        if harnesses.len() > 32 {
            return Err(Error::limit(
                "The ACP agent table contains more than 32 harnesses.",
            ));
        }
        let mut commands = BTreeMap::new();
        let mut settings = Vec::with_capacity(harnesses.len());
        for Entry {
            id,
            adapter,
            command,
            args,
            enabled,
            models,
        } in harnesses
        {
            let bytes = id.as_bytes();
            if !(1..=64).contains(&bytes.len())
                || !bytes.first().is_some_and(u8::is_ascii_alphanumeric)
                || bytes
                    .iter()
                    .any(|&b| !(b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.')))
            {
                return Err(config_error(
                    "An ACP harness ID must be an ASCII identifier (1–64 bytes).",
                ));
            }
            validate_command(&command, &args)?;
            if matches!(adapter, Adapter::Omp | Adapter::Pi)
                && args.iter().any(|arg| {
                    let flag = arg.split('=').next().unwrap_or_default();
                    matches!(
                        flag,
                        "--" | "--only-mcp"
                            | "--mcp-config"
                            | "--tools"
                            | "--model"
                            | "--thinking"
                            | "--mode"
                            | "--extension"
                    ) || (flag.starts_with("-e") && !flag.starts_with("--"))
                })
            {
                return Err(config_error(
                    "Leave mode, model, effort and tooling flags to Review Studio for omp and pi.",
                ));
            }
            if commands
                .insert(
                    id.clone(),
                    CommandSpec {
                        adapter,
                        route: None,
                        command,
                        args,
                    },
                )
                .is_some()
            {
                return Err(config_error(format!("Duplicate ACP harness ID: {id}.")));
            }
            settings.push(HarnessSettings {
                id,
                enabled,
                models,
            });
        }
        if defaults.is_none() {
            defaults = default_selection(&settings, &commands, resolve);
        }
        let config = Self {
            servers: Vec::new(),
            commands,
            settings: Settings {
                enable_mcp,
                harnesses: settings,
                defaults,
            },
        };
        config.validate(&config.settings)?;
        Ok(config)
    }

    fn legacy(command: &str) -> Result<Self> {
        let words = shell_words::split(command).map_err(|_| {
            Error::invalid("acp_command", "Invalid quoting in the ACP agent command.")
        })?;
        let mut words = words.into_iter();
        let command = words.next().unwrap_or_default();
        let args: Vec<_> = words.collect();
        validate_command(&command, &args)?;
        Ok(Self {
            servers: Vec::new(),
            commands: BTreeMap::from([(
                CUSTOM.into(),
                CommandSpec {
                    adapter: Adapter::Legacy,
                    route: None,
                    command,
                    args,
                },
            )]),
            settings: Settings {
                enable_mcp: false,
                harnesses: vec![HarnessSettings {
                    id: CUSTOM.into(),
                    enabled: true,
                    models: vec![ModelSettings {
                        id: DEFAULT.into(),
                        label: "Default".into(),
                        efforts: vec![DEFAULT.into()],
                        default_effort: DEFAULT.into(),
                    }],
                }],
                defaults: Some(Selection {
                    speed: None,
                    harness: CUSTOM.into(),
                    model: DEFAULT.into(),
                    effort: DEFAULT.into(),
                }),
            },
        })
    }

    pub(super) fn scope(&self) -> String {
        // The sorted catalog binds only harness IDs and trusted launch fields.
        let commands = serde_json::to_vec(&self.commands).unwrap_or_default();
        if self.servers.is_empty() {
            return sha256(&commands);
        }
        sha256(&serde_json::to_vec(&(commands, &self.servers)).unwrap_or_default())
    }

    pub(super) fn is_legacy(&self) -> bool {
        self.commands
            .get(CUSTOM)
            .is_some_and(|command| command.adapter == Adapter::Legacy)
    }

    pub(super) fn validate(&self, settings: &Settings) -> Result<()> {
        if self.is_legacy() && settings != &self.settings {
            return Err(config_error(
                "The --agent-command shortcut uses fixed settings.",
            ));
        }
        let mut harness_ids = BTreeSet::new();
        if settings.harnesses.len() != self.commands.len() {
            return Err(config_error(
                "Agent settings must list the configured ACP harnesses.",
            ));
        }
        for harness in &settings.harnesses {
            if !self.commands.contains_key(&harness.id) || !harness_ids.insert(&harness.id) {
                return Err(config_error(
                    "Agent settings contain an unknown or duplicate ACP harness.",
                ));
            }
            if self
                .commands
                .get(&harness.id)
                .is_some_and(|c| c.route.is_some())
                && !self.settings.harnesses.contains(harness)
            {
                return Err(config_error("Use the role settings from delegation.toml."));
            }
            if harness.models.len() > 64 {
                return Err(Error::limit("An ACP harness may expose at most 64 models."));
            }
            let mut model_ids = BTreeSet::new();
            for model in &harness.models {
                if !line(&model.id, 256) || !line(&model.label, 256) || !model_ids.insert(&model.id)
                {
                    return Err(config_error(format!(
                        "ACP harness {} needs unique model IDs and nonempty model labels.",
                        harness.id
                    )));
                }
                if model.efforts.len() > 16
                    || !model.efforts.contains(&model.default_effort)
                    || !model.efforts.iter().enumerate().all(|(index, effort)| {
                        line(effort, 64) && !model.efforts[..index].contains(effort)
                    })
                {
                    return Err(config_error(format!(
                        "ACP model {} needs unique efforts and a default from that list.",
                        model.id
                    )));
                }
            }
        }
        if let Some(selection) = &settings.defaults {
            self.selection_command(settings, selection)?;
        } else if settings
            .harnesses
            .iter()
            .any(|harness| harness.enabled && !harness.models.is_empty())
        {
            return Err(config_error(
                "Agent settings need a default when an enabled ACP model is available.",
            ));
        }
        Ok(())
    }

    fn enabled_harness<'a>(
        &self,
        settings: &'a Settings,
        id: &str,
    ) -> Result<(&CommandSpec, &'a HarnessSettings)> {
        let command = self
            .commands
            .get(id)
            .ok_or_else(|| config_error("The requested ACP harness is not configured."))?;
        let harness = settings
            .harnesses
            .iter()
            .find(|harness| harness.id == id && harness.enabled)
            .ok_or_else(|| config_error("The requested ACP harness is not enabled."))?;
        Ok((command, harness))
    }

    fn selection_command(
        &self,
        settings: &Settings,
        selection: &Selection,
    ) -> Result<&CommandSpec> {
        let (command, harness) = self.enabled_harness(settings, &selection.harness)?;
        if (command.adapter == Adapter::Legacy
            && (selection.model != DEFAULT || selection.effort != DEFAULT))
            || !harness.models.iter().any(|model| {
                model.id == selection.model && model.efforts.contains(&selection.effort)
            })
        {
            return Err(config_error(
                "The requested model and effort are not exposed by this ACP harness.",
            ));
        }
        if command.route.is_some() {
            if !self.settings.harnesses.iter().any(|h| h == harness) || selection.speed.is_some() {
                return Err(config_error("Use the role settings from delegation.toml."));
            }
        } else if selection.speed.is_some()
            && !(matches!(command.adapter, Adapter::Codex | Adapter::Pi | Adapter::Omp)
                && selection
                    .model
                    .rsplit('/')
                    .next()
                    .is_some_and(|m| m.starts_with("gpt-")))
        {
            return Err(config_error("Choose a GPT model for service speed."));
        }
        Ok(command)
    }

    pub(super) fn resolve(&self, settings: &Settings, selection: &Selection) -> Result<Preset> {
        let command = self.selection_command(settings, selection)?;
        let mut preset = command.preset(&selection.harness, &selection.model, &selection.effort);
        preset.speed = selection.speed.or(preset.speed);
        if settings.enable_mcp {
            if self.servers.is_empty() || self.is_legacy() {
                return Err(config_error("No trusted MCP servers are available."));
            }
            preset.servers.clone_from(&self.servers);
        }
        Ok(preset)
    }

    pub(super) fn discovery(&self, settings: &Settings, harness: &str) -> Result<Preset> {
        let (command, _) = self.enabled_harness(settings, harness)?;
        if command.adapter == Adapter::Legacy {
            return Err(config_error(
                "The --agent-command shortcut does not expose models.",
            ));
        }
        Ok(command.preset(harness, "", ""))
    }

    #[cfg(test)]
    pub(super) fn save(&self, settings: &Settings, path: &Path) -> Result<()> {
        self.validate(settings)?;
        let mut harnesses = Vec::with_capacity(settings.harnesses.len());
        for harness in &settings.harnesses {
            let command = &self.commands[&harness.id];
            if command.adapter == Adapter::Legacy {
                return Err(config_error(
                    "The --agent-command shortcut has no agent table to save.",
                ));
            }
            harnesses.push(Entry {
                id: harness.id.as_str(),
                adapter: command.adapter,
                command: command.command.as_str(),
                args: command.args.as_slice(),
                enabled: harness.enabled,
                models: harness.models.as_slice(),
            });
        }
        let table = Table {
            enable_mcp: settings.enable_mcp,
            defaults: settings.defaults.as_ref(),
            harnesses,
        };
        let text = toml::to_string_pretty(&table).map_err(|error| {
            config_error(format!("Cannot encode the ACP agent table: {error}."))
        })?;
        if text.len() as u64 > MAX_TABLE_BYTES {
            return Err(Error::limit("The ACP agent table exceeds 64 KiB."));
        }
        replace(path, text.as_bytes())
            .map_err(|error| config_error(format!("Cannot save the ACP agent table: {error}.")))
    }
}

#[derive(Debug, Clone)]
pub(super) struct Preset {
    pub servers: Vec<McpServerSpec>,
    pub(super) id: String,
    pub(super) adapter: Adapter,
    pub(super) command: String,
    pub(super) args: Vec<String>,
    pub model: String,
    pub effort: String,
    pub speed: Option<Speed>,
    pub profile: Option<String>,
    pub proxy: Option<String>,
}

impl CommandSpec {
    fn preset(&self, id: &str, model: &str, effort: &str) -> Preset {
        Preset {
            servers: Vec::new(),
            id: id.into(),
            adapter: self.adapter,
            command: self.command.clone(),
            args: self.args.clone(),
            model: model.into(),
            effort: effort.into(),
            speed: self.route.as_ref().and_then(|r| r.speed),
            profile: self.route.as_ref().and_then(|r| r.profile.clone()),
            proxy: self.route.as_ref().and_then(|r| r.proxy.clone()),
        }
    }
}

fn line(value: &str, max: usize) -> bool {
    !value.is_empty()
        && value.len() <= max
        && value.trim() == value
        && !value.chars().any(char::is_control)
}

fn validate_command(command: &str, args: &[String]) -> Result<()> {
    if !line(command, 4096)
        || args.len() > 64
        || args
            .iter()
            .any(|arg| arg.len() > 4096 || arg.contains('\0'))
    {
        return Err(Error::invalid(
            "acp_command",
            "Invalid ACP executable or arguments.",
        ));
    }
    #[cfg(windows)]
    if Path::new(command.trim_end_matches(['.', ' ']))
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("bat") || ext.eq_ignore_ascii_case("cmd"))
    {
        return Err(Error::invalid(
            "acp_command",
            "An ACP agent must be an executable, not a Windows batch file.",
        ));
    }
    Ok(())
}

#[cfg(test)]
fn replace(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::{
        io::{self, Write},
        sync::atomic::{AtomicU64, Ordering},
        time::{SystemTime, UNIX_EPOCH},
    };
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let permissions = match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() => Some(metadata.permissions()),
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "expected a regular agent table file",
            ));
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |time| time.as_nanos());
    let temporary = path.with_file_name(format!(
        ".regen-agents-{}-{}-{nanos}.tmp",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed),
    ));
    let mut options = File::options();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&temporary)?;
    let written = (|| {
        file.write_all(bytes)?;
        if let Some(permissions) = permissions {
            file.set_permissions(permissions)?;
        }
        file.sync_all()
    })();
    drop(file);
    let result = written.and_then(|()| fs::rename(&temporary, path));
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

fn executable(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|metadata| {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if metadata.permissions().mode() & 0o111 == 0 {
                return false;
            }
        }
        metadata.is_file()
    })
}

pub(crate) fn resolve_program(command: &str) -> Option<OsString> {
    use std::env;
    let paths = env::var_os("PATH").unwrap_or_default();
    let home = env::home_dir();
    let mise = env::var_os("MISE_DATA_DIR")
        .map(PathBuf::from)
        .or_else(|| env::var_os("XDG_DATA_HOME").map(|dir| Path::new(&dir).join("mise")))
        .or_else(|| {
            home.as_ref()
                .map(|dir| dir.join(".local").join("share").join("mise"))
        });
    resolve_in(
        command,
        env::split_paths(&paths),
        home.as_deref(),
        mise.as_deref(),
    )
}

fn resolve_in(
    command: &str,
    path_dirs: impl Iterator<Item = PathBuf>,
    home: Option<&Path>,
    mise: Option<&Path>,
) -> Option<OsString> {
    let mut name = OsString::from(command);
    if Path::new(command).extension().is_none() {
        name.push(std::env::consts::EXE_SUFFIX);
    }
    let resolve = |path: PathBuf| {
        let absolute = std::path::absolute(path).ok()?;
        executable(&absolute).then(|| absolute.into_os_string())
    };
    if Path::new(command).components().count() > 1 {
        return resolve(name.into());
    }
    if let Some(path) = path_dirs
        .filter(|dir| !dir.as_os_str().is_empty() && !dir.ends_with("mise/shims"))
        .find_map(|dir| resolve(dir.join(&name)))
    {
        return Some(path);
    }
    let installs: &[&str] = match command {
        "agy" | "omp" | "pi" => &[],
        "claude" => &["claude", "npm-anthropic-ai-claude-code"],
        "claude-agent-acp" => &["github-agentclientprotocol-claude-agent-acp"],
        "vibe" | "vibe-acp" => &["pypi-mistral-vibe", "mistral-vibe"],
        "codex" | "codex-acp" => &[
            "codex",
            "codex-acp",
            "npm-zed-industries-codex-acp",
            "github-zed-industries-codex-acp",
            "npm-openai-codex",
        ],
        _ => return None,
    };
    if let Some(path) = home.and_then(|home| {
        [
            ".local/bin",
            ".antigravity/bin",
            ".local/share/critx/white-rabbit/bin",
        ]
        .iter()
        .find_map(|dir| resolve(home.join(dir).join(&name)))
    }) {
        return Some(path);
    }
    let installs_root = mise?.join("installs");
    installs
        .iter()
        .filter_map(|tool| fs::read_dir(installs_root.join(tool)).ok())
        .flatten()
        .filter_map(std::result::Result::ok)
        .filter_map(|entry| {
            let path = ["", "bin", "mistral-vibe/bin"]
                .iter()
                .find_map(|suffix| resolve(entry.path().join(suffix).join(&name)))?;
            let version = entry
                .file_name()
                .to_string_lossy()
                .trim_start_matches('v')
                .split('.')
                .map(str::parse::<u64>)
                .collect::<std::result::Result<Vec<_>, _>>()
                .ok();
            Some((version, path))
        })
        .max()
        .map(|(_, path)| path)
}

fn fallback(adapter: Adapter, command: &str) -> Option<&'static str> {
    match (adapter, command) {
        (Adapter::Agy, "agy-acp" | "agy") => Some("agy"),
        (Adapter::Omp, "omp-acp" | "omp") => Some("omp"),
        (Adapter::Claude, "claude-agent-acp") => Some("claude"),
        (Adapter::Codex, "codex-acp") => Some("codex"),
        (Adapter::Vibe, "vibe-acp") => Some("vibe"),
        _ => None,
    }
}

impl Preset {
    pub(super) fn cli_fallback(&self) -> Option<OsString> {
        let builtin = match (self.adapter, self.command.as_str()) {
            (Adapter::Agy, "agy") => {
                self.servers.is_empty()
                    && self.args == ["acp", "--include-default-customizations=false"]
            }
            (Adapter::Omp, "omp") => self.args.is_empty(),
            _ => false,
        };
        if !builtin {
            return None;
        }
        fallback(self.adapter, &self.command).and_then(resolve_program)
    }

    pub(super) fn executable(&self) -> (OsString, bool) {
        if self.proxy.is_some()
            && self.adapter == Adapter::Claude
            && self.command == "claude-agent-acp"
            && self.args.is_empty()
            && let Some(program) = resolve_program("claude")
        {
            return (program, true);
        }
        let direct = self.adapter == Adapter::Pi
            || self.profile.is_some()
            || (self.adapter == Adapter::Claude
                && self.proxy.is_some()
                && self.command == "claude");
        if let Some(program) = resolve_program(&self.command) {
            return (program, direct);
        }
        if self.args.is_empty()
            && let Some(program) = fallback(self.adapter, &self.command).and_then(resolve_program)
        {
            return (program, true);
        }
        (self.command.clone().into(), direct)
    }
}

pub(super) fn config_error(message: impl Into<String>) -> Error {
    Error::invalid("acp_presets", message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::{
        io,
        time::{SystemTime, UNIX_EPOCH},
    };

    const AGENTS: &str = r#"
[[harnesses]]
id = "private"
adapter = "omp"
command = "/agent"
args = ["--profile", "mine"]

[[harnesses.models]]
id = "provider/model"
label = "My Model"
efforts = ["medium", "high"]
default_effort = "high"
"#;

    #[test]
    fn workflow_reads_exclude_graph_writes_and_check_execution() {
        let graph = |args| read_request("critx-workflow", "critx_repo_graph", &args);
        for action in [
            "brief",
            "diff",
            "partition",
            "overview",
            "query",
            "path",
            "check",
            "impact",
            "sbom",
        ] {
            assert!(graph(json!({"action":action})));
            for key in ["output", "render_dir", "regen"] {
                assert!(!graph(json!({"action":action, (key):"file"})));
            }
        }
        for action in ["build", "overlay", "merge_plan", "merge-plan", "unknown"] {
            assert!(!graph(json!({"action":action})));
        }
        let verify = |args| read_request("critx-workflow", "critx_workflow_verify", &args);
        assert!(verify(json!({"action":"plan", "base":"HEAD"})));
        assert!(verify(json!({"action":"status", "run_id":"latest"})));
        assert!(!verify(json!({"action":"run"})));
        assert!(!verify(json!({})));
    }

    #[test]
    fn context_reads_check_the_original_request_string() {
        let context = |args| read_request("critx-workflow", "critx_context", &args);
        for request in [
            json!({"action":"search","query":"note"}),
            json!({"action":"expand","chunk":"id","offset":0,"before":1,"after":2,"max_bytes":3}),
            json!({"action":"status","limit":1}),
        ] {
            assert!(context(json!({"request":request.to_string()})));
        }
        for action in [
            "capture",
            "capture_pi",
            "fold",
            "compact",
            "peek_text",
            "summary_dag",
            "unknown",
        ] {
            let request = json!({"action":action}).to_string();
            assert!(!context(json!({"request":request})));
            assert!(!context(json!({"action":"search","request":request})));
        }
        for args in [
            json!({"action":"search"}),
            json!({"request":{"action":"search"}}),
            json!({"request":"{"}),
            json!({"request":r#"{"action":"capture","action":"search"}"#}),
        ] {
            assert!(!context(args));
        }
    }

    #[test]
    fn built_ins_and_startup_overrides() {
        let config = Config::load(None, None).unwrap();
        let selections = config
            .settings
            .harnesses
            .iter()
            .flat_map(|harness| {
                harness.models.iter().map(|model| {
                    (
                        harness.id.as_str(),
                        model.id.as_str(),
                        model.default_effort.as_str(),
                    )
                })
            })
            .collect::<Vec<_>>();
        assert_eq!(
            selections,
            [
                ("agy", "gemini-4-neon-xhigh", "xhigh"),
                ("agy", "gemini-4-neon-high", "high"),
                ("agy", "gemini-4-carbon-high", "high"),
                ("agy", "gemini-4-neon", "xhigh"),
                ("omp", "openai-codex/gpt-6.3-astra", "high"),
                ("omp", "mistral/mistral-5-0-flash", "high"),
                ("omp", "openai-codex/gpt-6-sol", "high"),
                ("omp", "openai-codex/gpt-6-luna", "high"),
                ("vibe", "mistral-5-0-flash", "high"),
                ("codex", "gpt-6.3-astra", "high"),
                ("codex", "gpt-6-sol", "high"),
                ("codex", "gpt-6-luna", "high"),
                ("pi", "gpt-6.3-astra", "high"),
                ("pi", "gpt-6-sol", "high"),
                ("pi", "gpt-6-luna", "high"),
                ("claude", "claude-opus-5-5", "high"),
                ("claude", "claude-sonnet-5-5", "high"),
            ]
        );
        for harness in &config.settings.harnesses {
            if harness.id == "pi" {
                for model in &harness.models {
                    assert_eq!(
                        model.efforts,
                        ["off", "minimal", "low", "medium", "high", "xhigh"]
                    );
                }
            }
        }
        let disabled = Config::load(None, Some("")).unwrap();
        assert!(disabled.settings.defaults.is_none());
        assert!(disabled.validate(&config.settings).is_err());
        let first = config.settings.defaults.as_ref().unwrap();
        assert!(disabled.resolve(&config.settings, first).is_err());
        assert!(Config::load(Some("any"), Some("")).is_err());

        let legacy = Config::load(None, Some("agent 'one ; $HOME' *")).unwrap();
        let selection = legacy.settings.defaults.as_ref().unwrap();
        let resolved = legacy.resolve(&legacy.settings, selection).unwrap();
        assert_eq!(
            (
                resolved.id.as_str(),
                resolved.model.as_str(),
                resolved.effort.as_str()
            ),
            ("custom", "default", "default")
        );
        assert_eq!(resolved.args, ["one ; $HOME", "*"]);
        assert!(legacy.is_legacy());
        assert!(legacy.discovery(&legacy.settings, "custom").is_err());
        assert!(legacy.validate(&disabled.settings).is_err());
        assert_ne!(
            legacy.scope(),
            Config::load(None, Some("agent")).unwrap().scope()
        );
        for command in ["''", "'unclosed"] {
            assert_eq!(
                Config::load(None, Some(command)).unwrap_err().code,
                "acp_command"
            );
        }
    }

    #[test]
    fn closed_toml_table_checks_ids_efforts_and_defaults() {
        let defaults =
            "[defaults]\nharness = \"private\"\nmodel = \"provider/model\"\neffort = \"medium\"\n";
        let config = Config::parse(&format!("{defaults}{AGENTS}")).unwrap();
        let selection = config.settings.defaults.as_ref().unwrap();
        let preset = config.resolve(&config.settings, selection).unwrap();
        assert_eq!(preset.id, "private");
        assert_eq!(preset.command, "/agent");
        assert_eq!(preset.args, ["--profile", "mine"]);
        assert_eq!(preset.effort, "medium");
        assert!(!config.is_legacy());

        let implicit = Config::parse(AGENTS).unwrap();
        assert_eq!(implicit.settings.defaults.unwrap().effort, "high");
        assert!(Config::parse(&format!("{AGENTS}{AGENTS}")).is_err());
        for changed in [
            AGENTS.replace("id = \"private\"", "id = \"private\"\nid = \"duplicate\""),
            AGENTS.replace("id = \"private\"", "id = \"invalid/with/slash\""),
            AGENTS.replace("adapter = \"omp\"", "adapter = \"legacy\""),
            AGENTS.replace("command =", "unknown ="),
            AGENTS.replace("--profile", "--tools"),
            AGENTS.replace("default_effort = \"high\"", "default_effort = \"max\""),
            AGENTS.replace("[\"medium\", \"high\"]", "[\"high\", \"high\"]"),
            format!("{}{AGENTS}", defaults.replace("medium", "max")),
        ] {
            assert!(
                Config::parse(&changed).is_err(),
                "accepted invalid agent table: {changed}"
            );
        }
    }

    #[test]
    fn settings_cannot_introduce_commands_and_discovery_allows_empty_harnesses() {
        let config = Config::parse(AGENTS).unwrap();
        for field in ["command", "args", "adapter"] {
            let mut payload = serde_json::to_value(&config.settings).unwrap();
            payload["harnesses"][0][field] = serde_json::json!("untrusted");
            assert!(serde_json::from_value::<Settings>(payload).is_err());
        }

        let mut settings = config.settings.clone();
        settings.defaults = None;
        assert!(config.validate(&settings).is_err());
        settings.harnesses[0].models.clear();
        config.validate(&settings).unwrap();
        assert_eq!(
            config.discovery(&settings, "private").unwrap().command,
            "/agent"
        );
        settings.harnesses[0].enabled = false;
        assert!(config.discovery(&settings, "private").is_err());
        assert!(
            config
                .resolve(&settings, config.settings.defaults.as_ref().unwrap())
                .is_err()
        );
        settings.harnesses[0].id = "unknown".into();
        assert!(config.validate(&settings).is_err());
    }

    struct Temp(PathBuf);
    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    type TestResult<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

    fn temporary_directory() -> TestResult<Temp> {
        let directory = std::env::temp_dir().join(format!(
            "regen-acp-agent-table-{}-{}",
            std::process::id(),
            SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos(),
        ));
        fs::create_dir(&directory)?;
        Ok(Temp(directory))
    }

    fn install(dir: &Path, command: &str) -> io::Result<OsString> {
        fs::create_dir_all(dir)?;
        let file = dir.join(format!("{command}{}", std::env::consts::EXE_SUFFIX));
        fs::write(&file, "")?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            fs::set_permissions(&file, fs::Permissions::from_mode(0o700))?;
        }
        Ok(file.into_os_string())
    }

    #[test]
    fn delegated_presets_keep_approved_launch_settings() -> TestResult {
        let dir = temporary_directory()?;
        let root = dir.0.join("workspace");
        let file = dir.0.join("delegation.toml");
        fs::create_dir(&root)?;
        let table = r#"
            [roles.critic]
            access = "read"
            agent = "omp"
            profile = "critx-critic"
            effort = "high"
            [roles.implement]
            access = "write"
            agent = "codex"
            model = "gpt-6-sol"
"#;
        fs::write(&file, table)?;
        let mut config = Config::load(None, None)?;
        config.load_roles(&root, &file)?;
        let mut chosen = Selection {
            harness: "role.critic".into(),
            model: "critx-critic".into(),
            effort: "high".into(),
            speed: None,
        };
        let launch = config.resolve(&config.settings, &chosen)?;
        assert_eq!(launch.profile.as_deref(), Some("critx-critic"));
        assert!(!config.commands.contains_key("role.implement"));
        chosen.speed = Some(Speed::Fast);
        assert!(config.resolve(&config.settings, &chosen).is_err());
        assert_eq!(fs::read_to_string(&file)?, table);
        Ok(())
    }

    #[test]
    #[cfg(unix)]
    fn symlinked_workspace_cannot_supply_delegation_roles() -> TestResult {
        let dir = temporary_directory()?;
        let root = dir.0.join("workspace");
        let alias = dir.0.join("alias");
        fs::create_dir(&root)?;
        std::os::unix::fs::symlink(&root, &alias)?;
        let file = alias.join("delegation.toml");
        fs::write(&file, "[roles.reader]\nagent='omp'\nmodel='test'")?;
        let mut config = Config::load(None, None)?;
        assert!(
            config
                .load_roles(&alias, &file)
                .is_err_and(|e| e.message.contains("outside"))
        );
        Ok(())
    }

    #[test]
    fn validate_delegation_before_filtering_roles_and_harnesses() -> TestResult {
        let dir = temporary_directory()?;
        let root = dir.0.join("workspace");
        let file = dir.0.join("delegation.toml");
        fs::create_dir(&root)?;
        let mut config =
            Config::parse("[[harnesses]]\nid='omp'\nadapter='omp'\ncommand='omp'\nenabled=false")?;
        for role in [
            "[roles.reader]\nagent='bogus'",
            "[roles.builder]\nagent='bogus'\naccess='write'",
            "[roles.'not a role']\naccess='write'",
            "[roles.review]\naccess='write'",
            "[roles.critic]\naccess='write'",
            "[defaults]\nagent='bogus'\n[roles.reader]\nagent='omp'",
            "[roles.reader]\n[hosts.omp]\ndefault='base'\n[hosts.omp.presets.base]\n[hosts.omp.presets.other.reader]\nagent='bogus'",
        ] {
            fs::write(&file, format!("{role}\nmodel='test'"))?;
            assert!(config.load_roles(&root, &file).is_err(), "{role}");
        }
        fs::write(&file, "[roles.reader]\nagent='omp'\nmodel='test'")?;
        config.load_roles(&root, &file)?;
        assert!(!config.commands.contains_key("role.reader"));
        Ok(())
    }

    #[test]
    fn available_harnesses_follow_catalog_order_without_shims() -> TestResult {
        let temp = temporary_directory()?;
        let shims = temp.0.join("mise").join("shims");
        let bin = temp.0.join("bin");
        install(&shims, "agy")?;
        let resolve = |command: &str| {
            resolve_in(
                command,
                [shims.clone(), bin.clone()].into_iter(),
                None,
                None,
            )
        };
        let default = || -> TestResult<String> {
            Ok(Config::parse_with(BUILT_INS, resolve)?
                .settings
                .defaults
                .ok_or("missing default")?
                .harness)
        };
        assert_eq!(resolve("agy"), None);
        assert_eq!(default()?, "agy");
        install(&bin, "pi")?;
        assert_eq!(default()?, "pi");
        install(&bin, "claude-agent-acp")?;
        assert_eq!(default()?, "pi");
        install(&bin, "omp")?;
        assert_eq!(default()?, "omp");
        let agy = install(&bin, "agy")?;
        assert_eq!(resolve("agy"), Some(agy));
        assert_eq!(default()?, "agy");
        Ok(())
    }

    #[test]
    fn empty_path_uses_home_and_latest_numeric_mise_install() -> TestResult {
        let temp = temporary_directory()?;
        let home = &temp.0;
        let mise = home.join("mise");
        let resolve = |command| resolve_in(command, std::iter::empty(), Some(home), Some(&mise));
        let agy = install(&home.join(".antigravity").join("bin"), "agy")?;
        let omp = install(&home.join(".local").join("bin"), "omp")?;
        let pi = install(&home.join(".local").join("bin"), "pi")?;
        assert_eq!(resolve("agy"), Some(agy));
        assert_eq!(resolve("omp"), Some(omp));
        assert_eq!(resolve("pi"), Some(pi));
        let versions = mise
            .join("installs")
            .join("github-agentclientprotocol-claude-agent-acp");
        install(&versions.join("0.9.0"), "claude-agent-acp")?;
        let newest = install(&versions.join("0.101.0"), "claude-agent-acp")?;
        assert_eq!(resolve("claude-agent-acp"), Some(newest));
        let vibe = install(
            &mise
                .join("installs")
                .join("pypi-mistral-vibe")
                .join("1.0")
                .join("mistral-vibe")
                .join("bin"),
            "vibe-acp",
        )?;
        assert_eq!(resolve("vibe-acp"), Some(vibe));
        let codex = install(&home.join(".local").join("bin"), "codex-acp")?;
        assert_eq!(resolve("codex-acp"), Some(codex));
        Ok(())
    }

    #[test]
    fn saving_replaces_file_without_changing_trusted_commands_or_scope() -> TestResult {
        let temp = temporary_directory()?;
        let path = temp.0.join("agents.toml");
        fs::write(&path, AGENTS).unwrap();
        let config = Config::load(path.to_str(), None).unwrap();
        let mut settings = config.settings.clone();
        settings.harnesses[0].models[0].label = "Renamed model".into();
        settings.harnesses[0].models[0].default_effort = "medium".into();
        settings.defaults.as_mut().unwrap().effort = "medium".into();
        config.save(&settings, &path).unwrap();
        let resumed = Config::load(path.to_str(), None).unwrap();
        assert_eq!(resumed.settings, settings);
        assert_eq!(resumed.scope(), config.scope());
        assert_ne!(
            config.scope(),
            Config::parse(&AGENTS.replace("/agent", "/other"))
                .unwrap()
                .scope()
        );
        assert_eq!(
            resumed.discovery(&settings, "private").unwrap().args,
            ["--profile", "mine"]
        );

        let saved = fs::read(&path).unwrap();
        settings.defaults = None;
        assert!(config.save(&settings, &path).is_err());
        assert_eq!(fs::read(&path).unwrap(), saved);
        assert_eq!(fs::read_dir(&temp.0).unwrap().count(), 1);
        Ok(())
    }

    #[test]
    fn agy_built_in_resolves_command_args_and_efforts() -> Result<()> {
        let config = Config::load(None, None)?;
        let preset = config.resolve(
            &config.settings,
            &Selection {
                speed: None,
                harness: "agy".into(),
                model: "gemini-4-neon".into(),
                effort: "xhigh".into(),
            },
        )?;
        assert_eq!(preset.id, "agy");
        assert_eq!(preset.adapter, Adapter::Agy);
        assert_eq!(preset.command, "agy");
        assert_eq!(
            preset.args,
            ["acp", "--include-default-customizations=false"]
        );
        assert_eq!(preset.model, "gemini-4-neon");
        assert_eq!(preset.effort, "xhigh");

        let carbon = config.resolve(
            &config.settings,
            &Selection {
                speed: None,
                harness: "agy".into(),
                model: "gemini-4-carbon-high".into(),
                effort: "high".into(),
            },
        )?;
        assert_eq!(carbon.model, "gemini-4-carbon-high");
        assert_eq!(carbon.effort, "high");
        assert!(
            config
                .resolve(
                    &config.settings,
                    &Selection {
                        speed: None,
                        harness: "agy".into(),
                        model: "gemini-4-carbon-high".into(),
                        effort: "xhigh".into(),
                    },
                )
                .is_err()
        );

        let discovery = config.discovery(&config.settings, "agy")?;
        assert_eq!(discovery.adapter, Adapter::Agy);
        assert_eq!(discovery.command, "agy");
        assert_eq!(
            discovery.args,
            ["acp", "--include-default-customizations=false"]
        );
        Ok(())
    }
}
