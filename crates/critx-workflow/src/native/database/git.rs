// SPDX-License-Identifier: SUL-1.0
//! Read-only Git-index guardrail over an explicitly authorized repository and
//! previously trusted checker/config. No hooks, filters, worktree substitution,
//! branch-config trust, network, staging, commit, formatting or database access.
use super::*;
use regen_build::{AcceptedGeneration, DeclarationStorage, StagingSink};
use regen_core::{ArtifactReader, BindingStorage, OutputSink, ReadError, contracts::ArtifactRef};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GitPolicy {
    pub package_roots: Vec<String>,
    pub codec_policy_sha256: String,
    pub allow_complete_package_deletion: bool,
}
impl std::fmt::Debug for GitPolicy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GitPolicy")
            .field("package_roots", &self.package_roots.len())
            .field(
                "allow_complete_package_deletion",
                &self.allow_complete_package_deletion,
            )
            .finish_non_exhaustive()
    }
}
pub const POLICY_SCHEMA:&[u8]=br#"{"$schema":"https://json-schema.org/draft/2020-12/schema","$id":"critx.db.git-policy/1","type":"object","additionalProperties":false,"required":["package_roots","codec_policy_sha256","allow_complete_package_deletion"],"properties":{"package_roots":{"type":"array","minItems":1,"maxItems":256,"uniqueItems":true,"items":{"type":"string","minLength":1}},"codec_policy_sha256":{"type":"string","pattern":"^[0-9a-f]{64}$"},"allow_complete_package_deletion":{"type":"boolean"}}}"#;
/// Constructor is a native trust action. No field is loaded from the branch to
/// add trust. Expected binary hashes are supplied from prior operator admission.
pub struct TrustedIndex {
    git: PathBuf,
    git_dir: PathBuf,
    work_tree: PathBuf,
    binding: String,
    policy: GitPolicy,
    policy_bytes: Vec<u8>,
    checker: Json,
    runtime: Vec<u8>,
    cancel: Arc<dyn Cancellation + Sync + Send>,
}
impl std::fmt::Debug for TrustedIndex {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TrustedIndex").finish_non_exhaustive()
    }
}
#[derive(Clone)]
struct Entry {
    path: String,
    oid: String,
}
pub struct GitObservation {
    pub record: Json,
    pub native_observation: Json,
    pub codec_observations: Vec<Json>,
}
impl std::fmt::Debug for GitObservation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GitObservation")
            .field("codec_observations", &self.codec_observations.len())
            .finish_non_exhaustive()
    }
}
impl TrustedIndex {
    pub fn enroll(
        git: &Path,
        git_sha256: &str,
        git_dir: &Path,
        work_tree: &Path,
        binding: &str,
        policy: GitPolicy,
        checker_sha256: &str,
        budget: &Budget<'_>,
        cancel: Arc<dyn Cancellation + Sync + Send>,
    ) -> Result<Self> {
        if !git.is_absolute()
            || !git_dir.is_absolute()
            || !work_tree.is_absolute()
            || !regen_core::valid_id(binding)
        {
            return Err(invalid(
                "trust_required",
                "explicit absolute trusted Git/repository bindings required",
            ));
        }
        for p in [git, git_dir, work_tree] {
            if std::fs::symlink_metadata(p)
                .map_err(db_error)?
                .file_type()
                .is_symlink()
            {
                return Err(invalid(
                    "unsafe_target",
                    "Git native handles cannot be symlinks",
                ));
            }
        }
        if digest_file(git, budget)? != git_sha256
            || digest_file(&std::env::current_exe().map_err(db_error)?, budget)? != checker_sha256
        {
            return Err(invalid(
                "trust_required",
                "already-pinned Git/checker binary required",
            ));
        }
        if policy.package_roots.is_empty()
            || policy.package_roots.len() as u64 > budget.limits.tables
            || !regen_core::valid_digest(&policy.codec_policy_sha256)
        {
            return Err(invalid(
                "trust_required",
                "pinned complete package roots and codec policy required",
            ));
        }
        let mut roots = BTreeSet::new();
        for root in &policy.package_roots {
            safe_path(root)?;
            if !roots.insert(root) {
                return Err(invalid("duplicate_identity", "duplicate Git package root"));
            }
        }
        for a in &policy.package_roots {
            for b in &policy.package_roots {
                if a != b && b.starts_with(&format!("{a}/")) {
                    return Err(invalid(
                        "duplicate_identity",
                        "overlapping Git package roots",
                    ));
                }
            }
        }
        let policy_bytes = critx_wire::canonical_json_bytes(&policy).map_err(db_error)?;
        let runtime = Json::object([
            ("git_sha256", Json::string(git_sha256)),
            ("checker_sha256", Json::string(checker_sha256)),
            (
                "specification_sha256",
                Json::string(regen_core::sha256(regen_db::provider::SPECIFICATION_BYTES)),
            ),
        ])
        .canonical(budget.limits.control_bytes)?;
        let checker = Json::object([
            ("adapter_id", Json::string("critx.native.db.git-index")),
            ("version", Json::string("0.2.0")),
            ("package_sha256", Json::string(checker_sha256)),
            (
                "descriptor_sha256",
                Json::string(regen_core::sha256(
                    b"critx.native.db.git-index/1; exact index; no effects",
                )),
            ),
            (
                "runtime_closure",
                Json::object([
                    ("sha256", Json::string(regen_core::sha256(&runtime))),
                    ("bytes", regen_db::codec::number(runtime.len() as u64)?),
                ]),
            ),
        ]);
        Ok(Self {
            git: git.into(),
            git_dir: git_dir.into(),
            work_tree: work_tree.into(),
            binding: binding.into(),
            policy,
            policy_bytes,
            checker,
            runtime,
            cancel,
        })
    }
    pub fn request_bytes(&self) -> &[u8] {
        &self.policy_bytes
    }
    pub fn runtime_binding_bytes(&self) -> &[u8] {
        &self.runtime
    }
    fn command(&self, args: &[&str]) -> Command {
        let mut c = Command::new(&self.git);
        c.env_clear()
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_OPTIONAL_LOCKS", "0")
            .env("GIT_NO_LAZY_FETCH", "1")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_ATTR_NOSYSTEM", "1")
            .env("GIT_CONFIG_COUNT", "0")
            .env("LC_ALL", "C")
            .env("HOME", "/nonexistent");
        c.arg("--no-replace-objects")
            .arg(format!("--git-dir={}", self.git_dir.display()))
            .arg(format!("--work-tree={}", self.work_tree.display()))
            .args([
                "-c",
                "core.hooksPath=/dev/null",
                "-c",
                "core.fsmonitor=false",
                "-c",
                "core.untrackedCache=false",
                "-c",
                "submodule.recurse=false",
            ])
            .args(args)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .stdout(Stdio::piped());
        c
    }
    fn bytes(&self, args: &[&str], maximum: u64, budget: &Budget<'_>) -> Result<Vec<u8>> {
        let mut result = Vec::new();
        self.stream(args, maximum, budget, |bytes| {
            result.try_reserve(bytes.len()).map_err(|_| limit())?;
            result.extend_from_slice(bytes);
            Ok(())
        })?;
        Ok(result)
    }
    fn stream(
        &self,
        args: &[&str],
        maximum: u64,
        budget: &Budget<'_>,
        mut emit: impl FnMut(&[u8]) -> Result<()>,
    ) -> Result<()> {
        budget.check()?;
        let mut child = self.command(args).spawn().map_err(db_error)?;
        let mut stdout = child
            .stdout
            .take()
            .ok_or_else(|| invalid("inconsistent_snapshot", "Git output pipe unavailable"))?;
        let child = Arc::new(Mutex::new(child));
        let done = AtomicBool::new(false);
        let interrupted = AtomicBool::new(false);
        let began = Instant::now();
        let timeout = budget.limits.statement_ms;
        let result = std::thread::scope(|scope| {
            let child = child.clone();
            let done = &done;
            let interrupted = &interrupted;
            let cancel = self.cancel.clone();
            scope.spawn(move || {
                while !done.load(Ordering::Acquire) {
                    if cancel.is_cancelled() || began.elapsed().as_millis() >= u128::from(timeout) {
                        interrupted.store(true, Ordering::Release);
                        if let Ok(mut child) = child.lock() {
                            let _ = child.kill();
                        }
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
            });
            let result = (|| {
                let mut total = 0u64;
                let mut bytes = [0; 8192];
                loop {
                    budget.check()?;
                    let n = stdout.read(&mut bytes).map_err(db_error)?;
                    if n == 0 {
                        break;
                    }
                    total = total.checked_add(n as u64).ok_or_else(limit)?;
                    if total > maximum {
                        return Err(limit());
                    }
                    emit(&bytes[..n])?;
                }
                Ok(())
            })();
            done.store(true, Ordering::Release);
            result
        });
        let mut child = child.lock().map_err(|_| {
            invalid(
                "inconsistent_snapshot",
                "native Git process custody poisoned",
            )
        })?;
        if result.is_err() {
            let _ = child.kill();
        }
        let status = child.wait().map_err(db_error)?;
        if self.cancel.is_cancelled() {
            return Err(regen_core::Error::new(
                regen_core::contracts::Disposition::Cancelled,
                "cancelled",
                "trusted Git read cancelled",
            ));
        }
        if interrupted.load(Ordering::Acquire) {
            return Err(regen_core::Error::new(
                regen_core::contracts::Disposition::Timeout,
                "timeout",
                "trusted Git read deadline",
            ));
        }
        result?;
        if !status.success() {
            return Err(invalid(
                "inconsistent_snapshot",
                "trusted Git exact-object read failed",
            ));
        }
        Ok(())
    }
    pub fn check(
        &self,
        authority: &Authority<'_>,
        storage: &mut CaptureStorage,
        limits: Limits,
    ) -> Result<GitObservation> {
        let budget = Budget::new(limits, self.cancel.as_ref())?;
        let budget = &budget;
        authority.check(&self.binding, Action::Read, &self.policy_bytes, None)?;
        // Split index would introduce an unbound shared-index source. It is not
        // silently normalized or replaced; the caller can deliberately restage.
        if !self
            .bytes(
                &["rev-parse", "--shared-index-path"],
                budget.limits.control_bytes,
                budget,
            )?
            .iter()
            .all(u8::is_ascii_whitespace)
        {
            return Err(invalid(
                "unsafe_target",
                "split Git index requires an explicitly complete index",
            ));
        }
        let before = digest_file(&self.git_dir.join("index"), budget)?;
        let raw = self.bytes(
            &["ls-files", "--stage", "-z"],
            budget.limits.control_bytes,
            budget,
        )?;
        let mut entries = Vec::new();
        for item in raw.split(|b| *b == 0).filter(|b| !b.is_empty()) {
            if entries.len() as u64 >= budget.limits.artifacts {
                return Err(limit());
            }
            let tab = item
                .iter()
                .position(|b| *b == b'\t')
                .ok_or_else(|| invalid("inconsistent_snapshot", "Git index record"))?;
            let header = std::str::from_utf8(&item[..tab]).map_err(db_error)?;
            let parts = header.split(' ').collect::<Vec<_>>();
            if parts.len() != 3 || parts[2] != "0" || !["100644", "100755"].contains(&parts[0]) {
                return Err(invalid(
                    "unsafe_target",
                    "unmerged/symlink/submodule/nonordinary Git index entry",
                ));
            }
            let path = std::str::from_utf8(&item[tab + 1..])
                .map_err(db_error)?
                .to_owned();
            safe_path(&path)?;
            let oid = parts[1];
            if ![40, 64].contains(&oid.len())
                || !oid
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            {
                return Err(invalid("inconsistent_snapshot", "Git object identity"));
            }
            if entries.iter().any(|e: &Entry| e.path == path) {
                return Err(invalid("duplicate_identity", "duplicate staged path"));
            }
            entries.push(Entry {
                path,
                oid: oid.into(),
            });
        }
        let diff = self.bytes(
            &[
                "diff",
                "--cached",
                "--raw",
                "--no-renames",
                "--no-ext-diff",
                "--no-textconv",
                "--abbrev=64",
                "-z",
            ],
            budget.limits.control_bytes,
            budget,
        )?;
        let mut changes = BTreeMap::new();
        let mut fields = diff.split(|b| *b == 0).filter(|b| !b.is_empty());
        while let Some(header) = fields.next() {
            let path = fields
                .next()
                .ok_or_else(|| invalid("inconsistent_snapshot", "Git deletion/addition record"))?;
            let h = std::str::from_utf8(header)
                .map_err(db_error)?
                .split(' ')
                .collect::<Vec<_>>();
            if h.len() != 5 || !h[0].starts_with(':') || !["A", "M", "D"].contains(&h[4]) {
                return Err(invalid("unsafe_target", "unsupported staged Git change"));
            }
            let path = std::str::from_utf8(path).map_err(db_error)?.to_owned();
            safe_path(&path)?;
            if changes
                .insert(path, (h[4].to_owned(), h[2].to_owned()))
                .is_some()
            {
                return Err(invalid("duplicate_identity", "duplicate staged change"));
            }
        }
        let selected = entries
            .iter()
            .filter(|e| {
                self.policy
                    .package_roots
                    .iter()
                    .any(|r| e.path.starts_with(&format!("{r}/")))
            })
            .cloned()
            .collect::<Vec<_>>();
        let deleted = changes
            .iter()
            .filter(|(p, (c, _))| {
                c == "D"
                    && self
                        .policy
                        .package_roots
                        .iter()
                        .any(|r| p.starts_with(&format!("{r}/")))
            })
            .count();
        if selected.len().checked_add(deleted).ok_or_else(limit)? as u64 > budget.limits.artifacts {
            return Err(limit());
        }
        let mut declarations = Vec::new();
        for (i, _) in selected.iter().enumerate() {
            declarations.push(DeclarationStorage::new(
                &format!("git-blob-{i}"),
                "git-blob",
                "application/octet-stream",
                BindingStorage::new(
                    "critx.db.git-blob/1",
                    "1.0.0",
                    regen_core::sha256(b"exact index blob bytes"),
                )?,
                budget.limits.input_resource_bytes,
            )?);
        }
        let mut sink =
            StagingSink::with_store(&declarations, &storage.limits, storage.payloads.clone())?;
        let mut population = Vec::new();
        let mut staged = Vec::new();
        let mut total = 0u64;
        for (i, entry) in selected.iter().enumerate() {
            authority.check(&self.binding, Action::Read, &self.policy_bytes, None)?;
            let d = &declarations[i];
            let handle = d.with_view(|d| sink.begin(d)).map_err(|_| limit())?;
            let mut hash = regen_core::StreamHasher::new();
            let mut length = 0u64;
            self.stream(
                &["cat-file", "blob", &entry.oid],
                budget.limits.input_resource_bytes,
                budget,
                |bytes| {
                    length = length.checked_add(bytes.len() as u64).ok_or_else(limit)?;
                    total = total.checked_add(bytes.len() as u64).ok_or_else(limit)?;
                    if total > budget.limits.input_resource_bytes {
                        return Err(limit());
                    }
                    hash.update(bytes);
                    sink.write(handle, bytes).map_err(|_| limit())
                },
            )?;
            sink.end(handle).map_err(|_| limit())?;
            let digest = hash.finish();
            population.push(Json::object([
                ("path", Json::string(&entry.path)),
                ("git_oid", Json::string(&entry.oid)),
                ("sha256", Json::string(&digest)),
                ("bytes", regen_db::codec::number(length)?),
            ]));
            if let Some((change, _)) = changes.get(&entry.path) {
                staged.push(blob_record(
                    &entry.path,
                    &entry.oid,
                    &digest,
                    length,
                    if change == "A" { "add" } else { "modify" },
                )?);
            }
        }
        for (path, (change, old_oid)) in &changes {
            if change == "D"
                && self
                    .policy
                    .package_roots
                    .iter()
                    .any(|r| path.starts_with(&format!("{r}/")))
            {
                let mut hash = regen_core::StreamHasher::new();
                let mut length = 0u64;
                self.stream(
                    &["cat-file", "blob", old_oid],
                    budget.limits.input_resource_bytes,
                    budget,
                    |b| {
                        length = length.checked_add(b.len() as u64).ok_or_else(limit)?;
                        total = total.checked_add(b.len() as u64).ok_or_else(limit)?;
                        if total > budget.limits.input_resource_bytes {
                            return Err(limit());
                        }
                        hash.update(b);
                        Ok(())
                    },
                )?;
                staged.push(blob_record(
                    path,
                    old_oid,
                    &hash.finish(),
                    length,
                    "delete",
                )?);
            }
        }
        let generation = sink.finish("git-index-capture")?;
        let mut codec_observations = Vec::new();
        for root in &self.policy.package_roots {
            let closure = selected
                .iter()
                .enumerate()
                .filter(|(_, e)| e.path.starts_with(&format!("{root}/")))
                .collect::<Vec<_>>();
            if closure.is_empty() {
                if self.policy.allow_complete_package_deletion
                    && changes
                        .iter()
                        .any(|(p, (c, _))| c == "D" && p.starts_with(&format!("{root}/")))
                {
                    continue;
                }
                return Err(invalid(
                    "inconsistent_snapshot",
                    "required staged package closure absent",
                ));
            }
            let inventory_path = format!("{root}/inventory.json");
            let index = selected
                .iter()
                .position(|e| e.path == inventory_path)
                .ok_or_else(|| {
                    invalid("inconsistent_snapshot", "staged package inventory missing")
                })?;
            let bytes = generation
                .get(&format!("git-blob-{index}"))
                .ok_or_else(|| invalid("inconsistent_snapshot", "captured index blob missing"))?
                .read_bytes(budget.limits.control_bytes, budget.cancellation)?;
            let inventory = regen_db::json::parse(&bytes, budget, false)?;
            let mut mapping = BTreeMap::new();
            let mut expected = BTreeSet::from([inventory_path]);
            for entry in inventory.get("entries")?.as_array()? {
                let a = regen_db::codec::artifact(entry.get("artifact")?)?;
                let path = format!("{root}/{}", package::artifact_filename(a.id())?);
                expected.insert(path.clone());
                let at = selected
                    .iter()
                    .position(|e| e.path == path)
                    .ok_or_else(|| {
                        invalid(
                            "inconsistent_snapshot",
                            "staged reference/config/schema/table missing",
                        )
                    })?;
                if mapping
                    .insert(a.id().to_owned(), format!("git-blob-{at}"))
                    .is_some()
                {
                    return Err(invalid(
                        "duplicate_identity",
                        "duplicate inventory artifact",
                    ));
                }
            }
            if closure.len() != expected.len()
                || closure.iter().any(|(_, e)| !expected.contains(&e.path))
            {
                return Err(invalid(
                    "inconsistent_snapshot",
                    "extra/missing staged package file",
                ));
            }
            let reader = IndexReader {
                generation: &generation,
                mapping,
            };
            let package = CapturePackage::acquire(&bytes, &reader, storage, budget)?;
            let policy = package
                .generation
                .get("codec-policy")
                .ok_or_else(|| invalid("trust_required", "staged policy absent"))?;
            if policy.metadata.digest() != self.policy.codec_policy_sha256 {
                return Err(invalid(
                    "trust_required",
                    "staged branch cannot introduce a new codec policy",
                ));
            }
            // Decode and re-encode via the owning codec into a bounded external
            // sorter, compare exact byte identity and separate DB03 typed rows.
            let reencoded = package.reencode(storage, budget)?;
            let comparisons = compare_recapture(&package, &reencoded, budget)?;
            if comparisons.iter().any(|v| !v.schema_equal || !v.rows_equal) {
                return Err(invalid(
                    "canonicalization_mismatch",
                    "independent typed staged/reencoded content differs",
                ));
            }
            let compared = comparisons
                .iter()
                .map(|c| {
                    Ok(Json::object([
                        ("schema_equal", Json::Bool(c.schema_equal)),
                        ("rows_equal", Json::Bool(c.rows_equal)),
                        ("compared_rows", regen_db::codec::number(c.compared_rows)?),
                        (
                            "first_difference",
                            c.first_difference
                                .map_or(Ok(Json::Null), regen_db::codec::number)?,
                        ),
                    ]))
                })
                .collect::<Result<Vec<_>>>()?;
            let reencoded_inventory = reencoded.generation.inventory_json()?;
            codec_observations.push(Json::object([("format",Json::string("critx.db.git-codec-observation/1")),("package_root",Json::string(root)),("logical_digest",Json::string(package.logical_digest()?)),("source_inventory_sha256",Json::string(regen_core::sha256(&bytes))),("reencoded_inventory_sha256",Json::string(regen_core::sha256(&reencoded_inventory))),("reencoded_inventory",regen_db::json::parse(&reencoded_inventory,budget,false)?),("canonical_reencoding",Json::string("pass")),("typed_reencoding_comparison",Json::Array(compared)),("comparison_independence",Json::string("separate DB03 implementation over staged and reencoded streams; no DB roundtrip claim"))]));
        }
        let after = digest_file(&self.git_dir.join("index"), budget)?;
        if before != after
            || self.bytes(
                &["ls-files", "--stage", "-z"],
                budget.limits.control_bytes,
                budget,
            )? != raw
        {
            return Err(invalid(
                "inconsistent_snapshot",
                "Git index changed during checking",
            ));
        }
        authority.check(&self.binding, Action::Read, &self.policy_bytes, None)?;
        let native_observation = Json::object([
            ("format", Json::string("critx.db.index-observation/1")),
            ("index_before_sha256", Json::string(before)),
            ("index_after_sha256", Json::string(after)),
            ("complete_package_blobs", Json::Array(population)),
            ("read_commands_only", Json::Bool(true)),
            ("worktree_substitution", Json::Bool(false)),
            ("observed_at", Json::string(timestamp()?)),
        ]);
        let native_bytes = native_observation.canonical(budget.limits.evidence_bytes)?;
        let config = import::artifact(
            "trusted-git-config",
            "trusted-git-config",
            "critx.db.git-policy/1",
            &self.policy_bytes,
        )?;
        let mut refs = Vec::new();
        for (i, v) in codec_observations.iter().enumerate() {
            refs.push(import::artifact(
                &format!("git-codec-observation-{i}"),
                "codec-verification",
                "critx.db.git-codec-observation/1",
                &v.canonical(budget.limits.control_bytes)?,
            )?);
        }
        let mut exclusions = Vec::new();
        for path in changes.keys() {
            if !self
                .policy
                .package_roots
                .iter()
                .any(|r| path.starts_with(&format!("{r}/")))
            {
                if exclusions.len() as u64 >= budget.limits.diagnostics {
                    return Err(limit());
                }
                exclusions.push(Json::object([("path",Json::string(path)),("reason",Json::string("Outside the already-trusted native DB package root selection; not checked as DB data."))]));
            }
        }
        let record = Json::object([
            ("format", Json::string("regen.db.git-check/1")),
            ("staged_blobs", Json::Array(staged)),
            ("checker", self.checker.clone()),
            (
                "config",
                Json::object([
                    ("artifact", config),
                    (
                        "schema",
                        package::binding("critx.db.git-policy/1", POLICY_SCHEMA),
                    ),
                ]),
            ),
            (
                "schemas",
                Json::Array(vec![
                    package::binding(
                        "urn:regen:contract:common:1",
                        regen_core::COMMON_SCHEMA_BYTES,
                    ),
                    package::binding("critx.db.git-policy/1", POLICY_SCHEMA),
                ]),
            ),
            ("codec_verifications", Json::Array(refs)),
            ("exclusions", Json::Array(exclusions)),
            ("diagnostics", Json::Array(vec![])),
            ("obligation", Json::string("satisfied")),
            (
                "no_source_write_observation",
                import::artifact(
                    "index-observation",
                    "index-observation",
                    "critx.db.index-observation/1",
                    &native_bytes,
                )?,
            ),
        ]);
        Ok(GitObservation {
            record,
            native_observation,
            codec_observations,
        })
    }
}
fn safe_path(path: &str) -> Result<()> {
    if path.is_empty()
        || path.len() > 4096
        || path.starts_with('/')
        || path.contains(['\\', '\0', '\n', '\r'])
        || path
            .split('/')
            .any(|p| p.is_empty() || p == "." || p == ".." || p.eq_ignore_ascii_case(".git"))
    {
        return Err(invalid("unsafe_target", "unsafe Git index path"));
    }
    Ok(())
}
fn digest_file(path: &Path, budget: &Budget<'_>) -> Result<String> {
    let m = std::fs::symlink_metadata(path).map_err(db_error)?;
    if !m.is_file() || m.file_type().is_symlink() || m.len() > budget.limits.input_resource_bytes {
        return Err(invalid(
            "unsafe_target",
            "bounded regular native file required",
        ));
    }
    let mut file = File::open(path).map_err(db_error)?;
    let mut hash = regen_core::StreamHasher::new();
    let mut bytes = [0; 8192];
    let mut total = 0;
    loop {
        budget.check()?;
        let n = file.read(&mut bytes).map_err(db_error)?;
        if n == 0 {
            break;
        }
        total += n as u64;
        if total > m.len() {
            return Err(invalid("inconsistent_snapshot", "native file changed"));
        }
        hash.update(&bytes[..n]);
    }
    if total != m.len() {
        return Err(invalid("inconsistent_snapshot", "native file changed"));
    }
    Ok(hash.finish())
}
fn blob_record(path: &str, oid: &str, digest: &str, bytes: u64, change: &str) -> Result<Json> {
    Ok(Json::object([
        ("path", Json::string(path)),
        ("git_oid", Json::string(oid)),
        ("sha256", Json::string(digest)),
        ("bytes", regen_db::codec::number(bytes)?),
        ("change", Json::string(change)),
    ]))
}
struct IndexReader<'a> {
    generation: &'a AcceptedGeneration,
    mapping: BTreeMap<String, String>,
}
impl ArtifactReader for IndexReader<'_> {
    fn read_at(
        &self,
        a: &ArtifactRef<'_>,
        offset: u64,
        buffer: &mut [u8],
    ) -> std::result::Result<usize, ReadError> {
        let id = self.mapping.get(a.id.0).ok_or(ReadError::Unavailable)?;
        let blob = self.generation.get(id).ok_or(ReadError::Unavailable)?;
        if blob.metadata.digest() != a.sha256.0 || blob.metadata.len() != a.bytes {
            return Err(ReadError::ChangedBytes);
        }
        blob.read_at(offset, buffer)
    }
}
