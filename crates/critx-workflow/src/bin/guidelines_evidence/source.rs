//! Select regular files from a clean export. Only selected originals enter either build.
use super::{ASSESSMENT, CASE, DOUBLE, INDEX, INPUT, RECEIPT, Result};
use critx_wire::{Bytes, Key, Limits, parse_bounded_json_with_budget, read_inventory};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

const PROJECT: &str = "regen.project.json";
const CI: &str = ".github/workflows/ci.yml";
const GAPS: &str = "evidence/gaps.md";

// Keep directories too: empty directories count in a recursive comparison.
pub(super) type Tree = BTreeMap<String, Option<u64>>;

pub(super) fn tree(root: &Path) -> Result<Tree> {
    let limits = Limits::default().artifacts;
    if !root.symlink_metadata()?.is_dir() {
        return Err(format!("expected a directory: {}", root.display()).into());
    }
    let mut entries = Tree::new();
    let mut remaining = limits.max_total_bytes;
    let mut pending = vec![(String::new(), root.to_path_buf())];
    while let Some((dir, path)) = pending.pop() {
        for item in fs::read_dir(path)? {
            let item = item?;
            let name = item
                .file_name()
                .into_string()
                .map_err(|s| format!("non-UTF-8 name: {}", s.display()))?;
            let key = format!("{dir}{name}");
            if entries.len() >= limits.max_files
                || key.len() > limits.max_key_bytes
                || name.len() > limits.max_component_bytes
                || name.eq_ignore_ascii_case(".git")
            {
                return Err(format!("at {key}: omit .git and keep at most {} entries, {} bytes per path and {} per component", limits.max_files, limits.max_key_bytes, limits.max_component_bytes).into());
            }
            Key::parse(&key)?.check_destination()?;
            let meta = item.metadata()?;
            let size = if meta.is_dir() {
                pending.push((format!("{key}/"), item.path()));
                None
            } else if meta.is_file()
                && meta.len() <= limits.max_file_bytes
                && meta.len() <= remaining
            {
                remaining -= meta.len();
                Some(meta.len())
            } else {
                return Err(format!("at {key}: supply a regular file of at most {} bytes; {remaining} bytes remain in the tree budget", limits.max_file_bytes).into());
            };
            entries.insert(key, size);
        }
    }
    Ok(entries)
}

pub(super) struct Sources {
    pub keys: BTreeSet<String>,
    pub version: String,
    pub revision: u64,
    pub prior: Vec<u8>,
}

struct Selection<'a> {
    root: &'a Path,
    files: Tree,
    keys: BTreeSet<String>,
    nodes: usize,
}

