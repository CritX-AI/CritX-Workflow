use anyhow::{Context, Result, bail, ensure};
use clap::Parser;
use critx_regen::site::{self, SourceFile};
use critx_regen::{
    ArtifactSourceSpec, DocumentationIdentity, PreloadedArtifact, artifact_source_specs,
    parser_from_glossary_and_artifacts_bytes, parser_from_glossary_bytes,
};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
const MAX_FILE_BYTES: u64 = 8 * 1024 * 1024;
const MAX_TREE_BYTES: u64 = 64 * 1024 * 1024;
const MAX_FILES: usize = 512;
const MAX_PRODUCTS: usize = 4096;
const MAX_OUTPUT_BYTES: u64 = 512 * 1024 * 1024;
/// Captured CritX.AI 2026 material controllers, one file so a page asks once.
/// The shell's own controller alone decides when the weave runs.
const DOC_MATERIALS: &str = concat!(
    include_str!("../assets/documentation-ui/mineral-weave.js"),
    include_str!("../assets/documentation-ui/etching.js")
);

// The same logical resources enter ReGen whether the shell travels with the
// publisher or the caller supplies an editable shared source tree.
macro_rules! shell_resources {
    ($dir:literal, $($name:literal),+ $(,)?) => {
        &[$(($name, include_bytes!(concat!(env!("OUT_DIR"), "/docs/", $dir, "/", $name)).as_slice())),+]
    };
}
const SUITE_TEMPLATES: &[(&str, &[u8])] = shell_resources!(
    "templates",
    "base.html",
    "page.html",
    "guide-map.html",
    "instrument.html",
    "story.html",
    "trial.html",
);
const SUITE_ASSETS: &[(&str, &[u8])] = shell_resources!(
    "assets",
    "workflow.css",
    "workflow.js",
    "regen-search.js",
    "reading-theme.js",
    "structured-docs.css",
    "projects.css",
    "projects.js",
    "stories.css",
    "stories.js",
);

mod projects;
mod verify;

#[cfg(feature = "dev")]
mod docs_dev;

#[derive(Clone, Debug, Parser)]
#[command(
    name = "critx-regen",
    version,
    long_version = concat!(env!("CARGO_PKG_VERSION"), " (protocol/release: Hephaestus 0.1.0)"),
    about = "Generate or verify Workflow-family documentation",
    arg_required_else_help = true,
    args_conflicts_with_subcommands = true,
    subcommand_negates_reqs = true
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
    #[command(flatten)]
    render: Option<Arguments>,
}

#[derive(Clone, Debug, clap::Subcommand)]
enum Command {
    /// Check installed guides, original sources and static references without fetching URLs.
    Verify(verify::Options),
}

#[derive(Clone, Debug, clap::Args)]
struct Arguments {
    /// Documentation source containing regen.toml and content.
    #[arg(long)]
    source: PathBuf,
    /// Optional source providing the shared templates and shell assets.
    #[arg(long)]
    shared_source: Option<PathBuf>,
    /// Use the publisher's built-in manual templates, reading assets and glossary.
    #[arg(long, conflicts_with_all = ["shared_source", "glossary"])]
    suite_shell: bool,
    /// Append a native regen.diagram/1 GSN book (up to 1 MiB) to the product-case page.
    #[arg(long, value_name = "FILE")]
    case_book: Option<PathBuf>,
    /// New output directory outside the source trees; its parent must exist.
    #[arg(long)]
    output: PathBuf,
    /// Exact machine glossary; defaults to glossary.json beside the source tree.
    #[arg(long)]
    glossary: Option<PathBuf>,
    /// Explicit root used to resolve source paths in SOURCE/artifact-catalog.json.
    #[arg(long, value_name = "ROOT")]
    artifact_root: Option<PathBuf>,
    /// The example projects. Defaults to the projects shipped beside the Workflow manual's
    /// source (`../examples/projects/corpus`); name another copy to replace them.
    #[arg(long, value_name = "ROOT")]
    atlas_root: Option<PathBuf>,
    /// Exact static example computed by a downstream owner (required by CERT pages).
    #[arg(long)]
    showcase: Option<PathBuf>,
    /// The example projects' requirement documents: one folder per project with the files
    /// of its format chain, a `chain.json` and ReGen's measure record for each step.
    /// Defaults to `../examples/projects/requirements` beside the source when it exists.
    #[arg(long, value_name = "DIR")]
    example_formats: Option<PathBuf>,
    /// Where a checkout holds the requirement documents, for the commands a page states.
    /// Known for the copy the suite ships; another directory states none.
    #[arg(skip)]
    example_formats_home: Option<String>,
    /// A build profile declared by regen.toml.
    #[arg(long)]
    profile: Option<String>,
    /// Where pages load the Terminess subset of machine text: an absolute https directory URL
    /// whose `<sha256>/` holds it (the deployed sites' shared path). By default the manual
    /// ships it below `assets/fonts/<sha256>/`.
    #[arg(long, value_name = "URL")]
    font_base_url: Option<String>,
    /// Use local shell assets and relative navigation without hosted canonical metadata.
    /// Standalone closure unless regen.toml explicitly declares composition_base_url.
    #[arg(long)]
    offline: bool,
    /// Watch original documentation through a bounded native loopback session.
    #[cfg(feature = "dev")]
    #[arg(long)]
    dev: bool,
    /// Explicit managed-session identity (required with --dev).
    #[cfg(feature = "dev")]
    #[arg(long, requires = "dev")]
    session: Option<String>,
    /// Loopback listening address; port zero selects a free port.
    #[cfg(feature = "dev")]
    #[arg(long, default_value = "127.0.0.1:0")]
    http: std::net::SocketAddr,
}
/// The Workflow manual ships with its example projects: without an explicit root the
/// adapter reads the copy beside the documentation source, and the projects' requirement
/// documents where that folder exists. Another manual has no such copy and names none.
fn shipped_projects(arguments: &mut Arguments) {
    let examples = arguments.source.join("../examples/projects");
    if !arguments.suite_shell
        && arguments.atlas_root.is_none()
        && examples.join("corpus/SHA256SUMS.json").is_file()
    {
        arguments.atlas_root = Some(examples.join("corpus"));
    }
    if arguments.example_formats.is_some() {
        return;
    }
    // The requirement documents sit beside the corpus of the shipped copy, wherever that copy
    // is read from: beside the source, or a frozen snapshot an assembly names with --atlas-root.
    let shipped = arguments
        .atlas_root
        .as_ref()
        .and_then(|root| root.parent())
        .filter(|projects| projects.ends_with("examples/projects"))
        .map(|projects| projects.join("requirements"))
        .filter(|requirements| requirements.is_dir());
    if let Some(requirements) = shipped {
        arguments.example_formats = Some(requirements);
        arguments.example_formats_home = Some("examples/projects/requirements".to_owned());
    }
}

