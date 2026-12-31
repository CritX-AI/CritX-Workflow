//! Claude Code project files: embedded declarative templates and the one rule
//! for adding entries to a settings file this installation does not own.

use std::collections::BTreeMap;

use serde_json::{Map, Value};

use super::{record::Addition, substitute_json};

pub(crate) const CRITIC_AGENT: &str =
    include_str!("../../assets/hosts/claude-code/agents/critx-critic.md");
pub(crate) const STATUS_SKILL: &str =
    include_str!("../../assets/hosts/claude-code/skills/critx-status/SKILL.md");
const SETTINGS: &str = include_str!("../../assets/hosts/claude-code/settings.json");
const MCP: &str = include_str!("../../assets/hosts/claude-code/mcp.json");

pub(crate) const SETTINGS_PATH: &str = ".claude/settings.local.json";
pub(crate) const PROJECT_SETTINGS_PATH: &str = ".claude/settings.json";
/// A separately maintained plugin whose hooks also validate every edit.
pub(crate) const OVERLAPPING_PLUGIN: &str = "critx-hephaestus@";
pub(crate) const MCP_PATH: &str = ".mcp.json";
pub(crate) const MCP_SERVER_NAMES: [&str; 3] = ["critx-workflow", "critx-cert", "regen"];
pub(crate) const SKILLS_DIR: &str = ".claude/skills";
pub(crate) const CRITIC_PATH: &str = ".claude/agents/critx-critic.md";

fn template(text: &str) -> Value {
    serde_json::from_str(text).unwrap_or(Value::Null)
}

/// The MCP servers to register: every template server whose tool is present.
/// Returns the filled servers and the names left out.
pub(crate) fn mcp_servers(values: &BTreeMap<String, String>) -> (Map<String, Value>, Vec<String>) {
    let mut servers = Map::new();
    let mut skipped = Vec::new();
    if let Some(entries) = template(MCP)["mcpServers"].as_object() {
        for (name, server) in entries {
            match substitute_json(server, values) {
                Ok(server) => {
                    servers.insert(name.clone(), server);
                }
                Err(_) => skipped.push(name.clone()),
            }
        }
    }
    (servers, skipped)
}

/// Which permission rules an installation writes beside its two hooks. Rules
/// in a settings file are the owner's decision, so the default writes none.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) enum Permissions {
    /// The hooks and no permission rule.
    None,
    /// The hooks and the `ask` rules for publication commands.
    Ask,
    /// The hooks, the `ask` rules and the `allow` rules for the read-only checks.
    Full,
}

impl Permissions {
    pub(crate) const ALL: [Self; 3] = [Self::None, Self::Ask, Self::Full];

    pub(crate) fn parse(text: &str) -> Result<Self, String> {
        Self::ALL
            .into_iter()
            .find(|choice| choice.name() == text)
            .ok_or_else(|| format!("--permissions {text:?} is not one of none, ask, full"))
    }

    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Ask => "ask",
            Self::Full => "full",
        }
    }

    /// The least choice that writes an entry at this place of the settings file.
    pub(crate) fn needed(pointer: &[String]) -> Self {
        match pointer {
            [first, second] if first == "permissions" && second == "allow" => Self::Full,
            [first, ..] if first == "permissions" => Self::Ask,
            _ => Self::None,
        }
    }
}

