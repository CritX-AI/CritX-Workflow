//! Plan-bound native stages driven through `run`, the host's own scratch directory, the
//! runner's selection, CERT and the publisher. Only the process launch is substituted. Each
//! case runs in a child test process whose home, Cargo home, state, configuration, cache,
//! runtime and temporary directories (under every platform's names) lie in the fixture. A
//! Cargo configuration above the fixture's runtime directory stands for the developer's own.
use super::*;
use critx_runners::{Exit, Invocation, catalog};
use std::{fs, path::PathBuf, process::Command};

const CASE: &str = "CRITX_RUNNER_FIXTURE_CASE";
const FIXTURE: &str = "CRITX_RUNNER_FIXTURE_DIR";
const CHILD: &str = "lifecycle::runner::tests::plan_bound_stage_in_its_own_process";
const SUITE: &str = "infrastructure-smoke";
const BINARY: &str = "critx-test-chain-smoke";
const TESTS: [&str; 2] = [
    "tests::byte_bound_source_expectation",
    "tests::ordinary_unit_test",
];
const AMBIENT: &str = "[net]\noffline = true\n";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Case {
    Pass,
    MissingMember,
    Unbound,
    ChangedProducer,
    UnlistedSuite,
    StatusOmitted,
    AllUnlisted,
    WorkspaceConfiguration,
    IncompleteDiscovery,
    FailedUnbound,
    FailedWithOmission,
    TrackedInclude,
}
impl Case {
    const ALL: [Self; 12] = [
        Self::Pass,
        Self::MissingMember,
        Self::Unbound,
        Self::ChangedProducer,
        Self::UnlistedSuite,
        Self::StatusOmitted,
        Self::AllUnlisted,
        Self::WorkspaceConfiguration,
        Self::IncompleteDiscovery,
        Self::FailedUnbound,
        Self::FailedWithOmission,
        Self::TrackedInclude,
    ];
    fn name(self) -> &'static str {
        match self {
            Self::Pass => "pass",
            Self::MissingMember => "missing-member",
            Self::Unbound => "unbound",
            Self::ChangedProducer => "changed-producer",
            Self::UnlistedSuite => "unlisted-suite",
            Self::StatusOmitted => "status-omitted",
            Self::AllUnlisted => "all-unlisted",
            Self::WorkspaceConfiguration => "workspace-configuration",
            Self::IncompleteDiscovery => "incomplete-discovery",
            Self::FailedUnbound => "failed-unbound",
            Self::FailedWithOmission => "failed-with-omission",
            Self::TrackedInclude => "tracked-include",
        }
    }
    fn current() -> Option<Self> {
        let name = std::env::var(CASE).ok()?;
        Self::ALL.into_iter().find(|case| case.name() == name)
    }
    fn bound(self) -> bool {
        !matches!(self, Self::Unbound | Self::FailedUnbound)
    }
    /// The stages whose examination passes, stated independently of the run's own rows:
    /// exactly these get an examined-stage marker, in both journals.
    fn marked(self) -> &'static [&'static str] {
        match self {
            Self::Pass => &["build", "discover", "test", "doctest"],
            Self::MissingMember | Self::FailedUnbound | Self::FailedWithOmission => {
                &["build", "discover"]
            }
            Self::Unbound | Self::ChangedProducer => &["build", "discover", "doctest"],
            Self::UnlistedSuite
            | Self::StatusOmitted
            | Self::AllUnlisted
            | Self::IncompleteDiscovery => &["build", "doctest"],
            Self::WorkspaceConfiguration => &["discover", "test", "doctest"],
            // Every Cargo stage reads a tracked configuration that includes another file.
            Self::TrackedInclude => &[],
        }
    }
    /// The stage in which the launcher leaves a Cargo configuration in the copied workspace.
    fn plants(self) -> Option<&'static str> {
        match self {
            Self::WorkspaceConfiguration => Some("--no-run"),
            Self::IncompleteDiscovery => Some("nextest list"),
            Self::FailedWithOmission => Some("nextest run"),
            _ => None,
        }
    }
}

