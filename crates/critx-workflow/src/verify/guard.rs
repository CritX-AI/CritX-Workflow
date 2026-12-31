//! Recompute the native lifetime decision. An exit code alone proves no settlement.
use super::{MEMORY, Result, SECONDS, invalid, scan};
use serde::Deserialize;
use std::path::Path;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Admission {
    format: String,
    guard_id: String,
    state: String,
    candidate_started: (),
    reason: (),
    memory_mib: u64,
    seconds: u64,
    unit: String,
    description: String,
    scope: Scope,
}
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Scope {
    machine_id: String,
    boot_id: String,
    invocation_id: String,
    device: u64,
    inode: u64,
    cgroup: String,
}
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Completion {
    format: String,
    guard_id: String,
    admission_sha256: String,
    wrapper_exit_code: i32,
    quiescent: bool,
    reason: String,
    observations: Observations,
}
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Observations {
    #[serde(deserialize_with = "Deserialize::deserialize")]
    unit: Option<Unit>,
    scope: Observed,
}
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Observed {
    state: String,
    machine_id: String,
    boot_id: String,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    device: Option<u64>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    inode: Option<u64>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    populated: Option<u8>,
}
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "PascalCase")]
struct Unit {
    #[serde(rename = "InvocationID")]
    invocation_id: String,
    active_state: String,
    description: String,
    sub_state: String,
    load_state: String,
    control_group: String,
}
fn hex(s: &str) -> bool {
    s.len() == 32
        && s.bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}
fn boot(id: &str) -> bool {
    id.split('-').map(str::len).eq([8, 4, 4, 4, 12]) && hex(&id.replace('-', ""))
}
fn reason(original: &Scope, obs: &Observations) -> Option<&'static str> {
    let s = &obs.scope;
    if original.machine_id != s.machine_id || !boot(&s.boot_id) {
        return None;
    }
    if obs.unit.as_ref().is_some_and(|u| !valid_unit(u)) {
        return None;
    }
    let empty = s.device.is_none() && s.inode.is_none() && s.populated.is_none();
    if original.boot_id != s.boot_id {
        return (s.state == "boot_changed" && empty).then_some("original_boot_ended");
    }
    let unit = obs.unit.as_ref()?;
    if unit.invocation_id == original.invocation_id
        && !matches!(unit.active_state.as_str(), "inactive" | "failed")
    {
        return None;
    }
    let same = s.device == Some(original.device) && s.inode == Some(original.inode);
    match s.state.as_str() {
        "absent" if empty => Some("original_scope_retired"),
        "replaced"
            if !same
                && s.device.is_some()
                && s.inode.is_some()
                && s.populated.is_none_or(|n| n < 2) =>
        {
            Some("original_scope_retired")
        }
        "same" if same && s.populated == Some(0) => Some("original_scope_empty"),
        _ => None,
    }
}
fn valid_unit(unit: &Unit) -> bool {
    (unit.invocation_id.is_empty() || hex(&unit.invocation_id))
        && matches!(
            unit.load_state.as_str(),
            "loaded" | "not-found" | "error" | "masked" | "stub" | "merged" | "bad-setting"
        )
        && matches!(
            unit.active_state.as_str(),
            "active"
                | "inactive"
                | "failed"
                | "activating"
                | "deactivating"
                | "reloading"
                | "maintenance"
                | "refreshing"
        )
        && ![
            &unit.control_group,
            &unit.description,
            &unit.load_state,
            &unit.sub_state,
            &unit.active_state,
        ]
        .iter()
        .any(|s| s.len() > 4096 || s.chars().any(char::is_control))
}
pub(super) fn pair(dir: &Path, exit: i32) -> Result<()> {
    let raw = scan::read_bounded_regular(&dir.join("admission.json"), 16384, "guard admission")?;
    let end = scan::read_bounded_regular(
        &dir.join("admission.json.completion.json"),
        16384,
        "guard completion",
    )?;
    let a: Admission =
        serde_json::from_value(critx_wire::parse_unique_json(&raw).map_err(invalid)?)
            .map_err(invalid)?;
    let c: Completion =
        serde_json::from_value(critx_wire::parse_unique_json(&end).map_err(invalid)?)
            .map_err(invalid)?;
    let s = &a.scope;
    let ((), ()) = (a.reason, a.candidate_started);
    if a.format != "critx.guard-admission/2"
        || a.state != "admitted"
        || a.memory_mib != MEMORY
        || a.seconds != SECONDS
        || !hex(&a.guard_id)
        || !hex(&s.machine_id)
        || !hex(&s.invocation_id)
        || !boot(&s.boot_id)
        || !matches!(
            a.unit.as_str(),
            "critx-validation.service" | "critx-validation-2.service"
        )
        || a.description != format!("critx-validation-{}", a.guard_id)
        || !s.cgroup.starts_with("/sys/fs/cgroup/")
        || !s.cgroup.ends_with(&format!("/{}", a.unit))
        || s.cgroup
            .split('/')
            .skip(1)
            .any(|p| matches!(p, "" | "." | "..") || p.chars().any(char::is_control))
        || c.format != "critx.guard-completion/1"
        || a.guard_id != c.guard_id
        || c.wrapper_exit_code != exit
        || !c.quiescent
        || c.admission_sha256 != format!("sha256:{}", critx_wire::sha256_hex(&raw))
        || reason(s, &c.observations) != Some(c.reason.as_str())
    {
        return Err(invalid("unsettled or mismatched guard pair"));
    }
    Ok(())
}

