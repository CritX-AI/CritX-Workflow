//! The Cargo configuration a stage reads, listed before and after it runs. A file outside the
//! bound sources is bound by a carried descriptor (its position, length and digest); the file's
//! own bytes stay where they are.
use crate::Result;
use serde_json::json;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

/// The input role under which a Cargo stage's listed configuration is bound.
pub(crate) const ROLE: &str = "cargo-configuration";
/// The catalog selector that declares the role on a tool definition.
pub(crate) const SELECTOR: &str = "listed";
/// Every listed descriptor lives below this key.
pub(crate) const PREFIX: &str = "cargo-configuration/";

/// One configuration file Cargo reads, as its carried descriptor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Listed {
    pub key: String,
    pub descriptor: Vec<u8>,
}

/// One listing: the files bound, and what makes the configuration unknown.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Listing {
    pub files: Vec<Listed>,
    pub problems: BTreeSet<String>,
}

/// Where a directory is, named without a user, host or absolute path.
fn position(dir: &Path, attempt: &Path) -> String {
    if let Ok(rel) = dir.strip_prefix(attempt) {
        let rel = rel
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/");
        return if rel.is_empty() {
            "attempt".into()
        } else {
            format!("attempt/{rel}")
        };
    }
    attempt
        .ancestors()
        .position(|a| a == dir)
        .map_or_else(|| "outside-attempt".into(), |n| format!("parent-{n}"))
}

/// List what Cargo reads for a stage: `.cargo/config` or `.cargo/config.toml` in the working
/// directory and each parent up to the root (where both exist Cargo takes `config`), then the
/// Cargo home's own file. `sources` maps the copied workspace's relative paths to their bound
/// bytes; an unchanged copy of a bound source is already an input and is not listed again.
pub(crate) fn list(
    cwd: &Path,
    attempt: &Path,
    work: &Path,
    cargo_home: &Path,
    sources: &BTreeMap<String, critx_wire::Bytes>,
) -> Result<Listing> {
    let mut listing = Listing::default();
    for dir in cwd.ancestors() {
        let at = position(dir, attempt);
        examine(
            &dir.join(".cargo"),
            ".cargo/",
            &at,
            work,
            sources,
            &mut listing,
        )?;
    }
    examine(cargo_home, "", "cargo-home", work, sources, &mut listing)?;
    Ok(listing)
}

fn examine(
    dir: &Path,
    shown: &str,
    at: &str,
    work: &Path,
    sources: &BTreeMap<String, critx_wire::Bytes>,
    listing: &mut Listing,
) -> Result<()> {
    let present = |name: &str| dir.join(name).try_exists().unwrap_or(true);
    let (name, also) = match (present("config"), present("config.toml")) {
        (true, true) => ("config", Some(format!("{shown}config.toml"))),
        (true, false) => ("config", None),
        (false, true) => ("config.toml", None),
        (false, false) => return Ok(()),
    };
    let file = dir.join(name);
    let Ok(bytes) = std::fs::read(&file) else {
        listing
            .problems
            .insert(format!("{at}: {shown}{name} could not be read"));
        return Ok(());
    };
    // Every file Cargo selects is read for an include, a bound source as well: what it
    // includes is not bound.
    match toml::from_slice::<toml::Table>(&bytes) {
        Err(_) => {
            listing
                .problems
                .insert(format!("{at}: {shown}{name} could not be parsed"));
        }
        Ok(table) if table.contains_key("include") => {
            listing
                .problems
                .insert(format!("{at}: {shown}{name} includes another file"));
        }
        Ok(_) => {}
    }
    if let Ok(rel) = file.strip_prefix(work) {
        let rel = rel
            .to_string_lossy()
            .replace(std::path::MAIN_SEPARATOR, "/");
        if sources.get(&rel).is_some_and(|b| {
            b.byte_len == bytes.len() as u64 && b.sha256 == critx_wire::sha256_hex(&bytes)
        }) {
            return Ok(());
        }
    }
    let digest = critx_wire::sha256_hex(&bytes);
    let mut descriptor = json!({"position":at,"file":format!("{shown}{name}"),
        "byte_len":bytes.len(),"sha256":digest,"bytes":"not carried"});
    if let (Some(also), Some(fields)) = (also, descriptor.as_object_mut()) {
        fields.insert("also_present_not_read".into(), also.into());
    }
    // Keyed by the full digest of the whole descriptor: the selected file name is part of it.
    let descriptor = critx_wire::canonical_json_bytes(&descriptor)?;
    let key = format!("{PREFIX}{at}-{}.json", critx_wire::sha256_hex(&descriptor));
    crate::files::key(&key)?;
    listing.files.push(Listed { key, descriptor });
    Ok(())
}

