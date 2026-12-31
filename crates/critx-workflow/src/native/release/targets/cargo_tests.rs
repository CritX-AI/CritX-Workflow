//! The package adapters on the fixture crates, a journal kept by its own rules, and a registry
//! stand-in that counts the requests it receives.
use super::super::{Adapter, NativeActivities, Parameters, Readback, Sent, Unit, cargo::Params};
use super::standins::{self, Crates, GUARD, R, Service, claim_write, hex, target};
use super::{CRATES_IO, Evidence, register, upload_inputs};

/// The moment a test reading is taken in: these adapters decide nothing from it.
fn moment() -> super::super::Moment {
    super::super::Moment {
        purpose: super::super::Purpose::Reconciliation,
        now_ms: 0,
        lease_until_ms: 0,
    }
}
use critx_state::release::{
    Category, Claim, Entry, HandOver, Observation, Outcome, Replaced, RoundCapture,
};
use critx_wire::{Bytes, Digest, Key};
use serde_json::{Value, json};
use std::{collections::BTreeMap, fs, io::Write, path::Path, process::Command};

const CHAIN: [(&str, &str); 4] = [
    ("fork", "fork-dep"),
    ("core", "core-a"),
    ("mid", "mid-b"),
    ("cli", "cli-c"),
];
const UPLOADS: &str = "/api/v1/crates/new";

fn resolve(unit: &str) -> Parameters {
    Parameters::Cargo(Params::Resolve(Unit { unit: unit.into() }))
}
fn upload(unit: &str) -> Parameters {
    Parameters::Cargo(Params::Upload(Unit { unit: unit.into() }))
}
/// A round whose steps are one `lock.resolve` per unit.
fn resolve_round(units: &[&str]) -> R<RoundCapture> {
    let steps: Vec<String> = units.iter().map(|u| format!("resolve-{u}")).collect();
    let rows: Vec<_> = steps
        .iter()
        .map(|s| (s.as_str(), "lock.resolve", None))
        .collect();
    standins::round(&rows)
}
fn chain_round() -> R<RoundCapture> {
    resolve_round(&["fork", "core", "mid", "cli"])
}
/// Claim, observe and journal one `lock.resolve`; the journal's own check accepts the result.
fn seal(native: &NativeActivities, r: &mut RoundCapture, unit: &str) -> R<Observation> {
    let claim = standins::claim_read(r, &format!("resolve-{unit}"))?;
    let Readback::Observed(o) =
        native
            .get("lock.resolve")?
            .observe(r, &resolve(unit), &claim, &moment())?
    else {
        return Err("lock.resolve reads; it never asks to send".into());
    };
    standins::append(
        r,
        Entry::Observation {
            observed: o.clone(),
        },
    )?;
    Ok(o)
}
/// A withheld send's category and its words, read from the private evidence it names; the
/// reading it returned with the reason shows nothing at the version.
fn withheld(staging: &Path, read: Readback) -> R<(Category, String)> {
    let Readback::Before {
        state: None,
        proof,
        withheld: Some(reason),
    } = read
    else {
        return Err(format!("not withheld after a reading of nothing: {read:?}").into());
    };
    assert!(proof.byte_len > 0);
    let private = reason.private.ok_or("no private evidence")?;
    let body = Evidence::new(staging.join("evidence"))
        .read(&private)
        .ok_or("private evidence not kept")?;
    Ok((reason.category, String::from_utf8(body)?))
}
fn said(staging: &Path, o: &Observation) -> R<String> {
    let reference = o.evidence.first().ok_or("no evidence")?;
    let body = Evidence::new(staging.join("evidence"))
        .read(reference)
        .ok_or("evidence not kept")?;
    Ok(String::from_utf8(body)?)
}
/// The round as the host's reading after a send sees it: with the claim's hand-over recorded
/// for its step (the fixture's round lists only the reads, so the step is added here).
fn handed(r: &RoundCapture, claim: &Claim) -> RoundCapture {
    handed_as(r, claim, false)
}
/// As `handed`, with the hand-over recorded as refused before admission or not.
fn handed_as(r: &RoundCapture, claim: &Claim, refused: bool) -> RoundCapture {
    let mut r = r.clone();
    r.steps
        .entry(claim.intent.step.clone())
        .or_default()
        .handed_over
        .insert(
            claim.fence,
            HandOver {
                attempt: claim.attempt,
                at_ms: claim.claimed_at_ms,
                acknowledged_at_ms: None,
                identifier: None,
                refused,
            },
        );
    r
}
/// A registry upload frame: the metadata JSON and the archive, each after its length.
fn frame(meta: &[u8], archive: &[u8]) -> R<Vec<u8>> {
    let mut out = u32::try_from(meta.len())?.to_le_bytes().to_vec();
    out.extend_from_slice(meta);
    out.extend_from_slice(&u32::try_from(archive.len())?.to_le_bytes());
    out.extend_from_slice(archive);
    Ok(out)
}
fn checksum(staging: &Path, consumer: &str, provider: &str) -> R<String> {
    let lock = fs::read(staging.join(format!("sealed/{consumer}/0.1.0/Cargo.lock")))?;
    super::locked(&lock)?
        .into_iter()
        .find(|p| p.name == provider)
        .and_then(|p| p.checksum)
        .ok_or_else(|| format!("{consumer}'s lock names no {provider}").into())
}
/// An upload claim of `name` at 0.1.0 with its sealed inputs as this round journaled them.
fn upload_claim(
    r: &RoundCapture,
    staging: &Path,
    unit: &str,
    name: &str,
) -> R<(Claim, Vec<fs::File>)> {
    let (inputs, after) = upload_inputs(r, staging, name, "0.1.0")?;
    let claim = claim_write(
        r,
        &format!("upload-{unit}"),
        target("lab-registry", &format!("{name}/0.1.0")),
        None,
        after,
        inputs.iter().map(|(b, _)| b.clone()).collect(),
    )?;
    Ok((claim, inputs.into_iter().map(|(_, f)| f).collect()))
}
/// The approved upstream archive at the registry, as it is at the production one.
fn plant_upstream(registry: &Service, crates: &Crates) -> R {
    let approved = fs::read(&crates.approved.archive.path)?;
    let meta = json!({"name":"tiny-up","vers":"1.0.0","deps":[],"features":{}}).to_string();
    assert_eq!(
        registry
            .http("PUT", UPLOADS, &frame(meta.as_bytes(), &approved)?)?
            .0,
        200
    );
    Ok(())
}

