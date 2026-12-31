#![cfg(feature = "cli")]

#[cfg(feature = "mcp")]
mod git_env;
#[cfg(feature = "mcp")]
mod mcp_client;
#[path = "support/readonly.rs"]
mod readonly;

use critx_protocol::verification::{
    ProjectOnboardingMode as Mode, VerificationPillar as Pillar, VerificationRecipe,
    VerificationStrength as Strength, VerifierDriver as Driver,
};
use critx_wire::{Bytes, Limits, read_inventory};
use serde_json::{Value, json};
use std::{fs, path::Path, process::Command};

type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn run(root: &Path, args: &[&str], success: bool) -> Test<Value> {
    let output = Command::new(env!("CARGO_BIN_EXE_critx-workflow"))
        .env_remove("CRITX_OVERLAY_DIR")
        .arg("--root")
        .arg(root)
        .arg("project")
        .args(args)
        .output()?;
    assert_eq!(
        output.status.code(),
        Some(if success { 0 } else { 2 }),
        "{args:?} {output:?}"
    );
    Ok(serde_json::from_slice(&output.stdout)?)
}

fn read(root: &Path, mode: Mode) -> Test<VerificationRecipe> {
    let bytes = fs::read(root.join("verification-recipe.json"))?;
    let recipe = VerificationRecipe::decode(&bytes, &Limits::default())?;
    assert_eq!(recipe.encode()?, bytes);
    assert_eq!(recipe.onboarding_mode, mode);
    assert!(
        !recipe.authority.executed && !recipe.authority.authorized && !recipe.authority.certified
    );
    for step in &recipe.steps {
        let tool = critx_runners::catalog::verifier(step.tool.driver)?;
        assert_eq!(step.tool.executable, tool.executable);
        assert!(step.tool.args.iter().all(|arg| !arg.starts_with('{')));
        let count = |flag| step.tool.args.iter().filter(|arg| *arg == flag).count();
        assert!(count("--workspace") <= 1);
        if step.tool.executable == "cargo" {
            assert_eq!(count("--locked"), 1);
            assert_eq!(count("--offline"), 1);
        }
        if matches!(step.tool.driver, Driver::Miri | Driver::Clippy) {
            assert_eq!(count("--workspace"), 1);
        }
        if step.tool.driver == Driver::Kani {
            assert_eq!(count("--output-format=terse"), 1);
        }
        assert_eq!(
            step.outputs.first().ok_or("missing output")?.reader,
            tool.reader
        );
    }
    Ok(recipe)
}

/// Verifies: AC-12-1, AC-12-3.
#[test]
fn scaffolds_languages_and_preflights_every_collision() -> Test {
    let tmp = tempfile::tempdir()?;
    for (lang, domain, strength) in [
        ("c", "tool", "V2"),
        ("cpp", "safety-critical", "V3"),
        ("rust", "tool", "V4"),
        ("polyglot", "safety-critical", "V5"),
    ] {
        let root = tmp.path().canonicalize()?.join(lang);
        let mut args = vec![
            "init",
            "--lang",
            lang,
            "--domain",
            domain,
            "--strength",
            strength,
        ];
        run(&root, &args, true)?;
        let recipe = read(&root, Mode::Greenfield)?;
        assert_eq!(
            root.join("Cargo.toml").is_file(),
            matches!(lang, "rust" | "polyglot")
        );
        assert_eq!(root.join("CMakePresets.json").is_file(), lang != "rust");
        assert_eq!(
            root.join("proof-tools.toml").is_file(),
            domain == "safety-critical" || strength >= "V4"
        );
        assert!(root.join(".critx/project.json").is_file());
        assert_eq!(
            recipe.steps.iter().any(|s| s.pillar == Pillar::ModelCheck),
            strength >= "V4"
        );
        if strength == "V5" {
            assert!(recipe.steps.iter().any(|s| {
                s.tool.driver == Driver::Lean
                    && s.formal
                        .as_ref()
                        .is_some_and(|f| f.require_mechanical_tie && f.forbid_sorry_axioms)
            }));
        }
        fs::remove_file(root.join(".critx/project.json"))?;
        run(&root, &args, false)?;
        assert!(!root.join(".critx/project.json").exists());
        args.push("--force");
        run(&root, &args, true)?;
    }
    Ok(())
}

