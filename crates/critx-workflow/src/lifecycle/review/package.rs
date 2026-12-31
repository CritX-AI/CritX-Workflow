//! A package is one Git checkout. Area names in the navigator never select work records.
#[cfg(feature = "review")]
use super::application;
use super::{
    BTreeMap, BTreeSet, Bodies, Key, Limits, Path, RepositoryRoot, Result, Store, available, git,
    input_key, json, latest_publication, prepare_in, save_prepared, store,
};
use std::{
    fs,
    io::{BufRead, BufReader, Read as _, Seek as _, Write as _},
};

fn include(name: &str) -> bool {
    !name.starts_with(".critx/") && !name.starts_with(".dd-12/")
}

fn tracked(root: &Path) -> Result<BTreeSet<Key>> {
    if !root.join(".git").try_exists()? {
        return Err("Select the root of a Git checkout with --root".into());
    }
    let mut files = BTreeSet::new();
    for raw in git::git(root, &["ls-files", "--cached", "-z", "--"])?
        .split(|&b| b == 0)
        .filter(|s| !s.is_empty())
    {
        let name = std::str::from_utf8(raw)?;
        if include(name) && !files.insert(input_key(name)?) {
            return Err(format!(
                "Resolve the index conflict at {name} before reviewing the package"
            )
            .into());
        }
        if files.len() > Limits::default().artifacts.max_files {
            return Err("Package exceeds max_files".into());
        }
    }
    Ok(files)
}

fn commit_id(root: &Path, revision: &str) -> Result<String> {
    let result = git::git(
        root,
        &[
            "rev-parse",
            "--verify",
            "--end-of-options",
            &format!("{revision}^{{commit}}"),
        ],
    )
    .map_err(|e| format!("Choose a local commit for --base {revision}: {e}"))?;
    Ok(std::str::from_utf8(&result)?.trim().to_owned())
}

// Feed object IDs, not file names, to one Git process. Blobs may contain any delimiter.
fn baseline(root: &Path, revision: &str) -> Result<Bodies> {
    let commit = commit_id(root, revision)?;
    let tree = git::git(root, &["ls-tree", "-rz", &commit])?;
    let mut entries = Vec::new();
    let mut input = tempfile::tempfile()?;
    for row in tree.split(|&b| b == 0).filter(|s| !s.is_empty()) {
        let (meta, name) = std::str::from_utf8(row)?
            .split_once('\t')
            .ok_or("Invalid Git tree entry")?;
        if !include(name) {
            continue;
        }
        let (_, oid) = meta
            .split_once(" blob ")
            .ok_or_else(|| format!("Review the nested repository {name} as its own package"))?;
        if entries.len() >= Limits::default().artifacts.max_files {
            return Err("Baseline exceeds max_files".into());
        }
        writeln!(input, "{oid}")?;
        entries.push((input_key(name)?, oid.to_owned()));
    }
    input.rewind()?;
    git::git_input(root, &["cat-file", "--batch"], input.into(), move |pipe| {
        let limits = Limits::default().artifacts;
        read_batch(
            BufReader::new(pipe),
            entries,
            limits.max_file_bytes,
            limits.max_total_bytes,
        )
    })
}

fn read_batch(
    mut batch: impl BufRead,
    entries: Vec<(Key, String)>,
    max_file: u64,
    mut remaining: u64,
) -> Result<Bodies> {
    let mut result = Bodies::new();
    let mut header = String::new();
    for (name, oid) in entries {
        header.clear();
        // SHA-256 object ID, type, decimal u64 length and separators.
        batch.by_ref().take(128).read_line(&mut header)?;
        let (found, size) = header
            .strip_suffix('\n')
            .and_then(|line| line.split_once(" blob "))
            .ok_or("Expected a Git blob")?;
        if found != oid {
            return Err("Git returned a different blob".into());
        }
        let size = size.parse::<u64>()?;
        if size > max_file {
            return Err(format!("Baseline file {name} exceeds max_file_bytes").into());
        }
        remaining = remaining
            .checked_sub(size)
            .ok_or("Baseline exceeds max_total_bytes")?;
        let mut body = vec![0; usize::try_from(size)?];
        batch.read_exact(&mut body)?;
        let mut boundary = [0];
        batch.read_exact(&mut boundary)?;
        if boundary != *b"\n" {
            return Err("Invalid Git blob boundary".into());
        }
        result.insert(name, body);
    }
    if !batch.fill_buf()?.is_empty() {
        return Err("Unexpected Git batch output".into());
    }
    Ok(result)
}

