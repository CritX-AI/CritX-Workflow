//! The operator selects one table. Every preset is a patch over its base roles only.
use super::{Result, Run};
use serde::Deserialize;
use std::{collections::BTreeMap, env, path::PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub(super) enum Speed {
    Standard,
    Fast,
    Ultrafast,
}

impl Speed {
    pub fn name(self) -> &'static str {
        match self {
            Self::Standard => "standard",
            Self::Fast => "fast",
            Self::Ultrafast => "ultrafast",
        }
    }

    pub fn codex_tier(self) -> Option<&'static str> {
        match self {
            Self::Standard => None,
            Self::Fast | Self::Ultrafast => Some(self.name()),
        }
    }

    // OMP and Pi use the OpenAI API spelling for Fast mode.
    pub fn openai_tier(self) -> Option<&'static str> {
        match self {
            Self::Standard => None,
            Self::Fast => Some("priority"),
            Self::Ultrafast => Some("ultrafast"),
        }
    }

    pub fn from_env() -> Result<Option<Self>> {
        let Some(value) = super::variable("CRITX_DELEGATION_SPEED")? else {
            return Ok(None);
        };
        let speed = clap::ValueEnum::from_str(&value, false)
            .map_err(|_invalid| "set CRITX_DELEGATION_SPEED to standard, fast or ultrafast")?;
        Ok(Some(speed))
    }
}

const CLAUDE_PROXY: &str = "claude-code-proxy";

#[derive(Clone, Copy, Default)]
pub(super) enum ClaudeProxyEnv {
    #[default]
    Unset,
    Managed,
    ExternalOrInvalid,
}

impl ClaudeProxyEnv {
    pub fn from_env() -> Self {
        // A URL bypasses the managed launcher. Even an empty or malformed override
        // prevents startup; route_claude reports it at launch if no speed was requested.
        if env::var_os("CRITX_CLAUDE_PROXY_URL").is_some() {
            return Self::ExternalOrInvalid;
        }
        match super::variable("CRITX_CLAUDE_PROXY") {
            Ok(None) => Self::Unset,
            Ok(Some(launcher)) if launcher == CLAUDE_PROXY => Self::Managed,
            _ => Self::ExternalOrInvalid,
        }
    }
}

#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Deserialize, clap::ValueEnum,
)]
#[serde(rename_all = "lowercase")]
pub(super) enum Agent {
    #[default]
    Omp,
    Codex,
    Agy,
    Claude,
    Pi,
    Vibe,
}

impl Agent {
    pub fn name(self) -> &'static str {
        match self {
            Self::Omp => "omp",
            Self::Codex => "codex",
            Self::Agy => "agy",
            Self::Claude => "claude",
            Self::Pi => "pi",
            Self::Vibe => "vibe",
        }
    }

    fn accepts(self, effort: &str) -> bool {
        match effort {
            "low" | "medium" | "high" | "xhigh" | "max" => true,
            "off" => matches!(self, Self::Omp | Self::Vibe | Self::Pi),
            "minimal" => matches!(self, Self::Omp | Self::Codex | Self::Pi),
            "none" => matches!(self, Self::Codex | Self::Agy),
            _ => false,
        }
    }
}