impl Selection<'_> {
    fn ci_sources(&mut self) {
        for (key, size) in &self.files {
            if size.is_some()
                && let Some(name) = key.strip_prefix("ci/")
                && (matches!(
                    name,
                    "cert_gate.py" | "nextest.toml" | "verify_sources.py" | "workflow-template.yml"
                ) || matches!(name.rsplit_once('.'), Some((stem, "py")) if stem.starts_with("test_") && !stem.contains('/')))
            {
                self.keys.insert(key.clone());
            }
        }
    }

    fn add(&mut self, name: &str) -> Result<()> {
        if !matches!(self.files.get(name), Some(Some(_)))
            || name == INPUT
            || (name.starts_with("evidence/") && !matches!(name, RECEIPT | GAPS))
        {
            return Err(format!("missing or reserved source: {name:?}").into());
        }
        if !self.keys.contains(name) {
            self.keys.insert(name.to_owned());
        }
        Ok(())
    }

    fn paths(&mut self, value: &Value) -> Result<()> {
        match value {
            Value::String(name) => self.add(name)?,
            Value::Array(items) => {
                for item in items {
                    self.paths(item)?;
                }
            }
            Value::Object(map) => {
                for item in map.values() {
                    self.paths(item)?;
                }
            }
            _ => return Err("expected a file name or collection of file names".into()),
        }
        Ok(())
    }

    fn read(&self, name: &str) -> Result<Vec<u8>> {
        match self.files.get(name) {
            Some(Some(n)) if *n <= Limits::default().json.max_bytes as u64 => {
                Ok(fs::read(super::path_for(self.root, name))?)
            }
            _ => Err(format!("missing or oversized input: {name}").into()),
        }
    }

    fn document(&mut self, name: &str, format: &str) -> Result<Value> {
        self.add(name)?;
        let data = parse_bounded_json_with_budget(
            &self.read(name)?,
            Limits::default().json,
            &mut self.nodes,
        )
        .map_err(|e| format!("{name}: {e}"))?;
        if data.get("format").and_then(Value::as_str) != Some(format) {
            return Err(format!("expected {format} in {name}").into());
        }
        Ok(data)
    }

    fn guide(&mut self) -> Result<()> {
        let project = self.document(PROJECT, "regen.project/2")?;
        if project.get("kind").and_then(Value::as_str) != Some("guide")
            || project.get("output").and_then(Value::as_str) != Some("public")
            || project.get("limits").is_some()
        {
            return Err(
                "use the offline guide project with output public and default limits".into(),
            );
        }
        for field in ["template", "input", "resources"] {
            if let Some(paths) = project.get(field).filter(|v| !v.is_null()) {
                self.paths(paths)?;
            }
        }
        let config = project
            .get("config")
            .and_then(Value::as_str)
            .ok_or("missing guide selection")?;
        let guide = self.document(config, "regen.guide-selection/1")?;
        if guide.get("missing_links").and_then(Value::as_str) == Some("placeholder")
            || guide
                .get("supplementary_roots")
                .and_then(Value::as_array)
                .is_some_and(|a| !a.is_empty())
        {
            return Err("select guide pages explicitly and require resolved links".into());
        }
        for page in guide
            .get("pages")
            .and_then(Value::as_array)
            .ok_or("missing guide pages")?
        {
            self.paths(page.get("source").ok_or("missing page source")?)?;
        }
        if let Some(glossary) = guide.pointer("/glossary/source").filter(|v| !v.is_null()) {
            self.paths(glossary)?;
        }
        // Format and identifier definitions describe the include, not files.
        if let Some(includes) = guide.get("includes") {
            for include in includes
                .as_object()
                .ok_or("expected named guide includes")?
                .values()
            {
                for (field, value) in include.as_object().ok_or("expected an include object")? {
                    match field.as_str() {
                        "source" | "template" | "data" => {
                            if !value.is_null() {
                                self.add(value.as_str().ok_or("expected include path")?)?;
                            }
                        }
                        "format" | "defines" => {}
                        _ => return Err(format!("unknown include field: {field}").into()),
                    }
                }
            }
        }
        // Bind tracked libraries as units, including Sass partials, notices, templates,
        // scripts and component assets not named by the top-level project.
        let mut roots = BTreeSet::new();
        for path in project
            .get("libraries")
            .and_then(Value::as_object)
            .ok_or("missing guide libraries")?
            .values()
        {
            let path = path
                .as_str()
                .ok_or("external guide libraries are not supported")?;
            if path == "evidence"
                || !matches!(self.files.get(path), Some(None))
                || !roots.insert(path)
            {
                return Err(format!("missing or repeated library directory: {path}").into());
            }
            self.document(&format!("{path}/library.json"), "regen.component-library/1")?;
        }
        for (name, size) in &self.files {
            if size.is_none() {
                continue;
            }
            let image = (name.starts_with("docs/") || name.starts_with("chapters/"))
                && matches!(
                    name.rsplit_once('.'),
                    Some((_, "svg" | "png" | "jpg" | "jpeg" | "gif" | "webp"))
                );
            if image
                || name
                    .match_indices('/')
                    .any(|(i, _)| name.get(..i).is_some_and(|p| roots.contains(p)))
            {
                self.keys.insert(name.clone());
            }
        }
        Ok(())
    }
}

