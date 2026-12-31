//! Read the current working bytes of tracked paths, or walk an unpacked tree.
use super::{BUILTINS, Detector, MAX_FILE, bounded_regex, builtin, reject};
use crate::{RepositoryRoot, ToolingError, lifecycle::git, validate_relative_path, workspace};
use critx_wire::sha256_hex;
use regex::Regex;
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    fs,
    io::{ErrorKind, Read as _},
    path::{Path, PathBuf},
    process::Stdio,
};

const MAX_FILES: usize = 16_384;
const MAX_BYTES: usize = 256 * 1024 * 1024;
const MAX_LIST_BYTES: usize = 16 * 1024 * 1024;
const MAX_FINDINGS: usize = 1_000;
const SKIP_DIRS: &[&str] = &[
    ".git",
    "target",
    "node_modules",
    ".regen",
    "dist",
    "out",
    "public",
    "build",
    "__pycache__",
];

fn validate_exclude(pattern: &str) -> Result<(), ToolingError> {
    if pattern.len() > 4096
        || pattern.trim().is_empty()
        || pattern.chars().any(crate::error::control)
        || pattern == "*"
        || pattern.matches('*').count() > 1
        || (pattern.contains('*') && !pattern.starts_with('*') && !pattern.ends_with('*'))
        || validate_relative_path(Path::new(&pattern.replace('*', "x"))).is_err()
    {
        return Err(reject(
            "expected a relative exclusion with at most one leading or trailing *",
        ));
    }
    Ok(())
}

fn excluded(path: &str, excludes: &[String]) -> bool {
    path.split('/')
        .any(|name| name == "vendor" || name == ".git")
        || excludes.iter().any(|pattern| {
            if let Some(suffix) = pattern.strip_prefix('*') {
                path.ends_with(suffix)
            } else if let Some(prefix) = pattern.strip_suffix('*') {
                path.starts_with(prefix)
            } else {
                Path::new(path).starts_with(pattern)
            }
        })
}

fn tracked(root: &Path) -> Result<Option<Vec<u8>>, ToolingError> {
    if !root
        .join(".git")
        .try_exists()
        .map_err(|_io| reject("cannot inspect Git metadata"))?
    {
        return Ok(None);
    }
    // The shared Git reader sets the working directory, clears Git overrides,
    // suppresses stderr and terminates the child if the reader refuses its output.
    let listing = git::git_input(root, &["ls-files", "-z"], Stdio::null(), |pipe| {
        let mut bytes = Vec::new();
        pipe.take(MAX_LIST_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|_io| reject("cannot read the tracked path list"))?;
        if bytes.len() > MAX_LIST_BYTES {
            return Err(reject("tracked path list exceeds byte limit").into());
        }
        Ok(bytes)
    });
    match listing {
        Ok(bytes) => Ok(Some(bytes)),
        // A missing or unsuccessful Git permits a walk. A refused listing does not.
        Err(error) => match error.downcast::<ToolingError>() {
            Ok(refusal) => Err(*refusal),
            Err(_) => Ok(None),
        },
    }
}

fn paths(root: &Path, excludes: &[String]) -> Result<Vec<PathBuf>, ToolingError> {
    let mut files = BTreeSet::new();
    let mut add = |path: &str| {
        if path.len() > 4096 || validate_relative_path(Path::new(path)).is_err() {
            return Err(reject("invalid repository path"));
        }
        if !excluded(path, excludes) && files.insert(PathBuf::from(path)) && files.len() > MAX_FILES
        {
            return Err(reject("too many files to scan"));
        }
        Ok(())
    };
    if let Some(bytes) = tracked(root)? {
        let names = std::str::from_utf8(&bytes)
            .map_err(|_utf8| reject("expected UTF-8 repository paths"))?;
        if !names.is_empty() && !names.ends_with('\0') {
            return Err(reject("incomplete tracked path list"));
        }
        for path in names.split_terminator('\0') {
            add(path)?;
        }
    } else {
        let mut pending = vec![PathBuf::new()];
        let mut remaining = MAX_LIST_BYTES;
        let failed = |_io: std::io::Error| reject("cannot enumerate repository files");
        while let Some(dir) = pending.pop() {
            for entry in fs::read_dir(root.join(&dir)).map_err(failed)? {
                let entry = entry.map_err(failed)?;
                let path = dir.join(entry.file_name());
                remaining = remaining
                    .checked_sub(path.as_os_str().len() + 1)
                    .ok_or_else(|| reject("repository path list exceeds byte limit"))?;
                let kind = entry.file_type().map_err(failed)?;
                if !kind.is_file() && !kind.is_dir() {
                    continue;
                }
                let relative = workspace::portable_relative(&path)
                    .map_err(|_error| reject("invalid repository path"))?;
                let name = relative
                    .to_str()
                    .ok_or_else(|| reject("expected UTF-8 repository paths"))?;
                if kind.is_file() {
                    add(name)?;
                } else if !SKIP_DIRS.contains(&name.rsplit('/').next().unwrap_or_default())
                    && !excluded(&format!("{name}/"), excludes)
                {
                    pending.push(relative);
                }
            }
        }
    }
    // Path orders components. The report orders the actual slash-separated strings.
    let mut files: Vec<_> = files.into_iter().collect();
    files.sort_unstable_by(|a, b| a.as_os_str().cmp(b.as_os_str()));
    Ok(files)
}

