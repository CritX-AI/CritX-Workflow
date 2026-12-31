//! Plan project verification and stage exact originals. Implements: DD-12, DD-13.

mod inspect;
mod observations;
mod routes;
mod stage;

use crate::{
    RepositoryRoot,
    lifecycle::{Result, refused, store},
    workspace::read_regular,
    workspace_overlay::attachment,
};
use critx_protocol::verification::{
    ProjectOnboardingMode as Mode, VerificationLanguage as Language, VerificationRecipe,
    VerificationStrength as Strength,
};
use critx_wire::{Limits, Sha256Hex, canonical_json_bytes};
use inspect::{Layout, inspect};
pub use observations::{Equivalence, Measurement};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

const RECIPE: &str = "verification-recipe.json";
const LOCK: &str = "critx-guidelines.lock";

#[derive(Debug, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
#[cfg_attr(feature = "cli", derive(clap::Subcommand))]
#[cfg_attr(feature = "mcp", derive(rmcp::schemars::JsonSchema), schemars(crate = "rmcp::schemars", extend("type" = "object")))]
pub enum Request {
    /// Scaffold verification settings for a new project.
    Init {
        #[cfg_attr(feature="cli", arg(long, value_parser=["c","cpp","rust","polyglot"]))]
        lang: String,
        #[cfg_attr(feature="cli", arg(long, value_parser=["tool","safety-critical"]))]
        domain: String,
        #[cfg_attr(feature="cli", arg(long, value_parser=["V2","V3","V4","V5"]))]
        strength: Option<String>,
        /// Guidelines Git checkout whose committed policy supplies the lock and lints.
        #[cfg_attr(feature = "cli", arg(long))]
        guidelines: Option<PathBuf>,
        /// Replace existing scaffold files.
        #[serde(default)]
        #[cfg_attr(feature = "cli", arg(long))]
        force: bool,
    },
    /// Inspect an existing tree and stage a migration plan without editing its build.
    Migrate {
        #[cfg_attr(feature="cli", arg(long, value_parser=["tool","safety-critical"]))]
        domain: Option<String>,
        #[cfg_attr(feature="cli", arg(long, value_parser=["V2","V3","V4","V5"]))]
        target_strength: Option<String>,
        #[cfg_attr(feature = "cli", arg(long))]
        output: Option<PathBuf>,
    },
    /// Bind an external --overlay to an unchanged subject.
    Attach {
        #[cfg_attr(feature="cli", arg(long, value_parser=["tool","safety-critical"]))]
        domain: Option<String>,
        #[cfg_attr(feature="cli", arg(long, value_parser=["V2","V3","V4","V5"]))]
        strength: Option<String>,
    },
    /// Stage a new CERT inventory with source inputs and optional original reports.
    Recipe {
        /// Directory holding a previously staged migration plan and recipe.
        #[cfg_attr(feature = "cli", arg(long, value_name = "DIR"))]
        from: Option<PathBuf>,
        #[cfg_attr(feature = "cli", arg(long, value_name = "NEW_DIR"))]
        output: PathBuf,
        /// Supply an original for the sole output, the primary proof or a named role.
        #[serde(default)]
        #[cfg_attr(feature="cli", arg(long="report",visible_alias="record-output",value_name="STEP_ID[:ROLE]=PATH",num_args=1..))]
        record_output: Vec<String>,
    },
    /// Stage a target measurement, channel budgets and the original sample stream.
    Measurement(Measurement),
    /// Stage two builds and their traces for an instrumentation comparison.
    Equivalence(Equivalence),
}

