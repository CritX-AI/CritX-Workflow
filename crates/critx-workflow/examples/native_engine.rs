//! Disposable, source-owned OCI qualification and real Workflow installation.
//! Run only through examples/native_engine/qualify.py; no registration/receipt
//! factory is decoded from a file. Operator input chooses installed native files.

#[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
fn main() -> std::process::ExitCode {
    eprintln!("native_engine requires Linux x86_64");
    std::process::ExitCode::FAILURE
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
use critx_runners::engine::{
    CapabilityDescriptor, ExecutorClass, PolicyDefinition, ProfilePolicy, RegistryManifest,
    local::*,
};
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
use critx_runners::engine::{
    ComponentIdentity, Dispatch, EnvironmentVariable, Parameter, ParameterRule, ParameterSchema,
    ParameterType, Stage, ToolEnvironment, TypedValue, provider::Delivery,
};
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
use critx_state::{
    ledger::Permission,
    runtime::{
        ActivityClass, AdmissionDisposition, ArtifactBinding, AuthorityRequirements, ControlAction,
        ControlReceipt, EffectClass, ExecutionLimits, ExecutionState, Operation, ProviderIdentity,
        ReconciliationState, RetryPolicy, RetryStrategy,
    },
};
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
use critx_wire::{ArtifactSet, Bytes, Key, SealedArtifact};
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
use std::sync::Arc;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[derive(Debug)]
struct FixtureReader(critx_protocol::Reader);
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
impl FixtureReader {
    fn new() -> Self {
        Self(critx_protocol::Reader {
            id: "native-fixture".into(),
            version: "1".into(),
            build: env!("CARGO_PKG_VERSION").into(),
        })
    }
}
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
impl ReportReader for FixtureReader {
    fn identity(&self) -> &critx_protocol::Reader {
        &self.0
    }
    fn passed(
        &self,
        stage: &Stage,
        report: &[u8],
        outputs: &ArtifactSet<'_>,
    ) -> critx_runners::engine::local::Result<bool> {
        let v = critx_wire::parse_bounded_json(report, Default::default())
            .map_err(|_| LocalError::Invalid("fixture result"))?;
        let Some(rows) = v["outputs"].as_array() else {
            return Ok(false);
        };
        for row in rows {
            let binding: ArtifactBinding = serde_json::from_value(row.clone())
                .map_err(|_| LocalError::Invalid("fixture output"))?;
            binding.bound(outputs)?;
        }
        Ok(v["check"] == stage.definition.key.as_str()
            && v["complete"] == true
            && v["members"] == json!({"case":true}))
    }
}
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn loaded(root: &Path) -> Result<NativeProvider> {
    let mut h = NativeProvider::load(root)?;
    let ids = h
        .installation()
        .local
        .iter()
        .map(|l| l.registration.clone())
        .collect::<Vec<_>>();
    for id in ids {
        h.attach_reader(&id, Arc::new(FixtureReader::new()))?;
    }
    Ok(h)
}
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
use critx_wire::{Digest, canonical_json_bytes};
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
use critx_workflow::native::*;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
use serde::Deserialize;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
use serde_json::{Value, json};
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
    fs,
    io::{Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
type Result<T, E = Box<dyn std::error::Error>> = std::result::Result<T, E>;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
const PARALLEL: u16 = 3;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    root: PathBuf,
    installation: PathBuf,
    podman: PathBuf,
    oci: PathBuf,
    tool: PathBuf,
    strace: PathBuf,
    dependencies: Vec<PathBuf>,
    image: String,
    storage_root: PathBuf,
    conmon: PathBuf,
    uidmap: PathBuf,
    gidmap: PathBuf,
}
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn require(ok: bool, reason: &str) -> Result<()> {
    if ok { Ok(()) } else { Err(reason.into()) }
}
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn bind(id: &str, format: &str, bytes: &[u8]) -> ArtifactBinding {
    ArtifactBinding {
        id: id.into(),
        format: format.into(),
        digest: Digest::from_bytes(bytes),
        bytes: bytes.len() as u64,
    }
}
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn job_value(value: &critx_runners::engine::provider::JobObservation) -> Value {
    json!({"attempt":value.attempt,"request":value.request,"operation_id":value.operation_id,
        "plan":value.plan,"provider":value.provider,"ledger":value.ledger,
        "execution":value.execution,"reconciliation":value.reconciliation,"state_sha256":value.state_sha256})
}
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn private_dir(path: &Path) -> Result<()> {
    let m = fs::symlink_metadata(path)?;
    require(
        m.is_dir()
            && !m.file_type().is_symlink()
            && m.uid() == rustix::process::geteuid().as_raw()
            && m.mode() & 0o777 == 0o700,
        "owner-only real directory required",
    )
}
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn new_dir(path: &Path) -> Result<()> {
    fs::DirBuilder::new().mode(0o700).create(path)?;
    Ok(())
}
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn save(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut f = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    Ok(())
}
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn file(path: &Path, id: &str) -> Result<HostFile> {
    require(path.is_absolute(), "absolute native file required")?;
    let opened = fs::File::open(path)?;
    let m = opened.metadata()?;
    if !(m.is_file()
        && m.nlink() == 1
        && m.mode() & 0o022 == 0
        && (m.uid() == 0 || m.uid() == rustix::process::geteuid().as_raw()))
    {
        return Err(format!("native file custody prerequisite unavailable at {} (observed UID {}): the native profile requires initial root/current-UID ownership; an unmapped initial-host UID0 in a nested user namespace is not a qualified substitute",path.display(),m.uid()).into());
    }
    let digest = Digest::from_reader(opened)?;
    Ok(HostFile {
        path: path.into(),
        binding: ArtifactBinding {
            id: id.into(),
            format: "native-file/1".into(),
            digest,
            bytes: m.len(),
        },
    })
}
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn limits() -> ExecutionLimits {
    ExecutionLimits {
        wall_ms: 15_000,
        cpu_ms: 10_000,
        memory_bytes: 64 * 1024 * 1024,
        processes: 16,
        scratch_bytes: 8 * 1024 * 1024,
        output_bytes: 8 * 1024 * 1024,
        log_bytes: 64 * 1024,
        cancel_grace_ms: 1000,
    }
}
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn variables() -> Vec<EnvironmentVariable> {
    [("LC_ALL", "C"), ("TZ", "UTC"), ("TMPDIR", "/scratch")]
        .into_iter()
        .map(|(name, value)| EnvironmentVariable {
            name: name.into(),
            value: TypedValue::String(value.into()),
        })
        .collect()
}
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn output(command: &mut Command, timeout: Duration) -> Result<(i32, Vec<u8>, Vec<u8>)> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn()?;
    let stdout = child.stdout.take().ok_or("stdout unavailable")?;
    let stderr = child.stderr.take().ok_or("stderr unavailable")?;
    let a = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        stdout.take(65537).read_to_end(&mut bytes).map(|_| bytes)
    });
    let b = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        stderr.take(65537).read_to_end(&mut bytes).map(|_| bytes)
    });
    let start = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if start.elapsed() >= timeout {
            let _ = child.kill();
            let _ = child.wait();
            return Err("native prerequisite command deadline exceeded; preserve original container identity".into());
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let stdout = a.join().map_err(|_| "stdout reader failed")??;
    let stderr = b.join().map_err(|_| "stderr reader failed")??;
    require(
        stdout.len() <= 65536 && stderr.len() <= 65536,
        "qualification command output exceeded bound",
    )?;
    Ok((status.code().unwrap_or(-1), stdout, stderr))
}
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
struct Bootstrap {
    config: Config,
    runtime: HostFile,
    tool: HostFile,
    mapping_helpers: MappingHelpers,
    dependencies: Vec<HostFile>,
    arguments: BTreeMap<String, String>,
    environment: BTreeMap<String, String>,
    next: usize,
    commands: Vec<Value>,
    closure: BTreeSet<PathBuf>,
}
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
impl Bootstrap {
    fn command(&self, args: &[&str]) -> Result<Command> {
        let mut command = Command::new(&self.runtime.path);
        command
            .current_dir(&self.config.root)
            .env_clear()
            .envs(&self.environment);
        self.mapping_helpers.apply(&mut command)?;
        for (k, v) in &self.arguments {
            command.args([k, v]);
        }
        command.args(args);
        Ok(command)
    }
    fn traced(&mut self, command: &Command) -> Result<(i32, Vec<u8>, Vec<u8>)> {
        let index = self.commands.len();
        let trace = self.config.root.join(format!("trace-{index}.log"));
        let mut observed = Command::new(&self.config.strace);
        observed
            .env_clear()
            .envs(&self.environment)
            .current_dir(command.get_current_dir().unwrap_or(&self.config.root));
        self.mapping_helpers.apply(&mut observed)?;
        observed
            .args([
                "-D",
                "-f",
                "-qq",
                "-yy",
                "-s",
                "4096",
                "-e",
                "trace=%file,%process",
                "-o",
            ])
            .arg(&trace)
            .arg("--")
            .arg(command.get_program())
            .args(command.get_args());
        let result = output(&mut observed, Duration::from_secs(40))?;
        require(
            fs::metadata(&trace)?.len() <= 16 * 1024 * 1024,
            "runtime dependency trace exceeded bound",
        )?;
        let text = fs::read_to_string(&trace)?;
        // Successful opened descriptors carry resolved paths with -yy. Failed
        // lookups and directory metadata do not become installed-file claims.
        self.scan_trace(&text)?;
        self.commands.push(json!({"program":command.get_program().to_string_lossy(),"arguments":command.get_args().map(|v|v.to_string_lossy().into_owned()).collect::<Vec<_>>(),"exit":result.0,"stdout_sha256":Digest::from_bytes(&result.1),"stderr_sha256":Digest::from_bytes(&result.2),"trace":bind(&format!("trace-{index}"),"strace-file-process/1",text.as_bytes())}));
        save(
            &self.config.root.join(format!("command-{index}.stdout")),
            &result.1,
        )?;
        save(
            &self.config.root.join(format!("command-{index}.stderr")),
            &result.2,
        )?;
        Ok(result)
    }
    fn scan_trace(&mut self, text: &str) -> Result<()> {
        for line in text.lines() {
            if line.contains(" = -1 ") {
                continue;
            }
            require(
                !line.contains("/* ptrace"),
                "runtime tracing lost a protected process",
            )?;
            for fragment in line.split('<').skip(1) {
                if let Some((path, _)) = fragment.split_once('>') {
                    if path.starts_with('/') {
                        self.record_path(Path::new(path))?;
                    }
                }
            }
            if let Some((_, rest)) = line.split_once("execve(\"") {
                if let Some((path, _)) = rest.split_once('"') {
                    self.record_path(Path::new(path))?;
                }
            }
        }
        Ok(())
    }
    fn finish_traces(&mut self) -> Result<()> {
        // All probe containers and their descendants have been inspected stopped
        // and removed. Detached tracers can finish without blocking create/start.
        for index in 0..self.commands.len() {
            let path = self.config.root.join(format!("trace-{index}.log"));
            let mut previous = fs::metadata(&path)?.len();
            let start = Instant::now();
            loop {
                std::thread::sleep(Duration::from_millis(100));
                let current = fs::metadata(&path)?.len();
                if current == previous {
                    break;
                }
                previous = current;
                require(
                    start.elapsed() < Duration::from_secs(2),
                    "runtime trace did not settle after original descendants stopped",
                )?;
            }
            require(
                previous <= 16 * 1024 * 1024,
                "runtime dependency trace exceeded bound",
            )?;
            let text = fs::read_to_string(&path)?;
            self.scan_trace(&text)?;
            self.commands[index]["trace"] = serde_json::to_value(bind(
                &format!("trace-{index}"),
                "strace-file-process/1",
                text.as_bytes(),
            ))?;
        }
        Ok(())
    }
    fn record_path(&mut self, path: &Path) -> Result<()> {
        if (path.starts_with(&self.config.root)
            && !path.starts_with(&self.mapping_helpers.directory))
            || path.starts_with(&self.config.storage_root)
            || ["/proc", "/sys", "/dev"]
                .iter()
                .any(|p| path.starts_with(p))
        {
            return Ok(());
        }
        let Ok(meta) = fs::metadata(path) else {
            return Ok(());
        };
        if !meta.is_file() {
            return Ok(());
        }
        let resolved = fs::canonicalize(path)?;
        require(
            self.dependencies
                .iter()
                .chain([&self.runtime, &self.tool])
                .any(|f| fs::canonicalize(&f.path).ok().as_ref() == Some(&resolved)),
            &format!(
                "unbound observed runtime/helper/config file: {}",
                path.display()
            ),
        )?;
        self.closure.insert(resolved);
        Ok(())
    }
    fn allocation(&mut self) -> Result<WorkspaceRoots> {
        let path = self
            .config
            .root
            .join("allocations")
            .join(self.next.to_string());
        self.next += 1;
        let roots = WorkspaceRoots {
            work: path.join("work"),
            output: path.join("output"),
            scratch: path.join("scratch"),
        };
        private_dir(&roots.work)?;
        private_dir(&roots.output)?;
        private_dir(&roots.scratch)?;
        Ok(roots)
    }
    fn probe(&mut self, mode: &str) -> Result<Value> {
        let roots = self.allocation()?;
        let owned = OwnedRoots::claim(
            roots.work.clone(),
            roots.output.clone(),
            roots.scratch.clone(),
            limits().output_bytes,
            limits().scratch_bytes,
        )?;
        new_dir(&roots.work.join("inputs"))?;
        fs::copy(&self.tool.path, roots.work.join("tool"))?;
        fs::set_permissions(roots.work.join("tool"), fs::Permissions::from_mode(0o500))?;
        let name = format!("critx-native-probe-{}-{}", std::process::id(), self.next);
        let variables = variables();
        let invocation = OciInvocation {
            runtime: &self.runtime,
            mapping_helpers: &self.mapping_helpers,
            runtime_arguments: &self.arguments,
            runtime_environment: &self.environment,
            image: &self.config.image,
            variables: &variables,
        };
        let create = invocation.create_command(
            &limits(),
            &owned,
            &name,
            &[OsString::from(mode)],
            limits().wall_ms,
        )?;
        let created = self.traced(&create)?;
        require(
            created.0 == 0,
            &format!(
                "OCI create failed ({mode}); inspect retained command stderr; rootless keep-id/cgroup delegation/runtime prerequisites unavailable"
            ),
        )?;
        let cid = std::str::from_utf8(&created.1)?.trim().to_owned();
        require(
            cid.len() == 64 && cid.bytes().all(|b| b.is_ascii_hexdigit()),
            "runtime did not return exact original container id",
        )?;
        save(&roots.work.join("container-id"), cid.as_bytes())?;
        let started = self.traced(&self.command(&["start", "--attach", &cid])?)?;
        let inspected = self.traced(&self.command(&["inspect", &cid])?)?;
        require(inspected.0 == 0, "original runtime inspection unavailable")?;
        let inspection: Value = serde_json::from_slice(&inspected.1)?;
        let object = inspection
            .as_array()
            .and_then(|a| a.first())
            .ok_or("invalid runtime inspect shape")?;
        let state = &object["State"];
        require(
            state["Running"] == false && state["Pid"] == 0,
            "original container population not observed stopped",
        )?;
        let host = &object["HostConfig"];
        require(
            host["ReadonlyRootfs"] == true
                && host["NetworkMode"] == "none"
                && host["Init"] == false,
            "OCI runtime effective readonly/network/init configuration mismatch",
        )?;
        require(
            host["Devices"].as_array().is_some_and(Vec::is_empty)
                && host["SecurityOpt"].as_array().is_some_and(|v| {
                    v.iter().any(|s| {
                        s.as_str()
                            .is_some_and(|v| v.starts_with("no-new-privileges"))
                    })
                }),
            "OCI device/security configuration unavailable",
        )?;
        let mount_inventory = object["Mounts"]
            .as_array()
            .ok_or("effective OCI mount inventory unavailable")?;
        require(
            mount_inventory.len() == 4
                && mount_inventory.iter().all(|m| {
                    matches!(
                        m["Destination"].as_str(),
                        Some("/input" | "/critx/tool" | "/output" | "/scratch")
                    )
                }),
            "unexpected host volume/socket mount",
        )?;
        let spec_path = PathBuf::from(
            object["OCIConfigPath"]
                .as_str()
                .ok_or("runtime does not expose original OCI spec path")?,
        );
        require(
            spec_path.starts_with(&self.config.storage_root)
                || spec_path.starts_with(&self.config.root),
            "original OCI spec outside private roots",
        )?;
        let spec: Value = serde_json::from_slice(&fs::read(&spec_path)?)?;
        require(
            spec.get("hooks").is_none_or(|h| {
                h.as_object()
                    .is_some_and(|o| o.values().all(|v| v.as_array().is_some_and(Vec::is_empty)))
            }),
            "host OCI lifecycle hooks are enabled",
        )?;
        let probe = if mode == "probe" {
            require(started.0 == 0, "control probe did not complete")?;
            serde_json::from_slice(&fs::read(roots.output.join("probe.json"))?)?
        } else {
            Value::Null
        };
        let removed = self.traced(&self.command(&["rm", &cid])?)?;
        require(
            removed.0 == 0,
            "original disposable container cleanup failed",
        )?;
        Ok(
            json!({"mode":mode,"container_id":cid,"client_exit":started.0,"inspect":inspection,"oci_spec":spec,"probe":probe}),
        )
    }
}
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn capture(
    artifacts: &mut Vec<CapturedArtifact>,
    id: &str,
    format: &str,
    bytes: &[u8],
) -> Result<ArtifactBinding> {
    let a = CapturedArtifact::capture(id.into(), format.into(), bytes)?;
    let b = a.binding.clone();
    artifacts.push(a);
    Ok(b)
}
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn installed_file(f: &HostFile) -> InstalledFile {
    InstalledFile {
        path: f.path.clone(),
        binding: f.binding.clone(),
    }
}
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn installed_helpers(h: &MappingHelpers) -> InstalledMappingHelpers {
    InstalledMappingHelpers {
        directory: h.directory.clone(),
        uidmap: installed_file(&h.uidmap),
        gidmap: installed_file(&h.gidmap),
    }
}
// These are execution/result-binding conformance samples, not semantic oracles.
// Preserve the original Test workload and frozen qualification case IDs.
#[cfg(all(test, target_os = "linux", target_arch = "x86_64"))]
const NATIVE_OPERATIONS: [(&str, Operation, &str); 4] = [
    (
        "analyze",
        Operation::Analyze,
        "check:native-analyze-fixture-conformance",
    ),
    (
        "validate",
        Operation::Validate,
        "check:native-validate-fixture-conformance",
    ),
    (
        "verify",
        Operation::Verify,
        "check:native-verify-fixture-conformance",
    ),
    ("test", Operation::Test, "check:native-a"),
];
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn conformance_parameters() -> ParameterSchema {
    ParameterSchema {
        rules: vec![ParameterRule {
            name: "definition".into(),
            kind: ParameterType::String,
            required: true,
            maximum_bytes: 4096,
            minimum: None,
            maximum: None,
            permitted_values: vec![],
        }],
    }
}
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn installation(
    b: &Bootstrap,
    evidence: &[u8],
    version: &str,
    observed: u64,
) -> Result<(Installation, LocalRegistration)> {
    let mut artifacts = Vec::new();
    let implementation = capture(
        &mut artifacts,
        "native-tool",
        "native-file/1",
        &fs::read(&b.tool.path)?,
    )?;
    require(
        implementation == b.tool.binding,
        "tool changed during qualification",
    )?;
    let qualification = capture(
        &mut artifacts,
        "native-runtime-qualification",
        "critx-native-oci-qualification/2",
        evidence,
    )?;
    capture(
        &mut artifacts,
        "native-dependency-inventory",
        "cargo-lock/1",
        include_bytes!("../../../Cargo.lock"),
    )?;
    capture(
        &mut artifacts,
        "native-notice",
        "notice/1",
        include_bytes!("../NOTICE.md"),
    )?;
    let config = capture(
        &mut artifacts,
        "configuration",
        "native-fixture-config/1",
        b"{\"population\":[\"case\"],\"fixture\":\"delay-and-failure\"}",
    )?;
    let parameter_schema = ParameterSchema {
        rules: [
            ("definition", ParameterType::String),
            ("delay", ParameterType::Integer),
            ("outcome", ParameterType::String),
        ]
        .into_iter()
        .map(|(name, kind)| ParameterRule {
            name: name.into(),
            kind,
            required: true,
            maximum_bytes: 4096,
            minimum: if name == "delay" {
                Some("0".into())
            } else {
                None
            },
            maximum: if name == "delay" {
                Some("60000".into())
            } else {
                None
            },
            permitted_values: vec![],
        })
        .collect(),
    };
    let environment=ToolEnvironment{id:"native-environment".into(),requested:vec![],observed:vec![ComponentIdentity{id:"native-tool".into(),version:Some("source-native-oci-tool/1".into()),artifact:Some(implementation.clone()),unavailable_reason:None}],os:"linux".into(),architecture:"x86_64".into(),kernel:Some(fs::read_to_string("/proc/sys/kernel/osrelease")?.trim().into()),runtime:Some(b.runtime.binding.clone()),locale:"C".into(),timezone:"UTC".into(),clock:"native-system-and-monotonic".into(),seed:None,variables:variables(),inputs:vec![],configurations:vec![config.clone()],mounts:vec!["input-and-tool-readonly;output-and-scratch-dedicated-tmpfs".into()],network:vec![],devices:vec![],secret_bindings:vec![],isolation_profile:SANDBOX_PROFILE.into(),unknowns:vec![],limitations:vec!["Cooperating local account; kernel/runtime trust; finite disposable qualification, no physical/external effects or exactly-once claim".into()]};
    let parameters = capture(
        &mut artifacts,
        "native-parameters",
        "native.parameters/1",
        &canonical_json_bytes(&parameter_schema)?,
    )?;
    let conformance_parameters = capture(
        &mut artifacts,
        "native-fixture-conformance-parameters",
        "native.parameters/1",
        &canonical_json_bytes(&conformance_parameters())?,
    )?;
    let env = capture(
        &mut artifacts,
        "native-environment",
        "native.environment/1",
        &canonical_json_bytes(&environment)?,
    )?;
    let schema = capture(
        &mut artifacts,
        "native-result-schema",
        "application/schema+json",
        br#"{"type":"object","required":["check","members","complete","outputs"]}"#,
    )?;
    let expires = observed + 3_600_000;
    let controls = vec![
        ControlAction::Pause,
        ControlAction::Resume,
        ControlAction::Cancel,
    ];
    let mut local = LocalRegistration {
        reader: Arc::new(FixtureReader::new()),
        registration: "native:disposable-oci-fixture".into(),
        capability: qualification.clone(),
        manifest: qualification.clone(),
        tool: b.tool.clone(),
        runtime: b.runtime.clone(),
        mapping_helpers: b.mapping_helpers.clone(),
        runtime_dependencies: b.dependencies.clone(),
        runtime_version_stdout: version.as_bytes().into(),
        runtime_arguments: b.arguments.clone(),
        runtime_environment: b.environment.clone(),
        image: b.config.image.clone(),
        arguments: vec![
            Argument::Literal("check".into()),
            Argument::Parameter("definition".into()),
            Argument::Parameter("delay".into()),
            Argument::Parameter("outcome".into()),
        ],
        outputs: vec![],
        result_file: "result.json".into(),
        result_id: "native-result".into(),
        observed_environment: environment.clone(),
        qualification: RuntimeQualification {
            evidence: qualification.clone(),
            runtime: b.runtime.binding.clone(),
            capability: qualification.clone(),
            image: b.config.image.clone(),
            profile: SANDBOX_PROFILE.into(),
            class: ExecutorClass::LocalSandbox,
            observed_at_ms: observed,
            expires_at_ms: expires,
            limits: limits(),
            cgroup_v2_cpu_memory_pids: true,
            read_only_mounts_and_root: true,
            no_network_devices_or_sockets: true,
            timeout_and_descendant_stop: true,
            fixed_runtime_dependency_closure: true,
        },
    };
    local.manifest = capture(
        &mut artifacts,
        "native-invocation",
        "critx-local-registration/2",
        &local.manifest_bytes()?,
    )?;
    let mut definitions = Vec::new();
    let mut capabilities = Vec::new();
    let mut qualifications = Vec::new();
    let mut enrollments = Vec::new();
    let mut primary = None;
    for (kind, effect, strategy, deliveries, names, large, operation) in [
        (
            "main",
            EffectClass::Pure,
            RetryStrategy::PureRecompute,
            2,
            &["a", "b", "c", "d"][..],
            false,
            Operation::Test,
        ),
        (
            "owned",
            EffectClass::OwnedWorkspace,
            RetryStrategy::Never,
            1,
            &["owned"][..],
            false,
            Operation::Test,
        ),
        (
            "large",
            EffectClass::Pure,
            RetryStrategy::PureRecompute,
            2,
            &["large"][..],
            true,
            Operation::Test,
        ),
        (
            "analyze-fixture-conformance",
            EffectClass::Pure,
            RetryStrategy::Never,
            1,
            &["analyze-fixture-conformance"][..],
            false,
            Operation::Analyze,
        ),
        (
            "validate-fixture-conformance",
            EffectClass::Pure,
            RetryStrategy::Never,
            1,
            &["validate-fixture-conformance"][..],
            false,
            Operation::Validate,
        ),
        (
            "verify-fixture-conformance",
            EffectClass::Pure,
            RetryStrategy::Never,
            1,
            &["verify-fixture-conformance"][..],
            false,
            Operation::Verify,
        ),
    ] {
        let mut native = local.clone();
        let conformance = operation != Operation::Test;
        let parameters = if conformance {
            &conformance_parameters
        } else {
            &parameters
        };
        if conformance {
            // Only the exact definition binding is supplied by the plan. The
            // installed tool can do no more than its fixed zero-delay/pass
            // fixture workload; it cannot select another mode or a host command.
            native.arguments = vec![
                Argument::Literal("check".into()),
                Argument::Parameter("definition".into()),
                Argument::Literal("0".into()),
                Argument::Literal("pass".into()),
            ];
        }
        if kind != "main" {
            native.registration = format!("native:disposable-oci-{kind}");
            if large {
                native.outputs.push(OutputFile {
                    name: "payload.bin".into(),
                    id: "native-payload".into(),
                    format: "native-output/1".into(),
                    maximum_bytes: 2 * 1024 * 1024,
                });
            }
            native.manifest = capture(
                &mut artifacts,
                &format!("native-{kind}-invocation"),
                "critx-local-registration/2",
                &native.manifest_bytes()?,
            )?;
        }
        let retry = RetryPolicy {
            maximum_deliveries: deliveries,
            strategy,
            reconciliation_capability: None,
        };
        let capability_id = format!("native-{kind}-capability");
        let descriptor = CapabilityDescriptor {
            format: CapabilityDescriptor::FORMAT.into(),
            id: capability_id.clone(),
            revision: 1,
            registration: native.registration.clone(),
            implementation: implementation.clone(),
            operations: vec![operation],
            classes: vec![ActivityClass::Tests],
            parameter_schema: parameters.clone(),
            environment: env.clone(),
            result_schema: schema.clone(),
            resources: vec![native.manifest.clone()],
            profiles: vec![SANDBOX_PROFILE.into()],
            effect,
            limits: limits(),
            retry: retry.clone(),
            maximum_parallel: PARALLEL,
            controls: controls.clone(),
        };
        let capability = capture(
            &mut artifacts,
            &capability_id,
            CapabilityDescriptor::FORMAT,
            &canonical_json_bytes(&descriptor)?,
        )?;
        native.capability = capability.clone();
        native.qualification.capability = capability.clone();
        for name in names {
            let id = format!("catalog/native-{name}.toml");
            let body = format!("name = \"{name}\"\ncapability = \"{}\"\n", capability.id);
            definitions.push(capture(
                &mut artifacts,
                &id,
                "application/toml",
                body.as_bytes(),
            )?);
        }
        let q = &native.qualification;
        enrollments.push(LocalInstallation {
            registration: native.registration.clone(),
            capability: capability.clone(),
            manifest: native.manifest.clone(),
            tool: installed_file(&native.tool),
            runtime: installed_file(&native.runtime),
            mapping_helpers: installed_helpers(&native.mapping_helpers),
            runtime_dependencies: native
                .runtime_dependencies
                .iter()
                .map(installed_file)
                .collect(),
            runtime_version_stdout: version.into(),
            runtime_arguments: native.runtime_arguments.clone(),
            runtime_environment: native.runtime_environment.clone(),
            image: native.image.clone(),
            arguments: native
                .arguments
                .iter()
                .map(|a| match a {
                    Argument::Literal(v) => InstalledArgument::Literal(v.clone()),
                    Argument::Parameter(v) => InstalledArgument::Parameter(v.clone()),
                    Argument::Artifact(v) => InstalledArgument::Artifact(v.clone()),
                })
                .collect(),
            outputs: native
                .outputs
                .iter()
                .map(|o| InstalledOutput {
                    name: o.name.clone(),
                    id: o.id.clone(),
                    format: o.format.clone(),
                    maximum_bytes: o.maximum_bytes,
                })
                .collect(),
            result_file: native.result_file.clone(),
            result_id: native.result_id.clone(),
            observed_environment: environment.clone(),
            qualification: RuntimeQualificationRecord {
                evidence: q.evidence.clone(),
                runtime: q.runtime.clone(),
                capability: capability.clone(),
                image: q.image.clone(),
                profile: q.profile.clone(),
                class: q.class,
                observed_at_ms: q.observed_at_ms,
                expires_at_ms: q.expires_at_ms,
                limits: q.limits.clone(),
                cgroup_v2_cpu_memory_pids: q.cgroup_v2_cpu_memory_pids,
                read_only_mounts_and_root: q.read_only_mounts_and_root,
                no_network_devices_or_sockets: q.no_network_devices_or_sockets,
                timeout_and_descendant_stop: q.timeout_and_descendant_stop,
                fixed_runtime_dependency_closure: q.fixed_runtime_dependency_closure,
            },
        });
        qualifications.push(QualificationRecord {
            capability: capability.clone(),
            implementation: implementation.clone(),
            environment: env.clone(),
            profile: SANDBOX_PROFILE.into(),
            runtime: "native-disposable-oci".into(),
            target: "x86_64-unknown-linux-gnu".into(),
            class: ExecutorClass::LocalSandbox,
            evidence: qualification.clone(),
            observed_at_ms: observed,
            expires_at_ms: expires,
            limits: limits(),
            controls: controls.clone(),
            maximum_parallel: PARALLEL,
        });
        capabilities.push(capability);
        if kind == "main" {
            primary = Some(native);
        }
    }
    let policy = PolicyDefinition {
        format: PolicyDefinition::FORMAT.into(),
        id: "native-policy".into(),
        revision: 1,
        mission: "disposable-native-qualification".into(),
        issuer: format!("local-uid-{}", rustix::process::geteuid().as_raw()),
        scope_requirements: Digest::from_bytes(b"disposable-native-qualification-scopes/1"),
        permitted_descriptors: capabilities.iter().map(|c| c.digest.clone()).collect(),
        profiles: BTreeMap::from([(
            SANDBOX_PROFILE.into(),
            ProfilePolicy {
                class: ExecutorClass::LocalSandbox,
                runtime: "native-disposable-oci".into(),
                target: "x86_64-unknown-linux-gnu".into(),
                limits: limits(),
                permitted_effects: vec![EffectClass::Pure, EffectClass::OwnedWorkspace],
                maximum_parallel: PARALLEL,
                required_controls: controls.clone(),
            },
        )]),
        required_gates: vec![],
        required_native: vec![],
        limits: limits(),
        maximum_parallel: PARALLEL,
    };
    let policy = capture(
        &mut artifacts,
        "native-policy",
        PolicyDefinition::FORMAT,
        &canonical_json_bytes(&policy)?,
    )?;
    let manifest = RegistryManifest {
        format: "critx-check-registry/1".into(),
        id: "native-registry".into(),
        revision: 1,
        capabilities,
    };
    let registry = capture(
        &mut artifacts,
        "native-registry",
        "critx-check-registry/1",
        &canonical_json_bytes(&manifest)?,
    )?;
    Ok((
        Installation {
            format: "critx-workflow-installation/2".into(),
            mission: "disposable-native-qualification".into(),
            executor: "native-disposable-oci".into(),
            profile: SANDBOX_PROFILE.into(),
            ledger: "disposable-native-ledger".into(),
            provider: ProviderIdentity {
                implementation: "files".into(),
                version: "0.2.0".into(),
                namespace: "disposable-native-qualification".into(),
                binding: Digest::from_bytes(b.config.root.as_os_str().as_encoded_bytes()),
            },
            policy,
            registry,
            artifacts,
            definitions,
            qualifications,
            local: enrollments,
            remote: None,
            plan_ttl_ms: 600_000,
        },
        primary.ok_or("primary native installation absent")?,
    ))
}
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[path = "native_engine/cases.rs"]
mod cases;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn run() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    let path = args
        .next()
        .ok_or("usage: native_engine /absolute/private/config.json")?;
    if path.as_os_str() == std::ffi::OsStr::new("--qualification-worker") {
        let ticket = args
            .next()
            .ok_or("source qualification worker requires its private ticket")?;
        require(args.next().is_none(), "unexpected worker argument")?;
        return cases::worker(Path::new(&ticket));
    }
    require(
        args.next().is_none(),
        "unexpected native qualification argument",
    )?;
    let value = critx_wire::parse_bounded_json(
        &fs::read(path)?,
        critx_wire::JsonLimits {
            max_bytes: 1024 * 1024,
            max_depth: 16,
            max_nodes: 10000,
            max_string_bytes: 4096,
            max_container_entries: 1024,
        },
    )?;
    let config: Config = serde_json::from_value(value)?;
    require(
        rustix::process::geteuid().as_raw() != 0,
        "rootless non-root account required",
    )?;
    private_dir(&config.root)?;
    private_dir(&config.storage_root)?;
    require(
        config.image.parse::<Digest>().is_ok(),
        "pre-existing immutable local sha256 image id required",
    )?;
    let runtime = file(&config.podman, "native-runtime")?;
    let tool = file(&config.tool, "native-tool")?;
    let mapping_helpers = MappingHelpers::create(
        config.root.join("mapping-helpers"),
        file(&config.uidmap, "native-uidmap")?,
        file(&config.gidmap, "native-gidmap")?,
    )?;
    let mut magic = [0u8; 4];
    fs::File::open(&tool.path)?.read_exact(&mut magic)?;
    require(&magic == b"\x7fELF", "native ELF fixture required")?;
    let mut dependencies = Vec::new();
    for (index, path) in config
        .dependencies
        .iter()
        .chain([&config.oci, &config.conmon, &config.strace])
        .enumerate()
    {
        dependencies.push(file(path, &format!("native-dependency-{index}"))?);
    }
    dependencies.extend([
        mapping_helpers.uidmap.clone(),
        mapping_helpers.gidmap.clone(),
    ]);
    for name in ["containers.conf", "storage.conf", "registries.conf"] {
        dependencies.push(file(&config.root.join(name), name)?);
    }
    let arguments = BTreeMap::from([
        (
            "--root".into(),
            config.storage_root.to_string_lossy().into_owned(),
        ),
        (
            "--runroot".into(),
            config.root.join("runroot").to_string_lossy().into_owned(),
        ),
        (
            "--runtime".into(),
            config.oci.to_string_lossy().into_owned(),
        ),
        ("--storage-driver".into(), "vfs".into()),
        ("--cgroup-manager".into(), "cgroupfs".into()),
        (
            "--tmpdir".into(),
            config.root.join("tmp").to_string_lossy().into_owned(),
        ),
    ]);
    let environment = BTreeMap::from([
        (
            "HOME".into(),
            config.root.join("home").to_string_lossy().into_owned(),
        ),
        (
            "XDG_CONFIG_HOME".into(),
            config.root.join("config").to_string_lossy().into_owned(),
        ),
        (
            "XDG_RUNTIME_DIR".into(),
            config.root.join("xdg").to_string_lossy().into_owned(),
        ),
        (
            "CONTAINERS_CONF".into(),
            config
                .root
                .join("containers.conf")
                .to_string_lossy()
                .into_owned(),
        ),
        (
            "CONTAINERS_STORAGE_CONF".into(),
            config
                .root
                .join("storage.conf")
                .to_string_lossy()
                .into_owned(),
        ),
        (
            "CONTAINERS_REGISTRIES_CONF".into(),
            config
                .root
                .join("registries.conf")
                .to_string_lossy()
                .into_owned(),
        ),
    ]);
    let mut b = Bootstrap {
        config,
        runtime,
        tool,
        mapping_helpers,
        dependencies,
        arguments,
        environment,
        next: 0,
        commands: vec![],
        closure: BTreeSet::new(),
    };
    let version = b.traced(&b.command(&["--version"])?)?;
    require(
        version.0 == 0,
        "explicit installed runtime --version unavailable",
    )?;
    let version = String::from_utf8(version.1)?;
    let existing =
        b.traced(&b.command(&["ps", "--all", "--no-trunc", "--format", "{{.ID}}"])?)?;
    require(
        existing.0 == 0 && existing.1.iter().all(u8::is_ascii_whitespace),
        "explicit disposable OCI store must contain no existing containers; no active-session cleanup is authorized",
    )?;
    let image = b.traced(&b.command(&["image", "inspect", &b.config.image.clone()])?)?;
    require(
        image.0 == 0,
        "immutable image missing in explicit private vfs storage; no pull/import fallback",
    )?;
    let image: Value = serde_json::from_slice(&image.1)?;
    let observed = unix_time_ms()?;
    let controls = b.probe("probe")?;
    let p = &controls["probe"];
    let l = limits();
    require(
        p["cpu_max"] == format!("{} 100000", cpu_quota(&l)?)
            && p["cpu_burst"] == "0"
            && p["memory_max"] == l.memory_bytes.to_string()
            && p["swap_max"] == "0"
            && p["pids_max"] == l.processes.to_string(),
        "actual cgroup-v2 cpu/memory/swap/pids limits missing or mismatched; rootless delegation prerequisite unavailable",
    )?;
    let throttled = |key: &str| -> u64 {
        p[key]
            .as_str()
            .unwrap_or("")
            .lines()
            .find_map(|line| {
                line.strip_prefix("nr_throttled ")
                    .and_then(|v| v.parse().ok())
            })
            .unwrap_or(0)
    };
    require(
        throttled("cpu_after") > throttled("cpu_before") && p["process_limit_observed"] == true,
        "active CPU throttling or pids exhaustion not observed",
    )?;
    require(
        p["root_readonly"] == true && p["input_readonly"] == true && p["tool_readonly"] == true,
        "read-only mounts/root not enforced",
    )?;
    require(
        p["environment"] == json!({"LC_ALL":"C","TZ":"UTC","TMPDIR":"/scratch"}),
        "container environment not actually cleared to exact enrolled nonsecret scalars",
    )?;
    require(
        p["output_enospc_bytes"] == l.output_bytes && p["scratch_enospc_bytes"] == l.scratch_bytes,
        "whole-filesystem output/scratch ENOSPC not observed at exact bounds",
    )?;
    require(
        p["network_routes"]
            .as_str()
            .is_some_and(|v| v.lines().count() == 1)
            && p["sockets"] == json!([]),
        "network route or host socket exclusion unavailable",
    )?;
    require(
        p["devices"].as_array().is_some_and(|a| {
            a.iter().all(|v| {
                matches!(
                    v.as_str(),
                    Some("null" | "zero" | "full" | "random" | "urandom" | "tty")
                )
            })
        }),
        "unexpected physical device",
    )?;
    let memory = b.probe("memory")?;
    require(
        memory["inspect"][0]["State"]["OOMKilled"] == true,
        "active memory OOM enforcement not observed",
    )?;
    let descendants = b.probe("descendants")?;
    require(
        descendants["inspect"][0]["State"]["ExitCode"] == 137,
        "runtime timeout did not terminate original descendants with encoded 137",
    )?;
    b.finish_traces()?;
    for f in b.dependencies.iter().chain([&b.runtime, &b.tool]) {
        require(
            file(&f.path, &f.binding.id)?.binding == f.binding,
            "runtime/config/tool closure changed during probes",
        )?;
    }
    b.mapping_helpers.validate()?;
    let qualifier = file(&std::env::current_exe()?, "native-qualifier")?;
    let evidence = canonical_json_bytes(&json!({
        "format":"critx-native-oci-qualification/2","observed_at_ms":observed,"limits":l,
        "image":image,"runtime":b.runtime.binding,"tool":b.tool.binding,
        "qualifier":{"path":qualifier.path,"binding":qualifier.binding,
            "source_sha256":Digest::from_bytes(include_bytes!("native_engine.rs")),
            "cases_source_sha256":Digest::from_bytes(include_bytes!("native_engine/cases.rs")),
            "faults_source_sha256":Digest::from_bytes(include_bytes!("native_engine/faults.rs")),
            "dependency_inventory_sha256":Digest::from_bytes(include_bytes!("../../../Cargo.lock"))},
        "runtime_arguments":b.arguments,"runtime_environment":b.environment,
        "mapping_helpers":installed_helpers(&b.mapping_helpers),
        "dependency_closure":b.dependencies.iter().map(|f|json!({"path":f.path,"binding":f.binding})).collect::<Vec<_>>(),
        "observed_opened_closure":b.closure,"commands":b.commands,
        "controls":controls,"memory":memory,"timeout_descendants":descendants,
        "source_case_population":cases::population(),
        "limitations":["finite disposable Linux x86_64 rootless qualification; cooperating local account and trusted kernel",
            "No publication, domain acceptance, physical/external effect authority or exactly-once claim"]
    }))?;
    save(&b.config.root.join("runtime-qualification.json"), &evidence)?;
    let (mut installation, native) = installation(&b, &evidence, &version, observed)?;
    cases::run(&mut b, &installation, &native)?;
    b.finish_traces()?;
    for f in b.dependencies.iter().chain([&b.runtime, &b.tool]) {
        require(
            file(&f.path, &f.binding.id)?.binding == f.binding,
            "runtime/config/tool closure changed during full native population",
        )?;
    }
    b.mapping_helpers.validate()?;
    let full_closure = canonical_json_bytes(
        &json!({"format":"critx-native-engine-runtime-closure/1","observed_at_ms":unix_time_ms()?,"commands":b.commands,"observed_opened_closure":b.closure,"native_run_artifacts":b.config.root.join("engine-evidence"),"scope":"Actual bootstrap and original-runtime disposal traces plus each native run's retained exact-byte custody observations; no imported qualification."}),
    )?;
    save(
        &b.config.root.join("engine-runtime-closure.json"),
        &full_closure,
    )?;
    capture(
        &mut installation.artifacts,
        "native-engine-runtime-closure",
        "critx-native-engine-runtime-closure/1",
        &full_closure,
    )?;
    let case_observations = fs::read(b.config.root.join("cases.json"))?;
    capture(
        &mut installation.artifacts,
        "native-engine-case-observations",
        "critx-native-engine-cases/1",
        &case_observations,
    )?;
    let completed = unix_time_ms()?;
    require(
        completed >= observed && completed - observed <= 5 * 60_000,
        "full native population outlasted five-minute installation freshness; no usable Installation emitted",
    )?;
    save(
        &b.config.installation,
        &canonical_json_bytes(&installation)?,
    )?;
    println!(
        "{}",
        json!({"format":"critx-native-engine-handoff/1","installation":b.config.installation,"dependency_inventory_id":"native-dependency-inventory","notice_ids":["native-notice"],"runtime_qualification":b.config.root.join("runtime-qualification.json"),"cases":b.config.root.join("cases.json"),"expires_at_ms":observed+3_600_000,"profile":SANDBOX_PROFILE})
    );
    Ok(())
}
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn main() {
    if let Err(e) = run() {
        eprintln!("native engine qualification blocked: {e}");
        std::process::exit(1);
    }
}

