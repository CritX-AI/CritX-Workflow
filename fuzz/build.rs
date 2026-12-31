use std::{path::Path, process::Command};

fn main() {
    // Use Clang's installed libFuzzer rather than building a second copy.
    let output = Command::new("clang++")
        .arg("-print-file-name=libclang_rt.fuzzer-x86_64.a")
        .output()
        .expect("clang++ is required for the Linux x86_64 fuzz campaign");
    let archive = std::str::from_utf8(&output.stdout).unwrap().trim();
    assert!(
        output.status.success() && Path::new(archive).is_file(),
        "missing Clang libFuzzer runtime"
    );
    println!("cargo::rustc-link-arg-bins={archive}");
    println!("cargo::rustc-link-arg-bins=-lstdc++");
}