#[test]
fn a_chain_with_a_vendored_fork_closes_offline_in_provider_order() -> R {
    let dir = tempfile::tempdir()?;
    let staging_dir = standins::clean_staging()?;
    let crates = Crates::new(dir.path())?;
    let binding = standins::binding(staging_dir.path(), &crates, "http://127.0.0.1:9")?;
    let staging = binding.staging.clone();
    let mut native = NativeActivities::default();
    register(&mut native, binding)?;

    // Out of provider order a consumer does not resolve: its provider is not sealed.
    let mut early = resolve_round(&["mid"])?;
    assert_eq!(seal(&native, &mut early, "mid")?.outcome, Outcome::Failed);

    // Every package carries a compile error that its checkout's Cargo configuration would turn
    // on: each one builds, so that configuration is not read.
    let mut r = chain_round()?;
    let mut sealed = BTreeMap::new();
    for (unit, name) in CHAIN {
        if unit == "mid" {
            changed_provider_bytes_are_refused(&native, &r, &staging)?;
        }
        let o = seal(&native, &mut r, unit)?;
        assert_eq!(o.outcome, Outcome::Read, "{unit}: {}", said(&staging, &o)?);
        let archive = o
            .evidence
            .iter()
            .find(|b| b.key.as_str() == format!("crates/{name}/0.1.0.crate"))
            .ok_or("no archive")?;
        sealed.insert(name, archive.sha256.as_str().to_owned());
    }
    for (_, name) in CHAIN {
        for file in ["archive.crate", "Cargo.lock", "publish.json"] {
            assert!(
                staging
                    .join(format!("sealed/{name}/0.1.0/{file}"))
                    .is_file()
            );
        }
    }
    assert_eq!(
        checksum(&staging, "fork-dep", "tiny-up")?,
        hex(&fs::read(&crates.approved.archive.path)?)
    );
    for (consumer, provider) in [
        ("core-a", "fork-dep"),
        ("mid-b", "core-a"),
        ("cli-c", "mid-b"),
    ] {
        assert_eq!(
            Some(&checksum(&staging, consumer, provider)?),
            sealed.get(provider)
        );
    }
    drift_is_explained(&r, &staging)?;
    later_revision(&native, &crates, &staging, &sealed)?;
    println!(
        "LOCK_CLOSURE out_of_order=failed sealed=4 checkout_configuration=not_read consumer_locks_name_sealed_checksums later_revision=resolves changed_before_upload=replaced changed_after_upload=refused"
    );
    Ok(())
}

/// The differences between source and distribution lock are recorded and explained.
fn drift_is_explained(r: &RoundCapture, staging: &Path) -> R {
    let core = r
        .steps
        .get("resolve-core")
        .and_then(|s| s.observed.as_ref())
        .ok_or("no observation")?;
    let record = core
        .evidence
        .iter()
        .find(|b| b.key.as_str() == "locks/core-a/0.1.0/drift.json")
        .ok_or("no drift record")?;
    let drift: Value = serde_json::from_slice(
        &Evidence::new(staging.join("evidence"))
            .read(record)
            .ok_or("drift record not kept")?,
    )?;
    assert_eq!(drift.get("unexplained"), Some(&json!(0)));
    assert!(
        drift
            .get("differences")
            .and_then(Value::as_array)
            .ok_or("no differences")?
            .iter()
            .any(|d| d.get("name") == Some(&json!("fork-dep"))
                && d.get("change") == Some(&json!("path entry resolved to its sealed archive")))
    );
    Ok(())
}

