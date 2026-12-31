//! Resolve installed suite and stage selections before dispatch. Implements: DD-12.
use crate::{Result, files::*, invalid, needed};
use critx_protocol::{Reader, Selection};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
pub const HOST: &str = env!("RUNNER_HOST");
pub(crate) const ENTRIES: &[(&str, &[u8])] = include!(concat!(env!("OUT_DIR"), "/catalog.rs"));
pub(crate) const GUIDE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/critx-guidelines.lock"));
pub const NEXT: &[u8] = include_bytes!("../catalog/nextest.toml");
/// Earlier installed definitions that `check` still recognises on retained records: the key
/// a run binds, the catalog entry keeping the earlier bytes, and those bytes.
pub(crate) const SUPERSEDED: &[(&str, &str, &[u8])] = &[
    (
        "tools/json-keys.toml",
        "superseded/json-keys-python.toml",
        include_bytes!("../catalog/superseded/json-keys-python.toml"),
    ),
    (
        "tools/json-syntax.toml",
        "superseded/json-syntax-python.toml",
        include_bytes!("../catalog/superseded/json-syntax-python.toml"),
    ),
    (
        "tools/test.toml",
        "superseded/test-stage-completion.toml",
        include_bytes!("../catalog/superseded/test-stage-completion.toml"),
    ),
    (
        "tools/build.toml",
        "superseded/build-without-configuration-listing.toml",
        include_bytes!("../catalog/superseded/build-without-configuration-listing.toml"),
    ),
    (
        "tools/discover.toml",
        "superseded/discover-without-configuration-listing.toml",
        include_bytes!("../catalog/superseded/discover-without-configuration-listing.toml"),
    ),
    (
        "tools/test.toml",
        "superseded/test-without-configuration-listing.toml",
        include_bytes!("../catalog/superseded/test-without-configuration-listing.toml"),
    ),
    (
        "tools/doctest.toml",
        "superseded/doctest-without-configuration-listing.toml",
        include_bytes!("../catalog/superseded/doctest-without-configuration-listing.toml"),
    ),
    (
        "tools/clippy.toml",
        "superseded/clippy-without-configuration-listing.toml",
        include_bytes!("../catalog/superseded/clippy-without-configuration-listing.toml"),
    ),
    (
        "tools/cargo-build.toml",
        "superseded/cargo-build-without-configuration-listing.toml",
        include_bytes!("../catalog/superseded/cargo-build-without-configuration-listing.toml"),
    ),
    (
        "tools/cli-build.toml",
        "superseded/cli-build-without-configuration-listing.toml",
        include_bytes!("../catalog/superseded/cli-build-without-configuration-listing.toml"),
    ),
];
pub(crate) const ENVIRONMENT: &str = "environment-request.json";
pub(crate) fn environment_request(target: &str) -> Result<Vec<u8>> {
    Ok(critx_wire::canonical_json_bytes(
        &json!({"requested":{"target":target}}),
    )?)
}
pub fn entry(k: &str) -> Result<&'static [u8]> {
    ENTRIES
        .iter()
        .find(|(s, _)| *s == k)
        .map(|(_, b)| *b)
        .ok_or_else(|| needed(k))
}
fn parse<T: serde::de::DeserializeOwned>(k: &str) -> Result<T> {
    toml::from_str(std::str::from_utf8(entry(k)?).map_err(|_| invalid(k))?)
        .map_err(|e| invalid(e.to_string()))
}
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Suite {
    pub id: String,
    pub revision: String,
    pub profile: String,
    pub workspace: String,
    pub packages: Vec<String>,
    pub default_features: bool,
    pub features: Vec<String>,
    pub targets: Vec<String>,
    pub stages: Vec<String>,
    pub fixtures: Vec<String>,
    pub population: String,
    pub limitations: Vec<Limitation>,
    #[serde(default)]
    pub parameters: BTreeMap<String, String>,
}
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Limitation {
    pub kind: String,
    pub subject: String,
    pub source: String,
    pub detail: String,
}
#[derive(Debug, Deserialize)]
pub struct Output {
    pub from: String,
    pub dialect: String,
}
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Tool {
    pub id: String,
    pub tool: String,
    pub executable: String,
    pub argv: Vec<String>,
    #[serde(default)]
    pub data_only: bool,
    #[serde(default)]
    pub parameters: BTreeMap<String, String>,
    pub inputs: BTreeMap<String, String>,
    pub outputs: BTreeMap<String, Output>,
    pub target: String,
    pub stdin: Option<String>,
    pub cwd: Option<String>,
    pub identity: Option<String>,
    pub members: Option<String>,
    pub policy_input: Option<String>,
    pub policy_record: Option<String>,
    pub role: Option<String>,
    pub completion: Option<String>,
    pub required_outputs: Vec<String>,
    pub reader: String,
    pub policy: String,
    pub mapping: Option<String>,
}
pub fn suites() -> impl Iterator<Item = Result<Suite>> {
    ENTRIES
        .iter()
        .filter_map(|(k, _)| k.strip_prefix("suites/")?.strip_suffix(".toml").map(suite))
}
impl Tool {
    /// Whether the definition binds the Cargo configuration a stage reads as an input role.
    pub(crate) fn declares_listed_configuration(&self) -> bool {
        self.inputs
            .get(crate::cargo_config::ROLE)
            .is_some_and(|selector| selector == crate::cargo_config::SELECTOR)
    }
    pub(crate) fn run_role(&self) -> critx_protocol::Role {
        if self.role.as_deref() == Some("build") {
            critx_protocol::Role::Build
        } else {
            critx_protocol::Role::Verify
        }
    }
    pub(crate) fn assets(&self) -> impl Iterator<Item = String> + '_ {
        self.argv
            .iter()
            .filter_map(|a| a.strip_prefix("{tool:")?.strip_suffix('}'))
            .map(|name| format!("tools/{name}"))
            .chain(self.identity.iter().cloned())
    }
}
pub fn suite(id: &str) -> Result<Suite> {
    parse(&format!("suites/{id}.toml"))
}
pub fn tool(id: &str) -> Result<Tool> {
    if !ENTRIES
        .iter()
        .any(|(k, _)| *k == format!("tools/{id}.toml"))
    {
        return Err(crate::refusal(
            "unknown_stage",
            id,
            "/stage_id",
            "select an installed stage",
        ));
    }
    parse(&format!("tools/{id}.toml"))
}
pub fn cell_id(s: &Suite, target: &str) -> String {
    format!(
        "{}-{}-{target}-{}",
        s.id,
        s.revision,
        &critx_wire::sha256_hex(
            &serde_json::to_vec(&(&s.default_features, &s.features))
                .expect("suite feature list is serializable")
        )
        .as_str()[..12]
    )
}
// CERT identifies the linked checker (including compiled features) in each examination.
// Cache that observation once; the catalog never invents a reader build identifier.
fn reader(dialect: &str) -> Result<Reader> {
    static BUILD: std::sync::LazyLock<std::result::Result<String, String>> =
        std::sync::LazyLock::new(|| {
            (|| -> Result<String> {
                let l = crate::Limits::default();
                let raw = inventory(&Files::new(), &l)?;
                let k = "reader-inventory.json";
                let selection = critx_cert::Selection {
                    inventory: Some(reference(k, &raw, critx_wire::INVENTORY_FORMAT)?),
                    ..Default::default()
                };
                Ok(crate::check::examine(
                    &Files::from([(k.into(), raw)]),
                    &selection,
                    &[],
                    critx_cert::Purpose::Audit,
                    &l,
                )?
                .checker)
            })()
            .map_err(|e| e.to_string())
        });
    let build = BUILD.as_ref().map_err(|e| invalid(e.clone()))?;
    let version = build
        .strip_prefix("critx-cert@")
        .ok_or_else(|| invalid("unidentified CERT build"))?
        .split('+')
        .next()
        .unwrap_or_default();
    Ok(Reader {
        id: dialect.to_owned(),
        build: build.clone(),
        version: version.to_owned(),
    })
}
pub fn selection(s: &Suite, t: &Tool, target: &str) -> Result<Selection> {
    if !s.targets.iter().any(|v| v == target)
        || (t.target != "any" && t.target != "native" && t.target != target)
    {
        return Err(invalid("unsupported tool target"));
    }
    // A listed role is filled for each stage when it runs.
    let roles = t
        .inputs
        .iter()
        .filter(|(_, path)| path.as_str() != crate::cargo_config::SELECTOR)
        .map(|(role, path)| {
            Ok((
                role.clone(),
                vec![key(if path == "workspace" {
                    "workspace-inventory.json"
                } else {
                    path
                })?],
            ))
        })
        .collect::<Result<BTreeMap<_, _>>>()?;
    let subjects = roles.values().flatten().cloned().collect();
    Ok(Selection {
        catalog_entry: key(&format!("tools/{}.toml", t.id))?,
        policy: key(&format!("tools/{}.policy.json", t.policy))?,
        parameters: BTreeMap::from([
            ("suite".into(), json!(s.id)),
            ("revision".into(), json!(s.revision)),
            ("target".into(), json!(target)),
            ("packages".into(), json!(s.packages)),
            ("default_features".into(), json!(s.default_features)),
        ])
        .into_iter()
        .chain(
            t.parameters
                .iter()
                .chain(&s.parameters)
                .map(|(k, v)| (k.clone(), json!(v))),
        )
        .collect(),
        reader: reader(&t.reader)?,
        features: s.features.clone(),
        subjects: roles.clone(),
        inputs: roles,
        required_outputs: t.required_outputs.clone(),
        mapping: t
            .mapping
            .as_ref()
            .map(|m| key(&format!("tools/{m}")))
            .transpose()?,
        expected_members: t
            .members
            .as_ref()
            .map(|m| key(m).map(|k| vec![k]))
            .transpose()?,
        scan_subjects: t.data_only.then_some(subjects),
    })
}
pub(crate) fn selection_matches(expected: &Selection, observed: &Selection) -> bool {
    if expected.reader.id != observed.reader.id
        || !critx_cert::capabilities::is_compatible_reader(
            &observed.reader.version,
            &observed.reader.build,
        )
    {
        return false;
    }
    let mut aligned = expected.clone();
    aligned.reader.clone_from(&observed.reader);
    aligned == *observed
}
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct VerificationPreset {
    suites: Vec<String>,
    targets: Vec<String>,
}
pub(crate) fn preset_cells() -> Result<BTreeMap<String, std::collections::BTreeSet<String>>> {
    let presets: BTreeMap<String, VerificationPreset> = parse("presets/verify.toml")?;
    presets
        .into_iter()
        .map(|(id, preset)| {
            let mut cells = std::collections::BTreeSet::new();
            for name in &preset.suites {
                let s = suite(name)?;
                for target in &s.targets {
                    if preset.targets.iter().any(|t| {
                        t == "suite-targets" || t == target || (t == "host" && target == HOST)
                    }) {
                        cells.insert(cell_id(&s, target));
                    }
                }
            }
            Ok((id, cells))
        })
        .collect()
}
pub(crate) fn pin(limits: &crate::Limits) -> Result<critx_wire::Sha256Hex> {
    let entries = ENTRIES
        .iter()
        .map(|(key, bytes)| binding(key, bytes))
        .collect::<Result<Vec<_>>>()?;
    Ok(critx_wire::sha256_hex(&critx_wire::inventory_bytes(
        &entries, limits,
    )?))
}

