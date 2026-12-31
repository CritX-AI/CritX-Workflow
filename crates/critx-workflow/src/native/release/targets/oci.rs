//! OCI image activities. `image.push` is not implemented yet: it is not registered, so a round
//! that names it is refused at start with `missing_attachment`, and [`PENDING`] says what it
//! still needs.

use super::git_adapter::Environment;
use critx_wire::Digest;
use serde::Deserialize;

#[derive(Deserialize)]
struct Tags {
    #[serde(rename = "Repository")]
    repository: String,
    #[serde(rename = "Tags")]
    tags: Vec<String>,
}

/// Blob identities in the row's sealed OCI tar, not a mutable registry listing.
#[cfg(feature = "archive")]
pub(crate) fn sealed_blobs(layout: &[u8], manifest: &Digest) -> Result<Vec<Digest>, String> {
    let mut blobs = std::collections::BTreeSet::new();
    for member in tar::Archive::new(layout)
        .entries()
        .map_err(|e| e.to_string())?
    {
        let mut member = member.map_err(|e| e.to_string())?;
        if !member.header().entry_type().is_file() {
            continue;
        }
        let path = member.path().map_err(|e| e.to_string())?;
        let path = path.strip_prefix(".").unwrap_or(&path);
        let Ok(name) = path.strip_prefix("blobs/sha256") else {
            continue;
        };
        let digest = Digest::parse(&format!(
            "sha256:{}",
            name.to_str().ok_or("invalid OCI blob name")?
        ))
        .map_err(|e| e.to_string())?;
        if Digest::from_reader(&mut member).map_err(|e| e.to_string())? != digest
            || !blobs.insert(digest)
        {
            return Err("duplicate or mismatched blob in the sealed OCI layout".into());
        }
    }
    if !blobs.contains(manifest) {
        return Err("the sealed layout lacks its inventory manifest".into());
    }
    Ok(blobs.into_iter().collect())
}

#[cfg(not(feature = "archive"))]
pub(crate) fn sealed_blobs(_: &[u8], _: &Digest) -> Result<Vec<Digest>, String> {
    Err("use the archive-enabled release reader for a sealed OCI layout".into())
}

/// Read a version tag from a bound repository using the operator's image transport. The
/// digest covers the raw manifest, not an inspection report or a serialized OCI layout.
/// A failed inspect does not establish absence; only a successful tag listing can do that.
/// # Errors
/// The transport, list or manifest could not be read, or the coordinate is not qualified.
pub fn manifest(env: &Environment, repository: &str, tag: &str) -> Result<Option<Digest>, String> {
    let (registry, path) = repository
        .split_once('/')
        .ok_or("bind REGISTRY/REPOSITORY")?;
    if !(registry.contains(['.', ':']) || registry == "localhost")
        || !registry.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'-' | b':')
        })
        || !path.split('/').all(|part| {
            matches!(part.as_bytes().first(), Some(b'a'..=b'z' | b'0'..=b'9'))
                && part.bytes().all(|b| {
                    b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'-' | b'_')
                })
        })
    {
        return Err("bind a fully qualified image repository".into());
    }
    super::cargo_adapter::segment(tag, "image tag")?;
    let tool = env.program("skopeo")?;
    let cwd = env.workdir()?;
    let (out, len, digest) = tool.run_hashing(
        "skopeo",
        cwd,
        &[
            "inspect".into(),
            "--raw".into(),
            format!("docker://{repository}:{tag}").into(),
        ],
    )?;
    if out.success() {
        return if len > 0 {
            Ok(Some(digest))
        } else {
            Err("empty image manifest".into())
        };
    }
    let listing = tool.run(
        "skopeo",
        cwd,
        &["list-tags".into(), format!("docker://{repository}").into()],
        &[],
        None,
    )?;
    if !listing.success() {
        return Err(format!(
            "could not read the manifest or tags at {repository}"
        ));
    }
    let list: Tags = serde_json::from_slice(&listing.stdout).map_err(|e| e.to_string())?;
    if list.repository != repository || list.tags.iter().any(|t| t == tag) {
        return Err(format!(
            "the tag listing does not establish absence of {repository}:{tag}"
        ));
    }
    Ok(None)
}

/// Kinds of this family that this module does not implement yet, with what each still needs.
pub const PENDING: &[(&str, &str)] = &[(
    "image.push",
    "the pinned copier binding, the sealed OCI layout and the anonymous pull after a visibility change",
)];
