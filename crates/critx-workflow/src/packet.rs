//! Produce disclosure copies and graph views of bound packet originals.
pub mod adapt;
pub mod disclose;
pub mod project;
pub mod requirements;

use crate::{RepositoryRoot, lifecycle::Result};
use critx_wire::{ArtifactSet, Bytes, Key, Limits, RecordRef, SealedArtifact};
use serde_json::Value;
use std::{collections::BTreeMap, path::Path};
fn capture(root: &RepositoryRoot, k: &Key) -> Result<Vec<u8>> {
    Ok(crate::workspace::read_regular(
        root,
        Path::new(k.as_str()),
        usize::try_from(Limits::default().artifacts.max_file_bytes)?,
    )?
    .1)
}
/// Only the selected packet's declared members are read. No reference supplies an output path or reader.
pub fn with_packet<T: Send>(
    root: &RepositoryRoot,
    entry: &str,
    op: impl FnOnce(&RecordRef, &ArtifactSet<'_>) -> Result<T> + Send,
) -> Result<T> {
    with_manifest(root, entry, |r, s, _| op(r, s))
}
fn with_manifest<T: Send>(
    root: &RepositoryRoot,
    entry: &str,
    op: impl FnOnce(&RecordRef, &ArtifactSet<'_>, &Value) -> Result<T> + Send,
) -> Result<T> {
    let k = Key::parse(entry)?;
    k.check_destination()?;
    let body = capture(root, &k)?;
    let file = entry.rsplit('/').next().ok_or("missing packet key")?;
    let reference = critx_cert::reference(
        &Bytes::of(Key::parse(file)?, &body),
        critx_wire::packet::PACKET_FORMAT,
    );
    // Before the packet reader runs, discovery only needs these manifest fields.
    let manifest = critx_wire::parse_record_json(&body, Limits::default().json, |_, name| {
        matches!(name, "format" | "occurrences" | "id" | "path" | "withheld")
    })
    .map_err(|e| -> Box<dyn std::error::Error + Send + Sync> {
        match e {
            critx_wire::WireError::DuplicateJsonKey { .. } => {
                "packet contains a duplicate key".into()
            }
            other => other.into(),
        }
    })?;
    if manifest["format"] != critx_wire::packet::PACKET_FORMAT {
        return Err("expected packet".into());
    }
    let mut bodies = BTreeMap::new();
    let rows = manifest["occurrences"]
        .as_array()
        .ok_or("expected occurrence list")?;
    if rows.len() > critx_wire::packet::MAX_OCCURRENCES {
        return Err("packet occurrence limit".into());
    }
    let parent = Path::new(entry)
        .parent()
        .ok_or("missing packet directory")?;
    let mut total = body.len() as u64;
    for row in rows {
        let path = row["path"].as_str().ok_or("missing occurrence path")?;
        let key = Key::parse(path)?;
        key.check_destination()?;
        if row.get("withheld").is_some() {
            continue;
        }
        let location = parent.join(path);
        if !root.resolve(&location)?.exists() {
            continue;
        }
        let max = Limits::default()
            .artifacts
            .max_total_bytes
            .saturating_sub(total)
            .min(Limits::default().artifacts.max_file_bytes);
        let (_, bytes) = crate::workspace::read_regular(root, &location, usize::try_from(max)?)?;
        total += bytes.len() as u64;
        if bodies.insert(key, bytes).is_some() {
            return Err("duplicate occurrence key".into());
        }
    }
    let mut held = vec![SealedArtifact {
        key: file,
        bytes: &body,
    }];
    held.extend(bodies.iter().map(|(k, b)| SealedArtifact {
        key: k.as_str(),
        bytes: b,
    }));
    let set = ArtifactSet::new(&held, Limits::default().artifacts)?;
    // Windows' main thread need not have room for bounded recursive packet readers.
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .name("packet-examine".into())
            .stack_size(8 << 20)
            .spawn_scoped(scope, move || op(&reference, &set, &manifest))?
            .join()
            .map_err(|_| "packet examination worker failed")?
    })
}
/// Produce graph data, never an examination record.
pub fn graph(root: &RepositoryRoot, entry: &str, view: Option<&str>) -> Result<Value> {
    let view = view
        .map(|k| -> Result<_> {
            let b = capture(root, &Key::parse(k)?)?;
            Ok(project::read_view(&critx_wire::parse_bounded_json(
                &b,
                Limits::default().json,
            )?)?)
        })
        .transpose()?;
    with_manifest(root, entry, |r, s, manifest| {
        let paths: BTreeMap<_, _> = manifest["occurrences"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|o| Some((o["id"].as_str()?, o["path"].as_str()?)))
            .collect();
        let book = |id: &str, _: &[u8]| {
            let path = *paths.get(id)?;
            let mut result = crate::assurance_case::project_from(s, Path::new(path)).ok()?;
            result.get_mut("book").map(Value::take)
        };
        Ok(project::project(
            r,
            s,
            &project::ProjectParameters {
                view: view.as_ref(),
                books: Some(&book),
                ..Default::default()
            },
        )?)
    })
}