fn check_export(files: &Tree) -> Result<()> {
    if files.contains_key(GAPS) && files.contains_key("GAPS.md") {
        return Err("both evidence/gaps.md and GAPS.md exist. Keep only evidence/gaps.md".into());
    }
    for key in files.keys() {
        if matches!(
            key.as_str(),
            "public" | ".regen" | "build" | "target" | ".critx"
        ) || (key.starts_with("evidence/")
            && !matches!(key.as_str(), ASSESSMENT | DOUBLE | RECEIPT | GAPS))
        {
            return Err(format!("unexpected {key}; supply a clean Guidelines export").into());
        }
    }
    Ok(())
}

pub(super) fn select(root: &Path, commit: &str) -> Result<Sources> {
    let limits = Limits::default();
    let files = tree(root)?;
    check_export(&files)?;
    let mut s = Selection {
        root,
        files,
        keys: BTreeSet::new(),
        nodes: limits.json.max_nodes,
    };
    let prior = s.read(CASE)?;
    let inventory = read_inventory(&s.read(INPUT)?, &limits)?;
    for (name, bytes) in [
        (CASE, prior.as_slice()),
        (ASSESSMENT, &s.read(ASSESSMENT)?),
        (DOUBLE, &s.read(DOUBLE)?),
    ] {
        if !inventory.contains(&Bytes::of(Key::parse(name)?, bytes)) {
            return Err(format!("restore the exact previous {name} bound by {INPUT}").into());
        }
    }
    let index = s.document(INDEX, "critx.guidelines/2")?;
    if index.pointer("/checks/policy").and_then(Value::as_str) != Some("cert/policy.json")
        || index
            .pointer("/checks/assurance_case")
            .and_then(Value::as_str)
            != Some(CASE)
    {
        return Err(
            "expected cert/policy.json and assurance-case.json in guidelines.json checks".into(),
        );
    }
    let version = index
        .get("version")
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty() && v.len() <= 128 && !v.contains([',', '\n', '\r']))
        .ok_or("missing or invalid policy version")?
        .to_owned();
    let revision = index
        .pointer("/source/revision")
        .and_then(Value::as_u64)
        .filter(|n| *n > 0)
        .ok_or("invalid source revision")?;
    for field in [
        "/records",
        "/chapters",
        "/release_policy",
        "/profiles",
        "/lints",
        "/checks",
        "/schemas",
        "/upstream/file",
        "/upstream/licence_file",
        "/upstream/decisions",
        "/tailorings",
    ] {
        if let Some(paths) = index.pointer(field) {
            s.paths(paths)?;
        }
    }
    for name in [
        "README.md",
        if s.files.contains_key(GAPS) {
            GAPS
        } else {
            "GAPS.md"
        },
        "LICENSE",
        "NOTICE.md",
        CI,
        "skills/critx-guidelines/SKILL.md",
        "skills/critx-guidelines/NOTICE.md",
        "skills/critx-guidelines/references/checks.md",
        "skills/critx-guidelines/references/lookup.md",
    ] {
        s.add(name)?;
    }
    for optional in [
        ".gitattributes",
        ".githooks/pre-commit",
        ".gitignore",
        "AGENTS.md",
        "cert/baseline-1.2.0-policy.json",
        RECEIPT,
    ] {
        if matches!(s.files.get(optional), Some(Some(_))) {
            s.add(optional)?;
        }
    }
    s.ci_sources();
    check_commit(&s.read("README.md")?, &s.read(CI)?, commit)?;
    s.guide()?;
    Ok(Sources {
        keys: s.keys,
        version,
        revision,
        prior,
    })
}

fn release_tag(pin: &str) -> bool {
    pin.strip_prefix('v')
        .and_then(|v| semver::Version::parse(v).ok())
        .is_some_and(|v| v.pre.is_empty() && v.build.is_empty())
}

