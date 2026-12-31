//! Typed payloads retain the identity of their supplied envelope bytes.
#[derive(Debug)]
pub struct StructurallyValidatedNative {
    pub envelope: critx_wire::NativeEnvelope,
    pub raw_sha256: critx_wire::Digest,
}