/// The launch seam `dispatch` uses in a child process; nothing else is replaced.
pub(super) fn launcher() -> Option<fn(Invocation<'_>) -> std::io::Result<Exit>> {
    Case::current().map(|_| launch as fn(Invocation<'_>) -> std::io::Result<Exit>)
}

fn discovery(case: Case) -> Result<Vec<u8>> {
    let cases = TESTS
        .iter()
        .map(|name| {
            (
                (*name).to_owned(),
                json!({"filter-match":{"status":"matches"},"ignored":false,"kind":"test"}),
            )
        })
        .collect::<serde_json::Map<_, _>>();
    let mut suites = serde_json::Map::new();
    let (first, count) = if case == Case::AllUnlisted {
        (
            json!({"binary-id":BINARY,"status":"skipped","testcases":{}}),
            0,
        )
    } else {
        (
            json!({"binary-id":BINARY,"status":"listed","testcases":cases}),
            TESTS.len(),
        )
    };
    suites.insert(BINARY.into(), first);
    // A second binary with no cases: the test count still matches.
    match case {
        Case::UnlistedSuite => {
            suites.insert(
                "other-binary".into(),
                json!({"binary-id":"other-binary","status":"unsupported-status","testcases":{}}),
            );
        }
        Case::StatusOmitted => {
            suites.insert(
                "other-binary".into(),
                json!({"binary-id":"other-binary","testcases":{}}),
            );
        }
        _ => {}
    }
    Ok(canonical_json_bytes(
        &json!({"rust-suites":suites,"test-count":count}),
    )?)
}

fn junit(names: &[&str]) -> String {
    let count = names.len().to_string();
    let mut report = String::new();
    for part in [
        "<testsuites tests=\"",
        &count,
        "\" failures=\"0\"><testsuite name=\"",
        BINARY,
        "\" tests=\"",
        &count,
        "\" failures=\"0\">",
    ] {
        report.push_str(part);
    }
    for name in names {
        for part in [
            "<testcase classname=\"",
            BINARY,
            "\" name=\"",
            name,
            "\"></testcase>",
        ] {
            report.push_str(part);
        }
    }
    report.push_str("</testsuite></testsuites>");
    report
}

fn files_named(dir: &Path, suffix: &str, found: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            files_named(&path, suffix, found)?;
        } else if path.to_string_lossy().ends_with(suffix) {
            found.push(path);
        }
    }
    Ok(())
}

#[expect(
    clippy::needless_pass_by_value,
    reason = "J-INTERFACE: the signature is the runner's launch boundary, which takes the invocation by value."
)]
fn launch(invocation: Invocation<'_>) -> std::io::Result<Exit> {
    let case = Case::current().ok_or_else(|| std::io::Error::other("no fixture case"))?;
    let other = std::io::Error::other;
    let fixture = PathBuf::from(std::env::var_os(FIXTURE).ok_or_else(|| other("no fixture"))?);
    let argv = invocation.argv.join(" ");
    let mut code = 0;
    if argv.contains("nextest list") {
        fs::write(
            invocation.stdout,
            discovery(case).map_err(std::io::Error::other)?,
        )?;
    } else if argv.contains("nextest run") {
        let observed = if case == Case::AllUnlisted {
            Vec::new()
        } else {
            TESTS
                .iter()
                .copied()
                .skip(usize::from(case == Case::MissingMember))
                .collect::<Vec<_>>()
        };
        let report = invocation.cwd.join(".test-chain-nextest/ci/junit.xml");
        fs::create_dir_all(report.parent().ok_or_else(|| other("parent"))?)?;
        fs::write(report, junit(&observed))?;
        if matches!(case, Case::FailedUnbound | Case::FailedWithOmission) {
            code = 101;
        }
        if case == Case::ChangedProducer {
            // The discovery original changes after its stage was published.
            let mut found = Vec::new();
            files_named(
                &fixture.join("home/.local/state"),
                "-discover.json",
                &mut found,
            )?;
            for path in found {
                let mut bytes = fs::read(&path)?;
                bytes.push(b'\n');
                fs::write(&path, bytes)?;
            }
        }
    } else {
        fs::write(invocation.stdout, b"fixture stage\n")?;
    }
    if case.plants().is_some_and(|stage| argv.contains(stage)) {
        // The stage leaves a configuration in the copied workspace, where Cargo runs.
        fs::create_dir_all(invocation.cwd.join(".cargo"))?;
        fs::write(
            invocation.cwd.join(".cargo/config.toml"),
            "# written by a stage\n",
        )?;
    }
    Ok(Exit {
        termination: protocol::Termination::Code(code),
        containment: "fixture launcher".into(),
    })
}

