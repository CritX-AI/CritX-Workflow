//! One example project's requirement documents as a chain: the files in the formats the
//! project works in, the conversions between them and what ReGen's measure record states
//! for each conversion.
//!
//! `directory` holds the files, a `chain.json` (`critx.example-format-chain/1`) that names
//! them and the steps between them, and one `ReGen` metrics record per step.
//! Nothing is converted or measured here. A record is tied to the exact bytes of the two
//! files of its step before one of its numbers is shown, and every number on the page is
//! either read from a record or the sum of its kind rows where that sum equals the
//! population the record states. The page receives a reduced figure; the files, the records
//! and the coverage explorer's scene are published beside it and reached by reference, so no
//! record is embedded in a page.
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{fmt::Write as _, fs, io::Read, path::Path};

mod highlight;

pub const FORMAT: &str = "critx.example-format-chain/1";
/// Where a project page keeps the chain's files, relative to the project's opening page.
pub const FOLDER: &str = "requirements";
const MAX_FILE: u64 = 2 * 1024 * 1024;
const MAX_RECORD: u64 = 4 * 1024 * 1024;
/// Step members this reader gives a meaning of their own; any other member whose value is
/// the id of a file names a side file of the step.
const STEP_MEMBERS: [&str; 8] = [
    "trace",
    "from",
    "to",
    "label",
    "title",
    "metrics",
    "command",
    "read_back",
];

/// A file published beside a project's pages: its path under the opening page and its bytes.
pub struct Published {
    pub path: String,
    pub bytes: Vec<u8>,
}

#[derive(Debug)]
pub struct File {
    pub id: String,
    pub path: String,
    pub label: String,
    pub role: String,
    pub bytes: Vec<u8>,
    pub sha256: String,
    /// A file that verifies a step and is no artifact of the project: neither shown nor offered.
    pub hidden: bool,
    document: bool,
}

/// What the way back does, as the record grades it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Back {
    Bytes,
    Values,
    Lost,
    Undeclared,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Met,
    Open,
    Unstated,
}
impl State {
    fn word(self) -> &'static str {
        match self {
            Self::Met => "met",
            Self::Open => "open",
            Self::Unstated => "unstated",
        }
    }
}

/// One kind row of a record: the typed values of one kind by what became of them.
#[derive(Clone, Debug, Default)]
pub struct Kind {
    pub kind: String,
    pub total: u64,
    pub carried: u64,
    pub excluded: u64,
    pub consumed: u64,
    pub differing: u64,
    pub unknown: u64,
}

/// What a step's record states. Sums of kind rows are kept in `totals` only where they add
/// up to the population the record states and its carried count.
#[derive(Clone, Debug)]
pub struct Measure {
    pub conversion: String,
    pub unit: String,
    pub carried: u64,
    pub population: u64,
    pub kinds: Vec<Kind>,
    pub totals: Option<Kind>,
    /// Exclusion rules of the conversion that at least one typed value followed.
    pub excluded_rules: Vec<(String, u64)>,
    pub parts: Vec<(&'static str, u64, u64)>,
    pub reconciled: Option<String>,
    pub reconciled_parts: Vec<(String, Option<u64>, Option<u64>)>,
    pub same: Option<(u64, u64)>,
    pub undeclared: Option<u64>,
    pub back: Back,
    pub forward_again: bool,
    pub evidence: Vec<(&'static str, String, &'static str)>,
}

#[derive(Debug)]
pub struct Step {
    pub id: String,
    pub label: String,
    pub title: String,
    pub from: usize,
    pub to: usize,
    pub command: Vec<String>,
    /// Further files the step reads, by the member that names them.
    pub sides: Vec<(String, usize)>,
    pub measure: Measure,
    pub record_path: String,
    pub record: Vec<u8>,
    pub trace: Option<Vec<u8>>,
    trace_links: Option<(u64, u64)>,
}

#[derive(Debug)]
pub struct Chain {
    pub title: String,
    pub files: Vec<File>,
    pub steps: Vec<Step>,
    /// The folder in a checkout that holds the files, where the caller knows it. A step's
    /// command is stated from there.
    pub home: Option<String>,
}

fn parse(bytes: &[u8], what: &str) -> Result<Value> {
    critx_wire::parse_unique_json(bytes)
        .with_context(|| format!("invalid or duplicate-key JSON: {what}"))
}
fn items<'a>(value: &'a Value, key: &str) -> &'a [Value] {
    value
        .get(key)
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}
fn text(value: &Value, what: &str, limit: usize) -> Result<String> {
    let text = value
        .as_str()
        .with_context(|| format!("format chain {what} missing"))?;
    ensure!(
        !text.trim().is_empty()
            && text.chars().count() <= limit
            && !text.chars().any(char::is_control),
        "format chain {what} is empty, oversized or carries controls"
    );
    Ok(text.to_owned())
}
fn identifier(value: &Value, what: &str) -> Result<String> {
    let id = text(value, what, 64)?;
    ensure!(
        id.bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_'),
        "format chain {what} is letters, digits, - and _: {id}"
    );
    Ok(id)
}
fn esc(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 8);
    for character in text.chars() {
        match character {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            '\n' => out.push_str("&#10;"),
            character if character.is_control() => out.push(' '),
            character => out.push(character),
        }
    }
    out
}
/// Digits in groups of three.
pub fn grouped(number: u64) -> String {
    let digits = number.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}
