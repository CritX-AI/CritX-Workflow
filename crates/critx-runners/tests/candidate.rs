//! Command-level candidate checks.
use critx_wire::{Bytes, Key, Limits};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};
#[test]
fn undelivered_report_is_a_structured_failure() -> std::io::Result<()> {
    let (reader, writer) = std::io::pipe()?;
    drop(reader);
    let output = Command::new(env!("CARGO_BIN_EXE_critx-runners"))
        .arg("capabilities")
        .stdout(writer)
        .output()?;
    assert_eq!(output.status.code(), Some(2));
    let record: Value = serde_json::from_slice(&output.stderr)?;
    assert_eq!(record.pointer("/error/code"), Some(&json!("output_failed")));
    assert_eq!(record.pointer("/error/where"), Some(&json!("stdout")));
    Ok(())
}
fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("catalog/fixtures")
}
// Cargo discovers configuration above its working directory even with an isolated CARGO_HOME.
fn cargo_fixture_dir() -> std::io::Result<tempfile::TempDir> {
    let bases = std::iter::once(std::env::temp_dir());
    #[cfg(unix)]
    let bases = bases.chain(["/tmp", "/var/tmp"].into_iter().map(PathBuf::from));
    #[cfg(windows)]
    let bases = bases
        .chain(std::env::var_os("SystemRoot").map(|r| PathBuf::from(r).join("Temp")))
        .chain(std::env::var_os("SystemDrive").map(|d| PathBuf::from(d).join(r"\Temp")));
    cargo_fixture_in(bases)
}
fn cargo_fixture_in(
    bases: impl IntoIterator<Item = impl AsRef<Path>>,
) -> std::io::Result<tempfile::TempDir> {
    let mut builder = tempfile::Builder::new();
    builder.prefix("critx-runner-");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(fs::Permissions::from_mode(0o700));
    }
    for base in bases {
        let Ok(base) = std::path::absolute(base.as_ref()) else {
            continue;
        };
        let Ok(canonical) = base.canonicalize() else {
            continue;
        };
        // Check both paths, but keep Windows verbatim prefixes out of fixture paths.
        if base.ancestors().chain(canonical.ancestors()).all(|parent| {
            let cargo = parent.join(".cargo");
            matches!(cargo.join("config").try_exists(), Ok(false))
                && matches!(cargo.join("config.toml").try_exists(), Ok(false))
        }) && let Ok(dir) = builder.tempdir_in(&base)
        {
            return Ok(dir);
        }
    }
    Err(std::io::Error::other(format!(
        "set the temporary directory to a writable location without an ancestor Cargo config (current: {})",
        std::env::temp_dir().display()
    )))
}
#[test]
fn skips_temp_directories_with_ancestor_cargo_config() -> std::io::Result<()> {
    let root = cargo_fixture_dir()?;
    let configured = root.path().join("configured");
    let tmp = configured.join("tmp");
    fs::create_dir_all(&tmp)?;
    fs::create_dir(configured.join(".cargo"))?;
    for name in ["config.toml", "config"] {
        let config = configured.join(".cargo").join(name);
        fs::write(&config, "")?;
        assert!(cargo_fixture_in([&tmp]).is_err());
        let dir = cargo_fixture_in([tmp.as_path(), root.path()])?;
        assert_eq!(
            dir.path().parent(),
            Some(std::path::absolute(root.path())?.as_path())
        );
        fs::remove_file(config)?;
    }
    Ok(())
}
fn git(src: &Path) -> Command {
    let mut cmd = Command::new("git");
    for (key, _) in std::env::vars_os().filter(|(k, _)| k.to_string_lossy().starts_with("GIT_")) {
        cmd.env_remove(key);
    }
    cmd.env("GIT_CONFIG_NOSYSTEM", "1")
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .env("GIT_TEMPLATE_DIR", "")
        .current_dir(src);
    cmd
}
fn copy(src: &Path, dst: &Path) {
    fs::create_dir_all(dst).unwrap();
    if !src.ancestors().any(|p| p.join(".git").exists()) {
        for entry in src.read_dir().unwrap() {
            let entry = entry.unwrap();
            let target = dst.join(entry.file_name());
            if entry.file_type().unwrap().is_dir() {
                copy(&entry.path(), &target);
            } else {
                fs::copy(entry.path(), target).unwrap();
            }
        }
        return;
    }
    let paths = git(src)
        .args(["ls-files", "-z", "--", "."])
        .output()
        .expect("run git ls-files; Git must be on PATH");
    assert!(paths.status.success());
    for name in std::str::from_utf8(&paths.stdout)
        .unwrap()
        .split_terminator('\0')
    {
        if name.split('/').any(|p| p == ".dd-12") {
            continue;
        }
        let target = dst.join(name);
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        fs::copy(src.join(name), target).unwrap();
    }
}
fn data(p: &Path) -> Value {
    serde_json::from_slice(&fs::read(p).unwrap()).unwrap()
}
fn put(p: &Path, v: &Value) {
    fs::write(p, critx_wire::canonical_json_bytes(v).unwrap()).unwrap();
}
fn seal(p: &Path) {
    let i = p.join("source-inventory.json");
    let old = data(&i);
    let mut rows = vec![];
    for r in old["entries"].as_array().unwrap() {
        let k = r["key"].as_str().unwrap();
        rows.push(Bytes::of(
            Key::parse(k).unwrap(),
            &fs::read(p.join(k)).unwrap(),
        ));
    }
    fs::write(
        i,
        critx_wire::inventory_bytes(&rows, &Limits::default()).unwrap(),
    )
    .unwrap();
}
fn cmd(args: &[&str], path: &Path, opts: &[&str]) -> (i32, Value) {
    let o = Command::new(env!("CARGO_BIN_EXE_critx-runners"))
        .args(args)
        .arg(path)
        .args(opts)
        .output()
        .unwrap();
    let status = o.status.code().unwrap();
    (
        status,
        serde_json::from_slice(if !o.stdout.is_empty() {
            &o.stdout
        } else {
            &o.stderr
        })
        .unwrap(),
    )
}
#[test]
fn failure_and_missing_body_need_no_tools() {
    let d = tempfile::tempdir().unwrap();
    copy(&fixtures().join("failed-test"), d.path());
    let k = d.path().join("a1-test.json");
    assert_eq!(
        data(&k)["tool_receipt"]["configuration"]["cargo_stderr"],
        "retained locally"
    );
    let o = cmd(&["check"], &k, &[]);
    assert_eq!(o.0, 1, "{}", o.1);
    assert_eq!(
        o.1["detail"]["recorded_failing_tests"],
        json!(["fixture::checks::addition"])
    );
    fs::remove_file(d.path().join("a1-test/report")).unwrap();
    let o = cmd(&["check"], &k, &[]);
    assert_eq!(o.0, 2);
    assert!(o.1.to_string().contains("a1-test/report"));
}
use std::io::{Error as IoError, Result as IoResult};
fn at<'a>(v: &'a mut Value, p: &str) -> IoResult<&'a mut Value> {
    v.pointer_mut(p)
        .ok_or_else(|| IoError::other(format!("missing {p}")))
}
fn utf8(p: &Path) -> IoResult<&str> {
    p.to_str()
        .ok_or_else(|| IoError::other("non-UTF8 fixture path"))
}
#[test]
fn completion_policy_does_not_credit_a_nextest_population() -> Result<(), Box<dyn std::error::Error>>
{
    let d = tempfile::tempdir()?;
    copy(&fixtures().join("failed-test"), d.path());
    let path = d.path().join("a1-test.json");
    let mut run = data(&path);
    let report = b"<testsuites tests='1' failures='0'><testsuite name='fixture'><testcase classname='fixture' name='checks::addition'/></testsuite></testsuites>";
    fs::write(d.path().join("a1-test/report"), report)?;
    *at(&mut run, "/outputs")? = json!([Bytes::of(Key::parse("a1-test/report")?, report)]);
    *at(&mut run, "/outcome")? = json!("completed");
    *at(&mut run, "/tool_receipt/termination")? = json!({"code":0});
    put(&path, &run);
    let (exit, result) = cmd(&["check"], &path, &[]);
    assert_eq!(exit, 2, "{result}");
    assert_eq!(
        result.pointer("/detail/limitation").and_then(Value::as_str),
        Some("nextest discovery/member policy reader required")
    );
    assert_eq!(
        result.pointer("/detail/examination/expected"),
        Some(&json!([]))
    );
    Ok(())
}
fn verify(p: &Path, extra: &[&str]) -> (i32, Value) {
    let d = tempfile::tempdir().unwrap();
    let out = d.path().join("fresh");
    let mut opts = vec!["--out", out.to_str().unwrap()];
    opts.extend(extra);
    cmd(&["verify"], p, &opts)
}
fn plan_fixture(root: &Path) -> std::io::Result<()> {
    copy(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("../critx-state/tests/fixtures/lifecycle"),
        root,
    );
    fs::create_dir(root.join(".critx"))?;
    fs::create_dir_all(root.join("repo/src"))?;
    fs::write(root.join("repo/src/lib.rs"), b"A")
}
#[test]
fn synthetic_sender_and_explicit_matrices() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path();
    fs::write(root.join("subject.json"), b"{}").unwrap();
    let evidence = root.join("run");
    let mut command = Command::new(env!("CARGO_BIN_EXE_critx-runners"));
    let mut forbidden = vec![];
    for name in [
        "HOME",
        "RUSTUP_HOME",
        "LANG",
        "USERPROFILE",
        "LOCALAPPDATA",
        "LIB",
        "INCLUDE",
        "LIBPATH",
        "PROGRAMDATA",
        "PROGRAMFILES",
        "PROGRAMFILES(X86)",
    ] {
        let value = root.join(format!("synthetic-{name}"));
        command.env(name, &value);
        forbidden.push(value.into_os_string());
    }
    let path = std::env::join_paths(
        std::iter::once(root.join("synthetic-bin"))
            .chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
    )
    .unwrap();
    command.env("PATH", &path);
    forbidden.push(path);
    // Windows requires the actual SYSTEMROOT to launch a stage.
    if let Some(v) = std::env::var_os("SYSTEMROOT") {
        forbidden.push(v);
    }
    let run = command
        .args(["run", "json-syntax", "--workspace"])
        .arg(root)
        .arg("--out")
        .arg(&evidence)
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "{} {}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    let pkg = root.join("package");
    assert_eq!(
        cmd(
            &["package"],
            &evidence.join("a1-json-syntax.json"),
            &[pkg.to_str().unwrap()]
        )
        .0,
        0
    );
    let inventory = data(&pkg.join("source-inventory.json"));
    for key in inventory["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["key"].as_str().unwrap())
        .chain(["source-inventory.json"])
    {
        let bytes = fs::read(pkg.join(key)).unwrap();
        let text = String::from_utf8_lossy(&bytes);
        for value in &forbidden {
            let path = value.to_string_lossy();
            let escaped = serde_json::to_string(path.as_ref()).unwrap();
            assert!(
                !text.contains(path.as_ref())
                    && !text.contains(escaped.trim_matches('"'))
                    && !text.contains(critx_wire::sha256_hex(value.as_encoded_bytes()).as_str()),
                "{key}"
            );
        }
    }
    let (exit, observed) = verify(&pkg, &[]);
    assert_eq!(exit, 0, "{observed}");
    assert!(
        observed["detail"]["completeness"]
            .as_str()
            .unwrap()
            .contains("--preset json-syntax")
    );
    let (exit, native) = verify(&pkg, &["--preset", "json-syntax"]);
    assert_eq!(exit, 2, "{native}");
    assert!(
        native["detail"]["cells"]
            .as_array()
            .unwrap()
            .iter()
            .all(|c| c["cell_id"].as_str().unwrap().starts_with("json-syntax-"))
    );
    let plans = root.join("plans");
    let setup = plan_fixture(&plans);
    assert!(setup.is_ok(), "{setup:?}");
    let path = plans.join("plan.json");
    let mut plan = data(&path);
    let cell = &native["detail"]["cells"][0]["cell_id"];
    plan["cells"] = json!([{"id":cell,"features":[],"target":critx_runners::HOST,"suite":"json-syntax","units":["library"]}]);
    put(&path, &plan);
    let (exit, verified) = verify(&pkg, &["--plan", path.to_str().unwrap()]);
    assert_eq!(exit, 2, "{verified}");
    let row = &verified["detail"]["cells"][0];
    assert_eq!(row["recorded_plans"], json!({"json-syntax": null}));
    assert_eq!(row["blocked"], "recorded under another plan or none");

    // The same cell, now actually recorded under the frozen plan.
    let pin = critx_cert::reference(
        &Bytes::of(Key::parse("plan.json").unwrap(), &fs::read(&path).unwrap()),
        critx_protocol::Plan::FORMAT,
    );
    let planned = root.join("planned");
    let mut opts = critx_runners::RunOptions::new(root, &planned);
    opts.basis = critx_runners::Basis::Plan(&pin);
    opts.plan_root = Some(&plans);
    let report = critx_runners::run("json-syntax", &opts).unwrap();
    let run = &report.detail["attempted_stages"][0]["run"];
    let planned_pkg = root.join("planned-package");
    let (code, package) = cmd(
        &["package"],
        &planned.join(run.as_str().unwrap()),
        &[planned_pkg.to_str().unwrap()],
    );
    assert_eq!(code, 0, "{package}");
    let (code, checked) = verify(&planned_pkg, &["--plan", path.to_str().unwrap()]);
    assert_eq!(code, 0, "{checked}");
    let row = &checked["detail"]["cells"][0];
    assert_eq!(row["recorded_plans"]["json-syntax"], json!(pin));
    assert_eq!(row["reproduction"][0]["exact"], true);
    let renamed = plans.join("recipient-plan.json");
    fs::copy(&path, &renamed).unwrap();
    let (code, checked) = verify(&planned_pkg, &["--plan", renamed.to_str().unwrap()]);
    assert_eq!(code, 0, "{checked}");
    let row = &checked["detail"]["cells"][0];
    assert_eq!(row["recorded_plans"]["json-syntax"]["key"], "plan.json");
    assert_eq!(row["selected_plan_key"], "recipient-plan.json");
    plan["objective"] = json!("Verify a different plan");
    put(&path, &plan);
    let (code, checked) = verify(&planned_pkg, &["--plan", path.to_str().unwrap()]);
    assert_eq!(code, 2, "{checked}");
    assert_eq!(
        checked["detail"]["cells"][0]["blocked"],
        "recorded under another plan or none"
    );
}
#[test]
fn native_scanners_check_original_bytes_without_python() -> Result<(), Box<dyn std::error::Error>> {
    let repeated = br#"[{"secret":1,"\u0073ecret":2,"secret":3},{"secret":{"":0,"":null}}]"#;
    let invalid = br#"{"secret":1,"secret":2} false"#;
    for (suite, subject, expected, findings) in [
        (
            "json-keys",
            repeated.as_slice(),
            1,
            json!([{"code":"duplicate-key","count":3}]),
        ),
        (
            "json-keys",
            invalid.as_slice(),
            1,
            json!([{"code":"invalid-json","count":1}]),
        ),
        ("json-syntax", repeated.as_slice(), 0, json!([])),
        (
            "json-syntax",
            invalid.as_slice(),
            1,
            json!([{"ruleId":"syntax","level":"error","message":{"text":"Invalid JSON"},"locations":[{"physicalLocation":{"artifactLocation":{"uri":"subject.json"}}}]}]),
        ),
    ] {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let run = root.join("run");
        let pkg = root.join("package");
        fs::write(root.join("subject.json"), subject)?;
        let output = Command::new(env!("CARGO_BIN_EXE_critx-runners"))
            .args(["run", suite, "--workspace"])
            .arg(root)
            .arg("--out")
            .arg(&run)
            .env("PATH", root)
            .output()?;
        assert_eq!(output.status.code(), Some(expected), "{output:?}");
        let record = run.join(format!("a1-{suite}.json"));
        let receipt = data(&record);
        assert_eq!(receipt.pointer("/outcome"), Some(&json!("completed")));
        assert_eq!(receipt.pointer("/tool_receipt/argv"), Some(&json!([suite])));
        assert_eq!(
            receipt.pointer("/tool_receipt/tool/version"),
            Some(&json!(format!("{suite}@2")))
        );
        let identity = critx_wire::sha256_hex(critx_runners::catalog::entry("tools/json-scan.rs")?);
        assert_eq!(
            receipt.pointer("/tool_receipt/tool/sha256"),
            Some(&json!(identity))
        );
        let report = data(&run.join(format!("a1-{suite}/diagnostics")));
        assert!(!report.to_string().contains("secret"));
        let pointer = if suite == "json-keys" {
            "/findings"
        } else {
            "/runs/0/results"
        };
        assert_eq!(report.pointer(pointer), Some(&findings));
        assert_eq!(cmd(&["package"], &record, &[utf8(&pkg)?]).0, 0);
        assert_eq!(fs::read(pkg.join("subject.json"))?, subject);
        let (status, replay) = verify(&pkg, &[]);
        assert_eq!(status, expected, "{replay}");
        assert_eq!(
            replay.pointer("/detail/cells/0/reproduction/0/exact"),
            Some(&json!(true))
        );
        fs::write(pkg.join("subject.json"), b"{}")?;
        seal(&pkg);
        assert_eq!(verify(&pkg, &[]).0, 2);
    }
    Ok(())
}

