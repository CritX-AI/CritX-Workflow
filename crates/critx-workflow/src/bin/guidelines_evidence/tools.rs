use super::{
    Args, CASE, INDEX, INPUT, Inventory, Result, copy, path_for, pretty,
    source::{Sources, tree},
    terminal,
};
use critx_cert::{Examination, Outcome, Purpose, reference};
use critx_wire::{Bytes, Digest, Key, Limits, Sha256Hex, sha256_hex};
use serde_json::json;
use sha2::{Digest as _, Sha256};
use std::{fs, io::Read, path::Path, process::Stdio, time::Duration};
use tokio::{io::AsyncReadExt, process::Command, time::timeout};

pub(super) fn verify(path: &Path, pin: &Sha256Hex, source: &Path) -> Result<()> {
    if !path.is_absolute()
        || !path.symlink_metadata()?.is_file()
        || path.canonicalize()?.starts_with(source)
    {
        return Err(format!(
            "select an absolute executable outside the export: {}",
            path.display()
        )
        .into());
    }
    if Digest::from_reader(fs::File::open(path)?)? != pin.to_artifact_digest() {
        return Err(format!("executable SHA-256 mismatch: {}", path.display()).into());
    }
    Ok(())
}

async fn run(
    tool: &Path,
    args: &[&str],
    root: &Path,
    examination: Option<(Purpose, &Path)>,
) -> Result<Report> {
    let operation = match examination {
        Some((Purpose::Assess, _)) => "CERT assess",
        Some(_) => "CERT analyze",
        None if args == ["--version"] => "ReGen version",
        None => "ReGen build",
    };
    let mut cmd = Command::new(tool);
    cmd.current_dir(root)
        .env_clear()
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    if let Some(v) = std::env::var_os("SystemRoot") {
        cmd.env("SystemRoot", v);
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("cannot start {operation}: {e}"))?;
    let max = Limits::default().json.max_bytes;
    let mut output = Vec::new();
    let (status, diagnostics) = timeout(Duration::from_secs(300), async {
        // Count diagnostics without forwarding tool-selected paths, excerpts or commands.
        let mut errors = child
            .stderr
            .take()
            .ok_or("missing tool stderr")?
            .take(max as u64 + 1);
        let count =
            tokio::spawn(async move { tokio::io::copy(&mut errors, &mut tokio::io::sink()).await });
        let pipe = child.stdout.take().ok_or("missing tool stdout")?;
        pipe.take(max as u64 + 1).read_to_end(&mut output).await?;
        if output.len() > max {
            return Err("tool stdout exceeds 64 MiB".into());
        }
        let diagnostics = count.await??;
        if diagnostics > max as u64 {
            return Err("tool stderr exceeds 64 MiB".into());
        }
        Result::<_>::Ok((child.wait().await?, diagnostics))
    })
    .await
    .map_err(|_elapsed| format!("{operation} timed out after 300 seconds"))?
    .map_err(|e| format!("{operation}: {e}"))?;
    let incomplete = status.code() == Some(1)
        && matches!(examination, Some((Purpose::Analyze, _)))
        && !output.is_empty();
    if !status.success() && !incomplete {
        if let Some((_, out)) = examination
            && !output.is_empty()
        {
            let path = out.join("failed-examination.json");
            fs::write(&path, &output)?;
            if let Ok(report) = Examination::decode(&output, &Limits::default()) {
                check_rows(report.purpose, &report.obligations, false)
                    .map_err(|e| format!("{e}; inspect {}", path.display()))?;
            }
            return Err(format!("CERT {status}; inspect {}", path.display()).into());
        }
        return Err(format!(
            "{operation} failed ({status}); check the selected tool and bound inputs"
        )
        .into());
    }
    if diagnostics != 0 {
        terminal::diagnostic(format_args!(
            "warning: {operation} omitted {diagnostics} bytes of private diagnostics; inspect the tool result before relying on it"
        ));
    }
    Ok(Report {
        bytes: output,
        incomplete,
    })
}

#[cfg(unix)]
#[test]
fn incomplete_analysis_counts_private_stderr() -> Result<()> {
    const CHILD: &str = "CRITX_TEST_INCOMPLETE_ANALYSIS";
    if std::env::var_os(CHILD).is_some() {
        let root = Path::new(".");
        let report = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?
            .block_on(run(
                Path::new("/bin/sh"),
                &["-c", "printf '{}'; printf private-input >&2; exit 1"],
                root,
                Some((Purpose::Analyze, root)),
            ))?;
        assert!(report.incomplete);
        assert_eq!(report.bytes, b"{}");
        return Ok(());
    }
    let dir = tempfile::tempdir()?;
    let child = std::process::Command::new(std::env::current_exe()?)
        .args([
            "--exact",
            "tools::incomplete_analysis_counts_private_stderr",
        ])
        .env(CHILD, "1")
        .current_dir(dir.path())
        .output()?;
    assert!(child.status.success());
    let warning = String::from_utf8(child.stderr)?;
    assert_eq!(warning.lines().count(), 1);
    assert!(warning.contains("warning: CERT analyze") && warning.contains("13 bytes"));
    assert!(!warning.contains("private-input"));
    Ok(())
}

