//! Re-enter this test executable as the stage or its descendant. No installed test helper or shell.
#![cfg(windows)]
use critx_protocol::Termination;
use critx_runners::{Exit, Invocation, launch};
use std::{
    env,
    fs::{self, File},
    io::{self, Read, Write},
    os::windows::{ffi::OsStrExt, fs::OpenOptionsExt, process::CommandExt},
    path::Path,
    process::{self, Command},
    thread,
    time::{Duration, Instant},
};

const PLACEHOLDER_BIN: &str = "VC/Tools/MSVC/14.40.33807/bin/HostX64/x64";

fn invoke(
    dir: &Path,
    exe: &Path,
    test: &str,
    timeout: Duration,
    output: u64,
    memory: u64,
) -> io::Result<Exit> {
    launch(Invocation {
        exe,
        python_launcher: false,
        argv: &[
            "--ignored".into(),
            "--exact".into(),
            test.into(),
            "--nocapture".into(),
        ],
        cwd: dir,
        scratch: dir,
        package_replay: false,
        stdin: Some(File::open(dir.join("input"))?),
        stdout: &dir.join("out"),
        stderr: &dir.join("err"),
        timeout,
        max_output: output,
        memory_bytes: memory,
    })
}
fn fixture(mode: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("mode"), mode).unwrap();
    fs::write(dir.path().join("input"), b"input with spaces\x00").unwrap();
    dir
}
fn marker(name: &str) -> File {
    File::options()
        .create_new(true)
        .write(true)
        .share_mode(0)
        .open(name)
        .unwrap()
}
fn helper(test: &str) -> Command {
    let mut cmd = Command::new(env::current_exe().unwrap());
    cmd.args(["--ignored", "--exact", test, "--nocapture"]);
    cmd
}
#[test]
#[ignore = "child executable invoked by the Windows supervision tests"]
fn stage_process() -> io::Result<()> {
    let mode = fs::read_to_string("mode").unwrap();
    match mode.as_str() {
        "io" => {
            let mut bytes = Vec::new();
            io::stdin().read_to_end(&mut bytes).unwrap();
            assert_eq!(bytes, b"input with spaces\x00");
            assert_eq!(env::var_os("TEMP"), env::var_os("TMPDIR"));
            for key in ["TEMP", "TMP", "TMPDIR", "CARGO_HOME", "CARGO_TARGET_DIR"] {
                assert!(
                    !env::var_os(key)
                        .unwrap()
                        .as_encoded_bytes()
                        .starts_with(br"\\?\"),
                    "{key} is verbatim"
                );
            }
            assert!(
                !env::current_dir()
                    .unwrap()
                    .as_os_str()
                    .as_encoded_bytes()
                    .starts_with(br"\\?\")
            );
            assert_eq!(env::var("CARGO_NET_OFFLINE").as_deref(), Ok("true"));
            assert_eq!(env::var("VSCMD_SKIP_SENDTELEMETRY").as_deref(), Ok("1"));
            fs::write("endpoint", env::var("_MSPDBSRV_ENDPOINT_").unwrap()).unwrap();
            print!("stage stdout");
            io::stdout().flush().unwrap();
            eprint!("stage stderr");
            process::exit(17);
        }
        "argv" => {
            let args: Vec<_> = env::args_os()
                .skip(1)
                .map(|arg| arg.encode_wide().collect::<Vec<_>>())
                .collect();
            fs::write("argv", serde_json::to_vec(&args)?)?;
        }
        "path-helper" => {
            Command::new(
                env::current_dir()
                    .unwrap()
                    .join(PLACEHOLDER_BIN)
                    .join("mspdbsrv.exe"),
            )
            .args(["--ignored", "--exact", "grandchild_process"])
            .creation_flags(windows_sys::Win32::System::Threading::DETACHED_PROCESS)
            .spawn()
            .unwrap();
            assert!(wait_for_grandchild(Path::new(".")));
        }
        "tree" | "settle" | "lingering" => {
            let _lock = marker("stage.lock");
            let mut child = helper("descendant_process").spawn().unwrap();
            if mode == "tree" {
                child.wait().unwrap();
            } else {
                assert!(
                    wait_for_grandchild(Path::new(".")),
                    "grandchild did not start within 30 s"
                );
            }
        }
        "memory" => {
            fs::write("allocating", b"started").unwrap();
            std::hint::black_box(vec![42u8; 192 << 20]);
        }
        "output" => {
            io::stderr().write_all(&[b'x'; 8192]).unwrap();
        }
        other => panic!("unknown fixture mode {other}"),
    }
    Ok(())
}
#[test]
#[ignore = "child executable invoked by stage_process"]
fn descendant_process() {
    let _lock = marker("descendant.lock");
    helper("grandchild_process").status().unwrap();
}
#[test]
#[ignore = "child executable invoked by descendant_process"]
fn grandchild_process() {
    let _lock = marker("grandchild.lock");
    let short = fs::read_to_string("mode").unwrap() == "settle";
    thread::sleep(if short {
        Duration::from_millis(500)
    } else {
        Duration::from_secs(600)
    });
}
#[test]
fn exit_output_and_binary_stdin() {
    let d = fixture("io");
    let e = invoke(
        &d.path().canonicalize().unwrap(),
        &env::current_exe().unwrap(),
        "stage_process",
        Duration::from_secs(10),
        8192,
        128 << 20,
    )
    .unwrap();
    let stderr = fs::read_to_string(d.path().join("err")).unwrap();
    assert_eq!(
        e.termination,
        Termination::Code(17),
        "expected fixture exit 17: {stderr}"
    );
    assert!(
        fs::read_to_string(d.path().join("out"))
            .unwrap()
            .contains("stage stdout")
    );
    assert!(stderr.contains("stage stderr"), "missing stderr: {stderr}");
    let another = fixture("io");
    let e = invoke(
        another.path(),
        &env::current_exe().unwrap(),
        "stage_process",
        Duration::from_secs(10),
        8192,
        128 << 20,
    )
    .unwrap();
    assert_eq!(e.termination, Termination::Code(17));
    assert_ne!(
        fs::read(d.path().join("endpoint")).unwrap(),
        fs::read(another.path().join("endpoint")).unwrap()
    );
}

#[test]
fn stage_receives_caller_arguments_unchanged() -> io::Result<()> {
    let d = fixture("argv");
    let dir = d.path();
    let args = [
        "--ignored",
        "--exact",
        "--nocapture",
        "stage_process",
        "--",
        "",
        "space and\ttab",
        "with\"quote",
        "\"",
        "ends with \"",
        r"\\",
        r#"before\\\"quote"#,
        r"before\\ space",
        r"C:\with space\",
        "Grüße 世界 🙂",
        "line\nfeed",
        "carriage\rreturn",
        "&|^%!<>()",
        "@file",
        "-3",
    ];
    let exit = launch(Invocation {
        exe: &env::current_exe()?,
        python_launcher: false,
        argv: &args.map(str::to_owned),
        cwd: dir,
        scratch: dir,
        package_replay: false,
        stdin: None,
        stdout: &dir.join("out"),
        stderr: &dir.join("err"),
        timeout: Duration::from_secs(10),
        max_output: 8192,
        memory_bytes: 128 << 20,
    })?;
    assert_eq!(
        exit.termination,
        Termination::Code(0),
        "{}",
        fs::read_to_string(dir.join("err"))?
    );
    let received: Vec<Vec<u16>> = serde_json::from_slice(&fs::read(dir.join("argv"))?)?;
    let expected = args.map(|arg| arg.encode_utf16().collect::<Vec<_>>());
    assert_eq!(received, expected);
    Ok(())
}

fn wait_for_grandchild(dir: &Path) -> bool {
    let marker = dir.join("grandchild.lock");
    let start = Instant::now();
    while !marker.exists() && start.elapsed() < Duration::from_secs(30) {
        thread::sleep(Duration::from_millis(10));
    }
    marker.exists()
}
fn assert_tree_gone(dir: &Path) {
    for name in ["stage.lock", "descendant.lock", "grandchild.lock"] {
        let end = Instant::now() + Duration::from_secs(5);
        loop {
            match File::open(dir.join(name)) {
                Ok(_) => break,
                Err(e) if e.raw_os_error() == Some(32) && Instant::now() < end => {
                    thread::sleep(Duration::from_millis(10))
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    panic!("{name} never created: helper did not start")
                }
                Err(e) if e.raw_os_error() == Some(32) => {
                    panic!("{name} still held 5 s after the runner ended")
                }
                Err(e) => panic!("cannot inspect {name}: {e}"),
            }
        }
    }
}
#[test]
fn deadline_ends_whole_tree() {
    let d = fixture("tree");
    let start = Instant::now();
    let e = invoke(
        d.path(),
        &env::current_exe().unwrap(),
        "stage_process",
        Duration::from_secs(30),
        8192,
        128 << 20,
    )
    .unwrap();
    assert_tree_gone(d.path());
    assert_eq!(
        e.termination,
        Termination::Incomplete,
        "expected deadline, observed {e:?}"
    );
    assert!(
        start.elapsed() < Duration::from_secs(45),
        "runner waited beyond deadline for a 600-second grandchild"
    );
}
#[test]
fn root_exit_settles_short_lived_members_but_ends_persistent_ones() {
    for (mode, expected) in [
        ("settle", Termination::Code(0)),
        ("lingering", Termination::Incomplete),
    ] {
        let d = fixture(mode);
        let e = invoke(
            d.path(),
            &env::current_exe().unwrap(),
            "stage_process",
            Duration::from_secs(45),
            8192,
            128 << 20,
        )
        .unwrap();
        assert_tree_gone(d.path());
        assert_eq!(e.termination, expected, "{mode}: {e:?}");
        if mode == "lingering" {
            assert!(
                e.containment.contains("members remained after root exit"),
                "{e:?}"
            );
        }
    }
}
#[test]
#[ignore = "runner subprocess terminated by losing_runner_closes_job"]
fn runner_process() {
    let d = env::current_dir().unwrap();
    let exit = invoke(
        &d,
        &env::current_exe().unwrap(),
        "stage_process",
        Duration::from_secs(120),
        8192,
        128 << 20,
    )
    .unwrap();
    let mode = fs::read_to_string(d.join("mode")).unwrap();
    if mode == "path-helper" {
        let stdout = fs::read_to_string(d.join("out")).unwrap();
        let stderr = fs::read_to_string(d.join("err")).unwrap();
        let detail = format!("stage: {exit:?}\nstdout:\n{stdout}\nstderr:\n{stderr}");
        assert_eq!(exit.termination, Termination::Incomplete, "{detail}");
        assert!(
            d.join("grandchild.lock").exists()
                && exit
                    .containment
                    .split("; ")
                    .any(|field| { field == "members remained after root exit" }),
            "{detail}"
        );
        assert!(
            !exit
                .containment
                .to_ascii_lowercase()
                .contains("mspdbsrv.exe"),
            "{detail}"
        );
        assert!(
            exit.containment
                .contains("outside resolved installation and machine program directories"),
            "{detail}"
        );
        assert!(
            !exit.containment.contains(&d.display().to_string()),
            "{detail}"
        );
    }
}
#[test]
fn path_with_placeholder_linker_cannot_qualify_a_helper() -> io::Result<()> {
    let d = fixture("path-helper");
    let bin = d.path().join(PLACEHOLDER_BIN);
    fs::create_dir_all(&bin)?;
    for name in ["cl.exe", "link.exe"] {
        fs::write(bin.join(name), [])?;
    }
    let image = bin.join("mspdbsrv.exe");
    fs::copy(env::current_exe()?, &image)?;
    let system = Path::new(
        &env::var_os("SYSTEMROOT").ok_or_else(|| io::Error::other("missing SYSTEMROOT"))?,
    )
    .join("System32");
    let path = env::join_paths([&bin, &system]).map_err(io::Error::other)?;
    let run = helper("runner_process")
        .env("PATH", &path)
        .env("VCINSTALLDIR", d.path().join("VC"))
        .env("ProgramFiles(x86)", d.path())
        .env("ProgramFiles", d.path())
        .env("ProgramData", d.path())
        .env("VSCMD_ARG_TGT_ARCH", "x64")
        .current_dir(d.path())
        .output()
        .unwrap_or_else(|e| panic!("could not start runner with PATH={path:?}: {e}"));
    assert!(
        run.status.success(),
        "runner {} with PATH={path:?}\nstdout:\n{}\nstderr:\n{}",
        run.status,
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert!(
        run.stderr.is_empty(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
    Ok(())
}
#[test]
fn losing_runner_closes_job() {
    let d = fixture("tree");
    let mut runner = helper("runner_process")
        .current_dir(d.path())
        .spawn()
        .unwrap();
    let started = wait_for_grandchild(d.path());
    let killed = runner.kill();
    runner.wait().unwrap();
    assert!(started, "grandchild did not start within 30 s");
    killed.unwrap();
    assert_tree_gone(d.path());
}
#[test]
fn capture_stops_at_combined_bound() {
    let d = fixture("output");
    let e = invoke(
        d.path(),
        &env::current_exe().unwrap(),
        "stage_process",
        Duration::from_secs(10),
        512,
        128 << 20,
    )
    .unwrap();
    assert_eq!(
        e.termination,
        Termination::Incomplete,
        "expected output-limit termination: {e:?}"
    );
    let size: u64 = ["out", "err"]
        .iter()
        .map(|n| d.path().join(n).metadata().unwrap().len())
        .sum();
    assert_eq!(size, 512, "capture must retain only the combined budget");
}
#[test]
fn job_memory_ceiling_denies_allocation() {
    for (mib, expected) in [(64, Termination::Incomplete), (512, Termination::Code(0))] {
        let d = fixture("memory");
        let e = invoke(
            d.path(),
            &env::current_exe().unwrap(),
            "stage_process",
            Duration::from_secs(30),
            8192,
            mib << 20,
        )
        .unwrap();
        assert!(
            d.path().join("allocating").exists(),
            "fixture did not reach allocation: {e:?}"
        );
        assert_eq!(e.termination, expected, "{mib} MiB: {e:?}");
        if mib == 64 {
            assert!(e.containment.contains("job memory limit reached"), "{e:?}");
            let stderr = fs::read_to_string(d.path().join("err")).unwrap();
            assert!(
                stderr.contains("memory allocation of 201326592 bytes failed"),
                "{stderr}"
            );
        }
    }
}
#[test]
fn missing_executable_did_not_start() {
    let d = fixture("io");
    let e = invoke(
        d.path(),
        &d.path().join("missing.exe"),
        "stage_process",
        Duration::from_secs(1),
        8192,
        128 << 20,
    )
    .unwrap_err();
    assert_eq!(
        e.kind(),
        io::ErrorKind::NotFound,
        "expected no process: {e}"
    );
}

#[test]
fn catalog_syntax_check_records_enforced_job() {
    let d = tempfile::tempdir().unwrap();
    fs::write(d.path().join("subject.json"), b"{\"valid\":true}").unwrap();
    let out = d.path().join("evidence");
    let opts = critx_runners::RunOptions::new(d.path(), &out);
    let report = critx_runners::run("json-syntax", &opts).unwrap();
    assert_eq!(
        report.exit, 0,
        "expected the native catalog scanner to finish: {report:?}"
    );
    let run: serde_json::Value =
        serde_json::from_slice(&fs::read(out.join("a1-json-syntax.json")).unwrap()).unwrap();
    let matrix = &report.detail["matrix"];
    let memory = matrix["memory_bytes"].as_u64().unwrap();
    let containment = run["tool_receipt"]["configuration"]["containment"]
        .as_str()
        .unwrap();
    assert!(
        containment.starts_with(&format!("job object memory.max={memory} and deadline")),
        "{run}"
    );
    if memory < 8 << 30 {
        assert_eq!(matrix["default_memory_bytes"], 8_u64 << 30);
        assert!(
            containment.contains("default 8589934592 lowered by host admission"),
            "{run}"
        );
    }
}
