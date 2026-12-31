//! Command syntax for the lifecycle facade.
mod delegate;
mod infra_cli;
mod repo_graph_cli;
mod stack;

use clap::{Parser, Subcommand};
use critx_workflow::{
    RepositoryRoot,
    lifecycle::{Operation, Work, execute},
    terminal::{self, diagnostic, record_status},
};
use std::{path::PathBuf, process::ExitCode};
#[derive(Debug, Parser)]
#[command(version, long_version = concat!(env!("CARGO_PKG_VERSION"), " (protocol/release: Hephaestus 0.1.0)"), about = "Prepare work and review original bytes")]
struct Cli {
    /// Workspace directory containing the selected files and work records.
    #[arg(long, global = true, default_value = ".")]
    root: PathBuf,
    /// External Workflow state directory for a read-only subject (or `CRITX_OVERLAY_DIR`).
    #[arg(long, global = true, value_name = "DIR")]
    overlay: Option<PathBuf>,
    #[command(subcommand)]
    command: Cmd,
}
#[derive(Debug, Subcommand)]
enum Cmd {
    /// Initialize, migrate or attach a project and stage recipes, measurements or paired traces.
    #[command(subcommand)]
    Project(critx_workflow::project::Request),
    /// Check assurance-driven design gates and seal or verify a handoff.
    #[command(subcommand)]
    Add(critx_workflow::add_loop::Request),
    /// Dispatch a brief using an operator-selected role table, outside lifecycle admission.
    Delegate(delegate::Delegate),
    /// Submit and follow durable engineering work on this workstation.
    #[cfg(all(feature = "durable-release", unix))]
    Mission(critx_workflow::native::mission::Options),
    /// Provision and verify runner and verification infrastructure via `ReGen` transformations.
    Infra(infra_cli::InfraCli),
    /// Build, query, annotate, and render `SHA-256`-bound repository code and assurance graphs.
    RepoGraph(repo_graph_cli::RepoGraphCli),
    /// Select, execute or inspect an offline verification campaign.
    Verify(critx_workflow::verify::Options),
    #[cfg(all(feature = "native", target_os = "linux", target_arch = "x86_64"))]
    /// Operate an enrolled native provider.
    Native {
        /// Native provider command and arguments.
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<std::ffi::OsString>,
    },
    #[cfg(all(
        feature = "native-database",
        target_os = "linux",
        target_arch = "x86_64"
    ))]
    /// Inspect or operate an enrolled database.
    Database {
        /// Database command and arguments.
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<std::ffi::OsString>,
    },
    #[cfg(feature = "host")]
    /// Install host integrations or manage local services and processes.
    Host {
        /// Host command and arguments; see host --help.
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<std::ffi::OsString>,
    },
    #[cfg(feature = "artifact-signing")]
    /// Sign a bundle of already-produced artifacts.
    ArtifactSign(critx_workflow::signing::cli::SignArgs),
    #[cfg(feature = "artifact-signing")]
    /// Authenticate a signed artifact bundle.
    ArtifactVerify(critx_workflow::signing::cli::VerifyArgs),
    #[cfg(feature = "lcm")]
    /// Inspect supplied messages or use an admitted local archive.
    Context {
        /// Context command and arguments; see context --help.
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<std::ffi::OsString>,
    },
    #[cfg(all(feature = "memory", any(target_os = "linux", target_os = "macos")))]
    /// Manage locally attached curated memory.
    Memory {
        /// Memory command and arguments; see memory --help.
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<std::ffi::OsString>,
    },
    #[cfg(feature = "mcp")]
    /// Serve workspace operations over stdio MCP.
    Mcp {
        /// Offer only review queries and leave the checkout and any attached overlay unchanged.
        #[arg(long)]
        read_only: bool,
    },
    #[cfg(feature = "archive")]
    /// Write a portable archive of the selected inputs.
    Archive {
        /// Workspace-relative input manifest.
        input: PathBuf,
        /// New absolute archive path.
        output: PathBuf,
        /// Workspace-relative archive policy (compression, mode and exclusions).
        #[arg(long)]
        policy: Option<PathBuf>,
    },
    #[cfg(feature = "archive")]
    /// Check the archive entries against their manifest.
    ArchiveVerify {
        /// Archive to verify.
        input: PathBuf,
    },
    #[cfg(feature = "archive")]
    /// Verify an archive and restore its contents.
    ArchiveRestore {
        /// Archive to restore.
        input: PathBuf,
        /// New destination directory.
        output: PathBuf,
    },
    /// Check an assurance record and its bound inputs.
    AssuranceCheck {
        /// Workspace-relative assurance input.
        input: PathBuf,
    },
    /// Examine an assurance dossier.
    DossierReview {
        /// Workspace-relative dossier.
        input: PathBuf,
    },
    /// Evaluate the selected assurance input.
    Evaluate {
        /// Workspace-relative input to evaluate.
        input: PathBuf,
    },
    /// Scan repository files or project separate public and restricted records.
    Privacy {
        /// Workspace-relative privacy policy selecting the input files.
        #[arg(required_unless_present = "scan", conflicts_with = "scan")]
        input: Option<PathBuf>,
        /// Destination for the public projection.
        #[arg(long, required_unless_present = "scan", conflicts_with = "scan")]
        output: Option<PathBuf>,
        /// Destination for the restricted projection.
        #[arg(long, required_unless_present = "scan", conflicts_with = "scan")]
        restricted: Option<PathBuf>,
        /// Read repository files without writing copies. Exit 1 for findings, 2 on refusal.
        #[arg(long)]
        scan: bool,
        /// Skip a relative path, directory or pattern with a leading or trailing *.
        #[arg(long = "exclude", requires = "scan")]
        exclude: Vec<String>,
        /// Ignore a match if this regex matches the value or path:value.
        #[arg(long = "allow", requires = "scan")]
        allow: Vec<String>,
    },
    /// Validate a native record of the named kind.
    NativeValidate {
        /// Workspace-relative input record.
        input: String,
        /// Native record kind.
        #[arg(long)]
        kind: String,
    },
    /// Develop and challenge a GSN case, trace changes and prepare a CERT inventory.
    #[command(
        after_help = "Inspect a draft with assurance-case-inspect CASE. Plan work with assurance-case-plan CASE."
    )]
    Gsn {
        #[command(subcommand)]
        request: critx_workflow::assurance_case::gsn::Request,
        /// Create a new case or inventory file under --root. Not used for impact.
        #[arg(long, global = true, value_name = "FILE")]
        output: Option<String>,
    },
    /// Inspect a local draft's structure, evidence bindings and projection feasibility.
    ///
    /// A valid draft exits 0 even when incomplete. Read `complete` and the open
    /// challenges and gaps. Invalid input or changed evidence exits 2.
    AssuranceCaseInspect {
        /// Workspace-relative case. Evidence paths start at the case directory.
        #[arg(value_name = "CASE")]
        input: PathBuf,
    },
    /// Derive the work proposed by an assurance case.
    AssuranceCasePlan {
        /// Workspace-relative assurance case.
        input: PathBuf,
    },
    /// Fold results into the assurance case view.
    AssuranceCaseFold {
        /// Workspace-relative assurance case.
        input: PathBuf,
    },
    /// Project an assurance case for examination.
    AssuranceCaseProject {
        /// Workspace-relative assurance case.
        input: PathBuf,
        /// Also create a new projection file in the workspace.
        #[arg(long, value_name = "FILE")]
        output: Option<String>,
    },
    /// Check exact case bindings, evidence and cross-case support.
    AssuranceSetCheck {
        #[arg(value_name = "SET")]
        input: PathBuf,
    },
    /// Order open claims and evidence repairs before their dependents.
    AssuranceSetPlan {
        #[arg(value_name = "SET")]
        input: PathBuf,
    },
    /// Return a successor descriptor for reviewed case revisions.
    AssuranceSetRefresh {
        #[arg(value_name = "REQUEST")]
        input: PathBuf,
    },
    /// Serve a local static page on loopback.
    Serve {
        /// Workspace-relative page to open.
        #[arg(long, default_value = "index.html")]
        entry: PathBuf,
        /// Loopback port; zero selects an available port.
        #[arg(long, default_value = "0")]
        port: u16,
    },
    /// Project a bound packet to ReGen graph data.
    PacketAdapt {
        /// Workspace-relative packet.
        input: String,
    },
    /// Write a disclosure of the selected packet.
    PacketDisclose {
        /// Workspace-relative packet.
        input: String,
        /// Destination for the disclosure.
        #[arg(long)]
        output: PathBuf,
    },
    /// Show a graph view of a bound packet.
    PacketProject {
        /// Workspace-relative packet.
        input: String,
        /// Name of the packet view to project.
        #[arg(long)]
        view: Option<String>,
    },
    /// Show implemented operations and unavailable providers.
    Capabilities,
    /// Select affected work, import a spec or freeze a plan.
    Work {
        /// Profile name or name@version; defaults to repository policy.
        profile: Option<String>,
        /// Requirement source or plan, as selected by the profile.
        source: Option<String>,
        /// Select a work ID instead of allocating one.
        #[arg(long)]
        work_id: Option<String>,
        /// Git revision for the diff; does not override classification policy.
        #[arg(long)]
        base: Option<String>,
        /// Explicit base for a named repository of a combined plan (NAME=REV).
        #[arg(long="repo-base", value_parser=repo_base)]
        bases: Vec<(String, String)>,
        /// Freeze the release-column successor of the supplied work ID.
        #[arg(long)]
        promote: bool,
        /// Dispatch or attach the admitted independent critic for the exact current release revision of --work-id; only its exact approving verdict opens a run.
        #[arg(long, requires = "work_id", conflicts_with = "promote")]
        critic: bool,
        /// Workspace-relative requirement mapping.
        #[arg(long)]
        mapping: Option<String>,
        /// Workspace-relative Sphinx-Needs import configuration.
        #[arg(long)]
        needs_config: Option<String>,
        /// Property source for the imported requirements; repeat per source.
        #[arg(long = "property")]
        properties: Vec<String>,
    },
    /// Dispatch selected checks when the runner is attached.
    Run {
        /// Work ID whose checks should run.
        work: Option<String>,
    },
    /// Stage a frozen inventory and its originals for offline CERT audit.
    Handoff(critx_workflow::lifecycle::handoff::Handoff),
    /// Browse current workspace records, or open a round directly.
    Dash {
        /// Open the named run directly.
        #[arg(long)]
        run: Option<String>,
    },
    /// Inspect or save a review of delivered bytes or of a draft file.
    Review {
        /// Work ID or workspace-relative draft file.
        #[arg(required_unless_present_any = ["package", "suite"], conflicts_with_all = ["package", "suite", "base"])]
        work: Option<String>,
        /// Review the tracked repository. With --suite, select a repository by name.
        #[arg(long, num_args=0..=1, default_missing_value="", conflicts_with_all = ["draft", "imports"])]
        package: Option<String>,
        /// List repositories under the root, one review per repository.
        #[arg(long, conflicts_with_all = ["draft", "imports"])]
        suite: bool,
        /// Baseline revision, or NAME=REV per repository with --suite.
        #[arg(long, value_name = "REV")]
        base: Vec<String>,
        /// Compare the current units with the latest saved review without writing.
        #[arg(long, conflicts_with_all = ["draft", "studio", "imports", "package", "suite", "base"])]
        inspect: bool,
        /// Save annotations from this draft without changing subject files.
        #[arg(long)]
        draft: Option<String>,
        /// Review files to import into the studio.
        #[arg(long="import",num_args=1..,conflicts_with="draft")]
        imports: Vec<String>,
        /// Open a work ID interactively rather than saving its unjudged initial review.
        #[arg(long, conflicts_with = "draft")]
        studio: bool,
    },
    /// Record the state of the examined delivery.
    Decide {
        /// Work ID whose delivery is being examined.
        work: String,
        /// Native owner answer source; not accepted from the bare CLI.
        #[arg(long)]
        owner: Option<String>,
    },
    /// Show a release round's sheet, or record your answer to it.
    ///
    /// Without --allow or --deny this shows the current sheet: every change the round would make outside this machine, grouped into batches, with a number that names exactly that list. With --allow or --deny it records your answer to the rows you select on the sheet number you name, says what the answer covers, and asks nothing more. If the sheet changed since that number, nothing is recorded and the new sheet is shown. Answering sends nothing by itself; a denial stops what has not been handed over yet.
    ///
    /// An agent must not answer for the person. That is a rule this command states, not something it can check: whoever runs it in the person's account is taken to be the person.
    Authorize {
        /// The release round, for example atlas-14.
        round: String,
        /// A group the sheet shows (a batch, `other` or `held`) or `all`, with the sheet's number and check code as it prints them: NAME@SHEET-CODE, for example source@1-ebd2bde0.
        #[arg(long)]
        batch: Option<String>,
        /// One row with the sheet's number and check code: STEP@SHEET-CODE. Repeat to select several rows. A held write is released only by naming it here or with --batch held@SHEET-CODE.
        #[arg(long = "effect")]
        effect: Vec<String>,
        /// Allow the selected rows.
        #[arg(long, conflicts_with = "deny")]
        allow: bool,
        /// Deny the selected rows.
        #[arg(long)]
        deny: bool,
        /// `listed`: also allow the fixes the sheet lists for the selected rows. Refused with a held row.
        #[arg(long)]
        corrections: Option<String>,
        /// UTC time after which this answer covers nothing, for example 2026-12-31T18:00:00Z.
        #[arg(long)]
        expires: Option<String>,
        /// Read the person's own message, exactly as they wrote or said it, from standard input. For an agent that showed the person the sheet and passes on their answer; it must not answer for them.
        #[arg(long, requires = "said_at")]
        word_stdin: bool,
        /// The UTC time the person gave that answer.
        #[arg(long, requires = "word_stdin")]
        said_at: Option<String>,
        /// The work whose fulfilled decision the answer binds; found from the round when omitted.
        #[arg(long)]
        work_id: Option<String>,
        /// Private release enrollment (or `CRITX_RELEASE_STATE_DIR`).
        #[arg(long)]
        state_dir: Option<PathBuf>,
        /// Enrolled PostgreSQL URL file (or `CRITX_RELEASE_DATABASE_URL_FILE`).
        #[arg(long)]
        database_url_file: Option<PathBuf>,
        /// Print the record instead of the text for the person.
        #[arg(long)]
        json: bool,
        /// A file offered as the owner's answer. It is never recorded; the command says what to run instead.
        #[arg(long, hide = true)]
        owner: Option<String>,
    },
    /// Synchronize the guidelines lock and workspace lints.
    Guidelines {
        #[command(subcommand)]
        command: Guidelines,
    },
}
#[derive(Debug, Subcommand)]
enum Guidelines {
    /// Apply the guidelines lock and lint settings from a source checkout.
    ///
    /// A member without a library target may use the policy's binary-only adjustments or keep the workspace lint settings.
    Update {
        /// Guidelines checkout, e.g. ../critx-guidelines, or an absolute directory.
        #[arg(long)]
        from: PathBuf,
        /// Compare without modifying the workspace.
        #[arg(long)]
        check: bool,
        /// Lock regular indexed files in the local working tree and record HEAD as provenance.
        #[arg(long)]
        working_tree: bool,
    },
}
fn repo_base(s: &str) -> Result<(String, String), String> {
    s.split_once('=')
        .filter(|(name, rev)| !name.is_empty() && !rev.is_empty())
        .map(|(n, r)| (n.into(), r.into()))
        .ok_or_else(|| "expected NAME=REV".into())
}
#[cfg(feature = "lcm")]
fn context(args: impl IntoIterator<Item = std::ffi::OsString>) -> ExitCode {
    let portable = |args| {
        critx_workflow::portable_context::run(
            args,
            std::io::stdin().lock(),
            std::io::stdout().lock(),
        )
    };
    let mut args = args.into_iter().peekable();
    if args.next_if(|s| s == "portable").is_some() {
        return portable(args);
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    return ExitCode::from(critx_workflow::memory::context::run(args));
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        if args.peek().is_some_and(|s| s == "--help" || s == "-h") {
            return portable(args);
        }
        let record = critx_workflow::portable_context::unavailable_session();
        ExitCode::from(terminal::deliver(record, 1))
    }
}