pub(super) fn binding(root: &Path, key: &str) -> Result<Bytes> {
    let file = fs::File::open(path_for(root, key))?;
    let byte_len = file.metadata()?.len();
    let digest = Digest::from_reader(file)?;
    Ok(Bytes {
        key: Key::parse(key)?,
        byte_len,
        sha256: Sha256Hex::parse(digest.as_str().trim_start_matches("sha256:"))?,
    })
}

pub(super) struct Report {
    pub bytes: Vec<u8>,
    pub incomplete: bool,
}

fn purpose_label(purpose: Purpose) -> &'static str {
    match purpose {
        Purpose::Assess => "assess",
        Purpose::Analyze => "analyze",
        Purpose::Audit => "audit",
        Purpose::Report => "report",
        Purpose::Validate => "validate",
        Purpose::Verify => "verify",
        Purpose::Test => "test",
    }
}

fn outcome_label(outcome: Outcome) -> &'static str {
    match outcome {
        Outcome::Pass => "pass",
        Outcome::Fail => "fail",
        Outcome::Unknown => "unknown",
        Outcome::NotChecked => "not_checked",
    }
}

pub(super) fn check_rows(
    purpose: Purpose,
    rows: &[critx_cert::Obligation],
    incomplete: bool,
) -> Result<()> {
    let mut open = false;
    for row in rows {
        if incomplete && row.criterion == "completeness" && row.outcome == Outcome::Pass {
            return Err("CERT exit 1 contradicts the completeness result".into());
        }
        if row.outcome == Outcome::Pass {
            continue;
        }
        if incomplete
            && purpose == Purpose::Analyze
            && row.required
            && row.outcome == Outcome::Unknown
        {
            match row.criterion.as_str() {
                "completeness" if row.target == CASE && !open => {
                    open = true;
                    continue;
                }
                "unsupported-goal" => continue,
                _ => {}
            }
        }
        return Err(format!(
            "CERT {}: {} at {}: {} ({})",
            purpose_label(purpose),
            row.criterion,
            row.target,
            outcome_label(row.outcome),
            row.reason
        )
        .into());
    }
    if incomplete && !open {
        return Err("CERT exit 1 without an incomplete case".into());
    }
    Ok(())
}

pub(super) async fn examine(
    selection: &Args,
    root: &Path,
    inventory: &Inventory,
    input: &Bytes,
    purpose: Purpose,
) -> Result<Report> {
    let (args, subject, criteria): (&[&str], _, &[&str]) = match purpose {
        Purpose::Assess => (
            &[
                "assess",
                INDEX,
                "--input",
                INPUT,
                "--reader",
                "critx.guidelines/2",
                "--policy",
                "cert/policy.json",
                "--view",
                "baseline:guidelines.json=cert-input.json",
                "--format",
                "json",
            ],
            INDEX,
            &["schema", "unique-id", "goal-reference", "upstream-anchor"],
        ),
        Purpose::Analyze => (
            &[
                "analyze",
                CASE,
                "--input",
                INPUT,
                "--reader",
                "critx.assurance-case/2",
                "--format",
                "json",
            ],
            CASE,
            &["structure", "evidence-binding", "completeness"],
        ),
        _ => return Err("unsupported examination purpose".into()),
    };
    let raw = run(
        &selection.examiner,
        args,
        root,
        Some((purpose, &selection.out)),
    )
    .await?;
    if let Err(error) = validate(&raw, inventory, input, purpose, subject, criteria) {
        let path = selection.out.join("failed-examination.json");
        fs::write(&path, &raw.bytes)?;
        return Err(format!("{error}; inspect {}", path.display()).into());
    }
    Ok(raw)
}

