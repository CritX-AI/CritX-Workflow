//! Purpose-specific disclosure copies and read-only repository privacy checks.
use crate::{RepositoryRoot, ToolingError, validate_relative_path};
use critx_wire::{parse_unique_json, sha256_digest};
use regex::{Regex, RegexBuilder};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    fs,
    io::{Read as _, Write as _},
    net::Ipv4Addr,
    path::{Path, PathBuf},
};

mod scan;
pub use scan::scan_repository;

const MAX_FILE: usize = 4 * 1024 * 1024;
const MAX_TOTAL: usize = 32 * 1024 * 1024;
const MAX_MATCHES: usize = 100_000;

const BUILTINS: [(&str, &str, &str); 6] = [
    (
        "email",
        r"(?i)[a-z0-9.!#$%&'*+=?^_`{|}~-]+@[a-z0-9](?:[a-z0-9.-]*[a-z0-9])?\.[a-z]{2,}",
        "[redacted-email]",
    ),
    (
        "home_path",
        concat!(
            r#"/(?:Users|home)/[^/\s"'<>`,)};]+|"#,
            r#"[A-Za-z]:[\\/]Users[\\/][^\\/\s"'<>`,)};]+|"#,
            r"(?:/private)?/var/folders/[A-Za-z0-9_-]{2}/[A-Za-z0-9_+-]+(?:/[T0C])?|",
            r"/run/user/[0-9]+",
        ),
        "[redacted-home]",
    ),
    (
        "private_ip",
        concat!(
            r"\b(?:10\.[0-9]{1,3}|172\.(?:1[6-9]|2[0-9]|3[01])|192\.168|",
            r"100\.(?:6[4-9]|[7-9][0-9]|1[01][0-9]|12[0-7])|169\.254)(?:\.[0-9]{1,3}){2}\b|",
            r"(?i)\bfe80:(?::|[0-9a-f]{1,4}:)[0-9a-f:]{0,30}(?:%[a-z0-9._-]+)?\b|",
            r"(?i)\bf[cd][0-9a-f]{2}:[0-9a-f:]{2,35}(?:%[a-z0-9._-]+)?\b",
        ),
        "[redacted-ip]",
    ),
    (
        "local_host",
        concat!(
            r"(?i)\b[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?",
            r"(?:\.[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?)*",
            r"\.(?:local|lan|home\.arpa|internal|fritz\.box|ts\.net)\b",
        ),
        "[redacted-host]",
    ),
    (
        "mac_address",
        r"\b(?:[0-9A-Fa-f]{2}:){5}[0-9A-Fa-f]{2}\b",
        "[redacted-mac]",
    ),
    (
        "secret_token",
        concat!(
            r"\b(?:gh[pousr]_[A-Za-z0-9_]{20,}|github_pat_[A-Za-z0-9_]{20,}|",
            r"sk-[A-Za-z0-9_-]{20,}|AKIA[0-9A-Z]{16})\b|-----BEGIN [A-Z0-9 ]*(?:PRIVATE|SECRET) KEY(?: BLOCK)?-----",
        ),
        "[redacted-secret]",
    ),
];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Policy {
    format: String,
    purpose: String,
    builtins: Vec<String>,
    rules: Vec<Rule>,
    files: Vec<Selection>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Rule {
    id: String,
    kind: RuleKind,
    pattern: String,
    replacement: String,
}
#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum RuleKind {
    Literal,
    Regex,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Selection {
    source: PathBuf,
    destination: PathBuf,
}
struct Detector {
    id: String,
    regex: Regex,
    replacement: String,
    builtin: bool,
}

impl Detector {
    // Apply the same boundaries when projecting, checking for residuals and scanning.
    // A caller-defined rule can reuse an unselected builtin's name.
    fn hits<'a>(&'a self, text: &'a str) -> impl Iterator<Item = regex::Match<'a>> {
        self.regex.find_iter(text).filter(move |hit| {
            if !self.builtin {
                return true;
            }
            let before = text.split_at(hit.start()).0;
            let after = text.split_at(hit.end()).1;
            match self.id.as_str() {
                "local_host" => {
                    !before.ends_with(['.', '_'])
                        && !after.starts_with(['-', '('])
                        && !after
                            .strip_prefix('.')
                            .and_then(|s| s.as_bytes().first())
                            .is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_')
                }
                "home_path" => {
                    let value = hit.as_str();
                    value.starts_with("/run/user/")
                        || value.contains("/var/folders/")
                        || !value
                            .rsplit(['/', '\\'])
                            .next()
                            .unwrap_or_default()
                            .starts_with(['$', '%', '{', '*'])
                }
                "private_ip" => {
                    if hit.as_str().contains('.') {
                        hit.as_str().parse::<Ipv4Addr>().is_ok()
                            && !before
                                .strip_suffix('.')
                                .and_then(|s| s.as_bytes().last())
                                .is_some_and(u8::is_ascii_digit)
                            && !after
                                .strip_prefix('.')
                                .and_then(|s| s.as_bytes().first())
                                .is_some_and(u8::is_ascii_digit)
                    } else {
                        hit.as_str()
                            .split('%')
                            .next()
                            .unwrap_or_default()
                            .parse::<std::net::Ipv6Addr>()
                            .is_ok()
                    }
                }
                _ => true,
            }
        })
    }

    fn is_match(&self, text: &str) -> bool {
        self.hits(text).next().is_some()
    }
}
struct Projection {
    destination: PathBuf,
    text: String,
    counts: Vec<usize>,
}

fn reject(reason: &'static str) -> ToolingError {
    ToolingError::InvalidDocument {
        path: "privacy".into(),
        reason,
    }
}
fn io(path: &Path, source: std::io::Error) -> ToolingError {
    ToolingError::Io {
        path: path.to_owned(),
        source,
    }
}
fn read_bounded(
    root: &RepositoryRoot,
    input: &Path,
    limit: usize,
) -> Result<Vec<u8>, ToolingError> {
    let path = root.require_file(input)?;
    let mut bytes = Vec::new();
    fs::File::open(&path)
        .map_err(|e| io(&path, e))?
        .take((limit + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|e| io(&path, e))?;
    if bytes.len() > limit {
        return Err(reject("input exceeds byte limit"));
    }
    Ok(bytes)
}
fn bounded_regex(pattern: &str) -> Result<Regex, ToolingError> {
    if pattern.is_empty() || pattern.len() > 4096 {
        return Err(reject("empty or oversized pattern"));
    }
    let regex = RegexBuilder::new(pattern)
        .size_limit(2 * 1024 * 1024)
        .dfa_size_limit(2 * 1024 * 1024)
        .build()
        .map_err(|_syntax| reject("invalid or oversized regular expression"))?;
    if regex.is_match("") {
        return Err(reject("empty-matching rules are not supported"));
    }
    Ok(regex)
}

fn detector(id: String, pattern: &str, replacement: String) -> Result<Detector, ToolingError> {
    if id.is_empty()
        || id.len() > 64
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        || replacement.is_empty()
        || replacement.len() > 256
    {
        return Err(reject("invalid rule identifier or replacement"));
    }
    Ok(Detector {
        id,
        regex: bounded_regex(pattern)?,
        replacement,
        builtin: false,
    })
}

fn builtin(name: &str) -> Result<Detector, ToolingError> {
    let &(_, pattern, replacement) = BUILTINS
        .iter()
        .find(|(id, _, _)| *id == name)
        .ok_or_else(|| reject("unknown builtin detector"))?;
    Ok(Detector {
        id: name.into(),
        regex: bounded_regex(pattern)?,
        replacement: replacement.into(),
        builtin: true,
    })
}

fn detectors(policy: &Policy) -> Result<Vec<Detector>, ToolingError> {
    if policy.builtins.len() > BUILTINS.len() || policy.rules.len() > 64 {
        return Err(reject("too many detectors"));
    }
    let mut result = Vec::with_capacity(policy.builtins.len() + policy.rules.len());
    for name in &policy.builtins {
        result.push(builtin(name)?);
    }
    for rule in &policy.rules {
        let pattern = match rule.kind {
            RuleKind::Literal => regex::escape(&rule.pattern),
            RuleKind::Regex => rule.pattern.clone(),
        };
        result.push(detector(
            rule.id.clone(),
            &pattern,
            rule.replacement.clone(),
        )?);
    }
    let mut ids = HashSet::new();
    for rule in &result {
        if !ids.insert(rule.id.as_str()) {
            return Err(reject("duplicate detector identifier"));
        }
        if result
            .iter()
            .any(|other| other.is_match(&rule.replacement) || other.is_match(&rule.id))
        {
            return Err(reject(
                "public rule identifiers and replacements must not match a detector",
            ));
        }
    }
    if result
        .iter()
        .any(|rule| rule.is_match("[redacted-overlap]"))
    {
        return Err(reject("rule matches the reserved overlap replacement"));
    }
    Ok(result)
}

// A literal marker in refusal code is distinct from a key with a payload.
fn key_material(after: &str) -> bool {
    let after = after.trim_start_matches([' ', '\t']);
    let Some(rest) = after
        .strip_prefix("\r\n")
        .or_else(|| after.strip_prefix('\n'))
    else {
        return false;
    };
    let line = rest
        .lines()
        .take(4)
        .map(str::trim)
        .find(|candidate| !candidate.is_empty())
        .unwrap_or_default();
    let payload = line.trim_end_matches('=');
    line.split_once(':').is_some_and(|(key, value)| {
        !key.is_empty()
            && key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            && !value.trim().is_empty()
    }) || (line.len() >= 4
        && line.len() - payload.len() <= 2
        && payload
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/')))
}

/// Merge overlapping detections before replacing so a shorter match cannot expose
/// the remainder of a longer match. Offsets in the private map refer to originals.
fn project(
    text: &str,
    rules: &[Detector],
) -> Result<(String, Vec<Value>, Vec<usize>), ToolingError> {
    let mut hits = Vec::new();
    for (rule, detector) in rules.iter().enumerate() {
        for hit in detector.hits(text) {
            if hit.start() == hit.end() {
                return Err(reject("zero-width matches are not supported"));
            }
            if hits.len() == MAX_MATCHES {
                return Err(reject("too many detected spans"));
            }
            let mut end = hit.end();
            if detector.builtin
                && detector.id == "secret_token"
                && hit.as_str().starts_with("-----BEGIN ")
            {
                let after = text.split_at(end).1;
                if key_material(after) {
                    // Removing just the marker would disclose the encoded key.
                    let footer = hit.as_str().replacen("BEGIN", "END", 1);
                    let offset = after
                        .find(&footer)
                        .ok_or_else(|| reject("unterminated secret key"))?;
                    end += offset + footer.len();
                }
            }
            hits.push((hit.start(), end, rule));
        }
    }
    hits.sort_unstable();
    let mut output = String::with_capacity(text.len());
    let mut mappings = Vec::new();
    let mut counts = vec![0; rules.len()];
    let mut cursor = 0;
    let mut i = 0;
    while i < hits.len() {
        let (start, mut end, first) = hits[i];
        let mut members = vec![first];
        i += 1;
        while i < hits.len() && hits[i].0 < end {
            end = end.max(hits[i].1);
            if !members.contains(&hits[i].2) {
                members.push(hits[i].2);
            }
            i += 1;
        }
        let replacement = if members.len() == 1 {
            rules[first].replacement.as_str()
        } else {
            "[redacted-overlap]"
        };
        output.push_str(&text[cursor..start]);
        output.push_str(replacement);
        mappings.push(json!({"original_start":start,"original_end":end,"original":&text[start..end],"replacement":replacement,
            "rule_ids":members.iter().map(|&r| rules[r].id.as_str()).collect::<Vec<_>>() }));
        for member in members {
            counts[member] += 1;
        }
        cursor = end;
    }
    output.push_str(&text[cursor..]);
    if output.len() > MAX_FILE {
        return Err(reject("projected file exceeds byte limit"));
    }
    if rules.iter().any(|rule| rule.is_match(&output)) {
        return Err(reject(
            "projection still matches a configured detector; revise replacement rules",
        ));
    }
    Ok((output, mappings, counts))
}

fn disjoint(a: &Path, b: &Path) -> bool {
    !a.starts_with(b) && !b.starts_with(a)
}
fn create_directory(path: &Path, restricted: bool) -> Result<(), ToolingError> {
    // Parent must already exist: no unexpected directories or writes outside the
    // two explicitly selected new roots. Restrictive permissions precede data.
    #[cfg(unix)]
    let builder = {
        use std::os::unix::fs::DirBuilderExt as _;
        let mut builder = fs::DirBuilder::new();
        if restricted {
            builder.mode(0o700);
        }
        builder
    };
    #[cfg(not(unix))]
    let builder = {
        if restricted {
            return Err(reject(
                "restricted mapping requires owner-only filesystem permissions on this platform",
            ));
        }
        fs::DirBuilder::new()
    };
    builder.create(path).map_err(|e| io(path, e))
}
fn write_new(path: &Path, bytes: &[u8], restricted: bool) -> Result<(), ToolingError> {
    #[cfg(not(unix))]
    if restricted {
        return Err(reject(
            "restricted writes require owner-only filesystem permissions on this platform",
        ));
    }
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    if restricted {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut file = options.open(path).map_err(|e| io(path, e))?;
    file.write_all(bytes).map_err(|e| io(path, e))
}

/// Create a disclosure directory and a SEPARATE restricted accountability directory.
/// This is pseudonymization/redaction assistance, never a claim of anonymization.
pub fn project_files(
    root: &RepositoryRoot,
    input: &Path,
    output: &Path,
    restricted: &Path,
) -> Result<Value, ToolingError> {
    let bytes = read_bounded(root, input, 1024 * 1024)?;
    let value =
        parse_unique_json(&bytes).map_err(|_| reject("malformed policy or duplicate JSON keys"))?;
    let policy: Policy = serde_json::from_value(value)
        .map_err(|_| reject("policy does not match its closed format"))?;
    if !matches!(
        policy.format.as_str(),
        "critx-privacy/hephaestus" | "critx.privacy-policy/1"
    ) || policy.purpose.trim().is_empty()
        || policy.purpose.len() > 512
        || policy.files.is_empty()
        || policy.files.len() > 64
    {
        return Err(reject("invalid format, purpose or file selection"));
    }
    let rules = detectors(&policy)?;
    let unredacted = rules.is_empty();
    if rules.iter().any(|r| r.is_match(&policy.purpose)) {
        return Err(reject("purpose label matches a detector"));
    }
    let public_root = root.resolve(output)?;
    let private_root = root.resolve(restricted)?;
    if !disjoint(&public_root, &private_root) {
        return Err(reject(
            "public and restricted output roots must be disjoint",
        ));
    }
    for path in [&public_root, &private_root] {
        if path.try_exists().map_err(|e| io(path, e))? {
            return Err(reject("output directory already exists"));
        }
        let parent = path
            .parent()
            .ok_or_else(|| reject("output parent is missing"))?;
        if !parent.is_dir() {
            return Err(reject("output parent must already exist"));
        }
    }
    let mut destinations = HashSet::new();
    let mut sources = HashSet::new();
    let mut projections = Vec::with_capacity(policy.files.len());
    let mut private_files = Vec::with_capacity(policy.files.len());
    let mut total = 0;
    for selection in &policy.files {
        validate_relative_path(&selection.destination)?;
        let name = selection
            .destination
            .to_str()
            .ok_or_else(|| reject("destination must be UTF-8"))?;
        if name.len() > 512
            || name == "projection-receipt.json"
            || name.split('/').any(|p| p.starts_with('.'))
            || rules.iter().any(|r| r.is_match(name))
        {
            return Err(reject("unsafe or identifying public destination"));
        }
        if !destinations.insert(selection.destination.clone())
            || !sources.insert(selection.source.clone())
        {
            return Err(reject("duplicate source or destination"));
        }
        for previous in &projections {
            let previous: &Projection = previous;
            if !disjoint(&previous.destination, &selection.destination) {
                return Err(reject("conflicting output paths"));
            }
        }
        let source = root.require_file(&selection.source)?;
        if !disjoint(&source, &public_root) || !disjoint(&source, &private_root) {
            return Err(reject("source overlaps an output"));
        }
        let original = read_bounded(root, &selection.source, MAX_FILE)?;
        total += original.len();
        if total > MAX_TOTAL {
            return Err(reject("selected bytes exceed total limit"));
        }
        let text = std::str::from_utf8(&original)
            .map_err(|_| reject("selected input is not UTF-8 text"))?;
        let (text, mappings, counts) = project(text, &rules)?;
        private_files.push(json!({"source":selection.source,"source_sha256":sha256_digest(&original).to_string(),
            "destination":selection.destination,"projected_sha256":sha256_digest(text.as_bytes()).to_string(),"mappings":mappings}));
        projections.push(Projection {
            destination: selection.destination.clone(),
            text,
            counts,
        });
    }
    let semantics = if unredacted {
        "Unredacted archival copy; no detectors were selected and no redaction was performed. Keep the output and accountability records restricted. No anonymity, acceptance or release authority is established."
    } else {
        "Derived disclosure copy; detector-limited redaction, not anonymization, legal compliance, evidence authentication or release authority. Originals and identity mapping remain restricted."
    };
    let receipt = json!({"format":"critx-privacy-projection/hephaestus","purpose":policy.purpose,
        "semantics":semantics,
        "files":projections.iter().map(|p| json!({"destination":p.destination,"sha256":sha256_digest(p.text.as_bytes()).to_string(),
            "bytes":p.text.len(),"redacted_spans":rules.iter().zip(&p.counts).map(|(r,n)| json!({"rule_id":r.id,"count":n})).collect::<Vec<_>>()})).collect::<Vec<_>>(),
        "domain_acceptance":false,"external_authority":false});
    let accountability = json!({"format":"critx-privacy-accountability/hephaestus","purpose":policy.purpose,
        "classification":"restricted personal data; retain only under the selected purpose, access and retention policy",
        "policy_sha256":sha256_digest(&bytes).to_string(),"files":private_files});
    let receipt_bytes =
        serde_json::to_vec_pretty(&receipt).map_err(|_| reject("cannot encode receipt"))?;
    let accountability_bytes = serde_json::to_vec_pretty(&accountability)
        .map_err(|_| reject("cannot encode accountability map"))?;
    create_directory(&private_root, true)?;
    if let Err(error) = create_directory(&public_root, unredacted) {
        let _ = fs::remove_dir(&private_root);
        return Err(error);
    }
    let result = (|| {
        write_new(
            &private_root.join("accountability.json"),
            &accountability_bytes,
            true,
        )?;
        for projection in &projections {
            let destination = public_root.join(&projection.destination);
            if let Some(parent) = destination.parent() {
                fs::create_dir_all(parent).map_err(|e| io(parent, e))?;
            }
            write_new(&destination, projection.text.as_bytes(), unredacted)?;
        }
        write_new(
            &public_root.join("projection-receipt.json"),
            &receipt_bytes,
            unredacted,
        )?;
        Ok(receipt)
    })();
    if result.is_err() {
        // Both directories were exclusively created by this invocation.
        let _ = fs::remove_dir_all(&public_root);
        let _ = fs::remove_dir_all(&private_root);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use critx_wire::sha256_hex;

    // Construct synthetic positives without making this source a scan finding.
    const SAMPLES: [(&str, &str, &str); 6] = [
        (
            "home_path",
            concat!("/Users/", "realperson_xyz"),
            "[redacted-home]",
        ),
        (
            "email",
            concat!("personal", "@realmail.org"),
            "[redacted-email]",
        ),
        ("private_ip", concat!("192.168.", "42.9"), "[redacted-ip]"),
        (
            "local_host",
            concat!("workstation", ".local"),
            "[redacted-host]",
        ),
        (
            "mac_address",
            concat!("aa:bb:cc:", "dd:ee:ff"),
            "[redacted-mac]",
        ),
        (
            "secret_token",
            concat!("ghp_", "01234567890123456789"),
            "[redacted-secret]",
        ),
    ];

    fn workspace() -> Result<(tempfile::TempDir, RepositoryRoot), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let root = RepositoryRoot::open_absolute(&dir.path().canonicalize()?)?;
        Ok((dir, root))
    }

    #[cfg(unix)]
    #[test]
    fn both_policy_formats_project_all_six_builtins() -> Result<(), Box<dyn std::error::Error>> {
        for format in ["critx-privacy/hephaestus", "critx.privacy-policy/1"] {
            let (dir, root) = workspace()?;
            let original = SAMPLES.map(|(_, value, _)| value).join(" ");
            let expected = SAMPLES.map(|(_, _, replacement)| replacement).join(" ");
            fs::write(dir.path().join("input"), &original)?;
            let policy = json!({
                "format": format, "purpose": "disclosure",
                "builtins": SAMPLES.map(|(id, _, _)| id), "rules": [],
                "files": [{"source": "input", "destination": "copy"}],
            });
            fs::write(dir.path().join("policy"), policy.to_string())?;
            let receipt = project_files(
                &root,
                Path::new("policy"),
                Path::new("out"),
                Path::new("private"),
            )?;
            assert_eq!(fs::read_to_string(dir.path().join("out/copy"))?, expected);
            assert_eq!(fs::read_to_string(dir.path().join("input"))?, original);
            let map = fs::read_to_string(dir.path().join("private/accountability.json"))?;
            for (_, value, _) in SAMPLES {
                assert!(map.contains(value));
                assert!(!receipt.to_string().contains(value));
            }
        }
        Ok(())
    }

    #[test]
    fn builtin_boundaries_apply_to_projection_and_residual_checks()
    -> Result<(), Box<dyn std::error::Error>> {
        let rules = [
            builtin("private_ip")?,
            builtin("local_host")?,
            builtin("home_path")?,
        ];
        let unchanged = "regen.local-executable regen.local_build v10.0.0.1 10.0.0.1.2 1.10.0.0.1 \
                         10.0.256.1 172.15.0.1 172.32.0.1 100.63.0.1 100.128.0.1 192.0.2.1";
        assert_eq!(project(unchanged, &rules)?.0, unchanged);
        for prefix in ["10.0", "172.16", "172.31", "100.64", "100.127", "169.254"] {
            assert_eq!(
                project(&format!("{prefix}.0.255:80"), &rules)?.0,
                "[redacted-ip]:80"
            );
        }
        for prefix in ["fe80", "FC01", "fd12"] {
            assert_eq!(
                project(&format!("[{prefix}::1]"), &rules)?.0,
                "[[redacted-ip]]"
            );
        }
        for tld in [
            "local",
            "lan",
            "home.arpa",
            "internal",
            "fritz.box",
            "ts.net",
        ] {
            assert_eq!(
                project(&format!("lab.node.{tld}/file"), &rules)?.0,
                "[redacted-host]/file"
            );
        }
        for home in [
            "/Users/zoe",
            "/home/alice",
            r"C:\Users\Public",
            "D:/Users/Default",
            concat!("/private/var/folders/", "ab/Example_+-/T"),
            concat!("/var/folders/", "01/Example/C"),
            "/run/user/1000",
        ] {
            assert_eq!(
                project(&format!("'{home}/work.'"), &rules)?.0,
                "'[redacted-home]/work.'"
            );
        }
        Ok(())
    }

    #[test]
    fn scan_reports_exact_locations_and_digests_without_values()
    -> Result<(), Box<dyn std::error::Error>> {
        let (dir, root) = workspace()?;
        let values = SAMPLES.map(|(_, value, _)| value).join(" ");
        let original = format!("header\r\nΩ {values}");
        let file = dir.path().join("notes");
        fs::write(&file, &original)?;
        let report = scan_repository(&root, &[], &[])?;
        assert_eq!(report.get("clean"), Some(&Value::Bool(false)));
        let mut column = 3;
        let mut expected = Vec::new();
        for (rule, value, replacement) in SAMPLES {
            assert!(!report.to_string().contains(value));
            expected.push(json!({
                "path": "notes", "line": 2, "column": column, "rule_id": rule,
                "redacted": replacement, "match_sha256": sha256_hex(value.as_bytes()),
            }));
            column += value.chars().count() + 1;
        }
        assert_eq!(report.get("findings"), Some(&Value::Array(expected)));
        assert_eq!(fs::read_to_string(file)?, original);
        assert_eq!(fs::read_dir(dir.path())?.count(), 1);
        Ok(())
    }

    #[test]
    fn scan_ignores_examples_urls_and_quoted_key_markers() -> Result<(), Box<dyn std::error::Error>>
    {
        let (dir, root) = workspace()?;
        let text = r#"https://psas.scripts.mit.edu/home/books-and-handbooks/
//example.test/x/Users/path/to/resource
https://user:secret@codeload.github.com/a
example@example.test garden+seed@plants.example help@crates.io noreply@github.com docs@rust-lang.org a@critx.ai
bundle@1.2.3.min.css diagram@2x.png
/Users/zoe/work /home/alice C:\Users\runner\work /run/user/1000 /Users/$ACCOUNT C:\Users\%USERNAME%\project
example.local test.local host.local vm.local registry.internal regen.local-executable
.claude/settings.local.json .env.local [source.local] fd01:2a
192.0.2.1 198.51.100.1 203.0.113.1 AKIAIOSFODNN7EXAMPLE
"-----BEGIN PRIVATE KEY-----" "-----BEGIN PGP PRIVATE KEY BLOCK-----""#;
        fs::write(dir.path().join("examples"), text)?;
        fs::write(
            dir.path().join("code.rs"),
            concat!(
                "fn f(el: El) -> bool { el",
                ".local == \"html\" && parsedConfig.fallbackChains",
                ".local.is_empty() && self.local(el) }\n"
            ),
        )?;
        let report = scan_repository(&root, &[], &[])?;
        assert_eq!(report.get("clean"), Some(&Value::Bool(true)));
        assert_eq!(report.get("findings"), Some(&json!([])));
        let real_host = concat!("MacBookPro", ".local");
        let dashed_host = concat!("Himalaya-CachyOS", ".local");
        let real_user = concat!("realperson", "_xyz");
        let real_mail = concat!("personal", "@realmail.org");
        fs::write(
            dir.path().join("leak.rs"),
            format!(
                "const H: &str = \"{real_host}\"; // {dashed_host}\n\
                 // file:///Users/{real_user}/secret.txt\n\
                 // file://localhost/home/{real_user}/secret.txt\n\
                 ///Users/{real_user}/work\n\
                 //{real_mail}\n"
            ),
        )?;
        let leaked = scan_repository(&root, &[], &[])?;
        assert_eq!(leaked.get("clean"), Some(&Value::Bool(false)));
        assert_eq!(
            leaked
                .get("findings")
                .and_then(Value::as_array)
                .map(Vec::len),
            Some(6)
        );
        Ok(())
    }

    #[test]
    fn secret_key_material_stays_out_of_reports_and_disclosures()
    -> Result<(), Box<dyn std::error::Error>> {
        let (dir, root) = workspace()?;
        let rules = [builtin("secret_token")?];
        for (marker, end_marker, line) in [
            (
                concat!("-----BEGIN ", "PRIVATE KEY-----"),
                "-----END PRIVATE KEY-----",
                "QUJDRA==",
            ),
            (
                concat!("-----BEGIN ", "PRIVATE KEY-----"),
                "-----END PRIVATE KEY-----",
                "Proc-Type: 4,ENCRYPTED",
            ),
            (
                concat!("-----BEGIN PGP ", "PRIVATE KEY BLOCK-----"),
                "-----END PGP PRIVATE KEY BLOCK-----",
                "\r\nQUJDRA==",
            ),
        ] {
            let partial = format!("{marker}\r\n{line}\r\n");
            let block = format!("{partial}{end_marker}\n");
            fs::write(dir.path().join("key"), &block)?;
            let report = scan_repository(&root, &[], &[])?;
            assert_eq!(
                report.pointer("/findings/0/rule_id"),
                Some(&json!("secret_token"))
            );
            assert!(!report.to_string().contains(marker));
            assert!(!report.to_string().contains("QUJDRA=="));
            assert_eq!(project(&block, &rules)?.0, "[redacted-secret]\n");
            assert!(project(&partial, &rules).is_err());
        }
        Ok(())
    }

    #[test]
    fn walk_skips_unselected_files_and_honors_both_allow_forms()
    -> Result<(), Box<dyn std::error::Error>> {
        let (dir, root) = workspace()?;
        let host = concat!("desk", ".lan");
        for path in [
            "vendor/a",
            "src/vendor/a",
            "target/a",
            "build/a",
            "skip/a",
            "notes.bak",
            "omit-this",
            "keep/a",
            "keep/b",
        ] {
            let file = dir.path().join(path);
            fs::create_dir_all(file.parent().ok_or("missing parent")?)?;
            fs::write(file, host)?;
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(dir.path().join("vendor"), dir.path().join("link"))?;
        fs::write(dir.path().join("binary"), [0xff])?;
        fs::File::create(dir.path().join("large"))?.set_len(MAX_FILE as u64 + 1)?;
        let excludes = ["skip/".into(), "*.bak".into(), "omit*".into()];
        let report = scan_repository(
            &root,
            &excludes,
            &[format!("^keep/a:{}$", regex::escape(host))],
        )?;
        assert_eq!(report.get("scanned_files"), Some(&json!(2)));
        assert_eq!(report.get("skipped_binary"), Some(&json!(1)));
        assert_eq!(report.get("skipped_large"), Some(&json!(1)));
        assert_eq!(report.pointer("/findings/0/path"), Some(&json!("keep/b")));
        assert!(report.pointer("/findings/1").is_none());
        let allowed = scan_repository(&root, &excludes, &[format!("^{}$", regex::escape(host))])?;
        assert_eq!(allowed.get("clean"), Some(&Value::Bool(true)));
        Ok(())
    }

    #[test]
    fn scan_rejects_bad_filters_and_bounds_its_diagnostics()
    -> Result<(), Box<dyn std::error::Error>> {
        let (dir, root) = workspace()?;
        for pattern in ["", ".*", r"\b", "(", "a{999999}"] {
            assert!(scan_repository(&root, &[], &[pattern.into()]).is_err());
        }
        for pattern in ["", "*", "../out", "/abs", "a*b", "**"] {
            assert!(scan_repository(&root, &[pattern.into()], &[]).is_err());
        }
        let many = vec![String::from("a"); 65];
        assert!(scan_repository(&root, &many, &[]).is_err());
        assert!(scan_repository(&root, &[], &many).is_err());
        let host = concat!("desk", ".lan");
        fs::write(dir.path().join(host), format!("{host}\n").repeat(1001))?;
        let report = scan_repository(&root, &[], &[])?;
        assert_eq!(report.get("truncated"), Some(&Value::Bool(true)));
        assert_eq!(report.pointer("/findings/999/line"), Some(&json!(1000)));
        assert!(report.pointer("/findings/1000").is_none());
        assert!(!report.to_string().contains(host));
        Ok(())
    }

    #[test]
    fn scan_orders_subject_files_by_reported_path() -> Result<(), Box<dyn std::error::Error>> {
        let (dir, root) = workspace()?;
        let (state, _) = workspace()?;
        let root = root.with_overlay(&state.path().canonicalize()?)?;
        let host = concat!("desk", ".lan");
        fs::create_dir(dir.path().join("a"))?;
        for path in ["a/log", "a.txt", host] {
            fs::write(dir.path().join(path), host)?;
        }
        fs::write(state.path().join("a.txt"), "clean")?;
        let report = scan_repository(&root, &[], &[])?;
        let path = |key| report.pointer(key).and_then(Value::as_str);
        assert!(path("/findings/0/path").is_some_and(|s| s.starts_with("[redacted-path-")));
        assert_eq!(path("/findings/1/path"), Some("a.txt"));
        assert_eq!(path("/findings/2/path"), Some("a/log"));
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn empty_detector_selection_preserves_archival_bytes() -> Result<(), Box<dyn std::error::Error>>
    {
        let directory = PathBuf::from(format!(".privacy-unredacted-{}", std::process::id()));
        fs::create_dir(&directory)?;
        struct Cleanup(PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(directory.clone());
        let original = "Synthetic Zoë\r\nContact: example@example.test\r\n";
        fs::write(directory.join("original.txt"), original)?;
        let policy = json!({"format":"critx-privacy/hephaestus","purpose":"internal archival",
            "builtins":[],"rules":[],
            "files":[{"source":"original.txt","destination":"copy.txt"}]});
        fs::write(directory.join("policy.json"), policy.to_string())?;
        let root = RepositoryRoot::open(&directory)?;
        let receipt = project_files(
            &root,
            Path::new("policy.json"),
            Path::new("archive"),
            Path::new("accountability"),
        )?;
        assert_eq!(
            fs::read(directory.join("archive/copy.txt"))?,
            original.as_bytes()
        );
        assert_eq!(
            fs::read(directory.join("original.txt"))?,
            original.as_bytes()
        );
        assert_eq!(receipt["files"][0]["redacted_spans"], json!([]));
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(
                fs::metadata(directory.join("archive"))?
                    .permissions()
                    .mode()
                    & 0o777,
                0o700
            );
            assert_eq!(
                fs::metadata(directory.join("archive/copy.txt"))?
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
        }
        Ok(())
    }

    #[cfg(not(unix))]
    #[test]
    fn project_files_refuses_restricted_output_off_unix() -> Result<(), Box<dyn std::error::Error>>
    {
        let directory = PathBuf::from(format!(".privacy-refusal-{}", std::process::id()));
        fs::create_dir(&directory)?;
        struct Cleanup(PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(directory.clone());
        let original = "Synthetic Zoë\r\nContact: example@example.test\r\n";
        fs::write(directory.join("original.txt"), original)?;
        let policy = json!({"format":"critx-privacy/hephaestus","purpose":"internal archival",
            "builtins":[],"rules":[],
            "files":[{"source":"original.txt","destination":"copy.txt"}]});
        fs::write(directory.join("policy.json"), policy.to_string())?;
        let root = RepositoryRoot::open(&directory)?;
        let error = project_files(
            &root,
            Path::new("policy.json"),
            Path::new("archive"),
            Path::new("accountability"),
        )
        .err()
        .ok_or("restricted projection must fail closed off Unix")?;
        assert_eq!(error.code(), crate::ErrorCode::InvalidDocument);
        // The selected source must remain byte-identical and neither output root
        // may survive the refused invocation.
        assert_eq!(
            fs::read(directory.join("original.txt"))?,
            original.as_bytes()
        );
        assert!(!directory.join("archive").exists());
        assert!(!directory.join("accountability").exists());
        Ok(())
    }

    #[test]
    fn overlapping_rules_remove_the_entire_union() -> Result<(), Box<dyn std::error::Error>> {
        let rules = vec![
            detector("left".into(), "abcd", "[left]".into())?,
            detector("right".into(), "cdef", "[right]".into())?,
        ];
        let (text, mappings, counts) = project("xabcdefy", &rules)?;
        assert_eq!(text, "x[redacted-overlap]y");
        assert_eq!(mappings[0]["original"], "abcdef");
        assert_eq!(counts, vec![1, 1]);
        Ok(())
    }
    #[test]
    fn unicode_offsets_preserve_unmatched_text_and_identity()
    -> Result<(), Box<dyn std::error::Error>> {
        let rules = vec![detector("person".into(), "Zoë", "[person]".into())?];
        let (text, mappings, _) = project("α Zoë Ω", &rules)?;
        assert_eq!(text, "α [person] Ω");
        assert_eq!(mappings[0]["original_start"], 3);
        assert_eq!(mappings[0]["original"], "Zoë");
        Ok(())
    }
    #[test]
    fn adjacent_matches_and_repeat_identity_remain_distinct()
    -> Result<(), Box<dyn std::error::Error>> {
        let rules = vec![detector("id".into(), "XY", "[id]".into())?];
        let (text, mappings, counts) = project("XYXY", &rules)?;
        assert_eq!(text, "[id][id]");
        assert_eq!(mappings[1]["original_start"], 2);
        assert_eq!(counts, vec![2]);
        Ok(())
    }
    #[test]
    fn zero_width_and_new_residual_matches_fail_closed() -> Result<(), Box<dyn std::error::Error>> {
        assert!(detector("empty".into(), ".*", "[empty]".into()).is_err());
        let rules = vec![
            detector("a".into(), "a", "b".into())?,
            detector("b".into(), "b", "c".into())?,
        ];
        assert!(project("a", &rules).is_err());
        Ok(())
    }
    #[test]
    fn output_roots_cannot_contain_each_other() {
        assert!(!disjoint(Path::new("public"), Path::new("public/private")));
        assert!(!disjoint(Path::new("public"), Path::new("public")));
        assert!(disjoint(Path::new("public"), Path::new("restricted")));
    }
    #[cfg(unix)]
    #[test]
    fn disclosure_keeps_original_identity_only_in_restricted_mapping()
    -> Result<(), Box<dyn std::error::Error>> {
        use std::os::unix::fs::PermissionsExt as _;
        let directory = PathBuf::from(format!(".privacy-case-{}", std::process::id()));
        fs::create_dir(&directory)?;
        struct Cleanup(PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(directory.clone());
        let original = "Zoë approved it. Contact zoe@example.test at /Users/zoe/work.";
        fs::write(directory.join("original.txt"), original)?;
        let policy = json!({"format":"critx-privacy/hephaestus","purpose":"public teaching",
            "builtins":["email","home_path"],
            "rules":[{"id":"person","kind":"literal","pattern":"Zoë","replacement":"[subject-A]"}],
            "files":[{"source":"original.txt","destination":"example.txt"}]});
        fs::write(directory.join("policy.json"), policy.to_string())?;
        let root = RepositoryRoot::open(&directory)?;
        let receipt = project_files(
            &root,
            Path::new("policy.json"),
            Path::new("public"),
            Path::new("restricted"),
        )?;
        assert_eq!(
            fs::read_to_string(directory.join("original.txt"))?,
            original
        );
        let disclosed = fs::read_to_string(directory.join("public/example.txt"))?;
        assert_eq!(
            disclosed,
            "[subject-A] approved it. Contact [redacted-email] at [redacted-home]/work."
        );
        assert!(!receipt.to_string().contains("zoe"));
        assert!(!receipt.to_string().contains("original.txt"));
        let mapping_path = directory.join("restricted/accountability.json");
        let map: Value = serde_json::from_slice(&fs::read(&mapping_path)?)?;
        assert_eq!(
            map["files"][0]["source_sha256"],
            sha256_digest(original.as_bytes()).to_string()
        );
        assert_eq!(map["files"][0]["mappings"][0]["original"], "Zoë");
        assert_eq!(
            fs::metadata(&mapping_path)?.permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            fs::metadata(directory.join("restricted"))?
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
        assert!(
            project_files(
                &root,
                Path::new("policy.json"),
                Path::new("public"),
                Path::new("other")
            )
            .is_err()
        );
        assert!(!directory.join("other").exists());
        assert!(
            project_files(
                &root,
                Path::new("policy.json"),
                Path::new("new"),
                Path::new("new/private")
            )
            .is_err()
        );
        assert!(!directory.join("new").exists());
        Ok(())
    }
}