/// What the stage's receipt names as an omission: a file that could not be read, could not be
/// parsed or includes another file, and any difference between the two listings.
pub(crate) fn omissions(before: &Listing, after: &Listing) -> Vec<String> {
    // Complete descriptors are compared, not their keys alone.
    let listed = |l: &Listing| {
        l.files
            .iter()
            .map(|f| (f.key.clone(), f.descriptor.clone()))
            .collect::<BTreeSet<_>>()
    };
    let (was, is) = (listed(before), listed(after));
    let mut found = before
        .problems
        .union(&after.problems)
        .map(|p| format!("Cargo configuration {p}"))
        .collect::<Vec<_>>();
    found.extend(
        is.difference(&was)
            .map(|(k, _)| format!("Cargo configuration {k} appeared or changed during the stage")),
    );
    found.extend(
        was.difference(&is).map(|(k, _)| {
            format!("Cargo configuration {k} disappeared or changed during the stage")
        }),
    );
    found
}

/// The configuration file the runner writes and passes with `--config`, compared with the bytes
/// it wrote; a difference or an unreadable file is an omission. Its bytes are not recorded.
pub(crate) fn written_file(path: &Path, expected: &[u8], shown: &str) -> Option<String> {
    match std::fs::read(path) {
        Ok(bytes) if bytes == expected => None,
        Ok(_) => Some(format!(
            "Cargo configuration {shown} passed with --config differs from the bytes the runner wrote"
        )),
        Err(_) => Some(format!(
            "Cargo configuration {shown} passed with --config could not be read"
        )),
    }
}

