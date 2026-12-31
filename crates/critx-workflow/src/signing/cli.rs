//! Explicit local operator options. These are never artifact-deserialized or MCP inputs.
use std::{collections::BTreeMap, path::PathBuf};

use super::{
    ArtifactInput, ArtifactStorage, BindingStorage, Cancellation, Limits, NeverCancel,
    ReleaseIdentity, SignerOptions, TrustOptions,
};

use clap::{Args, ValueEnum};

/// Declaration of test-only versus production material; neither grants authority.
#[derive(Clone, Copy, Debug, Eq, PartialEq, ValueEnum)]
pub enum Intent {
    TestOnly,
    Production,
}

/// One explicitly supplied native artifact, with a portable bundle name.
#[derive(Clone, Debug)]
pub struct ArtifactPath {
    pub name: String,
    pub path: PathBuf,
}

impl std::str::FromStr for ArtifactPath {
    type Err = &'static str;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let (name, path) = value.split_once('=').ok_or("use NAME=ABSOLUTE_PATH")?;
        if name.is_empty() || path.is_empty() || !PathBuf::from(path).is_absolute() {
            return Err("artifact needs a nonempty name and an absolute native path");
        }
        Ok(Self {
            name: name.to_owned(),
            path: PathBuf::from(path),
        })
    }
}
/// Public source/profile byte pin; it is not a credential or an authority record.
#[derive(Clone, Debug)]
pub struct SourceBinding {
    pub name: String,
    pub sha256: String,
}

impl std::str::FromStr for SourceBinding {
    type Err = &'static str;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let (name, sha256) = value.split_once('=').ok_or("use NAME=LOWERCASE_SHA256")?;
        if name.is_empty()
            || sha256.len() != 64
            || !sha256
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err("source binding needs a name and 64 lowercase SHA-256 hex digits");
        }
        Ok(Self {
            name: name.to_owned(),
            sha256: sha256.to_owned(),
        })
    }
}

/// Trust is an operator choice, never read from project data, dotenv or a bundle.
#[derive(Debug, Args)]
pub struct TrustArgs {
    /// Explicit absolute OpenSSL 3.5+ executable; no PATH discovery.
    #[arg(long, value_name = "ABS_EXECUTABLE")]
    pub openssl: PathBuf,
    /// Explicit absolute PEM trust roots; no system CA discovery.
    #[arg(long, value_name = "ABS_PEM")]
    pub roots: PathBuf,
    /// Independently supplied SHA-256 of the signer certificate's DER bytes.
    #[arg(long, value_name = "LOWERCASE_HEX")]
    pub signer_sha256: String,
    /// Optional absolute CRL-only PEM; CRLs do not add trust anchors.
    #[arg(long, value_name = "ABS_PEM")]
    pub crls: Vec<PathBuf>,
}

/// Sign already-produced files. Rendering and checks do not run in this phase.
#[derive(Debug, Args)]
pub struct SignArgs {
    #[command(flatten)]
    pub trust: TrustArgs,
    /// Public product declaration, not an authenticated review or authority grant.
    #[arg(long)]
    pub product: String,
    /// Public product version declaration, distinct from the Workflow tool version.
    #[arg(long)]
    pub version: String,
    /// Required explicit declaration; production is not production authorization.
    #[arg(long, value_enum)]
    pub intent: Intent,
    /// Explicit absolute signer certificate PEM.
    #[arg(long, value_name = "ABS_PEM")]
    pub certificate: PathBuf,
    /// Explicit absolute owner-private key PEM; never selected by review input.
    #[arg(long, value_name = "ABS_PRIVATE_PEM")]
    pub private_key: PathBuf,
    /// Optional explicit owner-private password file; never a plaintext argument.
    #[arg(long, value_name = "ABS_PRIVATE_FILE")]
    pub password_file: Option<PathBuf>,
    /// Optional explicit absolute intermediate-chain PEM.
    #[arg(long, value_name = "ABS_PEM")]
    pub chain: Option<PathBuf>,
    /// Repeat for each produced file. Names and duplicate selections are checked upstream.
    #[arg(long = "artifact", required = true, value_name = "NAME=ABS_PATH")]
    pub artifacts: Vec<ArtifactPath>,
    /// Repeat for each public source/profile byte binding; no credential paths.
    #[arg(
        long = "source-binding",
        required = true,
        value_name = "NAME=LOWERCASE_SHA256"
    )]
    pub source_bindings: Vec<SourceBinding>,
    /// Fresh absolute bundle directory; existing outputs are never replaced.
    #[arg(value_name = "NEW_ABSOLUTE_DIRECTORY")]
    pub output: PathBuf,
}