/// Verifies: AC-12-2, AC-12-3.
#[test]
fn migration_preserves_build_and_names_missing_obligations() -> Test {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    fs::create_dir(root.join("tests"))?;
    fs::create_dir(root.join("fuzz"))?;
    fs::create_dir_all(root.join("proofs/kani"))?;
    let files = [
        ("Cargo.toml", "[workspace]"),
        ("CMakeLists.txt", "include(CTest)"),
        ("Makefile", "all:"),
        ("tests/io.cpp", "#include <gtest/gtest.h>"),
        ("tests/bounds.c", "#include \"unity.h\""),
        ("fuzz/parse.c", "int parse(const char *data);"),
        ("src.c", "int read_data(void);"),
    ];
    for (name, body) in files {
        fs::write(root.join(name), body)?;
    }
    let result = run(
        &root,
        &["migrate", "--target-strength", "V5", "--output", "adoption"],
        true,
    )?;
    assert_eq!(result.pointer("/result/language"), Some(&json!("polyglot")));
    let out = root.join("adoption");
    let plan: Value = serde_json::from_slice(&fs::read(out.join("migration-plan.json"))?)?;
    let detected = plan
        .get("detected")
        .and_then(Value::as_array)
        .ok_or("markers")?;
    assert!(detected.contains(&json!("unity")) && detected.contains(&json!("fuzz")));
    assert_eq!(plan.pointer("/lint_policy/max_new_errors"), Some(&json!(0)));
    assert!(out.join("lint-ratchet.policy.json").is_file());
    let recipe = read(&out, Mode::Migrated)?;
    for (driver, gap) in [
        (Driver::GTest, false),
        (Driver::Kani, false),
        (Driver::Cbmc, true),
        (Driver::Lean, true),
        (Driver::FramaCWp, true),
    ] {
        assert!(
            recipe
                .steps
                .iter()
                .any(|s| s.tool.driver == driver && s.title.starts_with("Gap:") == gap)
        );
    }
    for (name, body) in files {
        assert_eq!(fs::read_to_string(root.join(name))?, body);
    }
    run(
        &root,
        &["recipe", "--from", "adoption", "--output", "bundle"],
        true,
    )?;
    read(&root.join("bundle"), Mode::Migrated)?;
    assert!(!root.join(".critx").exists());
    Ok(())
}

fn check_staged_bindings(dir: &Path) -> Test {
    let recipe = read(dir, Mode::ExternalOverlay)?;
    let raw = fs::read(dir.join("inventory.json"))?;
    let entries = read_inventory(&raw, &Limits::default())?;
    assert_eq!(recipe.inventory.sha256, critx_wire::sha256_hex(&raw));
    assert_eq!(recipe.inventory.byte_len, raw.len() as u64);
    assert_eq!(entries.len(), 2);
    for pin in &entries {
        let body = fs::read(dir.join(pin.key.as_str()))?;
        assert_eq!(pin, &Bytes::of(pin.key.clone(), &body));
    }
    for step in &recipe.steps {
        assert!(
            step.inputs
                .iter()
                .any(|i| i.key.as_str() == "controller.c" && entries.contains(i))
        );
        let recorded = step
            .outputs
            .first()
            .ok_or("missing output")?
            .recorded
            .as_ref();
        assert_eq!(
            recorded.is_some_and(|pin| entries.contains(pin)),
            step.id == "ctest"
        );
    }
    Ok(())
}