fn main() -> ExitCode {
    on_workflow_stack(command)
}

// Keep the publisher independent of the Workflow CLI and its dependencies.
fn on_workflow_stack(work: fn() -> ExitCode) -> ExitCode {
    std::thread::scope(|scope| {
        let worker = std::thread::Builder::new()
            .name("critx-regen".into())
            .stack_size(8 * 1024 * 1024)
            .spawn_scoped(scope, work);
        match worker {
            Ok(worker) => match worker.join() {
                Ok(code) => code,
                Err(panic) => std::panic::resume_unwind(panic),
            },
            Err(error) => {
                let _ = writeln!(
                    io::stderr().lock(),
                    "critx-regen: cannot start command thread: {error}"
                );
                ExitCode::from(2)
            }
        }
    })
}

#[inline(never)]
fn command() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(error) if !error.use_stderr() => {
            return if output(error.to_string().trim_end()).is_ok() {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            };
        }
        Err(error) => {
            use clap::error::ErrorKind;
            let _ = match error.kind() {
                ErrorKind::MissingRequiredArgument
                | ErrorKind::ArgumentConflict
                | ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand => {
                    write!(io::stderr().lock(), "{error}")
                }
                kind => writeln!(
                    io::stderr().lock(),
                    "critx-regen: {kind}; check options with --help"
                ),
            };
            return ExitCode::from(2);
        }
    };
    let operation = if cli.command.is_some() {
        "verify"
    } else {
        "generate"
    };
    match run(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            let _ = writeln!(
                io::stderr().lock(),
                "critx-regen {operation}: {}",
                diagnostic(&error)
            );
            ExitCode::FAILURE
        }
    }
}

fn output(value: impl std::fmt::Display) -> Result<()> {
    let mut out = io::stdout().lock();
    writeln!(out, "{value}")
        .and_then(|()| out.flush())
        .context("could not write stdout; check the destination and inspect any installed output")
}

fn single_line(text: &str) -> String {
    let mut result = String::new();
    for c in text.chars() {
        if result.len() >= 2048 {
            result.push_str("… [truncated]");
            break;
        }
        if c.is_control()
            || matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{206f}')
        {
            result.extend(c.escape_unicode());
        } else {
            result.push(c);
        }
    }
    result
}

fn diagnostic(error: &anyhow::Error) -> String {
    let mut message = String::new();
    for cause in error.chain().take(6) {
        if !message.is_empty() {
            message.push_str(": ");
        }
        if let Some(toml) = cause.downcast_ref::<toml::de::Error>() {
            message.push_str("check TOML syntax and field types");
            if let Some(span) = toml.span() {
                use std::fmt::Write as _;
                let _ = write!(message, " at byte {}", span.start);
            }
        } else {
            message.push_str(&single_line(&cause.to_string()));
        }
    }
    message
}

fn run(cli: Cli) -> Result<()> {
    if let Some(Command::Verify(options)) = cli.command {
        return verify::run(&options);
    }
    let mut arguments = cli.render.context("provide --source and --output")?;
    shipped_projects(&mut arguments);
    #[cfg(feature = "dev")]
    if arguments.dev {
        return docs_dev::run(arguments);
    }
    let destination = single_line(&arguments.output.to_string_lossy());
    let rendered = generate(arguments, &regen_core::NeverCancel)?;
    if let Some(glossary) = &rendered.glossary {
        report_terms(glossary, &mut io::stderr().lock())?;
    }
    output(format_args!(
        "generated {} pages into {destination}",
        rendered.pages
    ))
}

// The manifest retains each affected page, form, entry and occurrence count.
fn report_terms(glossary: &serde_json::Value, err: &mut impl Write) -> Result<()> {
    if let Some(rows) = glossary
        .get("diagnostics")
        .and_then(serde_json::Value::as_array)
        && !rows.is_empty()
    {
        writeln!(err, "warning: documentation installed; {} ambiguous glossary matches left unmarked. Inspect glossary.diagnostics in regen-manifest.json and disambiguate the entries.", rows.len())
            .context("documentation installed but could not report glossary warnings; inspect regen-manifest.json")?;
    }
    Ok(())
}