fn slug(label: &str) -> String {
    let mut out = String::new();
    for character in label.chars() {
        if character.is_ascii_alphanumeric() {
            out.push(character.to_ascii_lowercase());
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    let out = out.trim_end_matches('-').to_owned();
    if out.is_empty() {
        "step".to_owned()
    } else {
        out
    }
}
/// The format of a file in a reader's words: short for the figure, long for its detail.
fn format_of(path: &str) -> (&'static str, &'static str) {
    match path
        .rsplit('.')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "reqif" => ("ReqIF", "ReqIF exchange file"),
        "csv" => ("CSV", "Comma-separated table"),
        "tsv" => ("TSV", "Tab-separated table"),
        "xml" => ("XML", "XML document"),
        "html" => ("HTML", "HTML document"),
        "rst" => ("Sphinx-Needs", "reStructuredText with Sphinx-Needs"),
        "sysml" => ("SysML v2", "SysML v2 textual model"),
        "toml" => ("TOML", "TOML file"),
        "json" => ("JSON", "JSON file"),
        "yaml" | "yml" => ("YAML", "YAML file"),
        "md" => ("Markdown", "Markdown file"),
        _ => ("File", "File"),
    }
}
fn role_word(role: &str) -> String {
    match role {
        "input" => "source".to_owned(),
        "output" => "written".to_owned(),
        "configuration" => "configuration".to_owned(),
        "loss" => "loss policy".to_owned(),
        "mapping" => "mapping".to_owned(),
        other => other.replace(['_', '-'], " "),
    }
}
/// The member that names a side file, in a reader's words.
fn side_word(member: &str) -> String {
    match member {
        "loss" => "loss policy".to_owned(),
        "mapping" => "mapping".to_owned(),
        "needs_config" => "Sphinx-Needs configuration".to_owned(),
        other => other.replace(['_', '-'], " "),
    }
}
fn mark(name: &str) -> String {
    let path = match name {
        "met" => "M3 8.5l3.2 3.2L13 4.6",
        "open" => "M8 3.5a4.5 4.5 0 1 0 0 9a4.5 4.5 0 1 0 0-9",
        "bytes" => "M3 5.5h10M10.5 3L13 5.5 10.5 8M13 10.5H3M5.5 8L3 10.5 5.5 13",
        "values" => "M13 11.5H6.5a3 3 0 010-6H12M9.5 3L12 5.5 9.5 8",
        "one-way" => "M3 8h10M9.5 4.5L13 8l-3.5 3.5",
        "return" => "M6 2 2 6l4 4M2 6h8a4 4 0 0 1 4 4v3",
        "file" => "M3 1.5h6l4 4v9H3zM9 1.5v4h4M6 8.5h4M6 11.5h3",
        "download" => "M8 1.5v9M4.5 7 8 10.5 11.5 7M2 10.5v3.5h12v-3.5",
        "layers" => "M1.5 5 8 1.5 14.5 5 8 8.5zM1.5 8 8 11.5 14.5 8M1.5 11 8 14.5 14.5 11",
        "close" => "M3.5 3.5l9 9M12.5 3.5l-9 9",
        _ => "M4 8h8",
    };
    format!(
        r#"<svg class="atlas-mark" viewBox="0 0 16 16" width="16" height="16" aria-hidden="true" focusable="false"><path d="{path}"/></svg>"#
    )
}

fn file_link(file: &File) -> String {
    format!(
        r##"<a href="#chain-file-{}">{}{}</a>"##,
        file.id,
        mark("file"),
        esc(&file.label)
    )
}

fn step_link(step: &Step) -> String {
    format!(
        r##"<a href="#chain-step-{}">{}{}</a>"##,
        step.id,
        mark("one-way"),
        esc(&step.label)
    )
}

impl Measure {
    /// Read one `ReGen` transformation metrics record. Members this page does not show are
    /// left alone, so a record may carry more than is read here.
    pub fn read(record: &Value) -> Result<Self> {
        let metric = |id: &str| {
            items(record, "metrics")
                .iter()
                .find(|metric| metric["id"] == id)
        };
        let share = |id: &str| {
            metric(id).and_then(|metric| Some((metric["value"].as_u64()?, metric["of"].as_u64()?)))
        };
        let coverage = metric("coverage.typed_values").context("step record states no coverage")?;
        let (carried, population) = (
            coverage["value"]
                .as_u64()
                .context("coverage count missing")?,
            coverage["of"].as_u64().context("coverage total missing")?,
        );
        ensure!(
            carried <= population,
            "step record carries more than its source holds"
        );
        let unit = coverage["unit"]
            .as_str()
            .filter(|unit| unit.chars().count() <= 32 && !unit.chars().any(char::is_control))
            .unwrap_or("typed values")
            .to_owned();
        let count = |row: &Value, key: &str| row[key].as_u64().unwrap_or(0);
        let mut rows = items(record, "kinds")
            .iter()
            .filter(|row| {
                row.get("universe")
                    .is_none_or(|universe| universe == "typed_values")
            })
            .peekable();
        let kinds = rows
            .by_ref()
            .take(64)
            .map(|row| {
                Ok(Kind {
                    kind: row["kind"]
                        .as_str()
                        .unwrap_or("kind")
                        .chars()
                        .filter(|character| !character.is_control())
                        .take(64)
                        .collect(),
                    total: count(row, "total"),
                    carried: count(row, "mapped")
                        .checked_add(count(row, "passthrough"))
                        .context("carried count exceeds the record range")?,
                    excluded: count(row, "excluded"),
                    consumed: count(row, "consumed"),
                    differing: count(row, "failed"),
                    unknown: count(row, "unknown"),
                })
            })
            .collect::<Result<Vec<_>>>()?;
        // Never infer a complete population from a prefix or from inconsistent kind rows.
        let mut sum = Kind::default();
        let mut complete = !kinds.is_empty() && rows.peek().is_none();
        let add = |a: u64, b| {
            a.checked_add(b)
                .context("kind counts exceed the record range")
        };
        for row in &kinds {
            let other = add(row.excluded, row.consumed)?;
            let open = add(row.differing, row.unknown)?;
            complete &= add(add(row.carried, other)?, open)? == row.total;
            sum.total = add(sum.total, row.total)?;
            sum.carried = add(sum.carried, row.carried)?;
            sum.excluded = add(sum.excluded, row.excluded)?;
            sum.consumed = add(sum.consumed, row.consumed)?;
            sum.differing = add(sum.differing, row.differing)?;
            sum.unknown = add(sum.unknown, row.unknown)?;
        }
        let totals = (complete && sum.carried == carried && sum.total == population).then_some(sum);
        let excluded_rules: Vec<(String, u64)> = items(record, "rules")
            .iter()
            .filter(|rule| {
                rule["effect"] == "excluded"
                    && rule
                        .get("universe")
                        .is_none_or(|universe| universe == "typed_values")
                    && rule["fired"].as_u64().is_some_and(|fired| fired > 0)
            })
            .map(|rule| {
                let label: String = rule["label"]
                    .as_str()
                    .unwrap_or("rule")
                    .chars()
                    .filter(|character| !character.is_control())
                    .take(64)
                    .collect();
                (
                    label
                        .strip_prefix("excluded: ")
                        .unwrap_or(&label)
                        .to_owned(),
                    rule["fired"].as_u64().unwrap_or(0),
                )
            })
            .collect();
        let parts = [
            ("values", "coverage.scalars"),
            ("names", "coverage.names"),
            ("containers", "coverage.containers"),
        ]
        .into_iter()
        .filter_map(|(word, id)| share(id).map(|(value, of)| (word, value, of)))
        .collect();
        let accounting = metric("accounting.reconciled");
        let reconciled = accounting
            .and_then(|metric| metric["state"].as_str())
            .map(str::to_owned);
        let reconciled_parts = accounting
            .map(|metric| {
                items(metric, "parts")
                    .iter()
                    .take(8)
                    .map(|part| {
                        (
                            part["key"]
                                .as_str()
                                .unwrap_or("")
                                .chars()
                                .filter(|character| !character.is_control())
                                .take(96)
                                .collect::<String>(),
                            part["value"].as_u64(),
                            part["of"].as_u64(),
                        )
                    })
                    .collect()
            })
            .unwrap_or_default();
        let restored =
            metric("roundtrip.source_restored").and_then(|metric| metric["state"].as_str());
        let back = match (
            metric("roundtrip.grade").and_then(|metric| metric["grade"].as_str()),
            restored,
        ) {
            (_, Some(state)) if state != "pass" => Back::Lost,
            (Some("bytes"), _) => Back::Bytes,
            (Some("values"), _) => Back::Values,
            (Some(_), _) => Back::Lost,
            (None, _) => Back::Undeclared,
        };
        let forward_again = metric("roundtrip.target_restored")
            .is_some_and(|metric| metric["state"] == "pass" && metric["relation"] == "bytes");
        let checked = |metric: &Value| match metric["checked_by"].as_str() {
            Some("host") => "measuring host",
            Some("comparator") => "comparison",
            Some("producer") => "the conversion's own records",
            _ => "as declared",
        };
        let relation =
            |metric: &Value| match (metric["state"].as_str(), metric["relation"].as_str()) {
                (Some("pass"), Some("bytes")) => "byte for byte".to_owned(),
                (Some("pass"), _) => "same values".to_owned(),
                (Some(state), _) => state.replace('_', " "),
                (None, _) => "not stated".to_owned(),
            };
        let mut evidence = Vec::new();
        for (label, id) in [
            ("Typed values carried", "coverage.typed_values"),
            (
                "Carried names and values that read the same",
                "fidelity.value",
            ),
            ("Carried typed values of the same class", "fidelity.type"),
            (
                "Carried typed values at the same place",
                "fidelity.structure",
            ),
            ("Carried containers in the same order", "fidelity.order"),
            (
                "Rules of the conversion this file exercised",
                "exercise.rules",
            ),
        ] {
            if let (Some(metric), Some((value, of))) = (metric(id), share(id)) {
                evidence.push((
                    label,
                    format!("{} of {}", grouped(value), grouped(of)),
                    checked(metric),
                ));
            }
        }
        if let Some(metric) = metric("exercise.undeclared")
            && let Some(value) = metric["value"].as_u64()
        {
            evidence.push((
                "Pairs of kinds outside the declared rules",
                grouped(value),
                checked(metric),
            ));
        }
        for (label, id) in [
            (
                "Source restored by the way back",
                "roundtrip.source_restored",
            ),
            (
                "Output restored by converting forward again",
                "roundtrip.target_restored",
            ),
        ] {
            if let Some(metric) = metric(id) {
                evidence.push((label, relation(metric), checked(metric)));
            }
        }
        Ok(Self {
            conversion: record["conversion"]
                .as_str()
                .unwrap_or("")
                .chars()
                .filter(|character| !character.is_control())
                .take(64)
                .collect(),
            unit,
            carried,
            population,
            kinds,
            totals,
            excluded_rules,
            parts,
            reconciled,
            reconciled_parts,
            same: share("fidelity.value"),
            undeclared: metric("exercise.undeclared").and_then(|metric| metric["value"].as_u64()),
            back,
            forward_again,
            evidence,
        })
    }
    fn open_rows(&self) -> impl Iterator<Item = &Kind> {
        self.kinds
            .iter()
            .filter(|row| row.differing > 0 || row.unknown > 0)
    }
    /// Differing and unestablished values, only for a reconciled population.
    pub fn open(&self) -> Option<u64> {
        self.totals
            .as_ref()
            .map(|totals| totals.differing + totals.unknown)
    }
    /// Every typed value of the source is carried or left out under a declared policy, and
    /// the recorded units reconcile with a second reading of the source.
    pub fn accounted(&self) -> State {
        if self.reconciled.as_deref() == Some("pass") && self.open() == Some(0) {
            State::Met
        } else {
            State::Open
        }
    }
    pub fn same(&self) -> State {
        match self.same {
            Some((value, of)) if of > 0 && value == of => State::Met,
            Some((_, of)) if of > 0 => State::Open,
            _ => State::Unstated,
        }
    }
    pub fn declared(&self) -> State {
        match self.undeclared {
            Some(0) => State::Met,
            Some(_) => State::Open,
            None => State::Unstated,
        }
    }
    pub fn returns(&self) -> State {
        match self.back {
            Back::Bytes | Back::Values => State::Met,
            Back::Lost => State::Open,
            Back::Undeclared => State::Unstated,
        }
    }
    fn back_words(&self) -> (&'static str, &'static str, &'static str) {
        match self.back {
            Back::Bytes => ("bytes", "returns byte for byte", "byte for byte"),
            Back::Values => (
                "values",
                "returns the values",
                "same values, another spelling",
            ),
            Back::Lost => ("open", "does not return", "source not restored"),
            Back::Undeclared => ("one-way", "one-way", "none declared"),
        }
    }
}

/// Read a project's chain. Without a `chain.json` the project has none.
pub fn load(directory: &Path) -> Result<Option<Chain>> {
    let read = |name: &str, limit: u64| -> Result<Vec<u8>> {
        ensure!(
            regen_core::portable_path(name) && name.len() <= 256,
            "unsafe format-chain path: {name}"
        );
        let mut current = directory.to_path_buf();
        for part in name.split('/') {
            current.push(part);
            ensure!(
                !fs::symlink_metadata(&current)
                    .with_context(|| format!("missing format-chain file: {name}"))?
                    .file_type()
                    .is_symlink(),
                "format-chain symlinks are not admitted: {name}"
            );
        }
        let metadata = fs::metadata(&current)?;
        ensure!(
            metadata.is_file() && metadata.len() <= limit,
            "format-chain file is not a bounded file: {name}"
        );
        let mut bytes = Vec::with_capacity(metadata.len() as usize);
        fs::File::open(current)?
            .take(limit + 1)
            .read_to_end(&mut bytes)?;
        ensure!(
            bytes.len() as u64 <= limit,
            "format-chain file grew beyond its bound: {name}"
        );
        Ok(bytes)
    };
    if !directory.join("chain.json").is_file() {
        return Ok(None);
    }
    let chain = parse(&read("chain.json", MAX_FILE)?, "chain.json")?;
    ensure!(chain["format"] == FORMAT, "unsupported format chain");
    ensure!(
        items(&chain, "files").len() <= 32 && items(&chain, "steps").len() <= 12,
        "format chain exceeds the file or step limit"
    );
    let mut files: Vec<File> = Vec::new();
    for file in items(&chain, "files") {
        let (id, path) = (
            identifier(&file["id"], "file id")?,
            text(&file["path"], "file path", 256)?,
        );
        ensure!(
            files
                .iter()
                .all(|known| known.id != id && known.path != path),
            "format chain names a file twice: {id}"
        );
        let bytes = read(&path, MAX_FILE)?;
        ensure!(
            std::str::from_utf8(&bytes).is_ok(),
            "format-chain file must be UTF-8 text: {path}"
        );
        let role = text(&file["role"], "file role", 24)?;
        ensure!(
            role.bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte == b'-' || byte == b'_'),
            "format chain file role is a lower-case word: {role}"
        );
        let label = text(file.get("label").unwrap_or(&file["path"]), "file label", 80)?;
        files.push(File {
            id,
            path,
            label,
            hidden: matches!(role.as_str(), "read-back" | "read_back"),
            role,
            sha256: regen_core::sha256(&bytes),
            bytes,
            document: false,
        });
    }
    let find = |files: &[File], value: &Value, what: &str| -> Result<usize> {
        let id = identifier(value, what)?;
        files
            .iter()
            .position(|file| file.id == id)
            .with_context(|| format!("format chain {what} names no file: {id}"))
    };
    let explore = chain.get("explore");
    let mut steps: Vec<Step> = Vec::new();
    for step in items(&chain, "steps") {
        let (from, to) = (
            find(&files, &step["from"], "step source")?,
            find(&files, &step["to"], "step target")?,
        );
        ensure!(from != to, "a step leads from one file to another");
        let label = text(&step["label"], "step label", 14)?;
        let title = text(
            step.get("title").unwrap_or(&step["label"]),
            "step title",
            80,
        )?;
        let record_path = text(&step["metrics"], "step record", 256)?;
        let record_bytes = read(&record_path, MAX_RECORD)?;
        let record = parse(&record_bytes, "step metrics")?;
        let trace_format = match record.get("format").and_then(Value::as_str) {
            Some("regen.transformation-metrics/1") => "regen.element-trace/1",
            Some("regen.transformation-metrics/2") => "regen.element-trace/2",
            _ => bail!("unsupported step metrics format"),
        };
        ensure!(
            record["disposition"] == "completed",
            "step record {label} does not describe a completed conversion"
        );
        let source = items(&record, "inputs")
            .iter()
            .find(|input| input["role"] == "source")
            .context("step record names no source")?;
        ensure!(
            source["sha256"].as_str() == Some(files[from].sha256.as_str())
                && record["output"]["sha256"].as_str() == Some(files[to].sha256.as_str()),
            "step record {} to {} describes other bytes than the files beside it",
            files[from].id,
            files[to].id
        );
        let command: Vec<String> = match step.get("command") {
            None => Vec::new(),
            Some(Value::String(_)) => vec![text(&step["command"], "step command", 600)?],
            Some(Value::Array(lines)) => {
                ensure!(lines.len() <= 8, "a step command has at most eight lines");
                lines
                    .iter()
                    .map(|line| text(line, "step command", 600))
                    .collect::<Result<_>>()?
            }
            Some(_) => bail!("a step command is a line or a list of lines"),
        };
        if let Some(read_back) = step.get("read_back") {
            let file = find(&files, read_back, "step read-back")?;
            files[file].hidden = true;
        }
        let mut sides = Vec::new();
        for (member, value) in step.as_object().context("a step is an object")? {
            if STEP_MEMBERS.contains(&member.as_str())
                || member.chars().count() > 32
                || member.chars().any(char::is_control)
            {
                continue;
            }
            if let Some(id) = value.as_str()
                && let Some(file) = files.iter().position(|file| file.id == id)
                && file != from
                && file != to
            {
                sides.push((member.clone(), file));
            }
        }
        sides.sort();
        let measure = Measure::read(&record)?;
        // The coverage explorer opens on the trace of the step whose record the chain names for it.
        let mut trace_links = None;
        let trace = match step.get("trace").or_else(|| {
            explore
                .filter(|explore| explore["metrics"] == step["metrics"])
                .and_then(|explore| explore.get("trace"))
        }) {
            Some(path) => {
                let bytes = read(&text(path, "trace path", 256)?, MAX_RECORD)?;
                let trace = parse(&bytes, "element trace")?;
                ensure!(
                    trace.get("format").and_then(Value::as_str) == Some(trace_format),
                    "the trace and metrics must use the same ReGen revision"
                );
                let layer = |id: &str| {
                    items(&trace, "layers")
                        .iter()
                        .find(|layer| layer["id"] == id)
                        .and_then(|layer| layer["artifact"]["sha256"].as_str())
                };
                ensure!(
                    layer("input") == Some(files[from].sha256.as_str())
                        && layer("output") == Some(files[to].sha256.as_str()),
                    "the trace of {label} describes other bytes than the files beside it"
                );
                if trace_format == "regen.element-trace/2" {
                    let [edge] = items(&trace, "steps") else {
                        bail!("a direct conversion needs one trace step");
                    };
                    ensure!(
                        edge.pointer("/scope/measured").and_then(Value::as_u64)
                            == Some(measure.population)
                            && edge.pointer("/totals/carried").and_then(Value::as_u64)
                                == Some(measure.carried),
                        "the trace of {label} counts a different population"
                    );
                }
                if let (Some(listed), Some(total)) = (
                    trace
                        .pointer("/listing/links_listed")
                        .and_then(Value::as_u64),
                    trace
                        .pointer("/listing/links_total")
                        .and_then(Value::as_u64),
                ) {
                    ensure!(
                        listed <= total,
                        "the trace of {label} lists more links than it counts"
                    );
                    trace_links = Some((listed, total));
                }
                Some(bytes)
            }
            None => None,
        };
        let base = slug(&label);
        let mut id = base.clone();
        let mut suffix = steps.len() + 1;
        while steps.iter().any(|known| known.id == id) {
            id = format!("{base}-{suffix}");
            suffix += 1;
        }
        steps.push(Step {
            id,
            label,
            title,
            from,
            to,
            command,
            sides,
            measure,
            record_path,
            record: record_bytes,
            trace,
            trace_links,
        });
    }
    ensure!(
        (1..=12).contains(&steps.len()),
        "a format chain holds one to twelve steps"
    );
    // A hidden file is no artifact of the project: no step reads or writes it here, and a
    // command line that names it is its own verification, not the step.
    for step in &mut steps {
        ensure!(
            !files[step.from].hidden && !files[step.to].hidden,
            "a step reads and writes files the page shows"
        );
        step.sides.retain(|(_, file)| !files[*file].hidden);
        step.command.retain(|line| {
            !files
                .iter()
                .any(|file| file.hidden && line.contains(&file.path))
        });
    }
    ensure!(
        (2..=32).contains(&files.iter().filter(|file| !file.hidden).count()),
        "a format chain shows two to thirty-two files"
    );
    for step in &steps {
        files[step.from].document = true;
        files[step.to].document = true;
    }
    for file in &mut files {
        if !file.hidden && matches!(file.role.as_str(), "input" | "output") {
            file.document = true;
        }
    }
    // The conversion relation must be acyclic, independently of the drawing.
    let mut pending = [false; 32];
    for step in &steps {
        *pending.get_mut(step.to).context("missing step target")? = true;
    }
    while pending.contains(&true) {
        let mut next = [false; 32];
        for step in &steps {
            if *pending.get(step.from).context("missing step source")? {
                *next.get_mut(step.to).context("missing step target")? = true;
            }
        }
        ensure!(next != pending, "the steps of a format chain form no cycle");
        pending = next;
    }
    Ok(Some(Chain {
        title: text(&chain["title"], "title", 120)?,
        files,
        steps,
        home: None,
    }))
}