fn third_party_notice_path(path: &str) -> bool {
    path.split('/').any(|segment| {
        matches!(
            segment.to_ascii_lowercase().as_str(),
            "licenses" | "third-party-licenses" | "source-provenance"
        )
    }) || {
        let file = path.rsplit('/').next().unwrap_or(path).to_ascii_uppercase();
        ["LICENSE", "LICENCE", "NOTICE", "AUTHORS", "COPYING"]
            .iter()
            .any(|token| file.contains(token))
    }
}

fn embedded_font_notice(path: &str, text: &str, start: usize) -> bool {
    if !path.to_ascii_lowercase().ends_with(".svg") || !text.contains("SIL Open Font License") {
        return false;
    }
    let window_start = start.saturating_sub(240);
    let window_end = (start + 240).min(text.len());
    text.is_char_boundary(window_start)
        && text.is_char_boundary(window_end)
        && (text[window_start..window_end].contains("Copyright (c)")
            || text[window_start..window_end].contains("All rights reserved."))
}

fn unquoted_code_member_access(path: &str, before: &str, value: &str) -> bool {
    let lower_val = value.to_ascii_lowercase();
    if !matches!(lower_val.rsplit_once('.'), Some((_, "local" | "internal"))) {
        return false;
    }
    let is_code = [".rs", ".ts", ".tsx", ".js", ".mjs", ".cjs", ".py", ".patch"]
        .iter()
        .any(|ext| path.ends_with(ext));
    if !is_code {
        return false;
    }
    let line_before = before.rsplit('\n').next().unwrap_or(before);
    let trimmed = line_before.trim_start();
    if line_before.contains("//")
        || line_before.contains("/*")
        || trimmed.starts_with('*')
        || trimmed.starts_with('#')
    {
        return false;
    }
    let double_quotes = line_before.bytes().filter(|&b| b == b'"').count();
    let backticks = line_before.bytes().filter(|&b| b == b'`').count();
    let single_quoted = matches!(
        path.rsplit('.').next(),
        Some("ts" | "tsx" | "js" | "mjs" | "cjs" | "py")
    ) && line_before.bytes().filter(|&b| b == b'\'').count() % 2 == 1;
    double_quotes % 2 == 0 && backticks % 2 == 0 && !single_quoted
}

fn public_email(value: &str) -> bool {
    let address = value.to_ascii_lowercase();
    let Some((_, domain)) = address.rsplit_once('@') else {
        return false;
    };
    // A package version or Retina scale suffix can look like an email domain.
    let versioned_asset = domain
        .split('.')
        .take(3)
        .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
        && matches!(
            domain.rsplit('.').next(),
            Some("css" | "js" | "mjs" | "map")
        );
    let retina_asset = domain.split_once('.').is_some_and(|(scale, ext)| {
        scale
            .strip_suffix('x')
            .is_some_and(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()))
            && matches!(
                ext,
                "png" | "jpg" | "jpeg" | "webp" | "avif" | "gif" | "svg" | "ico"
            )
    });
    matches!(
        address.as_str(),
        "noreply@github.com" | "help@crates.io" | "a@b.org"
    ) || domain.starts_with("example.")
        || matches!(
            domain.rsplit('.').next(),
            Some("example" | "invalid" | "test")
        )
        || versioned_asset
        || retina_asset
        || matches!(
            domain,
            "critx.ai"
                | "users.noreply.github.com"
                | "apache.org"
                | "opensource.org"
                | "rust-lang.org"
                | "spdx.org"
                | "unicode.org"
                | "ietf.org"
                | "w3.org"
                | "eff.org"
                | "mozilla.org"
                | "gnu.org"
                | "fsf.org"
                | "linux.com"
                | "debian.org"
                | "ubuntu.com"
                | "llvm.org"
        )
        || domain.len() > 253
        || domain.split('.').any(|label| {
            label.is_empty() || label.len() > 63 || label.starts_with('-') || label.ends_with('-')
        })
}