// The owning component supplies these exact bytes for both manuals.
fn shell_files() -> impl Iterator<Item = (&'static str, &'static [u8])> {
    [
        (
            "regen-syntax.css",
            regen_render::syntax::STYLESHEET.as_bytes(),
        ),
        (
            "regen-viewport.css",
            regen_render::viewport::COMPONENT_CSS.as_bytes(),
        ),
        (
            "regen-viewport.js",
            regen_render::viewport::COMPONENT_JS.as_bytes(),
        ),
        (
            "regen-showcase.css",
            regen_render::showcase::COMPONENT_CSS.as_bytes(),
        ),
        (
            "regen-showcase.js",
            regen_render::showcase::COMPONENT_JS.as_bytes(),
        ),
        (
            "regen-explorer.css",
            regen_render::explorer::COMPONENT_CSS.as_bytes(),
        ),
        (
            "regen-explorer.js",
            regen_render::explorer::COMPONENT_JS.as_bytes(),
        ),
        (
            "regen-diagram.css",
            regen_render::diagram::COMPONENT_CSS.as_bytes(),
        ),
        (
            "regen-diagram.js",
            regen_render::diagram::COMPONENT_JS.as_bytes(),
        ),
        (
            "regen-exploration.css",
            regen_render::exploration::COMPONENT_CSS.as_bytes(),
        ),
        (
            "regen-exploration.js",
            regen_render::exploration::COMPONENT_JS.as_bytes(),
        ),
        (
            "regen-terms.css",
            regen_render::terms::COMPONENT_CSS.as_bytes(),
        ),
        (
            "regen-terms.js",
            regen_render::terms::COMPONENT_JS.as_bytes(),
        ),
        ("critx-materials.js", DOC_MATERIALS.as_bytes()),
    ]
    .into_iter()
}

