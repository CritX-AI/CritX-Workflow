// SPDX-License-Identifier: SUL-1.0
//! Real, prebound pure-codec assurance and separate native readback observations.
//! A database import is not an inverse invocation in a ReGen experiment.
use super::*;
use regen_build::{
    self as build, AcceptedArtifact, AcceptedGeneration, DeclarationStorage, StagingSink,
};
use regen_core::contracts::Digest;
use regen_core::{
    ArtifactReader, ArtifactStorage, BindingStorage, OutputSink, ReadError, contracts::*,
};
use regen_db::{compare::Comparison, provider};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::Path,
};

pub(super) const NATIVE_METADATA_SCHEMA: &[u8] = include_bytes!("native-metadata.schema.json");
const REENCODE_POLICY_SCHEMA: &[u8] = include_bytes!("reencode-policy.schema.json");
const TOOLCHAIN_POLICY: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/rust-toolchain.toml"));
const RELATION:&[u8]=b"critx.native.db.canonical-reencode/1\nBefore execution select the complete sealed canonical package in schema, table, receipt-evidence, receipt, snapshot order. ReGen DB02 encode must emit the same roles, media, profiles and exact bytes under distinct codec ordinals. The expected inventory is the original already-admitted canonical package, not an independent semantic oracle. No database import, inverse, input confinement, repeated determinism, application equivalence or profile qualification is established.\n";
#[derive(serde::Serialize)]
#[serde(deny_unknown_fields)]
struct TransformationInput<'a> {
    format: &'static str,
    report: &'static str,
    manifest: &'static str,
    invocation: &'a str,
    artifacts: Vec<ArtifactMapping<'a>>,
}
#[derive(serde::Serialize)]
#[serde(deny_unknown_fields)]
struct ArtifactMapping<'a> {
    path: String,
    artifact: &'a ArtifactStorage,
}
fn bytes(value: &impl serde::Serialize, maximum: u64) -> Result<Vec<u8>> {
    let mut out = regen_core::BoundedBytes::new(maximum);
    serde_json::to_writer(&mut out, value).map_err(|_| limit())?;
    Ok(out.into_bytes())
}
fn binding(id: &str, body: &[u8]) -> Result<BindingStorage> {
    BindingStorage::new(id, "1.0.0", regen_core::sha256(body))
}
fn value(value: &impl serde::Serialize) -> Result<Value> {
    serde_json::to_value(value).map_err(db_error)
}
fn resource(artifact: Value, kind: &str) -> Value {
    json!({"logical_id":artifact["id"],"artifact":artifact,"kind":kind,"base":null})
}