fn supports_overlay(cmd: &Cmd) -> bool {
    match cmd {
        #[cfg(feature = "mcp")]
        Cmd::Mcp { .. } => true,
        Cmd::Project(_)
        | Cmd::Capabilities
        | Cmd::Add(_)
        | Cmd::Infra(_)
        | Cmd::Verify(_)
        | Cmd::RepoGraph(_)
        | Cmd::Guidelines { .. }
        | Cmd::Work { critic: false, .. }
        | Cmd::Run { .. }
        | Cmd::Decide { .. }
        | Cmd::Review {
            studio: false,
            work: Some(_),
            ..
        }
        | Cmd::Handoff(_)
        | Cmd::Serve { .. }
        | Cmd::Gsn { .. }
        | Cmd::PacketAdapt { .. }
        | Cmd::PacketProject { .. }
        | Cmd::NativeValidate { .. }
        | Cmd::AssuranceCheck { .. }
        | Cmd::DossierReview { .. }
        | Cmd::Evaluate { .. }
        | Cmd::AssuranceCaseInspect { .. }
        | Cmd::AssuranceCasePlan { .. }
        | Cmd::AssuranceCaseFold { .. }
        | Cmd::AssuranceCaseProject { .. }
        | Cmd::AssuranceSetCheck { .. }
        | Cmd::AssuranceSetPlan { .. }
        | Cmd::AssuranceSetRefresh { .. } => true,
        _ => false,
    }
}