fn generate(
    arguments: Arguments,
    cancel: &dyn regen_core::Cancellation,
) -> Result<site::DocumentationSite> {
    require_directory(&arguments.source)?;
    let source = fs::canonicalize(&arguments.source).context("cannot resolve source directory")?;
    require_file(&source.join("regen.toml"))?;
    require_directory(&source.join("content"))?;
    let mounted = arguments.suite_shell || arguments.shared_source.is_some();
    if !mounted {
        require_directory(&source.join("assets"))?;
        require_directory(&source.join("templates"))?;
    }
    let shared_source = arguments
        .shared_source
        .as_ref()
        .map(|path| {
            require_directory(path)?;
            fs::canonicalize(path).context("cannot resolve shared shell source")
        })
        .transpose()?;
    if let Some(shared) = &shared_source {
        ensure!(
            !shared.starts_with(&source) && !source.starts_with(shared),
            "shared shell source must be a distinct, non-nested documentation source"
        );
        require_directory(&shared.join("templates"))?;
        for &(name, _) in SUITE_ASSETS {
            require_file(&shared.join("assets").join(name))
                .with_context(|| format!("missing shared shell asset {name}"))?;
        }
    }
    let identity = match fs::symlink_metadata(source.join("identity.toml")) {
        Ok(_) => {
            DocumentationIdentity::from_toml_bytes(&read_bounded(&source.join("identity.toml"))?)?
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            ensure!(
                !mounted,
                "a shared shell requires source-owned identity.toml"
            );
            DocumentationIdentity::default()
        }
        Err(error) => return Err(error).context("cannot inspect identity.toml"),
    };
    let identity_assets = [
        resolve_identity_asset(&source, shared_source.as_deref(), &identity.animated_asset)?,
        resolve_identity_asset(&source, shared_source.as_deref(), &identity.static_asset)?,
        resolve_identity_asset(&source, shared_source.as_deref(), &identity.mono_asset)?,
    ];
    if let Some(icon) = &identity.favicon_asset {
        require_file(&source.join("assets").join(icon))
            .context("missing source-owned identity favicon")?;
    }
    if let Some(stylesheet) = &identity.stylesheet {
        require_file(&source.join("assets").join(stylesheet))
            .context("missing source-owned identity stylesheet")?;
    }
    let output_name = arguments
        .output
        .file_name()
        .context("output must name a new directory")?;
    let parent = arguments
        .output
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let parent = fs::canonicalize(parent).context("output parent directory must exist")?;
    let output = parent.join(output_name);
    let artifact_root = arguments
        .artifact_root
        .as_ref()
        .map(fs::canonicalize)
        .transpose()
        .context("cannot resolve artifact source root")?;
    let atlas_root = arguments
        .atlas_root
        .as_ref()
        .map(fs::canonicalize)
        .transpose()
        .context("cannot resolve the example projects directory")?;
    ensure!(
        atlas_root
            .as_ref()
            .is_none_or(|root| !output.starts_with(root)),
        "output must be outside the example projects directory"
    );
    ensure!(
        !output.starts_with(&source)
            && shared_source
                .as_ref()
                .is_none_or(|shared| !output.starts_with(shared))
            && artifact_root
                .as_ref()
                .is_none_or(|root| !output.starts_with(root)),
        "output must be outside the documentation and artifact source trees"
    );
    match fs::symlink_metadata(&output) {
        Ok(_) => bail!(
            "output already exists; choose a new destination: {}",
            output.display()
        ),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error).context("cannot inspect output destination"),
    }
    match (arguments.offline, arguments.profile.as_deref()) {
        (true, Some(profile)) if profile != "offline" => {
            bail!("--offline cannot be combined with --profile {profile:?}")
        }
        (false, Some("offline")) => {
            bail!("the offline profile is selected with --offline")
        }
        _ => {}
    }
    let glossary_bytes = if arguments.suite_shell {
        include_bytes!(concat!(env!("OUT_DIR"), "/glossary.json")).to_vec()
    } else {
        let glossary = arguments
            .glossary
            .unwrap_or_else(|| source.join("../glossary.json"));
        read_bounded(&glossary)?
    };
    let artifact_bundle = load_artifacts(arguments.artifact_root.as_deref(), &source)?;
    let animated_svg = String::from_utf8(read_bounded(&identity_assets[0])?)
        .context("documentation animated logo must be valid UTF-8")?;
    let parser = match &artifact_bundle {
        Some(bundle) => parser_from_glossary_and_artifacts_bytes(
            &glossary_bytes,
            &bundle.catalog_bytes,
            bundle.resources.clone(),
        )?,
        None => parser_from_glossary_bytes(&glossary_bytes)?,
    }
    .with_identity(identity.clone())
    .with_animated_svg(animated_svg);
    // The browser data of the glossary's terms, beside ReGen's term component.
    let terms_data = parser
        .glossary()
        .map(|glossary| glossary.terms().data_script())
        .transpose()?;
    let showcase_bytes = arguments
        .showcase
        .as_deref()
        .map(read_bounded)
        .transpose()?;
    let parser = if arguments.offline {
        parser.for_offline()
    } else {
        parser
    };
    let temporary =
        tempfile::tempdir_in(&parent).context("cannot create isolated ReGen workspace")?;
    let build_root = temporary.path().join("site");
    fs::create_dir(&build_root)?;
    let mut budget = CopyBudget::default();
    copy_file(
        &source.join("regen.toml"),
        &build_root.join("regen.toml"),
        &mut budget,
    )?;
    copy_tree(
        &source.join("content"),
        &build_root.join("content"),
        &mut budget,
    )?;
    let assets = build_root.join("assets");
    let templates = build_root.join("templates");
    copy_optional_tree(&source.join("assets"), &assets, &mut budget)?;
    copy_optional_tree(
        &source.join("public"),
        &build_root.join("public"),
        &mut budget,
    )?;
    if mounted {
        ensure_directory_for_copy(&assets, &mut budget)?;
    }
    if let Some(shared) = &shared_source {
        copy_tree(&shared.join("templates"), &templates, &mut budget)?;
        for &(name, _) in SUITE_ASSETS {
            copy_file(
                &shared.join("assets").join(name),
                &assets.join(name),
                &mut budget,
            )?;
        }
        for path in &identity_assets {
            if path.starts_with(shared) {
                let name = path.file_name().context("missing identity asset name")?;
                copy_file(path, &assets.join(name), &mut budget)?;
            }
        }
    } else if arguments.suite_shell {
        let supplied = source.join("templates");
        if entry_exists(&supplied)? {
            require_directory(&supplied)?;
        }
        ensure_directory_for_copy(&templates, &mut budget)?;
        for &(name, bytes) in SUITE_TEMPLATES {
            let path = supplied.join(name);
            if entry_exists(&path)? {
                ensure!(
                    read_bounded(&path)? == bytes,
                    "source template {name} differs from the built-in suite shell"
                );
            }
            copy_bytes(bytes, &templates.join(name), &mut budget)?;
        }
        for &(name, bytes) in SUITE_ASSETS {
            // Workflow's own source already contains the shell it ships.
            let path = assets.join(name);
            if entry_exists(&path)? {
                ensure!(
                    read_bounded(&path)? == bytes,
                    "source asset {name} differs from the built-in suite shell"
                );
            } else {
                copy_bytes(bytes, &path, &mut budget)?;
            }
        }
    } else {
        copy_tree(&source.join("templates"), &templates, &mut budget)?;
    }
    // Machine text loads the Terminess subset from one content-addressed directory: local
    // unless an absolute https base is named.
    let font_css = match arguments.font_base_url.as_deref() {
        None => regen_render::fonts::font_face_css(regen_render::fonts::LOCAL_BASE),
        Some(base) if base.starts_with("https://") && base.ends_with('/') => {
            regen_render::fonts::font_face_css(base)
        }
        Some(_) => None,
    }
    .context("--font-base-url must be an absolute https URL of a directory, ending in /")?;
    copy_bytes(
        font_css.as_bytes(),
        &build_root.join("assets/regen-fonts.css"),
        &mut budget,
    )?;
    for (name, bytes) in shell_files() {
        copy_bytes(bytes, &build_root.join("assets").join(name), &mut budget)?;
    }
    if let Some(script) = &terms_data {
        copy_bytes(
            script.as_bytes(),
            &build_root.join("assets/regen-terms-data.js"),
            &mut budget,
        )?;
    }
    if let Some(bundle) = &artifact_bundle {
        copy_artifacts_to_public(bundle, &build_root, &mut budget)?;
    }
    let profile = if arguments.offline {
        Some("offline")
    } else {
        arguments.profile.as_deref()
    };
    let static_root = temporary.path().join("static");
    fs::create_dir(&static_root)?;
    let asset_target = if arguments.offline {
        static_root.clone()
    } else {
        let assets = static_root
            .join(identity.route_prefix.trim_matches('/'))
            .join("assets");
        fs::create_dir_all(&assets)?;
        assets
    };
    copy_shell_assets(&build_root, &asset_target, &identity, &mut budget)?;
    let public_target = if arguments.offline {
        static_root.clone()
    } else {
        let mount = static_root.join(identity.route_prefix.trim_matches('/'));
        fs::create_dir_all(&mount)?;
        mount
    };
    copy_public_contents(&build_root.join("public"), &public_target, &mut budget)?;
    // Cache original fonts separately; review HTML retains its self-contained
    // embedding. Both projections bind the same supplied licensed masters.
    // Captured CritX.AI 2026 files stay byte-exact; the curated component
    // recipes, the generated pictogram masks and the release identities follow
    // so their contexts cascade last.
    const DOC_THEME: &str = concat!(
        include_str!("../assets/documentation-ui/type-set.css"),
        include_str!("../assets/documentation-ui/brand-tokens.css"),
        include_str!("../assets/documentation-ui/mineral-weave.css"),
        include_str!("../assets/documentation-ui/rules.css"),
        include_str!("../assets/documentation-ui/components.css"),
        include_str!("../assets/documentation-ui/carbon/carbon-masks.css"),
        include_str!("../assets/documentation-ui/release-identities.css")
    );
    copy_bytes(
        DOC_THEME.as_bytes(),
        &asset_target.join("doc-brand.css"),
        &mut budget,
    )?;
    ensure_directory_for_copy(&asset_target.join("fonts"), &mut budget)?;
    for (name, bytes) in [
        (
            "space-grotesk-variable.woff2",
            include_bytes!("../assets/documentation-ui/fonts/space-grotesk-variable.woff2")
                .as_slice(),
        ),
        (
            "exo-2-variable.woff2",
            include_bytes!("../assets/documentation-ui/fonts/exo-2-variable.woff2").as_slice(),
        ),
        (
            "exo-2-italic-variable.woff2",
            include_bytes!("../assets/documentation-ui/fonts/exo-2-italic-variable.woff2")
                .as_slice(),
        ),
    ] {
        copy_bytes(bytes, &asset_target.join("fonts").join(name), &mut budget)?;
    }
    if arguments.font_base_url.is_none() {
        let directory = asset_target.join(regen_render::fonts::directory(
            regen_render::fonts::LOCAL_BASE,
        ));
        ensure_directory_for_copy(&directory, &mut budget)?;
        for (name, bytes) in regen_render::fonts::files() {
            copy_bytes(bytes, &directory.join(name), &mut budget)?;
        }
    }
    ensure_directory_for_copy(&asset_target.join("licenses"), &mut budget)?;
    for (name, bytes) in [
        ("LICENSE.txt", include_str!("../LICENSE")),
        (
            "NOTICE.txt",
            include_str!("../assets/documentation-ui/NOTICE.txt"),
        ),
        (
            "documentation-manifest.json",
            include_str!("../assets/documentation-ui/manifest.json"),
        ),
        (
            "carbon-LICENSE.txt",
            include_str!("../assets/documentation-ui/carbon/LICENSE.txt"),
        ),
        (
            "carbon-NOTICE.txt",
            include_str!("../assets/documentation-ui/carbon/NOTICE.txt"),
        ),
        (
            "carbon-provenance.json",
            include_str!("../assets/documentation-ui/carbon/provenance.json"),
        ),
        ("identity-manifest.json", critx_regen::review_ui::MANIFEST),
        (
            "space-grotesk-OFL.txt",
            include_str!("../assets/review-ui/licenses/space-grotesk-OFL.txt"),
        ),
        (
            "exo-2-OFL.txt",
            include_str!("../assets/review-ui/licenses/exo-2-OFL.txt"),
        ),
    ] {
        copy_bytes(
            bytes.as_bytes(),
            &asset_target.join("licenses").join(name),
            &mut budget,
        )?;
    }
    let mut source_files = Vec::new();
    collect_files(
        &build_root,
        &build_root,
        &mut source_files,
        &mut CopyBudget::default(),
    )?;
    source_files.push(SourceFile {
        path: "inputs/glossary.json".into(),
        bytes: glossary_bytes,
    });
    source_files.push(SourceFile {
        path: "inputs/identity.toml".into(),
        bytes: if source.join("identity.toml").exists() {
            read_bounded(&source.join("identity.toml"))?
        } else {
            toml::to_string(&identity)?.into_bytes()
        },
    });
    if let Some(path) = arguments.case_book {
        let bytes = read_limited(&path, 1024 * 1024)
            .context("provide a regular --case-book file of at most 1 MiB")?;
        source_files.push(SourceFile {
            path: site::CASE_BOOK_INPUT.into(),
            bytes,
        });
    }
    let parser = if let Some(bytes) = showcase_bytes {
        let parser = parser.with_showcase(bytes.clone());
        source_files.push(SourceFile {
            path: "inputs/showcase.json".into(),
            bytes,
        });
        parser
    } else {
        parser
    };
    let parser = if identity.route_prefix == "/cert"
        && atlas_root.is_none()
        && !parser.has_projects()
        && source_files.iter().any(|file| {
            site::page_source(&file.path).is_some()
                && (file
                    .bytes
                    .windows(b":::native-projects".len())
                    .any(|text| text == b":::native-projects")
                    || file
                        .bytes
                        .windows(b"flagship".len())
                        .any(|text| text == b"flagship"))
        }) {
        copy_bytes(
            include_bytes!(concat!(
                env!("OUT_DIR"),
                "/examples/projects/corpus/LICENSE"
            )),
            &asset_target.join("licenses/project-illustrations.txt"),
            &mut budget,
        )?;
        parser.with_projects(projects::assessments(&source_files))
    } else {
        parser
    };
    if let Some(bundle) = &artifact_bundle {
        source_files.push(SourceFile {
            path: "inputs/artifact-catalog.json".into(),
            bytes: bundle.catalog_bytes.clone(),
        });
    }
    let mut static_files = Vec::new();
    collect_files(
        &static_root,
        &static_root,
        &mut static_files,
        &mut CopyBudget::default(),
    )?;
    let mut asset_files = Vec::new();
    collect_files(
        &build_root.join("assets"),
        &build_root.join("assets"),
        &mut asset_files,
        &mut CopyBudget::default(),
    )?;
    // copy_shell_assets already installed the three marks under identity/.
    let marks = [
        identity.animated_asset.as_str(),
        identity.static_asset.as_str(),
        identity.mono_asset.as_str(),
    ];
    for mut file in asset_files {
        if marks.contains(&file.path.as_str()) {
            continue;
        }
        if !arguments.offline {
            file.path = format!(
                "{}/assets/{}",
                identity.route_prefix.trim_matches('/'),
                file.path
            );
        }
        if !static_files.iter().any(|present| present.path == file.path) {
            static_files.push(file);
        }
    }
    let parser = if let Some(root) = atlas_root {
        let formats = arguments
            .example_formats
            .as_deref()
            .context("supply --example-formats alongside the example corpus")?;
        let static_prefix = if arguments.offline {
            String::new()
        } else {
            format!("{}/", identity.route_prefix.trim_matches('/'))
        };
        projects::attach(
            &root,
            formats,
            arguments.example_formats_home.as_deref(),
            (&identity.route_prefix, &static_prefix),
            parser,
            &mut static_files,
            cancel,
        )?
    } else {
        parser
    };
    #[cfg(feature = "dev")]
    let parser = if arguments.dev {
        parser.with_source_inspection()
    } else {
        parser
    };
    let rendered = site::render_cancellable(
        &parser,
        &read_bounded(&build_root.join("regen.toml"))?,
        source_files,
        static_files,
        profile,
        arguments.offline,
        cancel,
    )
    .context("cannot generate workflow-family documentation")?;
    projects::check_cancel(cancel)?;
    install_new(&output, &rendered.products)?;
    Ok(rendered)
}

