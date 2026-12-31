//! Fixed shape predicates for native state and progress records.
//! The selected schema's fields are checked before deserialization (including
//! required nullable members and object-only structs); no runtime schema lookup.
fn decoded<T: serde::de::DeserializeOwned>(v: &Value) -> Shape {
    serde_path_to_error::deserialize::<_, T>(v)
        .map(|_| ())
        .map_err(|e| {
            let mut p = String::new();
            for segment in e.path() {
                match segment {
                    serde_path_to_error::Segment::Map { key } => p.push_str(&at(key, "")),
                    serde_path_to_error::Segment::Seq { index } => p.push_str(&format!("/{index}")),
                    _ => {}
                }
            }
            let message = e.inner().to_string();
            if let Some((member, _)) = message
                .strip_prefix("missing field `")
                .or_else(|| message.strip_prefix("unknown field `"))
                .and_then(|s| s.split_once('`'))
            {
                let suffix = at(member, "");
                if message.starts_with("missing") || !p.ends_with(&suffix) {
                    p.push_str(&suffix);
                }
            }
            p
        })
}
use serde_json::Value;
type Shape = Result<(), String>;
trait Checked {
    fn shape(self) -> Shape;
}
impl Checked for bool {
    fn shape(self) -> Shape {
        if self { Ok(()) } else { Err(String::new()) }
    }
}
impl Checked for Shape {
    fn shape(self) -> Shape {
        self
    }
}
fn at(key: &str, p: &str) -> String {
    format!("/{}{p}", key.replace('~', "~0").replace('/', "~1"))
}
macro_rules! closed {
    ($v:expr, $($field:literal => $predicate:expr),* $(,)?) => {{
        let obj=$v.as_object().ok_or_else(String::new)?;
        $(let field=obj.get($field).ok_or_else(||at($field,""))?;
          ($predicate)(field).shape().map_err(|p|at($field,&p))?;)*
        if obj.len()!=[$($field),*].len() && let Some(k)=obj.keys().find(|k| !matches!(k.as_str(),$($field)|*)) {return Err(at(k,""));}
        Ok(())
    }};
}
fn array<T: Checked>(
    v: &Value,
    min: usize,
    max: usize,
    unique: bool,
    f: impl Fn(&Value) -> T,
) -> Shape {
    let rows = v
        .as_array()
        .filter(|a| (min..=max).contains(&a.len()))
        .ok_or_else(String::new)?;
    let mut seen = std::collections::BTreeSet::new();
    for (i, row) in rows.iter().enumerate() {
        f(row).shape().map_err(|p| format!("/{i}{p}"))?;
        if unique
            && !seen.insert(critx_wire::canonical_json_bytes(row).map_err(|_| format!("/{i}"))?)
        {
            return Err(format!("/{i}"));
        }
    }
    Ok(())
}
fn map<T: Checked>(
    v: &Value,
    min: usize,
    max: usize,
    key: impl Fn(&str) -> bool,
    f: impl Fn(&Value) -> T,
) -> Shape {
    let rows = v
        .as_object()
        .filter(|o| (min..=max).contains(&o.len()))
        .ok_or_else(String::new)?;
    for (k, row) in rows {
        if !key(k) {
            return Err(at(k, ""));
        }
        f(row).shape().map_err(|p| at(k, &p))?;
    }
    Ok(())
}
fn version(s: &str) -> bool {
    let core = if let Some((core, suffix)) = s.split_once(['-', '+']) {
        if suffix.is_empty()
            || !suffix
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b".-".contains(&b))
        {
            return false;
        }
        core
    } else {
        s
    };
    let mut fields = core.split('.');
    (0..3).all(|_| {
        fields
            .next()
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    }) && fields.next().is_none()
}
fn authority(v: &Value) -> bool {
    v.as_str() == Some("not_authorized")
}
fn detail(v: &Value) -> bool {
    v.as_str().is_some_and(|s| s.chars().count() <= 16384)
}
fn consumer_id(v: &Value) -> bool {
    v.as_str().is_some_and(|s| {
        !s.is_empty() && s.chars().count() <= 128 && (!s.chars().any(char::is_control))
    })
}
fn passed(v: &Value) -> bool {
    v.is_boolean()
}
fn gate_check(v: &Value) -> Shape {
    closed!(v, "detail" => detail, "id" => consumer_id, "passed" => passed)
}
fn checks(v: &Value) -> Shape {
    array(v, 0, 256, false, gate_check)
}
fn domain_acceptance(v: &Value) -> bool {
    v.as_str() == Some("not_recorded")
}
fn format_2(v: &Value) -> bool {
    v.as_str() == Some("critx-progress-gate-receipt/1")
}
fn monotonic_ns(v: &Value) -> bool {
    v.is_u64()
}
fn observation(v: &Value) -> Shape {
    closed!(v, "boot_id" => consumer_id, "monotonic_ns" => monotonic_ns, "process_generation" => consumer_id)
}
fn observation_2(v: &Value) -> Shape {
    if v.is_null() {
        Ok(())
    } else {
        observation(v).shape()
    }
}
fn bytes(v: &Value) -> bool {
    v.as_u64().is_some_and(|n| (0..=2147483648).contains(&n))
}
fn path(v: &Value) -> bool {
    v.as_str().is_some_and(|s| {
        !s.is_empty()
            && s.chars().count() <= 4096
            && (!s.starts_with('/')
                && !s.split('/').any(|p| matches!(p, "." | ".."))
                && !s.contains("//")
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._@+/-".contains(&b)))
    })
}
fn producer_id(v: &Value) -> bool {
    v.as_str().is_some_and(|s| {
        !s.is_empty()
            && s.len() <= 128
            && (s.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._:/-".contains(&b)))
    })
}
fn digest(v: &Value) -> bool {
    v.as_str().is_some_and(|s| {
        !s.is_empty() && s.chars().count() <= 64 && (critx_wire::Sha256Hex::parse(s).is_ok())
    })
}
fn repository_binding(v: &Value) -> Shape {
    closed!(v, "bytes" => bytes, "path" => path, "repository" => producer_id, "sha256" => digest)
}
fn artifacts(v: &Value) -> Shape {
    array(v, 1, 1024, false, repository_binding)
}
fn kind(v: &Value) -> bool {
    v.is_string()
        && matches!(
            v.as_str(),
            Some("schema" | "rust_signature" | "profile" | "abi")
        )
}
fn version_2(v: &Value) -> bool {
    v.as_str()
        .is_some_and(|s| !s.is_empty() && s.chars().count() <= 64 && (version(s)))
}
fn interface_binding(v: &Value) -> Shape {
    closed!(v, "id" => producer_id, "kind" => kind, "source" => repository_binding, "version" => version_2)
}
fn bindings(v: &Value) -> Shape {
    array(v, 1, 128, true, interface_binding)
}
fn disposition(v: &Value) -> bool {
    v.is_string() && matches!(v.as_str(), Some("passed" | "failed" | "not_run"))
}
fn qualification_check(v: &Value) -> Shape {
    closed!(v, "disposition" => disposition, "evidence" => repository_binding, "id" => producer_id, "population" => repository_binding)
}
fn checks_2(v: &Value) -> Shape {
    array(v, 1, 1024, false, qualification_check)
}
fn depends_on(v: &Value) -> Shape {
    array(v, 0, 256, true, producer_id)
}
fn exclusions(v: &Value) -> Shape {
    array(v, 0, 256, false, detail)
}
fn features(v: &Value) -> Shape {
    array(v, 0, 128, true, producer_id)
}
fn binding(v: &Value) -> Shape {
    closed!(v, "id" => producer_id, "sha256" => digest, "version" => version_2)
}
fn target_binding(v: &Value) -> Shape {
    closed!(v, "features" => features, "target" => producer_id, "toolchain" => binding)
}
fn unavailable_targets(v: &Value) -> Shape {
    array(v, 0, 32, true, producer_id)
}
fn covered_component(v: &Value) -> Shape {
    closed!(v, "artifacts" => artifacts, "bindings" => bindings, "checks" => checks_2, "compatibility" => repository_binding, "depends_on" => depends_on, "exclusions" => exclusions, "id" => producer_id, "original_qualification" => artifacts, "source" => repository_binding, "source_build_id" => producer_id, "target" => target_binding, "unavailable_targets" => unavailable_targets)
}
fn covered_components(v: &Value) -> Shape {
    array(v, 1, 256, false, covered_component)
}
fn readiness(v: &Value) -> bool {
    v.is_string() && v.as_str() == Some("finalized_for_integration")
}
fn finalized_build(v: &Value) -> Shape {
    closed!(v, "artifact_inventory" => repository_binding, "build_id" => producer_id, "covered_components" => covered_components, "interface_bindings" => bindings, "limitations" => exclusions, "milestone" => producer_id, "readiness" => readiness, "source_binding" => repository_binding)
}
fn offer(v: &Value) -> Shape {
    if v.is_null() {
        Ok(())
    } else {
        finalized_build(v).shape()
    }
}
fn outcome(v: &Value) -> bool {
    matches!(v.as_str(), Some("eligible" | "waiting" | "blocked"))
}
fn wire_digest(v: &Value) -> bool {
    v.as_str()
        .is_some_and(|s| critx_wire::Digest::parse(s).is_ok())
}
fn revision(v: &Value) -> bool {
    v.as_u64()
        .is_some_and(|n| (1..=9007199254740991).contains(&n))
}
fn packet_binding(v: &Value) -> Shape {
    closed!(v, "gate_configuration" => wire_digest, "packet" => consumer_id, "revision" => revision)
}
fn producer_anchor(v: &Value) -> Shape {
    closed!(v, "record_sha256" => wire_digest, "sequence" => revision, "stream_id" => producer_id)
}
fn prior_anchor(v: &Value) -> Shape {
    if v.is_null() {
        Ok(())
    } else {
        producer_anchor(v).shape()
    }
}
pub(super) fn gate_receipt_record(v: &Value) -> Shape {
    closed!(v, "authority" => authority, "checks" => checks, "continuity_gap_not_verified" => passed, "domain_acceptance" => domain_acceptance, "format" => format_2, "id" => consumer_id, "implementation_acceptance" => domain_acceptance, "observation" => observation_2, "offer" => offer, "outcome" => outcome, "packet" => packet_binding, "prior_anchor" => prior_anchor, "producer" => prior_anchor, "revision" => revision)
}
fn schema(v: &Value) -> bool {
    v.is_string() && v.as_str() == Some("regen.local-build-progress/1")
}
fn predecessor(v: &Value) -> Shape {
    if v.is_null() {
        Ok(())
    } else {
        digest(v).shape()
    }
}
fn target_release(v: &Value) -> bool {
    v.is_string() && v.as_str() == Some("2.0.0")
}
fn observed_at(v: &Value) -> bool {
    v.as_str()
        .is_some_and(|s| !s.is_empty() && s.chars().count() <= 64)
}
fn state(v: &Value) -> bool {
    v.is_string() && matches!(v.as_str(), Some("draft" | "frozen" | "superseded"))
}
fn repository_binding_2(v: &Value) -> Shape {
    closed!(v, "repository" => producer_id, "path" => path, "sha256" => digest, "bytes" => bytes)
}
fn interface_binding_2(v: &Value) -> Shape {
    closed!(v, "kind" => kind, "id" => producer_id, "version" => version_2, "source" => repository_binding_2)
}
fn frozen_bindings(v: &Value) -> Shape {
    array(v, 0, 128, true, interface_binding_2)
}
fn interfaces(v: &Value) -> Shape {
    closed!(v, "state" => state, "frozen_bindings" => frozen_bindings)
}
fn bindings_2(v: &Value) -> Shape {
    array(v, 1, 128, true, interface_binding_2)
}
fn binding_2(v: &Value) -> Shape {
    closed!(v, "id" => producer_id, "version" => version_2, "sha256" => digest)
}
fn target_binding_2(v: &Value) -> Shape {
    closed!(v, "target" => producer_id, "toolchain" => binding_2, "features" => features)
}
fn artifacts_2(v: &Value) -> Shape {
    array(v, 1, 1024, false, repository_binding_2)
}
fn qualification_check_2(v: &Value) -> Shape {
    closed!(v, "id" => producer_id, "disposition" => disposition, "evidence" => repository_binding_2, "population" => repository_binding_2)
}
fn checks_3(v: &Value) -> Shape {
    array(v, 1, 1024, false, qualification_check_2)
}
fn covered_component_2(v: &Value) -> Shape {
    closed!(v, "id" => producer_id, "source_build_id" => producer_id, "source" => repository_binding_2, "bindings" => bindings_2, "target" => target_binding_2, "artifacts" => artifacts_2, "original_qualification" => artifacts_2, "checks" => checks_3, "depends_on" => depends_on, "exclusions" => exclusions, "unavailable_targets" => unavailable_targets, "compatibility" => repository_binding_2)
}
fn covered_components_2(v: &Value) -> Shape {
    array(v, 1, 256, false, covered_component_2)
}
pub(super) fn finalized_build_2(v: &Value) -> Shape {
    closed!(v, "readiness" => readiness, "build_id" => producer_id, "milestone" => producer_id, "source_binding" => repository_binding_2, "covered_components" => covered_components_2, "interface_bindings" => bindings_2, "artifact_inventory" => repository_binding_2, "limitations" => exclusions)
}
fn finalized_build_3(v: &Value) -> Shape {
    if v.is_null() {
        Ok(())
    } else {
        finalized_build_2(v).shape()
    }
}
fn disposition_2(v: &Value) -> bool {
    v.is_string() && matches!(v.as_str(), Some("in_progress" | "failed" | "qualified"))
}
fn evidence(v: &Value) -> Shape {
    array(v, 0, 1024, false, repository_binding_2)
}
fn retained_offer_build_id(v: &Value) -> Shape {
    if v.is_null() {
        Ok(())
    } else {
        producer_id(v).shape()
    }
}
fn build_attempt(v: &Value) -> Shape {
    closed!(v, "build_id" => producer_id, "source" => repository_binding_2, "disposition" => disposition_2, "evidence" => evidence, "retained_offer_build_id" => retained_offer_build_id)
}
fn latest_attempt(v: &Value) -> Shape {
    if v.is_null() {
        Ok(())
    } else {
        build_attempt(v).shape()
    }
}
fn implementation_acceptance(v: &Value) -> bool {
    v.is_string() && v.as_str() == Some("not_recorded")
}
fn publication(v: &Value) -> bool {
    v.is_string() && v.as_str() == Some("not_authorized")
}
fn progress_authority(v: &Value) -> Shape {
    closed!(v, "implementation_acceptance" => implementation_acceptance, "domain_acceptance" => implementation_acceptance, "publication" => publication)
}
pub(super) fn build_progress(v: &Value) -> Shape {
    closed!(v, "schema" => schema, "stream_id" => producer_id, "sequence" => revision, "predecessor" => predecessor, "target_release" => target_release, "observed_at" => observed_at, "phase" => producer_id, "interfaces" => interfaces, "finalized_build" => finalized_build_3, "latest_attempt" => latest_attempt, "authority" => progress_authority, "notes" => exclusions)
}
fn schema_2(v: &Value) -> bool {
    v.is_string() && v.as_str() == Some("regen.local-build-pointer/1")
}
fn record(v: &Value) -> bool {
    v.as_str().is_some_and(|s| {
        !s.is_empty()
            && s.chars().count() <= 77
            && (s
                .strip_prefix("records/")
                .and_then(|s| s.strip_suffix(".json"))
                .is_some_and(|s| critx_wire::Sha256Hex::parse(s).is_ok()))
    })
}
pub(super) fn build_pointer(v: &Value) -> Shape {
    closed!(v, "schema" => schema_2, "stream_id" => producer_id, "sequence" => revision, "sha256" => digest, "record" => record)
}
fn revision_2(v: &Value) -> bool {
    v.as_u64()
        .is_some_and(|n| (1..=18446744073709551615).contains(&n))
}
fn active_snapshot_variant(v: &Value) -> Shape {
    closed!(v, "digest" => wire_digest, "revision" => revision_2)
}
fn active_snapshot(v: &Value) -> Shape {
    if v.is_null() {
        Ok(())
    } else {
        active_snapshot_variant(v).shape()
    }
}
fn format_3(v: &Value) -> bool {
    v.as_str() == Some("critx-progress-store/1")
}
fn nullable_wire_digest(v: &Value) -> Shape {
    if v.is_null() {
        Ok(())
    } else {
        wire_digest(v).shape()
    }
}
fn native_id(v: &Value) -> bool {
    (v.as_str().is_some_and(|s| {
        !s.is_empty()
            && s.chars().count() <= 128
            && (s
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b)))
            && !matches!(&s[..], "." | "..")
    })) && !matches!(v.as_str(), Some("." | ".."))
}
fn owners(v: &Value) -> Shape {
    array(v, 0, 4096, true, native_id)
}
fn mission(v: &Value) -> Shape {
    if v.is_null() {
        Ok(())
    } else {
        native_id(v).shape()
    }
}
fn policy(v: &Value) -> Shape {
    closed!(v, "generation" => monotonic_ns, "mission" => mission, "mission_state" => nullable_wire_digest)
}
fn receiver_schema_id(v: &Value) -> bool {
    v.as_str() == Some("critx-progress-state/1")
}
fn sha256(v: &Value) -> bool {
    v.as_str()
        .is_some_and(|s| critx_wire::Sha256Hex::parse(s).is_ok())
}
fn schema_3(v: &Value) -> Shape {
    closed!(v, "id" => receiver_schema_id, "sha256" => sha256)
}
pub(super) fn progress_store_record(v: &Value) -> Shape {
    closed!(v, "active_snapshot" => active_snapshot, "format" => format_3, "manifest" => nullable_wire_digest, "owners" => owners, "policy" => policy, "schema" => schema_3, "store" => native_id)
}
fn bytes_2(v: &Value) -> bool {
    v.as_u64().is_some_and(|n| (0..=536870912).contains(&n))
}
fn artifact_binding(v: &Value) -> Shape {
    closed!(v, "bytes" => bytes_2, "digest" => wire_digest, "format" => format_2, "id" => consumer_id)
}
fn last_gate(v: &Value) -> Shape {
    if v.is_null() {
        Ok(())
    } else {
        artifact_binding(v).shape()
    }
}
fn owners_2(v: &Value) -> Shape {
    array(v, 1, 4096, true, native_id)
}
pub(super) fn receiver_state_record(v: &Value) -> Shape {
    closed!(v, "anchor" => prior_anchor, "continuity_gap_not_verified" => passed, "format" => receiver_schema_id, "last_gate" => last_gate, "mission" => native_id, "owners" => owners_2, "parent" => nullable_wire_digest, "policy_binding" => wire_digest, "policy_generation" => monotonic_ns, "revision" => revision_2, "store" => native_id)
}
fn format_4(v: &Value) -> bool {
    v.as_str() == Some("critx-knowledge-archive/1")
}
fn parents(v: &Value) -> Shape {
    array(v, 0, 8, true, wire_digest)
}
fn kind_2(v: &Value) -> bool {
    matches!(
        v.as_str(),
        Some("observation" | "convention" | "question" | "decision_reference")
    )
}
fn title(v: &Value) -> bool {
    v.as_str()
        .is_some_and(|s| !s.is_empty() && s.chars().count() <= 512)
}
fn ref_2(v: &Value) -> bool {
    v.as_str().is_some_and(|s| {
        !s.is_empty()
            && s.chars().count() <= 256
            && (s
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_.:/@+=-".contains(&b)))
    })
}
fn sources_item(v: &Value) -> Shape {
    closed!(v, "reference" => ref_2, "digest" => wire_digest)
}
fn sources(v: &Value) -> Shape {
    array(v, 0, 256, false, sources_item)
}
fn sensitivity(v: &Value) -> bool {
    matches!(v.as_str(), Some("repository" | "restricted"))
}
fn validity(v: &Value) -> Shape {
    closed!(v, "not_before" => monotonic_ns, "expires" => monotonic_ns, "revoked" => passed)
}
fn kind_3(v: &Value) -> bool {
    v.as_str() == Some("held")
}
fn body_variant(v: &Value) -> Shape {
    closed!(v, "kind" => kind_3, "digest" => wire_digest)
}
fn kind_4(v: &Value) -> bool {
    v.as_str() == Some("external")
}
fn body_variant_2(v: &Value) -> Shape {
    closed!(v, "kind" => kind_4, "reference" => ref_2, "digest" => wire_digest)
}
fn body(v: &Value) -> Shape {
    match v.get("kind") {
        Some(tag) if kind_3(tag) => body_variant(v),
        Some(tag) if kind_4(tag) => body_variant_2(v),
        _ => Err("/kind".into()),
    }
}
pub(super) fn entry(v: &Value) -> Shape {
    closed!(v, "id" => native_id, "revision" => revision_2, "parents" => parents, "kind" => kind_2, "title" => title, "author" => native_id, "created" => monotonic_ns, "changed" => monotonic_ns, "sources" => sources, "sensitivity" => sensitivity, "validity" => validity, "body" => body, "supersedes" => nullable_wire_digest, "restored_from" => nullable_wire_digest)
}
fn revisions(v: &Value) -> Shape {
    map(v, 1, 4096, |s| critx_wire::Digest::parse(s).is_ok(), entry)
}
fn content_value(v: &Value) -> bool {
    v.as_str().is_some_and(|s| s.chars().count() <= 1048576)
}
fn content(v: &Value) -> Shape {
    map(
        v,
        0,
        4096,
        |s| critx_wire::Digest::parse(s).is_ok(),
        content_value,
    )
}
pub(super) fn archive_record(v: &Value) -> Shape {
    closed!(v, "format" => format_4, "entry" => native_id, "restricted" => passed, "revisions" => revisions, "content" => content)
}
fn mode(v: &Value) -> bool {
    v.as_str() == Some("pinned")
}
fn mode_variant(v: &Value) -> Shape {
    closed!(v, "mode" => mode, "snapshot" => wire_digest)
}
fn mode_2(v: &Value) -> bool {
    v.as_str() == Some("live")
}
fn mode_variant_2(v: &Value) -> Shape {
    closed!(v, "mode" => mode_2)
}
fn mode_3(v: &Value) -> Shape {
    match v.get("mode") {
        Some(tag) if mode(tag) => mode_variant(v),
        Some(tag) if mode_2(tag) => mode_variant_2(v),
        _ => Err("/mode".into()),
    }
}
pub(super) fn attachment_record(v: &Value) -> Shape {
    closed!(v, "store" => native_id, "owner" => native_id, "required" => passed, "read" => passed, "write" => passed, "disclose" => passed, "allowed_entries" => owners, "mode" => mode_3)
}
fn format_5(v: &Value) -> bool {
    v.as_str() == Some("critx-effect-observation/2")
}
fn bounded_name(v: &Value) -> bool {
    v.as_str()
        .is_some_and(|s| !s.is_empty() && s.chars().count() <= 128)
}
fn artifact(v: &Value) -> Shape {
    closed!(v, "id" => bounded_name, "digest" => wire_digest, "bytes" => revision_2, "format" => bounded_name)
}
fn delivery(v: &Value) -> bool {
    v.as_u64().is_some_and(|n| (1..=128).contains(&n))
}
fn actor(v: &Value) -> Shape {
    closed!(v, "principal" => bounded_name, "issuer" => bounded_name, "authentication_binding" => wire_digest, "authority_binding" => wire_digest, "policy_generation" => monotonic_ns)
}
fn kind_5(v: &Value) -> bool {
    matches!(v.as_str(), Some("handler" | "reconciler"))
}
fn mechanism_variant(v: &Value) -> Shape {
    closed!(v, "kind" => kind_5, "capability" => artifact)
}
fn kind_6(v: &Value) -> bool {
    v.as_str() == Some("engine_admission_hold")
}
fn mechanism_variant_2(v: &Value) -> Shape {
    closed!(v, "kind" => kind_6)
}
fn mechanism(v: &Value) -> Shape {
    match v.get("kind") {
        Some(tag) if kind_5(tag) => mechanism_variant(v),
        Some(tag) if kind_6(tag) => mechanism_variant_2(v),
        _ => Err("/kind".into()),
    }
}
fn kind_7(v: &Value) -> bool {
    v.as_str() == Some("failed")
}
fn kind_8(v: &Value) -> bool {
    v.as_str() == Some("process")
}
fn process_id(v: &Value) -> bool {
    v.as_u64().is_some_and(|n| (1..=4294967295).contains(&n))
}
fn adapter_variant(v: &Value) -> Shape {
    closed!(v, "kind" => kind_8, "process_id" => process_id)
}
fn kind_9(v: &Value) -> bool {
    v.as_str() == Some("native_task")
}
fn adapter_variant_2(v: &Value) -> Shape {
    closed!(v, "kind" => kind_9, "task" => bounded_name)
}
fn adapter(v: &Value) -> Shape {
    match v.get("kind") {
        Some(tag) if kind_8(tag) => adapter_variant(v),
        Some(tag) if kind_9(tag) => adapter_variant_2(v),
        _ => Err("/kind".into()),
    }
}
fn failure(v: &Value) -> bool {
    matches!(
        v.as_str(),
        Some("handler_failed" | "effect_rejected" | "result_rejected")
    )
}
fn evidence_variant(v: &Value) -> Shape {
    closed!(v, "kind" => kind_7, "adapter" => adapter, "failure" => failure)
}
fn kind_10(v: &Value) -> bool {
    v.as_str() == Some("unknown")
}
fn reason(v: &Value) -> bool {
    matches!(
        v.as_str(),
        Some("acknowledgement_lost" | "native_state_unavailable" | "deadline_elapsed")
    )
}
fn evidence_variant_2(v: &Value) -> Shape {
    closed!(v, "kind" => kind_10, "adapter" => adapter, "reason" => reason)
}
fn kind_11(v: &Value) -> bool {
    v.as_str() == Some("stopped")
}
fn status(v: &Value) -> bool {
    v.as_str() == Some("original_effect_terminated")
}
fn evidence_variant_3(v: &Value) -> Shape {
    closed!(v, "kind" => kind_11, "adapter" => adapter, "status" => status)
}
fn kind_12(v: &Value) -> bool {
    v.as_str() == Some("no_effect")
}
fn justification(v: &Value) -> bool {
    matches!(
        v.as_str(),
        Some("original_task_never_started" | "native_effect_absent")
    )
}
fn evidence_variant_4(v: &Value) -> Shape {
    closed!(v, "kind" => kind_12, "adapter" => adapter, "justification" => justification)
}
fn kind_13(v: &Value) -> bool {
    v.as_str() == Some("admission_hold")
}
fn mechanism_2(v: &Value) -> bool {
    v.as_str() == Some("registered_handler_never_invoked")
}
fn evidence_variant_5(v: &Value) -> Shape {
    closed!(v, "kind" => kind_13, "mechanism" => mechanism_2)
}
fn evidence_2(v: &Value) -> Shape {
    match v.get("kind") {
        Some(tag) if kind_7(tag) => evidence_variant(v),
        Some(tag) if kind_10(tag) => evidence_variant_2(v),
        Some(tag) if kind_11(tag) => evidence_variant_3(v),
        Some(tag) if kind_12(tag) => evidence_variant_4(v),
        Some(tag) if kind_13(tag) => evidence_variant_5(v),
        _ => Err("/kind".into()),
    }
}
fn sources_2(v: &Value) -> Shape {
    array(v, 1, 32, true, artifact)
}
pub(super) fn effect_observation_record(v: &Value) -> Shape {
    closed!(v, "format" => format_5, "plan" => artifact, "attempt" => bounded_name, "check" => runtime_identifier, "activity" => bounded_name, "effect" => bounded_name, "definition" => artifact, "capability" => artifact, "delivery" => delivery, "admitted_fence" => revision_2, "current_fence" => revision_2, "atomic_deadline_ms" => revision_2, "observed_at_ms" => revision_2, "observer" => actor, "mechanism" => mechanism, "evidence" => evidence_2, "sources" => sources_2)
}
fn format_6(v: &Value) -> bool {
    v.as_str() == Some("critx-execution-store/2")
}
fn execution_schema_id(v: &Value) -> bool {
    matches!(v.as_str(), Some("critx-execution-ledger/2"))
}
fn schema_4(v: &Value) -> Shape {
    closed!(v, "id" => execution_schema_id, "sha256" => sha256)
}
fn active_snapshot_variant_2(v: &Value) -> Shape {
    closed!(v, "revision" => revision_2, "digest" => wire_digest)
}
fn active_snapshot_2(v: &Value) -> Shape {
    if v.is_null() {
        Ok(())
    } else {
        active_snapshot_variant_2(v).shape()
    }
}
pub(super) fn execution_manifest_record(v: &Value) -> Shape {
    closed!(v, "format" => format_6, "store" => native_id, "owners" => owners, "policy" => policy, "schema" => schema_4, "active_snapshot" => active_snapshot_2, "manifest" => nullable_wire_digest)
}
fn format_7(v: &Value) -> bool {
    v.as_str() == Some("critx-execution-ledger/2")
}
fn runtime_identifier(v: &Value) -> bool {
    v.as_str().is_some_and(|s| {
        !s.is_empty() && s.chars().count() <= 128 && (!s.bytes().any(|b| b < 32 || b == 127))
    })
}
fn provider_identity(v: &Value) -> Shape {
    closed!(v, "implementation" => runtime_identifier, "version" => runtime_identifier, "namespace" => runtime_identifier, "binding" => wire_digest)
}
fn count(v: &Value) -> bool {
    v.as_u64()
        .is_some_and(|n| (0..=9007199254740991).contains(&n))
}
fn action(v: &Value) -> bool {
    matches!(
        v.as_str(),
        Some("govern" | "request_execution" | "external_operation" | "review")
    )
}
fn last_scope(v: &Value) -> Shape {
    closed!(v, "mission" => runtime_identifier, "resource" => runtime_identifier, "action" => action, "destination" => runtime_identifier, "artifact" => nullable_wire_digest)
}
fn artifact_binding_2(v: &Value) -> Shape {
    closed!(v, "id" => runtime_identifier, "format" => runtime_identifier, "digest" => wire_digest, "bytes" => bytes_2)
}
fn delegates(v: &Value) -> Shape {
    array(v, 0, 256, true, runtime_identifier)
}
fn gates(v: &Value) -> Shape {
    array(v, 0, 1024, false, artifact_binding_2)
}
fn authority_requirements(v: &Value) -> Shape {
    closed!(v, "mission" => runtime_identifier, "principal" => runtime_identifier, "delegates" => delegates, "issuer" => runtime_identifier, "scope" => wire_digest, "policy" => artifact_binding_2, "gates" => gates, "expires_at_ms" => count)
}
fn actor_observation(v: &Value) -> Shape {
    closed!(v, "principal" => runtime_identifier, "issuer" => runtime_identifier, "authentication_binding" => wire_digest, "authority_binding" => wire_digest, "policy_generation" => count)
}
fn execution_state(v: &Value) -> bool {
    v.is_string()
        && matches!(
            v.as_str(),
            Some(
                "reserved"
                    | "admitted"
                    | "running"
                    | "pause_requested"
                    | "paused"
                    | "cancel_requested"
                    | "settling"
                    | "succeeded"
                    | "failed"
                    | "cancelled"
                    | "skipped"
                    | "unknown"
            )
        )
}
fn maximum_parallel(v: &Value) -> bool {
    v.as_u64().is_some_and(|n| (1..=64).contains(&n))
}
fn remaining_reservations(v: &Value) -> bool {
    v.as_u64().is_some_and(|n| (0..=4096).contains(&n))
}
fn dependencies(v: &Value) -> Shape {
    array(v, 0, 256, false, runtime_identifier)
}
fn effect_class(v: &Value) -> bool {
    v.is_string()
        && matches!(
            v.as_str(),
            Some("pure" | "owned_workspace" | "external" | "physical")
        )
}
fn retry_strategy(v: &Value) -> bool {
    v.is_string()
        && matches!(
            v.as_str(),
            Some("never" | "pure_recompute" | "idempotent" | "reconcile_first")
        )
}
fn reconciliation_capability(v: &Value) -> Shape {
    if v.is_null() {
        Ok(())
    } else {
        artifact_binding_2(v).shape()
    }
}
fn retry_policy(v: &Value) -> Shape {
    closed!(v, "maximum_deliveries" => delivery, "strategy" => retry_strategy, "reconciliation_capability" => reconciliation_capability)
}
fn wall_ms(v: &Value) -> bool {
    v.as_u64().is_some_and(|n| (1..=600000).contains(&n))
}
fn memory_bytes(v: &Value) -> bool {
    v.as_u64().is_some_and(|n| (1..=2147483648).contains(&n))
}
fn scratch_bytes(v: &Value) -> bool {
    v.as_u64().is_some_and(|n| (1..=4294967296).contains(&n))
}
fn output_bytes(v: &Value) -> bool {
    v.as_u64().is_some_and(|n| (1..=536870912).contains(&n))
}
fn log_bytes(v: &Value) -> bool {
    v.as_u64().is_some_and(|n| (1..=33554432).contains(&n))
}
fn cancel_grace_ms(v: &Value) -> bool {
    v.as_u64().is_some_and(|n| (1..=5000).contains(&n))
}
fn execution_limits(v: &Value) -> Shape {
    closed!(v, "wall_ms" => wall_ms, "cpu_ms" => wall_ms, "memory_bytes" => memory_bytes, "processes" => maximum_parallel, "scratch_bytes" => scratch_bytes, "output_bytes" => output_bytes, "log_bytes" => log_bytes, "cancel_grace_ms" => cancel_grace_ms)
}
fn delivery_2(v: &Value) -> bool {
    v.as_u64().is_some_and(|n| (0..=128).contains(&n))
}
fn owner(v: &Value) -> Shape {
    if v.is_null() {
        Ok(())
    } else {
        runtime_identifier(v).shape()
    }
}
fn observer(v: &Value) -> Shape {
    if v.is_null() {
        Ok(())
    } else {
        actor_observation(v).shape()
    }
}
fn reconciliation_observations(v: &Value) -> bool {
    v.as_u64().is_some_and(|n| (0..=8).contains(&n))
}
fn started_at_ms(v: &Value) -> Shape {
    if v.is_null() {
        Ok(())
    } else {
        count(v).shape()
    }
}
fn reconciliation_state(v: &Value) -> bool {
    v.is_string()
        && matches!(
            v.as_str(),
            Some("not_required" | "required" | "in_progress" | "resolved" | "unknown")
        )
}
fn dispatch_stage(v: &Value) -> Shape {
    closed!(v,
        "activity" => runtime_identifier, "effect" => runtime_identifier,
        "cell_id" => runtime_identifier, "stage_id" => runtime_identifier,
        "run_id" => runtime_identifier, "target" => runtime_identifier,
        "operation" => decoded::<crate::runtime::Operation>, "class" => decoded::<crate::runtime::ActivityClass>,
        "role" => decoded::<critx_protocol::Role>, "dispatch_basis" => decoded::<Option<critx_wire::RecordRef>>,
        "selection" => decoded::<critx_protocol::Selection>, "definition" => decoded::<critx_wire::Bytes>,
        "capability" => artifact_binding_2, "dependencies" => dependencies,
        "effect_class" => effect_class, "limits" => execution_limits, "retry" => retry_policy,
        "capability_parallel" => maximum_parallel)
}
fn dispatch(v: &Value) -> Shape {
    closed!(v,
        "attempt" => runtime_identifier, "request" => runtime_identifier, "operation_id" => runtime_identifier,
        "ledger" => runtime_identifier, "provider" => provider_identity, "registry" => artifact_binding_2,
        "authority" => authority_requirements, "semantic_preferences" => wire_digest, "executor" => runtime_identifier,
        "profile" => runtime_identifier, "maximum_parallel" => maximum_parallel, "limits" => execution_limits,
        "created_at_ms" => monotonic_ns, "expires_at_ms" => monotonic_ns,
        "stages" => |v| array(v, 1, crate::runtime::MAX_CHECKS, false, dispatch_stage))
}
fn dispatch_view(v: &Value) -> Shape {
    if v.as_str() == Some("Delivery") {
        return Ok(());
    }
    map(
        v,
        1,
        1,
        |k| matches!(k, "Baseline" | "Attempt" | "AttemptInputs"),
        decoded::<critx_wire::Key>,
    )
}
fn dispatch_rows(v: &Value) -> Shape {
    closed!(v, "view" => dispatch_view, "files" => |v| array(v, 0, crate::runtime::MAX_ARTIFACTS, false, decoded::<critx_wire::Bytes>))
}
pub(super) fn dispatch_record(v: &Value) -> Shape {
    let refs = |v: &Value| {
        array(
            v,
            0,
            crate::records::MAX_ENTITIES,
            false,
            decoded::<critx_wire::RecordRef>,
        )
    };
    closed!(v, "format" => |v: &Value| v.as_str() == Some(crate::records::DISPATCH_SCHEMA_ID),
        "plan" => artifact_binding_2, "dispatch" => dispatch,
        "sets" => |v| array(v, 1, crate::runtime::MAX_ARTIFACTS, false, dispatch_rows),
        "other_verdicts" => refs, "other_plans" => refs, "other_decisions" => refs)
}
fn activity_record(v: &Value) -> Shape {
    closed!(v, "selection"=>decoded::<critx_protocol::Selection>, "role"=>|v:&Value|matches!(v.as_str(),Some("build"|"verify")),"dispatch_basis"=>|v:&Value| if v.is_null(){Ok(())}else{decoded::<critx_wire::RecordRef>(v)},"target"=>runtime_identifier,"cell_id"=>runtime_identifier,"run_id"=>runtime_identifier,"check"=>runtime_identifier,"activity"=>runtime_identifier,"effect"=>runtime_identifier,"definition"=>artifact_binding_2,"capability"=>artifact_binding_2,"dependencies"=>dependencies,"effect_class"=>effect_class,"retry"=>retry_policy,"limits"=>execution_limits,"capability_parallel"=>maximum_parallel,"state"=>execution_state,"delivery"=>delivery_2,"fence"=>count,"admitted_fence"=>count,"owner"=>owner,"request"=>owner,"authority_binding"=>nullable_wire_digest,"observer"=>observer,"reconciliation_observations"=>reconciliation_observations,"stop_observed"=>passed,"started_at_ms"=>started_at_ms,"completed_at_ms"=>started_at_ms,"atomic_deadline_ms"=>started_at_ms,"lease_expires_at_ms"=>started_at_ms,"reconciliation"=>reconciliation_state,"result"=>reconciliation_capability,"last_observation"=>reconciliation_capability)
}
fn activities(v: &Value) -> Shape {
    map(
        v,
        1,
        256,
        |s| !s.is_empty() && s.chars().count() <= 128 && (!s.bytes().any(|b| b < 32 || b == 127)),
        activity_record,
    )
}
fn control_action(v: &Value) -> bool {
    v.is_string() && matches!(v.as_str(), Some("pause" | "resume" | "cancel"))
}
fn control_receipt(v: &Value) -> Shape {
    closed!(v, "request" => runtime_identifier, "action" => control_action, "binding" => wire_digest, "requested" => passed, "applied" => passed, "reconciled" => passed, "observed_stop" => passed, "time_ms" => count)
}
fn controls(v: &Value) -> Shape {
    map(
        v,
        0,
        32,
        |s| !s.is_empty() && s.chars().count() <= 128 && (!s.bytes().any(|b| b < 32 || b == 127)),
        control_receipt,
    )
}
fn operation_record(v: &Value) -> Shape {
    closed!(v, "dispatch" => wire_digest, "retained_inputs" => gates, "attempt" => runtime_identifier, "request" => runtime_identifier, "operation_id" => runtime_identifier, "plan" => artifact_binding_2, "semantic_preferences" => wire_digest, "registry" => artifact_binding_2, "authority" => authority_requirements, "actor" => actor_observation, "state" => execution_state, "cancellation_latched" => passed, "pause_latched" => passed, "cancellation_targets" => delegates, "maximum_parallel" => maximum_parallel, "deadline_ms" => count, "remaining_reservations" => remaining_reservations, "activities" => activities, "controls" => controls, "receipt" => reconciliation_capability, "admitted_at_ms" => count)
}
fn operations(v: &Value) -> Shape {
    map(
        v,
        0,
        64,
        |s| !s.is_empty() && s.chars().count() <= 128 && (!s.bytes().any(|b| b < 32 || b == 127)),
        operation_record,
    )
}
pub(super) fn execution_record(v: &Value) -> Shape {
    closed!(v, "format" => format_7, "store" => runtime_identifier, "mission" => runtime_identifier, "provider" => provider_identity, "revision" => revision, "parent" => nullable_wire_digest, "next_fence" => count, "last_request" => runtime_identifier, "intent" => wire_digest, "last_scope" => last_scope, "operations" => operations)
}
fn format_8(v: &Value) -> bool {
    v.as_str() == Some("critx-knowledge/1")
}
fn inventory(v: &Value) -> Shape {
    map(
        v,
        0,
        4096,
        |s| {
            !s.is_empty()
                && s.chars().count() <= 128
                && (s
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b)))
                && !matches!(&s[..], "." | "..")
        },
        wire_digest,
    )
}
fn reason_2(v: &Value) -> bool {
    v.as_str()
        .is_some_and(|s| !s.is_empty() && s.chars().count() <= 2048)
}
fn tombstone(v: &Value) -> Shape {
    closed!(v, "entry" => native_id, "revision" => revision_2, "prior" => wire_digest, "archive" => wire_digest, "actor" => native_id, "reason" => reason_2, "time" => monotonic_ns, "policy_generation" => monotonic_ns, "request" => native_id)
}
fn tombstones(v: &Value) -> Shape {
    map(
        v,
        0,
        4096,
        |s| {
            !s.is_empty()
                && s.chars().count() <= 128
                && (s
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b)))
                && !matches!(&s[..], "." | "..")
        },
        tombstone,
    )
}
pub(super) fn knowledge_record(v: &Value) -> Shape {
    closed!(v, "format" => format_8, "store" => native_id, "revision" => revision_2, "mission" => native_id, "parent" => nullable_wire_digest, "owners" => owners_2, "policy_generation" => monotonic_ns, "tombstone_generation" => monotonic_ns, "active" => inventory, "restored" => inventory, "tombstones" => tombstones, "indexed" => passed, "readonly_history" => passed)
}
fn format_9(v: &Value) -> bool {
    v.as_str() == Some("critx-state-store/2")
}
fn store_schema_id(v: &Value) -> bool {
    matches!(
        v.as_str(),
        Some(
            "critx-state/1"
                | "critx-knowledge/1"
                | "critx-native-review-state/2"
                | "critx-native-review-model/1"
        )
    )
}
fn schema_5(v: &Value) -> Shape {
    closed!(v, "id" => store_schema_id, "sha256" => sha256)
}
pub(super) fn manifest_record(v: &Value) -> Shape {
    closed!(v, "format" => format_9, "store" => native_id, "owners" => owners, "policy" => policy, "schema" => schema_5, "active_snapshot" => active_snapshot_2, "manifest" => nullable_wire_digest)
}
fn format_10(v: &Value) -> bool {
    v.as_str() == Some("critx-state/1")
}
fn kind_14(v: &Value) -> bool {
    matches!(v.as_str(), Some("human" | "agent" | "service"))
}
fn principal(v: &Value) -> Shape {
    closed!(v, "id" => native_id, "kind" => kind_14, "human" => mission, "active" => passed, "generation" => monotonic_ns)
}
fn principals(v: &Value) -> Shape {
    map(
        v,
        0,
        4096,
        |s| {
            !s.is_empty()
                && s.chars().count() <= 128
                && (s
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b)))
                && !matches!(&s[..], "." | "..")
        },
        principal,
    )
}
fn role(v: &Value) -> Shape {
    closed!(v, "id" => native_id, "generation" => monotonic_ns)
}
fn roles(v: &Value) -> Shape {
    map(
        v,
        0,
        4096,
        |s| {
            !s.is_empty()
                && s.chars().count() <= 128
                && (s
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b)))
                && !matches!(&s[..], "." | "..")
        },
        role,
    )
}
fn membership(v: &Value) -> Shape {
    closed!(v, "principal" => native_id, "roles" => owners, "validity" => validity)
}
fn memberships(v: &Value) -> Shape {
    map(
        v,
        0,
        4096,
        |s| {
            !s.is_empty()
                && s.chars().count() <= 128
                && (s
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b)))
                && !matches!(&s[..], "." | "..")
        },
        membership,
    )
}
fn kind_15(v: &Value) -> bool {
    matches!(v.as_str(), Some("principal" | "role"))
}
fn subject(v: &Value) -> Shape {
    closed!(v, "kind" => kind_15, "id" => native_id)
}
fn action_2(v: &Value) -> bool {
    matches!(
        v.as_str(),
        Some(
            "read"
                | "archive_read"
                | "curate"
                | "purge"
                | "restore"
                | "review"
                | "domain_accept"
                | "request_execution"
                | "external_operation"
                | "govern"
                | "disclose"
        )
    )
}
fn nullable_ref(v: &Value) -> Shape {
    if v.is_null() {
        Ok(())
    } else {
        ref_2(v).shape()
    }
}
fn scope(v: &Value) -> Shape {
    closed!(v, "mission" => native_id, "resource" => ref_2, "action" => action_2, "destination" => nullable_ref, "artifact" => nullable_wire_digest)
}
fn effect(v: &Value) -> bool {
    matches!(v.as_str(), Some("allow" | "deny"))
}
fn grant(v: &Value) -> Shape {
    closed!(v, "id" => native_id, "issuer" => native_id, "subject" => subject, "scope" => scope, "effect" => effect, "validity" => validity, "policy_generation" => monotonic_ns, "entity_generation" => monotonic_ns)
}
fn grants(v: &Value) -> Shape {
    map(
        v,
        0,
        4096,
        |s| {
            !s.is_empty()
                && s.chars().count() <= 128
                && (s
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b)))
                && !matches!(&s[..], "." | "..")
        },
        grant,
    )
}
fn kind_16(v: &Value) -> bool {
    v.as_str() == Some("principal")
}
fn selector_variant(v: &Value) -> Shape {
    closed!(v, "kind" => kind_16, "id" => native_id)
}
fn kind_17(v: &Value) -> bool {
    v.as_str() == Some("role")
}
fn distinct_humans(v: &Value) -> bool {
    v.as_u64().is_some_and(|n| (1..=65535).contains(&n))
}
fn selector_variant_2(v: &Value) -> Shape {
    closed!(v, "kind" => kind_17, "id" => native_id, "distinct_humans" => distinct_humans)
}
fn kind_18(v: &Value) -> bool {
    matches!(v.as_str(), Some("all" | "any"))
}
fn clauses(v: &Value) -> Shape {
    array(v, 1, 32, false, selector)
}
fn selector_variant_3(v: &Value) -> Shape {
    closed!(v, "kind" => kind_18, "clauses" => clauses)
}
fn selector(v: &Value) -> Shape {
    match v.get("kind") {
        Some(tag) if kind_16(tag) => selector_variant(v),
        Some(tag) if kind_17(tag) => selector_variant_2(v),
        Some(tag) if kind_18(tag) => selector_variant_3(v),
        _ => Err("/kind".into()),
    }
}
fn binding_3(v: &Value) -> Shape {
    closed!(v, "mission_revision" => monotonic_ns, "artifact" => wire_digest, "action" => action_2, "destination" => nullable_ref, "policy_generation" => monotonic_ns, "entity_generation" => monotonic_ns)
}
fn gate(v: &Value) -> Shape {
    closed!(v, "id" => native_id, "selector" => selector, "binding" => binding_3, "author" => native_id, "separate_author" => passed, "require_ai_evidence" => passed)
}
fn gates_2(v: &Value) -> Shape {
    map(
        v,
        0,
        4096,
        |s| {
            !s.is_empty()
                && s.chars().count() <= 128
                && (s
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b)))
                && !matches!(&s[..], "." | "..")
        },
        gate,
    )
}
pub(super) fn mission_record(v: &Value) -> Shape {
    closed!(v, "format" => format_10, "id" => native_id, "revision" => revision_2, "team" => passed, "policy_generation" => monotonic_ns, "entity_generation" => monotonic_ns, "principals" => principals, "roles" => roles, "memberships" => memberships, "grants" => grants, "gates" => gates_2)
}
fn format_11(v: &Value) -> bool {
    v.as_str() == Some("critx-state-receipt/1")
}
pub(super) fn receipt_record(v: &Value) -> Shape {
    closed!(v, "format" => format_11, "store" => native_id, "request" => native_id, "binding" => wire_digest, "previous" => active_snapshot_2, "head" => active_snapshot_variant_2)
}
fn format_12(v: &Value) -> bool {
    v.as_str() == Some("critx-native-review-state/2")
}
fn kind_19(v: &Value) -> bool {
    v.as_str() == Some(critx_protocol::review::FORMAT)
}
fn action_3(v: &Value) -> bool {
    v.as_str() == Some("review")
}
fn binding_4(v: &Value) -> Shape {
    closed!(v, "mission_revision" => monotonic_ns, "artifact" => wire_digest, "action" => action_3, "destination" => nullable_ref, "policy_generation" => monotonic_ns, "entity_generation" => monotonic_ns)
}
fn context(v: &Value) -> Shape {
    map(
        v,
        0,
        16,
        |s| {
            !s.is_empty()
                && s.chars().count() <= 128
                && (s
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b)))
                && !matches!(&s[..], "." | "..")
        },
        wire_digest,
    )
}
fn decision(v: &Value) -> Shape {
    closed!(v, "request" => native_id, "actor" => native_id, "kind" => kind_19, "record" => wire_digest, "binding" => binding_4, "context" => context, "evaluator" => wire_digest, "configuration" => wire_digest, "admitted" => monotonic_ns, "expires" => monotonic_ns)
}
fn decisions(v: &Value) -> Shape {
    map(
        v,
        0,
        4096,
        |s| {
            !s.is_empty()
                && s.chars().count() <= 128
                && (s
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b)))
                && !matches!(&s[..], "." | "..")
        },
        decision,
    )
}
pub(super) fn review_record(v: &Value) -> Shape {
    closed!(v, "format" => format_12, "id" => native_id, "revision" => revision_2, "parent" => nullable_wire_digest, "policy_generation" => monotonic_ns, "entity_generation" => monotonic_ns, "decisions" => decisions)
}