fn check_commit(readme: &[u8], ci: &[u8], commit: &str) -> Result<()> {
    const INVALID: &str =
        "supply the full ReGen commit or exact release tag pinned in README.md and the CI checkout";
    let sha = commit.len() == 40
        && commit
            .bytes()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase());
    if !sha && !release_tag(commit) {
        return Err(INVALID.into());
    }

    let readme = std::str::from_utf8(readme)?;
    let parameterized = readme.lines().map(str::trim).any(|line| {
        line.strip_prefix("git -C ../ReGen checkout --detach \"${REGEN_COMMIT:-")
            .and_then(|pin| pin.strip_suffix("}\""))
            .is_some_and(|default| release_tag(default) && (sha || default == commit))
    });
    let direct = readme.lines().map(str::trim).any(|line| {
        line.strip_prefix("git -C ../regen checkout --detach ") == Some(commit)
            || line.strip_prefix("git -C ../ReGen checkout --detach ") == Some(commit)
    });

    let mut ci = std::str::from_utf8(ci)?.lines().map(|line| {
        line.split_once(" #")
            .map_or(line, |(value, _)| value)
            .trim()
    });
    let mut lines = ci.clone();
    if !lines.any(|line| {
        matches!(
            line,
            "repository: CritX-AI/ReGen" | "repository: ${{ github.repository_owner }}/ReGen"
        )
    }) {
        return Err(INVALID.into());
    }
    let pin = lines
        .next()
        .and_then(|line| line.strip_prefix("ref:"))
        .map(str::trim);
    if pin == Some(commit) && (direct || parameterized) {
        return Ok(());
    }
    if parameterized
        && pin == Some("${{ env.REGEN_REF }}")
        && ci.any(|line| {
            line.strip_prefix("REGEN_REF: ${{ inputs.regen_commit ||")
                .and_then(|value| value.strip_suffix("}}"))
                .is_some_and(|fallback| !fallback.trim().is_empty())
        })
    {
        return Ok(());
    }
    Err(INVALID.into())
}

#[test]
fn export_binds_one_gap_file_and_refuses_ambiguous_sources() -> Result<()> {
    let export = tempfile::tempdir()?;
    let root = export.path();
    for dir in [
        "evidence",
        "cert",
        ".github/workflows",
        "skills/critx-guidelines/references",
    ] {
        fs::create_dir_all(root.join(dir))?;
    }
    let mut inventory = super::Inventory {
        entries: Vec::new(),
        format: critx_wire::INVENTORY_FORMAT,
    };
    for key in [CASE, ASSESSMENT, DOUBLE] {
        fs::write(root.join(key), b"{}")?;
        inventory.entries.push(Bytes::of(Key::parse(key)?, b"{}"));
    }
    inventory.bind(root)?;
    for key in [
        "cert/policy.json",
        "LICENSE",
        "NOTICE.md",
        "skills/critx-guidelines/SKILL.md",
        "skills/critx-guidelines/NOTICE.md",
        "skills/critx-guidelines/references/checks.md",
        "skills/critx-guidelines/references/lookup.md",
    ] {
        fs::write(root.join(key), "")?;
    }
    fs::write(
        root.join("README.md"),
        "git -C ../ReGen checkout --detach v2.2.0\n",
    )?;
    fs::write(root.join(CI), "repository: CritX-AI/ReGen\nref: v2.2.0\n")?;
    fs::write(
        root.join(INDEX),
        r#"{"format":"critx.guidelines/2","version":"1.2.0","source":{"revision":1},
        "checks":{"policy":"cert/policy.json","assurance_case":"assurance-case.json"}}"#,
    )?;
    fs::write(
        root.join(PROJECT),
        r#"{"format":"regen.project/2","kind":"guide","output":"public",
        "config":"guide.json","libraries":{}}"#,
    )?;
    fs::write(
        root.join("guide.json"),
        r#"{"format":"regen.guide-selection/1","pages":[]}"#,
    )?;

    let sources = || select(root, "v2.2.0").map(|s| s.keys);
    fs::write(root.join("evidence/gaps.md"), "Current gap")?;
    let keys = sources()?;
    assert!(keys.contains("evidence/gaps.md"));
    assert!(!keys.contains("GAPS.md"));
    fs::write(root.join("GAPS.md"), "Legacy gap")?;
    let error = sources().err().ok_or("accepted both gap files")?;
    assert!(
        error
            .to_string()
            .contains("both evidence/gaps.md and GAPS.md")
    );
    fs::remove_file(root.join("evidence/gaps.md"))?;
    assert!(sources()?.contains("GAPS.md"));
    fs::remove_file(root.join("GAPS.md"))?;
    assert!(sources().is_err());
    Ok(())
}