/// A later revision resolves again: archives of the earlier one that no seal of the new round
/// covers are not relied on, and a provider whose sources changed replaces its staged archive,
/// until the journal shows an upload of that version sent with other bytes.
fn later_revision(
    native: &NativeActivities,
    crates: &Crates,
    staging: &Path,
    sealed: &BTreeMap<&str, String>,
) -> R {
    let lib = crates.root.join("fork/src/lib.rs");
    fs::write(
        &lib,
        format!("{GUARD}pub fn fork() -> u32 {{ tiny_up::base() + 40 }} // revised\n"),
    )?;
    let mut again = resolve_round(&["fork"])?;
    let o = seal(native, &mut again, "fork")?;
    assert_eq!(o.outcome, Outcome::Read, "{}", said(staging, &o)?);
    let revised = hex(&fs::read(
        staging.join("sealed/fork-dep/0.1.0/archive.crate"),
    )?);
    assert_ne!(Some(&revised), sealed.get("fork-dep"));
    let mut sent = standins::round(&[
        ("resolve-fork", "lock.resolve", None),
        (
            "upload-fork",
            "crate.upload",
            Some(target("lab-registry", "fork-dep/0.1.0")),
        ),
    ])?;
    // The journal of this round holds an upload of the version, sent with the revised archive.
    let claim = claim_write(
        &sent,
        "upload-fork",
        target("lab-registry", "fork-dep/0.1.0"),
        None,
        Digest::parse(&format!("sha256:{revised}"))?,
        Vec::new(),
    )?;
    sent.steps.entry("upload-fork".into()).or_default().claim = Some(claim);
    sent.sent.insert("upload-fork".into());
    fs::write(
        &lib,
        format!("{GUARD}pub fn fork() -> u32 {{ tiny_up::base() + 40 }} // revised again\n"),
    )?;
    let o = seal(native, &mut sent, "fork")?;
    assert_eq!(o.outcome, Outcome::Refused);
    assert!(said(staging, &o)?.contains("needs a new version"));
    Ok(())
}

/// A changed byte of a sealed provider is refused at its consumer, also when the staging index
/// was changed to match.
fn changed_provider_bytes_are_refused(
    native: &NativeActivities,
    r: &RoundCapture,
    staging: &Path,
) -> R {
    let file = staging.join("registry/core-a-0.1.0.crate");
    let index = staging.join("registry/index/co/re/core-a");
    let (original, original_index) = (fs::read(&file)?, fs::read(&index)?);
    let mut changed = original.clone();
    let last = changed.last_mut().ok_or("empty archive")?;
    *last ^= 1;
    fs::write(&file, &changed)?;
    let mut tampered = r.clone();
    let o = seal(native, &mut tampered, "mid")?;
    assert_eq!(o.outcome, Outcome::Refused);
    assert!(said(staging, &o)?.contains("changed after it was sealed"));
    let text = String::from_utf8(original_index.clone())?;
    fs::write(&index, text.replace(&hex(&original), &hex(&changed)))?;
    let mut tampered = r.clone();
    let o = seal(native, &mut tampered, "mid")?;
    assert_eq!(o.outcome, Outcome::Refused);
    assert!(said(staging, &o)?.contains("but this round sealed"));
    fs::write(&file, original)?;
    fs::write(&index, original_index)?;
    println!("CHANGED_PROVIDER archive_only=refused archive_and_index=refused");
    Ok(())
}

/// Registration refuses `binding` with a message that contains `says`.
fn refused(b: super::Binding, says: &str) -> R {
    let e = register(&mut NativeActivities::default(), b)
        .err()
        .ok_or(format!(
            "registered a binding that should be refused with: {says}"
        ))?;
    assert!(e.contains(says), "{e}");
    Ok(())
}
/// A file with `body` at `relative` under `dir`.
fn put(dir: &Path, relative: &str, body: &str) -> R {
    let path = dir.join(relative);
    fs::create_dir_all(path.parent().ok_or("no directory")?)?;
    fs::write(path, body)?;
    Ok(())
}

