//! Public CLI consumers. Native crypto is opt-in with explicitly supplied test fixtures.
#![cfg(all(feature = "cli", feature = "artifact-signing"))]
mod git_env;

#[cfg(all(feature = "review", unix))]
use std::path::{Path, PathBuf};
use std::{
    ffi::OsString,
    process::{Command, Output},
};

#[cfg(all(feature = "review", unix))]
const REVIEW_SOURCE: &[u8] = b"actual source selected for review\n";

fn workflow(args: &[OsString]) -> std::io::Result<Output> {
    Command::new(env!("CARGO_BIN_EXE_critx-workflow"))
        .envs(git_env::ENV)
        .args(args)
        .output()
}

fn strings(args: &[&str]) -> Vec<OsString> {
    args.iter().map(|arg| OsString::from(*arg)).collect()
}

#[test]
fn signing_requires_explicit_trust_artifacts_sources_and_intent()
-> Result<(), Box<dyn std::error::Error>> {
    let directory = tempfile::tempdir()?;
    let output = directory.path().join("must-not-exist");
    for command in ["artifact-sign", "artifact-verify"] {
        let result = workflow(&[command.into(), output.as_os_str().to_owned()])?;
        assert_eq!(result.status.code(), Some(2));
        assert!(!output.exists());
    }
    // Project data is not a signer configuration source, even when named explicitly.
    std::fs::write(
        directory.path().join(".env"),
        "OPENSSL=/untrusted\nPRIVATE_KEY=/untrusted\n",
    )?;
    let result = Command::new(env!("CARGO_BIN_EXE_critx-workflow"))
        .envs(git_env::ENV)
        .current_dir(directory.path())
        .arg("artifact-sign")
        .arg(&output)
        .output()?;
    assert_eq!(result.status.code(), Some(2));
    assert!(!output.exists());
    Ok(())
}

#[test]
fn local_cli_refuses_implicit_intent_and_relative_artifact_selection()
-> Result<(), Box<dyn std::error::Error>> {
    let directory = tempfile::tempdir()?;
    let output = directory.path().join("not-published");
    let digest = "a".repeat(64);
    let source = format!("source={digest}");
    let mut common = strings(&[
        "artifact-sign",
        "--signer-sha256",
        &digest,
        "--product",
        "report",
        "--version",
        "1.0.0",
        "--source-binding",
        &source,
    ]);
    for (flag, file) in [
        ("--openssl", "openssl"),
        ("--roots", "roots.pem"),
        ("--certificate", "signer.pem"),
        ("--private-key", "key.pem"),
    ] {
        common.push(flag.into());
        common.push(directory.path().join(file).into_os_string());
    }
    common.push("--artifact".into());
    let mut args = common.clone();
    let mut selection = OsString::from("report.html=");
    selection.push(directory.path().join("report.html"));
    args.extend([selection, output.as_os_str().to_owned()]);
    let refused = workflow(&args)?;
    assert_eq!(refused.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&refused.stderr).contains("--intent"));
    assert!(!output.exists());
    let mut args = common;
    args.push("report.html=relative/report.html".into());
    args.extend(strings(&["--intent", "test-only"]));
    args.push(output.as_os_str().to_owned());
    let refused = workflow(&args)?;
    assert_eq!(refused.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(stderr.contains("--artifact"), "stderr: {stderr}");
    assert!(!stderr.contains("relative/report.html"), "stderr: {stderr}");
    assert!(
        "report.html=relative/report.html"
            .parse::<critx_workflow::signing::cli::ArtifactPath>()
            .err()
            .ok_or("relative path must be refused")?
            .contains("absolute native path")
    );
    assert!(!output.exists());
    Ok(())
}

/// The parent validation lane supplies newly generated *test-only* fixtures.
#[cfg(all(feature = "review", unix))]
/// Missing prerequisites fail this explicitly selected test, never skip/pass it.
struct Fixture {
    openssl: PathBuf,
    directory: PathBuf,
    pin: String,
}
#[cfg(all(feature = "review", unix))]
impl Fixture {
    fn explicit() -> Result<Self, Box<dyn std::error::Error>> {
        let openssl = PathBuf::from(
            std::env::var_os("CRITX_TEST_OPENSSL")
                .ok_or("select absolute CRITX_TEST_OPENSSL 3.5+ executable")?,
        );
        let directory = PathBuf::from(
            std::env::var_os("CRITX_TEST_SIGNING_FIXTURE")
                .ok_or("select absolute CRITX_TEST_SIGNING_FIXTURE directory")?,
        );
        let pin = std::env::var("CRITX_TEST_SIGNER_SHA256")?;
        assert!(openssl.is_absolute() && directory.is_absolute());
        assert_eq!(pin.len(), 64);
        for name in ["signer.pem", "key.pem", "roots.pem", "other-root.pem"] {
            assert!(
                directory.join(name).is_file(),
                "missing explicit fixture {name}"
            );
        }
        Ok(Self {
            openssl,
            directory,
            pin,
        })
    }

    fn trust(&self, command: &str, roots: &Path, pin: &str) -> Vec<OsString> {
        let mut args = strings(&[command, "--openssl"]);
        args.push(self.openssl.as_os_str().to_owned());
        args.push("--roots".into());
        args.push(roots.as_os_str().to_owned());
        args.extend(strings(&[
            "--signer-sha256",
            pin,
            "--product",
            "workflow-review",
            "--version",
            "1.0.0",
        ]));
        args
    }