/// Only metadata lives in the index. All payloads, including the running package,
/// remain in the caller's existing file-backed store and shared spool ledger.
#[derive(Default)]
struct Blobs {
    generations: Vec<AcceptedGeneration>,
    ids: BTreeSet<String>,
    total: u64,
}
impl Blobs {
    fn add(
        &mut self,
        id: &str,
        role: &str,
        media: &str,
        profile: &BindingStorage,
        body: &[u8],
        storage: &CaptureStorage,
        budget: &Budget<'_>,
    ) -> Result<Value> {
        self.reader(
            id,
            role,
            media,
            profile,
            body.len() as u64,
            &mut std::io::Cursor::new(body),
            storage,
            budget,
        )
    }
    fn reader(
        &mut self,
        id: &str,
        role: &str,
        media: &str,
        profile: &BindingStorage,
        length: u64,
        input: &mut dyn Read,
        storage: &CaptureStorage,
        budget: &Budget<'_>,
    ) -> Result<Value> {
        budget.check()?;
        if self.ids.len() as u64 >= storage.limits.resources || !self.ids.insert(id.into()) {
            return Err(invalid(
                "duplicate_identity",
                "bounded verification evidence identity required",
            ));
        }
        self.total = self
            .total
            .checked_add(length)
            .filter(|n| *n <= storage.limits.input_resource_bytes)
            .ok_or_else(limit)?;
        let declarations = [DeclarationStorage::new(
            id,
            role,
            media,
            profile.clone(),
            length.max(1),
        )?];
        let mut sink =
            StagingSink::with_store(&declarations, &storage.limits, storage.payloads.clone())?;
        let stream = declarations[0]
            .with_view(|d| sink.begin(d))
            .map_err(|_| limit())?;
        let mut buffer = [0; 8192];
        let mut observed = 0u64;
        loop {
            budget.check()?;
            let n = input.read(&mut buffer).map_err(db_error)?;
            if n == 0 {
                break;
            }
            observed = observed
                .checked_add(n as u64)
                .filter(|n| *n <= length)
                .ok_or_else(limit)?;
            for chunk in buffer[..n].chunks(storage.limits.frame_bytes.min(8192) as usize) {
                sink.write(stream, chunk).map_err(|_| limit())?;
            }
        }
        if observed != length {
            return Err(invalid(
                "changed_bytes",
                "retained verification stream length differs",
            ));
        }
        sink.end(stream).map_err(|_| limit())?;
        let generation = sink.finish(id)?;
        let reference = value(&generation.outputs()[0].metadata)?;
        self.generations.push(generation);
        Ok(reference)
    }
    fn add_resource(
        &mut self,
        resources: &mut Vec<Value>,
        id: &str,
        role: &str,
        profile: &BindingStorage,
        body: &[u8],
        kind: &str,
        storage: &CaptureStorage,
        budget: &Budget<'_>,
    ) -> Result<Value> {
        let a = self.add(
            id,
            role,
            if role == "specification" {
                "text/plain"
            } else {
                "application/json"
            },
            profile,
            body,
            storage,
            budget,
        )?;
        resources.push(resource(a.clone(), kind));
        Ok(a)
    }
    fn artifacts(&self) -> impl Iterator<Item = &AcceptedArtifact> {
        self.generations
            .iter()
            .flat_map(AcceptedGeneration::outputs)
    }
}
struct Reader<'a> {
    source: &'a CapturePackage,
    blobs: &'a Blobs,
}
impl ArtifactReader for Reader<'_> {
    fn read_at(
        &self,
        a: &ArtifactRef<'_>,
        offset: u64,
        buffer: &mut [u8],
    ) -> std::result::Result<usize, ReadError> {
        if let Some(found) = self.blobs.artifacts().find(|b| b.metadata.id() == a.id.0) {
            if !found.metadata.matches(a) {
                return Err(ReadError::ChangedBytes);
            }
            return found.read_at(offset, buffer);
        }
        self.source.read_at(a, offset, buffer)
    }
}
pub(crate) struct Verification<'a> {
    pub record: Vec<u8>,
    source: &'a CapturePackage,
    blobs: Blobs,
    evaluation: build::assurance::AssuranceEvaluation,
}
impl Verification<'_> {
    fn artifacts(&self) -> impl Iterator<Item = &AcceptedArtifact> {
        self.source
            .generation
            .outputs()
            .iter()
            .chain(self.blobs.artifacts())
            .chain(self.evaluation.forward.outputs())
            .chain(&self.evaluation.evidence)
    }
    /// Export a complete supplied-byte closure, not a bag of selected JSON reports.
    /// Each downstream consumer must enforce its independent source limits.
    pub(crate) fn save(
        &self,
        parent: &Path,
        label: &str,
        storage: &CaptureStorage,
        budget: &Budget<'_>,
    ) -> Result<()> {
        if !regen_core::portable_path(label) || label.contains('/') || parent.join(label).exists() {
            return Err(invalid(
                "target_conflict",
                "unused confined verification bundle required",
            ));
        }
        let mut originals = BTreeMap::new();
        for a in self.artifacts() {
            if let Some(old) = originals.insert(a.metadata.id(), a) {
                if !a.metadata.with_view(|a| old.metadata.matches(a)) {
                    return Err(invalid(
                        "duplicate_identity",
                        "verification closure occurrence differs",
                    ));
                }
            }
        }
        let invocation = regen_db::json::parse(self.evaluation.report_json(), budget, false)?
            .get("invocation")?
            .get("id")?
            .as_str()?
            .to_owned();
        let mappings = originals
            .values()
            .map(|a| ArtifactMapping {
                path: format!("{}.bin", a.metadata.id()),
                artifact: &a.metadata,
            })
            .collect::<Vec<_>>();
        let input = bytes(
            &TransformationInput {
                format: VERIFICATION_INPUT_FORMAT,
                report: "native-verification",
                manifest: "experiment-manifest",
                invocation: &invocation,
                artifacts: mappings,
            },
            budget.limits.control_bytes,
        )?;
        let common = binding(
            "urn:regen:contract:common:1",
            regen_core::COMMON_SCHEMA_BYTES,
        )?;
        let input_meta = ArtifactStorage::capture(
            "verification-input",
            "consumer-input",
            "application/json",
            common,
            &input,
        )?;
        let mut declarations = originals
            .values()
            .map(|a| {
                DeclarationStorage::new(
                    a.metadata.id(),
                    a.metadata.role(),
                    a.metadata.media_type(),
                    a.metadata.profile().clone(),
                    a.metadata.len().max(1),
                )
            })
            .collect::<Result<Vec<_>>>()?;
        declarations.push(DeclarationStorage::new(
            input_meta.id(),
            input_meta.role(),
            input_meta.media_type(),
            input_meta.profile().clone(),
            input_meta.len().max(1),
        )?);
        let mut sink =
            StagingSink::with_store(&declarations, &storage.limits, storage.payloads.clone())?;
        for (a, d) in originals.values().zip(&declarations) {
            let stream = d.with_view(|d| sink.begin(d)).map_err(|_| limit())?;
            let mut buffer = [0; 8192];
            let mut offset = 0;
            loop {
                budget.check()?;
                let n = a.read_at(offset, &mut buffer).map_err(db_error)?;
                if n == 0 {
                    break;
                }
                for chunk in buffer[..n].chunks(storage.limits.frame_bytes.min(8192) as usize) {
                    sink.write(stream, chunk).map_err(|_| limit())?;
                }
                offset += n as u64;
            }
            sink.end(stream).map_err(|_| limit())?;
        }
        let d = declarations.last().ok_or_else(limit)?;
        let stream = d.with_view(|d| sink.begin(d)).map_err(|_| limit())?;
        for chunk in input.chunks(storage.limits.frame_bytes.min(8192) as usize) {
            sink.write(stream, chunk).map_err(|_| limit())?;
        }
        sink.end(stream).map_err(|_| limit())?;
        let generation = sink.finish("native-verification-export")?;
        let destinations = generation
            .outputs()
            .iter()
            .map(|a| {
                (
                    a.metadata.id().to_owned(),
                    if a.metadata.id() == "verification-input" {
                        "input.json".into()
                    } else {
                        format!("{}.bin", a.metadata.id())
                    },
                )
            })
            .collect::<Vec<_>>();
        package::install_generation(
            &build::host::HostRoot::authorize(parent)?,
            &generation,
            &destinations,
            label,
            storage,
        )
    }
}
fn descriptor<'a>(
    id: &'a Id<'a>,
    digest: &'a Digest<'a>,
    operations: &'a [&'a OperationDescriptor<'a>],
) -> AdapterDescriptor<'a> {
    AdapterDescriptor {
        format: AdapterDescriptorFormat,
        id,
        version: &Version(env!("CARGO_PKG_VERSION")),
        package_sha256: digest,
        contract_major: AdapterDescriptorContractMajor,
        minor_min: AdapterDescriptorMinorMin,
        minor_max: AdapterDescriptorMinorMax,
        operations,
        license_expression: "SUL-1.0",
        notices: &[],
        dependencies: &[],
        targets: &[&Id("compiled-pure")],
    }
}
fn operation(
    implementation: &Value,
    kind: &str,
    profile: &BindingStorage,
    config: &Value,
    schema: &BindingStorage,
) -> Value {
    json!({"implementation":implementation,"operation":kind,"profile":profile,"config":{"artifact":config,"schema":schema}})
}
fn declaration(
    id: &str,
    role: &str,
    media: &str,
    profile: &BindingStorage,
    kind: &str,
    maximum: u64,
) -> Value {
    json!({"id":id,"role":role,"media_type":media,"profile":profile,"kind":kind,"maximum_bytes":maximum.max(1)})
}
fn expectations(declarations: &[Value]) -> Vec<Value> {
    let mut result = Vec::<Value>::new();
    for d in declarations {
        if let Some(e) = result.iter_mut().find(|e| e["role"] == d["role"]) {
            let n = e["minimum"].as_u64().expect("owned count") + 1;
            e["minimum"] = json!(n);
            e["maximum"] = json!(n);
            if !e["media_profiles"]
                .as_array()
                .expect("owned array")
                .iter()
                .any(|p| p["profile"] == d["profile"])
            {
                e["media_profiles"]
                    .as_array_mut()
                    .expect("owned array")
                    .push(json!({"media_type":d["media_type"],"profile":d["profile"]}));
            }
        } else {
            result.push(json!({"role":d["role"],"kind":d["kind"],"minimum":1,"maximum":1,"media_profiles":[{"media_type":d["media_type"],"profile":d["profile"]}]}));
        }
    }
    result
}
fn node(
    id: &str,
    operation: Value,
    inputs: Vec<Value>,
    resources: Vec<Value>,
    outputs: Vec<Value>,
) -> Value {
    json!({"id":id,"kind":"adapter","operation":operation,"inputs":inputs,"resources":{"format":"regen.resources/1","resolution":"portable-relative-exact/1","resources":resources,"closure_sha256":"0".repeat(64)},"outputs":outputs,"depends_on":[]})
}
fn context(base: &str, index: usize) -> String {
    if index == 0 {
        base.into()
    } else {
        format!("{base}-{index}")
    }
}
fn ordered_inputs(source: &CapturePackage, budget: &Budget<'_>) -> Result<Vec<ArtifactStorage>> {
    let receipt_ref = regen_db::codec::artifact(source.snapshot.get("capture_receipt")?)?;
    let receipt = source
        .generation
        .get(receipt_ref.id())
        .ok_or_else(|| invalid("inconsistent_snapshot", "original receipt missing"))?
        .read_bytes(budget.limits.control_bytes, budget.cancellation)?;
    let receipt = regen_db::json::parse(&receipt, budget, false)?;
    let mut inputs = vec![regen_db::codec::artifact(source.snapshot.get("schema")?)?];
    for t in source.snapshot.get("tables")?.as_array()? {
        inputs.push(regen_db::codec::artifact(t.get("artifact")?)?);
    }
    inputs.extend(regen_db::records::receipt(&receipt, budget)?);
    inputs.push(receipt_ref);
    inputs.push(
        source
            .generation
            .get("snapshot")
            .ok_or_else(|| invalid("inconsistent_snapshot", "original snapshot missing"))?
            .metadata
            .clone(),
    );
    if inputs
        .iter()
        .map(ArtifactStorage::id)
        .collect::<BTreeSet<_>>()
        .len()
        != inputs.len()
    {
        return Err(invalid(
            "duplicate_identity",
            "complete source package order",
        ));
    }
    Ok(inputs)
}
fn equal_bytes(
    left: &AcceptedArtifact,
    right: &AcceptedArtifact,
    budget: &Budget<'_>,
) -> Result<bool> {
    if left.metadata.len() != right.metadata.len() {
        return Ok(false);
    }
    let mut a = [0; 8192];
    let mut b = [0; 8192];
    let mut offset = 0;
    loop {
        budget.check()?;
        let na = left.read_at(offset, &mut a).map_err(db_error)?;
        let nb = right.read_at(offset, &mut b).map_err(db_error)?;
        if na != nb || a[..na] != b[..nb] {
            return Ok(false);
        }
        if na == 0 {
            return Ok(true);
        }
        offset += na as u64;
    }
}
fn native_observation(
    source: &CapturePackage,
    recapture: &CapturePackage,
    comparisons: &[Comparison],
    budget: &Budget<'_>,
) -> Result<Value> {
    let mut schema_equal = regen_db::compare::schemas(&source.schema, &recapture.schema, budget)?;
    let mut rows_equal = true;
    let mut byte_equal = true;
    let mut tables = Vec::new();
    for ((c, left), right) in comparisons
        .iter()
        .zip(source.snapshot.get("tables")?.as_array()?)
        .zip(recapture.snapshot.get("tables")?.as_array()?)
    {
        if left.get("id")? != right.get("id")? {
            return Err(invalid(
                "inconsistent_snapshot",
                "recapture relation order differs",
            ));
        }
        schema_equal &= c.schema_equal;
        rows_equal &= c.rows_equal;
        tables.push(json!({"table_id":left.get("id")?.as_str()?,"schema_equal":c.schema_equal,"rows_equal":c.rows_equal,"compared_rows":c.compared_rows,"first_difference":c.first_difference}));
    }
    for id in std::iter::once("schema").chain(
        source
            .schema
            .tables()?
            .iter()
            .map(|t| t.get("id").and_then(Json::as_str))
            .collect::<Result<Vec<_>>>()?,
    ) {
        let a = source
            .generation
            .get(id)
            .ok_or_else(|| invalid("inconsistent_snapshot", "original relation bytes missing"))?;
        let b = recapture
            .generation
            .get(id)
            .ok_or_else(|| invalid("inconsistent_snapshot", "recapture relation bytes missing"))?;
        byte_equal &= equal_bytes(a, b, budget)?;
    }
    Ok(
        json!({"format":"critx.native.db.comparison/1","method":"DB03 typed complete independently acquired schema/rows; direct canonical schema/table stream byte comparison separately","observed_at":timestamp()?,"tables":tables,"schema_equal":schema_equal,"rows_equal":rows_equal,"canonical_bytes_equal":byte_equal,
        "source_inventory":serde_json::from_slice::<Value>(&source.generation.inventory_json()?).map_err(db_error)?,"recapture_inventory":serde_json::from_slice::<Value>(&recapture.generation.inventory_json()?).map_err(db_error)?,
        "scope":"Native capture/import/recapture observation only; not a ReGen inverse invocation, application equivalence, denied-original isolation, independent review or qualification."}),
    )
}