#[cfg(test)]
pub(super) fn fixture(
    dir: &Path,
    n: u8,
    state: &str,
) -> std::result::Result<(), Box<dyn std::error::Error>> {
    use serde_json::json;
    let guard = "a".repeat(32);
    let machine = "b".repeat(32);
    let invocation = "c".repeat(32);
    let boot = "01234567-89ab-cdef-0123-456789abcdef";
    let unit = "critx-validation.service";
    let description = format!("critx-validation-{guard}");
    let admission = serde_json::to_vec(
        &json!({"format":"critx.guard-admission/2","guard_id":guard,"state":"admitted","candidate_started":null,
        "reason":null,"memory_mib":MEMORY,"seconds":SECONDS,"unit":unit,"description":description,
        "scope":{"machine_id":machine,"invocation_id":invocation,"boot_id":boot,"cgroup":format!("/sys/fs/cgroup/{unit}"),"device":1,"inode":2}}),
    )?;
    let pin = format!("sha256:{}", critx_wire::sha256_hex(&admission));
    std::fs::write(dir.join("admission.json"), admission)?;
    let complete = |n, active: &str| {
        serde_json::to_vec(
            &json!({"format":"critx.guard-completion/1","guard_id":guard,
       "admission_sha256":pin,"wrapper_exit_code":0,"quiescent":true,"reason":"original_scope_empty",
       "observations":{"unit":{"InvocationID":invocation,"ActiveState":active,"LoadState":"loaded","Description":description,"SubState":"dead","ControlGroup":""},
       "scope":{"state":"same","machine_id":machine,"boot_id":boot,"device":1,"inode":2,"populated":n}}}),
        )
    };
    std::fs::write(
        dir.join("admission.json.completion.json"),
        complete(n, state)?,
    )?;
    Ok(())
}

#[cfg(test)]
#[test]
fn settlement_needs_both_originals_and_quiescent_matching_scope()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let temp = tempfile::tempdir()?;
    let dir = temp.path();
    fixture(dir, 0, "inactive")?;
    std::fs::remove_file(dir.join("admission.json.completion.json"))?;
    assert!(pair(dir, 0).is_err());
    for (n, state, ok) in [
        (0, "inactive", true),
        (0, "active", false),
        (1, "inactive", false),
        (0, "other", false),
    ] {
        fixture(dir, n, state)?;
        assert_eq!(pair(dir, 0).is_ok(), ok);
        assert!(pair(dir, 1).is_err());
    }
    std::fs::write(dir.join("admission.json"), "{}")?;
    assert!(pair(dir, 0).is_err());
    Ok(())
}