impl Request {
    #[must_use]
    pub const fn command(&self) -> &'static str {
        match self {
            Self::Init { .. } => "project.init",
            Self::Migrate { .. } => "project.migrate",
            Self::Attach { .. } => "project.attach",
            Self::Recipe { .. } => "project.recipe",
            Self::Measurement(_) => "project.measurement",
            Self::Equivalence(_) => "project.equivalence",
        }
    }

    /// The CLI and MCP share this bounded operation and refusal record.
    #[must_use]
    pub fn execute(&self, root: &RepositoryRoot, mcp: bool) -> Value {
        let command = self.command();
        match self.dispatch(root, mcp) {
            Ok(result) => json!({"ok":true,"command":command,"result":result}),
            Err(error) => {
                if let Some(crate::ToolingError::LimitExceeded {
                    path,
                    budget,
                    observed,
                    ceiling,
                }) = error.downcast_ref()
                {
                    return refused(
                        command,
                        json!("limit_exceeded"),
                        error.to_string(),
                        json!({"key":path,"budget":budget,"observed":observed,"ceiling":ceiling}),
                        json!(match *budget {
                            "verification/max_recipe_bytes" =>
                                "Select fewer inputs per step or split the recipe into smaller recipes.",
                            "verification/max_bindings_per_step" =>
                                "Reduce the step's combined inputs and recorded outputs.",
                            "verification/declared_outputs" =>
                                "Supply at most one --report per declared step and role.",
                            "artifacts/max_file_bytes" =>
                                "Select a smaller original within the file size limit.",
                            "measurement/max_channels" =>
                                "Supply 1 to 128 channels per measurement.",
                            "project/max_lock_bytes" =>
                                "Select a Guidelines lock within the byte limit.",
                            _ => "Select a smaller project or reduce the input list.",
                        }),
                    );
                }
                let (code, at) = error.downcast_ref::<critx_protocol::Refusal>().map_or_else(
                    || (json!("invalid_project"), json!("project")),
                    |r| (json!(r.code), crate::lifecycle::refusal_location(r)),
                );
                let hint = match at.get("pointer").and_then(Value::as_str) {
                    Some("/instrumented_artifact/sha256" | "/instrumented_artifact/key") => {
                        "Select the distinct original and instrumented binaries."
                    }
                    Some("/instrumented_trace/key") => "Select a separate trace for each build.",
                    Some(pointer) if pointer.starts_with("/channels") => {
                        "Check channel IDs, columns, decimal scales, sample counts and inclusive bounds."
                    }
                    _ => "Check the subject, overlay, selected inputs and output directory.",
                };
                refused(
                    command,
                    code,
                    error.to_string(),
                    at,
                    json!({"action":"fix_input","hint":hint}),
                )
            }
        }
    }

    fn dispatch(&self, root: &RepositoryRoot, mcp: bool) -> Result<Value> {
        root.canonical_path()
            .to_str()
            .ok_or("select a UTF-8 project path")?;
        match self {
            Self::Init {
                lang,
                domain,
                strength,
                guidelines,
                force,
            } => {
                if root.is_overlay() {
                    return Err("use project attach for a read-only subject".into());
                }
                let language: Language = serde_json::from_value(json!(lang))?;
                let target = Target::new(Some(domain), strength.as_deref())?;
                let source = guidelines
                    .as_deref()
                    .map(|dir| -> Result<_> {
                        if mcp {
                            Ok(root.resolve(dir)?)
                        } else {
                            Ok(dir.canonicalize()?)
                        }
                    })
                    .transpose()?;
                init(
                    root,
                    &Layout::new(language),
                    &target,
                    source.as_deref(),
                    *force,
                )
            }
            Self::Attach { domain, strength } => {
                if !root.is_overlay() {
                    return Err(
                        "select an external directory with --overlay or CRITX_OVERLAY_DIR".into(),
                    );
                }
                let target = Target::new(domain.as_deref(), strength.as_deref())?;
                let (layout, before) = inspect(root, true)?;
                let result = onboard(root, root.state(), &layout, Mode::ExternalOverlay, &target)?;
                if before != inspect(root, true)?.1 {
                    return Err("subject changed during attachment; inspect the tree before using the overlay".into());
                }
                Ok(result)
            }
            Self::Migrate {
                domain,
                target_strength,
                output,
            } => {
                let target = Target::new(domain.as_deref(), target_strength.as_deref())?;
                let (layout, _) = inspect(root, false)?;
                let dir = output
                    .as_ref()
                    .map(|dir| -> Result<_> {
                        Ok(RepositoryRoot::create_project(&destination(
                            root, dir, mcp,
                        )?)?)
                    })
                    .transpose()?;
                onboard(
                    root,
                    dir.as_ref().unwrap_or(root.state()),
                    &layout,
                    Mode::Migrated,
                    &target,
                )
            }
            Self::Measurement(args) => args.stage(root, mcp),
            Self::Equivalence(args) => args.stage(root, mcp),
            Self::Recipe {
                from,
                output,
                record_output,
            } => {
                let source = from
                    .as_deref()
                    .map(|dir| -> Result<_> {
                        check_path(dir, mcp)?;
                        let path = if dir.is_absolute() {
                            dir.to_owned()
                        } else {
                            root.resolve(dir)?
                        };
                        Ok(RepositoryRoot::open_absolute(&path)?)
                    })
                    .transpose()?;
                stage::bundle(
                    root,
                    source.as_ref().unwrap_or(root),
                    &destination(root, output, mcp)?,
                    record_output,
                    mcp,
                )
            }
        }
    }
}

fn check_path(path: &Path, mcp: bool) -> Result<()> {
    if mcp && path.is_absolute()
        || path
            .components()
            .any(|c| c.as_os_str().eq_ignore_ascii_case(".git"))
    {
        return Err("choose a workspace-relative directory outside Git metadata".into());
    }
    Ok(())
}

fn destination(root: &RepositoryRoot, path: &Path, mcp: bool) -> Result<PathBuf> {
    check_path(path, mcp)?;
    let output = root.output(path)?;
    output
        .to_str()
        .ok_or("select a UTF-8 project output path")?;
    Ok(output)
}

