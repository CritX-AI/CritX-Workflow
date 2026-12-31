//! Public typed-binding consumers; refusal paths require no crypto fixture.
#![cfg(feature = "artifact-signing")]

use critx_workflow::signing::{
    ArtifactInput, ArtifactStorage, BindingStorage, Cancellation, Limits, NeverCancel,
    ReleaseIdentity, SignerOptions, TrustOptions, sign_artifacts, verify_artifacts,
};
use std::{collections::BTreeMap, path::Path};

fn signer() -> SignerOptions {
    SignerOptions {
        trust: TrustOptions {
            openssl: "/not-selected/openssl".into(),
            trust_roots: "/not-selected/roots.pem".into(),
            signer_sha256: "a".repeat(64),
            crls: Vec::new(),
            allow_test_only: true,
        },
        certificate: "/not-selected/signer.pem".into(),
        private_key: "/not-selected/key.pem".into(),
        password_file: None,
        chain: None,
    }
}

fn binding(bytes: &[u8]) -> Result<ArtifactStorage, Box<dyn std::error::Error>> {
    Ok(ArtifactStorage::capture(
        "original",
        "produced-report",
        "text/plain",
        BindingStorage::new(
            "test-profile",
            "1.0.0",
            regen_core::sha256(b"test-profile/1"),
        )?,
        bytes,
    )?)
}

#[test]
fn original_artifact_bindings_are_not_relabelled_to_changed_bytes()
-> Result<(), Box<dyn std::error::Error>> {
    let original = b"original produced report";
    let original_binding = binding(original)?;
    let supplied = [ArtifactInput {
        name: "report.txt",
        binding: &original_binding,
        bytes: b"changed report",
    }];
    let sources = BTreeMap::from([("source".to_owned(), regen_core::sha256(b"explicit source"))]);
    let identity = ReleaseIdentity {
        product: "workflow-report",
        version: "1.0.0",
        source_bindings: &sources,
        test_only: true,
    };
    let signer = signer();
    let directory = tempfile::tempdir()?;
    let output = directory.path().join("signed");
    let error = sign_artifacts(
        &supplied,
        &identity,
        &output,
        &signer,
        &Limits::default(),
        &NeverCancel,
    )
    .err()
    .ok_or("changed original binding must refuse before selecting OpenSSL")?;
    assert!(error.to_string().contains("original artifact binding"));
    assert!(!output.exists());
    std::fs::create_dir(&output)?;
    std::fs::write(output.join("preserved"), b"existing caller bytes")?;
    let error = verify_artifacts(
        &output,
        &supplied,
        &identity,
        &signer.trust,
        &Limits::default(),
        &NeverCancel,
    )
    .err()
    .ok_or("verification also requires original typed byte correspondence")?;
    assert!(error.to_string().contains("original artifact binding"));
    assert_eq!(
        std::fs::read(output.join("preserved"))?,
        b"existing caller bytes"
    );
    Ok(())
}

struct Cancelled;
impl Cancellation for Cancelled {
    fn is_cancelled(&self) -> bool {
        true
    }
}

#[test]
fn cancellation_and_size_limits_refuse_without_native_effects()
-> Result<(), Box<dyn std::error::Error>> {
    let bytes = b"produced bytes";
    let original = binding(bytes)?;
    let supplied = [ArtifactInput {
        name: "report.txt",
        binding: &original,
        bytes,
    }];
    let sources = BTreeMap::from([("source".to_owned(), regen_core::sha256(b"explicit source"))]);
    let identity = ReleaseIdentity {
        product: "workflow-report",
        version: "1.0.0",
        source_bindings: &sources,
        test_only: true,
    };
    let signer = signer();
    let directory = tempfile::tempdir()?;
    let output = directory.path().join("not-published");
    let error = sign_artifacts(
        &supplied,
        &identity,
        &output,
        &signer,
        &Limits::default(),
        &Cancelled,
    )
    .err()
    .ok_or("cancelled call must not select a native process")?;
    assert!(error.to_string().contains("cancelled"));
    let error = verify_artifacts(
        Path::new("/not-selected/bundle"),
        &supplied,
        &identity,
        &signer.trust,
        &Limits::default(),
        &Cancelled,
    )
    .err()
    .ok_or("cancelled verification must refuse")?;
    assert!(error.to_string().contains("cancelled"));
    let limits = Limits {
        total_bytes: 0,
        ..Limits::default()
    };
    let error = sign_artifacts(
        &supplied,
        &identity,
        &output,
        &signer,
        &limits,
        &NeverCancel,
    )
    .err()
    .ok_or("aggregate limit must be enforced before credentials or native crypto")?;
    assert!(error.to_string().contains("limit"));
    assert!(!output.exists());
    Ok(())
}

#[cfg(target_os = "linux")]
#[test]
fn native_capture_refuses_symlink_indirection_and_excess_bytes()
-> Result<(), Box<dyn std::error::Error>> {
    use critx_workflow::signing::capture_file;
    use std::os::unix::fs::symlink;

    let directory = tempfile::tempdir()?;
    let real = directory.path().join("real");
    std::fs::create_dir(&real)?;
    let file = real.join("report.txt");
    std::fs::write(&file, b"exact report")?;
    assert_eq!(capture_file(&file, 64, &NeverCancel)?, b"exact report");
    assert!(capture_file(&file, 2, &NeverCancel).is_err());
    let indirect_file = directory.path().join("indirect.txt");
    symlink(&file, &indirect_file)?;
    assert!(capture_file(&indirect_file, 64, &NeverCancel).is_err());
    let indirect_directory = directory.path().join("indirect");
    symlink(&real, &indirect_directory)?;
    assert!(capture_file(&indirect_directory.join("report.txt"), 64, &NeverCancel).is_err());
    assert!(capture_file(&file, 64, &Cancelled).is_err());
    assert_eq!(std::fs::read(&file)?, b"exact report");
    Ok(())
}
