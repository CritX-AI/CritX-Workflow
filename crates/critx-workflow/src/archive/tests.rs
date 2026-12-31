use super::*;

type TestResult = std::result::Result<(), Box<dyn std::error::Error>>;

struct Case {
    base: PathBuf,
    source: RepositoryRoot,
    archives: RepositoryRoot,
    restored: PathBuf,
}
impl Drop for Case {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.base);
    }
}
impl Case {
    fn new() -> std::result::Result<Self, Box<dyn std::error::Error>> {
        let base = std::env::temp_dir().join(format!(
            "critx-archive-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&base)?;
        let source = base.join("source");
        let archives = base.join("archives");
        let restored = base.join("restored");
        for directory in [&source, &archives, &restored] {
            fs::create_dir(directory)?;
        }
        let case = Self {
            base,
            source: RepositoryRoot::open_absolute(&source)?,
            archives: RepositoryRoot::open_absolute(&archives)?,
            restored,
        };
        for (path, content) in [
            ("first.txt", b"same payload".as_slice()),
            ("second.txt", b"same payload".as_slice()),
            ("screen.png", b"synthetic image".as_slice()),
        ] {
            fs::write(source.join(path), content)?;
        }
        let hash = sha256_digest(b"same payload").to_string();
        case.write_input(json!({"format":"critx-cert-input/1", "release":"Hephaestus", "artifacts":[
            {"id":"first", "kind":"evidence", "path":"first.txt", "sha256":hash},
            {"id":"second", "kind":"evidence", "path":"second.txt", "sha256":hash},
            {"id":"screen", "kind":"evidence", "path":"screen.png", "sha256":sha256_digest(b"synthetic image").to_string()}
        ], "bindings":[{"path":"first.txt", "sha256":hash}]}))?;
        Ok(case)
    }
    fn write_input(&self, value: Value) -> std::io::Result<()> {
        fs::write(
            self.source.canonical_path().join("input.json"),
            value.to_string(),
        )
    }
    fn archive_path(&self) -> PathBuf {
        self.archives.canonical_path().join("case.tar.zst")
    }
    fn create(&self, policy: Option<&Path>) -> Result<Value> {
        create(
            &self.source,
            Path::new("input.json"),
            &self.archive_path(),
            policy,
        )
    }
    fn verify(&self) -> Result<Value> {
        verify(&self.archives, Path::new("case.tar.zst"))
    }
    fn restore(&self, name: &str) -> Result<Value> {
        restore(
            &self.archives,
            Path::new("case.tar.zst"),
            &self.restored.join(name),
        )
    }
    fn raw(&self) -> std::io::Result<Vec<u8>> {
        zstd::stream::decode_all(File::open(self.archive_path())?)
    }
    fn replace_raw(&self, bytes: &[u8]) -> std::io::Result<()> {
        let mut encoder = zstd::stream::write::Encoder::new(Vec::new(), 3)?;
        encoder.include_checksum(true)?;
        encoder.write_all(bytes)?;
        fs::write(self.archive_path(), encoder.finish()?)
    }
    fn manifest(&self) -> Result<Manifest> {
        inspect(&self.archives, Path::new("case.tar.zst"), None).map(|checked| checked.manifest)
    }
}
fn packed(manifest: &[u8], payloads: &[(&str, &[u8])]) -> Result<Vec<u8>> {
    let mut raw = Vec::new();
    write_all(
        &mut raw,
        header("manifest.json", manifest.len() as u64)?.as_bytes(),
    )?;
    write_all(&mut raw, manifest)?;
    write_all(&mut raw, &[0; 512][..padding(manifest.len() as u64)])?;
    for (path, bytes) in payloads {
        write_all(&mut raw, header(path, bytes.len() as u64)?.as_bytes())?;
        write_all(&mut raw, bytes)?;
        write_all(&mut raw, &[0; 512][..padding(bytes.len() as u64)])?;
    }
    write_all(&mut raw, &[0; 1024])?;
    Ok(raw)
}
fn payloads() -> Vec<(String, &'static [u8])> {
    vec![
        (
            blob_name(sha256_digest(b"same payload").as_ref()),
            b"same payload",
        ),
        (
            blob_name(sha256_digest(b"synthetic image").as_ref()),
            b"synthetic image",
        ),
    ]
}

#[test]
fn roundtrip_checks_alias_bindings_and_stores_one_blob_per_digest() -> TestResult {
    let case = Case::new()?;
    let created = case.create(None)?;
    assert_eq!(created["unique_blobs"], 2);
    assert_eq!(
        created["manifest"]["files"].as_array().map(Vec::len),
        Some(4)
    );
    let checked = case.verify()?;
    assert_eq!(checked["manifest"]["population"], "complete");
    assert_eq!(checked["manifest"]["evidence_closure"], "not_established");
    let raw = case.raw()?;
    let mut archive = tar::Archive::new(raw.as_slice());
    assert_eq!(archive.entries()?.count(), 3); // manifest plus two unique blobs
    case.restore("roundtrip")?;
    for name in ["first.txt", "second.txt"] {
        assert_eq!(
            fs::read(case.restored.join("roundtrip").join(name))?,
            b"same payload"
        );
    }
    assert_eq!(
        fs::read(case.restored.join("roundtrip/screen.png"))?,
        b"synthetic image"
    );
    assert_eq!(
        fs::read(case.source.canonical_path().join("first.txt"))?,
        b"same payload"
    );
    Ok(())
}

#[test]
fn source_inventory_adapter_preserves_digest_size_and_paths() -> TestResult {
    let case = Case::new()?;
    let entry = critx_wire::Bytes::of(critx_wire::Key::parse("first.txt")?, b"same payload");
    let inventory = critx_wire::inventory_bytes(&[entry], &Default::default())?;
    fs::write(case.source.canonical_path().join("input.json"), inventory)?;
    assert_eq!(case.create(None)?["unique_blobs"], 1);
    case.restore("inventory")?;
    assert_eq!(
        fs::read(case.restored.join("inventory/first.txt"))?,
        b"same payload"
    );
    Ok(())
}

#[test]
fn exclusions_have_unverified_receipts_and_first_rule_precedence() -> TestResult {
    let case = Case::new()?;
    // Deliberately stale omitted digest must not be described as validated.
    let mut value: Value =
        serde_json::from_slice(&fs::read(case.source.canonical_path().join("input.json"))?)?;
    value["artifacts"][2]["sha256"] = json!(sha256_digest(b"old screen").to_string());
    case.write_input(value)?;
    fs::write(
        case.source.canonical_path().join("policy.json"),
        json!({"format":"critx-archive-policy/1", "compression_level":3,
        "mode_policy":"private", "exclude":[
            {"id":"image", "reason":"Omit synthetic screenshots", "selector":{"extension":".png"}},
            {"id":"later", "reason":"Later rule does not win", "selector":{"size_gt":12}}
        ]})
        .to_string(),
    )?;
    let result = case.create(Some(Path::new("policy.json")))?;
    assert_eq!(result["unique_blobs"], 1);
    assert_eq!(result["manifest"]["population"], "incomplete");
    let omitted = &result["manifest"]["files"][2];
    assert_eq!(omitted["disposition"]["checksum"], "unverified");
    assert_eq!(omitted["disposition"]["rule_id"], "image");
    assert_eq!(omitted["bytes"], 15);
    case.verify()?;
    case.restore("filtered")?;
    assert!(!case.restored.join("filtered/screen.png").exists());
    assert_eq!(
        fs::read(case.source.canonical_path().join("screen.png"))?,
        b"synthetic image"
    );
    Ok(())
}

#[test]
fn path_prefix_and_size_rules_are_component_and_strict_bound_matches() -> TestResult {
    let policy: Policy = parse(br#"{"format":"critx-archive-policy/1","compression_level":19,"mode_policy":"private","exclude":[{"id":"screens","reason":"Exclude selected subtree","selector":{"path_prefix":"screens"}},{"id":"large","reason":"Exclude large files","selector":{"size_gt":12}}]}"#)?;
    check_policy(&policy)?;
    assert_eq!(
        matching(&policy, "screens/a.png", 1).map(|r| r.id.as_str()),
        Some("screens")
    );
    assert!(matching(&policy, "screens-other/a.png", 12).is_none());
    assert_eq!(
        matching(&policy, "screens-other/a.png", 13).map(|r| r.id.as_str()),
        Some("large")
    );
    Ok(())
}

#[test]
fn stale_digest_in_duplicate_binding_rejects_and_cleans_staging() -> TestResult {
    let case = Case::new()?;
    let mut value: Value =
        serde_json::from_slice(&fs::read(case.source.canonical_path().join("input.json"))?)?;
    // A different path with a repeated digest must be checked, not trusted by dedup.
    fs::write(
        case.source.canonical_path().join("second.txt"),
        b"evil payload",
    )?;
    assert!(case.create(None).is_err());
    assert!(!case.archive_path().exists());
    assert_eq!(fs::read_dir(case.archives.canonical_path())?.count(), 0);
    fs::write(
        case.source.canonical_path().join("second.txt"),
        b"same payload",
    )?;
    value["bindings"][0]["sha256"] = json!(sha256_digest(b"stale").to_string());
    case.write_input(value)?;
    assert!(case.create(None).is_err());
    assert_eq!(fs::read_dir(case.archives.canonical_path())?.count(), 0);
    Ok(())
}

#[test]
fn tampered_payload_truncation_and_trailing_frames_are_rejected() -> TestResult {
    let case = Case::new()?;
    case.create(None)?;
    let original = fs::read(case.archive_path())?;
    fs::write(case.archive_path(), &original[..original.len() - 1])?;
    assert!(case.verify().is_err());
    assert!(case.restore("truncated").is_err());
    assert!(!case.restored.join("truncated").exists());
    let mut corrupt_checksum = original.clone();
    let last = corrupt_checksum.len() - 1;
    corrupt_checksum[last] ^= 1;
    fs::write(case.archive_path(), corrupt_checksum)?;
    assert!(case.verify().is_err());
    fs::write(case.archive_path(), &original)?;
    let mut raw = case.raw()?;
    fs::write(
        case.archive_path(),
        zstd::stream::encode_all(raw.as_slice(), 3)?,
    )?;
    assert!(case.verify().is_err()); // checksum-less frames are outside the format
    let manifest_size = tar::Header::from_byte_slice(&raw[..512]).size()?;
    let blob_start = 512 + manifest_size as usize + padding(manifest_size) + 512;
    raw[blob_start] ^= 1;
    case.replace_raw(&raw)?;
    assert!(case.verify().is_err());
    let mut concatenated = original;
    concatenated.extend(zstd::stream::encode_all(&b""[..], 3)?);
    fs::write(case.archive_path(), concatenated)?;
    assert!(case.verify().is_err());
    Ok(())
}

#[test]
fn missing_duplicate_extra_blobs_and_duplicate_manifest_are_rejected() -> TestResult {
    let case = Case::new()?;
    case.create(None)?;
    let manifest = serde_json::to_vec(&case.manifest()?)?;
    let payload = payloads();
    for entries in [
        vec![(payload[0].0.as_str(), payload[0].1)],
        vec![
            (payload[0].0.as_str(), payload[0].1),
            (payload[0].0.as_str(), payload[0].1),
            (payload[1].0.as_str(), payload[1].1),
        ],
        vec![
            (payload[0].0.as_str(), payload[0].1),
            (payload[1].0.as_str(), payload[1].1),
            ("extra", b"extra".as_slice()),
        ],
        vec![
            ("manifest.json", manifest.as_slice()),
            (payload[0].0.as_str(), payload[0].1),
            (payload[1].0.as_str(), payload[1].1),
        ],
    ] {
        case.replace_raw(&packed(&manifest, &entries)?)?;
        assert!(case.verify().is_err());
    }
    Ok(())
}

#[test]
fn duplicate_keys_unknown_fields_incomplete_claim_and_size_limits_fail_closed() -> TestResult {
    let case = Case::new()?;
    case.create(None)?;
    let manifest = serde_json::to_value(case.manifest()?)?;
    let payload = payloads();
    let entries: Vec<_> = payload
        .iter()
        .map(|(path, bytes)| (path.as_str(), *bytes))
        .collect();
    let mut unknown = manifest.clone();
    unknown["unknown"] = json!(true);
    let mut forged = manifest.clone();
    forged["population"] = json!("incomplete");
    let mut oversized = manifest.clone();
    oversized["files"][0]["bytes"] = json!(MAX_FILE + 1);
    for value in [unknown, forged, oversized] {
        case.replace_raw(&packed(&serde_json::to_vec(&value)?, &entries)?)?;
        assert!(case.verify().is_err());
    }
    let mut duplicate = serde_json::to_vec(&manifest)?;
    duplicate.pop();
    duplicate.extend_from_slice(br#", "format":"critx-artifact-archive/1"}"#);
    case.replace_raw(&packed(&duplicate, &entries)?)?;
    assert!(case.verify().is_err());
    // Oversized manifest header is rejected before allocating its declared body.
    case.replace_raw(header("manifest.json", MAX_JSON + 1)?.as_bytes())?;
    assert!(case.verify().is_err());
    Ok(())
}

#[test]
fn unsafe_manifest_paths_and_tar_links_are_rejected() -> TestResult {
    let case = Case::new()?;
    case.create(None)?;
    let manifest = serde_json::to_value(case.manifest()?)?;
    let payload = payloads();
    let entries: Vec<_> = payload
        .iter()
        .map(|(path, bytes)| (path.as_str(), *bytes))
        .collect();
    for path in [
        "../escape",
        "/absolute",
        "a\\b",
        "a//b",
        "CON",
        "a:stream",
        "first.txt/child",
    ] {
        let mut value = manifest.clone();
        value["files"][1]["path"] = json!(path);
        case.replace_raw(&packed(&serde_json::to_vec(&value)?, &entries)?)?;
        assert!(case.verify().is_err(), "accepted {path}");
    }
    let bytes = serde_json::to_vec(&manifest)?;
    let mut raw = packed(&bytes, &entries)?;
    let offset = 512 + bytes.len() + padding(bytes.len() as u64);
    let mut link = header(&payload[0].0, payload[0].1.len() as u64)?;
    link.set_entry_type(tar::EntryType::Symlink);
    link.set_link_name("../outside")?;
    link.set_cksum();
    raw[offset..offset + 512].copy_from_slice(link.as_bytes());
    case.replace_raw(&raw)?;
    assert!(case.verify().is_err());
    Ok(())
}

#[test]
fn no_overwrite_disjoint_roots_and_owned_failure_cleanup() -> TestResult {
    let case = Case::new()?;
    case.create(None)?;
    let original = fs::read(case.archive_path())?;
    assert!(case.create(None).is_err());
    assert_eq!(fs::read(case.archive_path())?, original);
    fs::create_dir(case.restored.join("existing"))?;
    fs::write(case.restored.join("existing/keep.txt"), b"keep")?;
    assert!(case.restore("existing").is_err());
    assert_eq!(fs::read(case.restored.join("existing/keep.txt"))?, b"keep");
    assert!(
        create(
            &case.source,
            Path::new("input.json"),
            &case.source.canonical_path().join("overlap.tar.zst"),
            None
        )
        .is_err()
    );
    assert!(
        restore(
            &case.archives,
            Path::new("case.tar.zst"),
            &case.archives.canonical_path().join("overlap")
        )
        .is_err()
    );
    // A legal manifest whose target exceeds a host filename limit validates,
    // then fails on create_new. Only the newly owned directory is removed.
    let mut manifest = serde_json::to_value(case.manifest()?)?;
    let too_long = "x".repeat(256);
    manifest["files"][1]["path"] = json!(too_long);
    let payload = payloads();
    let entries: Vec<_> = payload
        .iter()
        .map(|(path, bytes)| (path.as_str(), *bytes))
        .collect();
    case.replace_raw(&packed(&serde_json::to_vec(&manifest)?, &entries)?)?;
    case.verify()?;
    assert!(case.restore("partial").is_err());
    assert!(!case.restored.join("partial").exists());
    assert_eq!(fs::read(case.restored.join("existing/keep.txt"))?, b"keep");
    Ok(())
}

#[cfg(unix)]
#[test]
fn symlink_sources_outputs_and_modes_follow_explicit_policy() -> TestResult {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let case = Case::new()?;
    let first = case.source.canonical_path().join("first.txt");
    fs::set_permissions(&first, fs::Permissions::from_mode(0o4755))?;
    case.create(None)?;
    case.restore("private")?;
    assert_eq!(
        fs::metadata(case.restored.join("private/first.txt"))?
            .permissions()
            .mode()
            & 0o7777,
        0o600
    );
    fs::remove_file(case.archive_path())?;
    fs::write(case.source.canonical_path().join("mode.json"), br#"{"format":"critx-archive-policy/1","compression_level":3,"mode_policy":"owner-executable","exclude":[]}"#)?;
    case.create(Some(Path::new("mode.json")))?;
    case.restore("executable")?;
    assert_eq!(
        fs::metadata(case.restored.join("executable/first.txt"))?
            .permissions()
            .mode()
            & 0o7777,
        0o700
    );
    fs::remove_file(case.archive_path())?;
    fs::remove_file(&first)?;
    symlink("second.txt", &first)?;
    assert!(case.create(None).is_err());
    assert!(!case.archive_path().exists());
    symlink(
        case.source.canonical_path().join("second.txt"),
        case.archive_path(),
    )?;
    assert!(case.create(None).is_err());
    assert!(case.verify().is_err());
    assert_eq!(
        fs::read(case.source.canonical_path().join("second.txt"))?,
        b"same payload"
    );
    Ok(())
}
