//! Map layout observations to requested strength. Gaps remain unexecuted steps.

use super::{Language, Layout, Mode, Result, Strength};
use crate::lifecycle::store;
use critx_protocol::verification::{
    ExpectedVerificationOutput, FormalObligations, RecipeAuthorityBoundary,
    VerificationPillar as Pillar, VerificationRecipe, VerificationStep, VerificationToolPin,
    VerifierDriver as Driver,
};
use critx_wire::{INVENTORY_FORMAT, Key, Limits, Sha256Hex};
use std::num::NonZeroU64;

pub(super) fn plan(
    layout: &Layout,
    mode: Mode,
    strength: Strength,
    safety: bool,
    policy: Option<Sha256Hex>,
) -> Result<(VerificationRecipe, Vec<String>)> {
    let mut steps = Vec::new();
    let mut gaps = Vec::new();
    let mut push = |driver, lang, available: bool, purpose: &str| -> Result<()> {
        let missing = mode != Mode::Greenfield && !available;
        let step = step(layout, driver, lang, strength, purpose, missing)?;
        if missing {
            gaps.push(step.id.clone());
        }
        steps.push(step);
        Ok(())
    };
    let found = |marker| layout.detected.contains(marker);
    let native = layout.has(Language::C) || layout.has(Language::Cpp);
    let rust = layout.has(Language::Rust);
    let checks = strength >= Strength::V4;
    let proofs = strength == Strength::V5;
    if native {
        native_steps(layout, mode, strength, &mut push)?;
    }
    if rust {
        push(
            Driver::CargoNextest,
            Language::Rust,
            found("tests"),
            "Compare nextest discovery and execution on the selected target",
        )?;
        push(
            Driver::Clippy,
            Language::Rust,
            found("clippy") || layout.systems.contains("cargo"),
            "Map Clippy diagnostics to SARIF and compare the baseline",
        )?;
        if strength >= Strength::V3 || found("miri") || safety {
            push(
                Driver::Miri,
                Language::Rust,
                found("miri"),
                "Exercise Rust tests under Miri",
            )?;
        }
        if checks || found("kani") {
            push(
                Driver::Kani,
                Language::Rust,
                found("kani"),
                "Check Kani assertions, reachability and unwind completeness",
            )?;
        }
    }
    if proofs || found("lean") {
        push(
            Driver::Lean,
            layout.language(),
            found("lean"),
            "Build Lean and require exhaustive agreement with production code",
        )?;
    }
    if proofs || found("z3") {
        push(
            Driver::Z3,
            layout.language(),
            found("z3"),
            "Check source-derived SMT obligations with the pinned solver",
        )?;
    }
    let inventory = critx_wire::inventory_bytes(&[], &Limits::default())?;
    let recipe = VerificationRecipe {
        format: VerificationRecipe::FORMAT.into(),
        id: "project-verification".into(),
        revision: NonZeroU64::MIN,
        onboarding_mode: mode,
        guidelines_policy_sha256: policy,
        inventory: store::bind(Key::parse("inventory.json")?, &inventory, INVENTORY_FORMAT),
        steps,
        authority: RecipeAuthorityBoundary {
            executed: false,
            certified: false,
            authorized: false,
        },
    };
    Ok((recipe, gaps))
}

fn native_steps(
    layout: &Layout,
    mode: Mode,
    strength: Strength,
    push: &mut impl FnMut(Driver, Language, bool, &str) -> Result<()>,
) -> Result<()> {
    let cc = if layout.has(Language::Cpp) {
        Language::Cpp
    } else {
        Language::C
    };
    let checks = strength >= Strength::V4;

    let found = |marker| layout.detected.contains(marker);
    push(
        Driver::CTest,
        if layout.has(Language::C) {
            Language::C
        } else {
            cc
        },
        found("ctest") || found("tests") && layout.systems.contains("cmake"),
        "Reconcile CTest discovery with the JUnit report",
    )?;
    if found("gtest") || mode == Mode::Greenfield && cc == Language::Cpp {
        push(
            Driver::GTest,
            Language::Cpp,
            found("gtest"),
            "Run the GoogleTest binary and check skipped cases",
        )?;
    }
    push(
        Driver::ClangTidy,
        cc,
        found("clang-tidy"),
        "Analyze the configured translation units",
    )?;
    push(
        Driver::Cppcheck,
        cc,
        found("cppcheck") || found("compile_commands.json"),
        "Check diagnostics against the compilation database",
    )?;
    if checks || found("cbmc") {
        push(
            Driver::Cbmc,
            cc,
            found("cbmc"),
            "Check harness reachability and loop unwinding with CBMC",
        )?;
    }
    if layout.has(Language::C) && (strength == Strength::V5 || found("frama-c-wp")) {
        push(
            Driver::FramaCWp,
            Language::C,
            found("frama-c-wp"),
            "Discharge ACSL contracts and runtime obligations",
        )?;
    }
    Ok(())
}