pub(crate) fn record<'a>(
    source: &'a CapturePackage,
    recapture: &CapturePackage,
    comparisons: &[Comparison],
    storage: &mut CaptureStorage,
    budget: &Budget<'_>,
) -> Result<Verification<'a>> {
    source.verify(budget)?;
    recapture.verify(budget)?;
    if comparisons.len() != source.schema.tables()?.len()
        || comparisons.len() != recapture.schema.tables()?.len()
        || source.snapshot.get("codec_policy")? != recapture.snapshot.get("codec_policy")?
    {
        return Err(invalid(
            "canonicalization_mismatch",
            "complete same-policy native comparisons required",
        ));
    }
    let inputs = ordered_inputs(source, budget)?;
    let host = storage.limits;
    let common = binding(
        "urn:regen:contract:common:1",
        regen_core::COMMON_SCHEMA_BYTES,
    )?;
    let cc = binding("regen.db.config/1", provider::CONFIG_SCHEMA_BYTES)?;
    let vc = binding(
        "regen.db.validator-config/1",
        provider::VALIDATOR_CONFIG_SCHEMA_BYTES,
    )?;
    let result = binding("regen.db.result/1", provider::RESULT_SCHEMA_BYTES)?;
    let fc = binding(
        "urn:regen:formats:config:1",
        regen_formats::CONFIG_SCHEMA_BYTES,
    )?;
    let fr = binding(
        "urn:regen:compact-source-units:2",
        regen_core::COMPACT_SOURCE_UNITS_SCHEMA_BYTES,
    )?;
    let dr = binding(
        "urn:regen:compact-dispositions:2",
        regen_core::COMPACT_DISPOSITIONS_SCHEMA_BYTES,
    )?;
    let profile = binding(source.schema.profile()?, provider::PROFILES_BYTES)?;
    let mut blobs = Blobs::default();
    let mut executable =
        File::open(std::env::current_exe().map_err(db_error)?).map_err(db_error)?;
    let executable_len = executable.metadata().map_err(db_error)?.len();
    let package = build::PackageIdentity::from_reader(
        &mut executable,
        executable_len,
        host.stream_bytes,
        budget.cancellation,
    )?;
    executable.seek(SeekFrom::Start(0)).map_err(db_error)?;
    let package_ref = blobs.reader(
        "native-package",
        "implementation-package",
        "application/octet-stream",
        &common,
        executable_len,
        &mut executable,
        storage,
        budget,
    )?;
    if package_ref["sha256"].as_str() != Some(package.sha256()) {
        return Err(invalid(
            "changed_bytes",
            "opened implementation package changed",
        ));
    }
    let runtime = bytes(
        &json!({"format":"critx.native.db.compiled-runtime/1","execution":"trusted_in_process","linked_package":package_ref,"dynamic_runtime_qualification":"not_established"}),
        host.control_bytes,
    )?;
    blobs.add(
        "native-runtime",
        "runtime-closure",
        "application/json",
        &common,
        &runtime,
        storage,
        budget,
    )?;
    blobs.add(
        "native-toolchain-policy",
        "toolchain-policy",
        "application/toml",
        &common,
        TOOLCHAIN_POLICY,
        storage,
        budget,
    )?;
    let mut resources = Vec::new();
    for (id, p, b) in [
        ("common-schema", &common, regen_core::COMMON_SCHEMA_BYTES),
        ("codec-schema", &cc, provider::CONFIG_SCHEMA_BYTES),
        (
            "validator-schema",
            &vc,
            provider::VALIDATOR_CONFIG_SCHEMA_BYTES,
        ),
        ("db-result-schema", &result, provider::RESULT_SCHEMA_BYTES),
        (
            "extract-config-schema",
            &fc,
            regen_formats::CONFIG_SCHEMA_BYTES,
        ),
        (
            "extract-result-schema",
            &fr,
            regen_core::COMPACT_SOURCE_UNITS_SCHEMA_BYTES,
        ),
        (
            "dispositions-schema",
            &dr,
            regen_core::COMPACT_DISPOSITIONS_SCHEMA_BYTES,
        ),
    ] {
        blobs.add_resource(
            &mut resources,
            id,
            "schema",
            p,
            b,
            "schema",
            storage,
            budget,
        )?;
    }
    blobs.add_resource(
        &mut resources,
        "db-profiles",
        "schema",
        &binding("regen.db.profiles/1", provider::PROFILES_BYTES)?,
        provider::PROFILES_BYTES,
        "schema",
        storage,
        budget,
    )?;
    blobs.add_resource(
        &mut resources,
        "db-specification",
        "specification",
        &common,
        provider::SPECIFICATION_BYTES,
        "data",
        storage,
        budget,
    )?;
    for (id, p) in [
        ("native-selection-profile", "critx.native.db.selection/1"),
        ("native-evidence-profile", "critx.native.db.evidence/1"),
    ] {
        blobs.add_resource(
            &mut resources,
            id,
            "schema",
            &binding(p, NATIVE_METADATA_SCHEMA)?,
            NATIVE_METADATA_SCHEMA,
            "schema",
            storage,
            budget,
        )?;
    }
    let policy_artifact = source
        .generation
        .get("codec-policy")
        .ok_or_else(|| invalid("inconsistent_snapshot", "original policy missing"))?;
    resources.push(resource(value(&policy_artifact.metadata)?, "data"));
    resources.push(resource(value(&inputs[0])?, "data")); // actual selected table-schema capability
    let environment = bytes(
        &json!({"os":std::env::consts::OS,"architecture":std::env::consts::ARCH,"providers":"compiled DB02 codec, DB source extractor, DB format validator","ambient_environment_observation":"not_collected"}),
        host.control_bytes,
    )?;
    blobs.add(
        "native-environment",
        "environment-observation",
        "application/json",
        &common,
        &environment,
        storage,
        budget,
    )?;
    let platform = json!({"os":std::env::consts::OS,"architecture":std::env::consts::ARCH,"target":format!("{}-{}-compiled-native",std::env::consts::ARCH,std::env::consts::OS),"toolchain":binding("critx-rust-toolchain-policy",TOOLCHAIN_POLICY)?,"runtime_closure":{"sha256":regen_core::sha256(&runtime),"bytes":runtime.len()},"environment_sha256":regen_core::sha256(&environment),"isolation":{"requested":"trusted_in_process","actual":"input_isolation_not_enforced","controls":[],"ambient_capabilities":[],"limitations":["Compiled providers share the native process; no denied-original isolation or independent reviewer.","Toolchain binding is shipped policy, not an observed compiler invocation. Dynamic runtime closure is unqualified."]}});
    blobs.add_resource(
        &mut resources,
        "native-platform",
        "platform",
        &common,
        &bytes(&platform, host.control_bytes)?,
        "data",
        storage,
        budget,
    )?;
    let expected = blobs.add_resource(
        &mut resources,
        "expected-package",
        "expected-inventory",
        &common,
        &bytes(&inputs, host.control_bytes)?,
        "data",
        storage,
        budget,
    )?;
    let relation_schema = binding("critx.native.db.reencode-policy/1", REENCODE_POLICY_SCHEMA)?;
    blobs.add_resource(
        &mut resources,
        "reencode-policy-schema",
        "schema",
        &relation_schema,
        REENCODE_POLICY_SCHEMA,
        "schema",
        storage,
        budget,
    )?;
    blobs.add_resource(
        &mut resources,
        "reencode-specification",
        "specification",
        &common,
        RELATION,
        "data",
        storage,
        budget,
    )?;
    let relation_policy=blobs.add_resource(&mut resources,"reencode-policy","configuration",&relation_schema,&bytes(&json!({"format":"critx.native.db.reencode-policy/1","comparison":"ordered_role_media_profile_exact_bytes","scope":"canonical_sealed_package_reencode"}),host.control_bytes)?,"data",storage,budget)?;
    let relation = json!({"id":binding("critx.native.db.canonical-reencode/1",RELATION)?,"specification":{"sha256":regen_core::sha256(RELATION),"bytes":RELATION.len()},"policy":{"artifact":relation_policy,"schema":relation_schema},"oracle":{"kind":"expected_artifacts","manifest":expected,"artifacts":inputs},"selection_manifest":expected});
    blobs.add(
        "native-recapture-observation",
        "native-recapture-observation",
        "application/json",
        &common,
        &bytes(
            &native_observation(source, recapture, comparisons, budget)?,
            host.report_bytes,
        )?,
        storage,
        budget,
    )?;
    let scratch = storage.assurance_scratch()?;
    let refs = inputs.iter().collect::<Vec<_>>();
    let evaluation = regen_core::with_artifact_views(&refs, |views| {
        cc.with_view(|ccv|vc.with_view(|vcv|result.with_view(|rv|fc.with_view(|fcv|fr.with_view(|frv|->Result<_>{
        let mut seen=BTreeSet::new();
        let media=views.iter().filter(|a|seen.insert((a.media_type,a.profile.id.0,a.profile.sha256.0))).map(|a|MediaProfile{media_type:a.media_type,profile:a.profile}).collect::<Vec<_>>();
        let media_refs=media.iter().collect::<Vec<_>>();let report_media=MediaProfile{media_type:"application/json",profile:rv};let extract_media=MediaProfile{media_type:"application/json",profile:frv};
        let mut output_media=media_refs.clone();output_media.push(&report_media);
        let codec_op=OperationDescriptor{operation:&Operation::Serialize,inputs:&media_refs,outputs:&output_media,config_schema:ccv,result_schema:rv,determinism:OperationDescriptorDeterminism::PureDeterministic,inverse_relations:&[],limits:&host,required_capabilities:&[],streaming:&Bool(true)};
        let validator_op=OperationDescriptor{operation:&Operation::Parse,inputs:&media_refs,outputs:&media_refs,config_schema:vcv,..codec_op};
        let extractor_outputs=[&extract_media];
        let extractor_op=OperationDescriptor{operation:&Operation::Index,inputs:&media_refs,outputs:&extractor_outputs,config_schema:fcv,result_schema:frv,..codec_op};
        let digest=Digest(package.sha256());
        let codec_ops=[&codec_op];let validator_ops=[&validator_op];let extractor_ops=[&extractor_op];
        let ids=[Id("critx.native.db.codec"),Id("critx.native.db.validator"),Id("critx.native.db.metadata-extractor"),Id("critx.native.db.table-extractor")];
        let codec_descriptor=descriptor(&ids[0],&digest,&codec_ops);
        let validator_descriptor=descriptor(&ids[1],&digest,&validator_ops);
        let metadata_descriptor=descriptor(&ids[2],&digest,&extractor_ops);
        let table_descriptor=descriptor(&ids[3],&digest,&extractor_ops);
        let descriptors=[&codec_descriptor,&validator_descriptor,&metadata_descriptor,&table_descriptor];
        let descriptor_bytes=descriptors.iter().map(|d|build::descriptor_json(d,host.control_bytes)).collect::<Result<Vec<_>>>()?;
        let identities=descriptors.iter().zip(&descriptor_bytes).map(|(d,b)|build::ExecutionIdentity{adapter_id:d.id.0,version:d.version.0,package:&package,descriptor:b,runtime_closure:&runtime}).collect::<Vec<_>>();
        let mut implementations=Vec::new();
        for (i,identity) in identities.iter().enumerate(){
            blobs.add(&format!("native-descriptor-{i}"),"adapter-descriptor","application/json",&common,identity.descriptor,storage,budget)?;
            implementations.push(json!({"adapter_id":identity.adapter_id,"version":identity.version,"package_sha256":package.sha256(),"descriptor_sha256":regen_core::sha256(identity.descriptor),"runtime_closure":{"sha256":regen_core::sha256(&runtime),"bytes":runtime.len()}}));
        }
        let codec=provider::CodecProvider::new(&codec_descriptor,scratch,budget.limits)?;
        let validator=provider::FormatValidator::new(&validator_descriptor,budget.limits)?;
        let metadata=provider::SourceExtractor::new(&metadata_descriptor,provider::SourceGrammar::Metadata,budget.limits)?;
        let table=provider::SourceExtractor::new(&table_descriptor,provider::SourceGrammar::Table,budget.limits)?;
        let mut registry=build::ProviderRegistry::default();registry.set_payload_store(storage.payloads.clone());
        registry.register(None,&codec,&identities[0],&host)?;registry.register(None,&validator,&identities[1],&host)?;
        registry.register(None,&metadata,&identities[2],&host)?;registry.register(None,&table,&identities[3],&host)?;
        let mut declarations=inputs.iter().enumerate().map(|(i,a)|declaration(&format!("codec-{i}"),a.role(),a.media_type(),a.profile(),"primary_required",a.len())).collect::<Vec<_>>();
        for role in ["logical-inventory","output-metadata","output-inventory","dispositions","provenance"]{declarations.push(declaration(&format!("forward-{role}"),role,"application/json",&result,"report",host.report_bytes));}
        let config=json!({"format":"regen.db.config/1","action":"encode","snapshots":[inputs.last().ok_or_else(limit)?.id()],"codec_policy":policy_artifact.metadata.id(),"common_projection":false,"output_layout":"codec-ordinals/1","limits":budget.limits,"outputs":declarations});
        let config=blobs.add_resource(&mut resources,"forward-config","configuration",&cc,&bytes(&config,host.control_bytes)?,"data",storage,budget)?;
        let forward=operation(&implementations[0],"serialize",&profile,&config,&cc);
        let mut extraction_ops=Vec::new();
        let mut validators=Vec::new();
        let table_ids=inputs.iter().enumerate().filter(|(_,a)|a.media_type()=="application/x-ndjson").flat_map(|(i,a)|[a.id().to_owned(),format!("codec-{i}")]).collect::<Vec<_>>();
        for (i,pair) in media.iter().enumerate(){
            let p=BindingStorage::new(pair.profile.id.0,pair.profile.version.0,pair.profile.sha256.0)?;
            let grammar=if pair.media_type=="application/x-ndjson"{"table"}else if p.id()==source.schema.profile()?{"relational-metadata"}else if p.id()=="regen.db.snapshot/1"{"snapshot"}else if p.id()=="regen.db.capture-request/1"{"capture-request"}else if p.id()=="regen.db.capture-receipt/1"{"capture-receipt"}else{"metadata-json"};
            let mut parser=json!({"format":"regen.db.validator-config/1","grammar":grammar,"media_type":pair.media_type,"profile":p,"canonical":grammar!="metadata-json","limits":budget.limits});
            if grammar=="table"{parser["table_schemas"]=json!([{"schema":inputs[0].id(),"artifacts":table_ids}]);}
            let parser=blobs.add_resource(&mut resources,&format!("parser-config-{i}"),"configuration",&vc,&bytes(&parser,host.control_bytes)?,"data",storage,budget)?;
            let parser=operation(&implementations[1],"parse",&p,&parser,&vc);
            validators.push(blobs.add(&format!("format-validator-{i}"),"format-validator","application/json",&common,&bytes(&parser,host.control_bytes)?,storage,budget)?);
            let config=json!({"format":"regen.extract-config/1","profile":p,"universes":["source_bytes","lexical_trivia","syntax","typed_values"],"include_unexecuted_branches":true,"malformed_intervals":"retain_unknown"});
            let config=blobs.add_resource(&mut resources,&format!("extract-config-{i}"),"configuration",&fc,&bytes(&config,host.control_bytes)?,"data",storage,budget)?;
            extraction_ops.push((pair.media_type,p,operation(&implementations[if grammar=="table"{3}else{2}],"index",&BindingStorage::new(pair.profile.id.0,pair.profile.version.0,pair.profile.sha256.0)?,&config,&fc)));
        }
        let extractor=|a:&ArtifactStorage|->Result<Value>{extraction_ops.iter().find(|(m,p,_)|*m==a.media_type()&&p==a.profile()).map(|(_,_,o)|o.clone()).ok_or_else(||invalid("missing_input","selected DB extraction grammar absent"))};
        let evaluation_policy=json!({"dimensions":["format_validity","structural_reconciliation","structural_preservation","forward_domain_validation"],"equivalence":{"id":profile,"object_order":"significant","number":"exact_spelling","negative_zero":"distinct","nan":"kind_equal","unicode":"scalar_exact","absence":"distinct_from_null","record_order":"significant","multiplicity":"preserved","trivia":"significant","datetime":"typed_components","allowed_losses":[]},"inverse_mode":"primary_output_only","inverse":null,"comparator":null,"extractor":extractor(&inputs[0])?,"expected_relation":relation,"isolation":"trusted_in_process","payload_disclosure_required":true});
        let policy_bytes=bytes(&evaluation_policy,host.control_bytes)?;
        blobs.add_resource(&mut resources,"evaluation-policy","evaluation-policy",&common,&policy_bytes,"data",storage,budget)?;
        let mut forward_resources=resources.clone();for v in validators{forward_resources.push(resource(v,"data"));}
        for (i,d) in declarations.iter().enumerate(){blobs.add_resource(&mut forward_resources,&format!("forward-declaration-{i}"),"output-declaration",&common,&bytes(d,host.control_bytes)?,"data",storage,budget)?;}
        let ports=inputs.iter().map(|a|json!({"artifact_id":a.id(),"role":a.role()})).collect();
        let mut nodes=vec![node("forward",forward,ports,forward_resources,expectations(&declarations))];
        for base in ["extractor","output-extractor"]{
            for (i,a) in inputs.iter().enumerate(){
                let id=context(base,i);let operation=extractor(a)?;
                let config_id=operation["config"]["artifact"]["id"].as_str().ok_or_else(||invalid("missing_input","extractor configuration identity"))?;
                let mut selected=resources.iter().filter(|resource|{
                    let id=resource["artifact"]["id"].as_str();
                    matches!(id,Some("common-schema"|"extract-config-schema"|"extract-result-schema"))||id==Some(config_id)
                }).cloned().collect::<Vec<_>>();
                let d=declaration(&format!("{id}-source-units"),"source-units","application/json",&fr,"report",host.report_bytes);
                blobs.add_resource(&mut selected,&format!("{id}-declaration"),"output-declaration",&common,&bytes(&d,host.control_bytes)?,"data",storage,budget)?;
                nodes.push(node(&id,operation,vec![json!({"artifact_id":if base=="extractor"{a.id().to_owned()}else{format!("codec-{i}")},"role":a.role()})],selected,expectations(&[d])));
            }
        }
        registry.bind_policy_bytes("forward",&policy_bytes,&host)?;
        let mut plan=json!({"format":"regen.build-plan/1","inputs":inputs,"nodes":nodes,"destinations":[],"limits":host});
        let provisional=bytes(&plan,host.control_bytes)?;let document=regen_formats::json::Document::parse(&provisional,&host)?;
        build::wire::with_plan(&document,|p|->Result<()>{for (i,n) in p.nodes.iter().enumerate(){plan["nodes"][i]["resources"]["closure_sha256"]=json!(build::resource_closure_sha256(n.resources)?);}Ok(())})?;
        let plan_bytes=bytes(&plan,host.control_bytes)?;let document=regen_formats::json::Document::parse(&plan_bytes,&host)?;
        let reader=Reader{source,blobs:&blobs};
        build::wire::with_plan(&document,|p|{
            let policy=source.snapshot.get("codec_policy")?;let policy=BindingStorage::new(policy.get("id")?.as_str()?,policy.get("version")?.as_str()?,policy.get("sha256")?.as_str()?)?;
            policy.with_view(|policy|provider::validate_receipt_binding(p,policy,&reader,budget).map(|_|()))?;
            build::assurance::evaluate_bound(p,&plan_bytes,"native-db-canonical-reencode",&reader,&registry,budget.cancellation)
                .map_err(|mut error|{
                    let diagnostics=registry.provider_diagnostics();
                    if !diagnostics.is_empty(){
                        match diagnostics.report_json(16*1024){
                            Ok(bytes)=>error.message=format!("{}; provider observations: {}",error.message,String::from_utf8_lossy(&bytes)),
                            Err(_)=>error.message.push_str("; provider observation presentation exceeds 16 KiB; evaluation is not accepted"),
                        }
                    }
                    error
                })
        })
    })))))
    })?;
    // Preserve the owning serialized report span verbatim in the closed wrapper.
    #[derive(serde::Serialize)]
    struct Wrapper<'a> {
        format: &'a str,
        profile: &'a str,
        codec_policy: Value,
        assurance: &'a serde_json::value::RawValue,
        cases: Vec<&'a ArtifactStorage>,
        losses: Value,
    }
    let assurance: &serde_json::value::RawValue =
        serde_json::from_slice(evaluation.report_json()).map_err(db_error)?;
    let manifest = evaluation
        .evidence
        .iter()
        .find(|a| a.metadata.id() == "experiment-manifest")
        .ok_or_else(|| invalid("missing_input", "owning experiment manifest missing"))?;
    let report = regen_db::json::parse(evaluation.report_json(), budget, false)?;
    let invocation_id = report.get("invocation")?.get("id")?.as_str()?;
    let invocation = evaluation
        .evidence
        .iter()
        .find(|a| a.metadata.id() == invocation_id)
        .ok_or_else(|| invalid("missing_input", "owning forward invocation missing"))?;
    let native = blobs
        .artifacts()
        .find(|a| a.metadata.id() == "native-recapture-observation")
        .ok_or_else(|| {
            invalid(
                "missing_input",
                "separate native recapture observation missing",
            )
        })?;
    let codec_policy = serde_json::from_slice(
        &source
            .snapshot
            .get("codec_policy")?
            .canonical(host.control_bytes)?,
    )
    .map_err(db_error)?;
    let losses = serde_json::from_slice(
        &source
            .snapshot
            .get("omissions")?
            .canonical(host.control_bytes)?,
    )
    .map_err(db_error)?;
    let record = bytes(
        &Wrapper {
            format: "regen.db.verification/1",
            profile: source.schema.profile()?,
            codec_policy,
            assurance,
            cases: vec![&manifest.metadata, &native.metadata],
            losses,
        },
        host.report_bytes,
    )?;
    let manifest_bytes = manifest
        .read_bytes(host.control_bytes, budget.cancellation)?
        .into_owned();
    let invocation_bytes = invocation
        .read_bytes(host.control_bytes, budget.cancellation)?
        .into_owned();
    let verification = Verification {
        record,
        source,
        blobs,
        evaluation,
    };
    let mut known = BTreeMap::new();
    for a in verification.artifacts() {
        if let Some(old) = known.insert(a.metadata.id(), &a.metadata) {
            if !a.metadata.with_view(|a| old.matches(a)) {
                return Err(invalid(
                    "duplicate_identity",
                    "retained evidence metadata differs",
                ));
            }
        }
    }
    let refs = known.into_values().collect::<Vec<_>>();
    let all = ClosureReader {
        verification: &verification,
    };
    build::verification::verify_transformation_json(
        &verification.record,
        &manifest_bytes,
        &invocation_bytes,
        &refs,
        &all,
        &host,
        budget.cancellation,
    )?;
    let mut verification = verification;
    verification.blobs.add(
        "native-verification",
        "transformation-receipt",
        "application/json",
        &common,
        &verification.record,
        storage,
        budget,
    )?;
    verification.blobs.add(
        "assurance-report",
        "assurance-report",
        "application/json",
        &common,
        verification.evaluation.report_json(),
        storage,
        budget,
    )?;
    Ok(verification)
}
struct ClosureReader<'a, 'b> {
    verification: &'a Verification<'b>,
}
impl ArtifactReader for ClosureReader<'_, '_> {
    fn read_at(
        &self,
        a: &ArtifactRef<'_>,
        offset: u64,
        buffer: &mut [u8],
    ) -> std::result::Result<usize, ReadError> {
        let found = self
            .verification
            .artifacts()
            .find(|b| b.metadata.id() == a.id.0)
            .ok_or(ReadError::Unavailable)?;
        if !found.metadata.matches(a) {
            return Err(ReadError::ChangedBytes);
        }
        found.read_at(offset, buffer)
    }
}
