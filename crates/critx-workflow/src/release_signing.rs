// SPDX-License-Identifier: Apache-2.0
//! Explicit post-production CMS and OpenPGP signing. No renderer, discovery, or signing authority.
use regen_core::ArtifactStorage;
pub use regen_core::Cancellation;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fmt,
    path::{Path, PathBuf},
    time::Duration,
};

pub const KIND_CMS: &str = "cms";
pub const KIND_OPENPGP: &str = "openpgp";
pub const FORMAT_CMS: &str = "critx-signed-release/1";
pub const FORMAT_KINDS: &str = "critx-signed-release/2";

pub struct ArtifactInput<'a> {
    pub name: &'a str,
    pub binding: &'a ArtifactStorage,
    pub bytes: &'a [u8],
}
pub struct ReleaseIdentity<'a> {
    pub product: &'a str,
    pub version: &'a str,
    pub source_bindings: &'a BTreeMap<String, String>,
    pub test_only: bool,
}
/// Trusted host configuration, deliberately not deserializable from artifact data.
#[derive(Clone)]
pub struct TrustOptions {
    pub openssl: PathBuf,
    pub trust_roots: PathBuf,
    pub signer_sha256: String,
    pub crls: Vec<PathBuf>,
    pub allow_test_only: bool,
}
/// File-key CMS signer of the original `critx-signed-release/1` API. Test-only intent only:
/// production intent goes through `sign_release`, which records the key custody decision.
pub struct SignerOptions {
    pub trust: TrustOptions,
    pub certificate: PathBuf,
    pub private_key: PathBuf,
    pub password_file: Option<PathBuf>,
    /// Public untrusted intermediates embedded in CMS, never independent trust roots.
    pub chain: Option<PathBuf>,
}
/// Where the CMS private key lives. Nothing is discovered: each route is named in full.
pub enum CmsKey {
    /// Current-user owner-only PEM private key file.
    File(PathBuf),
    /// Token-held key named by an RFC 7512 URI, reached through one explicit OpenSSL provider
    /// directory and name plus one explicit PKCS#11 module file; nothing comes from OpenSSL
    /// configuration or the environment. Exercised on a real token by the owner only; the release documentation records with which versions.
    Pkcs11 {
        uri: String,
        provider_path: PathBuf,
        provider_name: String,
        pkcs11_module: PathBuf,
    },
}
/// `trust.allow_test_only` is ignored here; `ReleaseSigner::allow_test_only` governs.
pub struct CmsSigner {
    pub trust: TrustOptions,
    pub certificate: PathBuf,
    pub key: CmsKey,
    /// Key passphrase, or the token PIN for `CmsKey::Pkcs11`; captured privately, sent on stdin.
    pub password_file: Option<PathBuf>,
    /// Interactive route: the operator types the PIN or passphrase at OpenSSL's own no-echo prompt
    /// on the controlling terminal. Workflow never holds it; without a terminal signing refuses.
    pub prompt: bool,
    pub chain: Option<PathBuf>,
}
pub struct OpenPgpSigner {
    pub gpg: PathBuf,
    /// The operator's own GnuPG home, named explicitly; never the ambient default.
    pub home: PathBuf,
    /// Full fingerprint of the exact key that signs: a primary key or one signing subkey.
    pub fingerprint: String,
    /// Artifact names that also receive a clearsigned companion.
    pub clearsign: Vec<String>,
}
pub struct OpenPgpTrust {
    pub gpg: PathBuf,
    /// The signer's public key as an explicit file; no keyring or key server is consulted.
    pub public_key: PathBuf,
    pub fingerprint: String,
}
pub struct ReleaseSigner<'a> {
    pub cms: Option<CmsSigner>,
    pub openpgp: Option<OpenPgpSigner>,
    pub allow_test_only: bool,
    /// Explicit production override for a key that is not held on a token; recorded in the receipt.
    pub allow_file_held_key: bool,
    /// Sign the manifest only: one private-key operation per kind. The manifest binds every artifact digest.
    pub manifest_only: bool,
    /// Receives one plain line before each private-key operation that may need a PIN or a touch.
    pub notice: &'a dyn Fn(&str),
}
/// Each supplied kind is required and verified. `cms.allow_test_only` is ignored here.
pub struct ReleaseTrust {
    pub cms: Option<TrustOptions>,
    pub openpgp: Option<OpenPgpTrust>,
    pub allow_test_only: bool,
    /// Verifier-chosen evaluation time in Unix seconds. Trust-relevant: `None` means the host
    /// clock, never a default taken from the bundle, and the receipt records which was used.
    pub verification_time: Option<u64>,
}
pub struct Limits {
    pub artifact_bytes: u64,
    pub total_bytes: u64,
    pub metadata_bytes: u64,
    pub signature_bytes: u64,
    /// Whole operation deadline, including all child invocations.
    pub operation_timeout: Duration,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            artifact_bytes: 2 * 1024 * 1024 * 1024,
            total_bytes: 4 * 1024 * 1024 * 1024,
            metadata_bytes: 1024 * 1024,
            signature_bytes: 4 * 1024 * 1024,
            operation_timeout: Duration::from_secs(120),
        }
    }
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct BytePin {
    pub bytes: u64,
    pub sha256: String,
}
/// `signature` is present exactly in `critx-signed-release/1`; `/2` derives every signature name.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ArtifactPin {
    pub name: String,
    pub bytes: u64,
    pub sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<String>,
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SignaturePolicy {
    pub digest: String,
    pub signature: String,
    pub purpose: String,
    pub verify_name: String,
    pub auth_level: u32,
    pub timestamp: String,
}
impl Default for SignaturePolicy {
    fn default() -> Self {
        Self {
            digest: "sha256".into(),
            signature: "detached-cms-cades".into(),
            purpose: "codesign".into(),
            verify_name: "code_sign".into(),
            auth_level: 2,
            timestamp: "none".into(),
        }
    }
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct OpenPgpPolicy {
    pub digest: String,
    pub signature: String,
    pub signature_time: String,
}
impl Default for OpenPgpPolicy {
    fn default() -> Self {
        Self {
            digest: "sha256-or-stronger".into(),
            signature: "detached-openpgp-ascii-armor".into(),
            signature_time: "asserted-by-signer".into(),
        }
    }
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct OpenPgpSignatures {
    pub policy: OpenPgpPolicy,
    pub clearsigned: Vec<String>,
}
/// Signature kinds a `/2` bundle carries. Signer identities are pinned by the verifier, not declared here.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Signatures {
    /// `artifacts`: the manifest and every artifact are signed. `manifest`: the manifest alone.
    pub scope: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cms: Option<SignaturePolicy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub openpgp: Option<OpenPgpSignatures>,
}
/// `/1` (CMS only): `signer_sha256`, `policy` and each artifact `signature`. `/2`: `signatures` instead.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub format: String,
    pub product: String,
    pub version: String,
    pub test_only: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signer_sha256: Option<String>,
    pub source_bindings: BTreeMap<String, String>,
    pub artifacts: Vec<ArtifactPin>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy: Option<SignaturePolicy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signatures: Option<Signatures>,
}
/// What verification observed about the pinned OpenPGP key. The signature time is the signer's claim.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct OpenPgpObservation {
    pub fingerprint: String,
    pub primary_fingerprint: String,
    pub public_key: BytePin,
    pub public_key_algorithm: u32,
    pub signature_created: u64,
    pub signature_time: String,
    /// `valid`, or `expired_after_signature` when every signature predates the key's expiry.
    pub key_state: String,
    pub revocation: String,
}
/// Signer-side custody statement. Public: it never carries a card, token or reader identifier.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct KeyCustody {
    pub kind: String,
    /// `card`, `pkcs11-token` or `file`.
    pub held: String,
    pub application: String,
    pub production_file_key_override: bool,
    pub basis: String,
}
/// Public identities and byte pins only; no credential, hardware identifier or physical artifact path.
#[derive(Debug, Serialize)]
pub struct SigningReceipt {
    pub manifest: Manifest,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trust_roots: Option<BytePin>,
    pub crls: Vec<BytePin>,
    pub revocation: String,
    pub signature_status: String,
    /// Kinds the authenticated manifest declares, then the kinds this operation verified.
    pub signature_kinds: Vec<String>,
    pub verified_kinds: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub openpgp: Option<OpenPgpObservation>,
    /// Present after signing only: a recipient cannot observe where a key is held.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub key_custody: Vec<KeyCustody>,
    /// `host-clock`, or `verifier-chosen` with the chosen Unix time in `evaluated_at`.
    pub evaluation_time: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub evaluated_at: Option<u64>,
    pub scope: String,
}
/// Private signer-side record with hardware identifiers. Never part of a bundle or a public receipt.
#[derive(Debug, Default, Serialize)]
pub struct SignerRecord {
    pub format: String,
    pub manifest_sha256: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub openpgp_card_serial: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pkcs11_uri: Option<String>,
    pub handling: String,
}
/// One plain-language preflight finding. `status`: `ok`, `attention`, `refused` or `not_reported`.
#[derive(Debug, Serialize)]
pub struct PreflightLine {
    pub kind: String,
    pub check: String,
    pub status: String,
    pub detail: String,
}
/// Read-only signer readiness: no private-key operation is performed to produce it.
#[derive(Debug, Serialize)]
pub struct PreflightReport {
    pub ready: bool,
    pub lines: Vec<PreflightLine>,
    /// What the operator does next, in order and in plain words.
    pub next: Vec<String>,
}
#[derive(Debug)]
pub struct SigningError(pub(crate) &'static str);
impl fmt::Display for SigningError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}
impl std::error::Error for SigningError {}
pub type Result<T, E = SigningError> = std::result::Result<T, E>;
#[cfg(not(target_os = "linux"))]
const UNSUPPORTED: &str =
    "native signing requires the Linux/POSIX descriptor backend; this platform is unsupported";