/// The openings are written beside the public packet, never into its tree.
pub fn disclose_to(root: &RepositoryRoot, entry: &str, output: &Path) -> Result<Value> {
    let directory = root.resolve(output)?;
    let packet = with_packet(root, entry, |r, s| {
        let mut ok = true;
        let packet = disclose::disclose(
            r,
            s,
            &disclose::DiscloseParameters {
                output_exists: directory.try_exists()?,
                ..Default::default()
            },
            &mut || {
                let mut salt = [0; 32];
                ok &= getrandom::fill(&mut salt).is_ok();
                salt
            },
        )?;
        if !ok {
            return Err("random source unavailable".into());
        }
        Ok(packet)
    })?;
    write_public(&directory, &packet)?;
    Ok(
        serde_json::json!({"public_files":packet.files.len(),"packet":output.join("packet"),"private_openings":output.join("openings.json")}),
    )
}
fn write_public(directory: &Path, packet: &disclose::PublicPacket) -> std::io::Result<()> {
    use std::io::Write;
    if let Some(parent) = directory.parent() {
        std::fs::create_dir_all(parent)?;
    }
    // Fails when something took the place since it was looked at.
    std::fs::create_dir(directory)?;
    let tree = directory.join("packet");
    std::fs::create_dir(&tree)?;
    for file in &packet.files {
        crate::validate_relative_path(Path::new(&file.key))
            .map_err(|_| std::io::Error::other("a key of the public packet is not a path"))?;
        let target = tree.join(&file.key);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::File::create_new(&target)?.write_all(&file.bytes)?;
    }
    // The openings record holds every salt: it is the owner's alone.
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    options
        .open(directory.join("openings.json"))?
        .write_all(&packet.openings)
}

/// Dispatch the four retained adapters; paths in a request resolve beside that request.
pub fn adapt_file(root: &RepositoryRoot, input: &str) -> Result<Value> {
    use serde::Deserialize;
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Naming {
        prefix: String,
        member: Option<String>,
    }
    #[derive(Deserialize)]
    #[serde(tag = "adapter", rename_all = "kebab-case", deny_unknown_fields)]
    enum Request {
        JsonElements {
            file: String,
            pattern: String,
            id: Naming,
        },
        RegenRequirements {
            view: String,
            occurrence: String,
            #[serde(default)]
            kinds: BTreeMap<String, String>,
        },
        RequirementsView {
            packet: String,
            profile: Option<String>,
        },
        RegenConversion(adapt::Conversion),
    }
    let entry = Key::parse(input)?;
    entry.check_destination()?;
    let mut value =
        critx_wire::parse_bounded_json(&capture(root, &entry)?, Limits::default().json)?;
    if value.as_object_mut().and_then(|m| m.remove("format"))
        != Some(Value::from("critx-wire.adapt-input/1"))
    {
        return Err("expected adapter request".into());
    }
    let request: Request = serde_json::from_value(value)?;
    let directory = Path::new(input).parent().ok_or("missing request parent")?;
    let paths: Vec<&str> = match &request {
        Request::JsonElements { file, .. } => vec![file],
        Request::RegenRequirements { view, .. } => vec![view],
        Request::RequirementsView { packet, profile } => std::iter::once(packet.as_str())
            .chain(profile.as_deref())
            .collect(),
        Request::RegenConversion(c) => [
            Some(&c.original),
            Some(&c.derivative),
            Some(&c.inventory),
            c.roundtrip.as_ref(),
            c.dispositions.as_ref(),
            c.metrics.as_ref(),
        ]
        .into_iter()
        .flatten()
        .map(|p| p.path.as_str())
        .collect(),
    };
    let mut bodies = BTreeMap::new();
    for path in paths {
        Key::parse(path)?.check_destination()?;
        bodies.insert(
            path.to_owned(),
            crate::workspace::read_regular(
                root,
                &directory.join(path),
                usize::try_from(Limits::default().artifacts.max_file_bytes)?,
            )?
            .1,
        );
    }
    let held: Vec<_> = bodies
        .iter()
        .map(|(k, b)| SealedArtifact { key: k, bytes: b })
        .collect();
    let set = ArtifactSet::new(&held, Default::default())?;
    Ok(match request {
        Request::JsonElements { file, pattern, id } => {
            adapt::json_elements(&file, &pattern, &id.prefix, id.member.as_deref(), &set)?
        }
        Request::RegenRequirements {
            view,
            occurrence,
            kinds,
        } => {
            let kinds = kinds
                .into_iter()
                .map(|(n, s)| {
                    Ok((
                        n,
                        critx_wire::packet::Kind::parse(&s).ok_or("unknown element kind")?,
                    ))
                })
                .collect::<Result<Vec<_>>>()?;
            requirements::regen_requirements(
                &Bytes::of(Key::parse(&view)?, &bodies[&view]),
                &occurrence,
                &kinds,
                &set,
            )?
        }
        Request::RequirementsView { packet, profile } => requirements::requirements_view(
            &critx_cert::reference(
                &Bytes::of(Key::parse(&packet)?, &bodies[&packet]),
                critx_wire::packet::PACKET_FORMAT,
            ),
            &set,
            profile
                .as_ref()
                .map(|p| critx_wire::packet::read_profile(&bodies[p], &Default::default()))
                .transpose()?
                .as_ref(),
        )?,
        Request::RegenConversion(c) => adapt::regen_conversion(&c, &set)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn packet_commands_do_not_examine_on_the_main_thread() -> Result<()> {
        let d = tempfile::tempdir()?;
        let body = serde_json::json!({"format":critx_wire::packet::PACKET_FORMAT,"occurrences":[]});
        std::fs::write(d.path().join("p.json"), body.to_string())?;
        let caller = std::thread::current().id();
        with_packet(
            &RepositoryRoot::open_absolute(d.path())?,
            "p.json",
            |_, _| {
                assert_ne!(std::thread::current().id(), caller);
                Ok(())
            },
        )
    }
}
