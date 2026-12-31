// SPDX-License-Identifier: SUL-1.0
use super::*;
use regen_build::{
    AcceptedGeneration, DeclarationStorage, PayloadStore, StagingSink, host::HostRoot,
};
use regen_core::{
    ArtifactReader, BindingStorage, OutputSink, ReadError, StreamHasher,
    contracts::{ArtifactRef, Limits as HostLimits},
};
use regen_db::{
    codec::{self, TableDigest},
    schema::Schema,
    sort::Scratch,
};
use std::{
    io::Write,
    path::{Path, PathBuf},
};

/// Existing ReGen file-backed output and sorter share one spool ledger. The
/// exclusive parent is caller-owned; both new child names must be unused.
pub struct CaptureStorage {
    pub(crate) payloads: PayloadStore,
    pub(crate) scratch: Scratch,
    pub(crate) limits: HostLimits,
    sort_path: PathBuf,
    assurance_sequence: u64,
}
impl std::fmt::Debug for CaptureStorage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CaptureStorage").finish_non_exhaustive()
    }
}
impl CaptureStorage {
    pub fn create(
        root: &HostRoot,
        parent: &Path,
        spool: &str,
        sort: &str,
        limits: Limits,
    ) -> Result<Self> {
        limits.validate()?;
        let custody = regen_core::ByteLedger::new(limits.spool_bytes);
        let mut host = HostLimits::bounded();
        host.output_bytes = limits.output_bytes;
        host.input_resource_bytes = limits.input_resource_bytes;
        host.stream_bytes = limits.output_bytes;
        host.spool_bytes = limits.spool_bytes;
        host.memory_bytes = limits.rss_bytes;
        host.artifacts = limits.artifacts;
        host.outputs = limits.artifacts;
        // Artifact cardinality and repeated DAG stream openings are distinct.
        // Keep the owning generic 2048-stream ceiling; DB artifacts remain 1024.
        host.open_streams = 2;
        host.resources = limits.artifacts;
        host.frame_bytes = limits.frame_bytes;
        host.report_bytes = limits.evidence_bytes;
        host.control_bytes = limits.control_bytes;
        host.wall_ms = limits.invocation_ms;
        let payloads = root.payload_store_shared(spool, &host, custody.clone())?;
        if Path::new(sort).components().count() != 1 || sort == "." || sort == ".." {
            return Err(invalid(
                "unsafe_target",
                "single owned sort directory name required",
            ));
        }
        let sort_path = parent.join(sort);
        let scratch = Scratch::create_shared(sort_path.clone(), custody)?;
        Ok(Self {
            payloads,
            scratch,
            limits: host,
            sort_path,
            assurance_sequence: 0,
        })
    }
    pub(crate) fn assurance_scratch(&mut self) -> Result<Scratch> {
        self.assurance_sequence = self.assurance_sequence.checked_add(1).ok_or_else(limit)?;
        let name = self
            .sort_path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| invalid("unsafe_target", "owned sort name required"))?;
        Scratch::create_shared(
            self.sort_path
                .with_file_name(format!("{name}-assurance-{}", self.assurance_sequence)),
            self.payloads.custody().clone(),
        )
    }
}
/// A complete, accepted candidate in existing ReGen custody. It owns neither
/// database handles nor authority. Dropping it releases only owned staged bytes.
pub struct CapturePackage {
    pub generation: AcceptedGeneration,
    pub snapshot: Json,
    pub schema: Schema,
    pub logical_inventory: Json,
}
impl std::fmt::Debug for CapturePackage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CapturePackage")
            .field("artifacts", &self.generation.outputs().len())
            .finish_non_exhaustive()
    }
}
impl ArtifactReader for CapturePackage {
    fn read_at(
        &self,
        a: &ArtifactRef<'_>,
        offset: u64,
        buffer: &mut [u8],
    ) -> std::result::Result<usize, ReadError> {
        let output = self.generation.get(a.id.0).ok_or(ReadError::Unavailable)?;
        if !output.metadata.matches(a) {
            return Err(ReadError::ChangedBytes);
        }
        output.read_at(offset, buffer)
    }
}
impl CapturePackage {
    pub fn logical_digest(&self) -> Result<&str> {
        self.snapshot.get("logical_digest")?.as_str()
    }
    /// Invoke the owning complete-package validator, not a parallel native copy.
    pub fn verify(&self, budget: &Budget<'_>) -> Result<()> {
        let refs = self
            .generation
            .outputs()
            .iter()
            .filter(|a| !matches!(a.metadata.id(), "snapshot" | "codec-policy"))
            .map(|a| &a.metadata)
            .collect::<Vec<_>>();
        regen_core::with_artifact_views(&refs, |views| {
            codec::verify_package(
                &self.snapshot,
                &views.iter().collect::<Vec<_>>(),
                self,
                budget,
            )
        })?;
        let policy = self
            .generation
            .get("codec-policy")
            .ok_or_else(|| invalid("inconsistent_snapshot", "missing policy"))?;
        let bytes = policy.read_bytes(budget.limits.control_bytes, budget.cancellation)?;
        policy.metadata.with_view(|a| {
            regen_db::provider::validate_snapshot_policy(&self.snapshot, a, &bytes, budget)
        })?;
        Ok(())
    }
    /// Write only to already-open, caller-authorized output handles. Paths and
    /// deliberate staging/privacy review stay with the embedding consumer.
    pub fn write_artifact(&self, id: &str, out: &mut dyn Write, budget: &Budget<'_>) -> Result<()> {
        let artifact = self
            .generation
            .get(id)
            .ok_or_else(|| invalid("inconsistent_snapshot", "unknown package artifact"))?;
        let mut offset = 0;
        let mut bytes = [0; 8192];
        loop {
            budget.check()?;
            let n = artifact
                .read_at(offset, &mut bytes)
                .map_err(|_| invalid("inconsistent_snapshot", "staged bytes unavailable"))?;
            if n == 0 {
                break;
            }
            out.write_all(&bytes[..n]).map_err(db_error)?;
            offset += n as u64;
        }
        Ok(())
    }
}
pub(crate) fn binding(id: &str, bytes: &[u8]) -> Json {
    Json::object([
        ("id", Json::string(id)),
        ("version", Json::string("1.0.0")),
        ("sha256", Json::string(regen_core::sha256(bytes))),
    ])
}
fn profile(id: &str) -> Result<BindingStorage> {
    let bytes = if id.starts_with("critx.native.db.") {
        verification::NATIVE_METADATA_SCHEMA
    } else {
        regen_db::provider::PROFILES_BYTES
    };
    BindingStorage::new(id, "1.0.0", &regen_core::sha256(bytes))
}
fn declaration(
    id: &str,
    role: &str,
    media: &str,
    profile_id: &str,
    maximum: u64,
) -> Result<DeclarationStorage> {
    DeclarationStorage::new(id, role, media, profile(profile_id)?, maximum)
}
fn reference(d: &DeclarationStorage, bytes: u64, digest: String) -> Result<Json> {
    d.with_view(|d| {
        metadata(
            &ArtifactRef {
                id: d.id,
                role: d.role,
                media_type: d.media_type,
                profile: d.profile,
                bytes,
                sha256: &regen_core::contracts::Digest(&digest),
                display_name: None,
            },
            1 << 20,
        )
    })
}
fn emit(
    sink: &mut StagingSink<'_>,
    d: &DeclarationStorage,
    bytes: &[u8],
    budget: &Budget<'_>,
) -> Result<Json> {
    let handle = d.with_view(|d| sink.begin(d)).map_err(|_| limit())?;
    for chunk in bytes.chunks(budget.limits.frame_bytes.min(8192) as usize) {
        budget.check()?;
        sink.write(handle, chunk).map_err(|_| limit())?;
    }
    sink.end(handle).map_err(|_| limit())?;
    reference(d, bytes.len() as u64, regen_core::sha256(bytes))
}
/// The engine producer supplies a single already-typed native encoded row. It
/// never supplies a JSON row IR or arbitrary SQL to an adapter.
pub(crate) fn capture(
    request: &CaptureRequest,
    selection: &Selection,
    schema: Schema,
    native: Json,
    native_evidence: Json,
    started: &str,
    policy: &[u8],
    storage: &mut CaptureStorage,
    budget: &CaptureBudget<'_>,
    mut next: impl FnMut(usize, &Json) -> Result<Option<(Vec<u8>, regen_db::cell::Losses)>>,
) -> Result<CapturePackage> {
    let (policy_value, effective) =
        regen_db::provider::validate_codec_policy(policy, &budget.codec)?;
    if policy_value.get("type_profile")?.as_str()? != schema.profile()?
        || metadata(&effective, effective.control_bytes)?.canonical(effective.control_bytes)?
            != metadata(&request.limits, request.limits.control_bytes)?
                .canonical(request.limits.control_bytes)?
    {
        return Err(invalid(
            "canonicalization_mismatch",
            "policy/request effective limits differ",
        ));
    }
    let tables = schema.tables()?;
    let fixed = 8u64;
    if (tables.len() as u64)
        .checked_add(fixed)
        .is_none_or(|n| n > request.limits.artifacts)
    {
        return Err(limit());
    }
    let mut declarations = Vec::new();
    for (id, role, p, max) in [
        (
            "schema",
            "schema",
            schema.profile()?,
            request.limits.schema_bytes,
        ),
        (
            "capture-request",
            "capture-request",
            "regen.db.capture-request/1",
            request.limits.control_bytes,
        ),
        (
            "selection",
            "selection",
            "critx.native.db.selection/1",
            request.limits.control_bytes,
        ),
        (
            "native-evidence",
            "native-evidence",
            "critx.native.db.evidence/1",
            request.limits.control_bytes,
        ),
        (
            "capture-receipt",
            "capture-receipt",
            "regen.db.capture-receipt/1",
            request.limits.control_bytes,
        ),
        (
            "snapshot",
            "snapshot",
            "regen.db.snapshot/1",
            request.limits.control_bytes,
        ),
        (
            "codec-policy",
            "codec-policy",
            "regen.db.codec-policy/1",
            request.limits.control_bytes,
        ),
    ] {
        declarations.push(declaration(id, role, "application/json", p, max)?);
    }
    for t in tables {
        let id = t.get("id")?.as_str()?;
        declarations.push(declaration(
            id,
            id,
            "application/x-ndjson",
            regen_db::LAYOUT,
            request.limits.output_bytes,
        )?);
    }
    let mut sink =
        StagingSink::with_store(&declarations, &storage.limits, storage.payloads.clone())?;
    let schema_bytes = schema.canonical(&budget.codec)?;
    let schema_ref = emit(&mut sink, &declarations[0], &schema_bytes, &budget.codec)?;
    let request_ref = emit(&mut sink, &declarations[1], request.bytes(), &budget.codec)?;
    let selection_ref = emit(
        &mut sink,
        &declarations[2],
        selection.bytes(),
        &budget.codec,
    )?;
    let evidence_bytes = native_evidence.canonical(request.limits.control_bytes)?;
    let evidence_ref = emit(&mut sink, &declarations[3], &evidence_bytes, &budget.codec)?;
    emit(&mut sink, &declarations[6], policy, &budget.codec)?;
    let mut digests = Vec::new();
    let mut entries = Vec::new();
    let mut total_rows = 0u64;
    let mut total_bytes = schema_bytes.len() as u64;
    let mut omissions = Vec::new();
    let mut losses = regen_db::cell::Losses::default();
    if schema.profile()? == regen_db::SQLITE {
        for t in tables {
            omissions.push(Json::object([("object",Json::string(t.get("id")?.as_str()?)),("kind",Json::string("rowid_behavior")),("reason",Json::string("Hidden rowid and rowid-alias allocation behavior are outside reconstruction scope; declared key values retained."))]));
        }
    }
    for (i, t) in tables.iter().enumerate() {
        let d = &declarations[7 + i];
        let handle = d.with_view(|d| sink.begin(d)).map_err(|_| limit())?;
        let mut hash = StreamHasher::new();
        let mut bytes = 0u64;
        let rows = regen_db::sort::external_sort(
            || {
                budget.check()?;
                let Some((row, loss)) = next(i, t)? else {
                    return Ok(None);
                };
                total_rows = total_rows.checked_add(1).ok_or_else(limit)?;
                if total_rows > request.limits.rows {
                    return Err(limit());
                }
                losses.merge(loss);
                Ok(Some(row))
            },
            &mut storage.scratch,
            &budget.codec,
            |row| {
                budget.check()?;
                bytes = bytes.checked_add(row.len() as u64).ok_or_else(limit)?;
                total_bytes = total_bytes
                    .checked_add(row.len() as u64)
                    .ok_or_else(limit)?;
                if total_bytes > request.limits.output_bytes {
                    return Err(limit());
                }
                hash.update(row);
                for chunk in row.chunks(request.limits.frame_bytes as usize) {
                    sink.write(handle, chunk).map_err(|_| limit())?;
                }
                Ok(())
            },
        )?;
        sink.end(handle).map_err(|_| limit())?;
        let digest = hash.finish();
        let a = reference(d, bytes, digest.clone())?;
        entries.push(Json::object([
            ("id", t.get("id")?.clone()),
            ("schema_name", t.get("schema_name")?.clone()),
            ("table_name", t.get("table_name")?.clone()),
            ("rows", codec::number(rows)?),
            ("artifact", a),
        ]));
        digests.push(TableDigest {
            id: t.get("id")?.as_str()?.into(),
            rows,
            bytes,
            sha256: digest,
            losses: Default::default(),
        });
    }
    if losses.nan_payload {
        omissions.push(Json::object([
            ("object", Json::string("floating-point-values")),
            ("kind", Json::string("nan_payload")),
            (
                "reason",
                Json::string(
                    "NaN sign and payload normalized to the versioned sign-clear quiet NaN.",
                ),
            ),
        ]));
    }
    let inventory = codec::logical_inventory(&schema, &schema_bytes, &digests)?;
    let omissions = Json::Array(omissions);
    let receipt = Json::object([
        ("format", Json::string("regen.db.capture-receipt/1")),
        ("request_id", request.value.get("request_id")?.clone()),
        (
            "request_sha256",
            Json::string(regen_core::sha256(request.bytes())),
        ),
        ("profile", Json::string(schema.profile()?)),
        ("selection_sha256", Json::string(selection.digest())),
        (
            "schema_sha256",
            Json::string(regen_core::sha256(&schema_bytes)),
        ),
        (
            "source_binding_id",
            request.value.get("source_binding_id")?.clone(),
        ),
        ("native", native),
        (
            "consistency_method",
            request.value.get("consistency")?.clone(),
        ),
        ("consistency_scope", selection_ref),
        ("started_at", Json::string(started)),
        ("completed_at", Json::string(timestamp()?)),
        (
            "native_evidence",
            Json::Array(vec![request_ref, evidence_ref]),
        ),
        (
            "captured_inventory",
            Json::object([
                ("schema", schema_ref.clone()),
                ("tables", Json::Array(entries.clone())),
            ]),
        ),
        ("relation_counts", inventory.get("tables")?.clone()),
        ("omissions", omissions.clone()),
        (
            "losses",
            Json::Array(if losses.nan_payload {
                vec![Json::string("nan_payload")]
            } else {
                vec![]
            }),
        ),
        ("diagnostics", Json::Array(vec![])),
    ]);
    regen_db::records::receipt(&receipt, &budget.codec)?;
    let receipt_ref = emit(
        &mut sink,
        &declarations[4],
        &receipt.canonical(request.limits.control_bytes)?,
        &budget.codec,
    )?;
    let snapshot = Json::object([
        ("format", Json::string("regen.db.snapshot/1")),
        ("profile", Json::string(schema.profile()?)),
        ("layout", Json::string(regen_db::LAYOUT)),
        ("codec_policy", binding("regen.db.codec-policy/1", policy)),
        ("schema", schema_ref),
        ("tables", Json::Array(entries)),
        (
            "logical_digest",
            Json::string(regen_db::logical_digest(
                &inventory,
                request.limits.control_bytes,
            )?),
        ),
        ("omissions", omissions),
        ("capture_receipt", receipt_ref),
    ]);
    emit(
        &mut sink,
        &declarations[5],
        &snapshot.canonical(request.limits.control_bytes)?,
        &budget.codec,
    )?;
    budget.check()?;
    let generation = sink.finish(request.id()?)?;
    Ok(CapturePackage {
        generation,
        snapshot,
        schema,
        logical_inventory: inventory,
    })
}

