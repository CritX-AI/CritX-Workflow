//! Private pins and the existing delegation-run/1 archive.
use super::{Agent, Result, digest, process, table::Defaults, variable};
use serde_json::Value;
use std::{
    env,
    fs::{self, File},
    io::{Read, Write},
    path::{Path, PathBuf},
    time::SystemTime,
};

pub(super) fn read(path: &Path, max: u64) -> Result<Vec<u8>> {
    let meta = fs::metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if !meta.is_file() || meta.len() > max {
        return Err(format!(
            "expected a regular file of at most {max} bytes: {}",
            path.display()
        )
        .into());
    }
    let mut bytes = Vec::new();
    File::open(path)?.take(max + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > max {
        return Err("file exceeds size limit".into());
    }
    Ok(bytes)
}

pub(super) fn now() -> Result<String> {
    let seconds = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)?
        .as_secs();
    let utc =
        critx_wire::format_utc_millis(i128::from(seconds) * 1000).ok_or("invalid UTC clock")?;
    Ok(utc.replace(".000Z", "Z"))
}

fn mkdir(path: &Path, recursive: bool) -> Result<()> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.recursive(recursive).create(path)?;
    Ok(())
}

pub(super) fn save(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut tmp = tempfile::NamedTempFile::new_in(path.parent().ok_or("missing state directory")?)?;
    tmp.write_all(bytes)?;
    tmp.persist(path)?;
    Ok(())
}

pub(super) fn create(dir: &Path, brief: &[u8], record: &[u8]) -> Result<()> {
    mkdir(dir, false).map_err(|e| format!("{}: {e}; choose a distinct --name", dir.display()))?;
    let result =
        save(&dir.join("brief.md"), brief).and_then(|()| save(&dir.join("run.json"), record));
    if result.is_err() {
        fs::remove_dir_all(dir)?;
    }
    result
}

pub(super) struct State {
    workspace: PathBuf,
    runs: PathBuf,
    implicit: bool,
}

impl State {
    pub fn open(root: &Path, defaults: &Defaults) -> Result<Self> {
        let explicit = variable("CRITX_WORKSPACE")?.map(PathBuf::from);
        let workspace = explicit.as_deref().unwrap_or(root).canonicalize()?;
        if !workspace.is_dir() {
            return Err("CRITX_WORKSPACE must name a directory".into());
        }
        let runs = if let Some(path) = &defaults.runs {
            workspace.join(path)
        } else if explicit.is_some() {
            workspace.join("rc-next/delegations")
        } else {
            env::var_os("XDG_STATE_HOME")
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .or_else(|| env::home_dir().map(|p| p.join(".local/state")))
                .ok_or("set an absolute XDG_STATE_HOME or defaults.runs")?
                .join("critx/delegations")
        };
        Ok(Self {
            workspace,
            runs,
            implicit: explicit.is_none() && defaults.runs.is_none(),
        })
    }

    pub fn pin(&self, config: &Path, host: Agent) -> Result<PathBuf> {
        let key = digest(&serde_json::to_vec(&(&self.workspace, config))?);
        Ok(self
            .runs
            .join(".pins")
            .join(format!("{key}-{}", host.name())))
    }

    async fn prepare(&self) -> Result<PathBuf> {
        if self.implicit {
            let parent = self
                .runs
                .ancestors()
                .find(|p| p.is_dir())
                .ok_or("missing state parent")?
                .canonicalize()?;
            if process::git(
                &parent,
                &[
                    "-c",
                    "safe.bareRepository=all",
                    "rev-parse",
                    "--absolute-git-dir",
                ],
            )
            .await?
            .is_some()
            {
                return Err("implicit state directory inside a Git repository; set XDG_STATE_HOME outside Git or configure defaults.runs".into());
            }
        }
        mkdir(&self.runs, true)?;
        Ok(self.runs.canonicalize()?)
    }

    pub async fn set_pin(&self, path: &Path, name: &str) -> Result<()> {
        if name == "auto" && !path.try_exists()? {
            return Ok(());
        }
        let runs = self.prepare().await?;
        if name == "auto" {
            fs::remove_file(path)?;
        } else {
            mkdir(&runs.join(".pins"), true)?;
            save(path, name.as_bytes())?;
        }
        Ok(())
    }

