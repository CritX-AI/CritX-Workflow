use std::path::{Path, PathBuf};

/// User-selected state/configuration never resolves inside the reviewed checkout.
pub(crate) fn directory(workspace: &Path, config: bool) -> Result<PathBuf, String> {
    let (var, default) = if config {
        ("XDG_CONFIG_HOME", ".config")
    } else {
        ("XDG_STATE_HOME", ".local/state")
    };
    let dir = std::env::var_os(var)
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .or_else(|| std::env::var_os("USERPROFILE"))
                .map(|p| PathBuf::from(p).join(default))
        })
        .ok_or("user directory unavailable")?
        .join("critx-workflow");
    if !dir.is_absolute() {
        return Err("user directory must be absolute".into());
    }
    let ancestor = dir
        .ancestors()
        .find(|p| p.exists())
        .ok_or("missing user directory ancestor")?;
    let resolved = ancestor
        .canonicalize()
        .map_err(|e| e.to_string())?
        .join(dir.strip_prefix(ancestor).map_err(|e| e.to_string())?);
    if resolved.starts_with(workspace)
        || resolved
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Err("user configuration must be outside workspace".into());
    }
    Ok(resolved)
}