impl Chain {
    fn shown(&self) -> impl Iterator<Item = &File> {
        self.files.iter().filter(|file| !file.hidden)
    }
    fn href(file: &File) -> String {
        format!("{FOLDER}/{}.txt", file.path)
    }
    fn basename(file: &File) -> &str {
        file.path.rsplit('/').next().unwrap_or(&file.path)
    }
    fn host(step: &Step) -> String {
        format!("chain-coverage-{}", step.id)
    }
    fn scene_path(step: &Step) -> String {
        format!("{FOLDER}/{}.coverage.js", step.id)
    }

    /// The shown files of the chain for a list: label, path under the opening page and
    /// SHA-256.
    pub fn documents(&self) -> Vec<(&str, String, &str)> {
        self.shown()
            .map(|file| (file.label.as_str(), Self::href(file), file.sha256.as_str()))
            .collect()
    }
    /// The labels of the requirement documents themselves: the files a step reads or writes.
    pub fn requirement_documents(&self) -> Vec<&str> {
        self.shown()
            .filter(|file| file.document)
            .map(|file| file.label.as_str())
            .collect()
    }

    /// Everything the page reaches by reference: each shown file as plain text, each step's
    /// measure record and, for a traced step, the coverage explorer's scene as a script the
    /// page loads on request.
    pub fn published(&self) -> Result<Vec<Published>> {
        let mut out: Vec<Published> = self
            .shown()
            .map(|file| Published {
                path: Self::href(file),
                bytes: file.bytes.clone(),
            })
            .collect();
        for step in &self.steps {
            let path = format!("{FOLDER}/{}", step.record_path);
            if !out.iter().any(|known| known.path == path) {
                out.push(Published {
                    path,
                    bytes: step.record.clone(),
                });
            }
            if let Some(trace) = &step.trace {
                out.push(Published {
                    path: Self::scene_path(step),
                    bytes: self.scene(step, trace)?,
                });
            }
        }
        let mut seen = std::collections::BTreeSet::new();
        for file in &out {
            ensure!(
                seen.insert(file.path.to_ascii_lowercase()),
                "format chain publishes one path twice: {}",
                file.path
            );
        }
        Ok(out)
    }

