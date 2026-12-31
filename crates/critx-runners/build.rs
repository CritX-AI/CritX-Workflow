//! Embed the installed catalog. The working directory never supplies commands.
use std::{
    env, fs, io,
    path::{Path, PathBuf},
    process::Command,
};

// Embed target executables, not host programs or paths into Cargo's build directory.
// A library caller (including a test harness) need not implement a private subcommand.
fn compile(source: &str, target: &str, out: &Path) -> io::Result<()> {
    let mut compiler = Command::new(env::var_os("RUSTC").ok_or_else(|| io::Error::other("RUSTC"))?);
    compiler
        .args([
            "--edition=2024",
            "--forbid=unsafe_code",
            "--target",
            target,
            "-Copt-level=2",
            "-Cstrip=symbols",
            "--out-dir",
        ])
        .arg(out);
    if let Some(linker) = env::var_os("RUSTC_LINKER") {
        compiler
            .arg("-C")
            .arg(format!("linker={}", Path::new(&linker).display()));
    }
    if !compiler.arg(source).status()?.success() {
        return Err(io::Error::other(format!("failed to compile {source}")));
    }
    Ok(())
}

// Reserve 8 MiB for Windows entry frames, including libtest's synchronous fallback.
fn windows_stack() {
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let reserve = match env::var("CARGO_CFG_TARGET_ENV").as_deref() {
        Ok("msvc") => "/STACK:8388608",
        Ok("gnu") => "-Wl,--stack,8388608",
        _ => return,
    };
    println!("cargo:rustc-link-arg-bins={reserve}");
    println!("cargo:rustc-link-arg-tests={reserve}");
}

fn main() -> io::Result<()> {
    windows_stack();
    let root = PathBuf::from(env::var("CARGO_MANIFEST_DIR").map_err(io::Error::other)?);
    let mut files = Vec::new();
    for group in ["suites", "tools", "cases", "presets"] {
        let dir = root.join("catalog").join(group);
        println!("cargo:rerun-if-changed={}", dir.display());
        for entry in fs::read_dir(dir)? {
            let name = entry?.file_name().into_string().map_err(|_name| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "expected UTF-8 catalog filename",
                )
            })?;
            let key = format!("{group}/{name}");
            files.push(format!(
                "({key:?}, include_bytes!(concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/catalog/\", {key:?}))),"
            ));
        }
    }
    files.sort();
    let target = env::var("TARGET").map_err(io::Error::other)?;
    let out = PathBuf::from(env::var_os("OUT_DIR").ok_or_else(|| io::Error::other("OUT_DIR"))?);
    for file in include_str!("package-assets.txt").lines() {
        let packaged = Path::new("packaged-assets").join(file);
        let source = if packaged.try_exists()? {
            packaged
        } else {
            Path::new("../..").join(file)
        };
        println!("cargo:rerun-if-changed={}", source.display());
        let target = out.join(file);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::copy(source, target)?;
    }
    println!("cargo:rustc-env=RUNNER_HOST={target}");
    compile("catalog/tools/json-scan.rs", &target, &out)?;
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux") {
        println!("cargo:rerun-if-changed=resources/native");
        compile("resources/native/scope-exec.rs", &target, &out)?;
    }
    fs::write(out.join("catalog.rs"), format!("&[{}]", files.join("\n")))
}