fn example_home(value: &str) -> bool {
    if value.starts_with("/run/user/") || value.contains("/var/folders/") {
        return value == "/run/user/1000";
    }
    let user = value.rsplit(['/', '\\']).next().unwrap_or_default();
    user.chars().count() <= 1
        || user.contains(['{', '#'])
        || matches!(
            user.to_ascii_lowercase().as_str(),
            "you"
                | "user"
                | "users"
                | "runner"
                | "runneradmin"
                | "ubuntu"
                | "debian"
                | "alice"
                | "ada"
                | "bob"
                | "al"
                | "zoe"
                | "josé"
                | "example"
                | "example-person"
                | "dev"
                | "operator"
                | "test"
                | "someone"
                | "smoke"
                | "src"
                | "build"
                | "deps"
                | "debug"
                | "target"
                | "workspace"
                | "home"
                | "hindsight"
                | "postgres"
                | "critx"
                | "public"
                | "default"
                | "<user>"
                | "username"
                | "name"
        )
}

fn ignored(path: &str, text: &str, start: usize, end: usize, rule: &str, value: &str) -> bool {
    let before = text.split_at(start).0;
    let after = text.split_at(end).1;
    match rule {
        "email" => {
            public_email(value)
                || third_party_notice_path(path)
                || embedded_font_notice(path, text, start)
        }
        "home_path" => example_home(value),
        "local_host" => {
            matches!(
                value.to_ascii_lowercase().as_str(),
                "example.local"
                    | "test.local"
                    | "host.local"
                    | "localhost.localdomain"
                    | "vm.local"
                    | "registry.internal"
            ) || (before.ends_with('[') && after.starts_with(']'))
                || unquoted_code_member_access(path, before, value)
        }
        "secret_token" => {
            value == "AKIAIOSFODNN7EXAMPLE"
                || (value.starts_with("-----BEGIN ") && !super::key_material(after))
        }
        // The private IPv4 ranges already exclude all three documentation networks.
        _ => false,
    }
}

struct Scanner {
    rules: Vec<Detector>,
    remote_urls: Regex,
    auth_urls: Regex,
    allows: Vec<Regex>,
}

// Field order gives the public ordering, even when a path needs redaction.
#[derive(Eq, PartialEq, Ord, PartialOrd, Serialize)]
struct Finding<'a> {
    path: String,
    line: usize,
    column: usize,
    rule_id: &'a str,
    redacted: &'a str,
    match_sha256: String,
}

impl Scanner {
    fn new(excludes: &[String], allows: &[String]) -> Result<Self, ToolingError> {
        if excludes.len() > 64 || allows.len() > 64 {
            return Err(reject("too many scan exclusions or allow patterns"));
        }
        for pattern in excludes {
            validate_exclude(pattern)?;
        }
        let mut compiled = Vec::with_capacity(allows.len());
        for pattern in allows {
            let regex = bounded_regex(pattern)?;
            // Word boundaries can match zero bytes even when the empty input fails.
            if regex.find_iter("a a").any(|hit| hit.is_empty()) {
                return Err(reject("zero-width allow patterns are not supported"));
            }
            compiled.push(regex);
        }
        Ok(Self {
            rules: BUILTINS
                .iter()
                .map(|(id, _, _)| builtin(id))
                .collect::<Result<_, _>>()?,
            remote_urls: bounded_regex(
                r#"(?i)(?:https?://|//)[a-z0-9](?:[a-z0-9.-]*[a-z0-9])?(?::[0-9]+)?/[^\s"'<>]*"#,
            )?,
            auth_urls: bounded_regex(
                r#"(?i)https?://[^\s"'<>/@:]+:[^\s"'<>/@]+@[a-z0-9][^\s"'<>]*"#,
            )?,
            allows: compiled,
        })
    }

