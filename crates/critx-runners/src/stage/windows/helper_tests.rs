use super::*;
use std::{env, fs, os::windows::process::CommandExt, process::Command};

const FIXTURE: &str = "stage::windows::helper_tests::member_process";
const HELPER_TOOLS: &str = "VC/Tools/MSVC/14.38/bin/HostX86/x64";

// Keep the image in the job without running getmac or allocating a shared console.
fn suspended(exe: &Path) {
    Command::new(exe)
        .creation_flags(DETACHED_PROCESS | CREATE_SUSPENDED)
        .spawn()
        .unwrap_or_else(|e| panic!("could not start {exe:?}: {e}"));
}

#[test]
#[ignore = "re-entered as the stage root or its linker helper"]
fn member_process() -> io::Result<()> {
    let dir = env::current_dir()?;
    let mode = fs::read_to_string("mode")?;
    if env::current_exe()?.file_name() == Some(OsStr::new("vctip.exe")) {
        if mode == "system-child" || mode == "program-tools" {
            suspended(&system_directory(false)?.join("getmac.exe"));
        }
        fs::write("ready", [])?;
        thread::sleep(Duration::from_secs(600));
    } else {
        if mode == "system-alone" {
            suspended(&system_directory(false)?.join("getmac.exe"));
        } else {
            if mode == "unrelated-copy" {
                suspended(&dir.join("getmac.exe"));
            }
            let mut helper = Command::new(dir.join(HELPER_TOOLS).join("vctip.exe"))
                .args(["--ignored", "--exact", FIXTURE, "--nocapture"])
                .creation_flags(DETACHED_PROCESS)
                .spawn()?;
            let start = Instant::now();
            while !dir.join("ready").exists() {
                assert_eq!(helper.try_wait()?, None, "vctip exited before ready");
                assert!(
                    start.elapsed() < Duration::from_secs(30),
                    "vctip never ready"
                );
                thread::sleep(Duration::from_millis(10));
            }
        }
        std::process::exit(17);
    }
    Ok(())
}

#[test]
fn system_companions_after_root_exit() -> io::Result<()> {
    let exe = env::current_exe()?;
    for (mode, expected) in [
        ("system-child", Termination::Code(17)),
        ("program-tools", Termination::Code(17)),
        ("unrelated-copy", Termination::Incomplete),
        ("system-alone", Termination::Incomplete),
    ] {
        let tmp = tempfile::tempdir()?;
        let dir = tmp.path();
        let tools = dir.join(HELPER_TOOLS);
        let linker = dir.join("VC/Tools/MSVC/14.42/bin/HostX64/x64");
        fs::create_dir_all(&linker)?;
        fs::create_dir_all(&tools)?;
        fs::write(dir.join("mode"), mode)?;
        fs::copy(&exe, tools.join("vctip.exe"))?;
        let setup = if mode == "program-tools" {
            fs::write(tools.join("link.exe"), [])?;
            HelperSetup::fixture(Err(io::Error::other("no setup linker")), Some(dir))
        } else {
            HelperSetup::fixture(linker.canonicalize(), None)
        };
        if mode == "unrelated-copy" {
            fs::copy(&exe, dir.join("getmac.exe"))?;
        }
        let exit = launch_with_capture(
            Invocation {
                exe: &exe,
                python_launcher: false,
                argv: &[
                    "--ignored".into(),
                    "--exact".into(),
                    FIXTURE.into(),
                    "--nocapture".into(),
                ],
                cwd: dir,
                scratch: dir,
                package_replay: false,
                stdin: None,
                stdout: &dir.join("out"),
                stderr: &dir.join("err"),
                timeout: Duration::from_secs(45),
                max_output: 8192,
                memory_bytes: 128 << 20,
            },
            io::pipe()?,
            io::pipe()?,
            &setup,
        )?;
        let stderr = fs::read_to_string(dir.join("err"))?;
        let detail = format!("{mode}: {exit:?}\nstderr:\n{stderr}");
        assert_eq!(exit.termination, expected, "{detail}");
        let reason = if expected == Termination::Incomplete {
            "; members remained after root exit"
        } else {
            "; ended linker helpers: "
        };
        // The field names the category and a count; the helpers' names are not recorded.
        let field = exit.containment.to_ascii_lowercase();
        assert!(
            exit.containment.contains(reason)
                && !field.contains("getmac.exe")
                && !field.contains("vctip.exe"),
            "{detail}"
        );
    }
    Ok(())
}

#[test]
fn system_directory_queries_return_directories() -> io::Result<()> {
    assert!(system_directory(false)?.canonicalize()?.is_dir());
    match system_directory(true) {
        Ok(path) => assert!(path.canonicalize()?.is_dir()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    Ok(())
}