#[test]
fn batch_limits_count_blob_bytes_not_headers() -> Result<()> {
    let entries = vec![
        (input_key("a")?, "aa".into()),
        (input_key("b")?, "bb".into()),
    ];
    let batch = b"aa blob 3\na\nb\nbb blob 2\n\0c\n";
    let files = read_batch(&batch[..], entries.clone(), 3, 5)?;
    assert_eq!(files.get(&input_key("a")?).ok_or("missing a")?, b"a\nb");
    assert_eq!(files.get(&input_key("b")?).ok_or("missing b")?, b"\0c");
    for (file, total, message) in [(2, 5, "max_file_bytes"), (3, 4, "max_total_bytes")] {
        let Err(error) = read_batch(&batch[..], entries.clone(), file, total) else {
            return Err("accepted oversized batch".into());
        };
        assert!(error.to_string().contains(message));
    }
    Ok(())
}

fn current(root: &RepositoryRoot, names: BTreeSet<Key>) -> Result<Bodies> {
    let mut remaining = Limits::default().artifacts.max_total_bytes;
    let mut files = Bodies::new();
    for key in names {
        let path = Path::new(key.as_str());
        let parent = path.parent().filter(|p| !p.as_os_str().is_empty());
        let dir = parent.map(|p| root.resolve(p)).transpose()?;
        let file = dir
            .as_deref()
            .unwrap_or(root.canonical_path())
            .join(path.file_name().ok_or("Missing file name")?);
        let meta = match fs::symlink_metadata(&file) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e.into()),
        };
        let data = if meta.is_symlink() {
            fs::read_link(file)?.as_os_str().as_encoded_bytes().to_vec()
        } else if meta.is_file() {
            store::regular(root, &key)?
        } else {
            return Err(format!(
                "Choose a regular file or review nested repository {key} separately"
            )
            .into());
        };
        remaining = remaining
            .checked_sub(data.len() as u64)
            .ok_or("Package exceeds max_total_bytes")?;
        files.insert(key, data);
    }
    Ok(files)
}

fn work_id(root: &Path) -> Result<String> {
    let name = root
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or("Select a named checkout")?;
    let id = format!("package-{name}");
    store::id(&id)?;
    Ok(id)
}

fn quote(value: &str) -> String {
    if value
        .bytes()
        .all(|c| c.is_ascii_alphanumeric() || b"-_./".contains(&c))
    {
        value.to_owned()
    } else {
        format!("'{}'", value.replace('\'', "'\\''"))
    }
}

fn package(root: &RepositoryRoot, base: Option<&str>, studio: bool) -> Result<()> {
    let path = root.canonical_path();
    let id = work_id(path)?;
    let names = tracked(path)?;
    let old = base
        .map(|rev| baseline(path, rev))
        .transpose()?
        .unwrap_or_default();
    let now = current(root, names)?;
    let work = Store::try_open(root, &id, true)?;
    if !work.list("plan")?.is_empty() {
        return Err(format!("Review planned work with review {id} instead").into());
    }
    let previous = latest_publication(&work)?
        .map(|(_, b)| critx_protocol::review::decode(&b, &Limits::default()))
        .transpose()?;
    let (review, originals, requirements) = prepare_in(
        &work,
        &id,
        false,
        None,
        if studio { None } else { previous },
        Some((now, old)),
    )?;
    if studio {
        #[cfg(feature = "review")]
        {
            let target = base.map_or_else(
                || "--package".to_owned(),
                |rev| format!("--package --base {}", quote(rev)),
            );
            return application::package_studio(work, review, originals, &target);
        }
        #[cfg(not(feature = "review"))]
        return Err("Review Studio requires the review feature".into());
    }
    available(
        &work,
        review
            .revision
            .checked_add(1)
            .ok_or("No next review revision")?,
    )?;
    for (key, bytes) in &originals {
        work.write(key, bytes, true)?;
    }
    let result = save_prepared(&work, review, originals, &requirements)?;
    crate::terminal::output(json!({"ok":true,"command":"review","result":result}))?;
    Ok(())
}