/// Authenticate a signed bundle without extracting or executing its payloads.
#[derive(Debug, Args)]
pub struct VerifyArgs {
    #[command(flatten)]
    pub trust: TrustArgs,
    /// Expected product in the signed manifest.
    #[arg(long)]
    pub product: String,
    /// Expected product version in the signed manifest.
    #[arg(long)]
    pub version: String,
    /// Exact signed intent declaration; test-only also requires recipient consent.
    #[arg(long, value_enum)]
    pub intent: Intent,
    /// Complete requested mapping. May explicitly select received bundle payload files.
    #[arg(long = "artifact", required = true, value_name = "NAME=ABS_PATH")]
    pub artifacts: Vec<ArtifactPath>,
    /// Exact public source/profile pins expected in the authenticated manifest.
    #[arg(
        long = "source-binding",
        required = true,
        value_name = "NAME=LOWERCASE_SHA256"
    )]
    pub source_bindings: Vec<SourceBinding>,
    /// Explicit recipient consent to test-only certificates/bundles.
    #[arg(long)]
    pub allow_test_only: bool,
    /// Absolute path to the signed artifact bundle.
    #[arg(value_name = "ABS_BUNDLE_DIRECTORY")]
    pub bundle: PathBuf,
}

type Result<T, E = Box<dyn std::error::Error>> = std::result::Result<T, E>;

impl TrustArgs {
    fn options(&self, allow_test_only: bool) -> TrustOptions {
        TrustOptions {
            openssl: self.openssl.clone(),
            trust_roots: self.roots.clone(),
            signer_sha256: self.signer_sha256.clone(),
            crls: self.crls.clone(),
            allow_test_only,
        }
    }
}

fn sources(bindings: &[SourceBinding]) -> Result<BTreeMap<String, String>> {
    if bindings.is_empty() || bindings.len() > 64 {
        return Err("explicit source population must contain 1 to 64 bindings".into());
    }
    let mut result = BTreeMap::new();
    for binding in bindings {
        if result
            .insert(binding.name.clone(), binding.sha256.clone())
            .is_some()
        {
            return Err("duplicate public source binding".into());
        }
    }
    Ok(result)
}

fn capture(
    paths: &[ArtifactPath],
    limits: &Limits,
    cancel: &dyn Cancellation,
) -> Result<Vec<(ArtifactStorage, Vec<u8>)>> {
    if paths.is_empty() || paths.len() > 64 {
        return Err("explicit artifact population must contain 1 to 64 files".into());
    }
    let profile = BindingStorage::new(
        "workflow-produced-artifact",
        "1.0.0",
        regen_core::sha256(b"critx-workflow-produced-artifact/1"),
    )?;
    let mut captured = Vec::with_capacity(paths.len());
    let mut remaining = limits.total_bytes;
    for path in paths {
        let bytes = super::capture_file(&path.path, limits.artifact_bytes.min(remaining), cancel)?;
        remaining = remaining
            .checked_sub(bytes.len() as u64)
            .ok_or("aggregate artifact capture limit exceeded")?;
        let binding = ArtifactStorage::capture(
            "produced-artifact",
            "produced-artifact",
            "application/octet-stream",
            profile.clone(),
            &bytes,
        )?;
        captured.push((binding, bytes));
    }
    Ok(captured)
}

fn inputs<'a>(
    paths: &'a [ArtifactPath],
    captures: &'a [(ArtifactStorage, Vec<u8>)],
) -> Vec<ArtifactInput<'a>> {
    paths
        .iter()
        .zip(captures)
        .map(|(path, (binding, bytes))| ArtifactInput {
            name: &path.name,
            binding,
            bytes,
        })
        .collect()
}

/// Execute one explicit local post-production signing request.
pub fn sign(args: &SignArgs) -> Result<serde_json::Value> {
    let limits = Limits::default();
    let cancel = NeverCancel;
    let source_bindings = sources(&args.source_bindings)?;
    let captured = capture(&args.artifacts, &limits, &cancel)?;
    let artifacts = inputs(&args.artifacts, &captured);
    let test_only = args.intent == Intent::TestOnly;
    let identity = ReleaseIdentity {
        product: &args.product,
        version: &args.version,
        source_bindings: &source_bindings,
        test_only,
    };
    let signer = SignerOptions {
        trust: args.trust.options(test_only),
        certificate: args.certificate.clone(),
        private_key: args.private_key.clone(),
        password_file: args.password_file.clone(),
        chain: args.chain.clone(),
    };
    Ok(serde_json::to_value(super::sign_artifacts(
        &artifacts,
        &identity,
        &args.output,
        &signer,
        &limits,
        &cancel,
    )?)?)
}

/// Authenticate exactly the caller-selected identity and full artifact mapping.
pub fn verify(args: &VerifyArgs) -> Result<serde_json::Value> {
    let limits = Limits::default();
    let cancel = NeverCancel;
    let source_bindings = sources(&args.source_bindings)?;
    let captured = capture(&args.artifacts, &limits, &cancel)?;
    let artifacts = inputs(&args.artifacts, &captured);
    let identity = ReleaseIdentity {
        product: &args.product,
        version: &args.version,
        source_bindings: &source_bindings,
        test_only: args.intent == Intent::TestOnly,
    };
    Ok(serde_json::to_value(super::verify_artifacts(
        &args.bundle,
        &artifacts,
        &identity,
        &args.trust.options(args.allow_test_only),
        &limits,
        &cancel,
    )?)?)
}
