// SPDX-License-Identifier: Apache-2.0
#![cfg(feature = "artifact-signing")]
use critx_workflow::release_signing::*;
use regen_core::{ArtifactStorage, BindingStorage, NeverCancel};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};
fn binding(bytes: &[u8]) -> ArtifactStorage {
    ArtifactStorage::capture(
        "original-output",
        "output",
        "application/octet-stream",
        BindingStorage::new(
            "signing-test-bytes",
            "1.0.0",
            regen_core::sha256(b"signing-test-profile"),
        )
        .unwrap(),
        bytes,
    )
    .unwrap()
}
fn trust() -> TrustOptions {
    TrustOptions {
        openssl: "/missing/explicit-openssl".into(),
        trust_roots: "/missing/explicit-roots".into(),
        signer_sha256: "a".repeat(64),
        crls: vec![],
        allow_test_only: true,
    }
}
fn sources() -> BTreeMap<String, String> {
    BTreeMap::from([("source".into(), regen_core::sha256(b"source"))])
}

#[cfg(target_os = "linux")]
fn forward_llvm_profile(command: &mut std::process::Command) -> &mut std::process::Command {
    if let Some(profile) = std::env::var_os("LLVM_PROFILE_FILE") {
        command.env("LLVM_PROFILE_FILE", profile);
    }
    command
}
struct Cancel;
impl Cancellation for Cancel {
    fn is_cancelled(&self) -> bool {
        true
    }
}
#[test]
fn stale_original_binding_and_cancel_refuse_before_native_side_effects() {
    let b = binding(b"original");
    let source = sources();
    let identity = ReleaseIdentity {
        product: "regen-test",
        version: "2.0.0",
        source_bindings: &source,
        test_only: true,
    };
    let signer = SignerOptions {
        trust: trust(),
        certificate: "/missing/cert".into(),
        private_key: "/missing/key".into(),
        password_file: None,
        chain: None,
    };
    let input = ArtifactInput {
        name: "report.json",
        binding: &b,
        bytes: b"changed",
    };
    assert!(
        sign_artifacts(
            &[input],
            &identity,
            Path::new("/missing/new-output"),
            &signer,
            &Limits::default(),
            &NeverCancel
        )
        .unwrap_err()
        .to_string()
        .contains("binding")
    );
    let input = ArtifactInput {
        name: "report.json",
        binding: &b,
        bytes: b"original",
    };
    assert!(
        verify_artifacts(
            Path::new("/missing/bundle"),
            &[input],
            &identity,
            &signer.trust,
            &Limits::default(),
            &Cancel
        )
        .unwrap_err()
        .to_string()
        .contains("cancelled")
    );
}
#[cfg(target_os = "linux")]
struct Temp(PathBuf);
#[cfg(target_os = "linux")]
impl Temp {
    fn new() -> Self {
        use std::os::unix::fs::PermissionsExt;
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = PathBuf::from(format!(
            "/tmp/regen-signing-regression-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&path).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        Self(path)
    }
}
#[cfg(target_os = "linux")]
impl Drop for Temp {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}
#[cfg(target_os = "linux")]
#[test]
fn capture_rejects_symlink_ancestors_leaf_and_size_overflow() {
    use std::os::unix::fs::symlink;
    let temp = Temp::new();
    let file = temp.0.join("data");
    std::fs::write(&file, b"original").unwrap();
    assert_eq!(capture_file(&file, 8, &NeverCancel).unwrap(), b"original");
    assert!(capture_file(&file, 7, &NeverCancel).is_err());
    assert!(capture_file(&file, 8, &Cancel).is_err());
    symlink(&file, temp.0.join("alias")).unwrap();
    assert!(capture_file(&temp.0.join("alias"), 8, &NeverCancel).is_err());
    symlink(&temp.0, temp.0.join("ancestor")).unwrap();
    assert!(capture_file(&temp.0.join("ancestor/data"), 8, &NeverCancel).is_err());
}
#[cfg(target_os = "linux")]
#[test]
fn existing_output_is_never_replaced_even_without_crypto_prerequisites() {
    let temp = Temp::new();
    let output = temp.0.join("bundle");
    std::fs::create_dir(&output).unwrap();
    std::fs::write(output.join("keep"), b"protected").unwrap();
    let b = binding(b"original");
    let source = sources();
    let id = ReleaseIdentity {
        product: "regen-test",
        version: "2.0.0",
        source_bindings: &source,
        test_only: true,
    };
    let signer = SignerOptions {
        trust: trust(),
        certificate: "/missing/cert".into(),
        private_key: "/missing/key".into(),
        password_file: None,
        chain: None,
    };
    assert!(
        sign_artifacts(
            &[ArtifactInput {
                name: "report.json",
                binding: &b,
                bytes: b"original"
            }],
            &id,
            &output,
            &signer,
            &Limits::default(),
            &NeverCancel
        )
        .unwrap_err()
        .to_string()
        .contains("no clobber")
    );
    assert_eq!(std::fs::read(output.join("keep")).unwrap(), b"protected");
}
#[cfg(target_os = "linux")]
fn fixture() -> (PathBuf, SignerOptions) {
    let root = PathBuf::from(
        std::env::var_os("CRITX_TEST_SIGNING_FIXTURE")
            .expect("explicit precommitted native credential fixture required"),
    );
    let openssl = PathBuf::from(
        std::env::var_os("CRITX_TEST_OPENSSL").expect("explicit OpenSSL3.5+ required"),
    );
    let pin = std::fs::read_to_string(root.join("signer.sha256"))
        .expect("fixture signer.sha256 required")
        .trim()
        .to_owned();
    let password = root.join("password");
    let signer = SignerOptions {
        trust: TrustOptions {
            openssl,
            trust_roots: root.join("roots.pem"),
            signer_sha256: pin,
            crls: vec![],
            allow_test_only: true,
        },
        certificate: root.join("leaf.pem"),
        private_key: root.join("key.pem"),
        password_file: password.exists().then_some(password),
        chain: None,
    };
    (root, signer)
}
#[cfg(all(target_os = "linux", feature = "json"))]
#[test]
#[ignore = "requires explicit precommitted native test-only credential fixture and OpenSSL3.5+; parent executes"]
fn native_fixture_roundtrip_and_refusals() {
    let (root, mut signer) = fixture();
    let temp = Temp::new();
    for name in [
        "leaf.pem",
        "key.pem",
        "roots.pem",
        "wrong-roots.pem",
        "wrong-eku.pem",
        "wrong-eku-key.pem",
        "wrong-eku.sha256",
        "expired.pem",
        "expired-key.pem",
        "expired.sha256",
    ] {
        assert!(
            root.join(name).is_file(),
            "required native test fixture {name} missing"
        );
    }
    let bytes = br#"{"format":"signing-fixture/1","message":"caller-produced artifact bytes"}"#;
    let b = binding(bytes);
    let source = sources();
    let id = ReleaseIdentity {
        product: "regen-native-report",
        version: "2.0.0",
        source_bindings: &source,
        test_only: true,
    };
    let inputs = [ArtifactInput {
        name: "report.json",
        binding: &b,
        bytes,
    }];
    let bundle = temp.0.join("signed");
    let signed = sign_artifacts(
        &inputs,
        &id,
        &bundle,
        &signer,
        &Limits::default(),
        &NeverCancel,
    )
    .unwrap();
    assert_eq!(signed.signature_status, "verified_test_only");
    assert_eq!(signed.manifest.artifacts[0].sha256, b.digest());
    let public = serde_json::to_string(&signed).unwrap();
    assert!(!public.contains(root.to_str().unwrap()));
    assert!(!public.contains("key.pem"));
    verify_artifacts(
        &bundle,
        &inputs,
        &id,
        &signer.trust,
        &Limits::default(),
        &NeverCancel,
    )
    .unwrap();
    assert!(
        sign_artifacts(
            &inputs,
            &id,
            &bundle,
            &signer,
            &Limits::default(),
            &NeverCancel
        )
        .is_err()
    );
    signer.trust.allow_test_only = false;
    assert!(
        verify_artifacts(
            &bundle,
            &inputs,
            &id,
            &signer.trust,
            &Limits::default(),
            &NeverCancel
        )
        .is_err()
    );
    signer.trust.allow_test_only = true;
    let pin = signer.trust.signer_sha256.clone();
    signer.trust.signer_sha256 = "0".repeat(64);
    assert!(
        verify_artifacts(
            &bundle,
            &inputs,
            &id,
            &signer.trust,
            &Limits::default(),
            &NeverCancel
        )
        .is_err()
    );
    signer.trust.signer_sha256 = pin;
    let roots = signer.trust.trust_roots.clone();
    signer.trust.trust_roots = root.join("wrong-roots.pem");
    assert!(
        verify_artifacts(
            &bundle,
            &inputs,
            &id,
            &signer.trust,
            &Limits::default(),
            &NeverCancel
        )
        .is_err()
    );
    signer.trust.trust_roots = roots;
    for leaf in [
        "report.json",
        "manifest.json",
        "manifest.p7s",
        "report.json.p7s",
    ] {
        let path = bundle.join(leaf);
        let original = std::fs::read(&path).unwrap();
        let mut changed = original.clone();
        changed.push(b' ');
        std::fs::write(&path, &changed).unwrap();
        assert!(
            verify_artifacts(
                &bundle,
                &inputs,
                &id,
                &signer.trust,
                &Limits::default(),
                &NeverCancel
            )
            .is_err(),
            "tamper {leaf}"
        );
        std::fs::write(path, &original).unwrap();
    }
    for kind in ["wrong-eku", "expired"] {
        signer.certificate = root.join(format!("{kind}.pem"));
        signer.private_key = root.join(format!("{kind}-key.pem"));
        signer.trust.signer_sha256 = std::fs::read_to_string(root.join(format!("{kind}.sha256")))
            .expect("negative fixture fingerprint required")
            .trim()
            .into();
        assert!(
            sign_artifacts(
                &inputs,
                &id,
                &temp.0.join(kind),
                &signer,
                &Limits::default(),
                &NeverCancel
            )
            .is_err(),
            "must reject {kind}"
        );
        assert!(!temp.0.join(kind).exists());
    }
}
#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires explicit Python-produced cross-language fixture bundle; parent executes"]
fn python_bundle_is_verified_against_explicit_native_mapping() {
    let (root, signer) = fixture();
    let bytes = std::fs::read(root.join("interop-artifact.bin"))
        .expect("explicit Python interop artifact required");
    let b = binding(&bytes);
    let source = std::fs::read(root.join("interop-source.bin"))
        .expect("explicit original interop source required");
    let sources = BTreeMap::from([("source".into(), regen_core::sha256(&source))]);
    let id = ReleaseIdentity {
        product: "regen-cross-language",
        version: "2.0.0",
        source_bindings: &sources,
        test_only: true,
    };
    let inputs = [ArtifactInput {
        name: "payload.bin",
        binding: &b,
        bytes: &bytes,
    }];
    let receipt = verify_artifacts(
        &root.join("python-bundle"),
        &inputs,
        &id,
        &signer.trust,
        &Limits::default(),
        &NeverCancel,
    )
    .unwrap();
    assert_eq!(receipt.manifest.artifacts[0].sha256, b.digest());
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires explicit root/intermediate/leaf fixture, Python interpreter and OpenSSL3.5+; parent executes"]
fn native_intermediate_chain_cross_language_roundtrip_and_refusals() {
    use std::process::{Command, Stdio};
    let (root, mut signer) = fixture();
    let temp = Temp::new();
    let python = PathBuf::from(
        std::env::var_os("CRITX_TEST_PYTHON")
            .expect("explicit trusted Python interpreter required"),
    );
    assert!(
        python.is_absolute(),
        "explicit absolute Python interpreter required"
    );
    for name in [
        "leaf.pem",
        "key.pem",
        "roots.pem",
        "wrong-roots.pem",
        "chain.pem",
    ] {
        assert!(
            root.join(name).is_file(),
            "required intermediate-chain fixture {name} missing"
        );
    }
    // Include the real root in CMS too: it must never become a trust anchor.
    let mut chain = std::fs::read(root.join("chain.pem")).unwrap();
    chain.push(b'\n');
    chain.extend(std::fs::read(&signer.trust.trust_roots).unwrap());
    let chain_path = temp.0.join("embedded-chain.pem");
    std::fs::write(&chain_path, chain).unwrap();
    let bytes = b"caller-produced intermediate-chain interoperability artifact";
    let b = binding(bytes);
    let source = sources();
    let id = ReleaseIdentity {
        product: "regen-cross-language",
        version: "2.0.0",
        source_bindings: &source,
        test_only: true,
    };
    let inputs = [ArtifactInput {
        name: "payload.bin",
        binding: &b,
        bytes,
    }];
    // A direct-root fixture cannot accidentally make this regression pass.
    let missing = temp.0.join("missing-chain");
    assert!(
        sign_artifacts(
            &inputs,
            &id,
            &missing,
            &signer,
            &Limits::default(),
            &NeverCancel
        )
        .is_err()
    );
    assert!(!missing.exists());
    signer.chain = Some(chain_path);
    let rust_bundle = temp.0.join("rust-bundle");
    sign_artifacts(
        &inputs,
        &id,
        &rust_bundle,
        &signer,
        &Limits::default(),
        &NeverCancel,
    )
    .unwrap();
    verify_artifacts(
        &rust_bundle,
        &inputs,
        &id,
        &signer.trust,
        &Limits::default(),
        &NeverCancel,
    )
    .unwrap();
    let artifact = temp.0.join("payload.bin");
    std::fs::write(&artifact, bytes).unwrap();
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/code_signing.py");
    let python_operation = |operation: &str, bundle: &Path, roots: &Path, pin: &str| {
        let mut command = Command::new(&python);
        forward_llvm_profile(command.env_clear())
            .env("HOME", &temp.0)
            .env("LC_ALL", "C")
            .arg(&script)
            .arg(operation)
            .args([
                "--product",
                id.product,
                "--version",
                id.version,
                "--signer-sha256",
                pin,
            ])
            .arg("--openssl")
            .arg(&signer.trust.openssl)
            .arg("--trust-roots")
            .arg(roots)
            .stdin(Stdio::null())
            .stdout(Stdio::null());
        if operation == "sign" {
            command
                .arg("--test-only")
                .arg("--artifact")
                .arg(format!("payload.bin={}", artifact.display()))
                .arg("--source-binding")
                .arg(format!("source={}", source["source"]))
                .arg("--certificate")
                .arg(&signer.certificate)
                .arg("--private-key")
                .arg(&signer.private_key)
                .arg("--chain")
                .arg(signer.chain.as_ref().unwrap())
                .arg("--output")
                .arg(bundle);
            if let Some(password) = &signer.password_file {
                command.arg("--password-file").arg(password);
            }
        } else {
            command
                .arg("--allow-test-signatures")
                .arg("--bundle")
                .arg(bundle);
        }
        command
            .status()
            .expect("explicit Python signing operation must execute")
            .success()
    };
    assert!(
        python_operation(
            "verify",
            &rust_bundle,
            &signer.trust.trust_roots,
            &signer.trust.signer_sha256
        ),
        "Rust to Python chain verification"
    );
    let python_bundle = temp.0.join("python-bundle");
    assert!(
        python_operation(
            "sign",
            &python_bundle,
            &signer.trust.trust_roots,
            &signer.trust.signer_sha256
        ),
        "Python chain signing"
    );
    verify_artifacts(
        &python_bundle,
        &inputs,
        &id,
        &signer.trust,
        &Limits::default(),
        &NeverCancel,
    )
    .unwrap();
    let mut wrong = TrustOptions {
        openssl: signer.trust.openssl.clone(),
        trust_roots: root.join("wrong-roots.pem"),
        signer_sha256: signer.trust.signer_sha256.clone(),
        crls: vec![],
        allow_test_only: true,
    };
    for bundle in [&rust_bundle, &python_bundle] {
        assert!(
            verify_artifacts(
                bundle,
                &inputs,
                &id,
                &wrong,
                &Limits::default(),
                &NeverCancel
            )
            .is_err(),
            "embedded root must not replace independent roots"
        );
        assert!(
            !python_operation("verify", bundle, &wrong.trust_roots, &wrong.signer_sha256),
            "Python must refuse unrelated roots"
        );
    }
    wrong.trust_roots = signer.trust.trust_roots.clone();
    wrong.signer_sha256 = "0".repeat(64);
    for bundle in [&rust_bundle, &python_bundle] {
        assert!(
            verify_artifacts(
                bundle,
                &inputs,
                &id,
                &wrong,
                &Limits::default(),
                &NeverCancel
            )
            .is_err(),
            "leaf pin remains mandatory"
        );
        assert!(
            !python_operation("verify", bundle, &wrong.trust_roots, &wrong.signer_sha256),
            "Python must refuse the wrong leaf pin"
        );
    }
}

// ---- Signature kinds, hardware-first rules and OpenPGP. Ordinary tests need no tool or key. ----
fn missing_path(leaf: &str) -> PathBuf {
    #[cfg(target_os = "linux")]
    let base = PathBuf::from("/tmp");
    #[cfg(not(target_os = "linux"))]
    let base = std::path::absolute(std::env::temp_dir()).unwrap();
    base.join(format!("regen-signing-missing-{}", std::process::id()))
        .join(leaf)
}
fn quiet(_: &str) {}
static QUIET: fn(&str) = quiet;
fn text_binding(bytes: &[u8]) -> ArtifactStorage {
    ArtifactStorage::capture(
        "original-output",
        "output",
        "text/plain",
        BindingStorage::new(
            "signing-test-bytes",
            "1.0.0",
            regen_core::sha256(b"signing-test-profile"),
        )
        .unwrap(),
        bytes,
    )
    .unwrap()
}
fn file_cms(key: CmsKey, password_file: Option<PathBuf>) -> Option<CmsSigner> {
    Some(CmsSigner {
        trust: trust(),
        certificate: "/missing/cert".into(),
        key,
        password_file,
        prompt: false,
        chain: None,
    })
}
fn release(cms: Option<CmsSigner>, openpgp: Option<OpenPgpSigner>) -> ReleaseSigner<'static> {
    ReleaseSigner {
        cms,
        openpgp,
        allow_test_only: true,
        allow_file_held_key: false,
        manifest_only: false,
        notice: &QUIET,
    }
}
fn missing_openpgp(clearsign: &[&str]) -> Option<OpenPgpSigner> {
    Some(OpenPgpSigner {
        gpg: missing_path("gpg"),
        home: missing_path("gnupg"),
        fingerprint: "A".repeat(40),
        clearsign: clearsign.iter().map(|s| (*s).to_owned()).collect(),
    })
}
#[test]
fn production_intent_refuses_a_file_held_cms_key_before_any_native_step() {
    let b = binding(b"original");
    let source = sources();
    let production = ReleaseIdentity {
        product: "regen-test",
        version: "2.0.0",
        source_bindings: &source,
        test_only: false,
    };
    let inputs = [ArtifactInput {
        name: "report.json",
        binding: &b,
        bytes: b"original",
    }];
    // Proves the production default: no workspace, tool or key is touched before the refusal.
    let refused = sign_release(
        &inputs,
        &production,
        Path::new("/missing/new-output"),
        &release(file_cms(CmsKey::File("/missing/key".into()), None), None),
        &Limits::default(),
        &NeverCancel,
    )
    .unwrap_err();
    assert!(refused.to_string().contains("token-held key"), "{refused}");
    // The original entry point has no override and therefore no production file-key path at all.
    let legacy = SignerOptions {
        trust: trust(),
        certificate: "/missing/cert".into(),
        private_key: "/missing/key".into(),
        password_file: None,
        chain: None,
    };
    assert!(
        sign_artifacts(
            &inputs,
            &production,
            Path::new("/missing/new-output"),
            &legacy,
            &Limits::default(),
            &NeverCancel
        )
        .unwrap_err()
        .to_string()
        .contains("token-held key")
    );
    // With the explicit override the same request gets past the rule and fails only on the absent parent.
    let mut overridden = release(file_cms(CmsKey::File("/missing/key".into()), None), None);
    overridden.allow_file_held_key = true;
    assert!(
        !sign_release(
            &inputs,
            &production,
            Path::new("/missing/new-output"),
            &overridden,
            &Limits::default(),
            &NeverCancel
        )
        .unwrap_err()
        .to_string()
        .contains("token-held key")
    );
}
#[test]
fn pkcs11_route_refuses_unsafe_uris_modules_and_a_missing_pin_file_before_any_token_contact() {
    assert_eq!(
        pkcs11_uri_refusal("pkcs11:token=Release;object=Code%20Signing;type=private"),
        None
    );
    assert_eq!(pkcs11_uri_refusal("pkcs11:id=%02"), None);
    for (uri, reason) in [
        ("file:/key.pem", "explicit pkcs11: URI"),
        ("pkcs11:", "bounded printable"),
        ("pkcs11:object=a b", "bounded printable"),
        ("pkcs11:object=key?pin-value=123456", "must not carry a PIN"),
        (
            "pkcs11:object=key?pin-source=file:/pin",
            "must not carry a PIN",
        ),
        (
            "pkcs11:object=key?module-path=/usr/lib/other.so",
            "must not select a module",
        ),
        ("pkcs11:object=key;type=cert", "private key object"),
    ] {
        assert!(
            pkcs11_uri_refusal(uri).is_some_and(|r| r.contains(reason)),
            "{uri}"
        );
    }
    let b = binding(b"original");
    let source = sources();
    let id = ReleaseIdentity {
        product: "regen-test",
        version: "2.0.0",
        source_bindings: &source,
        test_only: false,
    };
    let inputs = [ArtifactInput {
        name: "report.json",
        binding: &b,
        bytes: b"original",
    }];
    let provider = missing_path("modules");
    let module = missing_path("pkcs11-module");
    let pin = || Some(missing_path("pin"));
    let output = missing_path("new-output");
    assert!(!output.parent().unwrap().try_exists().unwrap());
    let token =
        |uri: &str, provider_path: &Path, provider_name: &str, module: &Path| CmsKey::Pkcs11 {
            uri: uri.into(),
            provider_path: provider_path.into(),
            provider_name: provider_name.into(),
            pkcs11_module: module.into(),
        };
    let attempt = |key: CmsKey, pin: Option<PathBuf>| {
        sign_release(
            &inputs,
            &id,
            &output,
            &release(file_cms(key, pin), None),
            &Limits::default(),
            &NeverCancel,
        )
        .unwrap_err()
        .to_string()
    };
    let good = "pkcs11:object=key;type=private";
    // No PIN file: refused without a prompt, a default PIN or a login attempt that could spend a retry.
    assert!(
        attempt(token(good, &provider, "pkcs11", &module), None)
            .contains("nothing guesses a PIN, defaults one or retries")
    );
    // The interactive route satisfies the PIN requirement without a file; both sources together refuse.
    let mut typed = release(
        file_cms(token(good, &provider, "pkcs11", &module), None),
        None,
    );
    typed.cms.as_mut().unwrap().prompt = true;
    let refused = sign_release(
        &inputs,
        &id,
        &output,
        &typed,
        &Limits::default(),
        &NeverCancel,
    )
    .unwrap_err();
    assert!(!refused.to_string().contains("PIN"), "{refused}");
    typed.cms.as_mut().unwrap().password_file = pin();
    assert!(
        sign_release(
            &inputs,
            &id,
            &output,
            &typed,
            &Limits::default(),
            &NeverCancel
        )
        .unwrap_err()
        .to_string()
        .contains("not both")
    );
    assert!(
        attempt(
            token(
                "pkcs11:object=key?pin-value=1",
                &provider,
                "pkcs11",
                &module
            ),
            pin()
        )
        .contains("must not carry a PIN")
    );
    for key in [
        token(good, Path::new("modules"), "pkcs11", &module),
        token(good, &provider, "../pkcs11", &module),
        token(good, &provider, "pkcs11", Path::new("pkcs11-module")),
    ] {
        let refused = attempt(key, pin());
        assert!(
            refused.contains("explicit absolute OpenSSL provider directory"),
            "{refused}"
        );
    }
    // A valid token route reaches the backend: absent output parent on Linux, unsupported elsewhere.
    let refused = attempt(token(good, &provider, "pkcs11", &module), pin());
    #[cfg(target_os = "linux")]
    assert!(refused.contains("native no-follow custody"), "{refused}");
    #[cfg(not(target_os = "linux"))]
    assert!(
        refused.contains("this platform is unsupported"),
        "{refused}"
    );
}
#[test]
fn clearsign_exactness_refusals_say_why() {
    assert_eq!(
        clearsign_refusal(b"alpha\n\tbeta gamma\n\nlast line\n"),
        None
    );
    for (bytes, reason) in [
        (&b"alpha\r\nbeta\r\n"[..], "line endings"),
        (b"alpha\nbeta", "line endings"),
        (b"", "line endings"),
        (b"alpha \nbeta\n", "trailing whitespace"),
        (b"alpha\t\nbeta\n", "trailing whitespace"),
        (b"alpha\n- item\n", "dash escaping"),
        (b"-----BEGIN PGP SIGNATURE-----\n", "dash escaping"),
        (b"From here\n", "dash escaping"),
        (b"alpha\x00beta\n", "control characters"),
        (b"\xff\xfe\n", "not UTF-8"),
    ] {
        assert!(
            clearsign_refusal(bytes).is_some_and(|r| r.contains(reason)),
            "{bytes:?}"
        );
    }
    let source = sources();
    let id = ReleaseIdentity {
        product: "regen-test",
        version: "2.0.0",
        source_bindings: &source,
        test_only: true,
    };
    let output = missing_path("new-output");
    let attempt = |input: ArtifactInput<'_>, select: &[&str]| {
        sign_release(
            &[input],
            &id,
            &output,
            &release(None, missing_openpgp(select)),
            &Limits::default(),
            &NeverCancel,
        )
        .unwrap_err()
        .to_string()
    };
    // The refusal reaches the operator with its reason, before GnuPG or the key is touched.
    let crlf = text_binding(b"alpha\r\n");
    assert!(
        attempt(
            ArtifactInput {
                name: "notes.txt",
                binding: &crlf,
                bytes: b"alpha\r\n"
            },
            &["notes.txt"]
        )
        .contains("line endings")
    );
    let spaced = text_binding(b"alpha \n");
    assert!(
        attempt(
            ArtifactInput {
                name: "notes.txt",
                binding: &spaced,
                bytes: b"alpha \n"
            },
            &["notes.txt"]
        )
        .contains("trailing whitespace")
    );
    let dashed = text_binding(b"- alpha\n");
    assert!(
        attempt(
            ArtifactInput {
                name: "notes.txt",
                binding: &dashed,
                bytes: b"- alpha\n"
            },
            &["notes.txt"]
        )
        .contains("dash escaping")
    );
    let binary = binding(b"alpha\n");
    assert!(
        attempt(
            ArtifactInput {
                name: "notes.bin",
                binding: &binary,
                bytes: b"alpha\n"
            },
            &["notes.bin"]
        )
        .contains("media type is not text")
    );
    let clean = text_binding(b"alpha\n");
    assert!(
        attempt(
            ArtifactInput {
                name: "notes.txt",
                binding: &clean,
                bytes: b"alpha\n"
            },
            &["other.txt"]
        )
        .contains("names no selected artifact")
    );
    assert!(
        attempt(
            ArtifactInput {
                name: "notes.txt",
                binding: &clean,
                bytes: b"alpha\n"
            },
            &["notes.txt", "notes.txt"]
        )
        .contains("duplicate clearsign")
    );
    assert!(
        attempt(
            ArtifactInput {
                name: "notes.asc",
                binding: &clean,
                bytes: b"alpha\n"
            },
            &[]
        )
        .contains(".asc are reserved")
    );
    #[cfg(not(target_os = "linux"))]
    assert!(
        attempt(
            ArtifactInput {
                name: "notes.txt",
                binding: &clean,
                bytes: b"alpha\n"
            },
            &["notes.txt"]
        )
        .contains("this platform is unsupported")
    );
}
#[test]
fn signature_kinds_and_pins_are_explicit() {
    let b = binding(b"original");
    let source = sources();
    let id = ReleaseIdentity {
        product: "regen-test",
        version: "2.0.0",
        source_bindings: &source,
        test_only: true,
    };
    let inputs = [ArtifactInput {
        name: "report.json",
        binding: &b,
        bytes: b"original",
    }];
    assert!(
        sign_release(
            &inputs,
            &id,
            Path::new("/missing/new-output"),
            &release(None, None),
            &Limits::default(),
            &NeverCancel
        )
        .unwrap_err()
        .to_string()
        .contains("at least one signature kind")
    );
    for fingerprint in [
        "19C98D559C8F21BB".to_owned(),
        "a".repeat(40),
        "A".repeat(41),
        format!("{} ", "A".repeat(39)),
    ] {
        assert!(!valid_openpgp_fingerprint(&fingerprint));
        let mut signer = missing_openpgp(&[]);
        signer.as_mut().unwrap().fingerprint = fingerprint;
        assert!(
            sign_release(
                &inputs,
                &id,
                Path::new("/missing/new-output"),
                &release(None, signer),
                &Limits::default(),
                &NeverCancel
            )
            .unwrap_err()
            .to_string()
            .contains("full uppercase OpenPGP fingerprint")
        );
    }
    assert!(
        valid_openpgp_fingerprint(&"A".repeat(40)) && valid_openpgp_fingerprint(&"0".repeat(64))
    );
    let no_kind = ReleaseTrust {
        cms: None,
        openpgp: None,
        allow_test_only: true,
        verification_time: None,
    };
    assert!(
        verify_release(
            Path::new("/missing/bundle"),
            &inputs,
            &id,
            &no_kind,
            &Limits::default(),
            &NeverCancel
        )
        .unwrap_err()
        .to_string()
        .contains("at least one signature kind")
    );
    // A verification time is explicit or absent; zero and absurd values are not silently read as "now".
    let timed = ReleaseTrust {
        cms: Some(trust()),
        openpgp: None,
        allow_test_only: true,
        verification_time: Some(0),
    };
    assert!(
        verify_release(
            Path::new("/missing/bundle"),
            &inputs,
            &id,
            &timed,
            &Limits::default(),
            &NeverCancel
        )
        .unwrap_err()
        .to_string()
        .contains("verification time")
    );
}
#[cfg(target_os = "linux")]
#[test]
fn signer_record_is_a_fresh_private_file_and_public_custody_has_no_identifier_field() {
    use std::os::unix::fs::PermissionsExt;
    let temp = Temp::new();
    let target = temp.0.join("signer-record.json");
    let record = SignerRecord {
        format: "critx-signer-record/1".into(),
        manifest_sha256: "a".repeat(64),
        openpgp_card_serial: Some("D2760001240103040006123456780000".into()),
        pkcs11_uri: None,
        handling: "private".into(),
    };
    write_signer_record(&target, &record).unwrap();
    assert_eq!(
        std::fs::metadata(&target).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert!(
        std::fs::read_to_string(&target)
            .unwrap()
            .contains("D2760001240103040006123456780000")
    );
    assert!(
        write_signer_record(&target, &record)
            .unwrap_err()
            .to_string()
            .contains("fresh file")
    );
    // The public custody statement cannot carry a serial: its closed field set has nowhere to put one.
    let custody = KeyCustody {
        kind: "openpgp".into(),
        held: "card".into(),
        application: "openpgp".into(),
        production_file_key_override: false,
        basis: "signer-side observation".into(),
    };
    let public: serde_json::Value = serde_json::to_value(&custody).unwrap();
    // A set: serde_json keeps insertion order here (regen-core enables preserve_order), so the order is not part of the claim.
    assert_eq!(
        public
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect::<std::collections::BTreeSet<_>>(),
        [
            "application",
            "basis",
            "held",
            "kind",
            "production_file_key_override"
        ]
        .into()
    );
}

// ---- Throwaway software keys in a temporary GnuPG home: never a card, never a repository key. ----
#[cfg(target_os = "linux")]
struct Keyring {
    gpg: PathBuf,
    home: PathBuf,
    fingerprint: String,
    public_key: PathBuf,
}
#[cfg(target_os = "linux")]
impl Keyring {
    fn run(&self, faked: Option<&str>, args: &[&str]) -> std::process::Output {
        let mut command = std::process::Command::new(&self.gpg);
        forward_llvm_profile(command.env_clear())
            .env("HOME", self.home.parent().unwrap())
            .env("LC_ALL", "C")
            .arg("--homedir")
            .arg(&self.home)
            .args(["--no-options", "--batch", "--no-tty"]);
        if let Some(time) = faked {
            command.args(["--faked-system-time", time]);
        }
        command.args(args).output().unwrap()
    }
    fn ok(&self, faked: Option<&str>, args: &[&str]) {
        let out = self.run(faked, args);
        assert!(
            out.status.success(),
            "gpg {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    /// Batch mode, no passphrase; the agent of this home cannot reach a smartcard daemon.
    fn new(temp: &Temp, name: &str, created: Option<&str>, expiry: &str) -> Self {
        use std::os::unix::fs::PermissionsExt;
        let gpg = PathBuf::from(
            std::env::var_os("CRITX_TEST_GPG")
                .expect("explicit absolute GnuPG executable required"),
        );
        let home = temp.0.join(name);
        std::fs::create_dir(&home).unwrap();
        std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::write(home.join("gpg-agent.conf"), "disable-scdaemon\n").unwrap();
        let mut ring = Self {
            gpg,
            home,
            fingerprint: String::new(),
            public_key: temp.0.join(format!("{name}.asc")),
        };
        ring.ok(
            created,
            &[
                "--passphrase",
                "",
                "--pinentry-mode",
                "loopback",
                "--quick-gen-key",
                &format!("Throwaway {name} <{name}@example.invalid>"),
                "ed25519",
                "sign",
                expiry,
            ],
        );
        let listing =
            String::from_utf8(ring.run(None, &["--with-colons", "--list-keys"]).stdout).unwrap();
        ring.fingerprint = listing
            .lines()
            .find_map(|l| l.strip_prefix("fpr:"))
            .expect("fingerprint")
            .trim_matches(':')
            .to_owned();
        ring.export();
        ring
    }
    fn export(&self) {
        let _ = std::fs::remove_file(&self.public_key);
        self.ok(
            None,
            &[
                "--armor",
                "--output",
                self.public_key.to_str().unwrap(),
                "--export",
                &self.fingerprint,
            ],
        );
    }
    fn signer(&self, clearsign: &[&str]) -> ReleaseSigner<'static> {
        release(
            None,
            Some(OpenPgpSigner {
                gpg: self.gpg.clone(),
                home: self.home.clone(),
                fingerprint: self.fingerprint.clone(),
                clearsign: clearsign.iter().map(|s| (*s).to_owned()).collect(),
            }),
        )
    }
    fn trust(&self) -> ReleaseTrust {
        ReleaseTrust {
            cms: None,
            openpgp: Some(OpenPgpTrust {
                gpg: self.gpg.clone(),
                public_key: self.public_key.clone(),
                fingerprint: self.fingerprint.clone(),
            }),
            allow_test_only: true,
            verification_time: None,
        }
    }
}
#[cfg(target_os = "linux")]
impl Drop for Keyring {
    fn drop(&mut self) {
        let _ = forward_llvm_profile(
            std::process::Command::new(self.gpg.with_file_name("gpgconf")).env_clear(),
        )
        .arg("--homedir")
        .arg(&self.home)
        .args(["--kill", "all"])
        .status();
    }
}
#[cfg(target_os = "linux")]
fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
}
#[cfg(target_os = "linux")]
fn refusal(result: Result<SigningReceipt>) -> String {
    result.unwrap_err().to_string()
}
#[cfg(target_os = "linux")]
const REPORT: &[u8] =
    br#"{"format":"signing-fixture/1","message":"caller-produced artifact bytes"}"#;
#[cfg(target_os = "linux")]
const NOTES: &[u8] = b"Release notes\n\nSigned text keeps its exact bytes.\n";
#[cfg(target_os = "linux")]
#[test]
#[ignore = "generates throwaway software keys with the explicit GnuPG 2.2+ in CRITX_TEST_GPG; parent executes"]
fn openpgp_roundtrip_stock_verification_and_refusals() {
    let temp = Temp::new();
    let signer_ring = Keyring::new(&temp, "signer", None, "2y");
    let other = Keyring::new(&temp, "other", None, "2y");
    let (report, notes) = (binding(REPORT), text_binding(NOTES));
    let source = sources();
    let id = ReleaseIdentity {
        product: "regen-openpgp-report",
        version: "2.0.0",
        source_bindings: &source,
        test_only: true,
    };
    let inputs = [
        ArtifactInput {
            name: "report.json",
            binding: &report,
            bytes: REPORT,
        },
        ArtifactInput {
            name: "notes.txt",
            binding: &notes,
            bytes: NOTES,
        },
    ];
    let bundle = temp.0.join("signed");
    let limits = Limits::default();
    let (signed, record) = sign_release(
        &inputs,
        &id,
        &bundle,
        &signer_ring.signer(&["notes.txt"]),
        &limits,
        &NeverCancel,
    )
    .unwrap();
    assert_eq!(signed.manifest.format, "critx-signed-release/2");
    assert_eq!(signed.signature_status, "verified_test_only");
    assert_eq!(signed.signature_kinds, ["openpgp"]);
    assert_eq!(signed.verified_kinds, ["openpgp"]);
    assert_eq!(signed.evaluation_time, "host-clock");
    let observed = signed.openpgp.as_ref().unwrap();
    assert_eq!(observed.fingerprint, signer_ring.fingerprint);
    assert_eq!(observed.primary_fingerprint, signer_ring.fingerprint);
    assert_eq!(observed.key_state, "valid");
    assert_eq!(signed.key_custody.len(), 1);
    assert_eq!(signed.key_custody[0].held, "file");
    assert!(!signed.key_custody[0].production_file_key_override);
    assert!(
        record.openpgp_card_serial.is_none()
            && record.manifest_sha256
                == regen_core::sha256(&std::fs::read(bundle.join("manifest.json")).unwrap())
    );
    let public = serde_json::to_string(&signed).unwrap();
    assert!(
        !public.contains(temp.0.to_str().unwrap()),
        "receipt names no home or key path"
    );
    // Artifact bytes stay exactly as produced; the companion carries the same text verbatim.
    assert_eq!(std::fs::read(bundle.join("report.json")).unwrap(), REPORT);
    assert_eq!(std::fs::read(bundle.join("notes.txt")).unwrap(), NOTES);
    let mut names: Vec<_> = std::fs::read_dir(&bundle)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    assert_eq!(
        names,
        [
            "manifest.json",
            "manifest.json.asc",
            "notes.txt",
            "notes.txt.asc",
            "notes.txt.clearsigned.asc",
            "report.json",
            "report.json.asc"
        ]
    );
    let companion = std::fs::read_to_string(bundle.join("notes.txt.clearsigned.asc")).unwrap();
    assert!(companion.starts_with(&format!(
        "-----BEGIN PGP SIGNED MESSAGE-----\nHash: SHA512\n\n{}\n-----BEGIN PGP SIGNATURE-----\n",
        std::str::from_utf8(NOTES).unwrap()
    )));
    let verified = verify_release(
        &bundle,
        &inputs,
        &id,
        &signer_ring.trust(),
        &limits,
        &NeverCancel,
    )
    .unwrap();
    assert_eq!(verified.manifest, signed.manifest);
    assert!(
        verified.key_custody.is_empty(),
        "a recipient cannot observe key custody"
    );
    // Verifiable without ReGen: stock gpg, a fresh home, only the public key file.
    let stock = temp.0.join("stock-home");
    std::fs::create_dir(&stock).unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&stock, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let gpg = |args: &[&str]| {
        let mut command = std::process::Command::new(&signer_ring.gpg);
        forward_llvm_profile(command.env_clear())
            .env("HOME", &temp.0)
            .env("LC_ALL", "C")
            .arg("--homedir")
            .arg(&stock)
            .args([
                "--batch",
                "--no-tty",
                "--no-autostart",
                "--trust-model",
                "always",
                "--status-fd",
                "1",
            ])
            .args(args)
            .current_dir(&bundle);
        #[expect(clippy::unwrap_used, reason = "J-TEST: fixture gpg verification")]
        command.output().unwrap()
    };
    assert!(
        gpg(&["--import", signer_ring.public_key.to_str().unwrap()])
            .status
            .success()
    );
    for (signature, content) in [
        ("report.json.asc", "report.json"),
        ("notes.txt.asc", "notes.txt"),
        ("manifest.json.asc", "manifest.json"),
    ] {
        let out = gpg(&["--verify", signature, content]);
        assert!(
            out.status.success()
                && String::from_utf8_lossy(&out.stdout)
                    .contains(&format!("VALIDSIG {}", signer_ring.fingerprint)),
            "stock gpg --verify {signature}"
        );
    }
    assert!(
        gpg(&["--verify", "notes.txt.clearsigned.asc"])
            .status
            .success(),
        "stock gpg verifies the clearsigned companion"
    );
    // Recipient opt-in, pins and explicit key file.
    let mut trust = signer_ring.trust();
    trust.allow_test_only = false;
    assert!(
        refusal(verify_release(
            &bundle,
            &inputs,
            &id,
            &trust,
            &limits,
            &NeverCancel
        ))
        .contains("test-only")
    );
    // Wrong signer: another key's file and pin cannot authenticate this bundle.
    assert!(
        refusal(verify_release(
            &bundle,
            &inputs,
            &id,
            &other.trust(),
            &limits,
            &NeverCancel
        ))
        .contains("explicit public key file does not contain")
    );
    // Wrong fingerprint: the right key file under another pin is refused before any signature is read.
    let mut trust = signer_ring.trust();
    trust.openpgp.as_mut().unwrap().fingerprint = other.fingerprint.clone();
    assert!(
        refusal(verify_release(
            &bundle,
            &inputs,
            &id,
            &trust,
            &limits,
            &NeverCancel
        ))
        .contains("does not contain the pinned fingerprint")
    );
    // The explicit key file is one public key: two keys, or a file that also holds a secret key, refuse.
    let two = temp.0.join("two-keys.asc");
    std::fs::write(
        &two,
        [
            std::fs::read(&signer_ring.public_key).unwrap(),
            std::fs::read(&other.public_key).unwrap(),
        ]
        .concat(),
    )
    .unwrap();
    let mut trust = signer_ring.trust();
    trust.openpgp.as_mut().unwrap().public_key = two;
    assert!(
        refusal(verify_release(
            &bundle,
            &inputs,
            &id,
            &trust,
            &limits,
            &NeverCancel
        ))
        .contains("exactly one public key")
    );
    let secret = temp.0.join("secret-key.asc");
    signer_ring.ok(
        None,
        &[
            "--armor",
            "--pinentry-mode",
            "loopback",
            "--passphrase",
            "",
            "--output",
            secret.to_str().unwrap(),
            "--export-secret-keys",
            &signer_ring.fingerprint,
        ],
    );
    trust.openpgp.as_mut().unwrap().public_key = secret;
    assert!(
        refusal(verify_release(
            &bundle,
            &inputs,
            &id,
            &trust,
            &limits,
            &NeverCancel
        ))
        .contains("exactly one public key")
    );
    // Tampering with any member refuses.
    for leaf in [
        "report.json",
        "notes.txt",
        "manifest.json",
        "manifest.json.asc",
        "report.json.asc",
        "notes.txt.clearsigned.asc",
    ] {
        let path = bundle.join(leaf);
        let original = std::fs::read(&path).unwrap();
        let mut changed = original.clone();
        changed.push(b' ');
        std::fs::write(&path, &changed).unwrap();
        assert!(
            verify_release(
                &bundle,
                &inputs,
                &id,
                &signer_ring.trust(),
                &limits,
                &NeverCancel
            )
            .is_err(),
            "tamper {leaf}"
        );
        std::fs::write(path, &original).unwrap();
    }
    std::fs::write(bundle.join("extra"), b"not inventoried").unwrap();
    assert!(
        refusal(verify_release(
            &bundle,
            &inputs,
            &id,
            &signer_ring.trust(),
            &limits,
            &NeverCancel
        ))
        .contains("missing or extra")
    );
    std::fs::remove_file(bundle.join("extra")).unwrap();
    // A valid signature by a key that only another keyring holds: the explicit key file does not contain it.
    let manifest_signature = std::fs::read(bundle.join("manifest.json.asc")).unwrap();
    std::fs::remove_file(bundle.join("manifest.json.asc")).unwrap();
    other.ok(
        None,
        &[
            "--digest-algo",
            "SHA512",
            "--local-user",
            &format!("{}!", other.fingerprint),
            "--armor",
            "--detach-sign",
            "--output",
            bundle.join("manifest.json.asc").to_str().unwrap(),
            bundle.join("manifest.json").to_str().unwrap(),
        ],
    );
    assert!(
        refusal(verify_release(
            &bundle,
            &inputs,
            &id,
            &signer_ring.trust(),
            &limits,
            &NeverCancel
        ))
        .contains("explicit public key file does not contain")
    );
    std::fs::write(bundle.join("manifest.json.asc"), &manifest_signature).unwrap();
    // Weak digest: GnuPG itself accepts this SHA-1 signature by the pinned key; the policy does not.
    let report_signature = std::fs::read(bundle.join("report.json.asc")).unwrap();
    std::fs::remove_file(bundle.join("report.json.asc")).unwrap();
    signer_ring.ok(
        None,
        &[
            "--digest-algo",
            "SHA1",
            "--local-user",
            &format!("{}!", signer_ring.fingerprint),
            "--armor",
            "--detach-sign",
            "--output",
            bundle.join("report.json.asc").to_str().unwrap(),
            bundle.join("report.json").to_str().unwrap(),
        ],
    );
    assert!(
        gpg(&["--verify", "report.json.asc", "report.json"])
            .status
            .success(),
        "stock GnuPG alone would accept SHA-1 here"
    );
    assert!(
        refusal(verify_release(
            &bundle,
            &inputs,
            &id,
            &signer_ring.trust(),
            &limits,
            &NeverCancel
        ))
        .contains("weaker than SHA-256")
    );
    std::fs::write(bundle.join("report.json.asc"), &report_signature).unwrap();
    // An explicit verification time is recorded; a time before the signatures existed refuses.
    let mut trust = signer_ring.trust();
    trust.verification_time = Some(now() + 3600);
    let timed = verify_release(&bundle, &inputs, &id, &trust, &limits, &NeverCancel).unwrap();
    assert_eq!(
        (timed.evaluation_time.as_str(), timed.evaluated_at),
        ("verifier-chosen", trust.verification_time)
    );
    trust.verification_time = Some(observed.signature_created - 60);
    assert!(
        verify_release(&bundle, &inputs, &id, &trust, &limits, &NeverCancel).is_err(),
        "signatures newer than the chosen time are refused"
    );
    verify_release(
        &bundle,
        &inputs,
        &id,
        &signer_ring.trust(),
        &limits,
        &NeverCancel,
    )
    .unwrap();
    // No clobber, and no leftover private workspace beside the bundle.
    assert!(
        sign_release(
            &inputs,
            &id,
            &bundle,
            &signer_ring.signer(&[]),
            &limits,
            &NeverCancel
        )
        .unwrap_err()
        .to_string()
        .contains("no clobber")
    );
    assert!(std::fs::read_dir(&temp.0).unwrap().all(|e| {
        !e.unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with(".critx-sign-")
    }));
}
#[cfg(target_os = "linux")]
#[test]
#[ignore = "generates throwaway software keys with the explicit GnuPG 2.2+ in CRITX_TEST_GPG; parent executes"]
fn openpgp_expiry_keeps_earlier_signatures_and_revocation_invalidates() {
    let temp = Temp::new();
    let (report, source) = (binding(REPORT), sources());
    let limits = Limits::default();
    let id = ReleaseIdentity {
        product: "regen-openpgp-report",
        version: "2.0.0",
        source_bindings: &source,
        test_only: true,
    };
    let inputs = [ArtifactInput {
        name: "report.json",
        binding: &report,
        bytes: REPORT,
    }];
    // A key that expired long ago cannot sign at all.
    let expired = Keyring::new(&temp, "expired", Some("20240101T000000"), "30d");
    assert!(
        sign_release(
            &inputs,
            &id,
            &temp.0.join("expired-bundle"),
            &expired.signer(&[]),
            &limits,
            &NeverCancel
        )
        .unwrap_err()
        .to_string()
        .contains("not a usable signing key")
    );
    assert!(!temp.0.join("expired-bundle").exists());
    // Created ten days ago, valid for twenty: it signs today.
    let created = now() - 10 * 86400;
    let ring = Keyring::new(&temp, "aging", Some(&created.to_string()), "20d");
    let bundle = temp.0.join("signed");
    let (signed, _) = sign_release(
        &inputs,
        &id,
        &bundle,
        &ring.signer(&[]),
        &limits,
        &NeverCancel,
    )
    .unwrap();
    assert_eq!(signed.openpgp.as_ref().unwrap().key_state, "valid");
    // Evaluated after the key expired, the earlier signature stays valid and the receipt says so.
    let mut trust = ring.trust();
    trust.verification_time = Some(now() + 30 * 86400);
    assert_eq!(
        verify_release(&bundle, &inputs, &id, &trust, &limits, &NeverCancel)
            .unwrap()
            .openpgp
            .unwrap()
            .key_state,
        "expired_after_signature"
    );
    // The same key, republished with an expiry that precedes the signature: signed after expiry, refused.
    ring.ok(
        Some(&(created + 86400).to_string()),
        &["--quick-set-expire", &ring.fingerprint, "1d"],
    );
    ring.export();
    assert!(
        refusal(verify_release(
            &bundle,
            &inputs,
            &id,
            &ring.trust(),
            &limits,
            &NeverCancel
        ))
        .contains("after its key expired")
    );
    // Revocation in the supplied key file invalidates, whatever verification time is chosen.
    let revoked = Keyring::new(&temp, "revoked", None, "2y");
    let bundle = temp.0.join("signed-then-revoked");
    sign_release(
        &inputs,
        &id,
        &bundle,
        &revoked.signer(&[]),
        &limits,
        &NeverCancel,
    )
    .unwrap();
    verify_release(
        &bundle,
        &inputs,
        &id,
        &revoked.trust(),
        &limits,
        &NeverCancel,
    )
    .unwrap();
    let certificate = std::fs::read_to_string(
        revoked
            .home
            .join("openpgp-revocs.d")
            .join(format!("{}.rev", revoked.fingerprint)),
    )
    .unwrap()
    .replace(":-----BEGIN", "-----BEGIN");
    let revocation = temp.0.join("revocation.asc");
    std::fs::write(&revocation, certificate).unwrap();
    revoked.ok(None, &["--import", revocation.to_str().unwrap()]);
    revoked.export();
    assert!(
        refusal(verify_release(
            &bundle,
            &inputs,
            &id,
            &revoked.trust(),
            &limits,
            &NeverCancel
        ))
        .contains("revoked")
    );
    let mut trust = revoked.trust();
    trust.verification_time = Some(now() + 60);
    assert!(
        refusal(verify_release(
            &bundle,
            &inputs,
            &id,
            &trust,
            &limits,
            &NeverCancel
        ))
        .contains("revoked")
    );
    assert!(
        sign_release(
            &inputs,
            &id,
            &temp.0.join("revoked-bundle"),
            &revoked.signer(&[]),
            &limits,
            &NeverCancel
        )
        .unwrap_err()
        .to_string()
        .contains("not a usable signing key")
    );
}
#[cfg(target_os = "linux")]
#[test]
#[ignore = "generates throwaway software keys with the explicit GnuPG 2.2+ in CRITX_TEST_GPG; parent executes"]
fn openpgp_production_default_manifest_scope_and_preflight() {
    let temp = Temp::new();
    let ring = Keyring::new(&temp, "signer", None, "2y");
    let limits = Limits::default();
    let (report, notes) = (binding(REPORT), text_binding(NOTES));
    let source = sources();
    let production = ReleaseIdentity {
        product: "regen-openpgp-report",
        version: "2.0.0",
        source_bindings: &source,
        test_only: false,
    };
    let inputs = [
        ArtifactInput {
            name: "report.json",
            binding: &report,
            bytes: REPORT,
        },
        ArtifactInput {
            name: "notes.txt",
            binding: &notes,
            bytes: NOTES,
        },
    ];
    // Production default: this key is file-held, so signing refuses and publishes nothing.
    let refused = temp.0.join("refused");
    assert!(
        sign_release(
            &inputs,
            &production,
            &refused,
            &ring.signer(&[]),
            &limits,
            &NeverCancel
        )
        .unwrap_err()
        .to_string()
        .contains("token-held key")
    );
    assert!(!refused.exists());
    // Preflight says the same in plain words, counts the private-key operations, and signs nothing.
    let report_lines = |signer: &ReleaseSigner<'_>, test_only: bool| {
        preflight(
            signer,
            test_only,
            false,
            inputs.len(),
            &limits,
            &NeverCancel,
        )
        .unwrap()
    };
    let blocked = report_lines(&ring.signer(&["notes.txt"]), false);
    assert!(
        !blocked.ready
            && blocked.lines.iter().any(|l| l.status == "refused"
                && l.detail
                    .contains("production signing would refuse this file-held key"))
    );
    assert!(
        blocked
            .lines
            .iter()
            .any(|l| l.check == "tool" && l.detail.starts_with("gpg (GnuPG) "))
    );
    assert!(blocked.lines.iter().any(|l| l.check == "key"
        && l.detail.contains(&ring.fingerprint)
        && l.detail.contains("primary key")));
    assert!(blocked.lines.iter().any(|l|l.check=="private-key operations" && l.detail.starts_with("4 with this key")),"manifest, two artifacts, one companion");
    let mut manifest_scope = ring.signer(&[]);
    manifest_scope.manifest_only = true;
    manifest_scope.allow_file_held_key = true;
    let ready = report_lines(&manifest_scope, false);
    assert!(
        ready.ready
            && ready
                .lines
                .iter()
                .any(|l| l.check == "private-key operations"
                    && l.detail.starts_with("1 with this key"))
    );
    assert!(
        ready
            .next
            .last()
            .unwrap()
            .starts_with("Run the same command without --preflight")
            && blocked
                .next
                .iter()
                .any(|s| s.contains("--allow-file-held-key"))
    );
    assert!(
        ready
            .lines
            .iter()
            .any(|l| l.status == "attention" && l.detail.contains("explicit override"))
    );
    let mut absent = ring.signer(&[]);
    absent.openpgp.as_mut().unwrap().fingerprint = "A".repeat(40);
    assert!(!report_lines(&absent, true).ready);
    assert_eq!(
        std::fs::read_dir(&temp.0)
            .unwrap()
            .filter(|e| e
                .as_ref()
                .unwrap()
                .file_name()
                .to_string_lossy()
                .contains("critx"))
            .count(),
        0
    );
    // The explicit override is recorded; manifest scope makes exactly one signature.
    let bundle = temp.0.join("signed");
    let (signed, _) = sign_release(
        &inputs,
        &production,
        &bundle,
        &manifest_scope,
        &limits,
        &NeverCancel,
    )
    .unwrap();
    assert_eq!(signed.signature_status, "verified_openpgp_signature");
    assert!(
        signed.key_custody[0].held == "file" && signed.key_custody[0].production_file_key_override
    );
    assert_eq!(
        signed.manifest.signatures.as_ref().unwrap().scope,
        "manifest"
    );
    let mut names: Vec<_> = std::fs::read_dir(&bundle)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    assert_eq!(
        names,
        [
            "manifest.json",
            "manifest.json.asc",
            "notes.txt",
            "report.json"
        ]
    );
    let mut trust = ring.trust();
    trust.allow_test_only = false;
    verify_release(&bundle, &inputs, &production, &trust, &limits, &NeverCancel).unwrap();
    // Manifest scope still binds every artifact: a changed artifact fails the digest comparison.
    std::fs::write(bundle.join("report.json"), b"changed").unwrap();
    assert!(
        refusal(verify_release(
            &bundle,
            &inputs,
            &production,
            &trust,
            &limits,
            &NeverCancel
        ))
        .contains("differs from signed byte binding")
    );
}
#[cfg(target_os = "linux")]
struct Pki {
    openssl: PathBuf,
    dir: PathBuf,
    pin: String,
}
#[cfg(target_os = "linux")]
impl Pki {
    fn run(&self, args: &[&str]) -> std::process::Output {
        let mut command = std::process::Command::new(&self.openssl);
        forward_llvm_profile(command.env_clear())
            .env("LC_ALL", "C")
            .env("OPENSSL_CONF", "/dev/null")
            .current_dir(&self.dir)
            .args(args);
        #[expect(clippy::unwrap_used, reason = "J-TEST: fixture openssl invocation")]
        command.output().unwrap()
    }
    fn ok(&self, args: &[&str]) -> Vec<u8> {
        let out = self.run(args);
        assert!(
            out.status.success(),
            "openssl {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        out.stdout
    }
    /// Throwaway root and code-signing leaf, valid for two days, in an owner-only directory.
    fn new(temp: &Temp) -> Self {
        use std::os::unix::fs::PermissionsExt;
        let openssl = PathBuf::from(
            std::env::var_os("CRITX_TEST_OPENSSL").expect("explicit OpenSSL3.5+ required"),
        );
        let dir = temp.0.join("pki");
        std::fs::create_dir(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        let mut pki = Self {
            openssl,
            dir,
            pin: String::new(),
        };
        pki.ok(&[
            "req",
            "-new",
            "-x509",
            "-newkey",
            "rsa:2048",
            "-noenc",
            "-days",
            "2",
            "-subj",
            "/CN=Throwaway test root",
            "-keyout",
            "root.key",
            "-out",
            "root.pem",
            "-addext",
            "basicConstraints=critical,CA:TRUE",
            "-addext",
            "keyUsage=critical,keyCertSign,cRLSign",
            "-addext",
            "subjectKeyIdentifier=hash",
            "-addext",
            "authorityKeyIdentifier=keyid:always",
        ]);
        std::fs::write(pki.dir.join("leaf.ext"),"basicConstraints=critical,CA:FALSE\nkeyUsage=critical,digitalSignature\nextendedKeyUsage=critical,codeSigning\nsubjectKeyIdentifier=hash\nauthorityKeyIdentifier=keyid:always\n").unwrap();
        pki.ok(&[
            "req",
            "-new",
            "-newkey",
            "rsa:2048",
            "-noenc",
            "-subj",
            "/CN=Throwaway test signer",
            "-keyout",
            "leaf.key",
            "-out",
            "leaf.csr",
        ]);
        pki.ok(&[
            "x509",
            "-req",
            "-in",
            "leaf.csr",
            "-CA",
            "root.pem",
            "-CAkey",
            "root.key",
            "-CAcreateserial",
            "-days",
            "2",
            "-extfile",
            "leaf.ext",
            "-out",
            "leaf.pem",
        ]);
        std::fs::set_permissions(
            pki.dir.join("leaf.key"),
            std::fs::Permissions::from_mode(0o600),
        )
        .unwrap();
        pki.pin = regen_core::sha256(&pki.ok(&["x509", "-in", "leaf.pem", "-outform", "DER"]));
        pki
    }
    fn trust(&self) -> TrustOptions {
        TrustOptions {
            openssl: self.openssl.clone(),
            trust_roots: self.dir.join("root.pem"),
            signer_sha256: self.pin.clone(),
            crls: vec![],
            allow_test_only: true,
        }
    }
    /// A CRL from the throwaway root, issued now; `revoke` first revokes the signing leaf.
    fn crl(&self, name: &str, revoke: bool) -> PathBuf {
        if !self.dir.join("ca.cnf").exists() {
            std::fs::write(self.dir.join("ca.cnf"),"[ca]\ndefault_ca=local\n[local]\ndatabase=index\nserial=serial\ncrlnumber=crlnumber\nnew_certs_dir=.\ncertificate=root.pem\nprivate_key=root.key\ndefault_md=sha256\ndefault_crl_days=1\nunique_subject=no\n").unwrap();
            std::fs::write(self.dir.join("index"), "").unwrap();
            std::fs::write(self.dir.join("crlnumber"), "1000\n").unwrap();
        }
        if revoke {
            self.ok(&["ca", "-config", "ca.cnf", "-revoke", "leaf.pem"]);
        }
        self.ok(&["ca", "-config", "ca.cnf", "-gencrl", "-out", name]);
        self.dir.join(name)
    }
    fn signer(&self, key: CmsKey, password_file: Option<PathBuf>) -> Option<CmsSigner> {
        Some(CmsSigner {
            trust: self.trust(),
            certificate: self.dir.join("leaf.pem"),
            key,
            password_file,
            prompt: false,
            chain: None,
        })
    }
}
#[cfg(target_os = "linux")]
#[test]
#[ignore = "generates a throwaway CA with the explicit OpenSSL3.5+ in CRITX_TEST_OPENSSL and throwaway keys with CRITX_TEST_GPG; parent executes"]
fn both_kinds_in_one_bundle_are_required_separately_and_verify_with_stock_tools() {
    let temp = Temp::new();
    let ring = Keyring::new(&temp, "signer", None, "2y");
    let pki = Pki::new(&temp);
    let limits = Limits::default();
    let (report, source) = (binding(REPORT), sources());
    let id = ReleaseIdentity {
        product: "regen-release",
        version: "2.0.0",
        source_bindings: &source,
        test_only: true,
    };
    let inputs = [ArtifactInput {
        name: "report.json",
        binding: &report,
        bytes: REPORT,
    }];
    let file_key = || pki.signer(CmsKey::File(pki.dir.join("leaf.key")), None);
    let mut both = ring.signer(&[]);
    both.cms = file_key();
    let ready = preflight(&both, true, false, inputs.len(), &limits, &NeverCancel).unwrap();
    assert!(ready.ready, "{:?}", ready.lines);
    assert!(ready.lines.iter().any(|l| l.kind == "cms"
        && l.check == "certificate"
        && l.detail.contains("matches the pin")));
    assert!(
        ready
            .lines
            .iter()
            .any(|l| l.kind == "cms" && l.check == "chain" && l.status == "ok")
            && ready.lines.iter().any(|l| l.kind == "cms"
                && l.check == "validity"
                && l.detail.contains("notAfter="))
    );
    assert_eq!(
        ready
            .lines
            .iter()
            .filter(
                |l| l.check == "private-key operations" && l.detail.starts_with("2 with this key")
            )
            .count(),
        2
    );
    let bundle = temp.0.join("signed");
    let (signed, _) = sign_release(&inputs, &id, &bundle, &both, &limits, &NeverCancel).unwrap();
    assert_eq!(signed.signature_kinds, ["cms", "openpgp"]);
    assert_eq!(signed.verified_kinds, ["cms", "openpgp"]);
    assert_eq!(signed.key_custody.len(), 2);
    let mut trust = ring.trust();
    trust.cms = Some(pki.trust());
    assert_eq!(
        verify_release(&bundle, &inputs, &id, &trust, &limits, &NeverCancel)
            .unwrap()
            .verified_kinds,
        ["cms", "openpgp"]
    );
    // Each kind is explicit: a verifier that supplies one kind's trust verifies that kind and sees the other declared.
    let only_openpgp =
        verify_release(&bundle, &inputs, &id, &ring.trust(), &limits, &NeverCancel).unwrap();
    assert_eq!(
        (
            only_openpgp.signature_kinds.len(),
            only_openpgp.verified_kinds.as_slice()
        ),
        (2, &["openpgp".to_owned()][..])
    );
    let only_cms = verify_release(
        &bundle,
        &inputs,
        &id,
        &ReleaseTrust {
            cms: Some(pki.trust()),
            openpgp: None,
            allow_test_only: true,
            verification_time: None,
        },
        &limits,
        &NeverCancel,
    )
    .unwrap();
    assert_eq!(only_cms.verified_kinds, ["cms"]);
    assert!(only_cms.openpgp.is_none() && only_cms.trust_roots.is_some());
    // Stock tools, no ReGen: the same checks an outside recipient can run.
    let out = pki.run(&[
        "cms",
        "-verify",
        "-binary",
        "-inform",
        "DER",
        "-in",
        bundle.join("report.json.p7s").to_str().unwrap(),
        "-content",
        bundle.join("report.json").to_str().unwrap(),
        "-nointern",
        "-certfile",
        bundle.join("signer.pem").to_str().unwrap(),
        "-CAfile",
        "root.pem",
        "-no-CApath",
        "-no-CAstore",
        "-purpose",
        "codesign",
        "-out",
        "/dev/null",
    ]);
    assert!(
        out.status.success(),
        "stock openssl cms -verify: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    std::fs::write(pki.dir.join("changed.json"), b"changed").unwrap();
    assert!(
        !pki.run(&[
            "cms",
            "-verify",
            "-binary",
            "-inform",
            "DER",
            "-in",
            bundle.join("report.json.p7s").to_str().unwrap(),
            "-content",
            "changed.json",
            "-nointern",
            "-certfile",
            bundle.join("signer.pem").to_str().unwrap(),
            "-CAfile",
            "root.pem",
            "-no-CApath",
            "-no-CAstore",
            "-purpose",
            "codesign",
            "-out",
            "/dev/null"
        ])
        .status
        .success()
    );
    // A CMS-only bundle keeps the original format and cannot satisfy a verifier that requires OpenPGP.
    let cms_only = temp.0.join("cms-only");
    let (legacy, _) = sign_release(
        &inputs,
        &id,
        &cms_only,
        &release(file_key(), None),
        &limits,
        &NeverCancel,
    )
    .unwrap();
    assert_eq!(legacy.manifest.format, "critx-signed-release/1");
    assert_eq!(legacy.signature_kinds, ["cms"]);
    assert!(
        verify_release(&cms_only, &inputs, &id, &trust, &limits, &NeverCancel).is_err(),
        "required OpenPGP kind is absent"
    );
    assert!(
        verify_release(
            &cms_only,
            &inputs,
            &id,
            &ring.trust(),
            &limits,
            &NeverCancel
        )
        .is_err()
    );
    verify_artifacts(&cms_only, &inputs, &id, &pki.trust(), &limits, &NeverCancel).unwrap();
    // An explicit verification time reaches OpenSSL: after the certificate's two days it refuses.
    let mut timed = ReleaseTrust {
        cms: Some(pki.trust()),
        openpgp: None,
        allow_test_only: true,
        verification_time: Some(now() + 60),
    };
    assert_eq!(
        verify_release(&cms_only, &inputs, &id, &timed, &limits, &NeverCancel)
            .unwrap()
            .evaluated_at,
        timed.verification_time
    );
    timed.verification_time = Some(now() + 10 * 86400);
    assert!(
        verify_release(&cms_only, &inputs, &id, &timed, &limits, &NeverCancel).is_err(),
        "certificate expired at the chosen time"
    );
    // Production with a file-held CMS key: only with the override, which the receipt records. Manifest scope: one CMS signature.
    let production = ReleaseIdentity {
        product: "regen-release",
        version: "2.0.0",
        source_bindings: &source,
        test_only: false,
    };
    let mut overridden = release(file_key(), None);
    overridden.allow_file_held_key = true;
    overridden.manifest_only = true;
    let scoped = temp.0.join("manifest-scope");
    let (receipt, _) = sign_release(
        &inputs,
        &production,
        &scoped,
        &overridden,
        &limits,
        &NeverCancel,
    )
    .unwrap();
    assert!(
        receipt.key_custody[0].production_file_key_override
            && receipt.signature_status == "verified_code_signing"
            && receipt.manifest.format == "critx-signed-release/2"
    );
    assert!(!scoped.join("report.json.p7s").exists() && scoped.join("manifest.p7s").exists());
    // Explicit CRLs: a current CRL is checked and reported; once the leaf is revoked, old and new bundles refuse.
    let mut with_crl = ReleaseTrust {
        cms: Some(pki.trust()),
        openpgp: None,
        allow_test_only: true,
        verification_time: None,
    };
    with_crl.cms.as_mut().unwrap().crls = vec![pki.crl("good.crl", false)];
    assert_eq!(
        verify_release(&cms_only, &inputs, &id, &with_crl, &limits, &NeverCancel)
            .unwrap()
            .revocation,
        "crl_checked"
    );
    with_crl.cms.as_mut().unwrap().crls = vec![pki.crl("revoked.crl", true)];
    assert!(
        verify_release(&cms_only, &inputs, &id, &with_crl, &limits, &NeverCancel).is_err(),
        "revoked signing certificate"
    );
    let mut revoked_signer = release(file_key(), None);
    revoked_signer.cms.as_mut().unwrap().trust.crls = vec![pki.dir.join("revoked.crl")];
    assert!(
        sign_release(
            &inputs,
            &id,
            &temp.0.join("revoked"),
            &revoked_signer,
            &limits,
            &NeverCancel
        )
        .is_err()
            && !temp.0.join("revoked").exists()
    );
    // The token route with the real OpenSSL: absent modules refuse before any signing command runs.
    let token = release(
        pki.signer(
            CmsKey::Pkcs11 {
                uri: "pkcs11:object=absent;type=private".into(),
                provider_path: temp.0.join("no-modules"),
                provider_name: "pkcs11".into(),
                pkcs11_module: temp.0.join("no-module.so"),
            },
            Some(pki.dir.join("leaf.key")),
        ),
        None,
    );
    assert!(
        sign_release(
            &inputs,
            &production,
            &temp.0.join("token"),
            &token,
            &limits,
            &NeverCancel
        )
        .unwrap_err()
        .to_string()
        .contains("provider directory is missing")
    );
    let unready = preflight(&token, false, false, inputs.len(), &limits, &NeverCancel).unwrap();
    assert!(
        !unready.ready
            && unready
                .lines
                .iter()
                .any(|l| l.check == "PIN retries" && l.status == "not_reported")
    );
    assert!(
        unready
            .next
            .last()
            .unwrap()
            .starts_with("Fix every [refused] line")
            && unready.next.iter().any(|s| s.contains("token's own tool"))
    );
    // The provider plumbing itself, without a token: a provider that exists here loads through the
    // /proc descriptor directory with the empty configuration; only the absent token key then refuses.
    let modules = String::from_utf8(pki.ok(&["version", "-m"])).unwrap();
    let modules = PathBuf::from(modules.split('"').nth(1).expect("MODULESDIR"));
    let loadable = |prompt: bool| {
        let mut signer = release(
            pki.signer(
                CmsKey::Pkcs11 {
                    uri: "pkcs11:object=absent;type=private".into(),
                    provider_path: modules.clone(),
                    provider_name: "legacy".into(),
                    pkcs11_module: modules.join("legacy.so"),
                },
                (!prompt).then(|| pki.dir.join("leaf.key")),
            ),
            None,
        );
        signer.cms.as_mut().unwrap().prompt = prompt;
        signer
    };
    let report = preflight(
        &loadable(false),
        false,
        false,
        inputs.len(),
        &limits,
        &NeverCancel,
    )
    .unwrap();
    assert!(
        report
            .lines
            .iter()
            .any(|l| l.check == "provider" && l.status == "ok"),
        "{:?}",
        report.lines
    );
    assert!(
        report
            .lines
            .iter()
            .any(|l| l.check == "private-key operations"
                && l.status == "attention"
                && l.detail.contains("--signature-scope manifest signs once"))
    );
    assert!(
        report
            .next
            .iter()
            .any(|s| s.contains("--signature-scope manifest"))
    );
    assert!(
        sign_release(
            &inputs,
            &production,
            &temp.0.join("no-token"),
            &loadable(false),
            &limits,
            &NeverCancel
        )
        .unwrap_err()
        .to_string()
        .contains("nothing could be read from the token")
    );
    // Interactive PIN without a controlling terminal: refused in the preflight and before any token contact.
    if std::fs::File::open("/dev/tty").is_err() {
        assert!(
            preflight(&loadable(true), false, false, 1, &limits, &NeverCancel)
                .unwrap()
                .lines
                .iter()
                .any(|l| l.check == "PIN source" && l.status == "refused")
        );
        assert!(
            sign_release(
                &inputs,
                &production,
                &temp.0.join("no-terminal"),
                &loadable(true),
                &limits,
                &NeverCancel
            )
            .unwrap_err()
            .to_string()
            .contains("needs a controlling terminal")
        );
    }
}
#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires CRITX_TEST_OPENSSL, CRITX_TEST_GPG and an absolute CRITX_TEST_PYTHON for scripts/code_signing.py; parent executes"]
fn python_packet_helper_verifies_the_cms_kind_of_rust_kinds_bundles() {
    let temp = Temp::new();
    let ring = Keyring::new(&temp, "signer", None, "2y");
    let pki = Pki::new(&temp);
    let limits = Limits::default();
    let python = PathBuf::from(
        std::env::var_os("CRITX_TEST_PYTHON")
            .expect("explicit trusted Python interpreter required"),
    );
    assert!(
        python.is_absolute(),
        "explicit absolute Python interpreter required"
    );
    let (report, source) = (binding(REPORT), sources());
    let id = ReleaseIdentity {
        product: "regen-release",
        version: "2.0.0",
        source_bindings: &source,
        test_only: true,
    };
    let inputs = [ArtifactInput {
        name: "report.json",
        binding: &report,
        bytes: REPORT,
    }];
    let file_key = || pki.signer(CmsKey::File(pki.dir.join("leaf.key")), None);
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/code_signing.py");
    let verify = |bundle: &Path| {
        let mut command = std::process::Command::new(&python);
        forward_llvm_profile(command.env_clear())
            .env("HOME", &temp.0)
            .env("LC_ALL", "C")
            .arg("-B")
            .arg(&script)
            .arg("verify")
            .args([
                "--product",
                id.product,
                "--version",
                id.version,
                "--signer-sha256",
                &pki.pin,
                "--allow-test-signatures",
            ])
            .arg("--openssl")
            .arg(&pki.openssl)
            .arg("--trust-roots")
            .arg(pki.dir.join("root.pem"))
            .arg("--bundle")
            .arg(bundle);
        #[expect(clippy::unwrap_used, reason = "J-TEST: fixture python verification")]
        command.output().unwrap()
    };
    // The normal hardware layout: one CMS signature over the manifest, artifacts bound by digest.
    let mut scoped = release(file_key(), None);
    scoped.manifest_only = true;
    let manifest_scope = temp.0.join("manifest-scope");
    sign_release(
        &inputs,
        &id,
        &manifest_scope,
        &scoped,
        &limits,
        &NeverCancel,
    )
    .unwrap();
    let out = verify(&manifest_scope);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let receipt: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(receipt["verified_kinds"], serde_json::json!(["cms"]));
    assert_eq!(receipt["manifest"]["signatures"]["scope"], "manifest");
    std::fs::write(manifest_scope.join("report.json"), b"changed").unwrap();
    assert!(
        !verify(&manifest_scope).status.success(),
        "Python compares the artifact with the signed digest"
    );
    // Both kinds: Python verifies CMS and reports OpenPGP as present, not verified.
    let mut both = ring.signer(&[]);
    both.cms = file_key();
    let mixed = temp.0.join("both-kinds");
    sign_release(&inputs, &id, &mixed, &both, &limits, &NeverCancel).unwrap();
    let out = verify(&mixed);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let receipt: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        receipt["signature_kinds"],
        serde_json::json!(["cms", "openpgp"])
    );
    assert_eq!(receipt["verified_kinds"], serde_json::json!(["cms"]));
    std::fs::remove_file(mixed.join("report.json.asc")).unwrap();
    assert!(
        !verify(&mixed).status.success(),
        "a declared OpenPGP member is part of the exact inventory"
    );
    // OpenPGP alone: the Python helper refuses instead of reporting an unverified bundle as verified.
    let openpgp_only = temp.0.join("openpgp-only");
    sign_release(
        &inputs,
        &id,
        &openpgp_only,
        &ring.signer(&[]),
        &limits,
        &NeverCancel,
    )
    .unwrap();
    assert!(!verify(&openpgp_only).status.success());
}
/// Stands in for OpenSSL with a PKCS#11 provider and a token. It never loads a provider or module:
/// provider arguments are recorded, then removed, and a throwaway software key plays the token key.
#[cfg(target_os = "linux")]
const TOKEN_STAND_IN: &str = r#"#!PYTHON -I
import json, os, sys
REAL, STATE = "REAL_OPENSSL", "STATE_DIR"
args = sys.argv[1:]
if "-provider" not in args:
    os.execv(REAL, [REAL, *args])
def terminal():
    try:
        os.close(os.open("/dev/tty", os.O_RDWR))
        return True
    except OSError:
        return False
mode = open(STATE + "/mode").read().strip()
params = [args[i + 1] for i, a in enumerate(args) if a == "-provparam"]
with open(STATE + "/log", "a") as log:
    log.write(json.dumps({"command": args[0], "args": args, "params": params, "env": dict(os.environ),
                          "session_leader": os.getsid(0) == os.getpid(), "terminal": terminal()}) + "\n")
plain, i = [], 0
while i < len(args):
    if args[i] in ("-provider-path", "-provider", "-provparam"):
        i += 2
        continue
    plain.append(args[i])
    i += 1
if args[0] == "list":
    sys.exit(1 if mode == "no-provider" else 0)
if args[0] == "storeutl":
    if "pkcs11:pkcs11-module-login-behavior=never" not in params:
        sys.stderr.write("Enter PIN for PKCS#11 Token (Slot 0 - stand-in):\n")
        sys.exit(1)
    uri, leaf = args[-1], open(STATE + "/leaf.pem").read()
    found = None
    if mode != "no-token" and uri == "pkcs11:type=cert":
        found = "0: Certificate\n" + leaf
    elif mode in ("present", "other-key") and uri.endswith("type=public") and "-certs" not in args:
        found = "0: Public key\n" + open(STATE + ("/other.pub" if mode == "other-key" else "/leaf.pub")).read()
    elif mode == "cert-only" and uri.endswith("type=cert") and "-certs" in args:
        found = "0: Certificate\n" + leaf
    print((found or "") + "Total found: " + ("1" if found else "0"))
    sys.exit(0 if found else 1)
if args[0] == "cms":
    if "-passin" not in args or sys.stdin.readline().rstrip("\n") != "123456":
        sys.exit(1)
    real, i = [], 0
    while i < len(plain):
        if plain[i] == "-inkey":
            real += ["-inkey", STATE + "/leaf.key"]
        elif plain[i] != "-passin":
            real.append(plain[i])
            i += 1
            continue
        i += 2
    os.execv(REAL, [REAL, *real])
sys.exit(2)
"#;
#[cfg(target_os = "linux")]
#[test]
#[ignore = "simulates a token with a stand-in OpenSSL (no provider or module is loaded); needs CRITX_TEST_OPENSSL and an absolute CRITX_TEST_PYTHON; parent executes"]
fn simulated_token_is_checked_without_login_before_one_signature() {
    use std::{cell::RefCell, os::unix::fs::PermissionsExt};
    let temp = Temp::new();
    let pki = Pki::new(&temp);
    let limits = Limits::default();
    let python =
        std::env::var("CRITX_TEST_PYTHON").expect("explicit trusted Python interpreter required");
    let private = |dir: &Path| {
        std::fs::create_dir(dir).unwrap();
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    };
    let (state, tools, modules) = (
        temp.0.join("state"),
        temp.0.join("tools"),
        temp.0.join("modules"),
    );
    for dir in [&state, &tools, &modules] {
        private(dir);
    }
    std::fs::copy(pki.dir.join("leaf.pem"), state.join("leaf.pem")).unwrap();
    std::fs::copy(pki.dir.join("leaf.key"), state.join("leaf.key")).unwrap();
    std::fs::write(
        state.join("leaf.pub"),
        pki.ok(&["pkey", "-in", "leaf.key", "-pubout"]),
    )
    .unwrap();
    pki.ok(&[
        "genpkey",
        "-algorithm",
        "RSA",
        "-pkeyopt",
        "rsa_keygen_bits:2048",
        "-out",
        "other.key",
    ]);
    std::fs::write(
        state.join("other.pub"),
        pki.ok(&["pkey", "-in", "other.key", "-pubout"]),
    )
    .unwrap();
    let stand_in = tools.join("openssl");
    std::fs::write(
        &stand_in,
        TOKEN_STAND_IN
            .replace("PYTHON", &python)
            .replace("REAL_OPENSSL", pki.openssl.to_str().unwrap())
            .replace("STATE_DIR", state.to_str().unwrap()),
    )
    .unwrap();
    std::fs::set_permissions(&stand_in, std::fs::Permissions::from_mode(0o700)).unwrap();
    for file in ["pkcs11.so", "opensc-pkcs11.so"] {
        std::fs::write(modules.join(file), b"never loaded").unwrap();
    }
    let pin = pki.dir.join("pin");
    let (report, source) = (binding(REPORT), sources());
    let production = ReleaseIdentity {
        product: "regen-token-simulation",
        version: "2.0.0",
        source_bindings: &source,
        test_only: false,
    };
    let inputs = [ArtifactInput {
        name: "report.json",
        binding: &report,
        bytes: REPORT,
    }];
    let trust = || {
        let mut trust = pki.trust();
        trust.openssl = stand_in.clone();
        trust.allow_test_only = false;
        trust
    };
    let notices = RefCell::new(Vec::<String>::new());
    let announce = |line: &str| notices.borrow_mut().push(line.to_owned());
    let signer = || ReleaseSigner {
        cms: Some(CmsSigner {
            trust: trust(),
            certificate: pki.dir.join("leaf.pem"),
            key: CmsKey::Pkcs11 {
                uri: "pkcs11:id=%02;type=private".into(),
                provider_path: modules.clone(),
                provider_name: "pkcs11".into(),
                pkcs11_module: modules.join("opensc-pkcs11.so"),
            },
            password_file: Some(pin.clone()),
            prompt: false,
            chain: None,
        }),
        openpgp: None,
        allow_test_only: false,
        allow_file_held_key: false,
        manifest_only: true,
        notice: &announce,
    };
    // One scenario: what the token shows, which PIN the file holds; returns the outcome and the token-side calls.
    let scenario = |mode: &str, typed: &str| {
        std::fs::write(state.join("mode"), mode).unwrap();
        let _ = std::fs::remove_file(state.join("log"));
        notices.borrow_mut().clear();
        std::fs::write(&pin, format!("{typed}\n")).unwrap();
        std::fs::set_permissions(&pin, std::fs::Permissions::from_mode(0o600)).unwrap();
        let output = temp.0.join(format!("out-{mode}-{typed}"));
        let result = sign_release(
            &inputs,
            &production,
            &output,
            &signer(),
            &limits,
            &NeverCancel,
        );
        let calls: Vec<serde_json::Value> = std::fs::read_to_string(state.join("log"))
            .unwrap_or_default()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        let commands: Vec<String> = calls
            .iter()
            .map(|c| c["command"].as_str().unwrap().to_owned())
            .collect();
        (result, calls, commands, output)
    };
    // Present: provider check, one no-login read of the public key, then exactly one signature.
    let (result, calls, commands, output) = scenario("present", "123456");
    let (receipt, record) = result.unwrap();
    assert_eq!(commands, ["list", "storeutl", "cms"]);
    for call in &calls {
        let mut names: Vec<&str> = call["env"]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        names.sort();
        assert_eq!(
            names,
            ["HOME", "LC_ALL", "OPENSSL_CONF", "PKCS11_PROVIDER_MODULE"],
            "nothing else reaches the child"
        );
        assert!(
            call["env"]["OPENSSL_CONF"] == "/dev/null"
                && call["env"]["PKCS11_PROVIDER_MODULE"]
                    .as_str()
                    .unwrap()
                    .starts_with("/proc/")
        );
        let args: Vec<&str> = call["args"]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| a.as_str().unwrap())
            .collect();
        let at = args.iter().position(|a| *a == "-provider-path").unwrap();
        assert!(
            args[at + 1].starts_with("/proc/")
                && args[at + 2..at + 6] == ["-provider", "pkcs11", "-provider", "default"]
        );
    }
    assert_eq!(
        calls[0]["params"],
        serde_json::json!([]),
        "the listing is the provider check only"
    );
    assert_eq!(
        calls[1]["params"],
        serde_json::json!(["pkcs11:pkcs11-module-login-behavior=never"])
    );
    assert_eq!(
        calls[1]["args"].as_array().unwrap().last().unwrap(),
        "pkcs11:id=%02;type=public"
    );
    assert!(
        calls[1]["session_leader"] == true && calls[1]["terminal"] == false,
        "the read has no terminal to prompt on"
    );
    let sign: Vec<&str> = calls[2]["args"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a.as_str().unwrap())
        .collect();
    assert!(
        calls[2]["params"] == serde_json::json!([])
            && sign.windows(2).any(|w| w == ["-passin", "stdin"])
            && sign
                .windows(2)
                .any(|w| w == ["-inkey", "pkcs11:id=%02;type=private"])
    );
    assert!(
        notices.borrow().len() == 1
            && notices.borrow()[0]
                .contains("the token takes its PIN from your file; touch the key when it blinks")
    );
    assert!(
        receipt.key_custody[0].held == "pkcs11-token"
            && record.pkcs11_uri.is_some()
            && !serde_json::to_string(&receipt).unwrap().contains("pkcs11:")
    );
    verify_release(
        &output,
        &inputs,
        &production,
        &ReleaseTrust {
            cms: Some(trust()),
            openpgp: None,
            allow_test_only: false,
            verification_time: None,
        },
        &limits,
        &NeverCancel,
    )
    .unwrap();
    // Only the certificate is visible: the certificate counterpart is accepted.
    let (result, calls, commands, _) = scenario("cert-only", "123456");
    result.unwrap();
    assert_eq!(commands, ["list", "storeutl", "storeutl", "cms"]);
    assert!(
        calls[2]["args"]
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a == "-certs")
            && calls[2]["args"].as_array().unwrap().last().unwrap() == "pkcs11:id=%02;type=cert"
    );
    // The URI names nothing: refused with what to check, before the PIN line and without a signing call.
    for (mode, reason) in [
        ("absent", "retired PIV slots 82 to 95"),
        ("no-token", "nothing could be read from the token"),
        ("other-key", "not the key in the supplied certificate"),
        ("no-provider", "could not load the PKCS#11 provider"),
    ] {
        let (result, calls, commands, output) = scenario(mode, "123456");
        let refused = result.unwrap_err().to_string();
        assert!(
            refused.contains(reason)
                && (mode == "no-provider"
                    || refused.contains("No PIN was asked")
                    || refused.contains("no PIN was asked")),
            "{mode}: {refused}"
        );
        assert!(
            !commands.iter().any(|c| c == "cms") && notices.borrow().is_empty() && !output.exists(),
            "{mode}: no PIN line, no signature, no bundle"
        );
        assert!(
            calls
                .iter()
                .filter(|c| c["command"] == "storeutl")
                .all(|c| c["params"]
                    == serde_json::json!(["pkcs11:pkcs11-module-login-behavior=never"])
                    && c["session_leader"] == true)
        );
        if mode == "absent" {
            assert!(
                refused.contains("pkcs11-tool --module")
                    && commands == ["list", "storeutl", "storeutl", "storeutl"]
            );
        }
    }
    // A wrong PIN: one signing call, one refusal, nothing published, nothing retried.
    let (result, _, commands, output) = scenario("present", "000000");
    assert!(
        result
            .unwrap_err()
            .to_string()
            .contains("did not create the signature with the token key")
    );
    assert!(
        commands.iter().filter(|c| *c == "cms").count() == 1
            && notices.borrow().len() == 1
            && !output.exists()
    );
    // The preflight reads the same way and says what to do.
    std::fs::write(state.join("mode"), "present").unwrap();
    std::fs::write(&pin, "123456\n").unwrap();
    let ready = preflight(&signer(), false, false, 1, &limits, &NeverCancel).unwrap();
    assert!(
        ready.ready
            && ready.lines.iter().any(|l| l.check == "token key"
                && l.status == "ok"
                && l.detail.contains("read without login")),
        "{:?}",
        ready.lines
    );
    std::fs::write(state.join("mode"), "absent").unwrap();
    let unready = preflight(&signer(), false, false, 1, &limits, &NeverCancel).unwrap();
    assert!(
        !unready.ready
            && unready.lines.iter().any(|l| l.check == "token key"
                && l.status == "refused"
                && l.detail.contains("Key History"))
    );
    assert!(
        unready
            .next
            .iter()
            .any(|s| s.contains("pkcs11-tool --module"))
    );
}
#[cfg(target_os = "linux")]
fn required(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| panic!("{name} is required for this hardware test"))
}
#[cfg(target_os = "linux")]
#[test]
#[ignore = "HARDWARE, never unattended: needs an OpenPGP card holding the signing key, the operator's PIN and touch. Set CRITX_TEST_GPG, CRITX_TEST_GNUPG_HOME (the operator's own home), CRITX_TEST_OPENPGP_CARD_FINGERPRINT and CRITX_TEST_OPENPGP_PUBLIC_KEY"]
fn openpgp_card_roundtrip_states_custody_without_an_identifier() {
    let temp = Temp::new();
    let (report, source) = (binding(REPORT), sources());
    let production = ReleaseIdentity {
        product: "regen-card-check",
        version: "2.0.0",
        source_bindings: &source,
        test_only: false,
    };
    let inputs = [ArtifactInput {
        name: "report.json",
        binding: &report,
        bytes: REPORT,
    }];
    let announce = |line: &str| eprintln!("{line}");
    let signer = ReleaseSigner {
        cms: None,
        openpgp: Some(OpenPgpSigner {
            gpg: required("CRITX_TEST_GPG").into(),
            home: required("CRITX_TEST_GNUPG_HOME").into(),
            fingerprint: required("CRITX_TEST_OPENPGP_CARD_FINGERPRINT"),
            clearsign: vec![],
        }),
        allow_test_only: false,
        allow_file_held_key: false,
        manifest_only: true,
        notice: &announce,
    };
    let bundle = temp.0.join("signed");
    let (signed, record) = sign_release(
        &inputs,
        &production,
        &bundle,
        &signer,
        &Limits::default(),
        &NeverCancel,
    )
    .unwrap();
    let serial = record
        .openpgp_card_serial
        .expect("card serial belongs in the private record");
    assert!(
        signed.key_custody[0].held == "card"
            && !serde_json::to_string(&signed).unwrap().contains(&serial)
    );
    for entry in std::fs::read_dir(&bundle).unwrap() {
        assert!(
            !String::from_utf8_lossy(&std::fs::read(entry.unwrap().path()).unwrap())
                .contains(&serial)
        );
    }
    let trust = ReleaseTrust {
        cms: None,
        openpgp: Some(OpenPgpTrust {
            gpg: required("CRITX_TEST_GPG").into(),
            public_key: required("CRITX_TEST_OPENPGP_PUBLIC_KEY").into(),
            fingerprint: required("CRITX_TEST_OPENPGP_CARD_FINGERPRINT"),
        }),
        allow_test_only: false,
        verification_time: None,
    };
    verify_release(
        &bundle,
        &inputs,
        &production,
        &trust,
        &Limits::default(),
        &NeverCancel,
    )
    .unwrap();
}
#[cfg(target_os = "linux")]
#[test]
#[ignore = "HARDWARE, never unattended (the owner's own run is recorded in docs/agents/release.md): needs a PKCS#11 token with a code-signing key and its CA-issued certificate, pkcs11-provider, a PKCS#11 module, an owner-only PIN file and the operator's touch. Set CRITX_TEST_OPENSSL, CRITX_TEST_PKCS11_URI, CRITX_TEST_PKCS11_PROVIDER_PATH, CRITX_TEST_PKCS11_PROVIDER_NAME, CRITX_TEST_PKCS11_MODULE, CRITX_TEST_PKCS11_PIN_FILE, CRITX_TEST_PKCS11_CERTIFICATE, CRITX_TEST_PKCS11_ROOTS and CRITX_TEST_PKCS11_SIGNER_SHA256; one wrong PIN costs one retry"]
fn pkcs11_token_roundtrip_signs_once_and_verifies() {
    let temp = Temp::new();
    let (report, source) = (binding(REPORT), sources());
    let production = ReleaseIdentity {
        product: "regen-token-check",
        version: "2.0.0",
        source_bindings: &source,
        test_only: false,
    };
    let inputs = [ArtifactInput {
        name: "report.json",
        binding: &report,
        bytes: REPORT,
    }];
    let trust = TrustOptions {
        openssl: required("CRITX_TEST_OPENSSL").into(),
        trust_roots: required("CRITX_TEST_PKCS11_ROOTS").into(),
        signer_sha256: required("CRITX_TEST_PKCS11_SIGNER_SHA256"),
        crls: vec![],
        allow_test_only: false,
    };
    let announce = |line: &str| eprintln!("{line}");
    let signer = ReleaseSigner {
        cms: Some(CmsSigner {
            trust: trust.clone(),
            certificate: required("CRITX_TEST_PKCS11_CERTIFICATE").into(),
            key: CmsKey::Pkcs11 {
                uri: required("CRITX_TEST_PKCS11_URI"),
                provider_path: required("CRITX_TEST_PKCS11_PROVIDER_PATH").into(),
                provider_name: required("CRITX_TEST_PKCS11_PROVIDER_NAME"),
                pkcs11_module: required("CRITX_TEST_PKCS11_MODULE").into(),
            },
            password_file: Some(required("CRITX_TEST_PKCS11_PIN_FILE").into()),
            prompt: false,
            chain: None,
        }),
        openpgp: None,
        allow_test_only: false,
        allow_file_held_key: false,
        manifest_only: true,
        notice: &announce,
    };
    let bundle = temp.0.join("signed");
    let (signed, record) = sign_release(
        &inputs,
        &production,
        &bundle,
        &signer,
        &Limits::default(),
        &NeverCancel,
    )
    .unwrap();
    assert!(signed.key_custody[0].held == "pkcs11-token" && record.pkcs11_uri.is_some());
    assert!(
        !serde_json::to_string(&signed).unwrap().contains("pkcs11:"),
        "the token URI stays in the private record"
    );
    verify_release(
        &bundle,
        &inputs,
        &production,
        &ReleaseTrust {
            cms: Some(trust),
            openpgp: None,
            allow_test_only: false,
            verification_time: None,
        },
        &Limits::default(),
        &NeverCancel,
    )
    .unwrap();
}