/// Verifies: AC-12-3, AC-13-2.
#[test]
fn attaches_and_seals_current_originals_without_claiming_execution() -> Test {
    let tmp = tempfile::tempdir()?;
    let base = tmp.path().canonicalize()?;
    let root = base.join("subject");
    let state = base.join("state");
    let overlay = state.to_str().ok_or("state")?;
    fs::create_dir(&root)?;
    fs::write(root.join("controller.c"), "int sample(void);")?;
    let stamp = root.metadata()?.modified()?;
    run(&root, &["attach"], false)?;
    run(
        &root,
        &["attach", "--overlay", overlay, "--strength", "V4"],
        true,
    )?;
    let descriptor: Value = serde_json::from_slice(&fs::read(state.join("project.json"))?)?;
    assert_eq!(descriptor.get("root"), Some(&json!(root)));
    assert_eq!(
        descriptor.get("format"),
        Some(&json!("critx.project-attachment/1"))
    );
    let recipe = read(&state, Mode::ExternalOverlay)?;
    assert!(
        recipe
            .steps
            .iter()
            .any(|s| s.strength == Strength::V4 && s.tool.driver == Driver::Cbmc)
    );
    fs::write(state.join("ctest.xml"), "<testsuite/>")?;
    let args = [
        "recipe",
        "--overlay",
        overlay,
        "--output",
        "pack",
        "--record-output",
    ];
    for invalid in [
        vec!["unknown=ctest.xml"],
        vec!["ctest=ctest.xml", "ctest=ctest.xml"],
        vec!["ctest=../subject/controller.c"],
    ] {
        run(&root, &[&args[..], &invalid].concat(), false)?;
        assert!(!state.join("pack").exists());
    }
    fs::File::create(state.join("oversize.xml"))?
        .set_len(Limits::default().artifacts.max_file_bytes + 1)?;
    let refused = run(&root, &[&args[..], &["ctest=oversize.xml"]].concat(), false)?;
    assert_eq!(
        refused.pointer("/error/code"),
        Some(&json!("limit_exceeded"))
    );
    assert_eq!(
        refused.pointer("/error/where/budget"),
        Some(&json!("artifacts/max_file_bytes"))
    );
    assert!(!state.join("pack").exists());
    let valid = [&args[..], &["ctest=ctest.xml"]].concat();
    run(&root, &valid, true)?;
    run(&root, &valid, false)?;
    check_staged_bindings(&state.join("pack"))?;
    assert_eq!(fs::read_dir(&root)?.count(), 1);
    assert_eq!(
        fs::read_to_string(root.join("controller.c"))?,
        "int sample(void);"
    );
    assert_eq!(root.metadata()?.modified()?, stamp);
    let other = base.join("other");
    fs::create_dir(&other)?;
    let mismatch = Command::new(env!("CARGO_BIN_EXE_critx-workflow"))
        .arg("--root")
        .arg(&other)
        .args(["--overlay", overlay, "repo-graph", "build"])
        .output()?;
    assert_eq!(mismatch.status.code(), Some(2));
    assert!(!state.join(".critx/repo-graph.json").exists());
    run(
        &other,
        &["recipe", "--overlay", overlay, "--output", "other"],
        false,
    )?;
    Ok(())
}

#[cfg(feature = "mcp")]
/// Verifies: AC-13-2.
#[tokio::test]
async fn mcp_cannot_redirect_the_operator_overlay() -> Test {
    let tmp = tempfile::tempdir()?;
    let base = tmp.path().canonicalize()?;
    let root = base.join("subject");
    let overlay = base.join("overlay");
    fs::create_dir(&root)?;
    fs::write(root.join("Cargo.toml"), "[workspace]")?;
    let (client, mut child) = mcp_client::connect(
        &[
            "--root".as_ref(),
            root.as_os_str(),
            "--overlay".as_ref(),
            overlay.as_os_str(),
        ],
        &base,
    )
    .await?;
    let tool = "critx_workflow_project";
    let (_, failed) =
        mcp_client::called(&client, tool, json!({"action":"attach","overlay":root})).await?;
    assert!(failed);
    let (record, failed) =
        mcp_client::called(&client, tool, json!({"action":"attach","overlay":overlay})).await?;
    assert!(!failed, "{record}");
    assert!(overlay.join("project.json").is_file());
    assert!(!root.join(".critx").exists());
    client.cancel().await?;
    assert!(child.wait().await?.success());
    Ok(())
}