fn main() -> ExitCode {
    entry(
        std::env::args_os().collect(),
        std::env::var_os("CRITX_OVERLAY_DIR").map(PathBuf::from),
    )
}

fn entry(args: Vec<std::ffi::OsString>, env_overlay: Option<PathBuf>) -> ExitCode {
    stack::on_workflow_stack(|| run(args, env_overlay))
}

#[test]
fn capabilities_from_a_one_mib_stack() -> std::io::Result<()> {
    let caller = std::thread::Builder::new()
        .stack_size(1024 * 1024)
        .spawn(|| entry(vec!["critx-workflow".into(), "capabilities".into()], None))?;
    assert!(caller.join().is_ok_and(|code| code == ExitCode::SUCCESS));
    Ok(())
}

#[inline(never)]
fn run(args: Vec<std::ffi::OsString>, env_overlay: Option<PathBuf>) -> ExitCode {
    use critx_workflow::operations::Check;

    #[cfg(feature = "review")]
    if args.get(1).is_some_and(|arg| arg == "--studio-mcp") {
        return critx_workflow::studio_mcp::run();
    }
    if env_overlay.is_none()
        && !args
            .iter()
            .any(|arg| arg == "--overlay" || arg.as_encoded_bytes().starts_with(b"--overlay="))
    {
        #[cfg(all(feature = "native", target_os = "linux", target_arch = "x86_64"))]
        if args.get(1).is_some_and(|arg| arg == "native") {
            return ExitCode::from(critx_workflow::native::cli::run(
                args.into_iter().skip(1).collect(),
            ));
        }
        #[cfg(all(
            feature = "native-database",
            target_os = "linux",
            target_arch = "x86_64"
        ))]
        if args.get(1).is_some_and(|arg| arg == "database") {
            return ExitCode::from(critx_workflow::native::database::command::run(
                args.into_iter().skip(1).collect(),
            ));
        }
        #[cfg(feature = "host")]
        if args.get(1).is_some_and(|arg| arg == "host") {
            return ExitCode::from(critx_workflow::host::run(args.into_iter().skip(2)));
        }
        #[cfg(feature = "lcm")]
        if args.get(1).is_some_and(|arg| arg == "context") {
            return context(args.into_iter().skip(2));
        }
        #[cfg(all(feature = "memory", any(target_os = "linux", target_os = "macos")))]
        if args.get(1).is_some_and(|arg| arg == "memory") {
            return ExitCode::from(critx_workflow::memory::run(args.into_iter().skip(1)));
        }
    }
    let cli = match Cli::try_parse_from(args) {
        Ok(cli) => cli,
        Err(error) => return ExitCode::from(terminal::usage(&error, std::io::stderr())),
    };
    let init = matches!(
        cli.command,
        Cmd::Project(critx_workflow::project::Request::Init { .. })
    );
    let root = if init && cli.overlay.is_none() && env_overlay.is_none() {
        RepositoryRoot::create_project(&cli.root)
    } else if cli.root.is_absolute() {
        RepositoryRoot::open_absolute(&cli.root)
    } else {
        RepositoryRoot::open(&cli.root)
    };
    let overlay = cli.overlay.or(env_overlay);
    if overlay.is_some() && !supports_overlay(&cli.command) {
        diagnostic(format_args!(
            "this command requires a writable workspace; select a project, graph, ADD or work operation for an overlay"
        ));
        return ExitCode::from(2);
    }
    let root = match root {
        Ok(r) => r,
        Err(e) => {
            diagnostic(format_args!(
                "critx-workflow: check --root and --overlay: {e}"
            ));
            return ExitCode::from(2);
        }
    };
    let root = match (&cli.command, overlay.as_deref()) {
        // MCP applies its access mode before opening any overlay.
        #[cfg(feature = "mcp")]
        (Cmd::Mcp { .. }, _) => root,
        (_, Some(dir)) => match root.with_overlay(dir) {
            Ok(attached) => attached,
            Err(error) => {
                let name = match &cli.command {
                    Cmd::Project(request) => request.command(),
                    _ => "workspace",
                };
                return record_exit(&serde_json::json!({
                    "ok":false, "command":name,
                    "error":{"code":"invalid_overlay","message":error.to_string(),"where":"overlay",
                        "next":"Select a disjoint, link-free directory bound to this subject."}
                }));
            }
        },
        (_, None) => root,
    };
    let case = |check, input: PathBuf| {
        let o = critx_workflow::operations::check(&root, check, &input);
        ExitCode::from(terminal::deliver(o.record, o.exit_code))
    };
    let op = match cli.command {
        #[cfg(all(feature = "durable-release", unix))]
        Cmd::Mission(args) => return print_native(critx_workflow::native::mission::run(args)),
        Cmd::Delegate(args) => {
            return match args.execute(root.canonical_path()) {
                Ok(code) => ExitCode::from(code),
                Err(e) => {
                    diagnostic(format_args!("delegate: {e}"));
                    ExitCode::from(2)
                }
            };
        }
        Cmd::Project(request) => return record_exit(&request.execute(&root, false)),
        Cmd::Add(request) => {
            let (record, code) = request.execute(&root, false);
            return match critx_wire::canonical_json_bytes(&record) {
                Ok(bytes) => {
                    ExitCode::from(terminal::deliver(String::from_utf8_lossy(&bytes), code))
                }
                Err(error) => {
                    diagnostic(format_args!("cannot encode ADD result: {error}"));
                    ExitCode::from(2)
                }
            };
        }
        Cmd::Infra(args) => return args.execute(&root),
        Cmd::RepoGraph(args) => return args.execute(&root),
        Cmd::Verify(args) => return args.execute(&root),
        #[cfg(all(feature = "native", target_os = "linux", target_arch = "x86_64"))]
        Cmd::Native { args } => {
            return ExitCode::from(critx_workflow::native::cli::run(
                std::iter::once("native".into()).chain(args).collect(),
            ));
        }
        #[cfg(all(
            feature = "native-database",
            target_os = "linux",
            target_arch = "x86_64"
        ))]
        Cmd::Database { args } => {
            return ExitCode::from(critx_workflow::native::database::command::run(
                std::iter::once("database".into()).chain(args).collect(),
            ));
        }
        Cmd::AssuranceCheck { input } => return case(Check::AssuranceCheck, input),
        Cmd::DossierReview { input } => return case(Check::DossierReview, input),
        Cmd::Evaluate { input } => return case(Check::Evaluate, input),
        Cmd::Privacy {
            input,
            output,
            restricted,
            scan,
            exclude,
            allow,
        } => {
            if scan {
                return match critx_workflow::privacy::scan_repository(&root, &exclude, &allow) {
                    Ok(report) => {
                        let status =
                            u8::from(report.get("clean") != Some(&serde_json::Value::Bool(true)));
                        ExitCode::from(terminal::deliver(report, status))
                    }
                    Err(error) => print_native(Err(error.into())),
                };
            }
            let (Some(input), Some(output), Some(restricted)) = (input, output, restricted) else {
                return print_native(Err(
                    "privacy requires INPUT, --output and --restricted".into()
                ));
            };
            return print_native(
                critx_workflow::privacy::project_files(&root, &input, &output, &restricted)
                    .map_err(Into::into),
            );
        }
        Cmd::NativeValidate { input, kind } => Operation::NativeValidate { input, kind },
        Cmd::PacketAdapt { input } => Operation::PacketAdapt(input),
        Cmd::PacketDisclose { input, output } => Operation::PacketDisclose { input, output },
        Cmd::PacketProject { input, view } => {
            let v = critx_workflow::packet::graph(&root, &input, view.as_deref());
            let record = match v {
                Ok(data) => serde_json::json!({"ok":true,"command":"packet-project","result":data}),
                Err(e) => {
                    serde_json::json!({"ok":false,"command":"packet-project","error":{"code":"invalid_input","where":input,"message":terminal::line(e),"next":"fix_input"}})
                }
            };
            return record_exit(&record);
        }
        Cmd::Serve { entry, port } => {
            match critx_workflow::preview::PreviewServer::bind(root, &entry, port) {
                Ok(server) => {
                    if let Err(message) = terminal::output(server.url()) {
                        diagnostic(format_args!("serve: {message}"));
                        return ExitCode::from(2);
                    }
                    if let Err(error) = server.serve() {
                        diagnostic(format_args!("serve: preview stopped: {error}"));
                        return ExitCode::from(2);
                    }
                    return ExitCode::SUCCESS;
                }
                Err(e) => {
                    diagnostic(format_args!("serve: check the entry and port: {e}"));
                    return ExitCode::from(2);
                }
            }
        }
        Cmd::Gsn { request, output } => {
            let outcome = match output {
                Some(file) => request.save(&root, &file),
                None => request.run(&root),
            };
            return ExitCode::from(terminal::deliver(outcome.record, outcome.exit_code));
        }
        Cmd::AssuranceCaseInspect { input } => return case(Check::AssuranceCaseInspect, input),
        Cmd::AssuranceCasePlan { input } => return case(Check::AssuranceCasePlan, input),
        Cmd::AssuranceCaseFold { input } => return case(Check::AssuranceCaseFold, input),
        Cmd::AssuranceCaseProject { input, output } => {
            let Some(file) = output else {
                return case(Check::AssuranceCaseProject, input);
            };
            let outcome =
                critx_workflow::assurance_case::gsn::save_projection(&root, &input, &file);
            return ExitCode::from(terminal::deliver(outcome.record, outcome.exit_code));
        }
        Cmd::AssuranceSetCheck { input } => return case(Check::AssuranceSetCheck, input),
        Cmd::AssuranceSetPlan { input } => return case(Check::AssuranceSetPlan, input),
        Cmd::AssuranceSetRefresh { input } => return case(Check::AssuranceSetRefresh, input),
        #[cfg(feature = "archive")]
        Cmd::Archive {
            input,
            output,
            policy,
        } => {
            return print_native(
                critx_workflow::archive::create(&root, &input, &output, policy.as_deref())
                    .map_err(Into::into),
            );
        }
        #[cfg(feature = "archive")]
        Cmd::ArchiveVerify { input } => {
            return print_native(
                critx_workflow::archive::verify(&root, &input).map_err(Into::into),
            );
        }
        #[cfg(feature = "archive")]
        Cmd::ArchiveRestore { input, output } => {
            return print_native(
                critx_workflow::archive::restore(&root, &input, &output).map_err(Into::into),
            );
        }
        #[cfg(feature = "host")]
        Cmd::Host { args } => return ExitCode::from(critx_workflow::host::run(args)),
        #[cfg(feature = "lcm")]
        Cmd::Context { args } => return context(args),
        #[cfg(all(feature = "memory", any(target_os = "linux", target_os = "macos")))]
        Cmd::Memory { args } => {
            return ExitCode::from(critx_workflow::memory::run(
                std::iter::once("memory".into()).chain(args),
            ));
        }
        #[cfg(feature = "artifact-signing")]
        Cmd::ArtifactSign(args) => return print_native(critx_workflow::signing::cli::sign(&args)),
        #[cfg(feature = "artifact-signing")]
        Cmd::ArtifactVerify(args) => {
            return print_native(critx_workflow::signing::cli::verify(&args));
        }
        #[cfg(feature = "mcp")]
        Cmd::Mcp { read_only } => {
            let mut args = vec![
                "critx-workflow-mcp".into(),
                "--root".into(),
                root.canonical_path().as_os_str().to_owned(),
            ];
            if let Some(dir) = overlay {
                args.extend(["--overlay".into(), dir.into()]);
            }
            if read_only {
                args.push("--read-only".into());
            }
            return ExitCode::from(critx_workflow::mcp::run(args));
        }
        Cmd::Capabilities => Operation::Capabilities,
        Cmd::Work {
            profile,
            source,
            work_id,
            base,
            bases,
            promote,
            critic,
            mapping,
            needs_config,
            properties,
        } => {
            if critic {
                let id = work_id.unwrap_or_default();
                let record = critx_workflow::lifecycle::NativeCritic::release(&root, &id, None);
                return record_exit(&record);
            }
            Operation::Work(Work {
                profile,
                source,
                work_id,
                base,
                bases: bases.into_iter().collect(),
                promote,
                mapping,
                needs_config,
                properties,
            })
        }
        Cmd::Dash { run } => {
            return application(critx_workflow::lifecycle::application::dash(root, run));
        }
        Cmd::Handoff(request) => Operation::Handoff(request),
        Cmd::Run { work } => Operation::Run(work.unwrap_or_default()),
        Cmd::Review {
            work: Some(work),
            inspect: true,
            ..
        } => Operation::InspectReview { work },
        Cmd::Review {
            work,
            inspect: _,
            draft,
            imports,
            studio,
            package,
            suite,
            base,
        } => {
            let Some(work) = work else {
                return application(critx_workflow::lifecycle::application::packages(
                    &root,
                    suite,
                    package.as_deref(),
                    &base,
                    studio,
                ));
            };
            let file = root
                .resolve(std::path::Path::new(&work))
                .is_ok_and(|p| p.is_file());
            let dossier = file
                && work.ends_with(".json")
                && critx_workflow::operations::classify(&root, std::path::Path::new(&work))
                    .ok()
                    .flatten()
                    .is_some_and(|kind| kind.kind == "assurance_dossier");
            if draft.is_none() && (studio || !imports.is_empty() || file && !dossier) {
                if root.is_overlay() {
                    diagnostic(format_args!(
                        "use review WORK or review FILE --draft FILE for a read-only subject"
                    ));
                    return ExitCode::from(2);
                }
                #[cfg(feature = "review")]
                return application(critx_workflow::lifecycle::application::review(
                    &root, &work, &imports,
                ));
                #[cfg(not(feature = "review"))]
                return application(Err("review studio requires the review feature".into()));
            }
            Operation::Review { work, draft }
        }
        Cmd::Decide { work, owner } => Operation::Decide { work, owner },
        Cmd::Authorize {
            round,
            batch,
            effect,
            allow,
            deny,
            corrections,
            expires,
            word_stdin,
            said_at,
            work_id,
            state_dir,
            database_url_file,
            json,
            owner,
        } => {
            let mut request = critx_workflow::lifecycle::owner::AnswerRequest {
                round,
                batch,
                effects: effect,
                allow: (allow || deny).then_some(allow),
                corrections,
                expires,
                work: work_id,
                imported: owner,
                json,
                enrollment: state_dir
                    .or_else(|| std::env::var_os("CRITX_RELEASE_STATE_DIR").map(PathBuf::from))
                    .zip(database_url_file.or_else(|| {
                        std::env::var_os("CRITX_RELEASE_DATABASE_URL_FILE").map(PathBuf::from)
                    })),
                ..Default::default()
            };
            request.channel = match said_at {
                Some(said_at) if word_stdin => match words() {
                    Ok(words) => {
                        critx_workflow::lifecycle::owner::Channel::Conversation { words, said_at }
                    }
                    Err(e) => {
                        diagnostic(format_args!("authorize: {e}"));
                        return ExitCode::from(2);
                    }
                },
                _ => critx_workflow::lifecycle::owner::Channel::Terminal {
                    line: request.command(),
                },
            };
            let record = execute(&root, Operation::Authorize(Box::new(request)));
            if json {
                return record_exit(&record);
            }
            let text = critx_workflow::lifecycle::owner::text(&record);
            return ExitCode::from(terminal::deliver(text.trim_end(), record_status(&record)));
        }
        Cmd::Guidelines {
            command:
                Guidelines::Update {
                    from,
                    check,
                    working_tree,
                },
        } => Operation::OperatorGuidelines {
            source: from,
            check,
            working_tree,
        },
    };
    let record = if let Operation::Decide { work, owner: None } = &op {
        critx_workflow::lifecycle::decide_local(&root, work)
    } else {
        execute(&root, op)
    };
    record_exit(&record)
}

fn record_exit(record: &serde_json::Value) -> ExitCode {
    ExitCode::from(terminal::deliver(record, record_status(record)))
}

/// The person's message as passed on standard input, unchanged.
fn words() -> Result<String, String> {
    use std::io::Read as _;
    let mut bytes = Vec::new();
    std::io::stdin()
        .take(65_537)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("reading the person's message from standard input: {e}"))?;
    if bytes.len() > 65_536 {
        return Err("the person's message exceeds 64 KiB; nothing was recorded".into());
    }
    String::from_utf8(bytes)
        .map_err(|e| format!("the person's message is not UTF-8 text ({e}); nothing was recorded"))
}
fn application(r: critx_workflow::lifecycle::Result<()>) -> ExitCode {
    match r {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            diagnostic(format_args!("critx-workflow: {e}"));
            ExitCode::from(2)
        }
    }
}

fn print_native(result: Result<serde_json::Value, Box<dyn std::error::Error>>) -> ExitCode {
    match result {
        Ok(v) => ExitCode::from(terminal::deliver(v, 0)),
        Err(e) => {
            diagnostic(format_args!("critx-workflow: {e}"));
            ExitCode::from(2)
        }
    }
}
