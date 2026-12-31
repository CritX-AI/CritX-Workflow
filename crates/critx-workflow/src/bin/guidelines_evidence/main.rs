//! Opt-in local maintenance, deliberately outside the lifecycle and MCP operation tables.
mod case;
mod source;
#[path = "../../stack.rs"]
mod stack;
#[cfg(test)]
mod tests;
mod tools;

use clap::Parser;
use critx_wire::{Bytes, Key, Limits, Sha256Hex, read_inventory};
use critx_workflow::terminal;
use serde::Serialize;
use std::{
    fs,
    path::{Path, PathBuf},
    process::ExitCode,
};

const INDEX: &str = "guidelines.json";
const CASE: &str = "assurance-case.json";
const INPUT: &str = "cert-input.json";
const ASSESSMENT: &str = "evidence/assessment.json";
const DOUBLE: &str = "evidence/double-build.json";
const RECEIPT: &str = "evidence/source-verification.json";
type Result<T, E = Box<dyn std::error::Error>> = std::result::Result<T, E>;

#[derive(Parser)]
#[command(
    name = "critx-guidelines-evidence",
    version,
    about = "Renew local evidence for a reviewed Guidelines export.",
    after_long_help = "Build: cargo build -p critx-workflow --no-default-features --features guidelines-evidence --bin critx-guidelines-evidence

Export the reviewed tree without Git metadata, links or build output. Keep the last
bound case, inventory and two evidence files intact, even across a version change.
To change the argument, supply its reviewed direct successor with --case-draft.
Use trusted local executables and independently obtained SHA-256 pins. The ReGen
commit or release tag must match the README and CI checkout. No tools are downloaded.

The command assesses the detached case, builds the guide twice from the bound
files, compares both public trees byte for byte, then runs CERT assess and analyze.
Inspect intermediate-case.json, intermediate-input.json and the two final reports
in OUT. Only a successful run creates OUT/staged with the four replacement files.
An incomplete argument with valid structure and bindings produces OUT/open instead.
The original analysis and unresolved goals remain visible. Never treat it as a pass.
On examiner failure, inspect failed-examination.json if CERT returned a report.
This examines the selected policy against itself. It does not check preservation
of a governing baseline, compare shipped output or authorize adoption or release.

Limits per tree: 65,536 entries, 256 MiB/file, 4 GiB total, 1,024 bytes/path,
128 bytes/component. JSON: 64 MiB, depth 64, 4,194,304 nodes, 1,048,576 entries
per container, 8 MiB/string. Tool stdout and stderr: 64 MiB each; timeout: 5 minutes per call.
Exit 3: incomplete argument. Exit 2: invalid arguments. Exit 1: renewal refused;
correct the reported input or tool failure and choose a new output directory."
)]
struct Args {
    /// Clean, reviewed Guidelines export (not a checkout).
    #[arg(long)]
    source: PathBuf,
    /// Reviewed next revision of the bound case, including its predecessor digest.
    #[arg(long)]
    case_draft: Option<PathBuf>,
    /// Absolute path to the pinned critx-cert executable.
    #[arg(long)]
    examiner: PathBuf,
    /// Examiner executable SHA-256, 64 lowercase hex digits.
    #[arg(long)]
    examiner_sha256: Sha256Hex,
    #[arg(long, help = "Absolute path to the pinned ReGen executable")]
    regen: PathBuf,
    #[arg(long, help = "ReGen executable SHA-256, 64 lowercase hex digits")]
    regen_sha256: Sha256Hex,
    #[arg(
        long,
        help = "Full lowercase ReGen commit or exact vMAJOR.MINOR.PATCH tag used for this executable"
    )]
    regen_commit: String,
    /// New directory outside the export, under an existing parent.
    #[arg(long)]
    out: PathBuf,
}

fn pretty(value: &impl Serialize) -> Result<Vec<u8>> {
    let mut bytes = serde_json::to_vec_pretty(value)?;
    bytes.push(b'\n');
    if bytes.len() > Limits::default().json.max_bytes {
        return Err("generated JSON exceeds 64 MiB".into());
    }
    Ok(bytes)
}

// Canonical Windows paths use native separators even when the inventory uses '/'.
fn path_for(root: &Path, key: &str) -> PathBuf {
    let mut path = root.to_path_buf();
    path.extend(key.split('/'));
    path
}

fn copy(root: &Path, dest: &Path, key: &str) -> Result<()> {
    let path = path_for(dest, key);
    fs::create_dir_all(path.parent().ok_or("missing file parent")?)?;
    fs::copy(path_for(root, key), path)?;
    Ok(())
}

#[derive(Serialize)]
struct Inventory {
    entries: Vec<Bytes>,
    format: &'static str,
}
impl Inventory {
    fn bind(&mut self, root: &Path) -> Result<Bytes> {
        self.entries.sort_unstable_by(|a, b| a.key.cmp(&b.key));
        let bytes = pretty(self)?;
        read_inventory(&bytes, &Limits::default())?;
        fs::write(root.join(INPUT), &bytes)?;
        Ok(Bytes::of(Key::parse(INPUT)?, &bytes))
    }