#[cfg(all(test, target_os = "linux", target_arch = "x86_64"))]
mod tests {
    #![allow(
        clippy::unwrap_used,
        reason = "closed configuration shape regression; no native execution"
    )]
    use super::*;
    #[test]
    fn conformance_parameters_reject_missing_binding_and_extra_controls() {
        let schema = conformance_parameters();
        let parameter = Parameter {
            check: NATIVE_OPERATIONS[0].2.into(),
            name: "definition".into(),
            value: TypedValue::String("exact binding supplied by the plan".into()),
        };
        assert!(
            schema
                .validate_values(NATIVE_OPERATIONS[0].2, &[parameter.clone()])
                .is_ok()
        );
        assert!(schema.validate_values(NATIVE_OPERATIONS[0].2, &[]).is_err());
        for (name, value) in [
            ("delay", TypedValue::Integer("0".into())),
            ("outcome", TypedValue::String("pass".into())),
        ] {
            assert!(
                schema
                    .validate_values(
                        NATIVE_OPERATIONS[0].2,
                        &[
                            parameter.clone(),
                            Parameter {
                                check: NATIVE_OPERATIONS[0].2.into(),
                                name: name.into(),
                                value
                            }
                        ]
                    )
                    .is_err()
            );
        }
    }
    #[test]
    fn config_requires_both_explicit_helper_selectors_without_path_override() {
        let config = json!({"root":"/private/root","installation":"/private/root/installation.json",
            "podman":"/native/podman","oci":"/native/oci","tool":"/native/tool",
            "strace":"/native/strace","dependencies":[],
            "image":"sha256:0000000000000000000000000000000000000000000000000000000000000000",
            "storage_root":"/private/store","conmon":"/native/conmon",
            "uidmap":"/native/newuidmap","gidmap":"/native/newgidmap"});
        assert!(serde_json::from_value::<Config>(config.clone()).is_ok());
        for key in ["uidmap", "gidmap"] {
            let mut missing = config.clone();
            missing.as_object_mut().unwrap().remove(key);
            assert!(serde_json::from_value::<Config>(missing).is_err());
        }
        let mut ambient = config;
        ambient["PATH"] = json!("/usr/bin");
        assert!(serde_json::from_value::<Config>(ambient).is_err());
    }
}