fn verify_bundle(dir: &Path, baseline: bool) -> Test {
    use critx_cert::{ArtifactSet, BindingViews, Purpose, SealedArtifact, Selection, ViewId};
    use critx_wire::{INVENTORY_FORMAT, Key};
    const RECIPE: &str = "verification-recipe.json";
    let limits = Limits::default();
    let inventory = fs::read(dir.join("inventory.json"))?;
    let recipe = fs::read(dir.join(RECIPE))?;
    let mut selection = Selection {
        subjects: vec![critx_cert::reference(
            &Bytes::of(Key::parse(RECIPE)?, &recipe),
            VerificationRecipe::FORMAT,
        )],
        inventory: Some(critx_cert::reference(
            &Bytes::of(Key::parse("inventory.json")?, &inventory),
            INVENTORY_FORMAT,
        )),
        ..Selection::default()
    };
    let mut files = Vec::new();
    let entries = read_inventory(&inventory, &limits)?;
    if baseline {
        let find = |name| {
            entries
                .iter()
                .find(|pin| pin.key.as_str() == name)
                .cloned()
                .ok_or("missing input")
        };
        selection.discovery.push(find("discovery.json")?);
        selection.lint_context = Some(find("lint.json")?);
    }
    for entry in entries {
        let bytes = fs::read(dir.join(entry.key.as_str()))?;
        files.push((entry.key.to_string(), bytes));
    }
    files.extend([
        ("inventory.json".into(), inventory),
        (RECIPE.into(), recipe),
    ]);
    let artifacts: Vec<_> = files
        .iter()
        .map(|(key, bytes)| SealedArtifact { key, bytes })
        .collect();
    let mut views = BindingViews::default();
    views.sets.insert(
        ViewId::Delivery,
        ArtifactSet::new(&artifacts, limits.artifacts)?,
    );
    let result = critx_cert::on_examination_stack(move || {
        critx_cert::examine(Purpose::Verify, &selection, views, &limits)
    })??;
    assert!(result.complete(), "{result:?}");
    if let Some(cert) = std::env::var_os("CRITX_CERT_BIN") {
        let mut command = Command::new(cert);
        command.current_dir(dir).args([
            "verify",
            RECIPE,
            "--reader",
            VerificationRecipe::FORMAT,
            "--input",
            "inventory.json",
        ]);
        if baseline {
            command.args([
                "--discovery",
                "discovery.json",
                "--lint-context",
                "lint.json",
            ]);
        }
        let output = command.output()?;
        assert!(output.status.success(), "{output:?}");
    }
    Ok(())
}

// Synthetic originals exercise the receipt reader without running a prover.
fn receipts(root: &Path) -> Test {
    let artifact = |id: &str| {
        json!({"id":id, "bytes":id.len(), "format":"raw",
        "digest":critx_wire::sha256_digest(id.as_bytes())})
    };
    for name in [
        "config.h",
        "model.lean",
        "source.c",
        "statement.h",
        "tool.h",
        "observation.h",
    ] {
        fs::write(root.join(name), name)?;
    }
    for (name, theorem) in [("proof", "bounds"), ("tie", "exhaustive-agreement")] {
        let receipt = json!({
            "format":"critx-proof-receipt/1", "id":name, "revision":1,
            "disposition":"proved", "assumptions":[], "exclusions":[], "logs":[], "outputs":[],
            "theorems":[theorem], "statement":artifact("statement.h"), "model":artifact("model.lean"),
            "inputs":[artifact("config.h"), artifact("source.c")],
            "effective_configuration":critx_wire::sha256_digest(b"config.h"),
            "tool":{"package":"fixture","version":"1","executable":artifact("tool.h")},
            "execution":{"environment":artifact("config.h"),"observation":artifact("observation.h"),
                "started_at_ms":1, "completed_at_ms":2, "assumptions_checked":[], "bounds":[],
                "limitations":[], "isolation_profile":"isolated", "receipt":null}
        });
        fs::write(root.join(name), serde_json::to_vec(&receipt)?)?;
    }
    Ok(())
}

/// Verifies: AC-12-3, AC-13-2.
#[test]
fn cert_verifies_c_v5_proofs_with_separate_agreements() -> Test {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    run(
        &root,
        &[
            "init",
            "--lang",
            "c",
            "--domain",
            "tool",
            "--strength",
            "V5",
        ],
        true,
    )?;
    let mut recipe = read(&root, Mode::Greenfield)?;
    recipe.steps.retain(|step| step.strength == Strength::V5);
    assert_eq!(
        recipe
            .steps
            .iter()
            .map(|s| s.tool.driver)
            .collect::<Vec<_>>(),
        [Driver::FramaCWp, Driver::Lean, Driver::Z3]
    );
    for step in &recipe.steps {
        assert!(
            step.formal
                .as_ref()
                .is_some_and(|f| f.require_mechanical_tie && f.forbid_sorry_axioms)
        );
        let [proof, agreement] = step.outputs.as_slice() else {
            return Err("expected two outputs".into());
        };
        assert_eq!(proof.role, "proof");
        assert_eq!(agreement.role, "agreement");
        assert_eq!(agreement.reader, critx_wire::PROOF_RECEIPT_FORMAT);
    }
    fs::write(root.join("verification-recipe.json"), recipe.encode()?)?;
    receipts(&root)?;
    let args = ["recipe", "--output", "bundle", "--report"];
    for invalid in [
        vec!["lean:missing=proof"],
        vec!["lean=proof", "lean:proof_receipt=proof"],
        vec!["z3:agreement=tie", "z3:agreement=tie"],
    ] {
        run(&root, &[&args[..], &invalid].concat(), false)?;
        assert!(!root.join("bundle").exists());
    }
    run(
        &root,
        &[
            &args[..],
            &[
                "lean:proof=proof",
                "--report",
                "lean:agreement=tie",
                "z3:agreement=tie",
                "z3=proof",
                "frama-c-wp:proof_receipt=proof",
                "frama-c-wp:agreement=tie",
            ],
        ]
        .concat(),
        true,
    )?;
    verify_bundle(&root.join("bundle"), false)
}