/// Stable export spelling; table identity is content-independent and an earlier
/// relation never renames an existing table stream.
pub fn artifact_filename(id: &str) -> Result<String> {
    if !regen_core::valid_id(id) || id.contains(['/', '\\']) {
        return Err(invalid("unsafe_target", "unsafe native export artifact ID"));
    }
    Ok(format!(
        "{id}.{}",
        if id.starts_with("table-") {
            "jsonl"
        } else {
            "json"
        }
    ))
}

/// Complete the owning installer's durable handoff before a caller appends its
/// sealed inventory. An Ok return from install alone can still be uncertain.
pub(crate) fn install(
    root: &HostRoot,
    package: &CapturePackage,
    destinations: &[(String, String)],
    output: &str,
    storage: &CaptureStorage,
) -> Result<()> {
    install_generation(root, &package.generation, destinations, output, storage)
}
pub(crate) fn install_generation(
    root: &HostRoot,
    generation: &AcceptedGeneration,
    destinations: &[(String, String)],
    output: &str,
    storage: &CaptureStorage,
) -> Result<()> {
    use regen_build::host::{InstallOutcome, RecoveryAction};
    let installed = root.install(generation, destinations, output, &storage.limits)?;
    if installed.outcome != InstallOutcome::New
        || !installed.synchronized
        || installed.cleanup_pending
    {
        return Err(invalid(
            "installation_unresolved",
            "native candidate installation requires original-layout recovery; no package seal written",
        ));
    }
    let cleaned = root.recover_shared(
        output,
        RecoveryAction::Cleanup,
        &storage.limits,
        storage.payloads.custody(),
    )?;
    if cleaned.outcome != InstallOutcome::New
        || !cleaned.synchronized
        || cleaned.cleanup_pending
        || cleaned.recovery.is_some()
    {
        return Err(invalid(
            "installation_unresolved",
            "native candidate durable cleanup is unconfirmed; no package seal written",
        ));
    }
    Ok(())
}
impl CapturePackage {
    /// Acquire an exact existing ReGen OutputInventory from native immutable
    /// handles. Host/Git owns path/index selection; this function sees no paths.
    pub fn acquire(
        inventory_bytes: &[u8],
        reader: &dyn ArtifactReader,
        storage: &mut CaptureStorage,
        budget: &Budget<'_>,
    ) -> Result<Self> {
        budget.check()?;
        let inventory =
            regen_build::verify_inventory_json(inventory_bytes, reader, &storage.limits)?;
        if inventory.artifacts.len() as u64 > budget.limits.artifacts
            || inventory.total_bytes > budget.limits.input_resource_bytes
        {
            return Err(limit());
        }
        let mut declarations = Vec::new();
        for a in &inventory.artifacts {
            declarations.push(a.with_view(|a| {
                DeclarationStorage::new(
                    a.id.0,
                    a.role.0,
                    a.media_type,
                    BindingStorage::new(a.profile.id.0, a.profile.version.0, a.profile.sha256.0)?,
                    a.bytes,
                )
            })?);
        }
        let mut sink =
            StagingSink::with_store(&declarations, &storage.limits, storage.payloads.clone())?;
        for (a, d) in inventory.artifacts.iter().zip(&declarations) {
            let handle = d.with_view(|d| sink.begin(d)).map_err(|_| limit())?;
            a.with_view(|a| {
                let mut input = codec::ArtifactStream::new(reader, a, budget)?;
                let mut buffer = [0; 8192];
                loop {
                    budget.check()?;
                    let n = std::io::Read::read(&mut input, &mut buffer).map_err(db_error)?;
                    if n == 0 {
                        break;
                    }
                    sink.write(handle, &buffer[..n]).map_err(|_| limit())?;
                }
                input.finish()
            })?;
            sink.end(handle).map_err(|_| limit())?;
        }
        let generation = sink.finish(&inventory.request_id)?;
        let snapshot_bytes = generation
            .get("snapshot")
            .ok_or_else(|| {
                invalid(
                    "inconsistent_snapshot",
                    "snapshot absent from exact inventory",
                )
            })?
            .read_bytes(budget.limits.control_bytes, budget.cancellation)?;
        let snapshot = regen_db::json::parse(&snapshot_bytes, budget, true)?;
        drop(snapshot_bytes);
        let schema_bytes = generation
            .get("schema")
            .ok_or_else(|| {
                invalid(
                    "inconsistent_snapshot",
                    "schema absent from exact inventory",
                )
            })?
            .read_bytes(budget.limits.schema_bytes, budget.cancellation)?;
        let schema = Schema::decode(&schema_bytes, budget, true)?;
        drop(schema_bytes);
        let mut result = Self {
            generation,
            snapshot,
            schema,
            logical_inventory: Json::Null,
        };
        let references = result
            .generation
            .outputs()
            .iter()
            .filter(|a| !matches!(a.metadata.id(), "snapshot" | "codec-policy"))
            .map(|a| &a.metadata)
            .collect::<Vec<_>>();
        let (_, logical_inventory, _) = regen_core::with_artifact_views(&references, |views| {
            codec::verify_package(
                &result.snapshot,
                &views.iter().collect::<Vec<_>>(),
                &result,
                budget,
            )
        })?;
        result.logical_inventory = logical_inventory;
        result.verify(budget)?;
        Ok(result)
    }
}