/// What a stage whose configuration changed, could not be read or includes another file
/// should do next, in the caller's own terms.
pub(crate) fn remedy(scratch_option: Option<&str>) -> String {
    let mut text = String::from(
        "Keep every Cargo configuration this stage reads (see its omissions) readable, self-contained and unchanged while it runs, then rerun.",
    );
    if let Some(option) = scratch_option {
        text.push_str(" To build below a directory tree whose configuration you control, pass ");
        text.push_str(option);
        text.push_str(" DIR.");
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn write(path: &Path, body: &str) -> std::io::Result<()> {
        fs::create_dir_all(
            path.parent()
                .ok_or_else(|| std::io::Error::other("parent"))?,
        )?;
        fs::write(path, body)
    }

    #[test]
    fn listing_binds_what_cargo_reads_and_names_changes() -> Result<()> {
        let d = tempfile::tempdir()?;
        let attempt = d.path().join("home/build/local-x");
        let work = attempt.join("workspace");
        let cargo_home = attempt.join("tmp/cargo-home");
        fs::create_dir_all(&work)?;
        fs::create_dir_all(&cargo_home)?;
        write(
            &d.path().join("home/.cargo/config.toml"),
            "[net]\noffline = true\n",
        )?;
        // Where both exist Cargo takes `config`; the other is named.
        write(
            &d.path().join("home/build/.cargo/config"),
            "[build]\njobs = 2\n",
        )?;
        write(
            &d.path().join("home/build/.cargo/config.toml"),
            "[build]\njobs = 4\n",
        )?;
        // A copied source is already an input.
        write(&work.join(".cargo/config.toml"), "[alias]\nt = 'test'\n")?;
        let source = critx_wire::Bytes::of(
            critx_wire::Key::parse("source/.cargo/config.toml")?,
            b"[alias]\nt = 'test'\n",
        );
        let sources = BTreeMap::from([(".cargo/config.toml".to_owned(), source)]);
        let before = list(&work, &attempt, &work, &cargo_home, &sources)?;
        let positions = before
            .files
            .iter()
            .filter_map(|f| {
                serde_json::from_slice::<serde_json::Value>(&f.descriptor)
                    .ok()?
                    .get("position")?
                    .as_str()
                    .map(str::to_owned)
            })
            .take(2)
            .collect::<Vec<_>>();
        // Parents above the fixture belong to the host and may hold their own files.
        assert_eq!(positions, ["parent-1", "parent-2"], "{before:?}");
        let both = before.files.first().map_or_else(String::new, |f| {
            String::from_utf8_lossy(&f.descriptor).into_owned()
        });
        assert!(
            both.contains(r#""file":".cargo/config""#)
                && both.contains(r#""also_present_not_read":".cargo/config.toml""#)
                && both.contains(r#""bytes":"not carried""#),
            "{both}"
        );
        assert!(!both.contains(&d.path().to_string_lossy().into_owned()));
        assert!(
            before
                .problems
                .iter()
                .all(|p| !p.starts_with("parent-1") && !p.starts_with("parent-2"))
        );
        assert_eq!(omissions(&before, &before), Vec::<String>::new());
        // A build leaves a configuration in the copied workspace, and a home file changes.
        write(
            &work.join("sub/.cargo/config.toml"),
            "[build]\nrustflags = []\n",
        )?;
        let deeper = work.join("sub");
        let after = list(&deeper, &attempt, &work, &cargo_home, &sources)?;
        assert!(
            after.files.iter().any(|f| f
                .key
                .starts_with("cargo-configuration/attempt/workspace/sub-")),
            "{after:?}"
        );
        let changed = omissions(&before, &after);
        assert!(
            changed
                .iter()
                .any(|o| o.contains("attempt/workspace/sub-") && o.contains("appeared")),
            "{changed:?}"
        );
        // An include, an unparsable file and the Cargo home's file are all seen.
        write(&cargo_home.join("config.toml"), "include = 'other.toml'\n")?;
        write(&d.path().join("home/.cargo/config.toml"), "not toml [\n")?;
        let odd = list(&work, &attempt, &work, &cargo_home, &sources)?;
        assert!(
            odd.problems
                .contains("cargo-home: config.toml includes another file"),
            "{odd:?}"
        );
        assert!(
            odd.problems
                .contains("parent-2: .cargo/config.toml could not be parsed"),
            "{odd:?}"
        );
        assert!(
            omissions(&odd, &odd)
                .iter()
                .all(|o| o.starts_with("Cargo configuration "))
        );
        Ok(())
    }

    /// A bound source is still read for an include, and the older file name appearing beside
    /// the newer one with the same bytes is a change of what Cargo reads.
    #[test]
    fn tracked_include_and_older_name_beside_newer_are_seen() -> Result<()> {
        let d = tempfile::tempdir()?;
        let attempt = d.path().join("build/local-x");
        let work = attempt.join("workspace");
        let cargo_home = attempt.join("tmp/cargo-home");
        fs::create_dir_all(&cargo_home)?;
        let tracked = "include = '../../../team.toml'\n";
        write(&work.join(".cargo/config.toml"), tracked)?;
        let sources = BTreeMap::from([(
            ".cargo/config.toml".to_owned(),
            critx_wire::Bytes::of(
                critx_wire::Key::parse("source/.cargo/config.toml")?,
                tracked.as_bytes(),
            ),
        )]);
        let listing = list(&work, &attempt, &work, &cargo_home, &sources)?;
        assert!(
            listing
                .problems
                .contains("attempt/workspace: .cargo/config.toml includes another file"),
            "{listing:?}"
        );
        assert!(
            !listing
                .files
                .iter()
                .any(|f| f.key.starts_with("cargo-configuration/attempt/workspace-")),
            "the bound source is not listed twice"
        );
        let same = "[build]\njobs = 2\n";
        write(&d.path().join(".cargo/config.toml"), same)?;
        let clean = BTreeMap::new();
        fs::remove_file(work.join(".cargo/config.toml"))?;
        let before = list(&work, &attempt, &work, &cargo_home, &clean)?;
        write(&d.path().join(".cargo/config"), same)?;
        let after = list(&work, &attempt, &work, &cargo_home, &clean)?;
        let changed = omissions(&before, &after);
        assert!(
            changed
                .iter()
                .any(|o| o.contains("parent-2-") && o.contains("appeared")),
            "{changed:?}"
        );
        // Keys are the full digest of the whole descriptor, so the two never collide.
        let keys = |l: &Listing| l.files.iter().map(|f| f.key.clone()).collect::<Vec<_>>();
        assert!(
            keys(&after)
                .iter()
                .all(|k| !keys(&before).contains(k) || !k.contains("parent-2-"))
        );
        Ok(())
    }
}
