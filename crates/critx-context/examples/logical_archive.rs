//! Run: cargo run -p critx-context --example logical_archive --no-default-features
//! All data is synthetic and owned in memory. No live session or filesystem input.
use critx_context::*;
use serde_json::json;

fn inspect_and_fold(archive: &mut Archive<MemoryStorage>, reference: &CaptureRef) -> Result<()> {
    let first = archive.read_range(reference, 0, 16)?;
    println!(
        "authenticated range={} bytes, next={:?}",
        first.bytes.len(),
        first.next_offset
    );
    let mut source = archive.begin_source_verification(reference)?;
    loop {
        let progress = archive.verify_source_step(&mut source, 1)?;
        if let Some(evidence) = progress.complete {
            println!(
                "whole source verified: {} bytes {}",
                evidence.checked_bytes(),
                evidence.capture().raw_sha256
            );
            break;
        }
    }
    let original = archive.project(reference, None)?;
    let view = fold::project(archive, original.messages, 4096, true)?;
    let folded = view.folds.first().ok_or(Error::Capture)?;
    let resolved = archive.resolve(&folded.manifest)?;
    println!(
        "fold={} messages; original={} messages",
        resolved.messages, reference.messages
    );
    Ok(())
}

fn main() -> Result<()> {
    let scope = Scope {
        installation: "example-installation".into(),
        subject: ScopeKind::Session("synthetic-session".into()),
    };
    let mut archive = Archive::create(
        MemoryStorage::new(),
        Binding::writable(scope.clone(), "capture-binding".into())?,
    )?;
    let captured = CanonicalCapture::from_messages(&[
        json!({"role":"user", "content":"Synthetic hello €"}),
        json!({"role":"user", "content":"Which clock?"}),
        json!({"role":"assistant", "stopReason":"stop", "content":[{"type":"text","text":"Monotonic"}]}),
        json!({"role":"user", "content":"Recent"}),
        json!({"role":"user", "content":"Current"}),
    ])?;
    let reference = archive.capture(&captured)?;
    let status = archive.status(None, 1)?;
    println!(
        "captures={} status_is_whole_verification={}",
        status.total_captures, status.whole_archive_verified
    );
    inspect_and_fold(&mut archive, &reference)?;
    let receipt = CurationReceipt {
        scope: scope.clone(),
        capture: reference.clone(),
        excluded_messages: vec![0],
        reason: "Synthetic user exclusion".into(),
    };
    let receipt_id = archive.record_curation(&receipt)?;
    println!(
        "projection={} messages; raw={} bytes",
        archive.project(&reference, Some(&receipt))?.messages.len(),
        captured.bytes().len()
    );
    let bundle = archive.export(
        &TransferSelection {
            captures: vec![reference.clone()],
            curation_receipts: vec![receipt_id],
            missing: MissingDisposition::Reject,
        },
        &ExportGrant {
            source_binding: archive.binding().id()?,
            authorized_scope: scope,
            exporter: "synthetic-owner".into(),
            max_bytes: MAX_TRANSFER_BYTES,
            max_objects: MAX_TRANSFER_OBJECTS,
        },
    )?;
    // A real host obtains this exact trust pin and grant through its own authorization surface.
    let grant = ImportGrant {
        trusted_manifest_sha256: bundle.manifest_sha256(),
        expected_source_binding: archive.binding().id()?,
        expected_exporter: "synthetic-owner".into(),
        target_scope: Scope {
            installation: "recovery-installation".into(),
            subject: ScopeKind::Mission("synthetic-mission".into()),
        },
        new_binding_nonce: "recovery-binding".into(),
        allow_recorded_missing: false,
        max_bytes: MAX_TRANSFER_BYTES,
        max_objects: MAX_TRANSFER_OBJECTS,
    };
    let mut recovered = Archive::import(MemoryStorage::new(), &bundle, &grant)?;
    if recovered.read_range(&reference, 0, MAX_RANGE_BYTES)?.bytes != captured.bytes() {
        return Err(Error::Integrity);
    }
    if !matches!(recovered.capture(&captured), Err(Error::ReadOnly)) {
        return Err(Error::Binding);
    }
    println!(
        "recovered binding={} mode={:?}",
        recovered.binding().id()?,
        recovered.binding().mode
    );
    let mut whole = recovered.begin_archive_verification()?;
    loop {
        if let Some(evidence) = recovered.verify_archive_step(&mut whole, 1)?.complete {
            println!(
                "explicit whole archive verification: {} captures",
                evidence.captures()
            );
            break;
        }
    }
    Ok(())
}