#[test]
fn registration_refuses_what_a_tool_would_read_unbound() -> R {
    let dir = tempfile::tempdir()?;
    let staging_dir = standins::clean_staging()?;
    let crates = Crates::new(dir.path())?;
    let binding = standins::binding(staging_dir.path(), &crates, "http://127.0.0.1:9")?;
    // A registry that replaces an existing version.
    let mut b = binding.clone();
    b.registry.versions.replace = true;
    refused(b, "replaces an existing version")?;
    // A transport whose digest differs.
    let mut b = binding.clone();
    b.curl.sha256 = Digest::from_bytes(b"another program");
    refused(b, "not the bound")?;
    // A toolchain selector bound as both cargo and rustc.
    let mut b = binding.clone();
    b.cargo = b.rustc.clone();
    refused(b, "toolchain selector")?;
    let proxy = dir.path().join("proxy");
    fs::create_dir(&proxy)?;
    fs::write(proxy.join("rustup"), b"fixture selector")?;
    for name in ["cargo", "rustc"] {
        fs::hard_link(proxy.join("rustup"), proxy.join(name))?;
        let mut b = binding.clone();
        let tool = if name == "cargo" {
            &mut b.cargo
        } else {
            &mut b.rustc
        };
        *tool = standins::pinned(&proxy.join(name))?;
        refused(b, "toolchain selector")?;
    }
    // A Cargo configuration above the staging directory, outside any checkout.
    let above = standins::clean_staging()?;
    put(above.path(), ".cargo/config.toml", "[build]\njobs = 1\n")?;
    let mut b = binding.clone();
    b.staging = above.path().join("staging");
    refused(b, ".cargo/config.toml would be read by Cargo")?;
    // A toolchain file above the staging directory, outside any checkout.
    let toolchain = standins::clean_staging()?;
    put(
        toolchain.path(),
        "rust-toolchain.toml",
        "[toolchain]\nchannel = \"0.0.0\"\n",
    )?;
    let mut b = binding.clone();
    b.staging = toolchain.path().join("staging");
    refused(b, "rust-toolchain.toml would be read by Cargo")?;
    // A staging directory reached through a link.
    let target = standins::clean_staging()?;
    let link = staging_dir.path().join("linked");
    std::os::unix::fs::symlink(target.path(), &link)?;
    let mut b = binding.clone();
    b.staging = link;
    refused(b, "reached through a link")?;
    // A staging directory inside a checkout that carries no configuration.
    let checkout = standins::clean_staging()?;
    fs::create_dir_all(checkout.path().join(".git"))?;
    put(
        checkout.path(),
        "Cargo.toml",
        "[package]\nname = \"plain\"\nversion = \"0.1.0\"\n",
    )?;
    let mut b = binding.clone();
    b.units = BTreeMap::from([(
        "plain".into(),
        super::Member {
            manifest: checkout.path().join("Cargo.toml"),
            package: "plain".into(),
        },
    )]);
    b.staging = checkout.path().join("staging");
    refused(b, "inside the checkout")?;
    // Addresses with user information, a fragment, or another scheme than the bound one.
    for (index, says) in [
        ("http://operator@127.0.0.1:9/index/", "user information"),
        ("http://127.0.0.1:9/index/#part/", "fragment"),
        (
            "https://127.0.0.1:9/index/",
            "does not use the bound scheme",
        ),
    ] {
        let mut b = binding.clone();
        b.registry.index = index.into();
        refused(b, says)?;
    }
    late_configuration(&binding, staging_dir.path())?;
    println!(
        "REGISTRATION replacing_registry=refused changed_transport=refused toolchain_selector=refused configuration_above=refused toolchain_file_above=refused staging_through_link=refused staging_in_checkout=refused address_with_user_information=refused address_with_fragment=refused other_scheme=refused configuration_after_registration=refused"
    );
    Ok(())
}

/// A configuration that appears in the staging directory after registration: the next call
/// refuses it before Cargo runs.
fn late_configuration(binding: &super::Binding, staging: &Path) -> R {
    let mut native = NativeActivities::default();
    register(&mut native, binding.clone())?;
    put(staging, ".cargo/config.toml", "[build]\njobs = 1\n")?;
    let mut r = resolve_round(&["fork"])?;
    let claim = standins::claim_read(&mut r, "resolve-fork")?;
    let e = native
        .get("lock.resolve")?
        .observe(&r, &resolve("fork"), &claim, &moment())
        .err()
        .ok_or("resolved under an unbound configuration")?;
    assert!(e.contains("would be read by Cargo"), "{e}");
    Ok(())
}

#[test]
fn refusals_name_what_must_change() -> R {
    let dir = tempfile::tempdir()?;
    let staging_dir = standins::clean_staging()?;
    let crates = Crates::new(dir.path())?;
    let registry = Service::start("registry.py", &dir.path().join("registry"), &[])?;
    let binding = standins::binding(staging_dir.path(), &crates, &registry.url())?;
    let staging = binding.staging.clone();
    let mut native = NativeActivities::default();
    register(&mut native, binding.clone())?;

    // publish = false is refused by name, with what would have to change.
    let mut private = resolve_round(&["private"])?;
    let o = seal(&native, &mut private, "private")?;
    assert_eq!(o.outcome, Outcome::Refused);
    let why = said(&staging, &o)?;
    assert!(
        why.contains("private-d") && why.contains("publish = false"),
        "{why}"
    );

    // An existing version with other bytes at the registry: the reading shows other content.
    let mut r = resolve_round(&["fork", "core"])?;
    seal(&native, &mut r, "fork")?;
    seal(&native, &mut r, "core")?;
    let (claim, _) = upload_claim(&r, &staging, "core", "core-a")?;
    let meta = fs::read(staging.join("sealed/core-a/0.1.0/publish.json"))?;
    let mut other = fs::read(staging.join("sealed/core-a/0.1.0/archive.crate"))?;
    other.extend_from_slice(b"other");
    assert_eq!(
        registry.http("PUT", UPLOADS, &frame(&meta, &other)?)?.0,
        200
    );
    match native
        .get("crate.upload")?
        .observe(&r, &upload("core"), &claim, &moment())?
    {
        Readback::Before {
            state: Some(found),
            proof,
            withheld: None,
        } => {
            assert_eq!(found, Digest::from_bytes(&other));
            assert_ne!(found, claim.intent.after);
            assert!(proof.byte_len > 0);
        }
        other => return Err(format!("expected another version's bytes, read {other:?}").into()),
    }
    assert_eq!(registry.count("PUT", UPLOADS), 1);

    // A transport changed after registration: nothing is read or sent through it.
    let copy = dir.path().join("curl-copy");
    fs::copy(standins::which("curl")?, &copy)?;
    let mut b = binding;
    b.curl = standins::pinned(&copy)?;
    let mut changed = NativeActivities::default();
    register(&mut changed, b)?;
    let mut bytes = fs::read(&copy)?;
    bytes.push(0);
    fs::write(&copy, bytes)?;
    let requests = registry.count("GET", "/");
    let e = changed
        .get("crate.upload")?
        .observe(&r, &upload("core"), &claim, &moment())
        .err()
        .ok_or("read through a changed transport")?;
    assert!(e.contains("not the bound"), "{e}");
    assert_eq!(registry.count("GET", "/"), requests);
    stand_in_address_in_a_lock()?;
    println!(
        "REFUSALS publish_false=refused other_bytes=other_state changed_after_registration=nothing_read stand_in_address=refused"
    );
    drop(registry);
    Ok(())
}

