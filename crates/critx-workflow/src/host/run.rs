//! `host run`: one foreground process per pane. A profile is an argv template
//! in `critx-host.json`; this dispatcher knows no product. The two routes it
//! implements itself serve files with this crate's own loopback preview.

use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};

use serde_json::Value;

use super::{Arguments, sha256};
use crate::{RepositoryRoot, preview::PreviewServer};

const MAX_WALK: usize = 8192;

pub(super) fn run(args: &[String]) -> Result<u8, String> {
    let arguments = Arguments::parse(args, &["--root"], &[])?;
    let root = arguments.root()?;
    let words: Vec<&str> = arguments.positionals.iter().map(String::as_str).collect();
    match words.as_slice() {
        ["serve", path] => {
            let target = root.join(path);
            let page = if target.is_file() {
                target
            } else {
                newest(&target, |name| name.ends_with(".html"))
                    .ok_or_else(|| format!("no HTML page beneath {}", target.display()))?
            };
            serve(&page)
        }
        [] => Err("name a profile: docs PRODUCT, serve PATH, release inspect".into()),
        words => profile(&root, &words.join("-")),
    }
}

/// The most recently modified matching file beneath a directory, hidden
/// directories below it excluded, within a fixed number of entries.
fn newest(directory: &Path, matches: impl Fn(&str) -> bool) -> Option<PathBuf> {
    let mut best: Option<(SystemTime, PathBuf)> = None;
    let mut pending = vec![(directory.to_path_buf(), 0_usize)];
    let mut seen = 0_usize;
    while let Some((current, depth)) = pending.pop() {
        for entry in fs::read_dir(&current).ok()?.filter_map(Result::ok) {
            seen += 1;
            if seen > MAX_WALK {
                return best.map(|(_, path)| path);
            }
            let (Ok(kind), Ok(name)) = (entry.file_type(), entry.file_name().into_string()) else {
                continue;
            };
            if kind.is_dir() && depth < 6 && !name.starts_with('.') {
                pending.push((entry.path(), depth + 1));
            } else if kind.is_file() && matches(&name) {
                let modified = entry
                    .metadata()
                    .and_then(|metadata| metadata.modified())
                    .unwrap_or(UNIX_EPOCH);
                if best.as_ref().is_none_or(|(time, _)| modified > *time) {
                    best = Some((modified, entry.path()));
                }
            }
        }
    }
    best.map(|(_, path)| path)
}

/// Serve one page's directory read-only on loopback until the pane is closed.
fn serve(page: &Path) -> Result<u8, String> {
    let directory = page.parent().ok_or("page has no directory")?;
    let entry = page.file_name().ok_or("page has no name")?;
    let root = RepositoryRoot::open_absolute(directory).map_err(|error| error.to_string())?;
    let server =
        PreviewServer::bind(root, Path::new(entry), 0).map_err(|error| error.to_string())?;
    crate::terminal::output(server.url())?;
    crate::terminal::diagnostic(
        "read-only loopback preview; close the pane or press Ctrl-C to stop",
    );
    server.serve().map_err(|error| error.to_string())?;
    Ok(0)
}