struct LoadedArtifacts {
    catalog_bytes: Vec<u8>,
    specs: Vec<ArtifactSourceSpec>,
    resources: Vec<PreloadedArtifact>,
}

fn load_artifacts(root_argument: Option<&Path>, source: &Path) -> Result<Option<LoadedArtifacts>> {
    let catalog_path = source.join("artifact-catalog.json");
    match fs::symlink_metadata(&catalog_path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            ensure!(
                root_argument.is_none(),
                "artifact-catalog.json is required in the documentation source"
            );
            return Ok(None);
        }
        Err(error) => {
            return Err(error)
                .with_context(|| format!("cannot inspect {}", catalog_path.display()));
        }
        Ok(_) => {}
    }
    let root =
        root_argument.context("SOURCE/artifact-catalog.json requires --artifact-root ROOT")?;
    require_directory(root)?;
    let root = fs::canonicalize(root).context("cannot resolve artifact root")?;
    let catalog_bytes = read_bounded(&catalog_path)?;
    let specs = artifact_source_specs(&catalog_bytes)?;
    let mut resources = Vec::with_capacity(specs.len());
    for spec in &specs {
        let path = resolve_artifact_source(&root, &spec.source)?;
        let bytes = read_bounded(&path)
            .with_context(|| format!("cannot load artifact {} from {}", spec.id, path.display()))?;
        resources.push(PreloadedArtifact::new(&spec.id, bytes));
    }
    Ok(Some(LoadedArtifacts {
        catalog_bytes,
        specs,
        resources,
    }))
}