struct Target<'a> {
    domain: &'a str,
    strength: Strength,
}

impl<'a> Target<'a> {
    fn new(domain: Option<&'a str>, strength: Option<&str>) -> Result<Self> {
        let domain = domain.unwrap_or("tool");
        let default = match domain {
            "tool" => "V3",
            "safety-critical" => "V4",
            _ => return Err("select tool or safety-critical".into()),
        };
        let strength = serde_json::from_value(json!(strength.unwrap_or(default)))?;
        if strength == Strength::V1 {
            return Err("select V2, V3, V4 or V5".into());
        }
        Ok(Self { domain, strength })
    }
    fn safety(&self) -> bool {
        self.domain == "safety-critical"
    }
}

fn policy(root: &RepositoryRoot) -> Result<Option<Sha256Hex>> {
    const MAX_LOCK_BYTES: usize = 1024 * 1024;
    let path = Path::new(LOCK);
    if !root.resolve(path)?.try_exists()? {
        return Ok(None);
    }
    inspect::bound(
        "project/max_lock_bytes",
        root.require_file(path)?.metadata()?.len(),
        MAX_LOCK_BYTES as u64,
    )?;
    let (_, bytes) = read_regular(root, path, MAX_LOCK_BYTES)?;
    let value = critx_wire::parse_bounded_json(&bytes, Limits::default().json)?;
    Ok(Some(Sha256Hex::parse(
        value
            .get("policy_sha256")
            .and_then(Value::as_str)
            .ok_or("missing policy_sha256 in Guidelines lock")?,
    )?))
}

fn encoded(recipe: &VerificationRecipe) -> Result<Vec<u8>> {
    let bytes = recipe.encode()?;
    VerificationRecipe::decode(&bytes, &Limits::default())?;
    Ok(bytes)
}

type Files = BTreeMap<&'static str, Vec<u8>>;

fn publish(root: &RepositoryRoot, files: &Files, replace: bool) -> Result<()> {
    let dirs = [".critx/work", ".critx/evidence", ".critx/reviews"];
    for name in dirs.into_iter().chain(files.keys().copied()) {
        let path = root.resolve(Path::new(name))?;
        if path.try_exists()?
            && if dirs.contains(&name) {
                !path.is_dir()
            } else {
                !replace || !path.is_file()
            }
        {
            return Err(format!("{name} already exists; choose a fresh destination or use project init --force for scaffold files").into());
        }
    }
    for dir in dirs {
        fs::create_dir_all(root.resolve(Path::new(dir))?)?;
    }
    for (name, bytes) in files {
        let path = root.resolve(Path::new(name))?;
        fs::create_dir_all(path.parent().ok_or("expected file parent")?)?;
        store::atomic(&path, bytes, replace)?;
    }
    Ok(())
}

fn init(
    root: &RepositoryRoot,
    layout: &Layout,
    target: &Target<'_>,
    source: Option<&Path>,
    force: bool,
) -> Result<Value> {
    let mut files = Files::new();
    if layout.has(Language::Rust) {
        files.insert(
            "Cargo.toml",
            include_bytes!("../../resources/project/Cargo.toml.in").to_vec(),
        );
        if !force || !root.resolve(Path::new("src/lib.rs"))?.try_exists()? {
            files.insert("src/lib.rs", b"#![forbid(unsafe_code)]\n".to_vec());
        }
        files.insert(
            ".config/nextest.toml",
            critx_runners::catalog::NEXT.to_vec(),
        );
        files.insert(
            "rust-toolchain.toml",
            include_bytes!("../../resources/project/rust-toolchain.toml").to_vec(),
        );
    }
    if layout.has(Language::C) || layout.has(Language::Cpp) {
        let languages = match layout.language() {
            Language::C => "C",
            Language::Cpp => "CXX",
            _ => "C CXX",
        };
        files.insert("CMakeLists.txt",format!("cmake_minimum_required(VERSION 3.25)\nproject(project LANGUAGES {languages})\ninclude(CTest)\n").into_bytes());
        files.insert(
            "CMakePresets.json",
            include_bytes!("../../resources/project/CMakePresets.json").to_vec(),
        );
        let checks = if target.safety() {
            "clang-analyzer-*,bugprone-*,cert-*,portability-*"
        } else {
            "clang-analyzer-*,bugprone-*"
        };
        files.insert(
            ".clang-tidy",
            format!("Checks: '-*,{checks}'\nWarningsAsErrors: '*'\n").into_bytes(),
        );
    }
    if target.safety() || target.strength >= Strength::V4 {
        let mut tools = Vec::new();
        if layout.has(Language::Rust) {
            tools.push("kani");
        }
        if layout.has(Language::Cpp) || layout.has(Language::C) {
            tools.push("cbmc");
        }
        if target.strength == Strength::V5 {
            tools.extend(["lean", "z3"]);
            if layout.has(Language::C) {
                tools.push("frama-c-wp");
            }
        }
        files.insert("proof-tools.toml",format!("tools = {tools:?}\nunwind_bound = 8\nrequire_unwinding_assertions = true\nrequire_reachability_cover = true\nrequire_mechanical_tie = true\n").into_bytes());
    }
    let digest = if let Some(source) = source {
        // Use the existing committed-policy reader and lint writer in isolation.
        let tmp = tempfile::tempdir_in(root.canonical_path())?;
        let scratch = RepositoryRoot::open_absolute(tmp.path())?;
        if let Some(manifest) = files.get("Cargo.toml") {
            fs::write(tmp.path().join("Cargo.toml"), manifest)?;
        }
        crate::guidelines::update(&scratch, source, false)?;
        if files.contains_key("Cargo.toml") {
            files.insert("Cargo.toml", fs::read(tmp.path().join("Cargo.toml"))?);
        }
        files.insert(LOCK, fs::read(tmp.path().join(LOCK))?);
        policy(&scratch)?
    } else {
        policy(root)?
    };
    let (recipe, _) = routes::plan(
        layout,
        Mode::Greenfield,
        target.strength,
        target.safety(),
        digest,
    )?;
    let project = json!({"format":"critx.project/1","language":layout.language(),"languages":layout.languages,"domain":target.domain,"target_strength":target.strength,"onboarding_mode":Mode::Greenfield});
    files.insert(".critx/project.json", canonical_json_bytes(&project)?);
    files.insert(RECIPE, encoded(&recipe)?);
    publish(root, &files, force)?;
    Ok(
        json!({"project":project,"files":files.keys().collect::<Vec<_>>(),"steps":recipe.steps.len()}),
    )
}