    fn get(&self, name: &str) -> Result<&Bytes> {
        self.entries
            .iter()
            .find(|e| e.key.as_str() == name)
            .ok_or_else(|| format!("missing binding: {name}").into())
    }
}

fn fresh(source: &Path, path: &Path) -> Result<()> {
    let parent = path.parent().ok_or("expected new output directory")?;
    let parent = if parent.as_os_str().is_empty() {
        Path::new(".")
    } else {
        parent
    };
    if parent.canonicalize()?.starts_with(source) {
        return Err("put --out outside --source".into());
    }
    fs::create_dir(path).map_err(|e| format!("choose a new --out directory: {e}"))?;
    Ok(())
}

async fn renew(args: &Args) -> Result<ExitCode> {
    let source = args
        .source
        .canonicalize()
        .map_err(|e| format!("cannot resolve --source: {e}"))?;
    tools::verify(&args.examiner, &args.examiner_sha256, &source)?;
    tools::verify(&args.regen, &args.regen_sha256, &source)?;
    let selected = source::select(&source, &args.regen_commit)?;
    let draft;
    let prior = match &args.case_draft {
        Some(path) => {
            let metadata = path.symlink_metadata()?;
            if !metadata.is_file() || metadata.len() > Limits::default().json.max_bytes as u64 {
                return Err("select a regular case draft of at most 64 MiB".into());
            }
            draft = fs::read(path)?;
            case::check_successor(&selected.prior, &draft)?;
            &draft
        }
        None => &selected.prior,
    };
    let case = case::Renewal::new(prior, &selected.version)?;
    let revision = case.revision;
    let out = &args.out;
    fresh(&source, out)?;
    let work = tempfile::tempdir_in(out)?;
    let root = work.path();
    fs::write(root.join(CASE), &case.detached)?;
    let mut inventory = Inventory {
        entries: Vec::new(),
        format: critx_wire::INVENTORY_FORMAT,
    };
    for key in &selected.keys {
        if key != CASE {
            copy(&source, root, key)?;
        }
        inventory.entries.push(tools::binding(root, key)?);
    }
    let interim = inventory.bind(root)?;
    fs::write(out.join("intermediate-case.json"), &case.detached)?;
    fs::copy(root.join(INPUT), out.join("intermediate-input.json"))?;
    let assessment = tools::examine(
        args,
        root,
        &inventory,
        &interim,
        critx_cert::Purpose::Assess,
    )
    .await?;
    let assessment_binding = Bytes::of(Key::parse(ASSESSMENT)?, &assessment.bytes);
    let double = tools::build(args, root, &selected, &assessment_binding.sha256).await?;
    let revised = case.finish(&assessment.bytes, &double)?;
    fs::create_dir_all(root.join("evidence"))?;
    fs::write(path_for(root, ASSESSMENT), &assessment.bytes)?;
    fs::write(path_for(root, DOUBLE), &double)?;
    fs::write(root.join(CASE), &revised)?;
    inventory.entries.retain(|e| e.key.as_str() != CASE);
    inventory.entries.extend([
        Bytes::of(Key::parse(CASE)?, &revised),
        assessment_binding,
        Bytes::of(Key::parse(DOUBLE)?, &double),
    ]);
    let final_input = inventory.bind(root)?;
    let mut open = false;
    for (purpose, file) in [
        (critx_cert::Purpose::Assess, "final-assess.json"),
        (critx_cert::Purpose::Analyze, "final-analyze.json"),
    ] {
        let report = tools::examine(args, root, &inventory, &final_input, purpose).await?;
        open |= report.incomplete;
        fs::write(out.join(file), report.bytes)?;
    }
    let stage = tempfile::tempdir_in(out)?;
    for key in [CASE, INPUT, ASSESSMENT, DOUBLE] {
        copy(root, stage.path(), key)?;
    }
    let destination = out.join(if open { "open" } else { "staged" });
    fs::rename(stage.path(), &destination)?;
    terminal::output(format_args!(
        "Guidelines {} revision {}; case {} -> {} -> {}. Inspect {}",
        terminal::line(&selected.version),
        selected.revision,
        revision - 2,
        revision - 1,
        revision,
        terminal::line(destination.display())
    ))?;
    Ok(if open {
        ExitCode::from(3)
    } else {
        ExitCode::SUCCESS
    })
}

fn main() -> ExitCode {
    stack::on_workflow_stack(run)
}

#[inline(never)]
fn run() -> ExitCode {
    let args = match Args::try_parse() {
        Ok(args) => args,
        Err(error) => {
            return ExitCode::from(terminal::operator_usage(
                &error,
                env!("CARGO_BIN_NAME"),
                std::io::stderr(),
            ));
        }
    };
    let result = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(Into::into)
        .and_then(|runtime| runtime.block_on(renew(&args)));
    match result {
        Ok(code) => code,
        Err(e) => {
            terminal::diagnostic(format_args!(
                "guidelines-evidence: {e}; inspect --out and correct the input or tool before choosing a fresh directory"
            ));
            ExitCode::FAILURE
        }
    }
}