fn resolve_artifact_source(root: &Path, source: &str) -> Result<PathBuf> {
    let mut path = root.to_owned();
    let components: Vec<_> = Path::new(source).components().collect();
    ensure!(!components.is_empty(), "artifact source path is empty");
    for (index, component) in components.iter().enumerate() {
        let std::path::Component::Normal(name) = component else {
            bail!("artifact source path is not a safe relative path: {source:?}");
        };
        path.push(name);
        let metadata = fs::symlink_metadata(&path)
            .with_context(|| format!("cannot inspect artifact source {}", path.display()))?;
        ensure!(
            !metadata.file_type().is_symlink(),
            "artifact source symlinks are not supported: {}",
            path.display()
        );
        if index + 1 == components.len() {
            ensure!(
                metadata.is_file(),
                "artifact source is not a regular file: {}",
                path.display()
            );
        } else {
            ensure!(
                metadata.is_dir(),
                "artifact source parent is not a regular directory: {}",
                path.display()
            );
        }
    }
    Ok(path)
}

fn copy_artifacts_to_public(
    bundle: &LoadedArtifacts,
    build_root: &Path,
    budget: &mut CopyBudget,
) -> Result<()> {
    let public = build_root.join("public");
    ensure_directory_for_copy(&public, budget)?;
    let artifacts = public.join("artifacts");
    ensure_directory_for_copy(&artifacts, budget)?;
    ensure!(
        bundle.specs.len() == bundle.resources.len(),
        "artifact source/resource inventory mismatch"
    );
    for (spec, resource) in bundle.specs.iter().zip(&bundle.resources) {
        let destination = artifacts.join(format!("{}.{}", spec.id, download_suffix(&spec.source)?));
        copy_bytes(&resource.bytes, &destination, budget)?;
    }
    Ok(())
}

fn download_suffix(source: &str) -> Result<&'static str> {
    match source
        .rsplit_once('.')
        .map(|(_, extension)| extension.to_ascii_lowercase())
    {
        Some(extension) if extension == "json" => Ok("json"),
        Some(extension) if extension == "yaml" || extension == "yml" => Ok("yaml"),
        Some(extension) if extension == "txt" => Ok("txt"),
        Some(extension) if extension == "xml" => Ok("xml"),
        _ => bail!("artifact source uses an unsupported extension"),
    }
}

fn copy_bytes(bytes: &[u8], destination: &Path, budget: &mut CopyBudget) -> Result<()> {
    ensure!(
        budget.files < MAX_FILES
            && bytes.len() as u64 <= MAX_FILE_BYTES
            && bytes.len() as u64 <= MAX_TREE_BYTES.saturating_sub(budget.bytes),
        "documentation tree exceeds 512 files or 64 MiB"
    );
    let mut output = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(destination)
        .with_context(|| format!("cannot create {}", destination.display()))?;
    std::io::Write::write_all(&mut output, bytes)?;
    budget.files += 1;
    budget.bytes += bytes.len() as u64;
    Ok(())
}

fn resolve_identity_asset(
    source: &Path,
    shared_source: Option<&Path>,
    name: &str,
) -> Result<PathBuf> {
    let source_asset = source.join("assets").join(name);
    match fs::symlink_metadata(&source_asset) {
        Ok(_) => {
            require_file(&source_asset)?;
            Ok(source_asset)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let shared =
                shared_source.context("missing source-owned documentation identity asset")?;
            let shared_asset = shared.join("assets").join(name);
            require_file(&shared_asset)
                .with_context(|| format!("missing shared documentation identity asset {name}"))?;
            Ok(shared_asset)
        }
        Err(error) => Err(error).with_context(|| {
            format!(
                "cannot inspect documentation identity asset {}",
                source_asset.display()
            )
        }),
    }
}

fn copy_optional_tree(source: &Path, destination: &Path, budget: &mut CopyBudget) -> Result<()> {
    match fs::symlink_metadata(source) {
        Ok(_) => copy_tree(source, destination, budget),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error).with_context(|| format!("cannot inspect {}", source.display())),
    }
}