#[test]
fn scanner_distinguishes_invalid_syntax_from_input_refusal()
-> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let source = root.join("subject.json");
    let valid = json!([]);
    let invalid = json!([{"code":"invalid-json","count":1}]);
    let repeated = json!([{"code":"duplicate-key","count":1}]);
    let wide: Vec<u8> =
        r#"{"𝄞":1,"\uD834\uDD1E":2}"#.encode_utf16().flat_map(u16::to_be_bytes).collect();
    for (i, (bytes, expected)) in [
        (wide, &repeated),
        (
            br#"[{"a":1},{"a":-0.1e+999},false,true,null]"#.to_vec(),
            &valid,
        ),
        (b"[NaN]".to_vec(), &invalid),
        (b"01".to_vec(), &invalid),
        (b"1e-".to_vec(), &invalid),
        (br#""\q""#.to_vec(), &invalid),
        (vec![b'"', 255, b'"'], &invalid),
        (vec![b'8'; 4300], &valid),
        (vec![b'8'; 4301], &invalid),
        (b"[{},]".to_vec(), &invalid),
        (br#"{"a":[],}"#.to_vec(), &invalid),
        (br#"{"a":[{"a":0}],"a":{}}"#.to_vec(), &repeated),
        (br#"[{"a":1]]"#.to_vec(), &invalid),
    ]
    .into_iter()
    .enumerate()
    {
        fs::write(&source, bytes)?;
        let out = root.join(format!("run-{i}"));
        let report = critx_runners::run("json-keys", &critx_runners::RunOptions::new(root, &out))?;
        assert_eq!(report.exit, u8::from(expected != &valid), "{report:?}");
        assert_eq!(
            data(&out.join("a1-json-keys/diagnostics")).get("findings"),
            Some(expected)
        );
    }
    fs::File::create(&source)?.set_len((64 << 20) + 1)?;
    let (exit, refused) = cmd(
        &["run", "json-keys", "--workspace"],
        root,
        &["--out", utf8(&root.join("oversize"))?],
    );
    assert_eq!(exit, 2);
    assert_eq!(
        refused.pointer("/error/code"),
        Some(&json!("limit_exceeded"))
    );
    Ok(())
}

// Run the embedded executable on its real main stack, not the libtest thread.
#[test]
fn native_scanner_container_limit() -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    for (kind, open, close) in [("array", "[", "]"), ("object", r#"{"a":"#, "}")] {
        for depth in [989, 990, 991] {
            let subject = format!("{}null{}", open.repeat(depth), close.repeat(depth));
            fs::write(root.join("subject.json"), subject)?;
            for suite in ["json-keys", "json-syntax"] {
                let out = root.join(format!("{suite}-{depth}-{kind}"));
                let run = critx_runners::run(suite, &critx_runners::RunOptions::new(root, &out))?;
                assert_eq!(run.exit, u8::from(depth > 990), "{run:?}");
                let report = data(&out.join(format!("a1-{suite}/diagnostics")));
                let (pointer, error) = if suite == "json-keys" {
                    ("/findings/0/code", "invalid-json")
                } else {
                    ("/runs/0/results/0/ruleId", "syntax")
                };
                assert_eq!(
                    report.pointer(pointer).and_then(Value::as_str),
                    (depth > 990).then_some(error)
                );
            }
        }
    }
    Ok(())
}

#[test]
fn native_scanner_replay_refuses_resealed_command_or_tool() -> Result<(), Box<dyn std::error::Error>>
{
    let temp = tempfile::tempdir()?;
    let package = temp.path().join("package");
    copy(&fixtures().join("sample"), &package);
    let path = package.join("a1-json-keys.json");
    let original = data(&path);
    for (field, replacement) in [
        ("/tool_receipt/argv", json!(["json-syntax"])),
        ("/tool_receipt/tool/version", json!("json-keys@1")),
        ("/tool_receipt/tool/sha256", json!("0".repeat(64))),
    ] {
        let mut record = original.clone();
        *at(&mut record, field)? = replacement;
        put(&path, &record);
        seal(&package);
        let out = temp.path().join("no-attempt");
        let (status, reason) = cmd(&["verify"], &package, &["--out", utf8(&out)?]);
        assert_eq!(status, 2, "{reason}");
        assert!(!out.exists());
    }
    Ok(())
}

#[test]
fn exact_and_satisfaction_are_independent() {
    let p = fixtures().join("sample");
    let o = verify(&p, &[]);
    if critx_runners::HOST == "x86_64-unknown-linux-gnu" {
        assert_eq!(o.0, 1, "{}", o.1);
        let d = &o.1["detail"];
        assert_eq!(d["inventory"], "self_consistency");
        assert_eq!(d["cells"][0]["reproduction"][0]["exact"], true);
        assert!(d["completeness"].as_str().unwrap().contains("observed"));
    } else {
        // The shipped sender froze a Linux cell; never substitute this host's target.
        assert_eq!(o.0, 2, "{}", o.1);
        assert_eq!(
            o.1["detail"]["cells"][0]["blocked"],
            "matching native runner required"
        );
    }
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("src");
    fs::create_dir(&src).unwrap();
    fs::write(src.join("subject.json"), b"{\"a\":1}").unwrap();
    let run = tmp.path().join("run");
    assert_eq!(
        cmd(
            &["run", "json-keys", "--workspace"],
            &src,
            &["--out", run.to_str().unwrap()]
        )
        .0,
        0
    );
    let pkg = tmp.path().join("pkg");
    let record = run.join("a1-json-keys.json");
    assert_eq!(cmd(&["package"], &record, &[pkg.to_str().unwrap()]).0, 0);
    let o = verify(&pkg, &[]);
    assert_eq!(o.0, 0, "expected a local data-only reproduction: {}", o.1);
    assert_eq!(o.1["detail"]["cells"][0]["reproduction"][0]["exact"], true);
    let rk = pkg.join("a1-json-keys.json");
    let mut r = data(&rk);
    let k = "a1-json-keys/diagnostics";
    let b = b"{ \"findings\": [] }\n";
    fs::write(pkg.join(k), b).unwrap();
    r["outputs"][0] = json!(Bytes::of(Key::parse(k).unwrap(), b));
    put(&rk, &r);
    seal(&pkg);
    let pin = critx_wire::sha256_hex(&fs::read(pkg.join("source-inventory.json")).unwrap());
    let o = verify(&pkg, &["--expected-inventory-sha256", pin.as_str()]);
    assert_eq!(o.0, 1, "{}", o.1);
    assert_eq!(
        o.1["detail"]["inventory"],
        "sender_inventory_correspondence"
    );
    let cell = &o.1["detail"]["cells"][0];
    assert_eq!(cell["reproduction"][0]["exact"], false);
    assert_eq!(cell["fresh"]["exit"], 0);
}

// Bind the changed definition at both inventory levels so admission must
// compare the sender's definition with the installed catalog.
fn replace_suite(
    package: &Path,
    suite: &str,
    bytes: &[u8],
) -> Result<(), Box<dyn std::error::Error>> {
    let limits = Limits::default();
    let key = Key::parse(&format!("suites/{suite}.toml"))?;
    fs::write(package.join(key.as_str()), bytes)?;
    let manifest = data(&package.join("verification/manifest.json"));
    for stage in manifest
        .pointer("/checks/0/stages")
        .and_then(Value::as_array)
        .ok_or("stages")?
    {
        let path = package.join(text_field(stage, "/selection_run")?);
        let mut record = data(&path);
        let inputs = package.join(text_field(&record, "/inputs/key")?);
        let mut entries = critx_wire::read_inventory(&fs::read(&inputs)?, &limits)?;
        let entry = entries.iter_mut().find(|e| e.key == key).ok_or("suite")?;
        *entry = Bytes::of(key.clone(), bytes);
        let updated = critx_wire::inventory_bytes(&entries, &limits)?;
        fs::write(inputs, &updated)?;
        *at(&mut record, "/inputs/byte_len")? = json!(updated.len());
        *at(&mut record, "/inputs/sha256")? = json!(critx_wire::sha256_hex(&updated));
        put(&path, &record);
    }
    seal(package);
    Ok(())
}

#[test]
fn revision_two_rejects_the_former_regen_package_set() -> Result<(), Box<dyn std::error::Error>> {
    let dir = cargo_fixture_dir()?;
    let src = dir.path().join("src");
    copy(&fixtures().join("rust-smoke"), &src);
    let run = dir.path().join("run");
    let package = dir.path().join("package");
    let suite = "regen-default";
    let opts = critx_runners::RunOptions::new(&src, &run);
    critx_runners::run_with(suite, &opts, &mut FixtureLauncher)?;
    critx_runners::package_run(&run.join("a1-build.json"), &package, &Limits::default())?;
    let prior = include_str!("../catalog/suites/regen-default.toml").replace(
        r#", "aarch64-unknown-linux-gnu", "aarch64-pc-windows-msvc""#,
        "",
    );
    if prior.contains(critx_runners::HOST) {
        replace_suite(&package, suite, prior.as_bytes())?;
        let (_, accepted) = verify(&package, &[]);
        assert!(accepted.pointer("/detail/cells/0").is_some(), "{accepted}");
    }
    let old = prior
        .replace(r#"revision = "2""#, r#"revision = "1""#)
        .replace(r#""regen-dev", "#, r#""regen-dev", "regen-assets", "#);
    assert_eq!(
        critx_wire::sha256_hex(old.as_bytes()).as_str(),
        "da37ae8711d6f6f907a7cc9afd833da8e5e1ad49be2a600a9098daa4b76d473d"
    );
    replace_suite(&package, suite, old.as_bytes())?;
    let (exit, result) = verify(&package, &[]);
    assert_eq!(exit, 2);
    assert!(
        result
            .to_string()
            .contains("installed definition mismatch: suites/regen-default.toml"),
        "{result}"
    );
    Ok(())
}

#[test]
fn data_only_suite_must_cover_the_target_and_match_the_catalog()
-> Result<(), Box<dyn std::error::Error>> {
    let temp = tempfile::tempdir()?;
    let package = temp.path().join("package");
    copy(&fixtures().join("sample"), &package);
    let suite = critx_runners::catalog::suite("json-keys")?;
    let target = "aarch64-unknown-linux-gnu";
    let cell = critx_runners::catalog::cell_id(&suite, target);
    let run = package.join("a1-json-keys.json");
    let manifest = package.join("verification/manifest.json");
    let mut record = data(&run);
    let mut checks = data(&manifest);
    *at(&mut record, "/cell_id")? = json!(cell);
    *at(&mut record, "/target")? = json!(target);
    *at(&mut record, "/selection/parameters/target")? = json!(target);
    *at(&mut checks, "/checks/0/cell_id")? = json!(cell);
    *at(&mut checks, "/checks/0/target")? = json!(target);
    put(&run, &record);
    put(&manifest, &checks);
    seal(&package);
    let refused = || {
        let (exit, result) = verify(&package, &[]);
        assert_eq!(exit, 2);
        assert!(
            result
                .to_string()
                .contains("installed definition mismatch: suites/json-keys.toml"),
            "{result}"
        );
    };
    refused();
    // The installed targets include ARM Linux, but these exact bytes are unknown.
    let mut changed = critx_runners::catalog::entry("suites/json-keys.toml")?.to_vec();
    changed.push(b'\n');
    replace_suite(&package, "json-keys", &changed)?;
    refused();
    Ok(())
}

#[test]
fn failing_local_cell_outweighs_missing_native_cells() -> Result<(), Box<dyn std::error::Error>> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let run = root.join("run");
    let package = root.join("package");
    fs::write(root.join("subject.json"), br#"{"x":0,"x":1}"#)?;
    let options = critx_runners::RunOptions::new(root, &run);
    assert_eq!(critx_runners::run("json-keys", &options)?.exit, 1);
    critx_runners::package_run(&run.join("a1-json-keys.json"), &package, &Limits::default())?;
    let (exit, result) = verify(&package, &["--preset", "json-keys"]);
    assert_eq!(exit, 1, "{result}");
    assert_eq!(
        result.pointer("/detail/cells/0/fresh/exit"),
        Some(&json!(1))
    );
    assert!(result.pointer("/detail/cells/1/blocked").is_some());
    Ok(())
}

#[test]
fn writer_refuses_case_variants_of_checkout_configuration() -> Result<(), Box<dyn std::error::Error>>
{
    let dir = tempfile::tempdir()?;
    let dest = dir.path().join("package");
    let manifest =
        serde_json::from_value(data(&fixtures().join("sample/verification/manifest.json")))?;
    for key in [
        "source/.CARGO/CONFIG.TOML",
        ".Cargo/Config",
        "HOST-OVERLAY.TOML",
        "source/.GIT/config",
        ".DD-12/log",
    ] {
        let files = std::collections::BTreeMap::from([(key.to_owned(), Vec::new())]);
        let error = critx_runners::write_package(&dest, files, &manifest, &Limits::default())
            .err()
            .ok_or("forbidden path accepted")?;
        assert!(
            error
                .to_string()
                .contains("remove package Cargo or checkout configuration"),
            "{error}"
        );
        assert!(!dest.exists());
    }
    Ok(())
}

#[test]
fn changed_definition_and_foreign_output_refuse_before_dispatch() {
    let tmp = tempfile::tempdir().unwrap();
    let p = tmp.path().join("package");
    copy(&fixtures().join("sample"), &p);
    let file = p.join("tools/json-keys.toml");
    let original = fs::read(&file).unwrap();
    fs::write(&file, [original.as_slice(), b"\n"].concat()).unwrap();
    let out = tmp.path().join("no-attempt");
    let args = ["--out", out.to_str().unwrap()];
    for expected in ["binding", "installed definition"] {
        let o = cmd(&["verify"], &p, &args);
        assert_eq!(o.0, 2);
        assert!(o.1.to_string().to_lowercase().contains(expected), "{}", o.1);
        assert!(!out.exists());
        seal(&p);
    }
    fs::write(file, original).unwrap();
    let file = p.join("verification/manifest.json");
    let mut m = data(&file);
    m["checks"][0]["outputs"][0]["exact"] = json!("subject.json");
    put(&file, &m);
    seal(&p);
    let o = cmd(&["verify"], &p, &args);
    assert_eq!(o.0, 2);
    assert!(o.1.to_string().contains("baseline not bound"));
    assert!(!out.exists());
}
#[test]
fn absent_native_rows_remain_required() -> Result<(), Box<dyn std::error::Error>> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let run = root.join("run");
    let package = root.join("package");
    fs::write(root.join("subject.json"), br#"{"x":0}"#)?;
    let options = critx_runners::RunOptions::new(root, &run);
    assert_eq!(critx_runners::run("json-keys", &options)?.exit, 0);
    critx_runners::package_run(&run.join("a1-json-keys.json"), &package, &Limits::default())?;
    let o = verify(&package, &["--preset", "json-keys"]);
    assert_eq!(o.0, 2, "{}", o.1);
    let rows = o.1["detail"]["cells"].as_array().ok_or("missing cells")?;
    assert!(rows.iter().any(|r| {
        r["cell_id"]
            .as_str()
            .is_some_and(|id| id.contains("windows-msvc"))
            && r["blocked"].is_string()
            && r["fresh"].is_null()
    }));
    Ok(())
}
#[test]
fn unlisted_file_link_and_wrong_pin_are_not_self_consistent() {
    let tmp = tempfile::tempdir().unwrap();
    let p = tmp.path();
    copy(&fixtures().join("sample"), p);
    assert_eq!(
        verify(p, &["--expected-inventory-sha256", &"0".repeat(64)]).0,
        2
    );
    fs::write(p.join("extra"), b"extra").unwrap();
    assert_eq!(verify(p, &[]).0, 2);
    #[cfg(unix)]
    {
        fs::remove_file(p.join("extra")).unwrap();
        std::os::unix::fs::symlink(p.join("subject.json"), p.join("extra")).unwrap();
        assert_eq!(verify(p, &[]).0, 2);
    }
    #[cfg(windows)]
    {
        fs::remove_file(p.join("extra")).unwrap();
        let other = tempfile::tempdir().unwrap();
        junction::create(other.path(), p.join("extra")).unwrap();
        let (code, report) = verify(p, &[]);
        assert_eq!(code, 2, "expected junction refusal: {report}");
        assert!(report.to_string().contains("reparse"), "{report}");
    }
}

/// The shipped mapping must preserve run completion, span coordinates and
/// crate/target identity, not merely recognize a warning count.
#[test]
fn worked_clippy_stream_matches_the_mapped_report() {
    let report = regen_formats::report_map::apply(
        include_bytes!("../catalog/tools/clippy-jsonl.toml"),
        include_bytes!("../catalog/fixtures/clippy/clippy.jsonl"),
        &Default::default(),
        &regen_core::NeverCancel,
    )
    .unwrap();
    assert_eq!(
        json!(report),
        data(&fixtures().join("clippy/expected.json"))
    );
}

const SKIPPED_PYTHON_CASE: &str = "import unittest\nclass C(unittest.TestCase):\n @unittest.skip('missing prerequisite')\n def test_x(self): pass";

fn python_guard_fixture(scripts: &Path, guide: &str, documentation: &str) -> IoResult<()> {
    fs::create_dir_all(scripts)?;
    for module in [
        "test_documentation_cache",
        "test_documentation",
        "test_documentation_map",
        "test_documentation_notices",
    ] {
        fs::write(scripts.join(format!("{module}.py")), documentation)?;
    }
    fs::write(scripts.join("test_check_guide_pages.py"), guide)
}

#[test]
fn selected_python_cases_must_execute_without_skips() -> IoResult<()> {
    let d = tempfile::tempdir()?;
    let root = d.path().join("regen/scripts");
    let passing = "import unittest\nclass C(unittest.TestCase):\n def test_x(self): pass";
    for (i, guide, documentation, status, count) in [
        (0, "", "", 1, 0),
        (1, SKIPPED_PYTHON_CASE, "", 1, 1),
        (2, passing, passing, 0, if cfg!(windows) { 4 } else { 5 }),
    ] {
        python_guard_fixture(&root, guide, documentation)?;
        let out = d.path().join(format!("e{i}"));
        let (code, report) = cmd(
            &["run", "regen-python", "--workspace"],
            d.path(),
            &["--out", utf8(&out)?],
        );
        assert_eq!(code, status, "{report}");
        let pop = data(&out.join("a1-python-guards/report"));
        assert_eq!(pop["tests"], count);
        assert_eq!(pop["complete"], status == 0);
        if cfg!(windows) {
            assert_eq!(
                pop.get("cfg_absent"),
                Some(&json!(["test_documentation_cache"]))
            );
        }
        if i == 1 {
            assert_eq!(pop["skipped"][0][0], "test_check_guide_pages.C.test_x");
            let read = |name: &str| fs::read(out.join(name)).unwrap_or_default();
            let reason = b"missing prerequisite".as_slice();
            let holds = |body: Vec<u8>| body.windows(reason.len()).any(|w| w == reason);
            // The guards' own output is on stderr: kept locally and bound by nothing.
            assert!(holds(read("a1-python-guards/stderr")));
            let record = data(&out.join("a1-python-guards.json"));
            assert_eq!(
                record.pointer("/tool_receipt/configuration/stderr"),
                Some(&json!("retained locally"))
            );
            assert!(!record.to_string().contains("a1-python-guards/stderr"));
        }
    }
    Ok(())
}
#[test]
fn check_nested_plan_reports_each_wrong_binding_with_pointer() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path();
    let k = root.join(".critx/work/demo/plan/p-r1.json");
    fs::create_dir_all(k.parent().unwrap()).unwrap();
    let profile = critx_protocol::BUILTIN_PROFILES[0];
    fs::create_dir_all(root.join(profile.0).parent().unwrap()).unwrap();
    fs::write(root.join(profile.0), profile.1).unwrap();
    let b = |k: &str, bytes: &[u8]| json!(Bytes::of(Key::parse(k).unwrap(), bytes));
    let mut prof = b(profile.0, profile.1);
    prof["format"] = json!("critx.profile/1");
    let plan = json!({"format":"critx.plan/1","work_id":"demo","id":"p","revision":1,"objective":"check inputs","domain_owner":"owner","context":{"profile":prof,"guidelines":b("guide.lock",b"old"),"rules":[],"catalog":[],"risk_class":"routine","rigor":"scope_limited","release_type":"development","triggers":[]},"scope":{"subjects":[b("source.txt",b"x")],"outputs":[],"in":["input"],"out":[],"constraints":[],"effects":[],"reversibility":"replace"},"criteria":[]});
    put(&k, &plan);
    fs::write(root.join("guide.lock"), "different length").unwrap();
    for opts in [vec![], vec!["--root", root.to_str().unwrap()]] {
        let (code, r) = cmd(&["check"], &k, &opts);
        assert_eq!(code, 2);
        let rows = r["detail"]["refusals"]
            .as_array()
            .unwrap_or_else(|| panic!("{r}"));
        assert!(rows.iter().any(|r| r["code"] == "binding_mismatch"
            && r["key"] == "guide.lock"
            && r["pointer"] == "/context/guidelines"));
        assert!(
            rows.iter()
                .any(|r| r["code"] == "missing_body" && r["pointer"] == "/scope/subjects/0")
        );
        assert_eq!(r["detail"]["examinations"].as_array().unwrap().len(), 2);
    }
    fs::write(root.join("guide.lock"), b"old").unwrap();
    fs::write(root.join("source.txt"), b"x").unwrap();
    let suite = critx_runners::catalog::suite("json-keys").unwrap();
    let cell = critx_runners::catalog::cell_id(&suite, critx_runners::HOST);
    let mut plan = plan;
    plan["cells"] = json!([{"id":cell,"suite":suite.id,"features":[],"target":critx_runners::HOST,"units":["demo"]}]);
    put(&k, &plan);
    let (status, report) = cmd(&["check"], &k, &[]);
    assert_eq!(status, 0, "{report}");
    let rr = critx_cert::reference(
        &Bytes::of(
            Key::parse(".critx/work/demo/plan/p-r1.json").unwrap(),
            &fs::read(&k).unwrap(),
        ),
        critx_protocol::Plan::FORMAT,
    );
    fs::write(root.join("subject.json"), b"{}").unwrap();
    let out = root.join("plan-run");
    let cells = [cell];
    let mut opts = critx_runners::RunOptions::new(root, &out);
    opts.basis = critx_runners::Basis::Plan(&rr);
    let report = critx_runners::run_selected(&opts).unwrap();
    assert_eq!(report.detail["cells"].as_array().unwrap().len(), 1);
    let row = &report.detail["cells"][0]["report"]["detail"]["attempted_stages"][0];
    let record = out
        .join("json-keys")
        .join(row["run"].as_str().unwrap_or("no-stage"));
    assert!(record.exists(), "{}", report.detail);
    let run = data(&record);
    assert_eq!(run["plan"], json!(rr));
    assert_eq!(run["work_id"], "demo");
    assert!(run.get("context").is_none());
    assert_eq!(run["cell_id"], cells[0]);
}
#[test]
fn workspace_profile_and_frozen_cells_select_the_run() {
    use critx_runners::{HOST, RunOptions, catalog, run_selected};
    let d = tempfile::tempdir().unwrap();
    fs::create_dir(d.path().join(".critx")).unwrap();
    fs::write(
        d.path().join(".critx/workflow.json"),
        br#"{"profile":"change@1.0.0"}"#,
    )
    .unwrap();
    fs::write(d.path().join("subject.json"), b"{}").unwrap();
    let out = d.path().join("out");
    let mut o = RunOptions::new(d.path(), &out);
    let ids = [catalog::cell_id(
        &catalog::suite("json-keys").unwrap(),
        HOST,
    )];
    o.cells = Some(&ids);
    let report = run_selected(&o).unwrap();
    assert_eq!(report.detail["cells"].as_array().unwrap().len(), 1);
    let r = data(&out.join("json-keys/a1-json-keys.json"));
    #[cfg(windows)]
    assert!(
        r["tool_receipt"]["configuration"]["containment"]
            .as_str()
            .unwrap()
            .starts_with("job object memory.max="),
        "expected native job receipt: {r}"
    );
    assert_eq!(r["cell_id"], ids[0]);
    assert_eq!(r["context"]["rigor"], "engineered");
    assert!(
        r["context"]["profile"]["key"]
            .as_str()
            .unwrap()
            .contains("/change/")
    );
    assert!(run_selected(&o).is_err());
    let empty = d.path().join("empty");
    let mut o = RunOptions::new(d.path(), &empty);
    o.changed = Some(&[]);
    assert_eq!(run_selected(&o).unwrap().detail["scope"], "not_required");
}
fn critic_answer(case: &str) -> (&'static str, Value) {
    if case == "revise" {
        (
            "revise",
            json!([{"id":"f1","target":"objective","issue":"incomplete","action":"revise plan"}]),
        )
    } else {
        ("approve", json!([]))
    }
}

#[test]
fn build_requires_the_approving_verdict_for_its_plan_before_any_effect() -> std::io::Result<()> {
    use critx_runners::{Basis, HOST, RunOptions, catalog, run_selected};
    let d = cargo_fixture_dir()?;
    let root = d.path().join("root");
    plan_fixture(&root)?;
    copy(&fixtures().join("rust-smoke"), &root.join("rust-smoke"));
    let raw = |k: &str| Bytes::of(Key::parse(k).unwrap(), &fs::read(root.join(k)).unwrap());
    let rr =
        |k: &str| critx_cert::reference(&raw(k), data(&root.join(k))["format"].as_str().unwrap());
    let suite = catalog::suite("infrastructure-smoke").unwrap();
    let mut plan = data(&root.join("plan.json"));
    freeze_test_reader(&root, &mut plan)?;
    plan["cells"] = json!([{"id":catalog::cell_id(&suite, HOST),"features":suite.features,"target":HOST,"suite":suite.id,"units":["library"]}]);
    put(&root.join("plan.json"), &plan);
    let plan = rr("plan.json");
    let out = d.path().join("evidence");
    for case in ["missing", "revise", "other-revision", "approve"] {
        let cited = if case == "other-revision" {
            rr("plan-r1.json")
        } else {
            plan.clone()
        };
        let (answer, findings) = critic_answer(case);
        put(
            &root.join("answer.json"),
            &json!({"verdict":answer,"findings":findings}),
        );
        let mut critic = data(&root.join("critic-run.json"));
        let mut verdict = data(&root.join("critic-verdict.json"));
        fs::write(
            root.join("critic-inputs.json"),
            critx_wire::inventory_bytes(&[critx_cert::raw(&cited)], &Limits::default()).unwrap(),
        )
        .unwrap();
        critic["inputs"] = json!(rr("critic-inputs.json"));
        critic["outputs"] = json!([raw("answer.json")]);
        critic["plan"] = json!(cited);
        put(&root.join("critic-run.json"), &critic);
        verdict["plan"] = json!(cited);
        verdict["critic_run"] = json!(rr("critic-run.json"));
        verdict["verdict"] = json!(answer);
        verdict["findings"] = findings;
        put(&root.join("critic-verdict.json"), &verdict);
        let v = rr("critic-verdict.json");
        let mut o = RunOptions::new(&root, &out);
        o.basis = Basis::Plan(&plan);
        o.dispatch_basis = (case != "missing").then_some(&v);
        if case == "approve" {
            o.scratch = Some(d.path());
            let r = run_selected(&o).unwrap();
            let stages = r.detail["cells"][0]["report"]["detail"]["attempted_stages"]
                .as_array()
                .unwrap();
            let diagnostic = || {
                stages
                    .iter()
                    .map(|stage| {
                        let dir = out.join(&suite.id);
                        let record = data(&dir.join(stage["run"].as_str().unwrap()));
                        let receipt = &record["tool_receipt"];
                        let stderr = (stage["outcome"] != "completed").then(|| {
                            fs::read(dir.join(record["id"].as_str().unwrap()).join("stderr"))
                                .map_or_else(
                                    |e| e.to_string(),
                                    |b| String::from_utf8_lossy(&b).into_owned(),
                                )
                        });
                        json!({"stage":stage,"termination":receipt["termination"],
                       "containment":receipt["configuration"]["containment"],"stderr":stderr})
                    })
                    .collect::<Vec<_>>()
            };
            assert_eq!(stages.len(), suite.stages.len(), "{:#?}", diagnostic());
            for stage in stages {
                assert_eq!(stage["outcome"], "completed", "{:#?}", diagnostic());
                assert!(stage["check"]["examination"].is_object(), "{stage}");
                check_plan_members(stage)?;
            }
            let build = data(&out.join(&suite.id).join(stages[0]["run"].as_str().unwrap()));
            assert_eq!(build["dispatch_basis"], json!(v));
            assert_eq!(build["role"], "build");
            assert!(build["tool_receipt"].is_object());
        } else {
            let absent = d.path().join("no-scratch");
            o.scratch = Some(&absent);
            let e = run_selected(&o).unwrap_err().diagnostic();
            assert_eq!(e["code"], "dispatch_basis_required", "{case}: {e}");
            assert_eq!(e["key"], "plan.json");
            assert_eq!(e["stage"], "build");
            assert_eq!(
                e["verdict"],
                json!(o.dispatch_basis.map(|r| r.key.as_str()))
            );
            assert!(!absent.exists() && !out.exists());
        }
    }
    Ok(())
}
fn freeze_test_reader(root: &Path, plan: &mut Value) -> IoResult<()> {
    fs::create_dir_all(root.join("tools"))?;
    let catalog = at(plan, "/context/catalog")?
        .as_array_mut()
        .ok_or_else(|| IoError::other("catalog array"))?;
    for k in ["tools/test.toml", "tools/required-tests-passed.policy.json"] {
        let bytes = critx_runners::catalog::entry(k).map_err(IoError::other)?;
        fs::write(root.join(k), bytes)?;
        catalog.push(json!(Bytes::of(
            Key::parse(k).map_err(IoError::other)?,
            bytes
        )));
    }
    Ok(())
}
fn check_plan_members(stage: &Value) -> IoResult<()> {
    if stage.get("stage") == Some(&json!("test")) {
        let members = stage
            .pointer("/check/examination/options/reports/0/report_members")
            .ok_or_else(|| IoError::other(stage.to_string()))?;
        assert_eq!(members.get("outcome"), Some(&json!("pass")));
        assert_eq!(members.get("observed"), members.get("discovered"));
        assert!(
            members
                .get("observed")
                .and_then(Value::as_u64)
                .is_some_and(|n| n > 0)
        );
    }
    Ok(())
}
fn discovery_link_refusals(out: &Path, run: &Value) -> IoResult<()> {
    let path = out.join("changed-test.json");
    let mut missing = run.clone();
    missing
        .as_object_mut()
        .ok_or_else(|| IoError::other("run object"))?
        .remove("native");
    put(&path, &missing);
    let args = ["--root", utf8(out)?];
    let (exit, error) = cmd(&["check"], &path, &args);
    assert_eq!(exit, 2, "{error}");
    assert_eq!(
        error.pointer("/error/pointer"),
        Some(&json!("/native")),
        "{error}"
    );

    let mut foreign = data(&out.join("a1-discover.json"));
    *at(&mut foreign, "/id")? = json!("a2-discover");
    let bytes = critx_wire::canonical_json_bytes(&foreign).map_err(IoError::other)?;
    fs::write(out.join("foreign.json"), &bytes)?;
    let mut different = run.clone();
    *at(&mut different, "/native")? = json!([critx_cert::reference(
        &Bytes::of(Key::parse("foreign.json").map_err(IoError::other)?, &bytes),
        "critx.run/1"
    )]);
    put(&path, &different);
    let (exit, error) = cmd(&["check"], &path, &args);
    assert_eq!(exit, 2, "{error}");
    assert_eq!(
        error.pointer("/error/pointer"),
        Some(&json!("/selection/expected_members")),
        "{error}"
    );

    let mut no_observation = run.clone();
    at(&mut no_observation, "/tool_receipt/outputs")?
        .as_object_mut()
        .ok_or_else(|| IoError::other("output roles"))?
        .remove("environment-observation");
    put(&path, &no_observation);
    let (exit, error) = cmd(&["check"], &path, &args);
    assert_eq!(exit, 2, "{error}");
    assert_eq!(
        error.pointer("/error/key"),
        Some(&json!("environment-observation")),
        "{error}"
    );
    Ok(())
}
#[test]
fn cargo_chain_freezes_members_overlay_and_distinct_attempt_target() -> std::io::Result<()> {
    let d = cargo_fixture_dir()?;
    let input = d.path().join("src");
    copy(&fixtures().join("rust-smoke"), &input);
    let package = d.path().join("provider/crates/patch-provider");
    fs::create_dir_all(package.join("src")).unwrap();
    fs::write(
        d.path().join("provider/Cargo.toml"),
        "[workspace]\nmembers=['crates/*']\nexclude=['vendor']\n[workspace.package]\nversion='0.1.0'\n[workspace.dependencies]\nleaf={path='vendor/parser',package='local-parser'}\n",
    )?;
    fs::write(
        package.join("Cargo.toml"),
        "[package]\nname='patch-provider'\nversion.workspace=true\nedition='2021'\n[dependencies]\nleaf.workspace=true\n",
    )?;
    let leaf = d.path().join("provider/vendor/parser");
    fs::create_dir_all(leaf.join("src"))?;
    fs::write(
        leaf.join("Cargo.toml"),
        "[package]\nname='local-parser'\nversion='0.2.0'\nedition='2021'\n",
    )?;
    fs::write(leaf.join("src/lib.rs"), "pub const VALUE:u32=1;")?;
    fs::write(package.join("src/lib.rs"), "pub use leaf::VALUE;")?;
    use std::io::Write;
    for (file, extra) in [
        ("Cargo.toml", "\n[dependencies]\npatch-provider='=0.1.0'\n"),
        (
            "Cargo.lock",
            "dependencies = [\"patch-provider\"]\n\n[[package]]\nname = \"patch-provider\"\nversion = \"0.1.0\"\ndependencies = [\"local-parser\"]\n\n[[package]]\nname = \"local-parser\"\nversion = \"0.2.0\"\n",
        ),
        (
            "src/lib.rs",
            "\nconst _: () = assert!(patch_provider::VALUE == 1);\n",
        ),
    ] {
        fs::OpenOptions::new()
            .append(true)
            .open(input.join(file))
            .unwrap()
            .write_all(extra.as_bytes())
            .unwrap();
    }
    for args in [["init", "-q"], ["add", "."]] {
        assert!(
            git(&input)
                .args(args)
                .status()
                .expect("run git; Git must be on PATH")
                .success()
        );
    }
    fs::write(input.join("private-note"), b"not an input").unwrap();
    fs::create_dir_all(input.join(".dd-12")).unwrap();
    fs::write(input.join(".dd-12/private-config"), b"not an input").unwrap();
    let config_dir = d.path().join(".cargo");
    fs::create_dir(&config_dir).unwrap();
    fs::write(
        config_dir.join("config.toml"),
        "# discovered above scratch\n",
    )
    .unwrap();
    let cfg = input.join(".dd-12/host.toml");
    fs::write(
        &cfg,
        format!(
            "# sender-only configuration\n[patch.crates-io]\npatch-provider={{path='{}'}}\n",
            package.display()
        ),
    )
    .unwrap();
    // The configuration above the explicit scratch directory is listed and bound, not avoided.
    let scratch = d.path().join("scratch");
    fs::create_dir(&scratch).unwrap();
    let out = input.join("result");
    let opts = [
        "--out",
        out.to_str().unwrap(),
        "--scratch",
        scratch.to_str().unwrap(),
        "--cargo-config",
        cfg.to_str().unwrap(),
    ];
    let user_cargo = d.path().join("user-cargo");
    fs::create_dir(&user_cargo).unwrap();
    fs::write(
        user_cargo.join("config.toml"),
        "# not copied into the attempt",
    )
    .unwrap();
    let o = Command::new(env!("CARGO_BIN_EXE_critx-runners"))
        .env("CARGO_HOME", &user_cargo)
        .args(["run", "infrastructure-smoke", "--workspace"])
        .arg(&input)
        .args(opts)
        .output()
        .unwrap();
    let result: Value = serde_json::from_slice(&o.stdout)
        .unwrap_or_else(|_| panic!("{}", String::from_utf8_lossy(&o.stderr)));
    let stages = result["detail"]["attempted_stages"]
        .as_array()
        .unwrap_or_else(|| panic!("{result}"));
    assert_eq!(
        stages
            .iter()
            .map(|r| r["stage"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["build", "discover", "test", "doctest"],
        "{result}"
    );
    let r = data(&out.join("a1-test.json"));
    assert!(!out.join("source/private-note").exists() && !out.join("source/.dd-12").exists());
    assert_eq!(
        r["selection"]["expected_members"],
        json!(["a1-discover/report"])
    );
    assert_eq!(r.pointer("/tool_receipt/omissions"), Some(&json!([])));
    let listed = r
        .pointer("/selection/inputs/cargo-configuration")
        .and_then(Value::as_array)
        .ok_or_else(|| IoError::other(r.to_string()))?;
    let descriptors = listed
        .iter()
        .filter_map(Value::as_str)
        .map(|key| data(&out.join(key)))
        .collect::<Vec<_>>();
    assert!(
        descriptors.iter().any(|descriptor| descriptor.get("sha256")
            == Some(&json!(critx_wire::sha256_hex(
                b"# discovered above scratch\n"
            )))
            && descriptor.get("position") == Some(&json!("parent-2"))
            && descriptor.get("bytes") == Some(&json!("not carried"))),
        "{descriptors:?}"
    );
    assert!(!out.join("source/.cargo").exists());
    assert_eq!(r.pointer("/native/0/key"), Some(&json!("a1-discover.json")));
    let checked = stages
        .get(2)
        .and_then(|s| s.pointer("/check/examination/obligations"))
        .and_then(Value::as_array)
        .ok_or_else(|| IoError::other(result.to_string()))?;
    assert!(
        checked.iter().any(
            |row| row.get("criterion") == Some(&json!("discovery-attempt"))
                && row.get("outcome") == Some(&json!("pass"))
        ),
        "{checked:?}"
    );
    discovery_link_refusals(&out, &r)?;
    assert_eq!(r["tool_receipt"]["configuration"]["TZ"], "UTC");
    assert_eq!(
        r["tool_receipt"]["configuration"]["user_cargo_config.toml"],
        "excluded: isolated CARGO_HOME"
    );
    assert_eq!(
        r["tool_receipt"]["configuration"]["source_selection"],
        "git-index"
    );
    assert_eq!(
        r["tool_receipt"]["configuration"]["source_selection:overlay/crates-io/patch-provider/crates/patch-provider"],
        "directory"
    );
    assert_eq!(
        r["tool_receipt"]["configuration"]["CARGO_TARGET_DIR"],
        "<attempt>/target"
    );
    let pkg = d.path().join("pkg");
    let (code, report) = cmd(
        &["package"],
        &out.join("a1-test.json"),
        &[pkg.to_str().unwrap()],
    );
    assert_eq!(code, 0, "{report}");
    assert!(!pkg.join("host-overlay.toml").exists());
    let original = data(&out.join("a1-discover/local-discovery.json"));
    let population = data(&pkg.join("a1-discover/report"));
    for (id, suite) in original["rust-suites"].as_object().unwrap() {
        let selected = &population["rust-suites"][id];
        assert_eq!(selected["binary-id"], suite["binary-id"]);
        assert_eq!(selected["status"], suite["status"]);
        for (name, case) in suite["testcases"].as_object().unwrap() {
            assert_eq!(
                selected["testcases"][name]["filter-match"],
                case["filter-match"]
            );
            assert_eq!(selected["testcases"][name]["kind"], case["kind"]);
        }
    }
    for entry in data(&pkg.join("source-inventory.json"))["entries"]
        .as_array()
        .unwrap()
    {
        let key = entry["key"].as_str().unwrap();
        let body = fs::read(pkg.join(key)).unwrap();
        let text = String::from_utf8_lossy(&body);
        assert!(
            !text.contains("sender-only configuration")
                && !text.contains(d.path().to_str().unwrap())
                && !text.contains(
                    &critx_wire::sha256_hex(
                        d.path().join("provider").as_os_str().as_encoded_bytes()
                    )
                    .as_str()[..12]
                )
                && !text.contains(critx_wire::sha256_hex(&fs::read(&cfg).unwrap()).as_str())
                && !std::env::home_dir()
                    .is_some_and(|p| text.contains(p.to_string_lossy().as_ref())),
            "{key}: sender path or configuration"
        );
    }
    assert_eq!(scratch.read_dir().unwrap().count(), 0);
    // Fail the final doctest so the entire attempted chain can be packaged.
    fs::OpenOptions::new().append(true).open(input.join("src/lib.rs")).unwrap().write_all(
        b"\n/// ```\n/// panic!(\"scratch={} home={}\", env!(\"CARGO_TARGET_DIR\"), std::env::var_os(\"HOME\").unwrap_or_default().to_string_lossy());\n/// ```\npub fn failing_doc() {}\n").unwrap();
    let failed = d.path().join("failed");
    let (_, report) = cmd(
        &["run", "infrastructure-smoke", "--workspace"],
        &input,
        &[
            "--scratch",
            scratch.to_str().unwrap(),
            "--out",
            failed.to_str().unwrap(),
            "--cargo-config",
            cfg.to_str().unwrap(),
        ],
    );
    let record = failed.join("a1-doctest.json");
    assert_eq!(data(&record)["outcome"], "failed", "{report}");
    let failed_package = d.path().join("failed-package");
    let (code, report) = cmd(&["package"], &record, &[failed_package.to_str().unwrap()]);
    assert_eq!(code, 0, "{report}");
    let output = fs::read_to_string(failed_package.join("a1-doctest/report")).unwrap();
    assert!(
        output.contains("scratch={attempt}") && !output.contains(scratch.to_str().unwrap()),
        "{output}"
    );
    fs::remove_dir_all(leaf)?;
    let absent = d.path().join("missing-member");
    let (code, error) = cmd(
        &["run", "infrastructure-smoke", "--workspace"],
        &input,
        &["--out", utf8(&absent)?, "--cargo-config", utf8(&cfg)?],
    );
    assert_eq!(code, 2, "{error}");
    assert!(
        error
            .to_string()
            .contains("locked path dependency local-parser (vendor/parser)"),
        "{error}"
    );
    assert!(!absent.join("a1-build.json").exists());
    fs::write(&cfg, "[build]\nrustflags=['--cfg', 'example']").unwrap();
    let (code, error) = cmd(
        &["run", "infrastructure-smoke", "--workspace"],
        &input,
        &[
            "--out",
            d.path().join("refused").to_str().unwrap(),
            "--cargo-config",
            cfg.to_str().unwrap(),
        ],
    );
    assert_eq!(code, 2);
    assert!(
        error
            .to_string()
            .contains("supports only paths, source and patch")
    );
    Ok(())
}
#[test]
fn directory_fixture_and_untracked_checkout_root_are_distinguished() {
    let d = tempfile::tempdir().unwrap();
    let input = d.path().join("input");
    copy(&fixtures().join("rust-smoke"), &input);
    let unpacked = d.path().join("unpacked");
    copy(&input, &unpacked);
    assert_eq!(
        fs::read(input.join("src/lib.rs")).unwrap(),
        fs::read(unpacked.join("src/lib.rs")).unwrap()
    );
    assert!(
        git(d.path())
            .args(["init", "-q"])
            .status()
            .expect("run git init; Git must be on PATH")
            .success()
    );
    let (code, report) = cmd(
        &["run", "clippy-fixture", "--workspace"],
        &unpacked,
        &["--out", d.path().join("refused").to_str().unwrap()],
    );
    assert_ne!(code, 0);
    assert!(
        report.to_string().contains("no tracked sources"),
        "{report}"
    );
}
#[test]
fn checkout_without_git_names_the_missing_prerequisite() {
    let dir = tempfile::tempdir().unwrap();
    let workspace = dir.path().join("workspace");
    fs::create_dir_all(workspace.join(".git")).unwrap();
    copy(&fixtures().join("rust-smoke"), &workspace);
    let run = Command::new(env!("CARGO_BIN_EXE_critx-runners"))
        .env("PATH", dir.path())
        .args(["run", "clippy-fixture", "--workspace"])
        .arg(&workspace)
        .arg("--out")
        .arg(dir.path().join("out"))
        .output()
        .unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert!(
        text.contains("Git not found on PATH") && text.contains("without .git"),
        "{text}"
    );
}
fn checkout_rust_pin() -> Result<String, Box<dyn std::error::Error>> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../rust-toolchain.toml");
    let pin: toml::Value = toml::from_str(&fs::read_to_string(path)?)?;
    Ok(pin
        .get("toolchain")
        .and_then(|table| table.get("channel"))
        .and_then(toml::Value::as_str)
        .ok_or("missing checkout Rust pin")?
        .to_owned())
}

#[test]
fn clippy_runs_and_packages_outside_the_observed_default_scope()
-> Result<(), Box<dyn std::error::Error>> {
    let d = cargo_fixture_dir()?;
    let out = d.path().join("e");
    let home = d.path().join("fixture hé");
    let scratch = home.join("build aé");
    fs::create_dir_all(&scratch).unwrap();
    let rustup = std::env::var_os("RUSTUP_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::home_dir().unwrap().join(".rustup"));
    let run = Command::new(env!("CARGO_BIN_EXE_critx-runners"))
        .env("HOME", &home)
        .env("USERPROFILE", &home)
        .env("RUSTUP_HOME", rustup)
        .args(["run", "clippy-fixture", "--workspace"])
        .arg(fixtures().join("rust-smoke"))
        .arg("--out")
        .arg(&out)
        .arg("--scratch")
        .arg(&scratch)
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "{} {}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    let r = out.join("a1-clippy.json");
    assert_eq!(
        text_field(&data(&r), "/tool_receipt/configuration/RUSTUP_TOOLCHAIN")?,
        checkout_rust_pin()?
    );
    assert_eq!(cmd(&["check"], &r, &[]).0, 0);
    let pkg = d.path().join("package");
    let (code, report) = cmd(&["package"], &r, &[pkg.to_str().unwrap()]);
    assert_eq!(code, 0, "{report}");
    let diagnostics = fs::read_to_string(pkg.join("a1-clippy/diagnostics")).unwrap();
    assert!(
        diagnostics.contains("{attempt}")
            && !diagnostics.contains("fixture%20h%C3%A9")
            && !diagnostics.contains("build%20a%C3%A9"),
        "{diagnostics}"
    );
    let (code, report) = verify(&pkg, &[]);
    assert_eq!(code, 2, "{report}");
    assert_eq!(report["detail"]["cells"].as_array().unwrap().len(), 1);
    assert!(
        report["detail"]["completeness"]
            .as_str()
            .unwrap()
            .contains("--preset clippy-fixture")
    );
    let (code, required) = verify(&pkg, &["--preset", "clippy-fixture"]);
    assert_eq!(code, 2, "{required}");
    assert!(
        required["detail"]["cells"][0]["blocked"]
            .as_str()
            .unwrap()
            .contains("--allow-package-code")
    );
    for k in ["source-inventory.json", "verification/manifest.json"] {
        let (code, report) = cmd(&["check"], &pkg.join(k), &[]);
        assert_eq!(code, 0, "{report}");
    }
    assert_eq!(
        cmd(
            &["verify"],
            &pkg,
            &["--out", pkg.join("new").to_str().unwrap()]
        )
        .0,
        2
    );
    assert!(!pkg.join("new").exists());
    let warning = d.path().join("warning");
    copy(&fixtures().join("rust-smoke"), &warning);
    fs::write(
        warning.join("src/lib.rs"),
        b"pub fn needless() -> bool { true == true }\n",
    )
    .unwrap();
    let lint = d.path().join("lint");
    let (code, r) = cmd(
        &[
            "run",
            "clippy-fixture",
            "--scratch",
            scratch.to_str().ok_or("non-UTF-8 scratch path")?,
            "--workspace",
        ],
        &warning,
        &["--out", lint.to_str().unwrap()],
    );
    assert_eq!(code, 1, "{r}");
    assert_eq!(r["detail"]["attempted_stages"][0]["outcome"], "failed");
    Ok(())
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[test]
fn native_package_requires_opt_in_and_replays_without_sender_cache()
-> Result<(), Box<dyn std::error::Error>> {
    use std::os::unix::fs::PermissionsExt;
    let archive = fixtures().join("native-sample.tar.xz");
    if !archive.try_exists()? {
        eprintln!(
            "Skipping native replay: checkout fixture {} is absent",
            archive.display()
        );
        return Ok(());
    }
    let recipient = cargo_fixture_dir()?;
    let root = recipient.path();
    assert_eq!(fs::metadata(root)?.permissions().mode() & 0o777, 0o700);
    assert!(
        Command::new("tar")
            .current_dir(root)
            .arg("-xf")
            .arg(archive)
            .status()?
            .success()
    );
    let package = root.join("native-sample");
    check_native_inventory(&package)?;
    let home = root.join("home");
    let cargo_home = root.join("cargo-home");
    fs::create_dir(&home)?;
    fs::create_dir(&cargo_home)?;
    let rustup = std::env::var_os("RUSTUP_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::home_dir().map(|p| p.join(".rustup")))
        .ok_or("toolchain home")?;
    let toolchain = format!("{}-{}", checkout_rust_pin()?, critx_runners::HOST);
    let probe = root.join("probe/toolchains").join(&toolchain).join("bin");
    let marker = probe.join("cargo-started");
    let version_probe = probe.join("cargo-probed");
    fs::create_dir_all(&probe)?;
    fs::write(
        probe.join("cargo"),
        "#!/bin/sh\nbin=${0%/*}\nif [ \"$1\" = --version ]; then\n  touch \"$bin/cargo-probed\"\n  cat \"$bin/version.txt\"\nelse\n  touch \"$bin/cargo-started\"\n  exit 1\nfi\n",
    )?;
    fs::set_permissions(probe.join("cargo"), fs::Permissions::from_mode(0o700))?;
    let sender = data(&package.join("a1-build.json"));
    fs::write(
        probe.join("version.txt"),
        text_field(&sender, "/tool_receipt/tool/version")?,
    )?;
    let probe_home = root.join("probe");
    let verify = |flags: &[&str], out: &Path, rustup_home: &Path| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_critx-runners"));
        cmd.current_dir(root)
            .env("HOME", &home)
            .env("CARGO_HOME", &cargo_home)
            .env("RUSTUP_HOME", rustup_home)
            .args(["verify", "native-sample", "--out"])
            .arg(out)
            .args(flags);
        let output = cmd.output()?;
        let report: Value = serde_json::from_slice(if output.stdout.is_empty() {
            &output.stderr
        } else {
            &output.stdout
        })?;
        assert_eq!(output.status.code(), Some(2), "{report}");
        Ok::<_, Box<dyn std::error::Error>>(report)
    };
    let denied = root.join("denied");
    let preset = ["--preset", "native"];
    let allow = ["--preset", "native", "--allow-package-code"];
    let refusal = verify(&preset, &denied, &probe_home)?;
    assert!(refusal.to_string().contains("--allow-package-code"));
    let observed = root.join("observed");
    let refusal = verify(&[], &observed, &probe_home)?;
    assert!(text_field(&refusal, "/detail/cells/0/reason")?.contains("--allow-package-code"));
    assert!(denied.read_dir()?.next().is_none() && observed.read_dir()?.next().is_none());
    assert!(!marker.exists() && !version_probe.exists());
    let foreign = root.join("foreign");
    let refusal = verify(&allow, &foreign, &probe_home)?;
    let cell = refusal
        .pointer("/detail/cells/0")
        .ok_or("missing replay cell")?;
    let rows = cell
        .pointer("/fresh/detail/attempted_stages")
        .and_then(Value::as_array)
        .ok_or("missing replay refusal")?;
    let [blocked] = rows.as_slice() else {
        return Err("only the blocked build should be recorded".into());
    };
    assert_eq!(text_field(blocked, "/outcome")?, "blocked");
    assert!(
        text_field(blocked, "/reason")?
            .contains("install the matching tool version and digest for build")
    );
    let recorded = data(
        &foreign
            .join(text_field(cell, "/cell_id")?)
            .join(text_field(blocked, "/run")?),
    );
    assert!(recorded.get("tool_receipt").is_none());
    assert_eq!(recorded.get("outputs"), Some(&json!([])));
    assert!(version_probe.is_file() && !marker.exists());
    fs::create_dir(home.join(".cargo"))?;
    fs::write(home.join(".cargo/config.toml"), "")?;
    let refusal = verify(&allow, &home.join("blocked"), &rustup)?;
    assert!(text_field(&refusal, "/detail/cells/0/blocked")?.contains("select --out"));
    let out = root.join("fresh");
    let report = verify(&allow, &out, &rustup)?;
    check_native_attempt(&package, &out, &report)?;
    assert!(cargo_home.read_dir()?.next().is_none());
    // A new outer inventory does not change the stage's frozen source binding.
    fs::write(package.join("source/expected.txt"), "23\n")?;
    seal(&package);
    let changed = root.join("changed");
    let refusal = verify(&allow, &changed, &rustup)?;
    assert!(
        refusal
            .to_string()
            .contains("stage input binding mismatch: source/expected.txt")
    );
    assert!(changed.read_dir()?.next().is_none());
    Ok(())
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn check_native_inventory(package: &Path) -> Result<(), Box<dyn std::error::Error>> {
    use std::collections::BTreeSet;
    let inventory = data(&package.join("source-inventory.json"));
    let keys = inventory
        .get("entries")
        .and_then(Value::as_array)
        .ok_or("missing inventory")?
        .iter()
        .filter_map(|e| e.get("key")?.as_str())
        .collect::<BTreeSet<_>>();
    assert!(
        keys.iter()
            .filter(|k| k.starts_with("source/vendor/"))
            .count()
            > 1024
    );
    assert!(
        keys.contains("overlay/crates-io/sample-errno/src/lib.rs")
            && keys.contains("source/expected.txt")
    );
    Ok(())
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn check_native_attempt(
    package: &Path,
    out: &Path,
    report: &Value,
) -> Result<(), Box<dyn std::error::Error>> {
    use std::collections::BTreeSet;
    let cells = report
        .pointer("/detail/cells")
        .and_then(Value::as_array)
        .ok_or_else(|| report.to_string())?;
    let linux = cells
        .iter()
        .find(|c| c.get("fresh").is_some_and(Value::is_object))
        .ok_or_else(|| report.to_string())?;
    let suite = critx_runners::catalog::suite("native-sample")?;
    for target in ["aarch64-apple-darwin", "aarch64-unknown-linux-gnu"] {
        let id = critx_runners::catalog::cell_id(&suite, target);
        let missing = cells
            .iter()
            .find(|c| c.get("cell_id").and_then(Value::as_str) == Some(id.as_str()))
            .ok_or("missing native preset obligation")?;
        assert_eq!(
            missing["blocked"],
            "required cell not in package (matrix: native)"
        );
        assert!(missing.get("fresh").is_none() && !out.join(id).exists());
    }
    let rows = linux
        .pointer("/fresh/detail/attempted_stages")
        .and_then(Value::as_array)
        .ok_or("no fresh stages")?;
    assert_eq!(
        rows.iter()
            .filter_map(|s| s.get("stage")?.as_str())
            .collect::<Vec<_>>(),
        ["build", "discover", "test"],
        "{report}"
    );
    let sender = linux
        .get("sender_runs")
        .and_then(Value::as_array)
        .ok_or("missing sender IDs")?;
    let cell = out.join(text_field(linux, "/cell_id")?);
    let mut ids = BTreeSet::new();
    let mut attempts = BTreeSet::new();
    for row in rows {
        let name = text_field(row, "/run")?;
        let stage = text_field(row, "/stage")?;
        let run = data(&cell.join(name));
        let old = sender
            .iter()
            .find(|s| s.get("stage").and_then(Value::as_str) == Some(stage))
            .ok_or("no sender stage")?;
        let original = data(&package.join(format!("{}.json", text_field(old, "/run_id")?)));
        assert_eq!(
            text_field(&original, "/work_id")?,
            text_field(old, "/work_id")?
        );
        assert_eq!(text_field(&run, "/work_id")?, text_field(row, "/work_id")?);
        assert_ne!(text_field(&run, "/work_id")?, text_field(old, "/work_id")?);
        assert_ne!(text_field(&run, "/id")?, text_field(old, "/run_id")?);
        assert!(ids.insert(name));
        attempts.insert(text_field(row, "/attempt")?);
        assert_eq!(text_field(&run, "/outcome")?, "completed", "{report}");
        assert_eq!(
            text_field(&run, "/tool_receipt/configuration/source_selection")?,
            "package"
        );
        assert_eq!(
            run.pointer("/tool_receipt/termination/code")
                .and_then(Value::as_i64),
            Some(0)
        );
        assert!(row["elapsed_us"].as_u64().is_some_and(|n| n > 0));
        assert!(
            run.pointer("/tool_receipt/configuration/elapsed_us")
                .is_none()
        );
        let inputs = data(&cell.join(text_field(&run, "/inputs/key")?));
        assert!(
            inputs.get("entries").and_then(Value::as_array)
                .ok_or("no input bindings")?
                .iter()
                .any(|b| b.get("key").and_then(Value::as_str) == Some("verification/manifest.json"))
        );
        if stage == "test" {
            check_junit(&cell, &run, package, &original)?;
        }
    }
    assert_eq!(attempts.len(), 1);
    Ok(())
}

fn text_field<'a>(value: &'a Value, pointer: &'static str) -> Result<&'a str, &'static str> {
    value
        .pointer(pointer)
        .and_then(Value::as_str)
        .ok_or(pointer)
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn check_junit(
    cell: &Path,
    run: &Value,
    package: &Path,
    original: &Value,
) -> Result<(), Box<dyn std::error::Error>> {
    let junit = fs::read_to_string(cell.join(text_field(run, "/tool_receipt/outputs/report/0")?))?;
    assert!(junit.contains("invalid_argument_matches_fixture") && junit.contains("failures=\"0\""));
    let baseline =
        fs::read_to_string(package.join(text_field(original, "/tool_receipt/outputs/report/0")?))?;
    let [fresh, recorded] = [junit.as_str(), baseline.as_str()].map(|xml| {
        xml.split_once(" timestamp=\"")?
            .1
            .split_once('"')
            .map(|(value, _)| value)
    });
    assert!(fresh.is_some() && recorded.is_some());
    assert_ne!(fresh, recorded);
    Ok(())
}

/// Writes the outputs a native Cargo suite would; the runner, CERT and the receipt are real.
#[derive(Debug)]
struct FixtureLauncher;
impl critx_runners::Dispatch for FixtureLauncher {
    fn admit(&mut self, _: &str, _: &str, _: &str) -> critx_runners::Result<()> {
        Ok(())
    }
    fn launch(
        &mut self,
        invocation: critx_runners::Invocation<'_>,
    ) -> IoResult<critx_runners::Exit> {
        let argv = invocation.argv.join(" ");
        let binary = "critx-test-chain-smoke";
        let name = "tests::ordinary_unit_test";
        if argv.contains("nextest list") {
            let mut cases = serde_json::Map::new();
            cases.insert(
                name.into(),
                json!({"filter-match":{"status":"matches"},"ignored":false,"kind":"test"}),
            );
            let mut suites = serde_json::Map::new();
            suites.insert(
                binary.into(),
                json!({"binary-id":binary,"status":"listed","testcases":cases}),
            );
            fs::write(
                invocation.stdout,
                json!({"rust-suites":suites,"test-count":1}).to_string(),
            )?;
        } else if argv.contains("nextest run") {
            let report = invocation.cwd.join(".test-chain-nextest/ci/junit.xml");
            fs::create_dir_all(report.parent().ok_or_else(|| IoError::other("parent"))?)?;
            fs::write(
                report,
                format!(
                    "<testsuites tests=\"1\" failures=\"0\"><testsuite name=\"{binary}\" tests=\"1\" failures=\"0\"><testcase classname=\"{binary}\" name=\"{name}\"></testcase></testsuite></testsuites>"
                ),
            )?;
        } else {
            fs::write(invocation.stdout, b"fixture stage\n")?;
        }
        Ok(critx_runners::Exit {
            termination: critx_protocol::Termination::Code(0),
            containment: "fixture launcher".into(),
        })
    }
}

/// A developer's home with its own Cargo configuration: an explicit scratch directory below it
/// is used as given, and the configuration is bound by a descriptor that names no user or path.
#[test]
fn configuration_above_an_explicit_scratch_is_bound_not_refused()
-> Result<(), Box<dyn std::error::Error>> {
    let d = cargo_fixture_dir()?;
    let home = d.path().join("developer");
    fs::create_dir_all(home.join(".cargo"))?;
    let own = "[build]\njobs = 2\n";
    fs::write(home.join(".cargo/config.toml"), own)?;
    let workspace = home.join("src");
    copy(
        &fixtures().join("rust-smoke"),
        &workspace.join("rust-smoke"),
    );
    let scratch = home.join("build");
    fs::create_dir(&scratch)?;
    let out = home.join("evidence");
    let mut options = critx_runners::RunOptions::new(&workspace, &out);
    options.scratch = Some(&scratch);
    let report = critx_runners::run_with("infrastructure-smoke", &options, &mut FixtureLauncher)?;
    let rows = report
        .detail
        .pointer("/attempted_stages")
        .and_then(Value::as_array)
        .ok_or("missing stage rows")?;
    assert_eq!(rows.len(), 4, "{}", report.detail);
    let home_text = home.to_string_lossy().into_owned();
    for row in rows {
        assert_eq!(text_field(row, "/examination_outcome")?, "pass", "{row}");
        let run = data(&out.join(text_field(row, "/run")?));
        assert_eq!(run.pointer("/tool_receipt/omissions"), Some(&json!([])));
        assert_eq!(
            run.pointer("/tool_receipt/inputs"),
            run.pointer("/selection/inputs")
        );
        let listed = run
            .pointer("/selection/inputs/cargo-configuration")
            .and_then(Value::as_array)
            .ok_or("no listed configuration")?;
        let own_listed = listed
            .iter()
            .filter_map(Value::as_str)
            .map(|key| data(&out.join(key)))
            .filter(|descriptor| {
                descriptor.get("sha256") == Some(&json!(critx_wire::sha256_hex(own.as_bytes())))
            })
            .collect::<Vec<_>>();
        assert_eq!(own_listed.len(), 1, "{listed:?}");
        assert_eq!(
            own_listed.first().and_then(|d| d.get("position")),
            Some(&json!("parent-2"))
        );
        assert!(!run.to_string().contains(&home_text));
        assert!(
            !own_listed
                .iter()
                .any(|d| d.to_string().contains(&home_text))
        );
    }
    // The attempt ran in the given directory and left nothing there.
    assert_eq!(fs::read_dir(&scratch)?.count(), 0);
    Ok(())
}

/// A provider root configured as a symbolic link is not followed; the receipt names the
/// patch, and a build that then cannot find the provider says how to fix it.
#[cfg(unix)]
#[test]
fn linked_provider_root_keeps_its_disclosure() -> Result<(), Box<dyn std::error::Error>> {
    let d = cargo_fixture_dir()?;
    let workspace = d.path().join("consumer");
    copy(
        &fixtures().join("rust-smoke"),
        &workspace.join("rust-smoke"),
    );
    let provider = d.path().join("provider");
    fs::create_dir_all(provider.join("src"))?;
    fs::write(
        provider.join("Cargo.toml"),
        "[package]\nname='patch-provider'\nversion='0.1.0'\nedition='2021'\n",
    )?;
    fs::write(provider.join("src/lib.rs"), "pub const VALUE: u32 = 1;\n")?;
    std::os::unix::fs::symlink(&provider, workspace.join("linked-provider"))?;
    fs::create_dir(workspace.join(".dd-12"))?;
    let config = workspace.join(".dd-12/host.toml");
    // Trailing path syntax must not make the check follow the link.
    fs::write(
        &config,
        "[patch.crates-io]\npatch-provider = { path = 'linked-provider/' }\n",
    )?;
    let disclosed = "patch.crates-io.patch-provider: the configured provider root is a symbolic link and is not followed; set the patch path to the directory it points to";
    let out = d.path().join("evidence");
    let mut options = critx_runners::RunOptions::new(&workspace, &out);
    options.cargo_config = Some(&config);
    critx_runners::run_with("infrastructure-smoke", &options, &mut FixtureLauncher)?;
    let run = data(&out.join("a1-build.json"));
    let omissions = run
        .pointer("/tool_receipt/omissions")
        .and_then(Value::as_array)
        .ok_or("missing omissions")?;
    assert!(omissions.contains(&json!(disclosed)), "{omissions:?}");
    assert!(
        !out.join("overlay/crates-io/patch-provider/Cargo.toml")
            .exists()
    );

    // A consumer that needs the provider: the real build fails and the row says why.
    let manifest = workspace.join("rust-smoke/Cargo.toml");
    let text = fs::read_to_string(&manifest)?.replace(
        "[workspace]",
        "[dependencies]\npatch-provider = '=0.1.0'\n\n[workspace]",
    );
    fs::write(&manifest, text)?;
    let lock = workspace.join("rust-smoke/Cargo.lock");
    let mut text = fs::read_to_string(&lock)?;
    text.push_str("dependencies = [\"patch-provider\"]\n\n[[package]]\nname = \"patch-provider\"\nversion = \"0.1.0\"\n");
    fs::write(&lock, text)?;
    let failed = d.path().join("failed");
    let mut options = critx_runners::RunOptions::new(&workspace, &failed);
    options.cargo_config = Some(&config);
    let report = critx_runners::run("infrastructure-smoke", &options)?;
    let build = report
        .detail
        .pointer("/attempted_stages/0")
        .ok_or("missing build row")?;
    assert_eq!(text_field(build, "/outcome")?, "failed", "{build}");
    assert!(
        text_field(build, "/next")?.starts_with(
            "patch.crates-io.patch-provider points at a symbolic link, which the runner does not follow or copy"
        ),
        "{build}"
    );
    Ok(())
}

/// Writes what `FixtureLauncher` writes, after letting the test act during the stage.
struct Hooked<F>(F);
impl<F: FnMut(&str, &critx_runners::Invocation<'_>) -> IoResult<()>> critx_runners::Dispatch
    for Hooked<F>
{
    fn admit(&mut self, _: &str, _: &str, _: &str) -> critx_runners::Result<()> {
        Ok(())
    }
    fn launch(
        &mut self,
        invocation: critx_runners::Invocation<'_>,
    ) -> IoResult<critx_runners::Exit> {
        let argv = invocation.argv.join(" ");
        (self.0)(&argv, &invocation)?;
        let mut fixture = FixtureLauncher;
        critx_runners::Dispatch::launch(&mut fixture, invocation)
    }
}

fn omissions_of(run: &Value) -> Vec<String> {
    run.pointer("/tool_receipt/omissions")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|o| o.as_str().map(str::to_owned))
        .collect()
}

/// The configuration file the runner writes and passes with --config is checked before and
/// after each stage: a stage that changes it has an omission that does not carry its bytes.
#[test]
fn changed_runner_written_configuration_is_an_omission() -> Result<(), Box<dyn std::error::Error>> {
    let d = cargo_fixture_dir()?;
    let workspace = d.path().join("consumer");
    copy(
        &fixtures().join("rust-smoke"),
        &workspace.join("rust-smoke"),
    );
    let provider = d.path().join("provider");
    fs::create_dir_all(provider.join("src"))?;
    fs::write(
        provider.join("Cargo.toml"),
        "[package]\nname='patch-provider'\nversion='0.1.0'\nedition='2021'\n",
    )?;
    fs::write(provider.join("src/lib.rs"), "pub const VALUE: u32 = 1;\n")?;
    fs::create_dir(workspace.join(".dd-12"))?;
    let config = workspace.join(".dd-12/host.toml");
    fs::write(
        &config,
        format!(
            "[patch.crates-io]\npatch-provider = {{ path = '{}' }}\n",
            provider.display()
        ),
    )?;
    let out = d.path().join("evidence");
    let mut options = critx_runners::RunOptions::new(&workspace, &out);
    options.cargo_config = Some(&config);
    let mut changes = Hooked(|argv: &str, invocation: &critx_runners::Invocation<'_>| {
        if argv.contains("--no-run") {
            let at = invocation
                .argv
                .iter()
                .position(|a| a == "--config")
                .ok_or_else(|| IoError::other("no --config"))?;
            let file = invocation
                .argv
                .get(at + 1)
                .ok_or_else(|| IoError::other("no --config value"))?;
            let mut text = fs::read_to_string(file)?;
            text.push_str("\n[profile.test]\nopt-level = 3\n");
            fs::write(file, text)?;
        }
        Ok(())
    });
    let report = critx_runners::run_with("infrastructure-smoke", &options, &mut changes)?;
    let rows = report
        .detail
        .pointer("/attempted_stages")
        .and_then(Value::as_array)
        .ok_or("missing stage rows")?;
    for (stage, expected) in [
        (
            "build",
            "passed with --config differs from the bytes the runner wrote",
        ),
        (
            "discover",
            "passed with --config differs from the bytes the runner wrote",
        ),
    ] {
        let row = rows
            .iter()
            .find(|r| r.get("stage") == Some(&json!(stage)))
            .ok_or("missing row")?;
        assert_eq!(text_field(row, "/examination_outcome")?, "unknown", "{row}");
        let run = data(&out.join(text_field(row, "/run")?));
        let omitted = omissions_of(&run);
        assert!(omitted.iter().any(|o| o.contains(expected)), "{omitted:?}");
        assert!(omitted.iter().all(|o| !o.contains("opt-level")));
    }
    Ok(())
}

/// The older file name left beside the newer one with identical bytes changes what Cargo reads:
/// the stage that left it has an omission, and the next stage binds the new descriptor.
#[test]
fn older_configuration_name_beside_newer_is_a_change() -> Result<(), Box<dyn std::error::Error>> {
    let d = cargo_fixture_dir()?;
    let home = d.path().join("developer");
    fs::create_dir_all(home.join(".cargo"))?;
    let same = "[build]\njobs = 2\n";
    fs::write(home.join(".cargo/config.toml"), same)?;
    let workspace = home.join("src");
    copy(
        &fixtures().join("rust-smoke"),
        &workspace.join("rust-smoke"),
    );
    let scratch = home.join("build");
    fs::create_dir(&scratch)?;
    let out = home.join("evidence");
    let mut options = critx_runners::RunOptions::new(&workspace, &out);
    options.scratch = Some(&scratch);
    let older = home.join(".cargo/config");
    let mut leaves = Hooked(|argv: &str, _: &critx_runners::Invocation<'_>| {
        if argv.contains("--no-run") {
            fs::write(&older, same)?;
        }
        Ok(())
    });
    let report = critx_runners::run_with("infrastructure-smoke", &options, &mut leaves)?;
    let row = |stage: &str| {
        report
            .detail
            .pointer("/attempted_stages")
            .and_then(Value::as_array)
            .and_then(|rows| rows.iter().find(|r| r.get("stage") == Some(&json!(stage))))
            .cloned()
            .unwrap_or_default()
    };
    let build = data(&out.join(text_field(&row("build"), "/run")?));
    assert!(
        omissions_of(&build)
            .iter()
            .any(|o| o.contains("parent-2-") && o.contains("appeared or changed")),
        "{build}"
    );
    let discover = data(&out.join(text_field(&row("discover"), "/run")?));
    assert_eq!(omissions_of(&discover), Vec::<String>::new());
    let listed = discover
        .pointer("/selection/inputs/cargo-configuration")
        .and_then(Value::as_array)
        .ok_or("no listed configuration")?;
    assert!(
        listed.iter().filter_map(Value::as_str).any(|key| {
            let descriptor = data(&out.join(key));
            descriptor.get("file") == Some(&json!(".cargo/config"))
                && descriptor.get("also_present_not_read") == Some(&json!(".cargo/config.toml"))
        }),
        "{listed:?}"
    );
    assert_eq!(text_field(&row("test"), "/examination_outcome")?, "pass");
    Ok(())
}

/// Rebind one file of an evidence directory and every record that cites it.
fn rebind_discovery(out: &Path, change: &Change) -> Result<(), Box<dyn std::error::Error>> {
    let list_key = "a1-discover/report";
    let mut list = data(&out.join(list_key));
    (change.list)(list.as_object_mut().ok_or("list object")?);
    let list_bytes = critx_wire::canonical_json_bytes(&list)?;
    fs::write(out.join(list_key), &list_bytes)?;
    let list_binding = json!(Bytes::of(Key::parse(list_key)?, &list_bytes));
    let mut discover = data(&out.join("a1-discover.json"));
    (change.record)(&mut discover);
    for output in discover
        .get_mut("outputs")
        .and_then(Value::as_array_mut)
        .ok_or("discover outputs")?
    {
        if output.get("key") == Some(&json!(list_key)) {
            *output = list_binding.clone();
        }
    }
    let discover_bytes = critx_wire::canonical_json_bytes(&discover)?;
    // Only the keys the test cites hold the changed record; a passing one stays elsewhere.
    let mut native = Vec::new();
    for key in change.native {
        fs::write(out.join(key), &discover_bytes)?;
        native.push(critx_cert::reference(
            &Bytes::of(Key::parse(key)?, &discover_bytes),
            "critx.run/1",
        ));
    }
    let inventory_key = "a1-test-inputs.json";
    let entries: Vec<Bytes> = serde_json::from_value(
        data(&out.join(inventory_key))
            .get("entries")
            .cloned()
            .ok_or("inventory entries")?,
    )?;
    let entries = entries
        .into_iter()
        .map(|entry| {
            if entry.key.as_str() == list_key {
                Bytes::of(entry.key, &list_bytes)
            } else {
                entry
            }
        })
        .collect::<Vec<_>>();
    let inventory = critx_wire::inventory_bytes(&entries, &Limits::default())?;
    fs::write(out.join(inventory_key), &inventory)?;
    let mut test = data(&out.join("a1-test.json"));
    let fields = test.as_object_mut().ok_or("test object")?;
    fields.insert(
        "inputs".into(),
        json!(critx_cert::reference(
            &Bytes::of(Key::parse(inventory_key)?, &inventory),
            "critx.inventory/1"
        )),
    );
    fields.insert("native".into(), json!(native));
    fs::write(
        out.join("a1-test.json"),
        critx_wire::canonical_json_bytes(&test)?,
    )?;
    Ok(())
}

/// A change to a kept discovery run: to its list, and to its record.
struct Change {
    name: &'static str,
    list: fn(&mut serde_json::Map<String, Value>),
    record: fn(&mut Value),
    /// The keys the discovery record is stored and bound under in the test's native references.
    native: &'static [&'static str],
    /// The test's exit and the start of its limitation, where the runner decides it.
    test: Option<&'static str>,
}

fn without_observation(record: &mut Value) {
    if let Some(roles) = record
        .pointer_mut("/tool_receipt/outputs")
        .and_then(Value::as_object_mut)
    {
        roles.remove("environment-observation");
    }
}

fn first_case(list: &mut serde_json::Map<String, Value>) -> Option<&mut Value> {
    list.get_mut("rust-suites")?
        .as_object_mut()?
        .values_mut()
        .next()?
        .get_mut("testcases")?
        .as_object_mut()?
        .values_mut()
        .next()
}

/// The changes to a kept discovery run that must leave the test that cites it without credit.
fn discovery_changes() -> [Change; 8] {
    let keep: fn(&mut Value) = |_| {};
    [
        Change {
            name: "no test count",
            list: |list| {
                list.remove("test-count");
            },
            record: keep,
            native: &["a1-discover.json"],
            test: Some("the discovery list this test cites cannot be read as a nextest list"),
        },
        Change {
            name: "a contradicting count",
            list: |list| {
                list.insert("test-count".into(), json!(2));
            },
            record: keep,
            native: &["a1-discover.json"],
            test: Some("the test does not cite exactly one discovery run"),
        },
        Change {
            name: "a binary ID that differs from its key",
            list: |list| {
                if let Some(suite) = list
                    .get_mut("rust-suites")
                    .and_then(Value::as_object_mut)
                    .and_then(|suites| suites.values_mut().next())
                {
                    suite["binary-id"] = json!("another-binary");
                }
            },
            record: keep,
            native: &["a1-discover.json"],
            test: None,
        },
        Change {
            name: "the only case excluded by its filter",
            list: |list| {
                if let Some(case) = first_case(list) {
                    case["filter-match"] = json!({"status":"mismatch","reason":"string"});
                }
            },
            record: keep,
            native: &["a1-discover.json"],
            test: None,
        },
        Change {
            name: "no environment observation in the discovery receipt",
            list: |_| {},
            record: without_observation,
            native: &["a1-discover.json"],
            test: Some("the test does not cite exactly one discovery run"),
        },
        Change {
            name: "that discovery record bound under another name",
            list: |_| {},
            record: without_observation,
            native: &["discovery.json"],
            test: Some("the test does not cite exactly one discovery run"),
        },
        Change {
            name: "no discovery record bound",
            list: |_| {},
            record: keep,
            native: &[],
            test: None,
        },
        Change {
            name: "two discovery records bound",
            list: |_| {},
            record: keep,
            native: &["a1-discover.json", "discovery.json"],
            test: None,
        },
    ]
}

/// A kept test gains no credit when the discovery run it cites does not pass its own stage
/// examination, even with every suite listed and a matching one-member report: the list has
/// no test count, a declared count of two beside one listed case, a binary ID that differs from
/// its key, or its one case excluded by its filter; or the discovery receipt lacks its
/// environment-observation role.
#[test]
fn unreadable_discovery_list_gives_no_test_credit() -> Result<(), Box<dyn std::error::Error>> {
    let changes = discovery_changes();
    for change in &changes {
        let d = cargo_fixture_dir()?;
        let workspace = d.path().join("src");
        copy(
            &fixtures().join("rust-smoke"),
            &workspace.join("rust-smoke"),
        );
        let out = d.path().join("evidence");
        let options = critx_runners::RunOptions::new(&workspace, &out);
        critx_runners::run_with("infrastructure-smoke", &options, &mut FixtureLauncher)?;
        let check = |record: &str| {
            cmd(
                &["check"],
                &out.join(record),
                &["--root", &out.to_string_lossy()],
            )
        };
        assert_eq!(check("a1-test.json").0, 0, "the untouched record passes");
        rebind_discovery(&out, change)?;
        let name = change.name;
        // The changed discovery record, where one alone is bound, fails when checked by itself.
        if let [one] = change.native {
            let (exit, result) = check(one);
            assert_ne!(exit, 0, "{name}: the discovery run by itself: {result}");
        }
        let (exit, result) = check("a1-test.json");
        assert_ne!(exit, 0, "{name}: {result}");
        if let Some(limitation) = change.test {
            assert_eq!(exit, 2, "{name}: {result}");
            assert!(
                text_field(&result, "/detail/limitation")?.starts_with(limitation),
                "{name}: {result}"
            );
        }
    }
    Ok(())
}

/// A stage whose report is a file keeps the tool's standard output in the local evidence
/// directory, bound by nothing.
#[test]
fn test_stage_standard_output_stays_local() -> Result<(), Box<dyn std::error::Error>> {
    let d = cargo_fixture_dir()?;
    let workspace = d.path().join("src");
    copy(
        &fixtures().join("rust-smoke"),
        &workspace.join("rust-smoke"),
    );
    let out = d.path().join("evidence");
    let options = critx_runners::RunOptions::new(&workspace, &out);
    let marker = "standard output of the test stage";
    let report = critx_runners::run_with(
        "infrastructure-smoke",
        &options,
        &mut PrintingLauncher(marker),
    )?;
    assert_eq!(fs::read_to_string(out.join("a1-test/stdout"))?, marker);
    // No input or output closure of any stage of the attempt holds it.
    assert_eq!(
        bound_files_holding(&out, &json!({ "detail": report.detail }), marker)?,
        Vec::<String>::new()
    );
    Ok(())
}

/// The fixture launcher, with the test stage also printing `self.0` to standard output.
struct PrintingLauncher(&'static str);
impl critx_runners::Dispatch for PrintingLauncher {
    fn admit(&mut self, _: &str, _: &str, _: &str) -> critx_runners::Result<()> {
        Ok(())
    }
    fn launch(
        &mut self,
        invocation: critx_runners::Invocation<'_>,
    ) -> IoResult<critx_runners::Exit> {
        let test = invocation.argv.join(" ").contains("nextest run");
        let stdout = invocation.stdout.to_owned();
        let exit = critx_runners::Dispatch::launch(&mut FixtureLauncher, invocation)?;
        if test {
            fs::write(stdout, self.0)?;
        }
        Ok(exit)
    }
}

/// A discovery list the runner cannot read is not bound: the receipt names the fixed omission
/// and none of the reader's text, and the original stays local.
#[test]
fn unreadable_discovery_list_is_one_fixed_omission() -> Result<(), Box<dyn std::error::Error>> {
    let d = cargo_fixture_dir()?;
    let workspace = d.path().join("src");
    copy(
        &fixtures().join("rust-smoke"),
        &workspace.join("rust-smoke"),
    );
    let unreadable = d.path().join("unreadable");
    critx_runners::run_with(
        "infrastructure-smoke",
        &critx_runners::RunOptions::new(&workspace, &unreadable),
        &mut UnreadableList,
    )?;
    let run = data(&unreadable.join("a1-discover.json"));
    assert_eq!(omissions_of(&run), ["output report: unreadable"]);
    let text = run.to_string();
    assert!(
        !text.contains("not a list") && !text.contains("/local-"),
        "{text}"
    );
    assert_eq!(
        fs::read_to_string(unreadable.join("a1-discover/local-discovery.json"))?,
        "not a list"
    );
    assert!(
        fs::read_to_string(unreadable.join("a1-discover/local-reason"))?
            .contains("local-discovery.json")
    );
    Ok(())
}

/// The fixture launcher, with discovery printing something that is not a nextest list.
struct UnreadableList;
impl critx_runners::Dispatch for UnreadableList {
    fn admit(&mut self, _: &str, _: &str, _: &str) -> critx_runners::Result<()> {
        Ok(())
    }
    fn launch(
        &mut self,
        invocation: critx_runners::Invocation<'_>,
    ) -> IoResult<critx_runners::Exit> {
        let list = invocation.argv.join(" ").contains("nextest list");
        let stdout = invocation.stdout.to_owned();
        let exit = critx_runners::Dispatch::launch(&mut FixtureLauncher, invocation)?;
        if list {
            fs::write(stdout, "not a list")?;
        }
        Ok(exit)
    }
}

const ENDPOINT: &str = "internal-endpoint.fixture.invalid";

/// The smoke fixture below a directory whose Cargo configuration alone supplies `ENDPOINT`,
/// with `lib` appended and `files` written over it; it returns the attempt's suite report.
fn run_below_endpoint(
    d: &Path,
    lib: &str,
    files: &[(&str, &str)],
) -> Result<(PathBuf, Value), Box<dyn std::error::Error>> {
    fs::create_dir(d.join(".cargo"))?;
    fs::write(
        d.join(".cargo/config.toml"),
        format!("[env]\nCRITX_FIXTURE_ENDPOINT = \"{ENDPOINT}\"\n"),
    )?;
    let input = d.join("src");
    copy(&fixtures().join("rust-smoke"), &input);
    let mut source = fs::read_to_string(input.join("src/lib.rs"))?;
    source.push_str(lib);
    fs::write(input.join("src/lib.rs"), source)?;
    for (name, body) in files {
        let path = input.join(name);
        fs::create_dir_all(path.parent().ok_or("parent")?)?;
        fs::write(path, body)?;
    }
    let out = d.join("evidence");
    let (_, result) = cmd(
        &["run", "infrastructure-smoke", "--workspace"],
        &input,
        &["--out", utf8(&out)?],
    );
    Ok((out, result))
}

fn stage_row<'a>(result: &'a Value, stage: &str) -> IoResult<&'a Value> {
    result
        .pointer("/detail/attempted_stages")
        .and_then(Value::as_array)
        .and_then(|rows| rows.iter().find(|r| r.get("stage") == Some(&json!(stage))))
        .ok_or_else(|| IoError::other(format!("{stage}: {result}")))
}

/// Everything the attempted stages bind, which is what a publisher or a package carries:
/// each run record, its input inventory and entries, and its outputs. Returns the files that
/// contain `ENDPOINT`.
fn bound_files_holding_endpoint(
    out: &Path,
    result: &Value,
) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    bound_files_holding(out, result, ENDPOINT)
}

/// The files every stage of the attempt binds (each record, its input inventory and entries,
/// its outputs) that contain `needle`. A bound file that cannot be read fails the scan.
fn bound_files_holding(
    out: &Path,
    result: &Value,
    needle: &str,
) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let mut bound = Vec::new();
    for row in result
        .pointer("/detail/attempted_stages")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let record = text_field(row, "/run")?.to_owned();
        let original = data(&out.join(&record));
        let inventory = text_field(&original, "/inputs/key")?.to_owned();
        for entry in data(&out.join(&inventory))
            .get("entries")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .chain(
                original
                    .get("outputs")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten(),
            )
        {
            bound.push(text_field(entry, "/key")?.to_owned());
        }
        bound.extend([record, inventory]);
    }
    assert!(bound.iter().any(|key| key.ends_with("/report")));
    // A bound file that cannot be read fails the scan.
    let mut holding = Vec::new();
    for key in bound {
        let body = fs::read(out.join(&key))?;
        if body.windows(needle.len()).any(|w| w == needle.as_bytes()) {
            holding.push(key);
        }
    }
    Ok(holding)
}

/// A build script's warning carrying a value that only a configuration above the attempt
/// supplies is on the build's standard error, which stays local: no stage of the attempt binds
/// it.
#[test]
fn build_script_warning_stays_local() -> Result<(), Box<dyn std::error::Error>> {
    let d = cargo_fixture_dir()?;
    let (out, result) = run_below_endpoint(
        d.path(),
        "",
        &[(
            "build.rs",
            "fn main() {\n    let value = std::env::var(\"CRITX_FIXTURE_ENDPOINT\").unwrap_or_default();\n    println!(\"cargo:rerun-if-env-changed=CRITX_FIXTURE_ENDPOINT\");\n    println!(\"cargo:warning=endpoint {value}\");\n}\n",
        )],
    )?;
    let build = stage_row(&result, "build")?;
    assert_eq!(text_field(build, "/outcome")?, "completed", "{build}");
    let id = text_field(build, "/run")?
        .trim_end_matches(".json")
        .to_owned();
    assert!(fs::read_to_string(out.join(format!("{id}/stderr")))?.contains(ENDPOINT));
    let run = data(&out.join(text_field(build, "/run")?));
    assert_eq!(
        text_field(&run, "/tool_receipt/configuration/cargo_stderr")?,
        "retained locally"
    );
    assert_eq!(
        bound_files_holding_endpoint(&out, &result)?,
        Vec::<String>::new()
    );
    Ok(())
}

/// Launches each stage's real tool and copies, from the same invocation, the report it emitted
/// (its standard output, or the `JUnit` file the test stage writes), apart from the runner's
/// binding path.
#[cfg(target_os = "linux")]
struct Tee {
    dir: PathBuf,
    emitted: Vec<(PathBuf, Vec<PathBuf>)>,
}
#[cfg(target_os = "linux")]
impl critx_runners::Dispatch for Tee {
    fn admit(&mut self, _: &str, _: &str, _: &str) -> critx_runners::Result<()> {
        Ok(())
    }
    fn launch(
        &mut self,
        invocation: critx_runners::Invocation<'_>,
    ) -> IoResult<critx_runners::Exit> {
        let source = if invocation.argv.join(" ").contains("nextest run") {
            invocation.cwd.join(".test-chain-nextest/ci/junit.xml")
        } else {
            invocation.stdout.to_owned()
        };
        // The attempt directory as given and canonical, while it exists.
        let attempt = invocation.scratch.parent().map_or_else(Vec::new, |a| {
            vec![
                a.to_owned(),
                a.canonicalize().unwrap_or_else(|_| a.to_owned()),
            ]
        });
        let exit = critx_runners::stage::launch(invocation)?;
        let copy = self.dir.join(self.emitted.len().to_string());
        fs::write(&copy, fs::read(source)?)?;
        self.emitted.push((copy, attempt));
        Ok(exit)
    }
}

/// The release branch's population form of a nextest list: test count, and per suite its
/// status, binary ID and cases with kind, ignored and filter-match.
#[cfg(target_os = "linux")]
fn population(list: &Value) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let mut suites = serde_json::Map::new();
    for (id, suite) in list
        .get("rust-suites")
        .and_then(Value::as_object)
        .ok_or("suites")?
    {
        let mut kept = serde_json::Map::new();
        for field in ["status", "binary-id"] {
            if let Some(value) = suite.get(field) {
                kept.insert(field.into(), value.clone());
            }
        }
        let mut cases = serde_json::Map::new();
        for (name, case) in suite
            .get("testcases")
            .and_then(Value::as_object)
            .ok_or("cases")?
        {
            let mut fields = serde_json::Map::new();
            for field in ["kind", "ignored", "filter-match"] {
                if let Some(value) = case.get(field) {
                    fields.insert(field.into(), value.clone());
                }
            }
            cases.insert(name.clone(), fields.into());
        }
        kept.insert("testcases".into(), cases.into());
        suites.insert(id.clone(), kept.into());
    }
    Ok(critx_wire::canonical_json_bytes(
        &json!({"rust-suites":suites,"test-count":list.get("test-count")}),
    )?)
}

/// Run `suite` with the stand-in dispatcher and compare, per executed stage, the emitted
/// report with the bound one.
#[cfg(target_os = "linux")]
fn measure(
    suite: &str,
    workspace: &Path,
    base: &Path,
    home: &Path,
) -> Result<Vec<(String, bool)>, Box<dyn std::error::Error>> {
    let mut measured = Vec::new();
    let out = base.join(format!("evidence-{suite}"));
    let tee_dir = base.join(format!("emitted-{suite}"));
    fs::create_dir_all(&tee_dir)?;
    let mut tee = Tee {
        dir: tee_dir,
        emitted: Vec::new(),
    };
    let report = critx_runners::run_with(
        suite,
        &critx_runners::RunOptions::new(workspace, &out),
        &mut tee,
    )?;
    let rows = report
        .detail
        .get("attempted_stages")
        .and_then(Value::as_array)
        .ok_or("rows")?;
    assert_eq!(rows.len(), tee.emitted.len(), "{suite}");
    for (row, (copy, attempt)) in rows.iter().zip(&tee.emitted) {
        let stage = text_field(row, "/stage")?;
        let run = data(&out.join(text_field(row, "/run")?));
        let roles = run
            .pointer("/tool_receipt/outputs")
            .and_then(Value::as_object)
            .ok_or("roles")?;
        let (_, keys) = roles
            .iter()
            .find(|(role, _)| role.as_str() != "environment-observation")
            .ok_or("report role")?;
        let bound = fs::read(out.join(keys.pointer("/0").and_then(Value::as_str).ok_or("key")?))?;
        let emitted = fs::read(copy)?;
        let expected = if stage == "discover" {
            population(&serde_json::from_slice(&emitted)?)?
        } else {
            let mut text = String::from_utf8(emitted)?;
            for dir in attempt {
                text = text.replace(dir.to_string_lossy().as_ref(), "{attempt}");
            }
            text.replace(home.to_string_lossy().as_ref(), "{home}")
                .into_bytes()
        };
        let equal = expected == bound;
        if !equal {
            let start = |bytes: &[u8]| {
                String::from_utf8_lossy(bytes)
                    .chars()
                    .take(300)
                    .collect::<String>()
            };
            println!(
                "difference\t{stage}\t{:?}\t{:?}",
                start(&expected),
                start(&bound)
            );
        }
        println!(
            "measured\t{suite}\t{stage}\t{}\t{}",
            if equal { "equal" } else { "differs" },
            bound.len()
        );
        measured.push((stage.to_owned(), equal));
    }
    Ok(measured)
}

/// For every catalog tool a test here executes, the bytes the tool emitted equal the bytes the
/// stage binds once the attempt and home paths are replaced; the discovery list is bound in the
/// release branch's population form of the emitted list.
///
/// Linux only: there the fixture's tools emit the attempt and home paths only in their plain
/// spelling (a file URL is `file://` followed by it), which is all the reference replaces.
/// Elsewhere a tool can emit other spellings (a Windows file URL, a JSON-escaped path) that
/// this reference does not derive.
#[cfg(target_os = "linux")]
#[test]
fn emitted_reports_are_bound_as_written() -> Result<(), Box<dyn std::error::Error>> {
    let d = cargo_fixture_dir()?;
    let cargo = d.path().join("cargo");
    copy(&fixtures().join("rust-smoke"), &cargo.join("rust-smoke"));
    let data_dir = d.path().join("data");
    fs::create_dir_all(&data_dir)?;
    fs::write(data_dir.join("subject.json"), "{\"a\":1,\"a\":2}")?;
    let scripts = d.path().join("python/regen/scripts");
    python_guard_fixture(&scripts, SKIPPED_PYTHON_CASE, "")?;
    let home = std::env::home_dir().unwrap_or_default();
    let mut measured = Vec::new();
    for (suite, workspace) in [
        ("infrastructure-smoke", &cargo),
        ("clippy-fixture", &cargo.join("rust-smoke")),
        ("json-keys", &data_dir),
        ("json-syntax", &data_dir),
        ("regen-python", &d.path().join("python")),
    ] {
        measured.extend(measure(suite, workspace, d.path(), &home)?);
    }
    let stages = measured.iter().map(|(s, _)| s.as_str()).collect::<Vec<_>>();
    for stage in [
        "build",
        "discover",
        "test",
        "doctest",
        "clippy",
        "json-keys",
        "json-syntax",
        "python-guards",
    ] {
        assert!(stages.contains(&stage), "{stage} not executed: {stages:?}");
    }
    assert!(measured.iter().all(|(_, equal)| *equal), "{measured:?}");
    Ok(())
}