#[test]
fn ci_sources_retain_the_gate_and_top_level_python_tests() -> Result<()> {
    let export = tempfile::tempdir()?;
    let root = export.path();
    fs::create_dir_all(root.join("ci/test_nested.py"))?;
    let expected = [
        "ci/cert_gate.py",
        "ci/test_verify_sources.py",
        "ci/test_other.py",
        "ci/verify_sources.py",
    ];
    for key in expected.into_iter().chain([
        "ci/test_nested.py/helper.py",
        "ci/test_notes.md",
        "ci/other.py",
    ]) {
        fs::write(root.join(key), "pass\n")?;
    }
    let mut selection = Selection {
        root,
        files: tree(root)?,
        keys: BTreeSet::new(),
        nodes: Limits::default().json.max_nodes,
    };
    selection.ci_sources();
    assert_eq!(selection.keys, expected.map(String::from).into());
    Ok(())
}

#[test]
fn regen_ref_is_exact_in_both_pins() {
    let check = |pin: &str, doc: &str, ci: &str| {
        check_commit(
            format!("git -C ../regen checkout --detach {doc}\n").as_bytes(),
            format!("repository: CritX-AI/ReGen\n  ref: {ci}\n").as_bytes(),
            pin,
        )
    };
    for pin in ["v2.1.1", "v0.0.0", &"ab".repeat(20)] {
        assert!(check(pin, pin, pin).is_ok());
        assert!(check(pin, pin, "v2.1.2").is_err());
        assert!(check(pin, "v2.1.2", pin).is_err());
        assert!(check(pin, pin, &format!("{pin} extra")).is_err());
    }
    for pin in [
        "v2",
        "V2.1.1",
        "2.1.1",
        "v2.01.1",
        "v2.1.1-rc.1",
        "v2.1.1+meta",
        "../v2.1.1",
        "v2.1.1/..",
        &"A".repeat(40),
        &"a".repeat(39),
    ] {
        assert!(check(pin, pin, pin).is_err());
    }
}

#[test]
fn regen_ref_accepts_reviewed_overrides_with_a_release_default() {
    let readme = br#"git -C ../ReGen checkout --detach "${REGEN_COMMIT:-v2.2.0}""#;
    let direct = b"git -C ../ReGen checkout --detach v2.2.0";
    let ci = b"env:
  REGEN_REF: ${{ inputs.regen_commit || 'review/white-rabbit' }}
with:
  repository: ${{ github.repository_owner }}/ReGen
  ref: ${{ env.REGEN_REF }}";
    let sha = "ab".repeat(20);
    for pin in ["v2.2.0", &sha] {
        assert!(check_commit(readme, ci, pin).is_ok());
    }
    for pin in ["v2.2.1", &"A".repeat(40), &"a".repeat(39), &"g".repeat(40)] {
        assert!(check_commit(readme, ci, pin).is_err());
    }
    for default in ["v2.02.0", "v2.2.0-rc.1", "v2.2.0+build", &sha] {
        let doc = format!(r#"git -C ../ReGen checkout --detach "${{REGEN_COMMIT:-{default}}}""#);
        assert!(check_commit(doc.as_bytes(), ci, &sha).is_err());
    }
    let literal = b"repository: CritX-AI/ReGen\n  ref: v2.2.0 # release";
    assert!(check_commit(direct, literal, "v2.2.0").is_ok());
    assert!(check_commit(readme, literal, "v2.2.0").is_ok());
    assert!(check_commit(direct, ci, "v2.2.0").is_err());
    let undeclared = b"repository: CritX-AI/ReGen\n  ref: ${{ env.REGEN_REF }}";
    assert!(check_commit(readme, undeclared, &sha).is_err());
    let incomplete = b"REGEN_REF: ${{ inputs.regen_commit || }}\nrepository: CritX-AI/ReGen\n  ref: ${{ env.REGEN_REF }}";
    assert!(check_commit(readme, incomplete, &sha).is_err());
}
