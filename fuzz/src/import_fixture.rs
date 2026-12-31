use critx_context::*;
use critx_wire::{canonical_json_bytes, sha256_hex};
use serde_json::json;

fn object(kind: ObjectKind, bytes: Vec<u8>) -> TransferObject {
    TransferObject {
        identity: ObjectIdentity {
            kind,
            bytes: bytes.len(),
            sha256: sha256_hex(&bytes).to_string(),
        },
        bytes,
    }
}

// Mutate one body verbatim. Construct its dependents in order so the receiver,
// not the harness, decodes the selected manifest, receipt or message bytes.
pub fn bundle(mode: u8, body: &[u8]) -> Result<(TransferManifest, TransferBundle)> {
    let scope = Scope {
        installation: "fixture".into(),
        subject: ScopeKind::Session("one".into()),
    };
    let source = Binding::writable(scope.clone(), "first".into())?;
    let chunk = object(
        ObjectKind::Chunk,
        if mode == b'C' {
            body
        } else {
            br#"[{"role":"user"}]"#
        }
        .to_vec(),
    );
    // One chunk containing one message; other counts and topologies remain raw inputs.
    let manifest = object(
        ObjectKind::Manifest,
        if mode == b'M' {
            body.to_vec()
        } else {
            canonical_json_bytes(&json!({
                "format": "critx.context.capture/1", "origin": scope,
                "bytes": chunk.identity.bytes, "messages": 1, "raw_sha256": chunk.identity.sha256,
                "chunks": [{"id": chunk.identity.sha256, "bytes": chunk.identity.bytes}]
            }))?
        },
    );
    let capture = CaptureRef {
        bytes: chunk.identity.bytes,
        messages: 1,
        raw_sha256: chunk.identity.sha256.clone(),
        manifest: manifest.identity.sha256.clone(),
    };
    let receipt = object(
        ObjectKind::Curation,
        if mode == b'R' {
            body.to_vec()
        } else {
            canonical_json_bytes(&CurationReceipt {
                scope,
                capture: capture.clone(),
                excluded_messages: vec![0],
                reason: "fixture".into(),
            })?
        },
    );
    let m = TransferManifest {
        format: "critx.context.transfer/1".into(),
        source_binding_sha256: source.id()?,
        source,
        exporter: "fixture".into(),
        captures: vec![capture],
        curation_receipts: vec![receipt.identity.sha256.clone()],
        missing_captures: vec![],
        missing_receipts: vec![],
        missing_disposition: MissingDisposition::Reject,
        objects: vec![
            manifest.identity.clone(),
            chunk.identity.clone(),
            receipt.identity.clone(),
        ],
    };
    let bundle = TransferBundle {
        manifest_bytes: canonical_json_bytes(&m)?,
        objects: vec![manifest, chunk, receipt],
    };
    Ok((m, bundle))
}