impl CapturePackage {
    /// Explicit codec roundtrip in existing bounded staging/sort custody.
    /// Original capture evidence is retained, never reissued as a live capture.
    pub fn reencode(&self, storage: &mut CaptureStorage, budget: &Budget<'_>) -> Result<Self> {
        self.verify(budget)?;
        let declarations = self
            .generation
            .outputs()
            .iter()
            .map(|o| {
                o.metadata.with_view(|a| {
                    DeclarationStorage::new(
                        a.id.0,
                        a.role.0,
                        a.media_type,
                        BindingStorage::new(
                            a.profile.id.0,
                            a.profile.version.0,
                            a.profile.sha256.0,
                        )?,
                        a.bytes,
                    )
                })
            })
            .collect::<Result<Vec<_>>>()?;
        let mut sink =
            StagingSink::with_store(&declarations, &storage.limits, storage.payloads.clone())?;
        for (output, d) in self.generation.outputs().iter().zip(&declarations) {
            let handle = d.with_view(|d| sink.begin(d)).map_err(|_| limit())?;
            if let Some(table) = self.schema.tables()?.iter().find(|t| {
                t.get("id")
                    .and_then(Json::as_str)
                    .is_ok_and(|id| id == output.metadata.id())
            }) {
                output.metadata.with_view(|a| {
                    let mut input = std::io::BufReader::with_capacity(
                        8192,
                        codec::ArtifactStream::new(self, a, budget)?,
                    );
                    let encoded = codec::encode_table(
                        &mut input,
                        table,
                        self.schema.profile()?,
                        &mut storage.scratch,
                        budget,
                        |bytes| {
                            for chunk in bytes.chunks(budget.limits.frame_bytes as usize) {
                                sink.write(handle, chunk).map_err(|_| limit())?;
                            }
                            Ok(())
                        },
                    )?;
                    input.get_mut().finish()?;
                    if encoded.sha256 != a.sha256.0 || encoded.bytes != a.bytes {
                        return Err(invalid(
                            "canonicalization_mismatch",
                            "codec roundtrip bytes differ",
                        ));
                    }
                    Ok(())
                })?;
            } else {
                let mut offset = 0;
                let mut bytes = [0; 8192];
                loop {
                    budget.check()?;
                    let n = output.read_at(offset, &mut bytes).map_err(db_error)?;
                    if n == 0 {
                        break;
                    }
                    sink.write(handle, &bytes[..n]).map_err(|_| limit())?;
                    offset += n as u64;
                }
            }
            sink.end(handle).map_err(|_| limit())?;
        }
        let generation = sink.finish("native-codec-roundtrip")?;
        let snapshot = regen_db::json::parse(
            &self.snapshot.canonical(budget.limits.control_bytes)?,
            budget,
            true,
        )?;
        let schema = Schema::decode(&self.schema.canonical(budget)?, budget, true)?;
        let logical_inventory = self.logical_inventory.clone();
        let result = Self {
            generation,
            snapshot,
            schema,
            logical_inventory,
        };
        result.verify(budget)?;
        Ok(result)
    }
}