    pub async fn check_write(
        &self,
        cwd: &Path,
        defaults: &Defaults,
        fence: Option<&critx_workflow::repo_graph::fence::Assignment>,
    ) -> Result<()> {
        let top = process::git(cwd, &["rev-parse", "--show-toplevel"])
            .await?
            .ok_or("select a linked Git worktree with --cwd")?;
        let top = Path::new(&top).canonicalize()?;
        let roots = defaults.write_roots.as_deref().unwrap_or(&[]);
        let allowed = |r: &Path| {
            self.workspace
                .join(r)
                .canonicalize()
                .is_ok_and(|root| top.starts_with(root))
        };
        if !cwd.starts_with(&top)
            || !(if defaults.write_roots.is_some() {
                roots.iter().any(|r| allowed(r))
            } else {
                allowed(Path::new("rc-next"))
            })
        {
            return Err("select a linked worktree under a configured write root".into());
        }
        let common = process::git(
            cwd,
            &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        )
        .await?
        .ok_or("missing Git common directory")?;
        let gitdir = process::git(cwd, &["rev-parse", "--absolute-git-dir"])
            .await?
            .ok_or("missing Git directory")?;
        if Path::new(&gitdir).canonicalize()? == Path::new(&common).canonicalize()? {
            return Err("primary checkout; delegate into a linked worktree".into());
        }
        if let Some(f) = fence {
            if cwd != top {
                return Err("fenced work requires the worktree root".into());
            }
            f.checkout(cwd)?;
        }
        Ok(())
    }

    pub fn workspace(&self) -> &Path {
        &self.workspace
    }

    pub async fn run_path(&self, role: &str, name: &str, started: &str) -> Result<PathBuf> {
        let stamp = started.replace(['-', ':'], "");
        let slug = name
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '-')
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("-");
        let mut slug = slug.trim_matches('-').to_ascii_lowercase();
        slug.truncate(40);
        if slug.is_empty() {
            slug.push_str("task");
        }
        Ok(self.prepare().await?.join(format!("{stamp}-{role}-{slug}")))
    }

    pub fn history(&self, query: Option<&str>, limit: usize) -> Result<()> {
        let mut dirs = Vec::new();
        if self.runs.try_exists()? {
            for (index, entry) in fs::read_dir(&self.runs)?.enumerate() {
                if index >= 16_384 {
                    return Err("delegate history exceeds 16384 entries".into());
                }
                let entry = entry?;
                if entry.file_type()?.is_dir() && entry.file_name() != ".pins" {
                    dirs.push(entry.path());
                }
            }
        }
        dirs.sort_unstable();
        let mut rows = Vec::new();
        let mut matches = 0;
        let mut exact = false;
        let mut skipped = 0;
        let mut found = Value::Null;
        for dir in dirs.into_iter().rev() {
            if query.is_none() && rows.len() == limit {
                break;
            }
            let Some(r) = read(&dir.join("run.json"), 8 * 1024 * 1024)
                .ok()
                .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
            else {
                skipped += 1;
                continue;
            };
            let text = |key: &str| r.get(key).and_then(Value::as_str);
            let Some(run) = text("run") else {
                skipped += 1;
                continue;
            };
            if let Some(q) = query {
                if run == q && !exact {
                    exact = true;
                    matches = 0;
                }
                if run == q || (!exact && run.contains(q)) {
                    matches += 1;
                    found = r;
                }
            } else {
                rows.push(format!(
                    "{run:60} {:8} {:>4} {:6} {:9} {}",
                    text("state").unwrap_or_default(),
                    r.get("exit_code")
                        .and_then(Value::as_i64)
                        .map_or_else(String::new, |c| c.to_string()),
                    text("effort").unwrap_or_default(),
                    text("speed").unwrap_or("-"),
                    text("model")
                        .or_else(|| text("profile"))
                        .unwrap_or_default()
                ));
            }
        }
        if skipped > 0 {
            let location = if self.implicit {
                if env::var_os("XDG_STATE_HOME").is_some_and(|p| Path::new(&p).is_absolute()) {
                    Path::new("$XDG_STATE_HOME/critx/delegations")
                } else {
                    Path::new("~/.local/state/critx/delegations")
                }
            } else {
                self.runs
                    .strip_prefix(&self.workspace)
                    .unwrap_or(&self.runs)
            };
            critx_workflow::terminal::diagnostic(format_args!(
                "warning: delegate history skipped {skipped} unreadable or invalid run records; results cover readable records only. Check run.json files (8 MiB limit) in {}.",
                location.display()
            ));
        }
        if let Some(q) = query {
            if matches != 1 {
                return Err(format!("{matches} runs match {q:?}; use delegate list").into());
            }
            critx_workflow::terminal::output(serde_json::to_string_pretty(&found)?)?;
        }
        for row in rows.iter().rev() {
            table_line!("{row}");
        }
        Ok(())
    }
}
