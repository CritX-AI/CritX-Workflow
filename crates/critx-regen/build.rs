use std::{
    env, fs, io,
    path::{Path, PathBuf},
};

fn main() -> io::Result<()> {
    windows_stack();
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
    Ok(())
}

// Reserve 8 MiB for Windows entry frames, including libtest's synchronous fallback.
fn windows_stack() {
    println!("cargo:rerun-if-changed=build.rs");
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