/// The hook entries and, as far as `permissions` selects them, the permission
/// rules to add. A rule that names a tool or an MCP server this installation
/// does not register is left out.
pub(crate) fn settings(
    values: &BTreeMap<String, String>,
    servers: &Map<String, Value>,
    permissions: Permissions,
) -> Value {
    let mut settings = template(SETTINGS);
    if let Some(rules) = settings
        .get_mut("permissions")
        .and_then(Value::as_object_mut)
    {
        rules.retain(|list, _| {
            Permissions::needed(&["permissions".to_owned(), list.clone()]) <= permissions
        });
        if rules.is_empty() {
            // No rule selected: the settings file gets no `permissions` member from here.
            settings
                .as_object_mut()
                .map(|members| members.remove("permissions"));
        }
    }
    if let Some(hooks) = settings.get_mut("hooks") {
        *hooks = substitute_json(hooks, values).unwrap_or(Value::Null);
    }
    for list in ["allow", "ask"] {
        if let Some(rules) = settings
            .pointer_mut(&format!("/permissions/{list}"))
            .and_then(Value::as_array_mut)
        {
            *rules = rules
                .iter()
                .filter_map(|rule| substitute_json(rule, values).ok())
                .filter(|rule| {
                    rule.as_str()
                        .and_then(|rule| rule.strip_prefix("mcp__"))
                        .and_then(|rest| rest.split_once("__"))
                        .is_none_or(|(server, _)| servers.contains_key(server))
                })
                .collect();
        }
    }
    settings
}

/// Add every array element of `wanted` that `target` does not hold yet, at
/// the same place, and report exactly what was added. Objects are entered,
/// created when absent; a scalar in `wanted` is not an entry and is ignored.
/// Nothing that is already in `target` is changed, moved or removed.
pub(crate) fn add_entries(target: &mut Value, wanted: &Value) -> Result<Vec<Addition>, String> {
    let mut added = Vec::new();
    add_at(target, wanted, &mut Vec::new(), &mut added)?;
    Ok(added)
}

fn add_at(
    target: &mut Value,
    wanted: &Value,
    pointer: &mut Vec<String>,
    added: &mut Vec<Addition>,
) -> Result<(), String> {
    let Some(wanted) = wanted.as_object() else {
        return Ok(());
    };
    if target.is_null() {
        *target = Value::Object(Map::new());
    }
    let map = target
        .as_object_mut()
        .ok_or_else(|| format!("{} is not an object", pointer.join(".")))?;
    for (key, value) in wanted {
        pointer.push(key.clone());
        match value {
            Value::Array(items) => {
                let slot = map
                    .entry(key.clone())
                    .or_insert_with(|| Value::Array(Vec::new()));
                let list = slot
                    .as_array_mut()
                    .ok_or_else(|| format!("{} is not an array", pointer.join(".")))?;
                for item in items {
                    if !list.contains(item) {
                        list.push(item.clone());
                        added.push(Addition {
                            pointer: pointer.clone(),
                            key: None,
                            value: item.clone(),
                            replaced: None,
                            disabled: false,
                        });
                    }
                }
            }
            Value::Object(_) => {
                let slot = map.entry(key.clone()).or_insert(Value::Null);
                add_at(slot, value, pointer, added)?;
            }
            _ => {}
        }
        pointer.pop();
    }
    Ok(())
}

/// One member someone else defined differently under a name we register.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Differing {
    pub name: String,
    pub existing: Value,
    pub wanted: Value,
}

/// Add each named member of `wanted` to the map at `key`. A member that is
/// already there with other content belongs to someone else: it is kept and
/// reported, unless `replace` is set; then it is replaced and the addition
/// keeps the earlier member so that removing it restores that member.
pub(crate) fn add_members(
    target: &mut Value,
    key: &str,
    wanted: &Map<String, Value>,
    replace: bool,
) -> Result<(Vec<Addition>, Vec<Differing>), String> {
    if target.is_null() {
        *target = Value::Object(Map::new());
    }
    let slot = target
        .as_object_mut()
        .ok_or("document is not an object")?
        .entry(key.to_owned())
        .or_insert_with(|| Value::Object(Map::new()));
    let map = slot
        .as_object_mut()
        .ok_or_else(|| format!("{key} is not an object"))?;
    let mut added = Vec::new();
    let mut differing = Vec::new();
    for (name, value) in wanted {
        let replaced = match map.get(name) {
            Some(existing) if existing == value => continue,
            Some(existing) if !replace => {
                differing.push(Differing {
                    name: name.clone(),
                    existing: existing.clone(),
                    wanted: value.clone(),
                });
                continue;
            }
            Some(existing) => Some(existing.clone()),
            None => None,
        };
        map.insert(name.clone(), value.clone());
        added.push(Addition {
            pointer: vec![key.to_owned()],
            key: Some(name.clone()),
            value: value.clone(),
            replaced,
            disabled: false,
        });
    }
    Ok((added, differing))
}