    /// The coverage explorer's scene of one traced step, in the file names of the project.
    /// ReGen's loader fills it from the two records; this adapter adds no count to it, so
    /// the count on the step is the trace's own carried share, the one the figure states.
    fn scene(&self, step: &Step, trace: &[u8]) -> Result<Vec<u8>> {
        use regen_render::explorer::{self, Check, Outcome, Reversible};
        let record = parse(&step.record, "step metrics")?;
        let view = record["id"].as_str().unwrap_or("convert").to_owned();
        let measure = &step.measure;
        let check = Check {
            view: view.clone(),
            outcome: if measure.accounted() == State::Met {
                Outcome::Held
            } else {
                Outcome::Failed
            },
            title: "Every value accounted for".to_owned(),
            summary: self.account(step),
            reversible: match measure.back {
                Back::Bytes => Some(Reversible::Bytes),
                Back::Values => Some(Reversible::Values),
                Back::Lost => Some(Reversible::None),
                Back::Undeclared => None,
            },
        };
        let mut scene = explorer::from_records(Some(trace), Some(&step.record), &[check])?
            .context("the trace holds nothing the explorer can draw")?;
        scene.title = step.title.clone();
        for layer in &mut scene.layers {
            match layer.id.as_str() {
                "input" => layer.label = self.files[step.from].label.clone(),
                "output" => layer.label = self.files[step.to].label.clone(),
                _ => {}
            }
        }
        for drawn in &mut scene.steps {
            if drawn.id == view {
                drawn.label = step.label.clone();
            }
        }
        scene.validate()?;
        Ok(format!(
            "window.critxCoverage&&window.critxCoverage({},{});\n",
            serde_json::to_string(&Self::host(step))?,
            serde_json::to_string(&scene.embedded()?)?
        )
        .into_bytes())
    }

    /// One sentence for what became of the source's typed values, in the record's own terms.
    fn account(&self, step: &Step) -> String {
        let measure = &step.measure;
        match &measure.totals {
            Some(totals) => {
                let mut parts = vec![
                    format!("{} carried", grouped(totals.carried)),
                    format!(
                        "{} left out under a declared policy",
                        grouped(totals.excluded)
                    ),
                ];
                if totals.consumed > 0 {
                    parts.push(format!(
                        "{} read to decide and not written",
                        grouped(totals.consumed)
                    ));
                }
                parts.push(format!("{} differing", grouped(totals.differing)));
                parts.push(format!("{} not established", grouped(totals.unknown)));
                format!(
                    "Of {} {} in {}: {}.",
                    grouped(measure.population),
                    measure.unit,
                    self.files[step.from].label,
                    parts.join(", ")
                )
            }
            None => format!(
                "{} of {} {} of {} are carried.",
                grouped(measure.carried),
                grouped(measure.population),
                measure.unit,
                self.files[step.from].label
            ),
        }
    }

    fn bar(totals: &Kind) -> String {
        let mut out = String::from("<span class=\"atlas-chain__bar\" aria-hidden=\"true\">");
        for (part, count) in [
            ("carried", totals.carried),
            ("policy", totals.excluded + totals.consumed),
            ("differing", totals.differing),
            ("unknown", totals.unknown),
        ] {
            if count > 0 {
                let _ = write!(
                    out,
                    "<i data-part=\"{part}\" style=\"flex-grow:{count}\"></i>"
                );
            }
        }
        out.push_str("</span>");
        out
    }

    // ReGen's view heading holds 60 characters; a longer title or a set of
    // views needs its own section heading outside the book.
    fn own_heading(&self) -> bool {
        self.steps.len() > 4 || self.title.chars().count() > 60
    }

    /// Each edge describes one measured conversion. Configuration and policy files
    /// are linked inputs of its detail, not extra conversion endpoints.
    fn figure(&self, palette: Option<Value>) -> Result<String> {
        // Four steps have at most eight endpoints, within ReGen's nine-node view.
        // Keep larger chains in one book, with the original steps in source order.
        let mut views = Vec::new();
        for (index, steps) in self.steps.chunks(4).enumerate() {
            let nodes: Vec<_> = self.files.iter().enumerate()
                .filter(|(i, _)| steps.iter().any(|step| step.from == *i || step.to == *i))
                .map(|(_, file)| {
                    let role = if file.role == "input" { "input" } else { "store" };
                    json!({"id": file.id, "label": file.label,
                        "description": format!("{}, {} bytes.", format_of(&file.path).1, grouped(file.bytes.len() as u64)),
                        "data": {"kind": "component", "role": role}})
                }).collect();
            let edges = steps
                .iter()
                .map(|step| -> Result<Value> {
                    let from = self.files.get(step.from).context("missing step source")?;
                    let to = self.files.get(step.to).context("missing step target")?;
                    let measure = &step.measure;
                    let check = match (measure.accounted(), measure.open()) {
                        (State::Met, _) => "all values accounted for".to_owned(),
                        (_, Some(n)) if n > 0 => format!("{} open", grouped(n)),
                        _ => "accounting open".to_owned(),
                    };
                    let description = format!(
                        "{} of {} {} carried{}; {check}; {}.",
                        grouped(measure.carried),
                        grouped(measure.population),
                        measure.unit,
                        balance(measure),
                        measure.back_words().1
                    );
                    Ok(json!({"id": step.id, "from": from.id, "to": to.id,
                        "label": step.label, "description": description}))
                })
                .collect::<Result<Vec<_>>>()?;
            let title = if self.own_heading() {
                format!(
                    "Conversions {} to {}",
                    index * 4 + 1,
                    index * 4 + steps.len()
                )
            } else {
                self.title.clone()
            };
            views.push(json!({"id": format!("steps-{index}"), "title": title,
                "description": "Select a file to download its source or a conversion to inspect the counts and loss policy. Open the conversion details for the element trace where available.",
                "layout": {"kind": "architecture", "direction": "right"}, "size": "fit",
                "nodes": nodes, "edges": edges}));
        }
        let mut book = json!({"format": "regen.diagram/1", "id": "requirements",
            "interactive": true,
            "title": self.title, "root": "steps-0", "views": views,
            "description": "The counts describe format elements, not satisfied requirements."});
        if let Some(palette) = palette {
            book.as_object_mut()
                .context("expected a diagram book")?
                .insert("palette".into(), palette);
        }
        let bytes = regen_render::diagram::render_fragment_at(
            &serde_json::to_vec(&book)?,
            "doc-chain",
            None,
            &regen_render::viewport::Context::default(),
            if self.own_heading() { 2 } else { 1 },
            &regen_core::contracts::Limits::bounded(),
            &regen_core::NeverCancel,
        )?;
        Ok(String::from_utf8(bytes)?)
    }

    fn check_row(out: &mut String, state: State, icon: &str, name: &str, value: &str) {
        let _ = write!(
            out,
            "<li data-state=\"{}\">{}<span class=\"atlas-chain__check-name\">{}</span><span class=\"atlas-chain__check-value\">{}</span><span class=\"atlas-sr\">{}</span></li>",
            state.word(),
            mark(icon),
            name,
            value,
            match state {
                State::Met => "Met",
                State::Open => "Open",
                State::Unstated => "",
            }
        );
    }