/// A checkout with one frozen native cell. `bound` lists the native test definition in the
/// catalog of `.critx/workflow.json`; Workflow adds its policy to the context rules.
fn checkout(root: &Path, bound: bool, tracked_include: bool) -> Result<RepositoryRoot> {
    let (name, profile) = protocol::BUILTIN_PROFILES
        .iter()
        .find(|(name, _)| name.contains("/quick/"))
        .ok_or("missing quick profile")?;
    let parent = critx_cert::reference(
        &Bytes::of(Key::parse(name)?, profile),
        protocol::Profile::FORMAT,
    );
    fs::create_dir_all(root.join(".critx/profiles/local"))?;
    fs::write(
        root.join(".critx/profiles/local/1.0.0.json"),
        json!({"format":protocol::Profile::FORMAT,"name":"local","version":"1.0.0","extends":parent,"steps":{"plan":true}}).to_string(),
    )?;
    fs::write(
        root.join("critx-guidelines.lock"),
        include_bytes!("../../../../../critx-guidelines.lock"),
    )?;
    let lib = include_bytes!("../../../../critx-runners/catalog/fixtures/rust-smoke/src/lib.rs");
    for (file, bytes) in [
        (
            "rust-smoke/Cargo.toml",
            include_bytes!("../../../../critx-runners/catalog/fixtures/rust-smoke/Cargo.toml")
                .as_slice(),
        ),
        (
            "rust-smoke/Cargo.lock",
            include_bytes!("../../../../critx-runners/catalog/fixtures/rust-smoke/Cargo.lock"),
        ),
        (
            "rust-smoke/expected.txt",
            include_bytes!("../../../../critx-runners/catalog/fixtures/rust-smoke/expected.txt"),
        ),
        ("rust-smoke/src/lib.rs", lib),
    ] {
        let path = root.join(file);
        fs::create_dir_all(path.parent().ok_or("missing parent")?)?;
        fs::write(path, bytes)?;
    }
    if tracked_include {
        // Committed with the sources; it names a file outside them.
        fs::create_dir_all(root.join("rust-smoke/.cargo"))?;
        fs::write(
            root.join("rust-smoke/.cargo/config.toml"),
            "include = \"../../../team.toml\"\n",
        )?;
    }
    let mut catalog_keys = Vec::new();
    if bound {
        fs::create_dir(root.join("tools"))?;
        for name in ["tools/test.toml", "tools/required-tests-passed.policy.json"] {
            fs::write(root.join(name), catalog::entry(name)?)?;
        }
        catalog_keys.push("tools/test.toml");
    }
    fs::write(
        root.join(".critx/workflow.json"),
        json!({ "catalog": catalog_keys }).to_string(),
    )?;
    freeze(root, lib)
}