/// A source lock that names a stand-in address is refused before Cargo runs.
fn stand_in_address_in_a_lock() -> R {
    let dir = tempfile::tempdir()?;
    let staging_dir = standins::clean_staging()?;
    let crates = Crates::new(dir.path())?;
    let lock = crates.root.join("fork/Cargo.lock");
    let text = fs::read_to_string(&lock)?;
    assert!(text.contains(CRATES_IO));
    fs::write(
        &lock,
        text.replace(CRATES_IO, "sparse+http://127.0.0.1:9/index/"),
    )?;
    let binding = standins::binding(staging_dir.path(), &crates, "http://127.0.0.1:9")?;
    let staging = binding.staging.clone();
    let mut native = NativeActivities::default();
    register(&mut native, binding)?;
    let mut r = resolve_round(&["fork"])?;
    let o = seal(&native, &mut r, "fork")?;
    assert_eq!(o.outcome, Outcome::Refused);
    assert!(said(&staging, &o)?.contains("sparse+http://127.0.0.1:9/index/"));
    Ok(())
}

#[test]
fn an_upload_sends_only_what_lock_resolve_sealed() -> R {
    let dir = tempfile::tempdir()?;
    let staging_dir = standins::clean_staging()?;
    let crates = Crates::new(dir.path())?;
    let registry = Service::start("registry.py", &dir.path().join("registry"), &[])?;
    let binding = standins::binding(staging_dir.path(), &crates, &registry.url())?;
    let staging = binding.staging.clone();
    let mut native = NativeActivities::default();
    register(&mut native, binding)?;
    plant_upstream(&registry, &crates)?;
    let mut r = resolve_round(&["fork", "core"])?;
    seal(&native, &mut r, "fork")?;
    let adapter = native.get("crate.upload")?;
    let (fork, mut files) = upload_claim(&r, &staging, "fork", "fork-dep")?;

    // Not every lock.resolve of the round is sealed: the reading withholds the send as a failed
    // preparation, with the registry's answer and the words kept as private evidence.
    let (category, words) = withheld(
        &staging,
        adapter.observe(&r, &upload("fork"), &fork, &moment())?,
    )?;
    assert_eq!(category, Category::PreparationFailed);
    assert!(words.contains("resolve-core"), "{words}");
    let e = adapter
        .send(&r, &upload("fork"), &fork, &mut files)
        .err()
        .ok_or("sent before every seal")?;
    assert!(e.contains("resolve-core"), "{e}");
    seal(&native, &mut r, "core")?;

    // The staged archive replaced after sealing, its lock unchanged: refused when the inputs are
    // formed and before a send, naming the file.
    let archive = staging.join("sealed/core-a/0.1.0/archive.crate");
    let sealed_bytes = fs::read(&archive)?;
    fs::write(&archive, b"replaced after sealing")?;
    let e = upload_inputs(&r, &staging, "core-a", "0.1.0")
        .err()
        .ok_or("formed from a changed file")?;
    assert!(
        e.contains("archive.crate") && e.contains("differs from its seal"),
        "{e}"
    );
    let core = claim_write(
        &r,
        "upload-core",
        target("lab-registry", "core-a/0.1.0"),
        None,
        Digest::from_bytes(&sealed_bytes),
        Vec::new(),
    )?;
    let (category, words) = withheld(
        &staging,
        adapter.observe(&r, &upload("core"), &core, &moment())?,
    )?;
    assert_eq!(category, Category::PreparationFailed);
    assert!(words.contains("archive.crate"), "{words}");
    fs::write(&archive, &sealed_bytes)?;

    // A claim whose inputs are not the journaled seal is not sent, even with handles that
    // match the claim's own references.
    let forged_dir = dir.path().join("forged");
    fs::create_dir_all(&forged_dir)?;
    let archive_bytes = b"other archive".to_vec();
    let meta_bytes = br#"{"name":"fork-dep","vers":"0.1.0"}"#.to_vec();
    fs::write(forged_dir.join("archive"), &archive_bytes)?;
    fs::write(forged_dir.join("meta"), &meta_bytes)?;
    let mut forged = fork.clone();
    forged.intent.sealed = vec![
        Bytes::of(Key::parse("crates/fork-dep/0.1.0.crate")?, &archive_bytes),
        Bytes::of(
            Key::parse("crates/fork-dep/0.1.0.publish.json")?,
            &meta_bytes,
        ),
    ];
    let mut forged_files = vec![
        fs::File::open(forged_dir.join("archive"))?,
        fs::File::open(forged_dir.join("meta"))?,
    ];
    let e = adapter
        .send(&r, &upload("fork"), &forged, &mut forged_files)
        .err()
        .ok_or("sent other inputs")?;
    assert!(e.contains("is not the seal"), "{e}");
    assert_eq!(registry.count("PUT", UPLOADS), 1);
    println!(
        "SEALED_ONLY unsealed_round=not_sendable,not_sent changed_staged_archive=refused_naming_file forged_inputs=not_sent uploads=0"
    );
    drop(registry);
    Ok(())
}