fn copy_shell_assets(
    build_root: &Path,
    public: &Path,
    identity_config: &DocumentationIdentity,
    budget: &mut CopyBudget,
) -> Result<()> {
    ensure_directory_for_copy(public, budget)?;
    let identity = public.join("identity");
    ensure_directory_for_copy(&identity, budget)?;

    copy_file(
        &build_root.join("assets/workflow.css"),
        &public.join("workflow.css"),
        budget,
    )?;
    copy_file(
        &build_root.join("assets/workflow.js"),
        &public.join("workflow.js"),
        budget,
    )?;
    copy_file(
        &build_root.join("assets/structured-docs.css"),
        &public.join("structured-docs.css"),
        budget,
    )?;
    for name in [
        "reading-theme.js",
        "regen-search.js",
        "regen-fonts.css",
        "regen-syntax.css",
        "regen-viewport.css",
        "regen-viewport.js",
        "regen-showcase.css",
        "regen-showcase.js",
        "regen-explorer.css",
        "regen-explorer.js",
        "regen-diagram.css",
        "regen-diagram.js",
        "regen-exploration.css",
        "regen-exploration.js",
        "critx-materials.js",
    ] {
        copy_file(
            &build_root.join("assets").join(name),
            &public.join(name),
            budget,
        )?;
    }
    for name in ["projects.css", "projects.js", "stories.css", "stories.js"] {
        copy_file(
            &build_root.join("assets").join(name),
            &public.join(name),
            budget,
        )?;
    }
    if let Some(stylesheet) = &identity_config.stylesheet {
        copy_file(
            &build_root.join("assets").join(stylesheet),
            &public.join(stylesheet),
            budget,
        )?;
    }
    for (name, bytes) in [
        ("r1.svg", critx_regen::review_ui::CORPORATE.as_bytes()),
        (
            "r1-paper.svg",
            include_bytes!("../assets/documentation-ui/r1-paper.svg").as_slice(),
        ),
        (
            "r1-tile.svg",
            include_bytes!("../assets/documentation-ui/r1-tile.svg").as_slice(),
        ),
    ] {
        copy_bytes(bytes, &identity.join(name), budget)?;
    }
    for name in [
        identity_config.animated_asset.as_str(),
        identity_config.static_asset.as_str(),
        identity_config.mono_asset.as_str(),
    ] {
        copy_file(
            &build_root.join("assets").join(name),
            &identity.join(name),
            budget,
        )?;
    }
    Ok(())
}

fn ensure_directory_for_copy(path: &Path, budget: &mut CopyBudget) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => {
            ensure!(
                metadata.is_dir() && !metadata.file_type().is_symlink(),
                "expected a regular directory: {}",
                path.display()
            );
            Ok(())
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            ensure!(
                budget.directories < 512,
                "documentation tree exceeds 512 directories"
            );
            fs::create_dir(path)
                .context("cannot create temporary documentation directory; check output storage")?;
            budget.directories += 1;
            Ok(())
        }
        Err(error) => Err(error).with_context(|| format!("cannot inspect {}", path.display())),
    }
}

// A dangling symlink is a supplied entry, not permission to fall back to embedded bytes.
fn entry_exists(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error).with_context(|| format!("cannot inspect {}", path.display())),
    }
}

fn require_directory(path: &Path) -> Result<()> {
    let metadata =
        fs::symlink_metadata(path).with_context(|| format!("cannot inspect {}", path.display()))?;
    ensure!(
        metadata.is_dir() && !metadata.file_type().is_symlink(),
        "expected a regular directory: {}",
        path.display()
    );
    Ok(())
}

fn require_file(path: &Path) -> Result<u64> {
    let metadata =
        fs::symlink_metadata(path).with_context(|| format!("cannot inspect {}", path.display()))?;
    ensure!(
        metadata.is_file() && !metadata.file_type().is_symlink(),
        "expected a regular file: {}",
        path.display()
    );
    ensure!(
        metadata.len() <= MAX_FILE_BYTES,
        "input exceeds 8 MiB: {}",
        path.display()
    );
    Ok(metadata.len())
}

fn read_bounded(path: &Path) -> Result<Vec<u8>> {
    read_limited(path, MAX_FILE_BYTES)
}

fn read_limited(path: &Path, limit: u64) -> Result<Vec<u8>> {
    let bytes = require_file(path)?;
    ensure!(
        bytes <= limit,
        "input exceeds {limit} bytes: {}",
        path.display()
    );
    let mut content = Vec::with_capacity(usize::try_from(bytes)?);
    File::open(path)?
        .take(limit + 1)
        .read_to_end(&mut content)?;
    ensure!(
        content.len() as u64 <= limit,
        "input exceeds {limit} bytes: {}",
        path.display()
    );
    Ok(content)
}

#[derive(Default)]
struct CopyBudget {
    files: usize,
    directories: usize,
    bytes: u64,
}

fn copy_file(source: &Path, destination: &Path, budget: &mut CopyBudget) -> Result<()> {
    let bytes = require_file(source)?;
    ensure!(
        budget.files < MAX_FILES && bytes <= MAX_TREE_BYTES - budget.bytes,
        "documentation tree exceeds 512 files or 64 MiB"
    );
    let mut input = File::open(source)?.take(MAX_FILE_BYTES + 1);
    let mut output = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(destination)
        .with_context(|| format!("cannot create {}", destination.display()))?;
    let copied = io::copy(&mut input, &mut output)?;
    ensure!(
        copied <= MAX_FILE_BYTES && copied <= MAX_TREE_BYTES - budget.bytes,
        "documentation tree changed or exceeded its byte bound"
    );
    budget.files += 1;
    budget.bytes += copied;
    Ok(())
}

fn copy_tree(source: &Path, destination: &Path, budget: &mut CopyBudget) -> Result<()> {
    require_directory(source)?;
    ensure!(
        budget.directories < 512,
        "documentation tree exceeds 512 directories"
    );
    budget.directories += 1;
    fs::create_dir(destination)
        .with_context(|| format!("cannot create new directory {}", destination.display()))?;
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let source_path = entry.path();
        let destination_path = destination.join(entry.file_name());
        let metadata = fs::symlink_metadata(&source_path)?;
        ensure!(
            !metadata.file_type().is_symlink(),
            "symlinks are not supported: {}",
            source_path.display()
        );
        if metadata.is_dir() {
            copy_tree(&source_path, &destination_path, budget)?;
        } else if metadata.is_file() {
            copy_file(&source_path, &destination_path, budget)?;
        } else {
            bail!("unsupported source entry: {}", source_path.display());
        }
    }
    Ok(())
}