pub fn capabilities() -> Value {
    json!({"catalog_sha256":pin(&crate::Limits::default()).ok(),"version":env!("CARGO_PKG_VERSION"),"commands":["check","run","verify","package"],"host":HOST,"profiles":["portable","extended","linux-native","infrastructure-smoke"],"suites":ENTRIES.iter().filter_map(|(k,_)|k.strip_prefix("suites/")?.strip_suffix(".toml")).collect::<Vec<_>>()})
}

/// Resolve a built-in recipe driver to its installed definition. The catalog
/// supplies the executable and arguments independently of project data.
///
/// # Errors
/// A custom driver has no installed selection, or the definition is missing.
#[cfg_attr(
    test,
    expect(
        dead_code_pub_in_binary,
        unused_attributes,
        reason = "J-FALSE-POSITIVE: libtest excludes the public catalog consumers in tests/verifiers.rs"
    )
)]
pub fn verifier(driver: critx_protocol::verification::VerifierDriver) -> Result<Tool> {
    use critx_protocol::verification::VerifierDriver as Driver;
    tool(match driver {
        Driver::CargoNextest => "test",
        Driver::CargoTest => "doctest",
        Driver::CTest => "ctest",
        Driver::GTest => "gtest",
        Driver::Clippy => "clippy",
        Driver::Miri => "miri",
        Driver::ClangTidy => "clang-tidy",
        Driver::Cppcheck => "cppcheck",
        Driver::Kani => "kani",
        Driver::Cbmc => "cbmc",
        Driver::FramaCWp => "frama-c-wp",
        Driver::Lean => "lean",
        Driver::Z3 => "z3",
        Driver::CustomPinned => return Err(invalid("custom verifier requires an independent pin")),
    })
}