fn migration_inputs(root: &Path, state: &Path, plan: &Path) -> Test {
    use critx_wire::Key;
    let report = br#"{"version":"2.1.0","runs":[{"tool":{"driver":{"name":"clippy"}},"invocations":[{"executionSuccessful":true}],"results":[]}]}"#;
    let classes = br#"{"classes":[]}"#;
    fs::write(state.join("report.sarif"), report)?;
    fs::write(
        state.join("report.xml"),
        "<testsuite name='suite'><testcase classname='c' name='bounds'/></testsuite>",
    )?;
    fs::write(state.join("discovery.json"), br#"{"format":"critx.test-discovery/1","producer":"ctest","suites":[{"suite":"suite","status":"listed","cases":[{"classname":"c","name":"bounds","ignored":false}]}]}"#)?;
    fs::write(plan.join("classes.json"), classes)?;
    fs::write(
        plan.join("lint.json"),
        serde_json::to_vec(&json!({
            "report":Bytes::of(Key::parse("supplier/clippy/out/clippy.sarif")?, report),
            "target":"host","features":[],"items":[],"baseline":[],"suppressions":[],
            "classes":Bytes::of(Key::parse("classes.json")?, classes)
        }))?,
    )?;
    fs::write(
        plan.join("critx-guidelines.lock"),
        include_bytes!("../../../critx-guidelines.lock"),
    )?;
    fs::write(state.join("critx-guidelines.lock"), "superseded")?;
    fs::write(state.join("lint.json"), "superseded")?;
    let pin = |base: &Path, name: &str| -> Test<Bytes> {
        Ok(Bytes::of(Key::parse(name)?, &fs::read(base.join(name))?))
    };
    let mut recipe = read(plan, Mode::Migrated)?;
    recipe
        .steps
        .retain(|step| matches!(step.tool.driver, Driver::CTest | Driver::Clippy));
    assert_eq!(recipe.steps.len(), 2);
    for step in &mut recipe.steps {
        step.inputs = if step.tool.driver == Driver::CTest {
            vec![pin(root, "bounds.c")?, pin(state, "discovery.json")?]
        } else {
            vec![
                pin(root, "Cargo.toml")?,
                pin(plan, "classes.json")?,
                pin(plan, "critx-guidelines.lock")?,
                pin(plan, "lint-ratchet.policy.json")?,
                pin(plan, "lint.json")?,
            ]
        };
    }
    fs::write(plan.join("verification-recipe.json"), recipe.encode()?)?;
    Ok(())
}

/// Verifies: AC-12-2, AC-13-2.
#[test]
fn migrated_baselines_resolve_by_key_and_verify_offline() -> Test {
    let tmp = tempfile::tempdir()?;
    let base = tmp.path().canonicalize()?;
    let root = base.join("subject");
    let state = base.join("state");
    let overlay = state.to_str().ok_or("state")?;
    let plan = state.join("adoption");
    fs::create_dir(&root)?;
    fs::write(root.join("bounds.c"), "int bound;")?;
    fs::write(root.join("Cargo.toml"), "[workspace]")?;
    fs::write(root.join("discovery.json"), "superseded")?;
    let frozen = readonly::Subject::freeze(&root)?;
    run(
        &root,
        &["migrate", "--overlay", overlay, "--output", "adoption"],
        true,
    )?;
    let other = base.join("other");
    fs::create_dir(&other)?;
    run(
        &other,
        &[
            "recipe",
            "--overlay",
            overlay,
            "--from",
            "adoption",
            "--output",
            "invalid",
        ],
        false,
    )?;
    assert!(!state.join("invalid").exists());
    migration_inputs(&root, &state, &plan)?;
    let args = [
        "recipe",
        "--overlay",
        overlay,
        "--from",
        "adoption",
        "--output",
        "delivery",
        "--report",
        "clippy=report.sarif",
        "ctest:report=report.xml",
    ];
    let file = plan.join("discovery.json");
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(state.join("discovery.json"), &file)?;
        run(&root, &args, false)?;
        fs::remove_file(&file)?;
    }
    fs::File::create(&file)?.set_len(Limits::default().artifacts.max_file_bytes + 1)?;
    let refused = run(&root, &args, false)?;
    assert_eq!(
        refused.pointer("/error/where/budget"),
        Some(&json!("artifacts/max_file_bytes"))
    );
    fs::remove_file(file)?;
    assert!(!state.join("delivery").exists());
    run(&root, &args, true)?;
    let dir = state.join("delivery");
    let recipe = read(&dir, Mode::Migrated)?;
    let lock: Value = serde_json::from_slice(&fs::read(dir.join("critx-guidelines.lock"))?)?;
    assert_eq!(
        Some(&json!(recipe.guidelines_policy_sha256)),
        lock.get("policy_sha256")
    );
    assert!(!dir.join("adoption").exists());
    verify_bundle(&dir, true)?;
    frozen.check()?;
    Ok(())
}