#[test]
fn what_is_sent_is_what_was_checked() -> R {
    let dir = tempfile::tempdir()?;
    let staging_dir = standins::clean_staging()?;
    let crates = Crates::new(dir.path())?;
    let registry = Service::start("registry.py", &dir.path().join("registry"), &[])?;
    let binding = standins::binding(staging_dir.path(), &crates, &registry.url())?;
    let staging = binding.staging.clone();
    let mut native = NativeActivities::default();
    register(&mut native, binding)?;
    plant_upstream(&registry, &crates)?;
    let mut r = resolve_round(&["fork"])?;
    seal(&native, &mut r, "fork")?;
    let (claim, mut files) = upload_claim(&r, &staging, "fork", "fork-dep")?;
    let archive = staging.join("sealed/fork-dep/0.1.0/archive.crate");
    let sealed = fs::read(&archive)?;
    let meta = fs::read(staging.join("sealed/fork-dep/0.1.0/publish.json"))?;
    // After the send has checked the archive and before the request, the staged file (the one
    // the handed handle reads) is rewritten in place with other bytes of the same length.
    let path = archive.clone();
    super::BEFORE_REQUEST
        .lock()
        .map_err(|e| e.to_string())?
        .push((
            staging.clone(),
            Box::new(move || {
                let mut other = fs::read(&path).unwrap_or_default();
                for b in &mut other {
                    *b ^= 0x5a;
                }
                let _ = fs::OpenOptions::new()
                    .write(true)
                    .open(&path)
                    .and_then(|mut f| f.write_all(&other));
            }),
        ));
    let sent = native
        .get("crate.upload")?
        .send(&r, &upload("fork"), &claim, &mut files);
    super::BEFORE_REQUEST
        .lock()
        .map_err(|e| e.to_string())?
        .retain(|(s, _)| *s != staging);
    assert!(matches!(sent?, Sent::Accepted { .. }));
    let changed = fs::read(&archive)?;
    assert_eq!(changed.len(), sealed.len());
    assert_ne!(changed, sealed);
    // The registry received the sealed bytes, not the rewritten ones.
    assert_eq!(
        fs::read(dir.path().join("registry/bodies/1"))?,
        frame(&meta, &sealed)?
    );
    println!("SENT_AS_CHECKED rewritten_after_check=same_length,other_bytes received=sealed_frame");
    drop(registry);
    Ok(())
}

#[test]
fn a_clean_install_from_the_stand_in_registry() -> R {
    let dir = tempfile::tempdir()?;
    let staging_dir = standins::clean_staging()?;
    let crates = Crates::new(dir.path())?;
    let registry = Service::start("registry.py", &dir.path().join("registry"), &[])?;
    let binding = standins::binding(staging_dir.path(), &crates, &registry.url())?;
    let staging = binding.staging.clone();
    let mut native = NativeActivities::default();
    register(&mut native, binding)?;
    let mut r = chain_round()?;
    for (unit, _) in CHAIN {
        assert_eq!(seal(&native, &mut r, unit)?.outcome, Outcome::Read);
    }
    plant_upstream(&registry, &crates)?;
    let adapter = native.get("crate.upload")?;
    for (unit, name) in CHAIN {
        let (claim, mut files) = upload_claim(&r, &staging, unit, name)?;
        if unit == "fork" {
            // The exact version was at the registry before this round handed anything over.
            let sealed = staging.join(format!("sealed/{name}/0.1.0"));
            let planted = frame(
                &fs::read(sealed.join("publish.json"))?,
                &fs::read(sealed.join("archive.crate"))?,
            )?;
            assert_eq!(registry.http("PUT", UPLOADS, &planted)?.0, 200);
            let Readback::Observed(o) = adapter.observe(&r, &upload(unit), &claim, &moment())?
            else {
                return Err("the existing version is not shown".into());
            };
            assert_eq!(o.outcome, Outcome::Correspondence);
            o.check(&claim)?;
            continue;
        }
        let before = adapter.observe(&r, &upload(unit), &claim, &moment())?;
        assert!(
            matches!(before, Readback::Before { state: None, .. }),
            "{before:?}"
        );
        let sent = adapter.send(&r, &upload(unit), &claim, &mut files)?;
        assert!(matches!(sent, Sent::Accepted { .. }), "{sent:?}");
        // As the host does: the reading after the send sees the hand-over just made.
        let r = handed(&r, &claim);
        let Readback::Observed(o) = adapter.observe(&r, &upload(unit), &claim, &moment())? else {
            return Err("the uploaded version is not shown".into());
        };
        assert_eq!(o.outcome, Outcome::Applied);
        o.check(&claim)?;
    }
    assert_eq!(registry.count("PUT", UPLOADS), 5);
    install(&registry)?;
    println!("CLEAN_INSTALL existing_version=correspondence uploads=3 install=locked output=84");
    drop(registry);
    Ok(())
}