/// Run one profile of `critx-host.json`: its `prepare` argvs in order, each
/// to completion, then its `argv` in the foreground. `{new_output}` is a
/// directory that does not exist yet, `{inputs}` a new directory for what the
/// prepare steps compute, and `{session}` a fresh identifier. `cwd` and `env`
/// are the profile's; without them the process starts in the root with the
/// caller's environment.
fn profile(root: &Path, name: &str) -> Result<u8, String> {
    let path = RepositoryRoot::open_absolute(root)
        .and_then(|r| r.resolve(Path::new(super::HOST_FILE)))
        .map_err(|e| e.to_string())?;
    let bytes = super::read_bounded(&path, super::MAX_JSON_BYTES)?;
    let host = critx_wire::parse_unique_json(&bytes).map_err(|e| e.to_string())?;
    let binding = super::install::user_binding(root)?;
    if host["format"] != super::HOST_FORMAT
        || host["root"].as_str().map(Path::new) != Some(root)
        || fs::read_to_string(binding).ok().as_deref() != Some(&sha256(&bytes))
    {
        return Err("host profile differs from this user's installation; run host install".into());
    }
    let (_, record) = super::install::installed(root)?.ok_or("missing installation record")?;
    if Path::new(&record.root) != root
        || !record
            .files
            .iter()
            .chain(&record.present)
            .any(|f| f.path == super::HOST_FILE && f.sha256 == sha256(&bytes))
    {
        return Err("host file does not match installation record".into());
    }
    let external;
    let entry = if name == "release-inspect" {
        let file = crate::user_state::directory(root, true)?
            .join("release-inspect.json")
            .canonicalize()
            .map_err(|e| format!("operator release-inspect configuration: {e}"))?;
        if file.starts_with(root) {
            return Err("operator configuration inside workspace".into());
        }
        external = super::read_json(&file)?;
        &external
    } else {
        &host["run"][name]
    };
    let Some(template) = entry["argv"].as_array() else {
        return Err(match entry["needs"].as_str() {
            Some(needs) => format!("profile {name} is not configured: {needs}"),
            None => format!("critx-host.json has no profile {name}"),
        });
    };
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos());
    let seed = sha256(format!("{name} {nanos} {}", std::process::id()).as_bytes());
    let hex = seed.trim_start_matches("sha256:");
    let session = format!(
        "{}-{}-{}-{}-{}-{}",
        name.split('-').next().unwrap_or("run"),
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    );
    let run = root
        .join(host["state"].as_str().unwrap_or(".critx/host"))
        .join("run");
    let output = run.join(format!("{name}-{}", &hex[..12]));
    let inputs = run.join(format!("{name}-{}.inputs", &hex[..12]));
    fs::create_dir_all(&run).map_err(|error| format!("{}: {error}", run.display()))?;
    let fill = |template: &[Value]| -> Vec<String> {
        template
            .iter()
            .filter_map(Value::as_str)
            .map(|part| {
                part.replace("{new_output}", &output.display().to_string())
                    .replace("{inputs}", &inputs.display().to_string())
                    .replace("{session}", &session)
            })
            .collect()
    };
    let start = |argv: &[String], preparing: bool| -> Result<u8, String> {
        let (program, rest) = argv.split_first().ok_or("profile argv is empty")?;
        let mut command = Command::new(program);
        if preparing {
            command.stdout(std::process::Stdio::null());
        }
        command
            .args(rest)
            .current_dir(entry["cwd"].as_str().map_or(root, Path::new));
        for (key, value) in entry["env"].as_object().into_iter().flatten() {
            if let Some(value) = value.as_str() {
                command.env(key, value);
            }
        }
        let status = command.status().map_err(|error| {
            format!("cannot start profile {name}: {error}; check the configured executable")
        })?;
        Ok(status
            .code()
            .map_or(1, |code| u8::try_from(code).unwrap_or(1)))
    };
    let prepare: Vec<&Vec<Value>> = entry["prepare"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_array)
        .collect();
    if !prepare.is_empty() {
        fs::create_dir(&inputs).map_err(|error| format!("{}: {error}", inputs.display()))?;
    }
    for step in prepare {
        let code = start(&fill(step), true)?;
        if code != 0 {
            // What a preview needs could not be computed: the pane ends with that step's result.
            crate::terminal::diagnostic(format_args!(
                "host run: preparation failed (exit {code}); inspect the profile inputs. The preview did not start."
            ));
            return Ok(code);
        }
    }
    start(&fill(template), false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_newest_page_is_found_without_entering_hidden_directories()
    -> Result<(), Box<dyn std::error::Error>> {
        let directory = tempfile::tempdir()?;
        fs::create_dir_all(directory.path().join("a/b"))?;
        fs::create_dir_all(directory.path().join("a/.hidden"))?;
        fs::write(directory.path().join("a/review.html"), b"old")?;
        fs::write(directory.path().join("a/.hidden/review.html"), b"hidden")?;
        fs::write(directory.path().join("a/b/notes.txt"), b"text")?;
        std::thread::sleep(std::time::Duration::from_millis(30));
        fs::write(directory.path().join("a/b/review.html"), b"new")?;
        assert_eq!(
            newest(directory.path(), |name| name == "review.html"),
            Some(directory.path().join("a/b/review.html"))
        );
        assert_eq!(
            newest(directory.path(), |name| name.ends_with(".pdf")),
            None
        );
        assert_eq!(newest(&directory.path().join("absent"), |_| true), None);
        Ok(())
    }
}