fn collect_files(
    root: &Path,
    directory: &Path,
    files: &mut Vec<SourceFile>,
    budget: &mut CopyBudget,
) -> Result<()> {
    require_directory(directory)?;
    ensure!(
        budget.directories < MAX_FILES,
        "reduce the documentation tree to at most {MAX_FILES} directories"
    );
    budget.directories += 1;
    let mut entries = fs::read_dir(directory)?.collect::<std::io::Result<Vec<_>>>()?;
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let path = entry.path();
        let metadata = fs::symlink_metadata(&path)?;
        ensure!(
            !metadata.file_type().is_symlink(),
            "source symlink is not supported"
        );
        if metadata.is_dir() {
            collect_files(root, &path, files, budget)?;
        } else {
            let bytes = read_bounded(&path)?;
            ensure!(
                budget.files < MAX_FILES
                    && bytes.len() as u64 <= MAX_TREE_BYTES.saturating_sub(budget.bytes),
                "reduce the documentation resources to at most {MAX_FILES} files and {MAX_TREE_BYTES} bytes"
            );
            budget.files += 1;
            budget.bytes += bytes.len() as u64;
            let relative = path
                .strip_prefix(root)?
                .to_str()
                .context("non-UTF-8 source filename")?
                .replace(std::path::MAIN_SEPARATOR, "/");
            files.push(SourceFile {
                path: relative,
                bytes,
            });
        }
    }
    Ok(())
}

fn copy_public_contents(source: &Path, output: &Path, budget: &mut CopyBudget) -> Result<()> {
    match fs::symlink_metadata(source) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
        Ok(_) => require_directory(source)?,
    }
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let path = entry.path();
        let destination = output.join(entry.file_name());
        if fs::symlink_metadata(&path)?.is_dir() {
            copy_tree(&path, &destination, budget)?;
        } else {
            copy_file(&path, &destination, budget)?;
        }
    }
    Ok(())
}

/// Claim a fresh destination only after complete pure evaluation. Never merge
/// with prior output. An I/O failure removes only this call's fresh directory.
fn install_new(output: &Path, products: &[regen_render::site::Product]) -> Result<()> {
    let mut total = 0u64;
    let mut paths = std::collections::BTreeSet::new();
    for product in products {
        ensure!(
            regen_core::portable_path(&product.destination)
                && paths.insert(product.destination.to_ascii_lowercase()),
            "invalid or case-folded duplicate final output inventory"
        );
        product.artifact.verify(&product.bytes)?;
        total = total
            .checked_add(product.bytes.len() as u64)
            .context("output size overflow")?;
        ensure!(
            total <= MAX_OUTPUT_BYTES && products.len() <= MAX_PRODUCTS,
            "reduce the output to at most {MAX_PRODUCTS} files and {MAX_OUTPUT_BYTES} bytes"
        );
    }
    for path in &paths {
        for (end, _) in path.match_indices('/') {
            ensure!(
                !paths.contains(&path[..end]),
                "final output file/directory collision"
            );
        }
    }
    fs::create_dir(output).context("cannot claim fresh documentation destination")?;
    let result = (|| -> Result<()> {
        for product in products {
            let destination = output.join(&product.destination);
            fs::create_dir_all(destination.parent().context("output has no parent")?)?;
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&destination)?;
            std::io::Write::write_all(&mut file, &product.bytes)?;
        }
        Ok(())
    })();
    if let Err(error) = result {
        fs::remove_dir_all(output).map_err(|cleanup| {
            regen_core::Error::invalid(
                "service_uncertain",
                format!(
                    "failed to remove incomplete fresh output; no generation accepted: {cleanup}"
                ),
            )
        })?;
        return Err(error).context("documentation installation failed; fresh output removed");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ambiguity_is_summarized_without_repeating_source_text() -> Result<()> {
        let mut err = Vec::new();
        report_terms(&serde_json::json!({"diagnostics":[]}), &mut err)?;
        assert_eq!(err, b"");
        let rows = vec![serde_json::json!({"text":"private\n\u{1b}[2J"}); 100];
        report_terms(&serde_json::json!({"diagnostics":rows}), &mut err)?;
        let warning = String::from_utf8(err)?;
        assert_eq!(warning.lines().count(), 1);
        assert!(warning.contains("warning:") && warning.contains("100 ambiguous"));
        assert!(warning.contains("regen-manifest.json") && !warning.contains("private"));
        Ok(())
    }

    #[test]
    fn installation_refuses_prior_output_and_invalid_inventory_without_partial_files() -> Result<()>
    {
        let temp = tempfile::tempdir()?;
        let prior = temp.path().join("prior");
        fs::create_dir(&prior)?;
        fs::write(prior.join("sentinel"), b"original")?;
        assert!(install_new(&prior, &[]).is_err());
        assert_eq!(fs::read(prior.join("sentinel"))?, b"original");
        let fresh = temp.path().join("fresh");
        let artifact = regen_core::ArtifactStorage::capture(
            "test-output",
            "test",
            "text/plain",
            regen_core::BindingStorage::new(
                "asset-inventory-and-opaque-copy",
                "1.0.0",
                regen_core::sha256(regen_core::PROFILES_BYTES),
            )?,
            b"exact",
        )?;
        let invalid = regen_render::site::Product {
            destination: "../escape".into(),
            artifact,
            bytes: b"exact".to_vec(),
        };
        assert!(install_new(&fresh, &[invalid]).is_err());
        assert!(!fresh.exists());
        Ok(())
    }
}