/// A version-pinned install with the packaged lock, in a fresh directory and cache.
fn install(registry: &Service) -> R {
    let fresh = tempfile::tempdir()?;
    let (cargo, rustc) = standins::toolchain()?;
    let out = Command::new(&cargo.path)
        .current_dir(fresh.path())
        .env_clear()
        .env("PATH", standins::search_path())
        .env("CARGO_HOME", fresh.path().join("home"))
        .env("CARGO_TARGET_DIR", fresh.path().join("target"))
        .env("CARGO_BUILD_BUILD_DIR", fresh.path().join("target/build"))
        .env("RUSTC", &rustc.path)
        .env("RUSTC_WRAPPER", "")
        .args(["--config", "source.crates-io.replace-with=\"lab\""])
        .arg("--config")
        .arg(format!(
            "source.lab.registry=\"sparse+{}/index/\"",
            registry.url()
        ))
        .args(["install", "--locked", "--root"])
        .arg(fresh.path().join("root"))
        .args(["cli-c", "--version", "=0.1.0"])
        .stdin(std::process::Stdio::null())
        .output()?;
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let run = Command::new(fresh.path().join("root/bin/cli-c")).output()?;
    assert_eq!(String::from_utf8(run.stdout)?, "84\n");
    Ok(())
}

#[test]
fn a_version_the_registry_reports_is_not_read_as_absent() -> R {
    let dir = tempfile::tempdir()?;
    let staging_dir = standins::clean_staging()?;
    let crates = Crates::new(dir.path())?;
    let registry = Service::start("registry.py", &dir.path().join("registry"), &[])?;
    let binding = standins::binding(staging_dir.path(), &crates, &registry.url())?;
    let staging = binding.staging.clone();
    let mut asks = NativeActivities::default();
    register(&mut asks, binding.clone())?;
    let mut different = binding.clone();
    different.registry.download.push_str("/elsewhere");
    let mut wrong = NativeActivities::default();
    register(&mut wrong, different)?;
    let mut index_only_binding = binding;
    index_only_binding.registry.version_api = false;
    let mut index_only = NativeActivities::default();
    register(&mut index_only, index_only_binding)?;
    let mut r = resolve_round(&["fork"])?;
    seal(&asks, &mut r, "fork")?;
    plant_upstream(&registry, &crates)?;
    let (claim, mut files) = upload_claim(&r, &staging, "fork", "fork-dep")?;
    let (asking, plain) = (asks.get("crate.upload")?, index_only.get("crate.upload")?);
    let mismatch = wrong
        .get("crate.upload")?
        .observe(&r, &upload("fork"), &claim, &moment())
        .err()
        .ok_or("accepted an index with another download location")?;
    assert!(
        mismatch.contains("does not name the bound download location"),
        "{mismatch}"
    );
    assert_eq!(registry.count("PUT", UPLOADS), 1);

    // The reply is lost and the index lags. A registry that answers for the version apart from
    // its index reports it: the reading could not be read, never absent.
    registry.control(
        "/_control/mode",
        &json!({"lag": true, "upload": "lose-reply-once"}),
    )?;
    assert!(matches!(
        asking.observe(&r, &upload("fork"), &claim, &moment())?,
        Readback::Before { state: None, .. }
    ));
    assert!(matches!(
        asking.send(&r, &upload("fork"), &claim, &mut files)?,
        Sent::Unknown
    ));
    let e = asking
        .observe(&r, &upload("fork"), &claim, &moment())
        .err()
        .ok_or("read as absent")?;
    assert!(e.contains("does not serve it yet"), "{e}");

    // Read from the index alone the version is absent, and the second upload of the same bytes,
    // declared harmless, is refused by the registry without change.
    let (again, mut files) = upload_claim(&r, &staging, "fork", "fork-dep")?;
    assert!(matches!(
        plain.observe(&r, &upload("fork"), &again, &moment())?,
        Readback::Before { state: None, .. }
    ));
    assert!(matches!(
        plain.send(&r, &upload("fork"), &again, &mut files)?,
        Sent::Unknown
    ));
    let first = fs::read(dir.path().join("registry/bodies/1"))?;
    let second = fs::read(dir.path().join("registry/bodies/2"))?;
    assert_eq!(first, second);
    registry.control("/_control/mode", &json!({"lag": false}))?;
    // The round records both hand-overs.
    let r = handed(&handed(&r, &claim), &again);
    let Readback::Observed(o) = plain.observe(&r, &upload("fork"), &again, &moment())? else {
        return Err("the version is not shown".into());
    };
    assert_eq!(o.outcome, Outcome::Applied);
    let (status, index) = registry.http("GET", "/index/fo/rk/fork-dep", b"")?;
    assert_eq!(
        (status, String::from_utf8_lossy(&index).lines().count()),
        (200, 1)
    );
    println!(
        "VERSION_API lagging_index_with_registry_answer=could_not_be_read index_only=absent second_upload=same_bytes,refused_unchanged settled=applied versions=1"
    );
    drop(registry);
    Ok(())
}