fn onboard(
    root: &RepositoryRoot,
    dest: &RepositoryRoot,
    layout: &Layout,
    mode: Mode,
    target: &Target<'_>,
) -> Result<Value> {
    let (recipe, gaps) = routes::plan(
        layout,
        mode,
        target.strength,
        target.safety(),
        policy(root)?,
    )?;
    let mut files = Files::new();
    let mut record = if mode == Mode::ExternalOverlay {
        let initial = attachment(root);
        let (_, bytes) = read_regular(dest, Path::new("project.json"), 1024 * 1024)?;
        if critx_wire::parse_bounded_json(&bytes, Limits::default().json)? != initial {
            return Err(
                "project.json already contains an attachment; select a fresh overlay".into(),
            );
        }
        initial
    } else {
        files.insert(
            "lint-ratchet.policy.json",
            critx_runners::catalog::entry("tools/lint-ratchet.policy.json")?.to_vec(),
        );
        files.insert(
            "lint-context.template.json",
            canonical_json_bytes(&json!({
                "report":null, "target":"", "features":[], "items":[], "baseline":[],
                "suppressions":[], "classes":null
            }))?,
        );
        json!({
            "format":"critx.migration-plan/1",
            "summary":format!("{:?} project, {} proposed steps, {} gaps to {:?}. Existing build files are unchanged.",
                layout.language(),recipe.steps.len(),gaps.len(),target.strength),
            "lint_policy":{"preset":"lint-ratchet","template":"lint-ratchet.policy.json","context_template":"lint-context.template.json",
                "max_new_errors":0,"baseline":"Supply reviewed sites from the selected base revision by lint, package, file and item."}
        })
    };
    let fields = record.as_object_mut().ok_or("expected project record")?;
    fields.insert("language".into(), json!(layout.language()));
    fields.insert("languages".into(), json!(layout.languages));
    fields.insert("build_systems".into(), json!(layout.systems));
    fields.insert("domain".into(), json!(target.domain));
    fields.insert("target_strength".into(), json!(target.strength));
    fields.insert("onboarding_mode".into(), json!(mode));
    fields.insert("detected".into(), json!(layout.detected));
    fields.insert("gap_steps".into(), json!(gaps));
    fields.insert("recipe".into(), json!(RECIPE));
    fields.insert(
        "steps".into(),
        json!(recipe.steps.iter().map(|step| json!({
        "id":step.id,"title":step.title,"driver":step.tool.driver,"strength":step.strength
    })).collect::<Vec<_>>()),
    );
    if mode == Mode::Migrated {
        files.insert("migration-plan.json", canonical_json_bytes(&record)?);
    }
    files.insert(RECIPE, encoded(&recipe)?);
    publish(dest, &files, false)?;
    if mode == Mode::ExternalOverlay {
        store::atomic(
            &dest.resolve(Path::new("project.json"))?,
            &canonical_json_bytes(&record)?,
            true,
        )?;
    }
    Ok(record)
}