fn validate(
    raw: &Report,
    inventory: &Inventory,
    input: &Bytes,
    purpose: Purpose,
    subject: &str,
    criteria: &[&str],
) -> Result<()> {
    let report = Examination::decode(&raw.bytes, &Limits::default())
        .map_err(|e| format!("CERT {}: invalid examination: {e}", purpose_label(purpose)))?;
    if report.purpose != purpose
        || report.inventory != Some(reference(input, inventory.format))
        || report.subjects != std::slice::from_ref(inventory.get(subject)?)
        || criteria.iter().any(|c| {
            !report.obligations.iter().any(|r| {
                r.required && r.criterion == *c && (purpose != Purpose::Analyze || r.target == CASE)
            })
        })
    {
        return Err(format!(
            "CERT {}: wrong inventory, subject or missing obligations",
            purpose_label(purpose)
        )
        .into());
    }
    check_rows(purpose, &report.obligations, raw.incomplete)?;
    if purpose == Purpose::Assess {
        let mut covered: Vec<_> = report
            .obligations
            .iter()
            .filter(|r| r.criterion == "bytes" && r.required)
            .flat_map(|r| &r.evidence)
            .collect();
        covered.sort_unstable_by(|a, b| a.key.cmp(&b.key));
        if !covered.into_iter().eq(&inventory.entries)
            || report.policy
                != Some(reference(
                    inventory.get("cert/policy.json")?,
                    "critx-cert-policy/1",
                ))
            || report.options.get("guidelines_case")
                != Some(&json!(reference(
                    inventory.get(CASE)?,
                    "critx.assurance-case/2"
                )))
        {
            return Err("assessment does not cover the exact originals, case and policy".into());
        }
    }
    if raw.incomplete {
        terminal::output(format_args!(
            "Analyze {subject}: structure and bindings pass; completeness unknown. Inspect unresolved goals in final-analyze.json."
        ))?;
    } else {
        terminal::output(format_args!(
            "CERT {} {subject}: {} obligations passed",
            purpose_label(purpose),
            report.obligations.len()
        ))?;
    }
    Ok(())
}

fn target() -> String {
    use std::env::consts::{ARCH, OS};
    let platform = match OS {
        "linux" if cfg!(target_env = "gnu") => "unknown-linux-gnu",
        "macos" => "apple-darwin",
        "windows" if cfg!(target_env = "msvc") => "pc-windows-msvc",
        other => other,
    };
    format!("{ARCH}-{platform}")
}

pub(super) fn compare(first: &Path, second: &Path) -> Result<Vec<Bytes>> {
    let files = tree(first)?;
    if files != tree(second)? {
        return Err("public trees differ in names, types or sizes".into());
    }
    for key in ["index.html", "agents/all.txt"] {
        if !matches!(files.get(key), Some(Some(n)) if *n > 0) {
            return Err(format!("missing or empty guide output: {key}").into());
        }
    }
    let mut entries = Vec::new();
    let mut a = [0; 8192];
    let mut b = [0; 8192];
    for (name, size) in files {
        let Some(byte_len) = size else { continue };
        let mut left = fs::File::open(path_for(first, &name))?;
        let mut right = fs::File::open(path_for(second, &name))?;
        let mut hash = Sha256::new();
        let mut remaining = byte_len;
        while remaining != 0 {
            let n = usize::try_from(remaining.min(a.len() as u64))?;
            let left_chunk = a.split_at_mut(n).0;
            let right_chunk = b.split_at_mut(n).0;
            left.read_exact(left_chunk)?;
            right.read_exact(right_chunk)?;
            if left_chunk != right_chunk {
                return Err(format!("public bytes differ at {name}").into());
            }
            hash.update(left_chunk);
            remaining -= n as u64;
        }
        entries.push(Bytes {
            key: Key::parse(&name)?,
            byte_len,
            sha256: Sha256Hex::parse(&format!("{:x}", hash.finalize()))?,
        });
    }
    Ok(entries)
}

pub(super) async fn build(
    args: &Args,
    root: &Path,
    selected: &Sources,
    assessment: &Sha256Hex,
) -> Result<Vec<u8>> {
    let raw = run(&args.regen, &["--version"], root, None).await?;
    let mut fields = std::str::from_utf8(&raw.bytes)?.split_whitespace();
    if !fields
        .next()
        .is_some_and(|s| s.eq_ignore_ascii_case("regen"))
    {
        return Err("expected regen --version".into());
    }
    let version = fields.next().ok_or("missing ReGen version")?;
    let first = tempfile::tempdir_in(&args.out)?;
    let second = tempfile::tempdir_in(&args.out)?;
    for build in [&first, &second] {
        for name in &selected.keys {
            copy(root, build.path(), name)?;
        }
        run(&args.regen, &["run", "--root", "."], build.path(), None).await?;
    }
    let entries = compare(&first.path().join("public"), &second.path().join("public"))?;
    // Wire Bytes serializes byte_len, key, sha256 in lexical field order.
    let digest = sha256_hex(&serde_json::to_vec(&entries)?);
    terminal::output(format_args!(
        "Two byte-identical public trees: {} files, SHA-256 {digest}",
        entries.len()
    ))?;
    let build = json!({"source":"fresh copy of the originals bound in evidence/assessment.json", "command":"regen run --root .", "exit":0, "files":entries.len(), "tree_sha256":digest});
    pretty(&json!({
        "source_revision":{"policy_version": selected.version,"policy_revision": selected.revision,"assessment_sha256":assessment},
        "tool":{"name":"regen","version":version,"commit":args.regen_commit,"executable_sha256":args.regen_sha256},
        "target":target(), "builds":[build,build],
        "comparison":{"command":"critx-guidelines-evidence (recursive byte comparison)","exit":0,"scope":"two local trees only"},
        "tree_digest_recipe":"SHA-256 of the UTF-8 compact JSON array below, sorted by key with object fields in lexical order, without a final newline.",
        "entries":entries
    }))
}
