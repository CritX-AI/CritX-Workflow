use std::{env, io, path::PathBuf};

/// Resolve an installed Python before the Windows launcher; skip empty Store aliases.
pub fn interpreter() -> io::Result<(PathBuf, Option<&'static str>)> {
    let names: &[&str] = if cfg!(windows) {
        &["python.exe", "python3.exe", "py.exe"]
    } else {
        &["python3"]
    };
    let mut launcher = None;
    for dir in
        env::split_paths(&env::var_os("PATH").unwrap_or_default()).filter(|p| p.is_absolute())
    {
        for &name in names {
            let path = dir.join(name);
            if path.metadata().is_ok_and(|m| m.is_file() && m.len() != 0) {
                if name != "py.exe" {
                    return Ok((path, None));
                }
                launcher.get_or_insert(path);
            }
        }
    }
    launcher
        .map(|path| (path, Some("-3")))
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "Python 3 not found on PATH"))
}