/// Verifies: AC-13-2.
#[test]
fn expanded_inputs_report_the_recipe_budget_before_publication() -> Test {
    use critx_protocol::verification::MAX_VERIFICATION_RECIPE_BYTES;
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    run(
        &root,
        &[
            "init",
            "--lang",
            "polyglot",
            "--domain",
            "tool",
            "--strength",
            "V5",
        ],
        true,
    )?;
    let mut recipe = read(&root, Mode::Greenfield)?;
    let template = recipe.steps.first().ok_or("step")?.clone();
    recipe.steps = (0..200)
        .map(|index| {
            let mut step = template.clone();
            step.id = format!("test-{index}");
            step
        })
        .collect();
    fs::write(root.join("verification-recipe.json"), recipe.encode()?)?;
    for index in 0..50 {
        fs::write(root.join(format!("module{index}.c")), "")?;
    }
    let refused = run(&root, &["recipe", "--output", "bundle"], false)?;
    assert_eq!(
        refused.pointer("/error/code"),
        Some(&json!("limit_exceeded"))
    );
    assert_eq!(
        refused.pointer("/error/where/budget"),
        Some(&json!("verification/max_recipe_bytes"))
    );
    assert_eq!(
        refused.pointer("/error/where/ceiling"),
        Some(&json!(MAX_VERIFICATION_RECIPE_BYTES))
    );
    assert!(
        refused
            .pointer("/error/where/observed")
            .and_then(Value::as_u64)
            .is_some_and(|n| n > MAX_VERIFICATION_RECIPE_BYTES as u64)
    );
    assert!(
        refused
            .pointer("/error/next")
            .and_then(Value::as_str)
            .is_some_and(|s| s.contains("fewer inputs"))
    );
    assert!(!root.join("bundle").exists());
    Ok(())
}

fn original_inventory(dir: &Path, inventory: &critx_wire::RecordRef, originals: &[&Bytes]) -> Test {
    let raw = fs::read(dir.join("inventory.json"))?;
    assert_eq!(inventory.key.as_str(), "inventory.json");
    assert_eq!(inventory.format, critx_wire::INVENTORY_FORMAT);
    assert_eq!(inventory.byte_len, raw.len() as u64);
    assert_eq!(inventory.sha256, critx_wire::sha256_hex(&raw));
    let entries = read_inventory(&raw, &Limits::default())?;
    assert_eq!(entries.len(), originals.len());
    for pin in originals {
        assert!(entries.contains(pin));
        let body = fs::read(dir.join(pin.key.as_str()))?;
        assert_eq!(**pin, Bytes::of(pin.key.clone(), &body));
    }
    Ok(())
}