    fn step_detail(&self, step: &Step, engineer: bool, assessor: bool) -> String {
        let lens = |name: &str| {
            if engineer && assessor {
                format!(" data-lens-view=\"{name}\"")
            } else {
                String::new()
            }
        };
        let (measure, from, to) = (&step.measure, &self.files[step.from], &self.files[step.to]);
        let mut out = String::new();
        let _ = write!(
            out,
            r#"<article class="atlas-chain__detail" id="chain-step-{}" data-chain-detail data-kind="step"><h3 tabindex="-1"><span class="atlas-chain__name">{}: </span>{}</h3>"#,
            step.id,
            esc(&step.label),
            esc(&step.title)
        );
        let _ = write!(
            out,
            r#"<p class="atlas-chain__route">{}<span aria-hidden="true">{}</span><span class="atlas-sr">into</span>{}</p>"#,
            file_link(from),
            mark("one-way"),
            file_link(to)
        );
        // The one way on from a step, where its trace exists. It stays hidden without script.
        if step.trace.is_some() {
            let _ = write!(
                out,
                "<p class=\"atlas-chain__actions\"><button type=\"button\" class=\"atlas-action\" data-chain-explore=\"{}\" hidden>{}Explore coverage</button><span class=\"atlas-chain__status\" role=\"status\"></span></p>",
                Self::host(step),
                mark("layers")
            );
            if let Some((listed, total)) = step.trace_links {
                let _ = write!(
                    out,
                    "<p class=\"atlas-chain__note\">The element trace lists {} of {} links. The counts below come from the conversion’s measure record.</p>",
                    grouped(listed),
                    grouped(total)
                );
            }
        }
        // The checks, each with the count the record gives it.
        out.push_str("<ul class=\"atlas-chain__checks\">");
        let accounted = measure.accounted();
        let value = match (accounted, measure.open()) {
            (State::Met, _) => format!("all {}", grouped(measure.population)),
            (_, Some(open)) if open > 0 => {
                format!("{} of {} open", grouped(open), grouped(measure.population))
            }
            _ => "open".to_owned(),
        };
        Self::check_row(
            &mut out,
            accounted,
            if accounted == State::Met {
                "met"
            } else {
                "open"
            },
            "Every value accounted for",
            &value,
        );
        let same = measure.same();
        Self::check_row(
            &mut out,
            same,
            match same {
                State::Met => "met",
                State::Open => "open",
                State::Unstated => "none",
            },
            "Carried values read the same",
            &measure.same.map_or_else(
                || "not compared".to_owned(),
                |(value, of)| format!("{} of {}", grouped(value), grouped(of)),
            ),
        );
        let declared = measure.declared();
        Self::check_row(
            &mut out,
            declared,
            match declared {
                State::Met => "met",
                State::Open => "open",
                State::Unstated => "none",
            },
            "Every rule declared",
            &match measure.undeclared {
                Some(0) => "no pair of kinds outside the rules".to_owned(),
                Some(count) => format!("{} pairs of kinds outside the rules", grouped(count)),
                None => "not stated".to_owned(),
            },
        );
        let (back_mark, _, back_value) = measure.back_words();
        Self::check_row(
            &mut out,
            measure.returns(),
            back_mark,
            "The way back",
            back_value,
        );
        out.push_str("</ul>");
        // What became of the source's typed values: the four totals, or the rows alone.
        match &measure.totals {
            Some(totals) => {
                let _ = write!(
                    out,
                    "<h4>Of {} {} in {}</h4>{}<dl class=\"atlas-chain__totals\">",
                    grouped(measure.population),
                    esc(&measure.unit),
                    esc(&from.label),
                    Self::bar(totals)
                );
                let mut row = |part: &str, name: &str, count: u64| {
                    let _ = write!(
                        out,
                        "<div data-part=\"{part}\"><dt><i data-part=\"{part}\"></i>{name}</dt><dd>{}</dd></div>",
                        grouped(count)
                    );
                };
                row("carried", "Carried", totals.carried);
                row(
                    "policy",
                    "Left out under a declared policy",
                    totals.excluded,
                );
                if totals.consumed > 0 {
                    row("policy", "Read to decide and not written", totals.consumed);
                }
                row("differing", "Differing", totals.differing);
                row("unknown", "Not established", totals.unknown);
                out.push_str("</dl>");
            }
            None => {
                let _ = write!(
                    out,
                    "<h4>{} of {} {} carried</h4><div class=\"atlas-chain__scroll\"><table><thead><tr><th scope=\"col\">Kind</th><th scope=\"col\">Of</th><th scope=\"col\">Carried</th><th scope=\"col\">Left out under a declared policy</th><th scope=\"col\">Differing</th><th scope=\"col\">Not established</th></tr></thead><tbody>",
                    grouped(measure.carried),
                    grouped(measure.population),
                    esc(&measure.unit)
                );
                for row in &measure.kinds {
                    let _ = write!(
                        out,
                        "<tr><th scope=\"row\"><code>{}</code></th><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
                        esc(&row.kind),
                        grouped(row.total),
                        grouped(row.carried),
                        grouped(row.excluded + row.consumed),
                        grouped(row.differing),
                        grouped(row.unknown)
                    );
                }
                out.push_str("</tbody></table></div>");
            }
        }
        // The rows behind an open count come first.
        if measure.totals.is_some() && measure.open_rows().next().is_some() {
            out.push_str("<h4>Differing and not established, by kind</h4><div class=\"atlas-chain__scroll\"><table><thead><tr><th scope=\"col\">Kind</th><th scope=\"col\">Differing</th><th scope=\"col\">Not established</th><th scope=\"col\">Of</th></tr></thead><tbody>");
            for row in measure.open_rows() {
                let _ = write!(
                    out,
                    "<tr><th scope=\"row\"><code>{}</code></th><td>{}</td><td>{}</td><td>{}</td></tr>",
                    esc(&row.kind),
                    grouped(row.differing),
                    grouped(row.unknown),
                    grouped(row.total)
                );
            }
            out.push_str("</tbody></table></div><p class=\"atlas-chain__note\">Differing: the value in the target is not the value in the source. Not established: no record says what became of the value.</p>");
        }
        // What each lens reads next: the engineer what was carried, the assessor who counted it.
        if engineer && !measure.parts.is_empty() {
            let _ = write!(
                out,
                "<div{}><h4>Carried, by what it is</h4><dl class=\"atlas-chain__parts\">",
                lens("engineer")
            );
            for (word, value, of) in &measure.parts {
                let _ = write!(
                    out,
                    "<div><dt>{}</dt><dd><span class=\"atlas-chain__bar\" aria-hidden=\"true\"><i data-part=\"carried\" style=\"flex-grow:{value}\"></i>{}</span><span class=\"atlas-chain__count\">{} of {}</span></dd></div>",
                    capital(word),
                    if of > value {
                        format!(
                            "<i data-part=\"rest\" style=\"flex-grow:{}\"></i>",
                            of - value
                        )
                    } else {
                        String::new()
                    },
                    grouped(*value),
                    grouped(*of)
                );
            }
            out.push_str("</dl></div>");
        }
        if assessor {
            let _ = write!(
                out,
                "<div{}><h4>Evidence</h4><div class=\"atlas-chain__scroll\"><table data-columns=\"evidence\"><thead><tr><th scope=\"col\">Statement</th><th scope=\"col\">Count</th><th scope=\"col\">Counted by</th></tr></thead><tbody>",
                lens("assessor")
            );
            for (key, value, of) in &measure.reconciled_parts {
                let name = match key.split(':').next().unwrap_or("") {
                    "typed_values" => {
                        "Typed values found by a second reading of the source".to_owned()
                    }
                    "lexical_trivia" => "Source bytes that lie inside exactly one leaf".to_owned(),
                    "syntax" => "Syntax units read again".to_owned(),
                    _ => capital(key.split(": ").last().unwrap_or(key.as_str())),
                };
                if let (Some(value), Some(of)) = (value, of) {
                    let _ = write!(
                        out,
                        "<tr><th scope=\"row\">{}</th><td>{} of {}</td><td>measuring host</td></tr>",
                        esc(&name),
                        grouped(*value),
                        grouped(*of)
                    );
                }
            }
            for (label, value, by) in &measure.evidence {
                let _ = write!(
                    out,
                    "<tr><th scope=\"row\">{label}</th><td>{}</td><td>{by}</td></tr>",
                    esc(value)
                );
            }
            let _ = write!(
                out,
                "</tbody></table></div><p class=\"atlas-chain__note\">The record names both files by SHA-256, and both match the files offered here: {} <code>{}</code>, {} <code>{}</code>.</p></div>",
                esc(&from.label),
                &from.sha256[..12],
                esc(&to.label),
                &to.sha256[..12]
            );
        }
        if !measure.excluded_rules.is_empty() {
            out.push_str("<h4>Left out under a declared policy</h4>");
            if let Some((_, file)) = step.sides.iter().find(|(member, _)| member == "loss") {
                let _ = write!(
                    out,
                    "<p>The policy is <a href=\"#chain-file-{}\">{}</a>. Each rule of the conversion that left values out:</p>",
                    self.files[*file].id,
                    esc(&self.files[*file].label)
                );
            }
            let _ = write!(
                out,
                "<div class=\"atlas-chain__scroll\"><table><thead><tr><th scope=\"col\">Rule</th><th scope=\"col\">{}</th></tr></thead><tbody>",
                esc(&capital(&measure.unit))
            );
            for (label, fired) in &measure.excluded_rules {
                let _ = write!(
                    out,
                    "<tr><th scope=\"row\">{}</th><td>{}</td></tr>",
                    esc(label),
                    grouped(*fired)
                );
            }
            out.push_str("</tbody></table></div>");
        }
        out.push_str("<h4>The way back</h4><p>");
        out.push_str(&match measure.back {
            Back::Bytes => format!(
                "Converted back, the result is {} byte for byte.{}",
                esc(&from.label),
                if measure.forward_again {
                    format!(
                        " Converted forward again, it is {} byte for byte.",
                        esc(&to.label)
                    )
                } else {
                    String::new()
                }
            ),
            Back::Values => format!(
                "Converted back, the result holds the values of {} in another spelling.",
                esc(&from.label)
            ),
            Back::Lost => format!(
                "Converted back, the result does not restore {}.",
                esc(&from.label)
            ),
            Back::Undeclared => format!(
                "This conversion declares no way back: {} is not rebuilt from {}.",
                esc(&from.label),
                esc(&to.label)
            ),
        });
        out.push_str("</p>");
        if !step.sides.is_empty() {
            out.push_str("<h4>Read along the way</h4><ul class=\"atlas-chain__links\">");
            for (member, file) in &step.sides {
                let _ = write!(
                    out,
                    "<li>{}<span>{}</span></li>",
                    file_link(&self.files[*file]),
                    esc(&side_word(member))
                );
            }
            out.push_str("</ul>");
        }
        if !step.command.is_empty() {
            let _ = write!(
                out,
                "<h4>Reproduce it</h4><p>{}</p><pre><code data-syntax=\"sh\">{}</code></pre>",
                self.home.as_ref().map_or_else(
                    || "From the folder that holds these files:".to_owned(),
                    |home| format!("In a checkout, from <code>{}</code>:", esc(home))
                ),
                highlight::shell(
                    &step
                        .command
                        .iter()
                        .map(|line| folded(line))
                        .collect::<Vec<_>>()
                        .join("\n")
                )
            );
        }
        let _ = write!(
            out,
            "<p class=\"atlas-chain__foot\">{}<a href=\"{FOLDER}/{}\" download>{}Measure record</a></p></article>",
            if measure.conversion.is_empty() {
                String::new()
            } else {
                format!(
                    "<span>Conversion <code>{}</code></span>",
                    esc(&measure.conversion)
                )
            },
            esc(&step.record_path),
            mark("download")
        );
        out
    }