pub(super) fn host(explicit: Option<Agent>, default: Agent) -> Result<(Agent, &'static str)> {
    if let Some(host) = explicit {
        return Ok((host, "cli"));
    }
    if let Some(value) = super::variable("CRITX_DELEGATION_HOST")? {
        let host = clap::ValueEnum::from_str(&value, false).map_err(
            |_invalid| "set CRITX_DELEGATION_HOST to omp, codex, agy, claude, pi or vibe",
        )?;
        return Ok((host, "env"));
    }
    for (host, marker) in [
        (Agent::Omp, "OMPCODE"),
        (Agent::Omp, "OMP_BASH_SESSION"),
        (Agent::Codex, "CODEX_THREAD_ID"),
        (Agent::Agy, "ANTIGRAVITY_CLI"),
        (Agent::Agy, "AGY_SESSION_ID"),
        (Agent::Pi, "PI_SESSION_ID"),
        (Agent::Pi, "PI_CODING_AGENT_DIR"),
        (Agent::Claude, "CLAUDECODE"),
    ] {
        if env::var_os(marker).is_some_and(|s| !s.is_empty()) {
            return Ok((host, marker));
        }
    }
    Ok((default, "default"))
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Defaults {
    pub host: Agent,
    agent: Agent,
    pub speed: Option<Speed>,
    max_time: Option<String>,
    pub runs: Option<PathBuf>,
    pub write_roots: Option<Vec<PathBuf>>,
    pub guard_script: Option<PathBuf>,
    pub guidelines: Option<PathBuf>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Table {
    #[serde(default)]
    pub defaults: Defaults,
    pub roles: BTreeMap<String, Role>,
    hosts: Option<BTreeMap<Agent, Host>>,
    #[serde(skip)]
    env_speed: Option<Speed>,
    #[serde(skip)]
    runtime_claude_proxy: ClaudeProxyEnv,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Host {
    pub default: String,
    pub presets: BTreeMap<String, BTreeMap<String, Patch>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Patch {
    pub proxy: Option<String>,
    agent: Option<Agent>,
    model: Option<String>,
    effort: Option<String>,
    pub speed: Option<Speed>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Role {
    pub proxy: Option<String>,
    agent: Option<Agent>,
    model: Option<String>,
    profile: Option<String>,
    effort: Option<String>,
    pub speed: Option<Speed>,
    access: Option<String>,
    isolated: Option<bool>,
    pub sandbox: Option<bool>,
    pub daybreak: Option<bool>,
    tools: Option<String>,
    max_time: Option<String>,
    pub summary: Option<String>,
    pub fallback_model: Option<String>,
    pub quota_group: Option<String>,
    pub quota_min_remaining: Option<f64>,
}

pub(super) struct Resolved<'a> {
    pub proxy: Option<&'a str>,
    pub base: &'a Role,
    pub agent: Agent,
    pub model: Option<&'a str>,
    pub model_override: bool,
    pub profile: Option<&'a str>,
    pub effort: &'a str,
    pub speed: Option<Speed>,
    pub access: &'a str,
    pub isolated: bool,
    pub sandbox: bool,
    pub daybreak: Option<bool>,
    pub tools: Option<&'a str>,
    pub max_time: &'a str,
    pub seconds: u64,
}

pub(super) fn seconds(limit: &str) -> Result<u64> {
    let factor = match limit.as_bytes().last() {
        Some(b'h') => 3600,
        Some(b'm') => 60,
        _ => 1,
    };
    let digits = limit.strip_suffix(['h', 'm', 's']).unwrap_or(limit);
    if digits.bytes().all(|b| b.is_ascii_digit())
        && let Ok(n) = digits.parse::<u32>()
        && n != 0
    {
        return Ok(u64::from(n) * factor);
    }
    Err(format!("invalid time limit {limit:?}; use positive seconds, 10m or 2h").into())
}

fn identifier(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 100
        && !s.starts_with(['-', '.'])
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

fn model_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 512
        && !s.starts_with(['-', '.', '/'])
        && !s.contains("..")
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._:/-".contains(&b))
}

fn is_gpt_model(m: &str) -> bool {
    m.starts_with("gpt-")
        || m.starts_with("openai/")
        || m.starts_with("openai-codex/")
        || m.starts_with("codex/")
        || m.contains("/gpt-")
}

impl Table {
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let t: Self = toml::from_str(std::str::from_utf8(bytes)?).map_err(|e| {
            let at = e
                .span()
                .map_or_else(String::new, |span| format!(" at byte {}", span.start));
            format!("invalid delegation table{at}; check TOML syntax, field names and types")
        })?;
        let d = &t.defaults;
        for path in [&d.runs, &d.guard_script, &d.guidelines]
            .into_iter()
            .flatten()
            .chain(d.write_roots.iter().flatten())
        {
            if path.as_os_str().to_string_lossy().trim().is_empty() {
                return Err("defaults: paths must not be empty".into());
            }
        }
        if let Some(limit) = &d.max_time {
            seconds(limit)?;
        }
        if t.roles.is_empty() {
            return Err("define at least one [roles.NAME]".into());
        }
        for name in t.roles.keys() {
            if !identifier(name) {
                return Err(format!("invalid role name {name:?}").into());
            }
            t.resolve(name, None, None)?;
        }
        if let Some(hosts) = &t.hosts {
            if hosts.is_empty() {
                return Err("empty hosts table; define a host or omit hosts".into());
            }
            for (host, h) in hosts {
                if !h.presets.contains_key(&h.default) {
                    return Err(format!(
                        "{}: undefined default preset {:?}",
                        host.name(),
                        h.default
                    )
                    .into());
                }
                for (preset, changes) in &h.presets {
                    if !identifier(preset) || preset == "auto" {
                        return Err(format!("invalid preset name {preset:?}").into());
                    }
                    for (name, patch) in changes {
                        t.resolve(name, Some(patch), None)
                            .map_err(|e| format!("{} preset {preset}: {e}", host.name()))?;
                    }
                }
            }
        }
        Ok(t)
    }

    pub fn set_runtime(&mut self, env_speed: Option<Speed>, runtime_claude: ClaudeProxyEnv) {
        self.env_speed = env_speed;
        self.runtime_claude_proxy = runtime_claude;
    }

    pub fn select(&mut self, agent: Agent) -> Result<Host> {
        match &mut self.hosts {
            Some(hosts) => hosts.remove(&agent).ok_or_else(|| {
                format!(
                    "no table for host {}; select a configured --host",
                    agent.name()
                )
                .into()
            }),
            None => Ok(Host {
                default: "default".into(),
                presets: BTreeMap::from([("default".into(), BTreeMap::new())]),
            }),
        }
    }

    pub fn resolve<'a>(
        &'a self,
        name: &str,
        patch: Option<&'a Patch>,
        args: Option<&'a Run>,
    ) -> Result<Resolved<'a>> {
        let role = self
            .roles
            .get(name)
            .ok_or_else(|| format!("unknown role {name:?}; see delegate roles"))?;
        let agent = patch
            .and_then(|p| p.agent)
            .or(role.agent)
            .unwrap_or(self.defaults.agent);
        let model_override = args
            .and_then(|r| r.model.as_deref())
            .or_else(|| patch.and_then(|p| p.model.as_deref()));
        let effort = args
            .and_then(|r| r.effort.as_deref())
            .or_else(|| patch.and_then(|p| p.effort.as_deref()))
            .or(role.effort.as_deref())
            .unwrap_or("high");
        let max_time = args
            .and_then(|r| r.max_time.as_deref())
            .or(role.max_time.as_deref())
            .or(self.defaults.max_time.as_deref())
            .unwrap_or("5h");
        let access = role.access.as_deref().unwrap_or("read");
        let cli_speed = args.and_then(|r| r.speed);
        let configured_speed = patch.and_then(|p| p.speed).or(role.speed);
        let mut resolved = Resolved {
            proxy: match patch.and_then(|p| p.proxy.as_deref()) {
                Some("") => None,
                Some(proxy) => Some(proxy),
                None => role.proxy.as_deref(),
            },
            base: role,
            agent,
            model: model_override.or(role.model.as_deref()),
            model_override: model_override.is_some(),
            profile: role.profile.as_deref(),
            effort,
            speed: cli_speed.or(configured_speed),
            access,
            isolated: role.isolated.unwrap_or(access == "read"),
            sandbox: if access == "read" {
                true
            } else {
                role.sandbox.unwrap_or(false)
            },
            daybreak: role.daybreak,
            tools: role.tools.as_deref(),
            max_time,
            seconds: seconds(max_time)?,
        };
        let supports_speed = resolved.supports_speed(self.runtime_claude_proxy);
        resolved
            .validate(name, supports_speed)
            .map_err(|e| format!("role {name}: {e}"))?;
        // Explicit requests must be valid even when a global setting wins.
        if supports_speed {
            resolved.speed = cli_speed
                .or(self.env_speed)
                .or(configured_speed)
                .or(self.defaults.speed);
        }
        Ok(resolved)
    }
}

pub(super) fn loopback(url: &str) -> bool {
    url.strip_prefix("http://127.0.0.1:").is_some_and(|s| {
        s.bytes().all(|b| b.is_ascii_digit())
            && s.parse::<u16>()
                .is_ok_and(|port| port > 0 && s == port.to_string())
    })
}

pub(super) const PI_READ_TOOLS: &str = "read,grep,find,ls";
pub(super) const READ_TOOLS: &str = "read,grep,glob,find";

impl Resolved<'_> {
    pub fn target(&self) -> String {
        self.model.map_or_else(
            || format!("profile {}", self.profile.unwrap_or_default()),
            str::to_owned,
        )
    }

    fn supports_speed(&self, runtime_claude: ClaudeProxyEnv) -> bool {
        match self.agent {
            Agent::Codex => true,
            Agent::Omp | Agent::Pi => {
                self.profile.is_none() && self.model.is_some_and(is_gpt_model)
            }
            Agent::Claude => match runtime_claude {
                ClaudeProxyEnv::Unset => self.proxy == Some(CLAUDE_PROXY),
                ClaudeProxyEnv::Managed => self.proxy.is_none_or(|proxy| proxy == CLAUDE_PROXY),
                ClaudeProxyEnv::ExternalOrInvalid => false,
            },
            Agent::Agy | Agent::Vibe => false,
        }
    }

    fn validate(&self, name: &str, supports_speed: bool) -> Result<()> {
        let read = self.access == "read";
        if !matches!(self.access, "read" | "write") || self.isolated != read {
            return Err("use isolated read access or write access in worktree context".into());
        }
        if read && self.base.sandbox == Some(false) {
            return Err("read roles require sandbox = true".into());
        }
        if !read && self.sandbox && self.agent != Agent::Codex {
            return Err("sandbox = true on write roles applies only to codex".into());
        }
        if self.daybreak.is_some() && self.agent != Agent::Codex {
            return Err("daybreak applies only to codex roles".into());
        }
        if self.speed.is_some() && !supports_speed {
            if self.agent == Agent::Claude {
                return Err(
                    "speed applies only to GPT roles (Claude requires a managed claude-code-proxy)"
                        .into(),
                );
            }
            return Err("speed applies only to GPT roles".into());
        }
        if !read
            && name
                .split(['-', '_', '.'])
                .any(|s| s.eq_ignore_ascii_case("review"))
        {
            return Err("review roles require read access".into());
        }
        if (name == "critic" && self.profile != Some("critx-critic"))
            || (self.profile == Some("critx-critic") && !read)
        {
            return Err("critic requires the isolated read-only critx-critic profile".into());
        }
        if self.model.is_some() == self.profile.is_some()
            || self.model.is_some_and(|m| !model_id(m))
            || self
                .profile
                .is_some_and(|p| self.agent != Agent::Omp || !identifier(p))
        {
            return Err(
                "give exactly one model ID or OMP profile; profiles cannot be replaced by models"
                    .into(),
            );
        }
        if !self.agent.accepts(self.effort) {
            return Err(format!("invalid {} effort {:?}", self.agent.name(), self.effort).into());
        }
        if let Some(proxy) = self.proxy
            && (self.agent != Agent::Claude || (proxy != CLAUDE_PROXY && !loopback(proxy)))
        {
            return Err(
                "select claude-code-proxy or http://127.0.0.1:PORT on a Claude role".into(),
            );
        }
        let allowed = if self.agent == Agent::Pi {
            PI_READ_TOOLS
        } else {
            READ_TOOLS
        };
        if let Some(tools) = self.tools
            && (!matches!(self.agent, Agent::Omp | Agent::Pi)
                || tools.split(',').any(|tool| {
                    !identifier(tool) || (read && !allowed.split(',').any(|t| t == tool))
                }))
        {
            return Err("use an OMP or Pi tools list within the role's access".into());
        }
        let b = self.base;
        let has_quota = b.fallback_model.is_some()
            || b.quota_group.is_some()
            || b.quota_min_remaining.is_some();
        if has_quota
            && (self.agent != Agent::Agy
                || !b.fallback_model.as_deref().is_some_and(model_id)
                || b.quota_group.as_ref().is_some_and(|s| s.trim().is_empty())
                || b.quota_min_remaining
                    .is_some_and(|v| !(v > 0.0 && v <= 1.0)))
        {
            return Err("quota fallback requires an agy fallback_model, a nonempty group and a threshold in (0, 1]".into());
        }
        Ok(())
    }
}