#[test]
fn measurement_binds_overlay_stream_and_keeps_unmet_floor() -> Test {
    use critx_protocol::measurement::{SampleStreamFormat, TargetMeasurement};
    let tmp = tempfile::tempdir()?;
    let base = tmp.path().canonicalize()?;
    let root = base.join("subject");
    let state = base.join("overlay");
    fs::create_dir_all(root.join("build"))?;
    fs::create_dir(&state)?;
    fs::write(root.join("build/app.bin"), b"\0\xffimage")?;
    fs::write(root.join("restart.json"), "{}")?;
    fs::write(root.join("log.jsonl"), "old")?;
    let samples = b"{\"n\":1,\"t\":42,\"age\":3.50,\"delta\":-2}\n";
    fs::write(state.join("log.jsonl"), samples)?;
    let args = [
        "measurement",
        "--overlay",
        state.to_str().ok_or("state")?,
        "--id",
        "restart",
        "--environment",
        "sil_simulation",
        "--required-environment",
        "hil_bench",
        "--target-id",
        "controller",
        "--clock-domain",
        "monotonic",
        "--artifact",
        "build/app.bin",
        "--stimulus",
        "restart.json",
        "--samples",
        "log.jsonl",
        "--stream-format",
        "jsonl",
        "--sequence-column",
        "n",
        "--timestamp-column",
        "t",
        "--channel",
        "age:age:us:100:1:0..350:R1,R2",
        "--channel",
        "delta:delta:us:1:1:-2..",
        "--output",
        "delivery",
    ];
    let result = run(&root, &args, true)?;
    assert_eq!(
        result.get("command").ok_or("missing command")?,
        "project.measurement"
    );
    assert_eq!(
        result.pointer("/result/entries").ok_or("missing entries")?,
        3
    );
    let dir = state.join("delivery");
    let raw = fs::read(dir.join("target-measurement.json"))?;
    let record = TargetMeasurement::decode(&raw)?;
    assert_eq!(record.encode()?, raw);
    assert!(!record.environment_satisfied());
    assert_eq!(record.samples.stream_format, SampleStreamFormat::Jsonl);
    assert_eq!(record.samples.sequence_column, "n");
    assert_eq!(record.samples.timestamp_column, "t");
    assert_eq!(record.channels.len(), 2);
    let first = record.channels.first().ok_or("age")?;
    assert_eq!(first.max_value, Some(350));
    assert_eq!(first.requirement_ids, ["R1", "R2"]);
    let last = record.channels.last().ok_or("delta")?;
    assert_eq!((last.min_value, last.max_value), (Some(-2), None));
    assert!(
        !record.authority.target_qualified
            && !record.authority.certified
            && !record.authority.authorized
    );
    original_inventory(
        &dir,
        &record.inventory,
        &[
            &record.provenance.artifact,
            &record.provenance.stimulus,
            &record.samples.source,
        ],
    )?;
    assert_eq!(fs::read(dir.join("build/app.bin"))?, b"\0\xffimage");
    assert_eq!(fs::read(dir.join("log.jsonl"))?, samples);
    assert_eq!(fs::read(root.join("log.jsonl"))?, b"old");
    assert!(!root.join("delivery").exists());
    run(&root, &args, false)?;
    assert_eq!(fs::read(dir.join("target-measurement.json"))?, raw);
    Ok(())
}

#[test]
fn measurement_refuses_invalid_channels_and_non_subject_files() -> Test {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    fs::write(root.join("firmware"), [0])?;
    fs::write(root.join("load"), "{}")?;
    fs::write(root.join("log"), "seq,timestamp_us,x\n1,2,3\n")?;
    fs::create_dir(root.join(".git"))?;
    fs::write(root.join(".git/config"), "private")?;
    fs::File::create(root.join("large"))?
        .set_len(Limits::default().artifacts.max_file_bytes + 1)?;
    let args = [
        "measurement",
        "--id",
        "x",
        "--environment",
        "hil_bench",
        "--target-id",
        "board",
        "--clock-domain",
        "time",
        "--artifact",
        "firmware",
        "--stimulus",
        "load",
        "--output",
        "bundle",
    ];
    let invalid = |sample: &str, channel: &str| -> Test<Value> {
        let reply = run(
            &root,
            &[&args[..], &["--samples", sample, "--channel", channel]].concat(),
            false,
        )?;
        assert!(!root.join("bundle").exists());
        assert!(reply.pointer("/error/next").is_some());
        Ok(reply)
    };
    for bad in [
        "x:x:us:1:1:..",
        "x:x:us:1:1:2..1",
        "x:x:us:3:1:..2",
        "x:seq:us:1:1:0..",
        "x:x:us:1:1:0..:R1,R1",
    ] {
        invalid("log", bad)?;
    }
    let good = "x:x:us:1:1:..3";
    for file in [
        "missing",
        "../outside",
        ".git/config",
        ".git",
        root.join("log").to_str().ok_or("file")?,
    ] {
        invalid(file, good)?;
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("log", root.join("link"))?;
        invalid("link", good)?;
    }
    let refusal = invalid("large", good)?;
    assert_eq!(
        refusal
            .pointer("/error/where/budget")
            .ok_or("missing budget")?,
        "artifacts/max_file_bytes"
    );
    Ok(())
}

