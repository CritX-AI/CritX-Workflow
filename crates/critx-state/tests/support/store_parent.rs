//! Prefer the attempt's scratch when it is inside the admitted Windows profile.
pub fn fixture() -> std::io::Result<tempfile::TempDir> {
    let parent = std::env::temp_dir();
    #[cfg(windows)]
    let parent = {
        let profile = std::env::home_dir()
            .ok_or_else(|| std::io::Error::other("missing profile"))?
            .canonicalize()?;
        match parent.canonicalize() {
            Ok(path) if path.starts_with(&profile) => path,
            _ => profile,
        }
    };
    tempfile::Builder::new()
        .prefix("critx-state-")
        .tempdir_in(parent)
}