    fn allowed(&self, path: &str, value: &str) -> Result<bool, ToolingError> {
        if self.allows.is_empty() {
            return Ok(false);
        }
        let qualified = format!("{path}:{value}");
        for regex in &self.allows {
            if let Some(hit) = regex.find(value).or_else(|| regex.find(&qualified)) {
                if hit.is_empty() {
                    return Err(reject("zero-width allow patterns are not supported"));
                }
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Keep only the first remaining matches of each rule plus one to detect truncation.
    fn scan_text<'a>(
        &'a self,
        path: &str,
        text: &str,
        findings: &mut Vec<Finding<'a>>,
    ) -> Result<bool, ToolingError> {
        let remaining = MAX_FINDINGS - findings.len();
        let mut hits = Vec::new();
        for rule in &self.rules {
            let mut count = 0;
            let mut remote_urls = self.remote_urls.find_iter(text).peekable();
            let mut auth_urls = self.auth_urls.find_iter(text).peekable();
            for hit in rule.hits(text) {
                let value = hit.as_str();
                if ignored(path, text, hit.start(), hit.end(), &rule.id, value) {
                    continue;
                }
                if rule.id == "home_path" {
                    while remote_urls
                        .next_if(|url| url.end() <= hit.start())
                        .is_some()
                    {}
                    if remote_urls.peek().is_some_and(|url| {
                        url.start() + 2 <= hit.start()
                            && hit.end() <= url.end()
                            && !text[..url.start()].to_ascii_lowercase().ends_with("file:")
                    }) {
                        continue;
                    }
                } else if rule.id == "email" {
                    while auth_urls.next_if(|url| url.end() <= hit.start()).is_some() {}
                    if auth_urls
                        .peek()
                        .is_some_and(|url| url.start() < hit.start() && hit.end() <= url.end())
                    {
                        continue;
                    }
                }
                if self.allowed(path, value)? {
                    continue;
                }
                hits.push((
                    hit.start(),
                    rule.id.as_str(),
                    value,
                    rule.replacement.as_str(),
                ));
                count += 1;
                if count > remaining {
                    break;
                }
            }
        }
        if hits.is_empty() {
            return Ok(false);
        }
        hits.sort_unstable();
        let truncated = hits.len() > remaining;
        // A filename can itself repeat the value we are withholding.
        let rooted = format!("/{path}");
        let display = if self.rules.iter().any(|rule| rule.is_match(&rooted))
            || hits.iter().any(|(_, _, value, _)| path.contains(*value))
        {
            format!("[redacted-path-{}]", sha256_hex(path.as_bytes()))
        } else {
            path.to_owned()
        };
        let (mut cursor, mut line, mut column) = (0, 1_usize, 1_usize);
        for (start, id, value, replacement) in hits.into_iter().take(remaining) {
            for ch in text
                .get(cursor..start)
                .ok_or_else(|| reject("invalid match position"))?
                .chars()
            {
                if ch == '\n' {
                    line += 1;
                    column = 1;
                } else {
                    column += 1;
                }
            }
            cursor = start;
            findings.push(Finding {
                path: display.clone(),
                line,
                column,
                rule_id: id,
                redacted: replacement,
                match_sha256: sha256_hex(value.as_bytes()).to_string(),
            });
        }
        Ok(truncated)
    }
}

/// Scan tracked working files (or a directory without a usable Git index).
/// Only locations, rule identifiers, replacements and digests leave the scanner.
///
/// # Errors
/// Refuses invalid filters, unreadable inputs and oversized listings or text totals.
pub fn scan_repository(
    root: &RepositoryRoot,
    excludes: &[String],
    allows: &[String],
) -> Result<Value, ToolingError> {
    let scanner = Scanner::new(excludes, allows)?;
    // Resolve only against the subject, even when a library caller attached an overlay.
    let subject = RepositoryRoot::open_absolute(root.canonical_path())
        .map_err(|_error| reject("cannot open repository for scanning"))?;
    let mut findings = Vec::new();
    let mut truncated = false;
    let (mut scanned_files, mut scanned_bytes) = (0_usize, 0_usize);
    let (mut skipped_large, mut skipped_binary) = (0_usize, 0_usize);
    for relative in paths(subject.canonical_path(), excludes)? {
        let path = match subject.resolve(&relative) {
            Ok(path) => path,
            Err(ToolingError::SymlinkRejected { .. }) => continue,
            Err(_) => return Err(reject("cannot resolve a repository path")),
        };
        let metadata = match fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(err) if err.kind() == ErrorKind::NotFound => continue,
            Err(_) => return Err(reject("cannot inspect a repository file")),
        };
        if !metadata.is_file() {
            continue;
        }
        if metadata.len() > MAX_FILE as u64 {
            skipped_large += 1;
            continue;
        }
        let mut bytes = Vec::new();
        fs::File::open(path)
            .and_then(|file| file.take(MAX_FILE as u64 + 1).read_to_end(&mut bytes))
            .map_err(|_io| reject("cannot read a repository file"))?;
        if bytes.len() > MAX_FILE {
            skipped_large += 1;
            continue;
        }
        let Ok(text) = std::str::from_utf8(&bytes) else {
            skipped_binary += 1;
            continue;
        };
        scanned_bytes += bytes.len();
        if scanned_bytes > MAX_BYTES {
            return Err(reject("repository text exceeds scan byte limit"));
        }
        scanned_files += 1;
        let key = relative
            .to_str()
            .ok_or_else(|| reject("expected UTF-8 repository paths"))?;
        if scanner.scan_text(key, text, &mut findings)? {
            truncated = true;
            break;
        }
    }
    findings.sort_unstable();
    Ok(json!({
        "format": "critx.privacy-scan/1", "clean": findings.is_empty(),
        "scanned_files": scanned_files, "scanned_bytes": scanned_bytes,
        "skipped_large": skipped_large, "skipped_binary": skipped_binary,
        "truncated": truncated, "findings": findings,
    }))
}