/// Write the plan with one native cell, commit the checkout and freeze the plan.
fn freeze(root: &Path, lib: &[u8]) -> Result<RepositoryRoot> {
    let suite = catalog::suite(SUITE)?;
    let source = "rust-smoke/src/lib.rs";
    let mut plan = parse(include_bytes!(
        "../../../tests/fixtures/lifecycle/plan.json"
    ))?;
    let fields = plan.as_object_mut().ok_or("plan object")?;
    fields.insert(
        "scope".into(),
        json!({"subjects":[Bytes::of(Key::parse(source)?, lib)],"outputs":[source],"in":["library"],
            "out":[],"constraints":[],"effects":[],"reversibility":"Revert the library."}),
    );
    fields.insert(
        "criteria".into(),
        json!([{"id":"AC-1","basis":"owner","condition":"The library is clear.","subject":source,
            "claim":"The library adds two values.","checks":[]}]),
    );
    fields.insert(
        "cells".into(),
        json!([{"id":catalog::cell_id(&suite, critx_runners::HOST),"suite":SUITE,"features":[],
            "target":critx_runners::HOST,"units":["library"]}]),
    );
    fs::write(root.join("plan.json"), canonical_json_bytes(&plan)?)?;
    git::git(root, &["init", "-q", "--template="])?;
    git::git(root, &["add", "."])?;
    git::git(
        root,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=f@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-qm",
            "fixture",
        ],
    )?;
    let workspace = RepositoryRoot::open_absolute(root)?;
    prepare_checkouts(
        &workspace,
        Work {
            profile: Some("local@1.0.0".into()),
            base: Some("HEAD".into()),
            source: Some("plan.json".into()),
            ..Default::default()
        },
        None,
        None,
    )?;
    Ok(workspace)
}

/// The published test run keeps its producer and that producer's inventory, and the
/// publisher refuses an examination that does not cite the original it publishes.
fn producer_and_citation(
    root: &RepositoryRoot,
    published: &RecordRef,
    row: &Value,
) -> Result<Value> {
    let mut handle = open(root, "chapter")?;
    let protocol::Record::Run(run) = protocol::decode(
        protocol::Run::FORMAT,
        &handle.0.read(&published.key)?,
        &Limits::default(),
    )?
    else {
        return Err("expected the published test run".into());
    };
    let native = run.native.clone().unwrap_or_default();
    let producer = native
        .iter()
        .find(|edge| {
            edge.format == protocol::Run::FORMAT && edge.key.as_str().ends_with("-discover.json")
        })
        .ok_or("missing discovery producer")?;
    let attempt = handle.attempt(&run.id)?;
    let protocol::Record::Run(discovery) = protocol::decode(
        protocol::Run::FORMAT,
        attempt.get(&producer.key).ok_or("producer not retained")?,
        &Limits::default(),
    )?
    else {
        return Err("expected the discovery run".into());
    };
    let name = row
        .get("run")
        .and_then(Value::as_str)
        .ok_or("missing stage record")?
        .to_owned();
    let dir = PathBuf::from(
        row.get("evidence_dir")
            .and_then(Value::as_str)
            .ok_or("missing evidence directory")?,
    );
    let protocol::Record::Run(original) = protocol::decode(
        protocol::Run::FORMAT,
        &fs::read(dir.join(&name))?,
        &Limits::default(),
    )?
    else {
        return Err("expected the original".into());
    };
    let mut examination = row
        .pointer("/check/examination")
        .cloned()
        .ok_or("missing examination")?;
    *examination.get_mut("subjects").ok_or("missing subjects")? = json!([]);
    let checked = critx_runners::Report {
        exit: 0,
        detail: json!({ "examination": examination }),
    };
    let custody = PathBuf::from(std::env::var_os(FIXTURE).ok_or("no fixture")?)
        .join("home")
        .join("refusal");
    fs::create_dir_all(&custody)?;
    let journal = critx_state::store::FileStore::open_objects(
        &custody,
        "chapter",
        critx_state::store::StoreKind::Mission,
    )?;
    handle.attach_journal(&journal)?;
    let sink = Publisher {
        work: &handle,
        heads: original.observed_commits.clone().unwrap_or_default(),
        appended: RefCell::default(),
    };
    let refused = sink
        .publish(&dir, &name, &original, &checked)
        .err()
        .map_or_else(String::new, |e| e.to_string());
    Ok(json!({
        "producer_retained": true,
        "producer_inventory_retained": attempt.contains_key(&discovery.inputs.key),
        "examination_in_native": native.iter().any(|edge| edge.format == critx_cert::FORMAT),
        "uncited_refusal": refused,
        "uncited_appended": sink.appended.borrow().len(),
    }))
}