fn readiness(root: &RepositoryRoot) -> Result<String> {
    let id = work_id(root.canonical_path())?;
    if root
        .resolve(Path::new(&format!(".critx/work/{id}")))?
        .is_dir()
    {
        let work = Store::try_open(root, &id, false)?;
        if let Some((_, bytes)) = latest_publication(&work)? {
            let r = critx_protocol::review::decode(&bytes, &Limits::default())?;
            return Ok(format!("saved r{}", r.revision));
        }
    }
    Ok("not saved".into())
}

/// Review one checkout or list the immediate Git repositories under a suite root.
///
/// # Errors
/// Returns an error for an invalid selection, unreadable Git data or an unavailable review store.
pub fn packages(
    root: &RepositoryRoot,
    suite: bool,
    selected: Option<&str>,
    bases: &[String],
    studio: bool,
) -> Result<()> {
    if !suite {
        if selected != Some("") || bases.len() > 1 {
            return Err(
                "Use review --package [--base REV] or review --suite --package NAME".into(),
            );
        }
        return package(root, bases.first().map(String::as_str), studio);
    }
    let mut repos = BTreeMap::new();
    for entry in fs::read_dir(root.canonical_path())? {
        let entry = entry?;
        if entry.file_type()?.is_dir() && entry.path().join(".git").try_exists()? {
            let name = entry.file_name().into_string().map_err(|name| {
                format!(
                    "Expected a UTF-8 repository name: {}",
                    name.as_encoded_bytes().escape_ascii()
                )
            })?;
            if !name.starts_with('.') {
                repos.insert(name, RepositoryRoot::open_absolute(&entry.path())?);
            }
        }
    }
    if repos.is_empty() {
        return Err("Select a suite directory containing Git checkouts".into());
    }
    let mut revisions = BTreeMap::new();
    for base in bases {
        let (name, rev) = base
            .split_once('=')
            .ok_or("Use --base NAME=REV with --suite")?;
        let repo = repos
            .get(name)
            .ok_or_else(|| format!("Unknown package {name}"))?;
        if revisions.insert(name, rev).is_some() {
            return Err(format!("Supply only one baseline for {name}").into());
        }
        commit_id(repo.canonical_path(), rev)?;
    }
    if let Some(name) = selected {
        let repo = repos
            .get(name)
            .ok_or_else(|| format!("Select a package listed by review --suite: {name}"))?;
        if studio {
            return package(repo, revisions.get(name).copied(), true);
        }
    }
    crate::terminal::output(format_args!(
        "{:<24} {:<12} {:>7}  {:<12} Command",
        "Package", "HEAD", "Files", "Review"
    ))?;
    for (name, repo) in repos {
        let path = repo.canonical_path();
        let head = git::head(path)?;
        let count = tracked(path)?.len();
        let status = readiness(&repo)?;
        let base = revisions
            .get(name.as_str())
            .map_or_else(String::new, |rev| format!(" --base {}", quote(rev)));
        let dir = quote(&git::display_path(path).to_string());
        crate::terminal::output(crate::terminal::line(format_args!(
            "{name:<24} {head:.12} {count:>7}  {status:<12} critx-workflow --root {dir} review --package{base} --studio"
        )))?;
    }
    Ok(())
}

#[test]
fn suite_cannot_select_a_parent_checkout() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = RepositoryRoot::open_absolute(dir.path())?;
    fs::create_dir_all(dir.path().join("demo/.git"))?;
    let result = packages(&root, true, Some("../demo"), &[], true);
    assert!(result.is_err_and(|e| e.to_string().contains("Select a package")));
    Ok(())
}
