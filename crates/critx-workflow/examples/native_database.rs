// SPDX-License-Identifier: SUL-1.0
//! Explicit disposable native qualification consumer. Build with native-database;
//! source definitions are not qualification observations. The operator chooses
//! new private directories, local Git, and disposable PostgreSQL credentials.
#[cfg(all(
    feature = "native-database",
    target_os = "linux",
    target_arch = "x86_64"
))]
fn main() {
    std::process::exit(critx_workflow::native::database::command::fixtures::run(
        std::env::args_os().collect(),
    ) as i32);
}
#[cfg(not(all(
    feature = "native-database",
    target_os = "linux",
    target_arch = "x86_64"
)))]
fn main() {
    eprintln!("native_database requires native-database on Linux x86_64");
    std::process::exit(2);
}