const FILE_KEY_IN_PRODUCTION: &str = "production signing requires a token-held key; a file-held key needs the explicit recorded override";
fn require(ok: bool, message: &'static str) -> Result<()> {
    if ok {
        Ok(())
    } else {
        Err(SigningError(message))
    }
}
fn name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 160
        && s.as_bytes()[0].is_ascii_alphanumeric()
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_.-".contains(&c))
        && !["manifest.json", "manifest.p7s", "signer.pem"].contains(&s)
        && !s.ends_with(".p7s")
}
fn version(s: &str) -> bool {
    if s.is_empty() || s.len() > 128 {
        return false;
    }
    let (without_build, build) = s.split_once('+').map_or((s, None), |(a, b)| (a, Some(b)));
    let (numbers, pre) = without_build
        .split_once('-')
        .map_or((without_build, None), |(a, b)| (a, Some(b)));
    let mut parts = numbers.split('.');
    (0..3).all(|_| {
        parts
            .next()
            .is_some_and(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()))
    }) && parts.next().is_none()
        && [pre, build].into_iter().all(|v| {
            v.is_none_or(|v| {
                !v.is_empty()
                    && v.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b".-".contains(&b))
            })
        })
}
/// A full version 4 or version 5 fingerprint exactly as GnuPG prints it: uppercase hexadecimal, no spaces.
pub fn valid_openpgp_fingerprint(s: &str) -> bool {
    [40, 64].contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'A'..=b'F').contains(&b))
}
/// Why a clearsigned companion could not reproduce these bytes exactly, or `None` when it can.
/// A cleartext signature covers canonical text: GnuPG rewrites line endings, ignores trailing
/// whitespace and escapes some line starts, so only text free of all three is admitted.
pub fn clearsign_refusal(bytes: &[u8]) -> Option<&'static str> {
    let Ok(text) = std::str::from_utf8(bytes) else {
        return Some("clearsign refused: artifact is not UTF-8 text");
    };
    if text.is_empty() || !text.ends_with('\n') || text.contains('\r') {
        return Some(
            "clearsign refused (line endings): text must end with a newline and use LF only, because carriage returns and a missing final newline are not reproduced",
        );
    }
    if text
        .bytes()
        .any(|b| b < 0x20 && b != b'\n' && b != b'\t' || b == 0x7f)
    {
        return Some("clearsign refused: control characters are not reproducible cleartext");
    }
    for line in text.lines() {
        if line.ends_with(' ') || line.ends_with('\t') {
            return Some(
                "clearsign refused (trailing whitespace): a cleartext signature does not cover spaces or tabs at a line end",
            );
        }
        if line.starts_with('-') || line.starts_with("From ") {
            return Some(
                "clearsign refused (dash escaping): a line starting with '-' or 'From ' would be rewritten in the companion",
            );
        }
        if line.len() > 16384 {
            return Some("clearsign refused: a line exceeds the cleartext line bound");
        }
    }
    None
}
/// Why a PKCS#11 key URI is refused, or `None`. PINs and module selection never ride in the URI.
pub fn pkcs11_uri_refusal(uri: &str) -> Option<&'static str> {
    let Some(rest) = uri.strip_prefix("pkcs11:") else {
        return Some("PKCS#11 key must be an explicit pkcs11: URI");
    };
    if rest.is_empty() || uri.len() > 2048 || !uri.bytes().all(|b| b.is_ascii_graphic()) {
        return Some("PKCS#11 URI must be bounded printable ASCII without spaces");
    }
    let lower = uri.to_ascii_lowercase();
    if ["pin-value", "pin-source"]
        .iter()
        .any(|a| lower.contains(a))
    {
        return Some("PKCS#11 URI must not carry a PIN; use the explicit owner-only password file");
    }
    if ["module-path", "module-name"]
        .iter()
        .any(|a| lower.contains(a))
    {
        return Some("PKCS#11 URI must not select a module; name the PKCS#11 module explicitly");
    }
    if lower.contains("type=") && !lower.contains("type=private") {
        return Some("PKCS#11 URI must name a private key object");
    }
    None
}
fn text_media(media: &str) -> bool {
    let base = media
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    base.starts_with("text/")
        || base.ends_with("+json")
        || base.ends_with("+xml")
        || [
            "application/json",
            "application/xml",
            "application/toml",
            "application/yaml",
        ]
        .contains(&base.as_str())
}
fn validate(
    inputs: &[ArtifactInput<'_>],
    identity: &ReleaseIdentity<'_>,
    cms: Option<&TrustOptions>,
    openpgp: Option<&str>,
    limits: &Limits,
    cancel: &dyn Cancellation,
) -> Result<()> {
    require(!cancel.is_cancelled(), "artifact signing cancelled")?;
    require(
        cms.is_some() || openpgp.is_some(),
        "select at least one signature kind: CMS or OpenPGP",
    )?;
    require(
        name(identity.product)
            && version(identity.version)
            && cms.is_none_or(|t| regen_core::valid_digest(&t.signer_sha256)),
        "explicit product, semantic version and lowercase DER signer pin required",
    )?;
    require(
        openpgp.is_none_or(valid_openpgp_fingerprint),
        "explicit full uppercase OpenPGP fingerprint required",
    )?;
    require(
        !identity.source_bindings.is_empty()
            && identity.source_bindings.len() <= 64
            && identity
                .source_bindings
                .iter()
                .all(|(n, d)| name(n) && regen_core::valid_digest(d)),
        "invalid explicit source bindings",
    )?;
    require(
        !inputs.is_empty() && inputs.len() <= 64 && cms.is_none_or(|t| t.crls.len() <= 16),
        "invalid bounded artifact or CRL population",
    )?;
    require(
        limits.artifact_bytes <= 2 * 1024 * 1024 * 1024
            && limits.total_bytes <= 4 * 1024 * 1024 * 1024
            && limits.metadata_bytes > 0
            && limits.metadata_bytes <= 1024 * 1024
            && limits.signature_bytes > 0
            && limits.signature_bytes <= 4 * 1024 * 1024
            && !limits.operation_timeout.is_zero()
            && limits.operation_timeout <= Duration::from_secs(3600),
        "invalid native signing limits",
    )?;
    let mut names = std::collections::BTreeSet::new();
    let mut total = 0u64;
    for input in inputs {
        require(!cancel.is_cancelled(), "artifact signing cancelled")?;
        require(
            name(input.name) && names.insert(input.name),
            "invalid or duplicate artifact name",
        )?;
        require(
            openpgp.is_none() || !input.name.ends_with(".asc"),
            "artifact names ending in .asc are reserved when OpenPGP signatures are present",
        )?;
        input
            .binding
            .verify(input.bytes)
            .map_err(|_| SigningError("original artifact binding differs from supplied bytes"))?;
        require(
            input.bytes.len() as u64 <= limits.artifact_bytes,
            "artifact size limit exceeded",
        )?;
        total = total
            .checked_add(input.bytes.len() as u64)
            .ok_or(SigningError("artifact size overflow"))?;
        require(
            total <= limits.total_bytes,
            "aggregate artifact size limit exceeded",
        )?;
    }
    Ok(())
}
/// Key-route rules that need no tool: refuse before any workspace, child process or key access.
fn validate_signer(
    inputs: &[ArtifactInput<'_>],
    test_only: bool,
    signer: &ReleaseSigner<'_>,
    limits: &Limits,
) -> Result<()> {
    if let Some(cms) = &signer.cms {
        require(
            !(cms.prompt && cms.password_file.is_some()),
            "choose the interactive PIN prompt or the password file, not both",
        )?;
        match &cms.key {
            CmsKey::File(_) => require(
                test_only || signer.allow_file_held_key,
                FILE_KEY_IN_PRODUCTION,
            )?,
            CmsKey::Pkcs11 {
                uri,
                provider_path,
                provider_name,
                pkcs11_module,
            } => {
                if let Some(reason) = pkcs11_uri_refusal(uri) {
                    return Err(SigningError(reason));
                }
                require(
                    provider_path.is_absolute()
                        && pkcs11_module.is_absolute()
                        && name(provider_name)
                        && provider_name.len() <= 64,
                    "explicit absolute OpenSSL provider directory, plain provider name and absolute PKCS#11 module required",
                )?;
                require(
                    cms.password_file.is_some() || cms.prompt,
                    "PKCS#11 signing needs the token PIN: select the interactive prompt, or name the explicit owner-only password file; nothing guesses a PIN, defaults one or retries",
                )?;
            }
        }
    }
    if let Some(openpgp) = &signer.openpgp {
        require(
            openpgp.gpg.is_absolute() && openpgp.home.is_absolute(),
            "explicit absolute GnuPG executable and GnuPG home required",
        )?;
        let mut selected = std::collections::BTreeSet::new();
        for wanted in &openpgp.clearsign {
            require(
                selected.insert(wanted.as_str()),
                "duplicate clearsign selection",
            )?;
            let input = inputs
                .iter()
                .find(|i| i.name == wanted)
                .ok_or(SigningError(
                    "clearsign selection names no selected artifact",
                ))?;
            require(
                text_media(input.binding.media_type()),
                "clearsign refused: artifact media type is not text",
            )?;
            require(
                input.bytes.len() as u64 + 65536 <= limits.signature_bytes,
                "clearsign refused: text exceeds the clearsigned companion bound",
            )?;
            if let Some(reason) = clearsign_refusal(input.bytes) {
                return Err(SigningError(reason));
            }
        }
    }
    Ok(())
}

/// Capture a bounded regular input through no-follow directory descriptors.
pub fn capture_file(path: &Path, max_bytes: u64, cancel: &dyn Cancellation) -> Result<Vec<u8>> {
    #[cfg(target_os = "linux")]
    {
        native::capture_file(path, max_bytes, false, cancel)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (path, max_bytes, cancel);
        Err(SigningError(UNSUPPORTED))
    }
}
/// Sign with every supplied kind, self-verify the exact bundle as a recipient would, then publish it.
/// The second value is private: it may name a card serial or token URI and never enters the bundle.
pub fn sign_release(
    inputs: &[ArtifactInput<'_>],
    identity: &ReleaseIdentity<'_>,
    output: &Path,
    signer: &ReleaseSigner<'_>,
    limits: &Limits,
    cancel: &dyn Cancellation,
) -> Result<(SigningReceipt, SignerRecord)> {
    validate(
        inputs,
        identity,
        signer.cms.as_ref().map(|c| &c.trust),
        signer.openpgp.as_ref().map(|o| o.fingerprint.as_str()),
        limits,
        cancel,
    )?;
    validate_signer(inputs, identity.test_only, signer, limits)?;
    #[cfg(target_os = "linux")]
    {
        native::sign(inputs, identity, output, signer, limits, cancel)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = output;
        Err(SigningError(UNSUPPORTED))
    }
}
/// Authenticate the manifest with every supplied kind before JSON parsing, then the complete
/// requested mapping. Caller-owned `inputs` remain the consumer bytes; the bundle supplies no trusted path.
pub fn verify_release(
    bundle: &Path,
    inputs: &[ArtifactInput<'_>],
    identity: &ReleaseIdentity<'_>,
    trust: &ReleaseTrust,
    limits: &Limits,
    cancel: &dyn Cancellation,
) -> Result<SigningReceipt> {
    validate(
        inputs,
        identity,
        trust.cms.as_ref(),
        trust.openpgp.as_ref().map(|o| o.fingerprint.as_str()),
        limits,
        cancel,
    )?;
    require(
        trust
            .verification_time
            .is_none_or(|t| t > 0 && t < 253_402_300_800),
        "explicit verification time must be a Unix time before year 10000",
    )?;
    #[cfg(target_os = "linux")]
    {
        native::verify(bundle, inputs, identity, trust, limits, cancel)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = bundle;
        Err(SigningError(UNSUPPORTED))
    }
}
/// Report signer readiness in plain words without any private-key operation. Hardware serials
/// appear only when `show_hardware_serial` is set.
pub fn preflight(
    signer: &ReleaseSigner<'_>,
    test_only: bool,
    show_hardware_serial: bool,
    artifacts: usize,
    limits: &Limits,
    cancel: &dyn Cancellation,
) -> Result<PreflightReport> {
    require(
        signer.cms.is_some() || signer.openpgp.is_some(),
        "select at least one signature kind: CMS or OpenPGP",
    )?;
    require(
        signer.openpgp.as_ref().is_none_or(|o| {
            valid_openpgp_fingerprint(&o.fingerprint) && o.gpg.is_absolute() && o.home.is_absolute()
        }),
        "explicit absolute GnuPG executable, GnuPG home and full uppercase OpenPGP fingerprint required",
    )?;
    require(
        signer
            .cms
            .as_ref()
            .is_none_or(|c| regen_core::valid_digest(&c.trust.signer_sha256)),
        "explicit lowercase DER signer pin required",
    )?;
    #[cfg(target_os = "linux")]
    {
        native::preflight(
            signer,
            test_only,
            show_hardware_serial,
            artifacts,
            limits,
            cancel,
        )
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (test_only, show_hardware_serial, artifacts, limits, cancel);
        Err(SigningError(UNSUPPORTED))
    }
}
/// Write the private signer record to a fresh owner-only file. The caller keeps it out of any bundle.
pub fn write_signer_record(path: &Path, record: &SignerRecord) -> Result<()> {
    #[cfg(target_os = "linux")]
    {
        native::write_private(path, record)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (path, record);
        Err(SigningError(UNSUPPORTED))
    }
}
/// Original CMS-only entry point: a file-held key and test-only intent, `critx-signed-release/1`.
pub fn sign_artifacts(
    inputs: &[ArtifactInput<'_>],
    identity: &ReleaseIdentity<'_>,
    output: &Path,
    signer: &SignerOptions,
    limits: &Limits,
    cancel: &dyn Cancellation,
) -> Result<SigningReceipt> {
    let release = ReleaseSigner {
        cms: Some(CmsSigner {
            trust: signer.trust.clone(),
            certificate: signer.certificate.clone(),
            key: CmsKey::File(signer.private_key.clone()),
            password_file: signer.password_file.clone(),
            prompt: false,
            chain: signer.chain.clone(),
        }),
        openpgp: None,
        allow_test_only: signer.trust.allow_test_only,
        allow_file_held_key: false,
        manifest_only: false,
        notice: &|_| (),
    };
    sign_release(inputs, identity, output, &release, limits, cancel).map(|(receipt, _)| receipt)
}
/// Authenticate manifest before JSON parsing, then the complete requested mapping before use.
/// Caller-owned `inputs` remain the consumer bytes; the bundle does not supply trusted paths.
pub fn verify_artifacts(
    bundle: &Path,
    inputs: &[ArtifactInput<'_>],
    identity: &ReleaseIdentity<'_>,
    trust: &TrustOptions,
    limits: &Limits,
    cancel: &dyn Cancellation,
) -> Result<SigningReceipt> {
    let release = ReleaseTrust {
        cms: Some(trust.clone()),
        openpgp: None,
        allow_test_only: trust.allow_test_only,
        verification_time: None,
    };
    verify_release(bundle, inputs, identity, &release, limits, cancel)
}
#[cfg(target_os = "linux")]
#[path = "release_signing/native.rs"]
mod native;
#[path = "release_signing/profile.rs"]
pub mod profile;