#[test]
#[ignore = "runs only as the child process of plan_bound_test_stage_is_credited_only_on_its_own_examination"]
fn plan_bound_stage_in_its_own_process() -> Result<()> {
    let case = Case::current().ok_or("run by the parent test only")?;
    let fixture = PathBuf::from(std::env::var_os(FIXTURE).ok_or("no fixture")?);
    let checkout_dir = fixture.join("checkout");
    fs::create_dir(&checkout_dir)?;
    let root = checkout(&checkout_dir, case.bound(), case == Case::TrackedInclude)?;
    let custody = fixture.join("home").join("custody");
    fs::create_dir(&custody)?;
    let journal = critx_state::store::FileStore::open_objects(
        &custody,
        "chapter",
        critx_state::store::StoreKind::Mission,
    )?;
    let result = run(&root, Some("chapter"), Some(&journal))?;
    let suite_dir = PathBuf::from(
        result
            .get("evidence")
            .and_then(Value::as_str)
            .ok_or("missing evidence")?,
    )
    .join(SUITE);
    let mut rows = result
        .pointer("/detail/cells/0/report/detail/attempted_stages")
        .and_then(Value::as_array)
        .cloned()
        .ok_or_else(|| format!("no stage rows: {result}"))?;
    for row in &mut rows {
        let record = row
            .get("run")
            .and_then(Value::as_str)
            .map(|name| suite_dir.join(name))
            .ok_or("missing stage record")?;
        let original: Value = serde_json::from_slice(&fs::read(record)?)?;
        if let Some(fields) = row.as_object_mut() {
            fields.insert("evidence_dir".into(), json!(suite_dir));
            fields.insert("original".into(), original);
        }
    }
    let handle = open(&root, "chapter")?;
    let mut published = Vec::new();
    for value in result
        .get("runs")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let reference: RecordRef = serde_json::from_value(value.clone())?;
        let protocol::Record::Run(stage) = protocol::decode(
            protocol::Run::FORMAT,
            &handle.0.read(&reference.key)?,
            &Limits::default(),
        )?
        else {
            return Err("expected a published run".into());
        };
        published.push(json!({"stage":stage.stage_id,"reference":reference}));
    }
    drop(handle);
    let mut summary = json!({"exit":result.get("exit"),"rows":rows,"published":published});
    if case == Case::Pass {
        let reference = published
            .iter()
            .find(|p| p.get("stage") == Some(&json!("test")))
            .and_then(|p| p.get("reference"))
            .cloned()
            .ok_or("missing published test run")?;
        let row = rows
            .iter()
            .find(|r| r.get("stage") == Some(&json!("test")))
            .ok_or("missing test row")?;
        let checked = producer_and_citation(&root, &serde_json::from_value(reference)?, row)?;
        summary
            .as_object_mut()
            .ok_or("summary object")?
            .insert("publisher".into(), checked);
    }
    fs::write(
        fixture.join("summary.json"),
        canonical_json_bytes(&summary)?,
    )?;
    Ok(())
}

/// Every examined-stage marker in a journal: its file name and the reference it holds.
fn markers(dir: &Path) -> Result<BTreeMap<String, Value>> {
    let mut found = Vec::new();
    if dir.exists() {
        files_named(dir, ".json", &mut found)?;
    }
    let mut marks = BTreeMap::new();
    for path in found {
        if path
            .parent()
            .and_then(Path::file_name)
            .is_some_and(|name| name == "examined-stages")
        {
            let name = path
                .file_name()
                .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
            marks.insert(name, parse(&fs::read(&path)?)?);
        }
    }
    Ok(marks)
}

