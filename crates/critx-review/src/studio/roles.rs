//! Project read roles onto trusted Studio commands without dispatching delegation.
use super::{
    BTreeMap, Config, HarnessSettings, ModelSettings, Result, Selection, config_error,
    resolve_program,
};
use serde::{Deserialize, Serialize};
use std::{env, fs, io::Read as _, path::Path};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Speed {
    Standard,
    Fast,
    Ultrafast,
}

impl Speed {
    pub(crate) fn tier(self, codex: bool) -> Option<&'static str> {
        match self {
            Self::Standard => None,
            Self::Fast if codex => Some("fast"),
            Self::Fast => Some("priority"),
            Self::Ultrafast => Some("ultrafast"),
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub(super) struct Route {
    pub speed: Option<Speed>,
    pub profile: Option<String>,
    pub proxy: Option<String>,
    model: String,
    effort: String,
}

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct Defaults {
    host: Option<String>,
    agent: Option<String>,
    speed: Option<Speed>,
    runs: Option<String>,
    write_roots: Vec<String>,
    max_time: Option<String>,
    guard_script: Option<String>,
    guidelines: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct Patch {
    agent: Option<String>,
    model: Option<String>,
    effort: Option<String>,
    speed: Option<Speed>,
    proxy: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Role {
    #[serde(flatten)]
    base: Patch,
    access: Option<String>,
    isolated: Option<bool>,
    sandbox: Option<bool>,
    profile: Option<String>,
    // These delegate fields do not select Studio tools, timeouts or fallbacks.
    #[serde(rename = "tools")]
    _tools: Option<String>,
    #[serde(rename = "daybreak")]
    _daybreak: Option<bool>,
    #[serde(rename = "summary")]
    _summary: Option<String>,
    #[serde(rename = "max_time")]
    _max_time: Option<String>,
    #[serde(rename = "quota_group")]
    _quota_group: Option<String>,
    #[serde(rename = "quota_min_remaining")]
    _quota_min_remaining: Option<f64>,
    #[serde(rename = "fallback_model")]
    _fallback_model: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Host {
    default: String,
    presets: BTreeMap<String, BTreeMap<String, Patch>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Table {
    #[serde(default)]
    defaults: Defaults,
    roles: BTreeMap<String, Role>,
    hosts: Option<BTreeMap<String, Host>>,
}

fn invalid() -> regen_core::Error {
    config_error(
        "Check delegation.toml and the selected host preset. Use isolated read roles with a model or OMP profile.",
    )
}

fn identifier(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 100
        && !s.starts_with(['-', '.'])
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
}

fn variable(key: &str) -> Result<Option<String>> {
    match env::var(key) {
        Ok(value) if !value.trim().is_empty() => Ok(Some(value)),
        Err(env::VarError::NotPresent) => Ok(None),
        _ => Err(config_error(format!(
            "Set {key} to a nonempty UTF-8 value or unset it."
        ))),
    }
}

fn host(defaults: &Defaults) -> Result<String> {
    Ok(variable("CRITX_DELEGATION_HOST")?.unwrap_or_else(|| {
        [
            ("OMPCODE", "omp"),
            ("OMP_BASH_SESSION", "omp"),
            ("CODEX_THREAD_ID", "codex"),
            ("ANTIGRAVITY_CLI", "agy"),
            ("AGY_SESSION_ID", "agy"),
            ("PI_SESSION_ID", "pi"),
            ("PI_CODING_AGENT_DIR", "pi"),
            ("CLAUDECODE", "claude"),
        ]
        .into_iter()
        .find(|(k, _)| env::var_os(k).is_some_and(|s| !s.is_empty()))
        .map_or_else(|| defaults.host.as_deref().unwrap_or("omp"), |(_, v)| v)
        .to_owned()
    }))
}

fn read(path: &Path, limit: u64) -> Result<String> {
    let mut text = String::new();
    let file = fs::File::open(path).map_err(|_error| invalid())?;
    if !file.metadata().is_ok_and(|m| m.is_file())
        || file
            .take(limit + 1)
            .read_to_string(&mut text)
            .map_err(|_error| invalid())? as u64
            > limit
    {
        return Err(invalid());
    }
    Ok(text)
}

fn preset(
    root: &Path,
    path: &Path,
    defaults: &Defaults,
    agent: &str,
    host: &Host,
) -> Result<String> {
    if let Some(name) = variable("CRITX_DELEGATION_PRESET")? {
        return Ok(if name == "auto" {
            host.default.clone()
        } else {
            name
        });
    }
    // Same read-only pin as delegate models. Never initialize state on inspection.
    let workspace = variable("CRITX_WORKSPACE")?.map(std::path::PathBuf::from);
    let base = workspace
        .as_deref()
        .unwrap_or(root)
        .canonicalize()
        .map_err(|_error| invalid())?;
    let runs = if let Some(dir) = &defaults.runs {
        base.join(dir)
    } else if workspace.is_some() {
        base.join("rc-next/delegations")
    } else {
        env::var_os("XDG_STATE_HOME")
            .map(std::path::PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| env::home_dir().map(|p| p.join(".local/state")))
            .ok_or_else(invalid)?
            .join("critx/delegations")
    };
    let key = regen_core::sha256(&serde_json::to_vec(&(base, path)).map_err(|_error| invalid())?);
    let pin = runs.join(".pins").join(format!("{key}-{agent}"));
    if pin.try_exists().map_err(|_error| invalid())? {
        read(&pin, 128)
    } else {
        Ok(host.default.clone())
    }
}

impl Table {
    fn validate(&self) -> Result<()> {
        let unknown =
            |agent: &str| !matches!(agent, "omp" | "codex" | "agy" | "claude" | "pi" | "vibe");
        if self.roles.is_empty()
            || self.defaults.agent.as_deref().is_some_and(unknown)
            || self.defaults.host.as_deref().is_some_and(unknown)
        {
            return Err(invalid());
        }
        for (name, role) in &self.roles {
            if !identifier(name) || role.base.agent.as_deref().is_some_and(unknown) {
                return Err(invalid());
            }
            if role.access.as_deref() == Some("write")
                && (name == "critic"
                    || name
                        .split(['-', '_', '.'])
                        .any(|s| s.eq_ignore_ascii_case("review")))
            {
                return Err(config_error("Use read access for review and critic roles."));
            }
        }
        for (agent, host) in self.hosts.iter().flatten() {
            if unknown(agent) || !host.presets.contains_key(&host.default) {
                return Err(invalid());
            }
            for (preset, changes) in &host.presets {
                if !identifier(preset)
                    || preset == "auto"
                    || changes.iter().any(|(name, patch)| {
                        !self.roles.contains_key(name)
                            || patch.agent.as_deref().is_some_and(unknown)
                    })
                {
                    return Err(invalid());
                }
            }
        }
        Ok(())
    }

    fn overrides(&mut self, root: &Path, file: &Path) -> Result<BTreeMap<String, Patch>> {
        let Some(hosts) = &mut self.hosts else {
            return Ok(BTreeMap::new());
        };
        let agent = host(&self.defaults)?;
        let host = hosts.get_mut(&agent).ok_or_else(invalid)?;
        let name = preset(root, file, &self.defaults, &agent, host)?;
        host.presets.remove(&name).ok_or_else(invalid)
    }
}

impl Config {
    /// Add isolated roles from a trusted host table, preserving the executable catalog.
    ///
    /// # Errors
    /// Refuses subject-local, oversized or malformed role tables and invalid host overrides.
    pub fn load_roles(&mut self, root: &Path, file: &Path) -> Result<()> {
        let canonical_root = root.canonicalize().map_err(|_error| invalid())?;
        let path = file.canonicalize().map_err(|_error| invalid())?;
        if path.starts_with(&canonical_root) {
            return Err(config_error(
                "Keep delegation.toml outside the review workspace.",
            ));
        }
        let mut table: Table =
            toml::from_str(&read(&path, 1 << 20)?).map_err(|_error| invalid())?;
        table.validate()?;
        let patches = table.overrides(&canonical_root, &path)?;
        let mut next = self.clone();
        let mut selected = None;
        for (name, role) in table.roles {
            if role.access.as_deref() == Some("write") {
                continue;
            }
            if !matches!(role.access.as_deref(), None | Some("read"))
                || role.isolated == Some(false)
                || role.sandbox == Some(false)
            {
                return Err(invalid());
            }
            let empty = Patch::default();
            let overrides = patches.get(&name).unwrap_or(&empty);
            let agent = overrides
                .agent
                .as_ref()
                .or(role.base.agent.as_ref())
                .or(table.defaults.agent.as_ref())
                .map_or("omp", String::as_str);
            let agent = agent.to_owned();
            let Some(mut command) = self.commands.get(&agent).cloned() else {
                continue;
            };
            if !self
                .settings
                .harnesses
                .iter()
                .any(|h| h.id == agent && h.enabled)
            {
                continue;
            }
            let route = resolve(&name, &agent, role, overrides, &table.defaults)?;
            let id = format!("role.{name}");
            let service = route
                .speed
                .map_or_else(String::new, |speed| format!(" / {speed:?}"));
            let label = format!(
                "{name} / {agent} / {} / {}{service}",
                route.model, route.effort
            );
            let model = ModelSettings {
                id: route.model.clone(),
                label,
                efforts: vec![route.effort.clone()],
                default_effort: route.effort.clone(),
            };
            if (selected.is_none() || name == "review")
                && (resolve_program(&command.command).is_some()
                    || super::fallback(command.adapter, &command.command)
                        .and_then(resolve_program)
                        .is_some())
            {
                selected = Some(Selection {
                    harness: id.clone(),
                    model: model.id.clone(),
                    effort: model.default_effort.clone(),
                    speed: None,
                });
            }
            command.route = Some(route);
            if next.commands.insert(id.clone(), command).is_some() || next.commands.len() > 64 {
                return Err(invalid());
            }
            next.settings.harnesses.insert(
                0,
                HarnessSettings {
                    id,
                    enabled: true,
                    models: vec![model],
                },
            );
        }
        if selected.is_some() {
            next.settings.defaults = selected;
        }
        next.validate(&next.settings)?;
        *self = next;
        Ok(())
    }
}

fn resolve(
    name: &str,
    agent: &str,
    role: Role,
    patch: &Patch,
    defaults: &Defaults,
) -> Result<Route> {
    let base = role.base;
    let profile = role.profile;
    let model = patch.model.clone().or(base.model);
    if model.is_some() == profile.is_some()
        || profile
            .as_ref()
            .is_some_and(|s| agent != "omp" || !identifier(s))
        || (name == "critic" && profile.as_deref() != Some("critx-critic"))
    {
        return Err(invalid());
    }
    let model = model.or_else(|| profile.clone()).ok_or_else(invalid)?;
    let effort = patch
        .effort
        .clone()
        .or(base.effort)
        .unwrap_or_else(|| "high".into());
    if !super::line(&model, 256)
        || model.starts_with(['-', '.', '/'])
        || model.contains("..")
        || !model
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._:/-".contains(&c))
        || !matches!(
            effort.as_str(),
            "off" | "none" | "minimal" | "low" | "medium" | "high" | "xhigh" | "max"
        )
    {
        return Err(invalid());
    }
    let proxy = patch.proxy.clone().or(base.proxy).filter(|s| !s.is_empty());
    if proxy.as_deref().is_some_and(|p| {
        agent != "claude"
            || (p != "claude-code-proxy"
                && !p.strip_prefix("http://127.0.0.1:").is_some_and(|port| {
                    port.parse::<u16>()
                        .is_ok_and(|n| n != 0 && n.to_string() == port)
                }))
    }) {
        return Err(invalid());
    }
    let mut speed = patch.speed.or(base.speed);
    if agent == "codex"
        || (matches!(agent, "pi" | "omp")
            && profile.is_none()
            && model
                .rsplit('/')
                .next()
                .is_some_and(|s| s.starts_with("gpt-")))
        || proxy.as_deref() == Some("claude-code-proxy")
    {
        speed = match variable("CRITX_DELEGATION_SPEED")?.as_deref() {
            Some("fast") => Some(Speed::Fast),
            Some("ultrafast") => Some(Speed::Ultrafast),
            Some("standard") => Some(Speed::Standard),
            Some(_) => return Err(invalid()),
            None => speed.or(defaults.speed),
        };
    } else if speed.is_some() {
        return Err(invalid());
    }
    Ok(Route {
        speed,
        profile,
        proxy,
        model,
        effort,
    })
}
