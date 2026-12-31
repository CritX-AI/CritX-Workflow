//! Install-time admission of current native OCI observations. Declarative
//! RuntimeQualificationRecord flags are never sufficient for enrollment.
//! This is the cooperating-owner attestation boundary: it checks exact retained
//! observations and current installed bytes, not truth against a malicious owner.
use super::*;
use critx_runners::engine::local::{SANDBOX_PROFILE, cpu_quota};
use std::{collections::BTreeSet, os::unix::fs::MetadataExt};
const FRESH_INSTALL_MS: u64 = 5 * 60 * 1000;
fn needed(ok: bool) -> Result<()> {
    if ok { Ok(()) } else { Err(Error::Invalid) }
}
fn count(value: &Value, key: &str) -> Result<u64> {
    value
        .as_str()
        .ok_or(Error::Invalid)?
        .lines()
        .find_map(|line| line.strip_prefix(key).and_then(|v| v.parse().ok()))
        .ok_or(Error::Invalid)
}
fn installed_file(file: &InstalledFile) -> Result<()> {
    needed(file.path.is_absolute())?;
    let uid = rustix::process::geteuid().as_raw();
    for path in file.path.ancestors() {
        let m = std::fs::symlink_metadata(path).map_err(|_| Error::Custody)?;
        needed(!m.file_type().is_symlink() && (m.uid() == 0 || m.uid() == uid))?;
        let sticky_root_directory = m.is_dir() && m.uid() == 0 && m.mode() & 0o1000 != 0;
        needed(m.mode() & 0o022 == 0 || sticky_root_directory)?;
    }
    let opened = File::open(&file.path).map_err(|_| Error::Custody)?;
    let metadata = opened.metadata().map_err(|_| Error::Custody)?;
    needed(metadata.is_file() && metadata.nlink() == 1 && metadata.len() == file.binding.bytes)?;
    let digest = Digest::from_reader(opened).map_err(|_| Error::Custody)?;
    needed(digest == file.binding.digest)
}
/// A fresh installation accepts the source-owned observation vocabulary only.
/// Reopening an existing enrollment uses its bound immutable installation; it
/// does not assert a fresh empirical run or extend the original qualification.
pub(super) fn admit(installation: &Installation, time: u64) -> Result<()> {
    needed(installation.format == "critx-workflow-installation/2")?;
    let mut verified_files = BTreeSet::new();
    for local in &installation.local {
        let q = &local.qualification;
        needed(
            local.manifest.format == "critx-local-registration/2"
                && q.evidence.format == "critx-native-oci-qualification/2",
        )?;
        local
            .mapping_helpers
            .native()
            .validate()
            .map_err(|_| Error::Custody)?;
        for helper in [&local.mapping_helpers.uidmap, &local.mapping_helpers.gidmap] {
            needed(
                local
                    .runtime_dependencies
                    .iter()
                    .any(|f| f.path == helper.path && f.binding == helper.binding),
            )?;
        }
        needed(
            q.profile == SANDBOX_PROFILE
                && q.class == critx_runners::engine::ExecutorClass::LocalSandbox
                && q.observed_at_ms <= time
                && time - q.observed_at_ms <= FRESH_INSTALL_MS
                && q.expires_at_ms > time,
        )?;
        needed(
            q.runtime == local.runtime.binding
                && q.capability == local.capability
                && q.image == local.image
                && local.observed_environment.runtime.as_ref() == Some(&q.runtime),
        )?;
        let row = installation
            .artifacts
            .iter()
            .find(|a| a.binding == q.evidence)
            .ok_or(Error::Invalid)?;
        let raw = row.open()?;
        let evidence: Value = decode(&raw.bytes, 8 * 1024 * 1024)?;
        needed(
            evidence["format"] == "critx-native-oci-qualification/2"
                && evidence["observed_at_ms"] == q.observed_at_ms
                && evidence["runtime"]
                    == serde_json::to_value(&local.runtime.binding).map_err(|_| Error::Invalid)?
                && evidence["tool"]
                    == serde_json::to_value(&local.tool.binding).map_err(|_| Error::Invalid)?,
        )?;
        needed(
            evidence["limits"] == serde_json::to_value(&q.limits).map_err(|_| Error::Invalid)?
                && evidence["runtime_arguments"]
                    == serde_json::to_value(&local.runtime_arguments)
                        .map_err(|_| Error::Invalid)?
                && evidence["runtime_environment"]
                    == serde_json::to_value(&local.runtime_environment)
                        .map_err(|_| Error::Invalid)?,
        )?;
        needed(
            evidence["mapping_helpers"]
                == serde_json::to_value(&local.mapping_helpers).map_err(|_| Error::Invalid)?,
        )?;
        let source = Digest::from_bytes(include_bytes!("../../examples/native_engine.rs"));
        let cases_source =
            Digest::from_bytes(include_bytes!("../../examples/native_engine/cases.rs"));
        let faults_source =
            Digest::from_bytes(include_bytes!("../../examples/native_engine/faults.rs"));
        needed(
            evidence["qualifier"]["source_sha256"] == source.as_str()
                && evidence["qualifier"]["cases_source_sha256"] == cases_source.as_str()
                && evidence["qualifier"]["faults_source_sha256"] == faults_source.as_str(),
        )?;
        let dependency_inventory = installation
            .artifacts
            .iter()
            .find(|a| a.binding.id == "native-dependency-inventory")
            .ok_or(Error::Invalid)?;
        needed(
            evidence["qualifier"]["dependency_inventory_sha256"]
                == dependency_inventory.binding.digest.as_str(),
        )?;
        let qualifier = InstalledFile {
            path: PathBuf::from(
                evidence["qualifier"]["path"]
                    .as_str()
                    .ok_or(Error::Invalid)?,
            ),
            binding: serde_json::from_value(evidence["qualifier"]["binding"].clone())
                .map_err(|_| Error::Invalid)?,
        };
        let expected = local
            .runtime_dependencies
            .iter()
            .map(|f| serde_json::json!({"path":f.path,"binding":f.binding}))
            .collect::<Vec<_>>();
        needed(evidence["dependency_closure"] == Value::Array(expected))?;
        for file in
            local
                .runtime_dependencies
                .iter()
                .chain([&local.runtime, &local.tool, &qualifier])
        {
            if verified_files.insert((
                file.path.clone(),
                file.binding.digest.clone(),
                file.binding.bytes,
            )) {
                installed_file(file)?;
            }
        }
        let kernel =
            std::fs::read_to_string("/proc/sys/kernel/osrelease").map_err(|_| Error::Storage)?;
        needed(local.observed_environment.kernel.as_deref() == Some(kernel.trim()))?;
        let image = evidence["image"]
            .as_array()
            .and_then(|a| a.first())
            .ok_or(Error::Invalid)?;
        needed(
            image["Id"] == local.image
                || image["Id"]
                    .as_str()
                    .is_some_and(|v| format!("sha256:{v}") == local.image),
        )?;
        let controls = &evidence["controls"];
        let p = &controls["probe"];
        needed(p["format"] == "critx-native-oci-probe/1" && p["kernel"] == kernel.trim())?;
        needed(
            p["cpu_max"] == format!("{} 100000", cpu_quota(&q.limits)?)
                && p["cpu_burst"] == "0"
                && p["memory_max"] == q.limits.memory_bytes.to_string()
                && p["swap_max"] == "0"
                && p["pids_max"] == q.limits.processes.to_string(),
        )?;
        needed(
            count(&p["cpu_after"], "nr_throttled ")? > count(&p["cpu_before"], "nr_throttled ")?
                && p["process_limit_observed"] == true
                && count(&p["pids_events"], "max ")? > 0,
        )?;
        needed(
            p["root_readonly"] == true
                && p["input_readonly"] == true
                && p["tool_readonly"] == true
                && p["output_enospc_bytes"] == q.limits.output_bytes
                && p["scratch_enospc_bytes"] == q.limits.scratch_bytes,
        )?;
        needed(
            p["network_routes"]
                .as_str()
                .is_some_and(|v| v.lines().count() == 1)
                && p["sockets"] == serde_json::json!([])
                && p["devices"].as_array().is_some_and(|a| {
                    a.iter().all(|v| {
                        matches!(
                            v.as_str(),
                            Some("null" | "zero" | "full" | "random" | "urandom" | "tty")
                        )
                    })
                }),
        )?;
        let environment = local
            .observed_environment
            .variables
            .iter()
            .map(|v| match &v.value {
                TypedValue::String(s) => Ok((v.name.clone(), Value::String(s.clone()))),
                _ => Err(Error::Invalid),
            })
            .collect::<Result<serde_json::Map<String, Value>>>()?;
        needed(p["environment"] == Value::Object(environment))?;
        let uid = rustix::process::geteuid().as_raw().to_string();
        let observed_uid = p["uid_status"]
            .as_str()
            .ok_or(Error::Invalid)?
            .lines()
            .find_map(|line| line.strip_prefix("Uid:\t"))
            .ok_or(Error::Invalid)?;
        needed(
            observed_uid.split_whitespace().count() == 4
                && observed_uid.split_whitespace().all(|v| v == uid),
        )?;
        for probe in [
            controls,
            &evidence["memory"],
            &evidence["timeout_descendants"],
        ] {
            let inspected = &probe["inspect"][0];
            let state = &inspected["State"];
            let host = &inspected["HostConfig"];
            needed(
                state["Running"] == false
                    && state["Pid"] == 0
                    && host["ReadonlyRootfs"] == true
                    && host["NetworkMode"] == "none"
                    && host["Init"] == false,
            )?;
            needed(host["Devices"].as_array().is_some_and(Vec::is_empty))?;
            let mounts = inspected["Mounts"].as_array().ok_or(Error::Invalid)?;
            needed(
                mounts.len() == 4
                    && mounts.iter().all(|m| {
                        matches!(
                            m["Destination"].as_str(),
                            Some("/input" | "/critx/tool" | "/output" | "/scratch")
                        )
                    }),
            )?;
            let spec = &probe["oci_spec"];
            needed(
                spec["root"]["readonly"] == true
                    && spec["process"]["noNewPrivileges"] == true
                    && spec.get("hooks").is_none_or(|h| {
                        h.as_object().is_some_and(|o| {
                            o.values().all(|v| v.as_array().is_some_and(Vec::is_empty))
                        })
                    }),
            )?;
        }
        needed(
            evidence["memory"]["inspect"][0]["State"]["OOMKilled"] == true
                && evidence["timeout_descendants"]["inspect"][0]["State"]["ExitCode"] == 137,
        )?;
        let observed = evidence["observed_opened_closure"]
            .as_array()
            .ok_or(Error::Invalid)?;
        let closure = local
            .runtime_dependencies
            .iter()
            .chain([&local.runtime, &local.tool])
            .map(|f| std::fs::canonicalize(&f.path).map_err(|_| Error::Custody))
            .collect::<Result<BTreeSet<_>>>()?;
        needed(
            !observed.is_empty()
                && observed
                    .iter()
                    .all(|v| v.as_str().is_some_and(|s| closure.contains(Path::new(s)))),
        )?;
        needed(
            q.cgroup_v2_cpu_memory_pids
                && q.read_only_mounts_and_root
                && q.no_network_devices_or_sockets
                && q.timeout_and_descendant_stop
                && q.fixed_runtime_dependency_closure,
        )?;
        if let Some(case_row) = installation
            .artifacts
            .iter()
            .find(|a| a.binding.id == "native-engine-case-observations")
        {
            let case_bytes = case_row.open()?;
            let cases: Value = decode(&case_bytes.bytes, 8 * 1024 * 1024)?;
            needed(
                cases["format"] == "critx-native-engine-cases/1"
                    && cases["population"] == evidence["source_case_population"],
            )?;
            let population = cases["population"].as_array().ok_or(Error::Invalid)?;
            let rows = cases["cases"].as_array().ok_or(Error::Invalid)?;
            needed(
                population.len() == 31
                    && rows.len() == population.len()
                    && population.iter().all(|id| {
                        rows.iter()
                            .filter(|r| r["case"] == *id && r["expectation_matched"] == true)
                            .count()
                            == 1
                    }),
            )?;
        }
    }
    Ok(())
}