/// Put one recorded addition back (for `host enable`). Returns whether the
/// document changed.
pub(crate) fn insert_entry(target: &mut Value, addition: &Addition) -> Result<bool, String> {
    let mut current = target;
    for key in &addition.pointer {
        if current.is_null() {
            *current = Value::Object(Map::new());
        }
        current = current
            .as_object_mut()
            .ok_or_else(|| format!("{} is not an object", addition.pointer.join(".")))?
            .entry(key.clone())
            .or_insert(Value::Null);
    }
    if let Some(name) = &addition.key {
        if current.is_null() {
            *current = Value::Object(Map::new());
        }
        let map = current
            .as_object_mut()
            .ok_or_else(|| format!("{} is not an object", addition.pointer.join(".")))?;
        if map.get(name) == Some(&addition.value) {
            return Ok(false);
        }
        map.insert(name.clone(), addition.value.clone());
    } else {
        if current.is_null() {
            *current = Value::Array(Vec::new());
        }
        let list = current
            .as_array_mut()
            .ok_or_else(|| format!("{} is not an array", addition.pointer.join(".")))?;
        if list.contains(&addition.value) {
            return Ok(false);
        }
        list.push(addition.value.clone());
    }
    Ok(true)
}

/// Enabled CritX plugins that also validate every edit in this project, by
/// the settings file that enables them. A `false` in the local file wins.
pub(crate) fn overlapping_plugins(root: &std::path::Path) -> Vec<(String, &'static str)> {
    let read = |path: &str| super::read_json(&root.join(path)).ok();
    let local = read(SETTINGS_PATH);
    let mut found = Vec::new();
    for file in [SETTINGS_PATH, PROJECT_SETTINGS_PATH] {
        let Some(settings) = read(file) else { continue };
        for (name, enabled) in settings["enabledPlugins"].as_object().into_iter().flatten() {
            let overridden = local
                .as_ref()
                .is_some_and(|local| local["enabledPlugins"][name] == Value::Bool(false));
            if name.starts_with(OVERLAPPING_PLUGIN)
                && *enabled == Value::Bool(true)
                && !overridden
                && !found.iter().any(|(known, _)| known == name)
            {
                found.push((name.clone(), file));
            }
        }
    }
    found
}

/// Remove exactly the recorded additions that are still present and unchanged,
/// then drop containers this left empty. Returns how many were removed.
pub(crate) fn remove_entries(target: &mut Value, added: &[Addition]) -> usize {
    let mut removed = 0;
    for addition in added.iter().filter(|addition| !addition.disabled) {
        let Some(container) = addition
            .pointer
            .iter()
            .try_fold(&mut *target, |value, key| value.get_mut(key))
        else {
            continue;
        };
        match (&addition.key, container) {
            (Some(key), Value::Object(map)) if map.get(key) == Some(&addition.value) => {
                match &addition.replaced {
                    Some(earlier) => map.insert(key.clone(), earlier.clone()),
                    None => map.remove(key),
                };
                removed += 1;
            }
            (None, Value::Array(list)) => {
                if let Some(index) = list.iter().position(|item| item == &addition.value) {
                    list.remove(index);
                    removed += 1;
                }
            }
            _ => {}
        }
    }
    for addition in added {
        prune(target, &addition.pointer);
    }
    removed
}