/// The registry's 429 with its stated wait: zero stays zero (the host then holds the upload),
/// and a positive wait is returned as stated. Then the reviewer's order of events: the first
/// upload refused before admission, another publisher uploads the sealed bytes, and the next
/// reading finds them. With only the refused upload on record they correspond, also for an
/// adapter registered anew (a restarted controller) and after a correction replaced the
/// revision that holds it; an upload that may have arrived attributes them.
#[test]
fn a_refused_upload_keeps_its_stated_wait_and_attributes_nothing() -> R {
    let dir = tempfile::tempdir()?;
    let staging_dir = standins::clean_staging()?;
    let crates = Crates::new(dir.path())?;
    let registry = Service::start("registry.py", &dir.path().join("registry"), &[])?;
    let binding = standins::binding(staging_dir.path(), &crates, &registry.url())?;
    let staging = binding.staging.clone();
    let mut native = NativeActivities::default();
    register(&mut native, binding.clone())?;
    let mut r = resolve_round(&["fork"])?;
    seal(&native, &mut r, "fork")?;
    plant_upstream(&registry, &crates)?;
    let adapter = native.get("crate.upload")?;
    for (seconds, wait) in [(0, 0), (3, 3000)] {
        registry.control(
            "/_control/mode",
            &json!({"upload": "429-once", "retry_after": seconds}),
        )?;
        let (claim, mut files) = upload_claim(&r, &staging, "fork", "fork-dep")?;
        match adapter.send(&r, &upload("fork"), &claim, &mut files)? {
            Sent::Refused { proof, wait_ms } => {
                assert!(proof.byte_len > 0);
                assert_eq!(wait_ms, wait);
            }
            other => return Err(format!("not refused: {other:?}").into()),
        }
    }
    // Another publisher uploads the sealed bytes after the refusal.
    let (claim, _) = upload_claim(&r, &staging, "fork", "fork-dep")?;
    let sealed = staging.join("sealed/fork-dep/0.1.0");
    let other = frame(
        &fs::read(sealed.join("publish.json"))?,
        &fs::read(sealed.join("archive.crate"))?,
    )?;
    assert_eq!(registry.http("PUT", UPLOADS, &other)?.0, 200);
    let mut anew = NativeActivities::default();
    register(&mut anew, binding)?;
    let restarted = anew.get("crate.upload")?;
    let outcome = |adapter: &dyn Adapter, r: &RoundCapture| -> R<Outcome> {
        let read = adapter.observe(r, &upload("fork"), &claim, &moment())?;
        let Readback::Observed(o) = read else {
            return Err(format!("the version is not shown: {read:?}").into());
        };
        o.check(&claim)?;
        Ok(o.outcome)
    };
    for refused in [true, false] {
        let expected = if refused {
            Outcome::Correspondence
        } else {
            Outcome::Applied
        };
        let on_step = handed_as(&r, &claim, refused);
        assert_eq!(outcome(adapter, &on_step)?, expected);
        assert_eq!(outcome(restarted, &on_step)?, expected);
        // The same hand-over in a revision a correction replaced.
        let mut corrected = on_step.clone();
        let step = corrected
            .steps
            .get_mut(&claim.intent.step)
            .ok_or("no step")?;
        let handed_over = std::mem::take(&mut step.handed_over);
        corrected.replaced.push(Replaced {
            in_flight: std::collections::BTreeSet::new(),
            head: corrected.head.clone(),
            sequence: corrected.sequence,
            step: claim.intent.step.clone(),
            claim: claim.clone(),
            outcome: Outcome::NotApplied,
            reason: None,
            at_ms: None,
            handed_over,
        });
        assert_eq!(outcome(restarted, &corrected)?, expected);
    }
    println!(
        "REFUSED_UPLOAD wait_zero=0 wait_stated=3000 refused_then_another_publisher=correspondence restart=correspondence correction=correspondence acknowledged=applied"
    );
    drop(registry);
    Ok(())
}

/// A value an index or a provider returns (a version, a checksum, a version or deployment
/// identifier) is joined to an address or passed as an argument only when it is a plain segment:
/// one that begins with a hyphen could be read as an option, and is refused, as is one that
/// begins with a dot; the same value without the leading character is taken.
#[test]
fn a_value_from_an_index_or_a_provider_that_begins_with_a_hyphen_is_refused() {
    use super::segment;
    for value in ["-o", "--output=/tmp/x", "-1.0.0", ".hidden"] {
        assert!(
            segment(value, "a value from the provider").is_err(),
            "{value}"
        );
    }
    for value in ["o", "output", "1.0.0", "v-1.0+build.7"] {
        assert_eq!(segment(value, "a value from the provider"), Ok(value));
    }
}