    fn verify(
        &self,
        bundle: &Path,
        roots: &Path,
        pin: &str,
        allow_test: bool,
    ) -> std::io::Result<Output> {
        let mut args = self.trust("artifact-verify", roots, pin);
        args.extend(strings(&["--intent", "test-only", "--source-binding"]));
        args.push(format!("selected-source={}", regen_core::sha256(REVIEW_SOURCE)).into());
        for name in ["chapter.md", "review.json"] {
            args.push("--artifact".into());
            let mut selection = OsString::from(format!("{name}="));
            selection.push(bundle.join(name));
            args.push(selection);
        }
        if allow_test {
            args.push("--allow-test-only".into());
        }
        args.push(bundle.as_os_str().to_owned());
        workflow(&args)
    }
}

#[cfg(all(feature = "review", unix))]
#[test]
#[ignore = "explicit native test-only OpenSSL/fixture/pin prerequisites; run in bounded parent validation"]
fn native_cli_signs_real_review_and_refuses_tampering_or_untrusted_bytes()
-> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::explicit()?;
    let directory = tempfile::tempdir()?;
    let root = directory.path();
    std::fs::write(root.join("chapter.md"), REVIEW_SOURCE)?;
    std::fs::write(
        root.join("plan.json"),
        include_bytes!("fixtures/lifecycle/plan.json"),
    )?;
    std::fs::write(
        root.join("critx-guidelines.lock"),
        include_bytes!("../../../critx-guidelines.lock"),
    )?;
    for args in [
        vec!["init", "-q", "-b", "main"],
        vec!["add", "."],
        vec![
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-qm",
            "fixture",
        ],
    ] {
        assert!(git_env::run(|git| git.args(args).current_dir(root).status()).success());
    }
    let cli = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_critx-workflow"))
            .envs(git_env::ENV)
            .current_dir(root)
            .args(args)
            .output()
    };
    let planned = cli(&["work", "mission", "plan.json", "--base", "HEAD"])?;
    assert!(
        planned.status.success(),
        "{}",
        String::from_utf8_lossy(&planned.stdout)
    );
    let reviewed = cli(&["review", "chapter"])?;
    assert!(
        reviewed.status.success(),
        "{}",
        String::from_utf8_lossy(&reviewed.stdout)
    );
    let receipt: serde_json::Value = serde_json::from_slice(&reviewed.stdout)?;
    assert_eq!(receipt["result"]["review"]["format"], "critx.review/1");
    let review = root.join(
        receipt["result"]["review"]["key"]
            .as_str()
            .ok_or("missing review")?,
    );
    let bundle = directory.path().join("signed");
    let roots = fixture.directory.join("roots.pem");
    let mut args = fixture.trust("artifact-sign", &roots, &fixture.pin);
    args.extend(strings(&["--certificate"]));
    args.push(fixture.directory.join("signer.pem").into_os_string());
    args.push("--private-key".into());
    args.push(fixture.directory.join("key.pem").into_os_string());
    args.extend(strings(&["--intent", "test-only", "--source-binding"]));
    args.push(
        format!(
            "selected-source={}",
            critx_wire::Digest::from_bytes(REVIEW_SOURCE)
                .as_str()
                .strip_prefix("sha256:")
                .ok_or("digest prefix")?
        )
        .into(),
    );
    for (name, path) in [
        ("chapter.md", root.join("chapter.md")),
        ("review.json", review.clone()),
    ] {
        args.push("--artifact".into());
        let mut selection = OsString::from(format!("{name}="));
        selection.push(path);
        args.push(selection);
    }
    args.push(bundle.as_os_str().to_owned());
    let signed = workflow(&args)?;
    assert!(
        signed.status.success(),
        "{}",
        String::from_utf8_lossy(&signed.stdout)
    );
    let receipt: serde_json::Value = serde_json::from_slice(&signed.stdout)?;
    assert_eq!(receipt["tool"]["name"], "critx-workflow");
    assert_eq!(receipt["tool"]["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(receipt["domain_acceptance"], "not_recorded");
    assert_eq!(receipt["publication_authority"], false);
    let verified = fixture.verify(&bundle, &roots, &fixture.pin, true)?;
    assert!(
        verified.status.success(),
        "{}",
        String::from_utf8_lossy(&verified.stdout)
    );
    assert_eq!(
        std::fs::read(bundle.join("review.json"))?,
        std::fs::read(&review)?
    );
    let manifest = std::fs::read(bundle.join("manifest.json"))?;
    let public_manifest = std::str::from_utf8(&manifest)?;
    assert!(!public_manifest.contains(fixture.directory.to_str().ok_or("fixture UTF-8")?));
    assert!(!public_manifest.contains("PRIVATE KEY"));
    assert!(
        !fixture
            .verify(&bundle, &roots, &fixture.pin, false)?
            .status
            .success()
    );
    assert!(
        !fixture
            .verify(&bundle, &roots, &"0".repeat(64), true)?
            .status
            .success()
    );
    assert!(
        !fixture
            .verify(
                &bundle,
                &fixture.directory.join("other-root.pem"),
                &fixture.pin,
                true
            )?
            .status
            .success()
    );
    let repeated = workflow(&args)?;
    assert!(!repeated.status.success());
    assert_eq!(std::fs::read(bundle.join("manifest.json"))?, manifest);
    std::fs::write(bundle.join("review.json"), b"tampered review")?;
    assert!(
        !fixture
            .verify(&bundle, &roots, &fixture.pin, true)?
            .status
            .success()
    );
    std::fs::write(bundle.join("review.json"), std::fs::read(&review)?)?;
    std::fs::write(bundle.join("manifest.json"), b"{\"product\":\"forged\"")?;
    assert!(
        !fixture
            .verify(&bundle, &roots, &fixture.pin, true)?
            .status
            .success()
    );
    Ok(())
}