fn step(
    layout: &Layout,
    driver: Driver,
    language: Language,
    target: Strength,
    purpose: &str,
    missing: bool,
) -> Result<VerificationStep> {
    let tool = critx_runners::catalog::verifier(driver)?;
    let id = if driver == Driver::CargoNextest {
        "cargo-nextest"
    } else {
        tool.id.as_str()
    };
    let pillar = match driver {
        Driver::CTest | Driver::GTest | Driver::CargoNextest | Driver::CargoTest => Pillar::Test,
        Driver::Clippy | Driver::ClangTidy | Driver::Cppcheck | Driver::Miri => {
            Pillar::StaticAnalysis
        }
        Driver::Cbmc | Driver::Kani => Pillar::ModelCheck,
        Driver::FramaCWp | Driver::Lean | Driver::Z3 => Pillar::Prover,
        Driver::CustomPinned => return Err("select an installed project verifier".into()),
    };
    let model = pillar == Pillar::ModelCheck;
    let proof = pillar == Pillar::Prover;
    let strength = match pillar {
        Pillar::ModelCheck => Strength::V4,
        Pillar::Prover => Strength::V5,
        _ => target.min(Strength::V3),
    };
    let formal = (model || proof).then_some(FormalObligations {
        require_unwinding_assertions: model,
        require_reachability_cover: model,
        forbid_sorry_axioms: proof,
        require_mechanical_tie: proof,
        unwind_bound: if model { NonZeroU64::new(8) } else { None },
    });
    let args = arguments(layout, language, tool.argv);
    let [report] = tool.required_outputs.as_slice() else {
        return Err("select a single-output catalog verifier".into());
    };
    let role = if proof { "proof" } else { report.as_str() };
    let extension = match tool.reader.as_str() {
        "junit" | "cppcheck-xml" => "xml",
        "clang-tidy" => "txt",
        "sarif@2.1.0" => "sarif",
        _ => "json",
    };
    let destination = &tool
        .outputs
        .get(report)
        .ok_or("missing catalog report")?
        .from;
    let path = match destination.as_str() {
        "stdout" | "stderr" => format!("out/{id}.{extension}"),
        file => file.to_owned(),
    };
    let mut outputs = vec![ExpectedVerificationOutput {
        role: role.into(),
        reader: tool.reader,
        recorded: None,
        output_relpath: Key::parse(&path)?,
    }];
    if proof {
        outputs.push(ExpectedVerificationOutput {
            role: "agreement".into(),
            reader: critx_wire::PROOF_RECEIPT_FORMAT.into(),
            recorded: None,
            output_relpath: Key::parse(&format!(".critx/reports/{id}-agreement.json"))?,
        });
    }
    Ok(VerificationStep {
        id: id.into(),
        title: if missing {
            format!("Gap: {purpose}")
        } else {
            purpose.into()
        },
        pillar,
        language,
        strength,
        requirements: vec![],
        tool: VerificationToolPin {
            driver,
            executable: tool.executable,
            version: None,
            executable_sha256: None,
            args,
            env_allowlist: vec![],
            timeout_seconds: NonZeroU64::new(if model || proof { 1800 } else { 600 })
                .ok_or("timeout")?,
        },
        inputs: vec![],
        formal,
        outputs,
    })
}

fn arguments(layout: &Layout, language: Language, args: Vec<String>) -> Vec<String> {
    let (extensions, default): (&[&str], _) = if language == Language::Cpp {
        (&["cpp", "cc", "cxx", "C"], "src/main.cpp")
    } else {
        (&["c"], "src/main.c")
    };
    let mut result = Vec::new();
    for arg in args {
        let value = match arg.as_str() {
            "--project=build/compile_commands.json"
                if layout.inputs.contains("compile_commands.json") =>
            {
                result.push("--project=compile_commands.json".into());
                continue;
            }
            "build"
                if result.last().is_some_and(|p| p == "-p")
                    && layout.inputs.contains("compile_commands.json") =>
            {
                result.push(".".into());
                continue;
            }
            "{common}" => {
                result.extend(["--locked".into(), "--offline".into()]);
                continue;
            }
            "{config}" => ".config/nextest.toml",
            "{source}" => layout.first(extensions).unwrap_or(default),
            "{harness}" => layout
                .inputs
                .iter()
                .find(|k| {
                    (k.contains("cbmc") || k.contains("harness"))
                        && extensions.iter().any(|e| k.ends_with(&format!(".{e}")))
                })
                .map_or(
                    if language == Language::Cpp {
                        "proofs/harness.cpp"
                    } else {
                        "proofs/harness.c"
                    },
                    String::as_str,
                ),
            "{obligation}" => layout.first(&["smt2"]).unwrap_or("proofs/obligations.smt2"),
            _ => {
                result.push(arg);
                continue;
            }
        };
        // A filename supplied by the subject must never become a command option.
        result.push(format!("./{value}"));
    }
    result
}
