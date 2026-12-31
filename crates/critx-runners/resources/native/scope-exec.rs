//! Report the scope of this PID, then replace it with the installed stage.
#![forbid(unsafe_code)]
#[cfg(target_os = "linux")]
mod cgroup;
#[cfg(target_os = "linux")]
use std::{
    env, io,
    os::{
        linux::net::SocketAddrExt,
        unix::{
            ffi::OsStrExt,
            net::{SocketAddr, UnixStream},
            process::CommandExt,
        },
    },
    path::PathBuf,
    process::Command,
};
use std::{io::Write, process::ExitCode};

#[cfg(target_os = "linux")]
fn scoped_exec() -> io::Result<()> {
    let mut args = env::args_os().skip(1);
    let marker = args
        .next()
        .ok_or_else(|| io::Error::other("missing marker"))?;
    let mut status = UnixStream::connect_addr(&SocketAddr::from_abstract_name(marker.as_bytes())?)?;
    let ceiling = args.next().and_then(|n| n.to_str()?.parse().ok());
    let exe = args.next().map(PathBuf::from).filter(|p| p.is_absolute());
    let limit = ceiling.and_then(|n| cgroup::ceiling(&cgroup::current()?, n));
    if let (Some(memory), Some(exe)) = (limit, exe) {
        writeln!(status, "systemd scope memory.max={memory}")?;
        // UnixStream closes on successful exec. Only a failed exec can append a block.
        let _error = Command::new(exe)
            .args(args)
            .env_remove("XDG_RUNTIME_DIR")
            .env_remove("DBUS_SESSION_BUS_ADDRESS")
            .exec();
    }
    status.write_all(b"blocked: containment or executable unavailable\n")
}

fn main() -> ExitCode {
    #[cfg(target_os = "linux")]
    if let Err(error) = scoped_exec() {
        let _ = writeln!(
            io::stderr().lock(),
            "scope observation failed: {error}; check the runner's systemd scope"
        );
    }
    #[cfg(not(target_os = "linux"))]
    let _ = writeln!(std::io::stderr().lock(), "scope observation requires Linux");
    ExitCode::from(125)
}