fn prune(target: &mut Value, pointer: &[String]) {
    let Some((first, rest)) = pointer.split_first() else {
        return;
    };
    let Some(map) = target.as_object_mut() else {
        return;
    };
    if let Some(child) = map.get_mut(first) {
        prune(child, rest);
        let empty = match child {
            Value::Array(list) => list.is_empty(),
            Value::Object(inner) => inner.is_empty(),
            _ => false,
        };
        if empty {
            map.remove(first);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::operations::Check;
    use serde_json::json;

    fn values() -> BTreeMap<String, String> {
        BTreeMap::from([
            ("root".to_owned(), "/project".to_owned()),
            (
                "critx-workflow".to_owned(),
                "/tools/critx-workflow".to_owned(),
            ),
            (
                "critx-workflow-mcp".to_owned(),
                "/tools/critx-workflow-mcp".to_owned(),
            ),
        ])
    }

    #[test]
    fn templates_are_declarative_and_name_only_crate_commands() {
        let (servers, skipped) = mcp_servers(&values());
        assert_eq!(servers.keys().collect::<Vec<_>>(), ["critx-workflow"]);
        assert_eq!(skipped, ["critx-cert", "regen"]);
        assert_eq!(
            servers["critx-workflow"]["args"],
            json!(["--root", "/project"])
        );
        // The default writes the three hooks and no rule; `ask` adds only the ask rules.
        let hooks_only = settings(&values(), &servers, Permissions::None);
        assert_eq!(hooks_only["hooks"].as_object().map(Map::len), Some(3));
        assert!(hooks_only.get("permissions").is_none());
        let asking = settings(&values(), &servers, Permissions::Ask);
        assert_eq!(asking["hooks"], hooks_only["hooks"]);
        assert_eq!(
            asking["permissions"]
                .as_object()
                .map(|rules| rules.keys().cloned().collect::<Vec<_>>()),
            Some(vec!["ask".to_owned()])
        );
        assert_eq!(Permissions::parse("ask"), Ok(Permissions::Ask));
        assert!(Permissions::parse("all").is_err());
        let settings = settings(&values(), &servers, Permissions::Full);
        assert_eq!(settings["permissions"]["ask"], asking["permissions"]["ask"]);
        for (event, route) in [
            ("SessionStart", "session-start"),
            ("PreToolUse", "pre-tool"),
            ("PostToolUse", "post-tool"),
        ] {
            let hook = &settings["hooks"][event][0]["hooks"][0];
            // Exec form: an executable and an argument vector, never a shell line.
            assert_eq!(hook["command"], "/tools/critx-workflow");
            assert_eq!(
                hook["args"],
                json!(["host", "hook", route, "--root", "/project"])
            );
            assert!(
                hook["timeout"]
                    .as_u64()
                    .is_some_and(|seconds| seconds <= 30)
            );
        }
        let allow: Vec<&str> = settings["permissions"]["allow"]
            .as_array()
            .map(|rules| rules.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        // An unregistered server's tools are not pre-approved.
        assert!(
            allow
                .iter()
                .all(|rule| !rule.starts_with("mcp__critx-cert__"))
        );
        assert!(allow.contains(&"mcp__critx-workflow__critx_workflow_capabilities"));
        // Every read-only check of the library is pre-approved, and nothing that writes.
        for check in Check::ALL {
            let rule = format!("Bash(/tools/critx-workflow {} *)", check.command());
            assert!(allow.contains(&rule.as_str()), "{rule}");
        }
        for rule in &allow {
            if let Some(command) = rule.strip_prefix("Bash(/tools/critx-workflow ") {
                let name = command.trim_end_matches(" *)");
                assert!(
                    Check::ALL.iter().any(|check| check.command() == name)
                        || [
                            "host status",
                            "host check",
                            "archive-verify",
                            "review-prepare",
                            "native-validate"
                        ]
                        .contains(&name),
                    "{rule} pre-approves a route that is not a read-only check"
                );
            }
        }
        assert_eq!(
            settings["permissions"]["ask"],
            json!([
                "Bash(git push *)",
                "Bash(gh release *)",
                "Bash(cargo publish *)"
            ])
        );
        for template in [CRITIC_AGENT, STATUS_SKILL] {
            assert!(template.starts_with("---\nname: critx-"));
        }
        assert!(STATUS_SKILL.contains("disable-model-invocation: true"));
        assert!(CRITIC_AGENT.contains("permissionMode: plan") && !CRITIC_AGENT.contains("Write"));
    }

    #[test]
    fn entries_are_added_beside_foreign_ones_and_removed_exactly() -> Result<(), String> {
        let foreign = json!({
            "disabledMcpjsonServers": ["critx-workflow"],
            "hooks": {"SessionStart": [{"matcher": "^(startup)$", "hooks": [{"type": "command", "command": "bash 'herdr-agent-state.sh' session", "timeout": 10}]}]},
            "permissions": {"allow": ["Bash(ls *)"]}
        });
        let (servers, _) = mcp_servers(&values());
        let wanted = settings(&values(), &servers, Permissions::Full);
        let mut merged = foreign.clone();
        let added = add_entries(&mut merged, &wanted)?;
        assert_eq!(
            merged["hooks"]["SessionStart"][0],
            foreign["hooks"]["SessionStart"][0]
        );
        assert_eq!(
            merged["hooks"]["SessionStart"].as_array().map(Vec::len),
            Some(2)
        );
        assert_eq!(merged["permissions"]["allow"][0], "Bash(ls *)");
        assert_eq!(
            merged["disabledMcpjsonServers"],
            foreign["disabledMcpjsonServers"]
        );
        // A second installation adds nothing: every entry is already there.
        assert!(add_entries(&mut merged.clone(), &wanted)?.is_empty());
        let mut restored = merged.clone();
        assert_eq!(remove_entries(&mut restored, &added), added.len());
        assert_eq!(restored, foreign);
        // An entry the owner changed meanwhile is no longer ours and stays.
        let mut changed = merged;
        changed["permissions"]["ask"][0] = json!("Bash(git push origin *)");
        remove_entries(&mut changed, &added);
        assert_eq!(
            changed["permissions"]["ask"],
            json!(["Bash(git push origin *)"])
        );
        // Into an empty document, and back to nothing.
        let mut empty = Value::Null;
        let added = add_entries(&mut empty, &wanted)?;
        remove_entries(&mut empty, &added);
        assert_eq!(empty, json!({}));
        assert!(add_entries(&mut json!({"hooks": []}), &wanted).is_err());
        Ok(())
    }

    #[test]
    fn a_server_defined_by_someone_else_is_refused() -> Result<(), String> {
        let (servers, _) = mcp_servers(&values());
        let mut document = json!({"mcpServers": {"other": {"command": "x"}}});
        let (added, _) = add_members(&mut document, "mcpServers", &servers, false)?;
        assert_eq!(added.len(), 1);
        assert!(
            add_members(&mut document.clone(), "mcpServers", &servers, false)?
                .0
                .is_empty()
        );
        let mut restored = document.clone();
        remove_entries(&mut restored, &added);
        assert_eq!(restored, json!({"mcpServers": {"other": {"command": "x"}}}));
        let original =
            json!({"mcpServers": {"critx-workflow": {"command": "/elsewhere", "args": []}}});
        // Kept and reported by default ...
        let mut kept = original.clone();
        let (added, differing) = add_members(&mut kept, "mcpServers", &servers, false)?;
        assert!(added.is_empty() && kept == original);
        assert_eq!(differing[0].name, "critx-workflow");
        assert_eq!(differing[0].existing["command"], "/elsewhere");
        // ... replaced under --fix, and restored exactly when removed.
        let mut fixed = original.clone();
        let (added, differing) = add_members(&mut fixed, "mcpServers", &servers, true)?;
        assert!(
            differing.is_empty()
                && fixed["mcpServers"]["critx-workflow"]["command"] == "/tools/critx-workflow-mcp"
        );
        assert_eq!(remove_entries(&mut fixed, &added), 1);
        assert_eq!(fixed, original);
        // Disable takes an entry out; enable puts it back.
        let mut document = json!({});
        let (mut added, _) = add_members(&mut document, "mcpServers", &servers, false)?;
        remove_entries(&mut document, &added);
        added[0].disabled = true;
        assert_eq!(remove_entries(&mut document, &added), 0);
        assert!(insert_entry(&mut document, &added[0])?);
        assert!(!insert_entry(&mut document, &added[0])?);
        assert_eq!(
            document["mcpServers"]["critx-workflow"],
            servers["critx-workflow"]
        );
        Ok(())
    }
}