fn write_equivalence_inputs(root: &Path) -> Test {
    for name in ["app", "probed"] {
        fs::write(root.join(name), [1, 0, 1])?;
    }
    fs::write(root.join("load.jsonl"), r#"{"stimulus_id":"step"}"#)?;
    for name in ["before.jsonl", "after.jsonl"] {
        fs::write(
            root.join(name),
            r#"{"stimulus_id":"step","decision":"hold","final_state":"idle","fault_latched":false,"exit_code":0,"elapsed_us":14}"#,
        )?;
    }
    Ok(())
}

fn check_relaxed_deadline(root: &Path, args: &[&str], timing: [&str; 4]) -> Test {
    use critx_protocol::equivalence::InstrumentationEquivalence;
    let mut relaxed = args.to_vec();
    *relaxed.last_mut().ok_or("output")? = "relaxed";
    relaxed.extend(timing);
    relaxed.push("--allow-instrumented-over-deadline");
    let result = run(root, &relaxed, true)?;
    assert!(
        result
            .pointer("/result/policy_warning")
            .and_then(Value::as_str)
            .is_some_and(|s| s.contains("CX-VERIFY-EQUIV"))
    );
    let relaxed = InstrumentationEquivalence::decode(&fs::read(
        root.join("relaxed/instrumentation-equivalence.json"),
    )?)?;
    assert!(
        !relaxed
            .timing_budget
            .ok_or("timing budget")?
            .require_instrumented_within_deadline
    );
    Ok(())
}

#[test]
fn equivalence_requires_distinct_binaries_and_a_whole_timing_budget() -> Test {
    use critx_protocol::equivalence::{InstrumentationEquivalence, ProbeSinkKind};
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    write_equivalence_inputs(&root)?;
    let args = [
        "equivalence",
        "--id",
        "step",
        "--environment",
        "embedded_target",
        "--instrumentation-kind",
        "tracing",
        "--probe-sink",
        "ring_buffer",
        "--uninstrumented-artifact",
        "app",
        "--instrumented-artifact",
        "probed",
        "--stimulus-corpus",
        "load.jsonl",
        "--uninstrumented-trace",
        "before.jsonl",
        "--instrumented-trace",
        "after.jsonl",
        "--requirement-id",
        "R1,R2",
        "--output",
        "pair",
    ];
    let folder = root.join("pair");
    let refusal = run(&root, &args, false)?;
    assert_eq!(
        refusal
            .pointer("/error/where/pointer")
            .ok_or("missing pointer")?,
        "/instrumented_artifact/sha256"
    );
    assert!(!folder.exists());
    fs::write(root.join("probed"), [1, 0, 2])?;
    for incomplete in [
        &["--deadline-us", "15"][..],
        &["--max-overhead-us", "2"],
        &["--require-instrumented-within-deadline"],
        &["--allow-instrumented-over-deadline"],
    ] {
        run(&root, &[&args[..], incomplete].concat(), false)?;
        assert!(!folder.exists());
    }
    let timing = ["--deadline-us", "15", "--max-overhead-us", "2"];
    let result = run(&root, &[&args[..], &timing].concat(), true)?;
    assert_eq!(
        result.get("command").ok_or("missing command")?,
        "project.equivalence"
    );
    let raw = fs::read(folder.join("instrumentation-equivalence.json"))?;
    let record = InstrumentationEquivalence::decode(&raw)?;
    assert_eq!(record.encode()?, raw);
    assert_eq!(record.requirement_ids, ["R1", "R2"]);
    assert_eq!(record.isolation.probe_sink, ProbeSinkKind::RingBuffer);
    assert!(
        !record.isolation.shared_mutable_control_state
            && !record.isolation.allocates_in_control_loop
    );
    assert!(
        !record.authority.target_wcet_established
            && !record.authority.certified
            && !record.authority.authorized
    );
    let budget = record.timing_budget.as_ref().ok_or("timing budget")?;
    assert_eq!(budget.deadline_us.get(), 15);
    assert_eq!(budget.max_overhead_us, 2);
    assert!(budget.require_instrumented_within_deadline);
    check_relaxed_deadline(&root, &args, timing)?;
    original_inventory(
        &folder,
        &record.inventory,
        &[
            &record.uninstrumented_artifact,
            &record.instrumented_artifact,
            &record.stimulus_corpus,
            &record.uninstrumented_trace,
            &record.instrumented_trace,
        ],
    )
}