    fn file_detail(&self, index: usize) -> String {
        let file = &self.files[index];
        let (short, long) = format_of(&file.path);
        let mut out = String::new();
        let role = match file.role.as_str() {
            "input" => "Source document".to_owned(),
            "output" => "Written document".to_owned(),
            other => capital(&role_word(other)),
        };
        let _ = write!(
            out,
            concat!(
                r#"<article class="atlas-chain__detail" id="chain-file-{}" data-chain-detail data-kind="file">"#,
                r#"<header class="atlas-chain__file"><div><h3 tabindex="-1"><span class="atlas-chain__name">{} · </span>{}</h3>"#,
                r#"<p class="atlas-chain__meta">{} · {} bytes</p></div>"#,
                r#"<a href="{}" download="{}" aria-label="Download {}">{}Download</a></header>"#
            ),
            file.id,
            esc(&file.label),
            esc(&role),
            long,
            grouped(file.bytes.len() as u64),
            esc(&Self::href(file)),
            esc(Self::basename(file)),
            esc(&file.label),
            mark("download")
        );
        let mut relations = String::new();
        for step in &self.steps {
            if step.to == index {
                let _ = write!(
                    relations,
                    "<li><span>Written by</span>{}<span>from {}</span></li>",
                    step_link(step),
                    esc(&self.files[step.from].label)
                );
            }
        }
        for step in &self.steps {
            if step.from == index {
                let _ = write!(
                    relations,
                    "<li><span>Read by</span>{}<span>into {}</span></li>",
                    step_link(step),
                    esc(&self.files[step.to].label)
                );
            }
            for (member, side) in &step.sides {
                if *side == index {
                    let _ = write!(
                        relations,
                        "<li><span>Read by</span>{}<span>as its {}</span></li>",
                        step_link(step),
                        esc(&side_word(member))
                    );
                }
            }
        }
        if !relations.is_empty() {
            let _ = write!(out, "<ul class=\"atlas-chain__links\">{relations}</ul>");
        }
        // The first lines of any UTF-8 document or configuration people inspect in the diagram.
        if let Ok(content) = std::str::from_utf8(&file.bytes)
            && !content.trim().is_empty()
        {
            let _ = write!(
                out,
                "<pre class=\"atlas-chain__excerpt\" aria-label=\"The first lines of {}\"><code data-syntax=\"{}\">{}</code></pre>",
                esc(&file.label),
                short,
                highlight::excerpt(&file.path, content)
            );
        }
        let _ = write!(
            out,
            r#"<p class="atlas-chain__foot"><span>SHA-256 <code>{}</code></span></p></article>"#,
            file.sha256
        );
        out
    }

    /// One addressable article per step and per visible file, also used in print.
    pub fn details(&self, engineer: bool, assessor: bool) -> String {
        let mut out = String::from("<div class=\"atlas-chain__details\">");
        for step in &self.steps {
            out.push_str(&self.step_detail(step, engineer, assessor));
        }
        for index in 0..self.files.len() {
            if !self.files[index].hidden {
                out.push_str(&self.file_detail(index));
            }
        }
        out.push_str("</div>");
        out
    }

    /// The project's native diagram, detail articles and lazy element trace hosts.
    ///
    /// # Errors
    /// Returns an error if a conversion endpoint is missing or the diagram fails to render.
    pub fn section(
        &self,
        engineer: bool,
        assessor: bool,
        palette: Option<Value>,
    ) -> Result<String> {
        let mut out = format!(
            "<section class=\"atlas-chain\" id=\"chain\" aria-label=\"{}\" data-atlas-chain>",
            esc(&self.title)
        );
        if self.own_heading() {
            let _ = write!(out, "<h2 id=\"chain-title\">{}</h2>", esc(&self.title));
        }
        out.push_str(&self.figure(palette)?);
        let _ = write!(
            out,
            "<div class=\"atlas-chain__drawer\"><nav class=\"atlas-chain__nav\" aria-label=\"Diagram detail navigation\"><a href=\"#chain\" class=\"atlas-chain__return\" data-chain-return>{}Back to diagram</a><div class=\"atlas-chain__records\">",
            mark("return")
        );
        for step in &self.steps {
            out.push_str(&step_link(step));
        }
        for file in self.shown() {
            out.push_str(&file_link(file));
        }
        let _ = write!(
            out,
            r#"</div><button type="button" class="atlas-chain__close" data-chain-close aria-label="Close details (Esc)" title="Close details (Esc)">{}</button></nav>"#,
            mark("close")
        );
        out.push_str(&self.details(engineer, assessor));
        out.push_str("</div>");
        let mut other = self
            .files
            .iter()
            .enumerate()
            .filter(|(i, file)| {
                !file.hidden
                    && !self
                        .steps
                        .iter()
                        .any(|step| step.from == *i || step.to == *i)
            })
            .peekable();
        if other.peek().is_some() {
            out.push_str("<p class=\"atlas-chain__sides\">Other files:");
            for (_, file) in other {
                out.push_str(&file_link(file));
            }
            out.push_str("</p>");
        }
        for step in self.steps.iter().filter(|step| step.trace.is_some()) {
            let _ = write!(
                out,
                "<div class=\"regen-showcase atlas-chain__explorer\" data-regen-showcase data-rgx-address=\"host\" data-rgx-return=\"Back to the chain\" id=\"{}\" data-chain-scene=\"{}\"><button type=\"button\" data-rgx-entry hidden>Explore coverage</button></div>",
                Self::host(step),
                esc(&Self::scene_path(step))
            );
        }
        out.push_str("</section>");
        Ok(out)
    }
}

fn balance(measure: &Measure) -> String {
    if measure.carried == measure.population {
        return String::new();
    }
    let Some(rows) = &measure.totals else {
        return "; the remaining rows do not reconcile".to_owned();
    };
    let mut detail = String::new();
    for (count, reason) in [
        (rows.excluded, "excluded under the declared loss policy"),
        (rows.consumed, "used to decide what to write"),
        (rows.differing, "different from the source"),
        (rows.unknown, "not established"),
    ] {
        if count > 0 {
            let _ = write!(detail, "; {} {reason}", grouped(count));
        }
    }
    detail
}

/// A command line folded before its options, with the shell's own continuation, so it
/// reads without scrolling and runs as written.
fn folded(line: &str) -> String {
    let mut out = String::new();
    let mut width = 0;
    for (index, part) in line.split(" --").enumerate() {
        let part = if index == 0 {
            part.to_owned()
        } else {
            format!("--{part}")
        };
        let length = part.chars().count();
        if index > 0 && width + 1 + length > 62 {
            out.push_str(" \\\n  ");
            width = 2;
        } else if index > 0 {
            out.push(' ');
            width += 1;
        }
        out.push_str(&part);
        width += length;
    }
    out
}