fn field<'a>(row: &'a Value, pointer: &str) -> &'a str {
    row.pointer(pointer).and_then(Value::as_str).unwrap_or("")
}

/// The child's environment, closed into the fixture under every platform's names.
fn child(case: Case, fixture: &Path) -> Result<std::process::Output> {
    let home = fixture.join("home");
    for dir in [
        ".local/state",
        ".config",
        ".cache",
        "AppData/Local",
        "AppData/Roaming",
    ] {
        fs::create_dir_all(home.join(dir))?;
    }
    for dir in ["runtime", "tmp", "cargo-home"] {
        fs::create_dir(fixture.join(dir))?;
    }
    // The developer's own Cargo configuration, above the runtime directory Workflow builds in.
    fs::create_dir(fixture.join(".cargo"))?;
    fs::write(fixture.join(".cargo/config.toml"), AMBIENT)?;
    let rustup = std::env::var_os("RUSTUP_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::home_dir().map(|h| h.join(".rustup")))
        .ok_or("no rustup home to read the pinned toolchain from")?;
    let mut command = Command::new(std::env::current_exe()?);
    // Inherit only tool lookup variables and optional LLVM_PROFILE_FILE coverage destination; the rest is the fixture's.
    command.env_clear();
    for name in [
        "PATH",
        "SYSTEMROOT",
        "WINDIR",
        "PATHEXT",
        "COMSPEC",
        "LLVM_PROFILE_FILE",
    ] {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    command
        .args([
            CHILD,
            "--exact",
            "--ignored",
            "--test-threads=1",
            "--nocapture",
        ])
        .env(CASE, case.name())
        .env(FIXTURE, fixture)
        .env("HOME", &home)
        .env("USERPROFILE", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .env("APPDATA", home.join("AppData/Roaming"))
        .env("CARGO_HOME", fixture.join("cargo-home"))
        .env("RUSTUP_HOME", rustup)
        .env("XDG_STATE_HOME", home.join(".local/state"))
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .env("XDG_CACHE_HOME", home.join(".cache"))
        .env("XDG_RUNTIME_DIR", fixture.join("runtime"))
        .env("TMPDIR", fixture.join("tmp"))
        .env("TMP", fixture.join("tmp"))
        .env("TEMP", fixture.join("tmp"));
    Ok(command.output()?)
}

#[test]
fn plan_bound_test_stage_is_credited_only_on_its_own_examination() -> Result<()> {
    for case in Case::ALL {
        let fixture = tempfile::tempdir()?;
        let output = child(case, fixture.path())?;
        assert!(
            output.status.success(),
            "{case:?}: {}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        let summary = parse(&fs::read(fixture.path().join("summary.json"))?)?;
        let rows = summary
            .get("rows")
            .and_then(Value::as_array)
            .ok_or("rows")?;
        let row = |stage: &str| {
            rows.iter()
                .find(|r| r.get("stage") == Some(&json!(stage)))
                .cloned()
                .unwrap_or_default()
        };
        let published = summary
            .get("published")
            .and_then(Value::as_array)
            .ok_or("published")?;
        // The expected stages come from the case, and each expected reference from hashing the
        // run bytes retained in the work store, not from the run's rows or reported digests.
        let mut expected = BTreeMap::new();
        for stage in case.marked() {
            let key = published
                .iter()
                .find(|p| p.get("stage") == Some(&json!(stage)))
                .and_then(|p| p.pointer("/reference/key"))
                .and_then(Value::as_str)
                .ok_or_else(|| format!("{case:?}: {stage} not published"))?;
            let bytes = fs::read(fixture.path().join("checkout").join(key))?;
            let sha = critx_wire::sha256_hex(&bytes);
            expected.insert(
                format!("{sha}.json"),
                json!({"byte_len":bytes.len(),"format":protocol::Run::FORMAT,"key":key,"sha256":sha}),
            );
        }
        assert_eq!(
            markers(&fixture.path().join("home").join("custody"))?,
            expected,
            "{case:?} attached"
        );
        assert_eq!(
            markers(&fixture.path().join("home/.local/state"))?,
            expected,
            "{case:?} local"
        );
        // Every Cargo stage binds the configuration above the fixture by a carried descriptor.
        for stage in rows {
            let inputs = stage
                .pointer("/original/selection/inputs/cargo-configuration")
                .and_then(Value::as_array)
                .ok_or_else(|| format!("{case:?}: no listed configuration in {stage}"))?;
            let dir = PathBuf::from(field(stage, "/evidence_dir"));
            let mut ambient = 0;
            for listed in inputs {
                let descriptor = parse(&fs::read(dir.join(listed.as_str().unwrap_or_default()))?)?;
                assert_eq!(descriptor.get("bytes"), Some(&json!("not carried")));
                ambient += usize::from(
                    descriptor.get("sha256")
                        == Some(&json!(critx_wire::sha256_hex(AMBIENT.as_bytes()))),
                );
            }
            assert_eq!(ambient, 1, "{case:?}: {inputs:?}");
        }
        expect_case(
            case,
            &summary,
            &row("test"),
            &row("discover"),
            &row("build"),
            &row("doctest"),
        )?;
    }
    Ok(())
}

/// What each case must show beyond the marker inventories.
fn expect_case(
    case: Case,
    summary: &Value,
    test: &Value,
    discover: &Value,
    build: &Value,
    doctest: &Value,
) -> Result<()> {
    let exit = summary.get("exit").cloned().unwrap_or_default();
    let beside = |kind: &str| {
        test.pointer("/check/unknown_beside_failure")
            .and_then(Value::as_array)
            .is_some_and(|rows| rows.iter().any(|r| r.get(kind).is_some()))
    };
    let cert_row = |criterion: &str, reason: &str| {
        test.pointer("/check/examination/obligations")
            .and_then(Value::as_array)
            .is_some_and(|rows| {
                rows.iter().any(|r| {
                    field(r, "/criterion") == criterion && field(r, "/reason").starts_with(reason)
                })
            })
    };
    match case {
        Case::Pass => {
            assert_eq!(exit, json!(0), "{test}");
            assert_eq!(field(test, "/examination_outcome"), "pass");
            assert_eq!(
                test.pointer("/check/examination/options/reports/0/report_members"),
                Some(&json!({"discovered":2,"observed":2,"outcome":"pass"}))
            );
            assert_eq!(
                test.pointer("/original/tool_receipt/omissions"),
                Some(&json!([]))
            );
            let sink = summary.get("publisher").ok_or("publisher")?;
            assert_eq!(sink.get("producer_inventory_retained"), Some(&json!(true)));
            assert_eq!(sink.get("examination_in_native"), Some(&json!(true)));
            assert!(
                field(sink, "/uncited_refusal").contains("does not cite the original run"),
                "{sink}"
            );
            assert_eq!(sink.get("uncited_appended"), Some(&json!(0)));
        }
        Case::MissingMember => {
            assert_eq!(exit, json!(1), "{test}");
            assert_eq!(field(test, "/examination_reason"), "missing_result");
            assert!(beside("reason"), "{test}");
        }
        Case::Unbound => {
            assert_eq!(exit, json!(2), "{test}");
            assert_eq!(field(test, "/examination_outcome"), "unknown");
            assert!(field(test, "/next").contains("tools/test.toml"));
        }
        Case::ChangedProducer => {
            assert_eq!(field(test, "/examination_outcome"), "refused");
            assert!(
                field(test, "/refusal").starts_with("binding_mismatch at /native"),
                "{test}"
            );
        }
        Case::UnlistedSuite => {
            assert_eq!(field(test, "/examination_outcome"), "unknown", "{test}");
            assert!(
                cert_row("population", "suite_not_listed:unsupported-status"),
                "{test}"
            );
            assert_eq!(
                test.pointer("/check/unlisted_suites"),
                Some(&json!(["other-binary: unsupported-status"]))
            );
        }
        Case::StatusOmitted => {
            assert_eq!(field(test, "/examination_outcome"), "unknown", "{test}");
            assert!(cert_row("population", "suite_not_listed:none"), "{test}");
            assert_eq!(
                test.pointer("/check/unlisted_suites"),
                Some(&json!(["other-binary: no status"]))
            );
        }
        Case::AllUnlisted => {
            // No tests and nothing enumerated: incomplete, not the empty-population failure.
            assert_eq!(
                field(discover, "/examination_outcome"),
                "unknown",
                "{discover}"
            );
            assert_eq!(field(test, "/examination_outcome"), "unknown", "{test}");
        }
        Case::WorkspaceConfiguration
        | Case::IncompleteDiscovery
        | Case::FailedUnbound
        | Case::FailedWithOmission
        | Case::TrackedInclude => {
            if case == Case::TrackedInclude {
                expect_include_omission(doctest);
            }
            expect_configuration_or_failure(case, &exit, test, discover, build, beside, cert_row);
        }
    }
    Ok(())
}

/// A stage that reads the tracked configuration with an include: its omission, and unknown.
fn expect_include_omission(stage: &Value) {
    assert_eq!(field(stage, "/examination_outcome"), "unknown", "{stage}");
    assert!(
        stage
            .pointer("/original/tool_receipt/omissions")
            .and_then(Value::as_array)
            .is_some_and(|o| o.iter().any(|t| t.as_str().is_some_and(
                |t| t.contains("attempt/workspace: .cargo/config.toml includes another file")
            ))),
        "{stage}"
    );
}

/// The cases about a configuration left in the workspace and about a recorded failure.
fn expect_configuration_or_failure(
    case: Case,
    exit: &Value,
    test: &Value,
    discover: &Value,
    build: &Value,
    beside: impl Fn(&str) -> bool,
    cert_row: impl Fn(&str, &str) -> bool,
) {
    match case {
        Case::WorkspaceConfiguration => {
            assert_eq!(field(build, "/examination_outcome"), "unknown", "{build}");
            assert!(
                build
                    .pointer("/original/tool_receipt/omissions")
                    .and_then(Value::as_array)
                    .is_some_and(|o| o.iter().any(|t| t.as_str().is_some_and(|t| t
                        .contains("attempt/workspace-")
                        && t.contains("appeared")))),
                "{build}"
            );
            assert!(field(build, "/next").starts_with("Keep every Cargo configuration"));
            assert!(
                !field(build, "/next").contains("--scratch"),
                "Workflow offers no such option"
            );
            assert_eq!(field(test, "/examination_outcome"), "pass");
        }
        Case::IncompleteDiscovery => {
            assert_eq!(field(discover, "/outcome"), "completed");
            assert!(
                cert_row("discovery-attempt", "incomplete_discovery"),
                "{test}"
            );
            assert_eq!(field(test, "/examination_outcome"), "unknown");
        }
        Case::FailedUnbound => {
            // A recorded failure stays a failure; the unbound definition stays beside it.
            assert_eq!(exit, &json!(1), "{test}");
            assert_eq!(field(test, "/examination_outcome"), "fail");
            assert!(beside("limitation"), "{test}");
        }
        Case::TrackedInclude => {
            for stage in [build, discover, test] {
                assert_eq!(field(stage, "/examination_outcome"), "unknown", "{stage}");
                assert!(
                    stage
                        .pointer("/original/tool_receipt/omissions")
                        .and_then(Value::as_array)
                        .is_some_and(|o| o.iter().any(|t| t.as_str().is_some_and(|t| t.contains(
                            "attempt/workspace: .cargo/config.toml includes another file"
                        )))),
                    "{stage}"
                );
            }
        }
        Case::FailedWithOmission => {
            assert_eq!(exit, &json!(1), "{test}");
            assert_eq!(field(test, "/examination_outcome"), "fail");
            assert!(beside("omission"), "{test}");
        }
        _ => {}
    }
}