fn capital(text: &str) -> String {
    let mut characters = text.chars();
    match characters.next() {
        Some(first) => first.to_uppercase().chain(characters).collect(),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn record(source: &[u8], output: &[u8], rows: &[(&str, [u64; 5])], extra: Vec<Value>) -> Value {
        let (mut population, mut carried) = (0, 0);
        let kinds: Vec<Value> = rows.iter().map(|(kind, [total, mapped, excluded, failed, unknown])| {
            population += total; carried += mapped;
            json!({"kind":kind,"class":"string","universe":"typed_values","total":total,"mapped":mapped,"passthrough":0,"consumed":0,"excluded":excluded,"failed":failed,"unknown":unknown,"status":"carried"})
        }).collect();
        let mut metrics = vec![
            json!({"id":"coverage.typed_values","form":"share","value":carried,"of":population,"unit":"typed values","checked_by":"producer"}),
            json!({"id":"accounting.reconciled","form":"verdict","state":"pass","checked_by":"host","parts":[{"key":"typed_values: recorded units found by a second reading of the source","value":population,"of":population,"state":"pass"}]}),
            json!({"id":"fidelity.value","form":"share","value":carried,"of":carried,"checked_by":"host"}),
            json!({"id":"exercise.undeclared","form":"count","value":0,"unit":"kind pairs","checked_by":"host"}),
        ];
        metrics.extend(extra);
        json!({"format":"regen.transformation-metrics/1","id":"convert","label":"Convert","operation":"serialize","disposition":"completed","conversion":"reqif-to-rst-needs",
            "inputs":[{"id":"input","role":"source","media_type":"application/x-reqif","bytes":source.len(),"sha256":regen_core::sha256(source)}],
            "output":{"id":"output","role":"output","media_type":"text/x-rst","bytes":output.len(),"sha256":regen_core::sha256(output)},
            "evidence":[],"measured":{},"metrics":metrics,"kinds":kinds,
            "rules":[{"index":0,"universe":"typed_values","effect":"mapped","label":"text → text","fired":carried},{"index":1,"universe":"typed_values","effect":"excluded","label":"excluded: meta key","fired":3}],
            "a_member_added_later":{"ignored":true}})
    }
    fn write(directory: &Path, name: &str, bytes: &[u8]) {
        fs::create_dir_all(directory.join(name).parent().unwrap()).unwrap();
        fs::write(directory.join(name), bytes).unwrap();
    }

    /// A step record is tied to the exact bytes of both files before a number is shown,
    /// a project without a chain has none, and members added to the chain are tolerated.
    #[test]
    fn a_chain_binds_each_record_to_its_files_and_hides_what_verifies_them() -> Result<()> {
        let directory = tempfile::tempdir()?;
        assert!(load(directory.path())?.is_none());
        let (source, target, model) = (
            b"<REQ-IF/>\n".to_vec(),
            b"Requirements\n============\n".to_vec(),
            b"package P;\n".to_vec(),
        );
        for (name, bytes) in [
            ("set.reqif", &source[..]),
            ("set.rst", &target[..]),
            ("set.sysml", &model[..]),
            ("set.sysml.json", &b"{}\n"[..]),
            ("conf.toml", &b"a = 1\n"[..]),
            ("loss.json", &b"{}\n"[..]),
        ] {
            write(directory.path(), name, bytes);
        }
        write(
            directory.path(),
            "chain.json",
            &serde_json::to_vec(
                &json!({"format":FORMAT,"title":"Requirements as documents","later":1,
            "files":[{"id":"set-reqif","path":"set.reqif","role":"input"},{"id":"set-rst","path":"set.rst","role":"output"},{"id":"set-sysml","path":"set.sysml","role":"output"},
                {"id":"back","path":"set.sysml.json","role":"read-back"},{"id":"conf","path":"conf.toml","role":"configuration"},{"id":"loss","path":"loss.json","role":"loss"}],
            "steps":[{"from":"set-reqif","to":"set-rst","label":"Import","title":"ReqIF into RST","metrics":"m/import.json","needs_config":"conf","loss":"loss","later":[1,2],
                    "command":["regen measure --from reqif --to rst-needs --input set.reqif --output out"]},
                {"from":"set-reqif","to":"set-sysml","label":"Model","metrics":"m/model.json","read_back":"back",
                    "command":["regen measure --from reqif --to sysml --input set.reqif --output out","regen convert --from sysml --to json --input set.sysml --destination set.sysml.json"]}]}),
            )?,
        );
        write(
            directory.path(),
            "m/import.json",
            &serde_json::to_vec(&record(
                &source,
                &target,
                &[("requirement", [4, 4, 0, 0, 0]), ("meta", [3, 0, 3, 0, 0])],
                vec![
                    json!({"id":"roundtrip.grade","form":"grade","grade":"bytes","checked_by":"comparator"}),
                    json!({"id":"roundtrip.source_restored","form":"verdict","state":"pass","relation":"bytes","checked_by":"comparator"}),
                ],
            ))?,
        );
        write(
            directory.path(),
            "m/model.json",
            &serde_json::to_vec(&record(
                &source,
                &model,
                &[("requirement", [4, 2, 0, 1, 1]), ("meta", [3, 0, 3, 0, 0])],
                Vec::new(),
            ))?,
        );
        let chain = load(directory.path())?.context("chain")?;
        let (import, model_step) = (&chain.steps[0], &chain.steps[1]);
        // Met only where the record says so: no differing or unestablished row, units reconciled.
        assert_eq!(
            (
                import.measure.accounted(),
                import.measure.open(),
                import.measure.back
            ),
            (State::Met, Some(0), Back::Bytes)
        );
        assert_eq!(
            (
                model_step.measure.accounted(),
                model_step.measure.open(),
                model_step.measure.back
            ),
            (State::Open, Some(2), Back::Undeclared)
        );
        let totals = model_step.measure.totals.as_ref().context("totals")?;
        assert_eq!(
            (
                totals.carried,
                totals.excluded,
                totals.differing,
                totals.unknown
            ),
            (2, 3, 1, 1)
        );
        assert_eq!(
            import
                .sides
                .iter()
                .map(|(member, _)| member.as_str())
                .collect::<Vec<_>>(),
            ["loss", "needs_config"]
        );
        let section = chain.section(true, true, None)?;
        let figure = chain.figure(None)?;
        // Every shown file and step is named; what verifies a step is neither shown nor offered.
        for name in [
            "set.reqif",
            "set.rst",
            "set.sysml",
            "conf.toml",
            "loss.json",
            "Import",
            "Model",
            "ReqIF into RST",
        ] {
            assert!(section.contains(name), "{name}");
        }
        assert!(
            !section.contains("set.sysml.json")
                && !section.contains("read-back")
                && !section.contains("read_back")
        );
        let published = chain.published()?;
        assert!(
            published
                .iter()
                .any(|file| file.path == "requirements/set.reqif.txt" && file.bytes == source)
        );
        assert!(
            published
                .iter()
                .any(|file| file.path == "requirements/m/model.json")
        );
        assert!(
            !published
                .iter()
                .any(|file| file.path.contains("set.sysml.json"))
        );
        assert_eq!(
            model_step.command,
            ["regen measure --from reqif --to sysml --input set.reqif --output out"]
        );
        assert_eq!(
            folded(
                "regen measure --from reqif --to sysml --input satellite.reqif --output out/measure/model --trace"
            ),
            "regen measure --from reqif --to sysml --input satellite.reqif \\\n  --output out/measure/model --trace"
        );
        // ReGen's textual alternative carries the checks without the metrics payload.
        assert!(
            figure.contains("all values accounted for") && figure.contains("returns byte for byte")
        );
        for phrase in [
            "2 open",
            "3 excluded under the declared loss policy",
            "1 different from the source",
            "1 not established",
            "one-way",
        ] {
            assert!(figure.contains(phrase), "{phrase}");
        }
        for raw in [
            "typed_values",
            "coverage.",
            "regen.transformation-metrics",
            "sha256",
            "requirement</code>",
        ] {
            assert!(!figure.contains(raw), "{raw}");
        }
        for name in ["loss.json", "conf.toml"] {
            let bytes = fs::read(directory.path().join(name))?;
            assert!(
                published
                    .iter()
                    .any(|file| file.path == format!("requirements/{name}.txt")
                        && file.bytes == bytes)
            );
            assert!(section.contains(&regen_core::sha256(&bytes)));
        }
        // One lens alone carries no lens attribute, so nothing is hidden without a switch.
        let engineer = chain.section(true, false, None)?;
        assert!(!engineer.contains("data-lens-view") && !engineer.contains("<h4>Evidence</h4>"));
        // A record that describes other bytes is refused, whatever it counts.
        write(
            directory.path(),
            "m/model.json",
            &serde_json::to_vec(&record(
                &source,
                b"other bytes\n",
                &[("requirement", [4, 4, 0, 0, 0])],
                Vec::new(),
            ))?,
        );
        assert!(load(directory.path()).is_err());
        Ok(())
    }

    /// Sums of kind rows are printed only where they are the record's own arithmetic:
    /// they add up to the population the record states and to its carried count.
    #[test]
    fn totals_are_shown_only_where_the_rows_add_up_to_the_stated_population() -> Result<()> {
        let mut stated = record(b"a", b"b", &[("requirement", [4, 2, 1, 1, 0])], Vec::new());
        let measure = Measure::read(&stated)?;
        assert!(
            measure.totals.is_some()
                && measure.open() == Some(1)
                && measure.accounted() == State::Open
        );
        stated["metrics"][0]["of"] = json!(5);
        let measure = Measure::read(&stated)?;
        assert!(
            measure.totals.is_none()
                && measure.open().is_none()
                && measure.accounted() == State::Open
        );
        // Without a reconciled reading the check stays open even with no open row.
        let mut bare = record(b"a", b"b", &[("requirement", [4, 4, 0, 0, 0])], Vec::new());
        bare["metrics"][1]["state"] = json!("unknown");
        assert_eq!(Measure::read(&bare)?.accounted(), State::Open);
        *bare.pointer_mut("/metrics/1/state").context("verdict")? = json!("pass");
        *bare.pointer_mut("/metrics/0/of").context("population")? = json!(5);
        let incomplete = Measure::read(&bare)?;
        assert_eq!(
            (incomplete.open(), incomplete.accounted()),
            (None, State::Open)
        );
        *bare.pointer_mut("/kinds/0/mapped").context("mapped")? = json!(u64::MAX);
        *bare
            .pointer_mut("/kinds/0/passthrough")
            .context("passthrough")? = json!(1);
        assert!(Measure::read(&bare).is_err());
        Ok(())
    }

    #[test]
    fn twelve_conversions_fit_one_book_without_shortening_addresses() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let mut files = Vec::new();
        let mut steps = Vec::new();
        let metrics = record(b"A", b"B", &[("item", [1, 1, 0, 0, 0])], Vec::new());
        write(
            directory.path(),
            "measure.json",
            &serde_json::to_vec(&metrics)?,
        );
        for i in 0..12 {
            let from = format!("source-{i}");
            let to = format!("output-{i}");
            for (file, role, content) in [(&from, "input", b"A"), (&to, "output", b"B")] {
                let path = format!("{file}.rst");
                write(directory.path(), &path, content);
                files.push(json!({"id":file,"path":path,"role":role}));
            }
            steps.push(json!({"from":from,"to":to,"label":format!("Convert {i}"),"metrics":"measure.json"}));
        }
        let source =
            json!({"format":FORMAT, "title":"Title".repeat(24), "files":files, "steps":steps});
        write(
            directory.path(),
            "chain.json",
            &serde_json::to_vec(&source)?,
        );
        let chain = load(directory.path())?.context("chain")?;
        let section = chain.section(true, false, None)?;
        assert!(section.contains(&"Title".repeat(24)));
        let (nav, details) = section
            .split_once("<nav class=\"atlas-chain__nav\"")
            .and_then(|(_, drawer)| drawer.split_once("</nav>"))
            .context("detail navigation")?;
        assert!(nav.contains("data-chain-return>") && nav.contains("Back to diagram</a>"));
        assert_eq!(section.matches("data-chain-return").count(), 1);
        assert!(details.starts_with("<div class=\"atlas-chain__details\">"));
        assert!(nav.contains("href=\"#chain-file-source-0\""));
        for i in 0..12 {
            assert!(nav.contains(&format!("href=\"#chain-step-convert-{i}\"")));
            assert_eq!(
                section
                    .matches(&format!("data-detail-edge=\"convert-{i}\""))
                    .count(),
                1
            );
            assert_eq!(
                section
                    .matches(&format!("id=\"chain-step-convert-{i}\""))
                    .count(),
                1
            );
        }
        Ok(())
    }

    /// Both branches keep their real endpoints, including the shared destination.
    #[test]
    fn branches_join_at_one_document_and_keep_distinct_step_addresses() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let bytes: Vec<Vec<u8>> = (0..4)
            .map(|index| format!("file {index}\n").into_bytes())
            .collect();
        for (index, content) in bytes.iter().enumerate() {
            write(directory.path(), &format!("f{index}.rst"), content);
        }
        let step = |from: usize, to: usize, label: &str| json!({"from":format!("f{from}"),"to":format!("f{to}"),"label":label,"metrics":format!("{label}.json")});
        write(
            directory.path(),
            "chain.json",
            &serde_json::to_vec(&json!({"format":FORMAT,"title":"Shape",
            "files":(0..4).map(|index| json!({"id":format!("f{index}"),"path":format!("f{index}.rst"),"role":if index == 0 {"input"} else {"output"}})).collect::<Vec<_>>(),
            "steps":[step(0, 1, "a"), step(1, 2, "b"), step(0, 3, "c"), step(3, 2, "d")]}))?,
        );
        for (from, to, label) in [(0, 1, "a"), (1, 2, "b"), (0, 3, "c"), (3, 2, "d")] {
            write(
                directory.path(),
                &format!("{label}.json"),
                &serde_json::to_vec(&record(
                    bytes.get(from).context("source")?,
                    bytes.get(to).context("target")?,
                    &[("requirement", [1, 1, 0, 0, 0])],
                    Vec::new(),
                ))?,
            );
        }
        let chain = load(directory.path())?.context("chain")?;
        let figure = chain.figure(None)?;
        assert_eq!(figure.matches("data-detail-node=\"f2\"").count(), 1);
        for (from, to, label) in [
            ("f0", "f1", "a"),
            ("f1", "f2", "b"),
            ("f0", "f3", "c"),
            ("f3", "f2", "d"),
        ] {
            let (_, rest) = figure
                .split_once(&format!("data-detail-edge=\"{label}\""))
                .context("relationship")?;
            let (_, rest) = rest.split_once("<code>").context("relationship data")?;
            let (raw, _) = rest.split_once("</code>").context("relationship end")?;
            let edge: Value = serde_json::from_str(raw)?;
            assert_eq!(edge.get("from").and_then(Value::as_str), Some(from));
            assert_eq!(edge.get("to").and_then(Value::as_str), Some(to));
        }
        let mut source = parse(&fs::read(directory.path().join("chain.json"))?, "chain")?;
        let steps = source
            .get_mut("steps")
            .and_then(Value::as_array_mut)
            .context("steps")?;
        for (step, label) in steps.iter_mut().zip(["A", "A-3", "a", "a"]) {
            *step.get_mut("label").context("step label")? = json!(label);
        }
        write(
            directory.path(),
            "chain.json",
            &serde_json::to_vec(&source)?,
        );
        let section = load(directory.path())?
            .context("chain")?
            .section(true, false, None)?;
        for id in ["a", "a-3", "a-4", "a-5"] {
            assert_eq!(
                section.matches(&format!("id=\"chain-step-{id}\"")).count(),
                1
            );
            assert_eq!(
                section
                    .matches(&format!("data-detail-edge=\"{id}\""))
                    .count(),
                1
            );
        }
        // Steps that return to a file form a cycle.
        write(
            directory.path(),
            "chain.json",
            &serde_json::to_vec(&json!({"format":FORMAT,"title":"Shape",
            "files":[{"id":"f0","path":"f0.rst","role":"input"},{"id":"f1","path":"f1.rst","role":"output"}],"steps":[step(0, 1, "a"), step(1, 0, "b")]}))?,
        );
        write(
            directory.path(),
            "b.json",
            &serde_json::to_vec(&record(
                bytes.get(1).context("return source")?,
                bytes.first().context("return target")?,
                &[("requirement", [1, 1, 0, 0, 0])],
                Vec::new(),
            ))?,
        );
        assert!(load(directory.path()).is_err());
        Ok(())
    }

    #[test]
    fn json_file_excerpt_escapes_markup_characters() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let src = br#"{"tag":"<script>\"&</script>","ok":true}"#;
        let dst = br#"{"tag":"<script>\"&</script>","ok":true,"checked":1}"#;
        write(directory.path(), "in.json", src);
        write(directory.path(), "out.json", dst);
        write(
            directory.path(),
            "a.json",
            &serde_json::to_vec(&record(src, dst, &[("field", [2, 2, 0, 0, 0])], Vec::new()))?,
        );
        write(
            directory.path(),
            "chain.json",
            &serde_json::to_vec(&json!({
                "format": FORMAT,
                "title": "Escaping",
                "files": [
                    {"id": "in", "label": "Input <JSON>", "path": "in.json", "role": "input"},
                    {"id": "out", "label": "Output", "path": "out.json", "role": "output"}
                ],
                "steps": [{"from": "in", "to": "out", "label": "a", "metrics": "a.json"}]
            }))?,
        );
        let chain = load(directory.path())?.context("chain")?;
        let detail = chain.file_detail(0);
        assert!(detail.contains(
            "<pre class=\"atlas-chain__excerpt\" aria-label=\"The first lines of Input &lt;JSON&gt;\">"
        ));
        assert!(detail.contains("&lt;script&gt;") && detail.contains("&amp;&lt;/script&gt;"));
        assert!(detail.contains(r#"class="tk-esc">\&quot;</span>"#));
        assert!(!detail.contains("<script>"));
        Ok(())
    }
}
