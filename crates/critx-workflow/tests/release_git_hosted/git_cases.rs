//! Git kinds against real bare repositories. Every push request a destination receives is
//! counted by that destination's own hook; every send the host hands over is counted by the host.
use super::{
    host::{self, Counted, Fault, Prepared, Round, Step},
    support::{self, Lab},
    targets::{
        Adapter, Readback,
        git_adapter::{
            self as g, Binding, Environment, Git, Host, Identity, Kind, Listed, Mode, Projection,
            SourceBinding, Update,
        },
    },
};
use critx_state::release::{Claim, Outcome, Reading, Replaced};
use critx_wire::{Bytes, Digest};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
};

const SERVICE: &str = "lab-git";

/// The moment a direct reading is taken in: the git adapters decide nothing from it.
fn moment() -> super::targets::Moment {
    super::targets::Moment {
        purpose: super::targets::Purpose::Reconciliation,
        now_ms: 0,
        lease_until_ms: 0,
    }
}

fn with_host(lab: &Lab, dest: &Path) -> Binding {
    let mut b = lab.binding(None);
    b.hosts.insert(
        SERVICE.into(),
        Host {
            host: "git.example".into(),
            repository: "lab/atlas".into(),
            git: dest.display().to_string(),
        },
    );
    b
}
fn pins(lab: &Lab, commit: &str) -> Bytes {
    lab.put(
        "pins.json",
        json!({ "atlas": commit }).to_string().as_bytes(),
    )
}
fn seal(lab: &Lab, key: &str, body: &[u8]) -> (Bytes, PathBuf) {
    host::seal(&lab.path("custody"), key, body)
}
fn up(reference: &str, old: Option<&str>, new: Option<&str>) -> Update {
    Update {
        reference: reference.into(),
        old: old.map(str::to_owned),
        new: new.map(str::to_owned),
        peeled: None,
    }
}
fn values(updates: &[Update], new: bool) -> Vec<g::RefValue> {
    updates
        .iter()
        .map(|u| {
            (
                u.reference.clone(),
                if new { u.new.clone() } else { u.old.clone() },
            )
        })
        .collect()
}
/// What a resolver returns for a git write: the update record (with the replaced commits of a
/// replacement) and the bundle, and the frozen states the record implies.
fn prepared_with(
    lab: &Lab,
    updates: &[Update],
    replaced: &[String],
    bundle: Option<Vec<u8>>,
) -> Prepared {
    let record = json!({"format":g::UPDATE_FORMAT,"updates":updates,"replaced":replaced});
    let mut sealed = vec![seal(lab, "git/update.json", record.to_string().as_bytes())];
    if let Some(bundle) = bundle {
        sealed.push(seal(lab, "git/objects.bundle", &bundle));
    }
    Prepared {
        before: g::refs_state(&values(updates, false)),
        after: g::refs_digest(&values(updates, true)),
        sealed,
    }
}
fn prepared(lab: &Lab, updates: &[Update], bundle: Option<Vec<u8>>) -> Prepared {
    prepared_with(lab, updates, &[], bundle)
}
type Installed = BTreeMap<String, Arc<dyn Adapter>>;
type Counters = BTreeMap<String, Arc<Counted>>;
fn adapters(env: &Arc<Environment>, kinds: &[Kind]) -> (Installed, Counters) {
    let mut all: BTreeMap<String, Arc<dyn Adapter>> = BTreeMap::new();
    let mut counted = BTreeMap::new();
    for kind in kinds {
        let c = Counted::new(Arc::new(Git::new(*kind, env.clone())));
        all.insert(kind.name().into(), c.clone());
        counted.insert(kind.name().to_owned(), c);
    }
    (all, counted)
}
fn evidence_of(lab: &Lab, round: &Round, step: &str) -> Value {
    let observed = round.step(step).observed.as_ref().unwrap();
    lab.evidence_json(observed.evidence.first().unwrap())
}
/// Everything that identifies a repository's history: its refs and the objects it holds.
fn snapshot(repository: &Path) -> (String, String) {
    let d = repository.display().to_string();
    (
        support::git(&[
            "-C",
            &d,
            "for-each-ref",
            "--format=%(refname) %(objectname)",
        ]),
        support::git(&["-C", &d, "rev-list", "--all", "--objects"]),
    )
}
fn fetch_into(dest: &Path, from: &Path, refspecs: &[&str]) {
    let mut args = vec![
        format!("--git-dir={}", dest.display()),
        "fetch".to_owned(),
        "--quiet".to_owned(),
        from.display().to_string(),
    ];
    args.extend(refspecs.iter().map(|r| (*r).to_owned()));
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    support::git(&args);
}
fn step(id: &'static str, kind: Kind, target: Option<&str>) -> Step {
    Step {
        id,
        kind: kind.name(),
        needs: &[],
        target: target.map(|c| host::target(SERVICE, c)),
        params: host::source(kind.name(), "atlas"),
    }
}

// ---------------------------------------------------------------------------------------------
// history.project and history.scan

struct ScanLab {
    lab: Lab,
    env: Arc<Environment>,
    commits: Vec<String>,
    work: PathBuf,
    listed: PathBuf,
}
fn scan_lab(
    files: &[&[(&str, Option<&str>)]],
    patterns: &Value,
    projected: &str,
    list: Option<&str>,
) -> ScanLab {
    let lab = Lab::new();
    let work = lab.path("source");
    let commits = support::repository(&work, files);
    let dest = support::bare(&lab, "dest.git");
    let listed = lab.path("operator/scan.json");
    fs::create_dir_all(listed.parent().unwrap()).unwrap();
    let body = json!({"format":"critx.scan-list/1","forbidden":patterns}).to_string();
    fs::write(&listed, &body).unwrap();
    let mut b = with_host(&lab, &dest);
    b.sources.insert(
        "atlas".into(),
        SourceBinding {
            service: None,
            repository: Some(work.clone()),
            projection: Some(Projection {
                mode: Mode::Replace,
                reference: projected.into(),
                remove: vec![],
                identity: None,
            }),
            scan: Some(Listed {
                path: listed.clone(),
                sha256: list.map_or_else(|| support::sha256_file(&listed), str::to_owned),
            }),
        },
    );
    let env = lab.environment_with(b);
    ScanLab {
        lab,
        env,
        commits,
        work,
        listed,
    }
}
fn token_lab(list: Option<&str>) -> ScanLab {
    scan_lab(
        &[
            &[
                ("README", Some("atlas\n")),
                ("config/secret.txt", Some("token=TOKEN-1234\n")),
            ],
            &[("config/secret.txt", None), ("README", Some("atlas 1.4\n"))],
        ],
        &json!([{"id":"lab-token","text":"TOKEN-1234"}]),
        "refs/heads/main",
        list,
    )
}
fn scan_round(
    lab: &Lab,
    env: &Arc<Environment>,
    pinned: &str,
    projected: &str,
) -> (Round, Counters) {
    let (all, counted) = adapters(env, &[Kind::Project, Kind::Scan, Kind::Push]);
    let mut push = step("push", Kind::Push, Some("refs/heads/main"));
    push.needs = &["scan"];
    let mut scan = step("scan", Kind::Scan, None);
    scan.needs = &["project"];
    let mut round = Round::new(
        "scan",
        vec![step("project", Kind::Project, None), scan, push],
        all,
        pins(lab, pinned),
    );
    let (expected, store) = g::projection(env, &round.r, "atlas").unwrap();
    round.prepare(
        "project",
        Prepared {
            before: None,
            after: expected,
            sealed: vec![],
        },
    );
    round.prepare(
        "scan",
        Prepared {
            before: None,
            after: Digest::from_bytes(b"scan"),
            sealed: vec![],
        },
    );
    let tip = support::git(&[
        &format!("--git-dir={}", store.display()),
        "rev-parse",
        projected,
    ]);
    let updates = [up("refs/heads/main", None, Some(&tip))];
    let objects = support::bundle(lab, &store, &[projected]);
    round.prepare("push", prepared(lab, &updates, Some(objects)));
    round.answer(&["push"], true);
    (round, counted)
}

#[test]
fn a_forbidden_file_deleted_at_the_tip_holds_exposure_and_nothing_is_sent() {
    let ScanLab {
        lab,
        env,
        commits,
        work,
        ..
    } = token_lab(None);
    let original = snapshot(&work);
    let (mut round, counted) = scan_round(&lab, &env, commits.get(1).unwrap(), "refs/heads/main");
    round.work();
    assert_eq!(round.outcome("project"), Some(Outcome::Read));
    assert_eq!(round.outcome("scan"), Some(Outcome::Failed));
    // Exposure is held: the push is never claimed and nothing reaches the destination.
    assert_eq!(round.outcome("push"), None);
    assert_eq!(counted.get("git.push").unwrap().sends(), 0);
    assert_eq!(support::arrivals(&lab, "dest.git"), 0);
    let report = evidence_of(&lab, &round, "scan");
    assert_eq!(report.get("exposure").unwrap(), "held");
    let hits = report.get("hits").unwrap().as_array().unwrap();
    assert_eq!(hits.len(), 1, "{report}");
    let hit = hits.first().unwrap();
    // The report names the commit that added the deleted file, its path (which itself holds no
    // forbidden text) and the pattern, never the forbidden text.
    assert_eq!(hit.get("found_in").unwrap(), "blob");
    assert_eq!(hit.get("path").unwrap(), "config/secret.txt");
    assert_eq!(
        hit.get("commit").unwrap(),
        commits.first().unwrap().as_str()
    );
    assert_eq!(hit.get("pattern").unwrap(), "lab-token");
    assert!(!report.to_string().contains("TOKEN-1234"));
    assert!(!lab.evidence_contains("TOKEN-1234"));
    // The remedy says what the operator changes, and claims nothing about a review.
    let remedy = report.get("remedy").unwrap().as_str().unwrap();
    assert!(
        remedy.contains("remove each named object") && remedy.contains("scan again"),
        "{remedy}"
    );
    assert!(!remedy.contains("review"), "{remedy}");
    // Discarding the scratch store changes no original.
    fs::remove_dir_all(lab.path("scratch")).unwrap();
    assert_eq!(snapshot(&work), original);
}

#[test]
fn forbidden_text_in_names_is_found_and_never_repeated() {
    // In a file name, across two path components, and in the projected ref's name.
    let ScanLab {
        lab, env, commits, ..
    } = scan_lab(
        &[&[
            ("README", Some("atlas\n")),
            ("keys/TOKEN-1234.txt", Some("TOKEN-1234\n")),
            ("secret-dir/key.pem", Some("benign\n")),
        ]],
        &json!([{"id":"token","text":"TOKEN-1234"},{"id":"dir-key","text":"secret-dir/key"}]),
        "refs/heads/release-TOKEN-1234",
        None,
    );
    let (mut round, _) = scan_round(
        &lab,
        &env,
        commits.first().unwrap(),
        "refs/heads/release-TOKEN-1234",
    );
    round.work();
    assert_eq!(round.outcome("scan"), Some(Outcome::Failed));
    let report = evidence_of(&lab, &round, "scan");
    let hits = report.get("hits").unwrap().as_array().unwrap();
    let found = |pattern: &str, found_in: &str| {
        hits.iter()
            .filter(|h| {
                h.get("pattern").unwrap() == pattern && h.get("found_in").unwrap() == found_in
            })
            .count()
    };
    assert_eq!(found("token", "path"), 1, "{report}");
    assert_eq!(found("dir-key", "path"), 1, "{report}");
    assert_eq!(found("token", "ref"), 1, "{report}");
    assert_eq!(found("token", "blob"), 1, "{report}");
    for hit in hits {
        match hit.get("found_in").unwrap().as_str().unwrap() {
            // A name with a hit appears as its SHA-256, with the tree and position or the ref's
            // position that locate it.
            "path" => {
                assert!(hit.get("name_sha256").is_some() && hit.get("position").is_some());
                assert!(hit.get("path").is_none() && hit.get("commit").is_some());
            }
            "ref" => assert!(hit.get("name_sha256").is_some() && hit.get("position").is_some()),
            // The blob's own path has a hit, so the blob names it by its SHA-256 only.
            "blob" => assert!(hit.get("path").is_none() && hit.get("name_sha256").is_some()),
            other => assert_eq!(other, "", "{hit}"),
        }
    }
    let file_name = support::sha256_text("keys/TOKEN-1234.txt");
    assert!(report.to_string().contains(&file_name));
    for text in ["TOKEN-1234", "secret-dir/key"] {
        assert!(!report.to_string().contains(text), "{text}");
        assert!(!lab.evidence_contains(text), "{text}");
    }
}

#[test]
fn a_missing_scan_list_holds_exposure_and_says_how_to_restore_it() {
    let ScanLab {
        lab,
        env,
        commits,
        listed,
        ..
    } = token_lab(None);
    let trusted = support::sha256_file(&listed);
    fs::remove_file(&listed).unwrap();
    let (mut round, counted) = scan_round(&lab, &env, commits.get(1).unwrap(), "refs/heads/main");
    round.work();
    assert_eq!(round.outcome("scan"), Some(Outcome::Missing));
    assert_eq!(round.outcome("push"), None);
    assert_eq!(counted.get("git.push").unwrap().sends(), 0);
    assert_eq!(support::arrivals(&lab, "dest.git"), 0);
    let report = evidence_of(&lab, &round, "scan");
    assert_eq!(report.get("list").unwrap(), "missing");
    let remedy = report.get("remedy").unwrap().as_str().unwrap();
    assert!(
        remedy.contains("restore the trusted scan list") && remedy.contains(&trusted),
        "{remedy}"
    );
    // A list with other bytes than the bound digest is missing too.
    let ScanLab {
        lab, env, commits, ..
    } = token_lab(Some(&"0".repeat(64)));
    let (mut round, _) = scan_round(&lab, &env, commits.get(1).unwrap(), "refs/heads/main");
    round.work();
    assert_eq!(round.outcome("scan"), Some(Outcome::Missing));
}

#[test]
fn a_projection_is_a_reproducible_parentless_root_in_an_independent_store() {
    let lab = Lab::new();
    let work = lab.path("source");
    let commits = support::repository(
        &work,
        &[
            &[("README", Some("one\n"))],
            &[("README", Some("two\n")), ("bin/run", Some("#!/bin/sh\n"))],
        ],
    );
    let original = snapshot(&work);
    let mut b = lab.binding(None);
    b.sources.insert(
        "atlas".into(),
        SourceBinding {
            service: None,
            repository: Some(work.clone()),
            projection: Some(Projection {
                mode: Mode::Root,
                reference: "refs/heads/main".into(),
                remove: vec!["bin".into()],
                identity: Some(Identity {
                    name: "Atlas".into(),
                    email: "release@example.invalid".into(),
                    date: "2026-12-01T00:00:00Z".into(),
                    message: "Atlas 1.4.0".into(),
                }),
            }),
            scan: None,
        },
    );
    // The binding as the operator writes it, read back from its file.
    let file = lab.path("operator/transports.json");
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(&file, serde_json::to_vec(&b).unwrap()).unwrap();
    let env =
        Arc::new(Environment::load(&file, Arc::new(g::Directory(lab.path("custody")))).unwrap());
    let pinned = commits.get(1).unwrap();
    let (all, _) = adapters(&env, &[Kind::Project]);
    let steps = || vec![step("project", Kind::Project, None)];
    let mut round = Round::new("root", steps(), all.clone(), pins(&lab, pinned));
    let (first, store) = g::projection(&env, &round.r, "atlas").unwrap();
    let (again, _) = g::projection(&env, &round.r, "atlas").unwrap();
    assert_eq!(first, again);
    round.prepare(
        "project",
        Prepared {
            before: None,
            after: first.clone(),
            sealed: vec![],
        },
    );
    round.work();
    assert_eq!(round.outcome("project"), Some(Outcome::Read));
    let inventory = evidence_of(&lab, &round, "project");
    let commits_seen = inventory.get("commits").unwrap().as_array().unwrap();
    assert_eq!(commits_seen.len(), 1);
    let root = commits_seen.first().unwrap().as_array().unwrap();
    assert_eq!(
        root.get(2).unwrap().as_array().unwrap().len(),
        0,
        "a root has no parents"
    );
    // Paths appear as their SHA-256: README is there, bin is not.
    let tree = inventory.get("tree").unwrap().to_string();
    assert!(tree.contains(&support::sha256_text("README")), "{tree}");
    assert!(!tree.contains(&support::sha256_text("bin")), "{tree}");
    // The store holds every object it needs and borrows none from the source.
    assert!(!store.join("objects/info/alternates").exists());
    support::git(&[
        &format!("--git-dir={}", store.display()),
        "fsck",
        "--strict",
        "--no-dangling",
    ]);
    // Another expected inventory fails the projection.
    let mut other = Round::new("root-other", steps(), all, pins(&lab, pinned));
    other.prepare(
        "project",
        Prepared {
            before: None,
            after: Digest::from_bytes(b"other"),
            sealed: vec![],
        },
    );
    other.work();
    assert_eq!(other.outcome("project"), Some(Outcome::Failed));
    fs::remove_dir_all(lab.path("scratch")).unwrap();
    assert_eq!(snapshot(&work), original);
}

// ---------------------------------------------------------------------------------------------
// history.replace

/// A destination whose history the projection replaces (the secret removed from the first
/// commit on): `refs` names each destination ref and the index of the commit it holds.
struct ReplaceLab {
    lab: Lab,
    env: Arc<Environment>,
    dest: PathBuf,
    old: Vec<String>,
    new: Vec<String>,
    store: PathBuf,
}
fn replace_lab(commits: usize, refs: &[(&str, usize)]) -> ReplaceLab {
    let lab = Lab::new();
    let work = lab.path("source");
    let mut files: Vec<Vec<(&str, Option<&str>)>> = vec![vec![
        ("README", Some("atlas\n")),
        ("secret.txt", Some("TOKEN-1234\n")),
    ]];
    let texts = ["atlas 1\n", "atlas 2\n", "atlas 3\n"];
    for text in texts.iter().take(commits - 1) {
        files.push(vec![("README", Some(*text))]);
    }
    let files: Vec<&[(&str, Option<&str>)]> = files.iter().map(Vec::as_slice).collect();
    let old = support::repository(&work, &files);
    let d = work.display().to_string();
    let dest = support::bare(&lab, "dest.git");
    for (name, index) in refs {
        support::git(&[
            "-C",
            &d,
            "branch",
            "--force",
            "staged",
            old.get(*index).unwrap(),
        ]);
        fetch_into(&dest, &work, &[&format!("+refs/heads/staged:{name}")]);
    }
    let mut b = with_host(&lab, &dest);
    b.sources.insert(
        "atlas".into(),
        SourceBinding {
            service: None,
            repository: Some(work.clone()),
            projection: Some(Projection {
                mode: Mode::Replace,
                reference: "refs/heads/main".into(),
                remove: vec!["secret.txt".into()],
                identity: None,
            }),
            scan: None,
        },
    );
    let env = lab.environment_with(b);
    let probe = Round::new(
        "probe",
        vec![],
        BTreeMap::new(),
        pins(&lab, old.last().unwrap()),
    );
    let (_, store) = g::projection(&env, &probe.r, "atlas").unwrap();
    let gd = format!("--git-dir={}", store.display());
    let mut new: Vec<String> = support::git(&[&gd, "rev-list", "--reverse", "refs/heads/main"])
        .lines()
        .map(str::to_owned)
        .collect();
    new.truncate(old.len());
    // The replacement keeps the history's shape and drops the file.
    assert_ne!(new.first(), old.first());
    assert!(
        !support::git(&[&gd, "ls-tree", "-r", "--name-only", new.first().unwrap()])
            .contains("secret")
    );
    ReplaceLab {
        lab,
        env,
        dest,
        old,
        new,
        store,
    }
}
fn replace_round(
    t: &ReplaceLab,
    name: &str,
    updates: &[Update],
    replaced: &[String],
) -> (Round, Arc<Counted>) {
    let (all, counted) = adapters(&t.env, &[Kind::Replace]);
    let coordinate: Vec<&str> = updates.iter().map(|u| u.reference.as_str()).collect();
    let mut round = Round::new(
        name,
        vec![step("replace", Kind::Replace, Some(&coordinate.join(" ")))],
        all,
        pins(&t.lab, "1".repeat(40).as_str()),
    );
    let objects = support::bundle(&t.lab, &t.store, &["refs/heads/main"]);
    round.prepare(
        "replace",
        prepared_with(&t.lab, updates, replaced, Some(objects)),
    );
    round.answer(&["replace"], true);
    (round, counted.get("history.replace").unwrap().clone())
}
fn two_refs(t: &ReplaceLab) -> [Update; 2] {
    [
        up(
            "refs/heads/legacy",
            t.old.first().map(String::as_str),
            t.new.first().map(String::as_str),
        ),
        up(
            "refs/heads/main",
            t.old.get(1).map(String::as_str),
            t.new.get(1).map(String::as_str),
        ),
    ]
}

#[test]
fn a_leased_replacement_of_two_refs_is_atomic_and_leaves_no_ref_reaching_the_old_objects() {
    let t = replace_lab(2, &[("refs/heads/legacy", 0), ("refs/heads/main", 1)]);
    let updates = two_refs(&t);
    let (mut round, counted) = replace_round(&t, "replace", &updates, &t.old);
    round.work();
    assert_eq!(round.outcome("replace"), Some(Outcome::Applied));
    assert_eq!(counted.sends(), 1);
    assert_eq!(support::arrivals(&t.lab, "dest.git"), 1);
    let refs = support::refs(&t.dest);
    assert_eq!(refs.get("refs/heads/main"), t.new.get(1));
    assert_eq!(refs.get("refs/heads/legacy"), t.new.first());
    let reachable = support::git(&[
        &format!("--git-dir={}", t.dest.display()),
        "rev-list",
        "--all",
    ]);
    assert!(
        t.old.iter().all(|c| !reachable.contains(c.as_str())),
        "{reachable}"
    );
    let verification = lab_evidence(&t.lab, &round, "replace", 1);
    assert!(
        verification.to_string().contains("replaced commits"),
        "{verification}"
    );
}
fn lab_evidence(lab: &Lab, round: &Round, step: &str, n: usize) -> Value {
    lab.evidence_json(
        round
            .step(step)
            .observed
            .as_ref()
            .unwrap()
            .evidence
            .get(n)
            .unwrap(),
    )
}

#[test]
fn a_retained_ref_at_an_older_replaced_commit_keeps_the_replacement_unsettled() {
    // Three commits; `keep` holds the first, which only the old-to-new map names.
    let t = replace_lab(
        3,
        &[
            ("refs/heads/keep", 0),
            ("refs/heads/legacy", 1),
            ("refs/heads/main", 2),
        ],
    );
    let updates = [
        up(
            "refs/heads/legacy",
            t.old.get(1).map(String::as_str),
            t.new.get(1).map(String::as_str),
        ),
        up(
            "refs/heads/main",
            t.old.get(2).map(String::as_str),
            t.new.get(2).map(String::as_str),
        ),
    ];
    let (mut round, counted) = replace_round(&t, "keep", &updates, &t.old);
    round.work();
    assert_eq!(counted.sends(), 1);
    // The refs hold the new commits, yet a fetched ref still reaches a replaced commit: the
    // reading names it and the write is not applied.
    let refs = support::refs(&t.dest);
    assert_eq!(refs.get("refs/heads/main"), t.new.get(2));
    assert_eq!(round.outcome("replace"), Some(Outcome::Uncertain));
    let held = round.r.held.get("replace").unwrap();
    assert!(
        !held.releasable && held.unreadable_at_ms.is_some(),
        "{held:?}"
    );
    let claim = round.step("replace").claim.clone().unwrap();
    let git = Git::new(Kind::Replace, t.env.clone());
    let refused = git
        .observe(
            &round.r,
            &host::source("history.replace", "atlas"),
            &claim,
            &moment(),
        )
        .unwrap_err();
    assert!(
        refused.contains("refs/heads/keep") && refused.contains(t.old.first().unwrap().as_str()),
        "{refused}"
    );
}

#[test]
fn a_stale_lease_changes_neither_ref_and_the_journal_records_the_refusal() {
    let t = replace_lab(2, &[("refs/heads/legacy", 0), ("refs/heads/main", 1)]);
    let updates = two_refs(&t);
    let (mut round, counted) = replace_round(&t, "stale", &updates, &t.old);
    // A third party moves `legacy` after the delivery's reading and before the push.
    let dest = t.dest.clone();
    let moved = t.old.get(1).unwrap().clone();
    counted.meanwhile(Box::new(move || {
        support::set_ref(&dest, "refs/heads/legacy", &moved);
    }));
    let claim = round.claim("replace").unwrap();
    round.deliver(&claim);
    assert_eq!(counted.sends(), 1);
    assert_eq!(round.outcome("replace"), Some(Outcome::NotApplied));
    let observed = round.step("replace").observed.clone().unwrap();
    assert!(observed.retry_after_ms.unwrap() > claim.claimed_at_ms);
    let proof = t.lab.evidence_json(observed.evidence.first().unwrap());
    assert!(proof.to_string().contains("stale info"), "{proof}");
    let refs = support::refs(&t.dest);
    assert_eq!(refs.get("refs/heads/main"), t.old.get(1));
    assert_eq!(refs.get("refs/heads/legacy"), t.old.get(1));
    assert_eq!(support::arrivals(&t.lab, "dest.git"), 0);
}

#[test]
fn no_kind_moves_a_tag() {
    // A lightweight tag beside main, both at the first commit; a replacement sealed to move the
    // tag with a current lease, as well as main.
    let t = replace_lab(2, &[("refs/heads/main", 0), ("refs/tags/v1", 0)]);
    let first = t.old.first().map(String::as_str);
    let updates = [
        up("refs/heads/main", first, t.new.get(1).map(String::as_str)),
        up("refs/tags/v1", first, t.new.get(1).map(String::as_str)),
    ];
    let (mut round, counted) = replace_round(&t, "tag-move", &updates, &t.old);
    round.work();
    assert_eq!(round.outcome("replace"), Some(Outcome::NotRun));
    assert_eq!(counted.sends(), 0);
    assert_eq!(support::arrivals(&t.lab, "dest.git"), 0);
    let refs = support::refs(&t.dest);
    assert_eq!(refs.get("refs/tags/v1").map(String::as_str), first);
    assert_eq!(refs.get("refs/heads/main").map(String::as_str), first);
    let claim = round.step("replace").claim.clone().unwrap();
    let git = Git::new(Kind::Replace, t.env.clone());
    let refused = git
        .observe(
            &round.r,
            &host::source("history.replace", "atlas"),
            &claim,
            &moment(),
        )
        .unwrap_err();
    assert!(refused.contains("does not write"), "{refused}");
    // git.push cannot name a tag at all.
    let mut push = Round::new(
        "push-tag",
        vec![step("push", Kind::Push, Some("refs/tags/v1"))],
        adapters(&t.env, &[Kind::Push]).0,
        pins(&t.lab, &"1".repeat(40)),
    );
    push.prepare(
        "push",
        prepared(
            &t.lab,
            &[up("refs/tags/v1", first, t.new.get(1).map(String::as_str))],
            None,
        ),
    );
    push.answer(&["push"], true);
    let claim = push.claim("push").unwrap();
    let refused = Git::new(Kind::Push, t.env.clone())
        .observe(
            &push.r,
            &host::source("git.push", "atlas"),
            &claim,
            &moment(),
        )
        .unwrap_err();
    assert!(refused.contains("does not write"), "{refused}");
}

#[test]
fn a_leased_push_of_an_unrelated_projection_starts_no_push() {
    let t = replace_lab(2, &[("refs/heads/main", 0)]);
    let (all, counts) = adapters(&t.env, &[Kind::Push]);
    let mut round = Round::new(
        "divergent",
        vec![step("push", Kind::Push, Some("refs/heads/main"))],
        all,
        pins(&t.lab, t.new.last().unwrap()),
    );
    let update = up(
        "refs/heads/main",
        t.old.first().map(String::as_str),
        t.new.last().map(String::as_str),
    );
    let objects = support::bundle(&t.lab, &t.store, &["refs/heads/main"]);
    round.prepare("push", prepared(&t.lab, &[update], Some(objects)));
    round.answer(&["push"], true);
    round.work();
    assert_eq!(round.outcome("push"), Some(Outcome::NotRun));
    assert_eq!(counts.get("git.push").unwrap().sends(), 0);
    assert_eq!(support::refs(&t.dest).get("refs/heads/main"), t.old.first());
}

// ---------------------------------------------------------------------------------------------
// git.push: a lost reply, a held write, the owner's release, and the reading itself

struct PushLab {
    lab: Lab,
    work: PathBuf,
    dest: PathBuf,
    round: Round,
    push: Arc<Counted>,
    old: String,
    new: String,
    third: String,
}
fn push_lab(name: &str) -> PushLab {
    let lab = Lab::new();
    let work = lab.path("source");
    let commits = support::repository(
        &work,
        &[&[("README", Some("one\n"))], &[("README", Some("two\n"))]],
    );
    let d = work.display().to_string();
    support::git(&["-C", &d, "branch", "base", commits.first().unwrap()]);
    support::git(&["-C", &d, "branch", "elsewhere", commits.first().unwrap()]);
    support::git(&["-C", &d, "checkout", "--quiet", "elsewhere"]);
    fs::write(work.join("OTHER"), "someone else\n").unwrap();
    support::git(&["-C", &d, "add", "OTHER"]);
    support::git(&["-C", &d, "commit", "--quiet", "-m", "elsewhere"]);
    let third = support::git(&["-C", &d, "rev-parse", "HEAD"]);
    support::git(&["-C", &d, "checkout", "--quiet", "main"]);
    let dest = support::bare(&lab, "dest.git");
    fetch_into(
        &dest,
        &work,
        &[
            "refs/heads/base:refs/heads/main",
            "refs/heads/elsewhere:refs/heads/elsewhere",
        ],
    );
    let env = lab.environment_with(with_host(&lab, &dest));
    let (all, counted) = adapters(&env, &[Kind::Push]);
    let mut round = Round::new(
        name,
        vec![step("push", Kind::Push, Some("refs/heads/main"))],
        all,
        pins(&lab, commits.get(1).unwrap()),
    );
    let updates = [up(
        "refs/heads/main",
        commits.first().map(String::as_str),
        commits.get(1).map(String::as_str),
    )];
    round.prepare(
        "push",
        prepared(
            &lab,
            &updates,
            Some(support::bundle(&lab, &work, &["refs/heads/main"])),
        ),
    );
    round.answer(&["push"], true);
    PushLab {
        lab,
        work,
        dest,
        round,
        push: counted.get("git.push").unwrap().clone(),
        old: commits.first().unwrap().clone(),
        new: commits.get(1).unwrap().clone(),
        third,
    }
}

#[test]
fn an_already_present_following_push_must_be_scanned_and_keep_the_delivered_history() {
    let mut t = push_lab("earlier");
    t.round.work();
    assert_eq!(t.round.outcome("push"), Some(Outcome::Applied));
    let prior = t.round.retired();

    let mut binding = with_host(&t.lab, &t.dest);
    let list = t.lab.path("scan.json");
    fs::write(
        &list,
        r#"{"format":"critx.scan-list/1","forbidden":[{"id":"fixture","text":"never-present"}]}"#,
    )
    .unwrap();
    binding.sources.insert(
        "atlas".into(),
        SourceBinding {
            repository: Some(t.work.clone()),
            projection: Some(Projection {
                mode: Mode::Forward,
                reference: "refs/heads/main".into(),
                remove: vec![],
                identity: None,
            }),
            scan: Some(Listed {
                sha256: support::sha256_file(&list),
                path: list,
            }),
            ..SourceBinding::default()
        },
    );
    let env = t.lab.environment_with(binding);
    for (name, scanned, present, refusal) in [
        (
            "diverged",
            &t.third,
            &t.third,
            Some("diverged from the delivered history"),
        ),
        ("unscanned", &t.old, &t.new, Some("not the scanned tip")),
        ("consistent", &t.new, &t.new, None),
    ] {
        // A separate actor placed the new value before preparation. The judged update is
        // still a creation (old: null), but the resolver freezes before == after.
        support::set_ref(&t.dest, "refs/heads/main", present);
        let (all, counted) = adapters(&env, &[Kind::Scan, Kind::Push]);
        let mut push = step("push", Kind::Push, Some("refs/heads/main"));
        push.needs = &["scan"];
        let mut round = Round::new_linked(
            name,
            vec![step("scan", Kind::Scan, None), push],
            all,
            pins(&t.lab, scanned),
            Some(prior.clone()),
        );
        g::projection(&env, &round.r, "atlas").unwrap();
        round.prepare(
            "scan",
            Prepared {
                before: None,
                after: Digest::from_bytes(b"scan"),
                sealed: vec![],
            },
        );
        round.work();
        assert_eq!(round.outcome("scan"), Some(Outcome::Read));
        assert_eq!(
            evidence_of(&t.lab, &round, "scan").get("tip"),
            Some(&json!(scanned))
        );

        let mut frozen = prepared(&t.lab, &[up("refs/heads/main", None, Some(present))], None);
        frozen.before = Some(frozen.after.clone());
        round.prepare("push", frozen);
        round.answer(&["push"], true);
        let claim = round.claim("push").unwrap();
        if let Some(refusal) = refusal {
            let read = Git::new(Kind::Push, env.clone()).observe(
                &round.r,
                &host::source("git.push", "atlas"),
                &claim,
                &moment(),
            );
            assert!(
                matches!(read, Err(message) if message.contains(refusal)),
                "{name}"
            );
        }
        round.deliver(&claim);
        if refusal.is_some() {
            assert!(
                !round.outcome("push").is_some_and(Outcome::satisfies),
                "{name}"
            );
        } else {
            assert_eq!(round.outcome("push"), Some(Outcome::Correspondence));
        }
        assert_eq!(counted.get("git.push").unwrap().sends(), 0, "{name}");
    }
}

#[test]
fn a_push_whose_reply_is_lost_after_acceptance_settles_applied_without_a_second_send() {
    let mut t = push_lab("lost-accepted");
    t.push.fault(Fault::LostReply);
    t.round.work();
    assert_eq!(t.round.outcome("push"), Some(Outcome::Uncertain));
    assert_eq!(
        (t.push.sends(), support::arrivals(&t.lab, "dest.git")),
        (1, 1)
    );
    // Resume while the lease runs: nothing is read or sent.
    t.round.reconcile();
    t.round.work();
    assert_eq!(t.push.sends(), 1);
    // After the lease the destination settles it.
    t.round.past_leases();
    t.round.reconcile();
    assert_eq!(t.round.outcome("push"), Some(Outcome::Applied));
    let observed = t.round.step("push").observed.clone().unwrap();
    assert_eq!(
        observed.correlation,
        t.round
            .step("push")
            .claim
            .as_ref()
            .unwrap()
            .intent
            .effect
            .to_string()
    );
    t.round.work();
    assert_eq!(
        (t.push.sends(), support::arrivals(&t.lab, "dest.git")),
        (1, 1)
    );
    assert!(t.round.r.held.is_empty());
}

#[test]
fn a_push_that_never_arrived_is_held_and_sent_once_more_only_on_the_owners_release() {
    let mut t = push_lab("lost-dropped");
    t.push.fault(Fault::Dropped);
    t.round.work();
    assert_eq!(t.round.outcome("push"), Some(Outcome::Uncertain));
    let held = t.round.r.held.get("push").unwrap().clone();
    // The reading shows the expected old object, the write's precondition: releasable.
    assert!(held.releasable, "{held:?}");
    let precondition = t
        .round
        .step("push")
        .claim
        .as_ref()
        .unwrap()
        .intent
        .before
        .clone();
    assert!(
        matches!(&held.last_read, Some(Reading::Present { digest, .. }) if Some(digest) == precondition.as_ref())
    );
    assert_eq!(
        (t.push.sends(), support::arrivals(&t.lab, "dest.git")),
        (1, 0)
    );
    // Resume sends nothing, during the lease and after it.
    t.round.reconcile();
    t.round.work();
    t.round.past_leases();
    t.round.reconcile();
    t.round.work();
    assert_eq!(t.push.sends(), 1);
    assert!(t.round.r.held.get("push").unwrap().releasable);
    // The owner's release: exactly one new send, after a fresh reading of the old object.
    t.round.answer(&["push"], true);
    assert!(t.round.step("push").released.is_some());
    let reads = t.push.reads();
    t.round.work();
    assert_eq!(t.round.outcome("push"), Some(Outcome::Applied));
    assert_eq!(t.round.step("push").attempts, 2);
    assert_eq!(
        (t.push.sends(), support::arrivals(&t.lab, "dest.git")),
        (2, 1)
    );
    assert_eq!(
        t.push.reads(),
        reads + 2,
        "one reading before the send and one after it"
    );
    assert_eq!(support::refs(&t.dest).get("refs/heads/main"), Some(&t.new));
    t.round.work();
    assert_eq!(t.push.sends(), 2);
}

/// The first push refused before admission (a third party moved the branch between the reading
/// and the push), then another writer installs the intended commit: the second attempt finds it
/// and reads it as correspondence, never as this round's push. `restart`: the controller
/// restarts before that reading, from the journal alone.
fn refused_then_installed(name: &str, restart: bool) -> (PushLab, Claim) {
    let mut t = push_lab(name);
    let (dest, third) = (t.dest.clone(), t.third.clone());
    t.push.meanwhile(Box::new(move || {
        support::set_ref(&dest, "refs/heads/main", &third);
    }));
    let first = t.round.claim("push").unwrap();
    t.round.deliver(&first);
    assert_eq!(t.round.outcome("push"), Some(Outcome::NotApplied));
    assert!(
        t.round
            .step("push")
            .handed_over
            .get(&first.fence)
            .is_some_and(|h| h.refused)
    );
    fetch_into(&t.dest, &t.work, &["refs/heads/main:refs/heads/installed"]);
    support::set_ref(&t.dest, "refs/heads/main", &t.new);
    if restart {
        let fresh = Counted::new(Arc::new(Git::new(Kind::Push, lab_env(&t))));
        t.round.restart("git.push", fresh.clone());
        t.push = fresh;
    }
    t.round.now = t.round.step("push").wait_until_ms.unwrap() + 1;
    let second = t.round.claim("push").unwrap();
    assert_eq!(second.attempt, 2);
    (t, second)
}

#[test]
fn a_push_refused_before_admission_attributes_nothing_also_after_a_restart_or_a_correction() {
    for restart in [false, true] {
        let (mut t, second) = refused_then_installed(&format!("refused-{restart}"), restart);
        t.round.deliver(&second);
        assert_eq!(t.round.outcome("push"), Some(Outcome::Correspondence));
        assert_eq!(support::arrivals(&t.lab, "dest.git"), 0);
    }
    // A correction replaced the revision that holds the refused push: what its successor reads is
    // still correspondence. The same hand-over, had it not been refused, attributes the commit.
    let (t, second) = refused_then_installed("refused-corrected", false);
    let params = host::source("git.push", "atlas");
    let git = Git::new(Kind::Push, lab_env(&t));
    for (refused, expected) in [(true, Outcome::Correspondence), (false, Outcome::Applied)] {
        let mut corrected = t.round.r.clone();
        let step = corrected.steps.get_mut("push").unwrap();
        let mut handed_over = std::mem::take(&mut step.handed_over);
        for h in handed_over.values_mut() {
            h.refused = refused;
        }
        let first = handed_over.keys().next().copied().unwrap();
        corrected.replaced.push(Replaced {
            in_flight: std::collections::BTreeSet::new(),
            head: corrected.head.clone(),
            sequence: corrected.sequence,
            step: "push".into(),
            claim: second.clone(),
            outcome: Outcome::NotApplied,
            reason: None,
            at_ms: None,
            handed_over,
        });
        assert_eq!(corrected.replaced.last().unwrap().handed_over.len(), 1);
        assert!(first < second.fence);
        let read = git
            .observe(&corrected, &params, &second, &moment())
            .unwrap();
        let Readback::Observed(o) = read else {
            return assert!(matches!(read, Readback::Observed(_)), "{read:?}");
        };
        assert_eq!(o.outcome, expected);
    }
}

#[test]
fn a_denied_release_sends_nothing() {
    let mut t = push_lab("lost-denied");
    t.push.fault(Fault::Dropped);
    t.round.work();
    t.round.past_leases();
    t.round.reconcile();
    t.round.answer(&["push"], false);
    assert!(t.round.step("push").released.is_none());
    t.round.work();
    assert_eq!(
        (t.push.sends(), support::arrivals(&t.lab, "dest.git")),
        (1, 0)
    );
    assert_eq!(t.round.outcome("push"), Some(Outcome::Uncertain));
}

#[test]
fn a_moved_or_unreadable_destination_is_not_releasable_and_an_allow_releases_nothing() {
    // The ref moved to a third object.
    let mut t = push_lab("lost-moved");
    t.push.fault(Fault::Dropped);
    t.round.work();
    support::set_ref(&t.dest, "refs/heads/main", &t.third);
    t.round.past_leases();
    t.round.reconcile();
    let held = t.round.r.held.get("push").unwrap().clone();
    assert!(!held.releasable);
    t.round.answer(&["push"], true);
    assert!(t.round.step("push").released.is_none());
    t.round.work();
    assert_eq!(
        (t.push.sends(), support::arrivals(&t.lab, "dest.git")),
        (1, 0)
    );
    assert_eq!(
        support::refs(&t.dest).get("refs/heads/main"),
        Some(&t.third)
    );

    // The remote cannot be read.
    let mut t = push_lab("lost-unreadable");
    t.push.fault(Fault::Dropped);
    t.round.work();
    assert!(t.round.r.held.get("push").unwrap().releasable);
    fs::rename(&t.dest, t.lab.path("moved-away.git")).unwrap();
    t.round.past_leases();
    t.round.reconcile();
    let held = t.round.r.held.get("push").unwrap().clone();
    assert!(
        !held.releasable && held.unreadable_at_ms.is_some(),
        "{held:?}"
    );
    t.round.answer(&["push"], true);
    assert!(t.round.step("push").released.is_none());
    t.round.work();
    assert_eq!(t.push.sends(), 1);
    fs::rename(t.lab.path("moved-away.git"), &t.dest).unwrap();
    assert_eq!(support::refs(&t.dest).get("refs/heads/main"), Some(&t.old));
    assert_eq!(support::arrivals(&t.lab, "dest.git"), 0);
}

#[test]
fn the_reading_rests_on_the_fetched_ref_not_on_another_ref_holding_the_intended_commit() {
    let mut t = push_lab("fetched-ref");
    t.push.fault(Fault::Dropped);
    t.round.work();
    // The target moved to a third commit while another ref holds the intended one.
    fetch_into(&t.dest, &t.work, &["refs/heads/main:refs/heads/copy"]);
    support::set_ref(&t.dest, "refs/heads/main", &t.third);
    assert_eq!(support::refs(&t.dest).get("refs/heads/copy"), Some(&t.new));
    t.round.past_leases();
    t.round.reconcile();
    assert_eq!(t.round.outcome("push"), Some(Outcome::Uncertain));
    let held = t.round.r.held.get("push").unwrap().clone();
    assert!(!held.releasable, "{held:?}");
    let claim = t.round.step("push").claim.clone().unwrap();
    let Some(Reading::Present {
        digest, evidence, ..
    }) = &held.last_read
    else {
        return assert!(held.last_read.is_some(), "{held:?}");
    };
    assert_ne!(digest, &claim.intent.after);
    let reading = t.lab.evidence_json(evidence);
    let fetched_main = reading
        .get("fetched")
        .and_then(Value::as_array)
        .and_then(|refs| {
            refs.iter()
                .find(|r| r.get(0) == Some(&json!("refs/heads/main")))
        })
        .and_then(|r| r.get(1))
        .and_then(Value::as_str);
    assert_eq!(fetched_main, Some(t.third.as_str()), "{reading}");
}

#[test]
fn an_answer_that_expires_during_the_reading_sends_nothing() {
    let mut t = push_lab("expiry");
    let end = t.round.now + 3_000;
    t.round.answer_until(&["push"], true, Some(end));
    // The reading takes five seconds of the ledger's time; the hand-over takes the time again.
    t.round.reading_ms = 5_000;
    let claim = t.round.claim("push").unwrap();
    t.round.deliver(&claim);
    assert_eq!(t.round.outcome("push"), Some(Outcome::NotRun));
    assert_eq!(
        (t.push.sends(), support::arrivals(&t.lab, "dest.git")),
        (0, 0)
    );
    assert_eq!(support::refs(&t.dest).get("refs/heads/main"), Some(&t.old));
}

/// The parent of `reading_from_inside_a_checkout`: it prepares a checkout whose local
/// configuration rewrites the bound remote's address to a decoy, and runs the reading with that
/// checkout as the controller's working directory.
#[test]
fn a_checkout_s_url_rewrite_does_not_redirect_the_reading() {
    let t = push_lab("checkout");
    let decoy = support::bare(&t.lab, "decoy.git");
    fetch_into(
        &decoy,
        &t.work,
        &[&format!("+{}:refs/heads/main", "refs/heads/elsewhere")],
    );
    let checkout = t.lab.path("release-checkout");
    support::repository(&checkout, &[&[("README", Some("release\n"))]]);
    let c = checkout.display().to_string();
    support::git(&[
        "-C",
        &c,
        "config",
        &format!("url.{}.insteadOf", decoy.display()),
        &t.dest.display().to_string(),
    ]);
    // A call that reads the checkout's configuration is redirected to the decoy.
    let naive = support::git(&[
        "-C",
        &c,
        "ls-remote",
        &t.dest.display().to_string(),
        "refs/heads/main",
    ]);
    assert!(naive.starts_with(&t.third), "{naive}");
    let out = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "git_cases::reading_from_inside_a_checkout",
            "--ignored",
            "--nocapture",
        ])
        .current_dir(&checkout)
        .env("RELEASE_TARGETS_LAB", t.lab.root())
        .env("RELEASE_TARGETS_OLD", &t.old)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success() && stdout.contains("READ bound remote"),
        "{stdout}{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
#[ignore = "child of a_checkout_s_url_rewrite_does_not_redirect_the_reading, run from inside a checkout"]
fn reading_from_inside_a_checkout() {
    let lab = Lab::existing(std::env::var_os("RELEASE_TARGETS_LAB").unwrap().into());
    let old = std::env::var("RELEASE_TARGETS_OLD").unwrap();
    let dest = lab.path("dest.git");
    let env = lab.environment_with(with_host(&lab, &dest));
    // A deletion of main, so that the reading of its precondition needs no sealed objects.
    let (all, _) = adapters(&env, &[Kind::Delete]);
    let mut round = Round::new(
        "inside",
        vec![step("delete", Kind::Delete, Some("refs/heads/main"))],
        all,
        pins(&lab, &old),
    );
    let updates = [up("refs/heads/main", Some(&old), None)];
    round.prepare("delete", prepared(&lab, &updates, None));
    round.answer(&["delete"], true);
    let claim = round.claim("delete").unwrap();
    let reading = Git::new(Kind::Delete, env)
        .observe(
            &round.r,
            &host::source("ref.delete", "atlas"),
            &claim,
            &moment(),
        )
        .unwrap();
    let Readback::Before { state, .. } = reading else {
        return assert!(matches!(reading, Readback::Before { .. }));
    };
    // The bound remote holds the old commit; the decoy holds another.
    assert_eq!(
        state,
        g::refs_state(&[("refs/heads/main".into(), Some(old))])
    );
    println!("READ bound remote");
}

// ---------------------------------------------------------------------------------------------
// Refusals, deletion and evidence

#[test]
fn a_tag_that_exists_with_another_object_is_never_moved() {
    let lab = Lab::new();
    let work = lab.path("source");
    let commits = support::repository(
        &work,
        &[&[("README", Some("one\n"))], &[("README", Some("two\n"))]],
    );
    let d = work.display().to_string();
    support::git(&[
        "-C",
        &d,
        "tag",
        "-a",
        "-m",
        "theirs",
        "v1.4.0",
        commits.first().unwrap(),
    ]);
    let theirs = support::git(&["-C", &d, "rev-parse", "refs/tags/v1.4.0"]);
    let dest = support::bare(&lab, "dest.git");
    fetch_into(&dest, &work, &["refs/tags/v1.4.0:refs/tags/v1.4.0"]);
    support::git(&["-C", &d, "tag", "-d", "v1.4.0"]);
    support::git(&[
        "-C",
        &d,
        "tag",
        "-a",
        "-m",
        "ours",
        "v1.4.0",
        commits.get(1).unwrap(),
    ]);
    let ours = support::git(&["-C", &d, "rev-parse", "refs/tags/v1.4.0"]);
    let env = lab.environment_with(with_host(&lab, &dest));
    let bundle = support::bundle(&lab, &work, &["refs/tags/v1.4.0"]);
    for (name, old) in [("tag", None), ("tag-moving", Some(theirs.as_str()))] {
        let (all, counted) = adapters(&env, &[Kind::Tag]);
        let mut round = Round::new(
            name,
            vec![step("tag", Kind::Tag, Some("refs/tags/v1.4.0"))],
            all,
            pins(&lab, commits.get(1).unwrap()),
        );
        let mut tag = up("refs/tags/v1.4.0", old, Some(&ours));
        tag.peeled = commits.get(1).cloned();
        round.prepare("tag", prepared(&lab, &[tag], Some(bundle.clone())));
        round.answer(&["tag"], true);
        round.work();
        // The tag exists with another object: nothing is sent. A sealed update that would move
        // it is refused before the destination is read.
        assert_eq!(round.outcome("tag"), Some(Outcome::NotRun), "{name}");
        assert_eq!(counted.get("git.tag").unwrap().sends(), 0);
        if old.is_some() {
            let claim = round.step("tag").claim.clone().unwrap();
            let refused = Git::new(Kind::Tag, env.clone())
                .observe(
                    &round.r,
                    &host::source("git.tag", "atlas"),
                    &claim,
                    &moment(),
                )
                .unwrap_err();
            assert!(refused.contains("never moved"), "{refused}");
        }
    }
    assert_eq!(support::arrivals(&lab, "dest.git"), 0);
    assert_eq!(support::refs(&dest).get("refs/tags/v1.4.0"), Some(&theirs));
}

/// A claim of a one-step round for `kind` at `coordinate` of `service`, from `env`.
fn single(
    lab: &Lab,
    env: &Arc<Environment>,
    kind: Kind,
    service: &str,
    coordinate: &str,
) -> (Round, Git) {
    let (all, _) = adapters(env, &[kind]);
    let mut round = Round::new(
        "refusal",
        vec![Step {
            id: "write",
            kind: kind.name(),
            needs: &[],
            target: Some(host::target(service, coordinate)),
            params: host::source(kind.name(), "atlas"),
        }],
        all,
        pins(lab, &"1".repeat(40)),
    );
    let updates = [up("refs/heads/x", None, Some(&"2".repeat(40)))];
    round.prepare("write", prepared(lab, &updates, None));
    round.answer(&["write"], true);
    (round, Git::new(kind, env.clone()))
}

#[test]
fn wildcards_unbound_hosts_and_changed_transports_are_refused() {
    let lab = Lab::new();
    let dest = support::bare(&lab, "dest.git");
    let env = lab.environment_with(with_host(&lab, &dest));
    for (kind, coordinate) in [
        (Kind::Delete, "refs/heads/release-*"),
        (Kind::Push, "refs/heads/*"),
        (Kind::Replace, "refs/heads/a refs/heads/[b]"),
    ] {
        let (mut round, git) = single(&lab, &env, kind, SERVICE, coordinate);
        let claim = round.claim("write").unwrap();
        let params = host::source(kind.name(), "atlas");
        let refused = git
            .observe(&round.r, &params, &claim, &moment())
            .unwrap_err();
        assert!(refused.contains("wildcard"), "{refused}");
        // Nothing was prepared, so nothing can be sent.
        let refused = git.send(&round.r, &params, &claim, &mut []).unwrap_err();
        assert!(refused.contains("nothing was sent"), "{refused}");
        assert!(g::check_ref(coordinate.split(' ').next_back().unwrap()).is_err());
    }
    let (mut round, git) = single(&lab, &env, Kind::Push, "unbound-service", "refs/heads/main");
    let claim = round.claim("write").unwrap();
    let refused = git
        .observe(
            &round.r,
            &host::source("git.push", "atlas"),
            &claim,
            &moment(),
        )
        .unwrap_err();
    assert!(
        refused.contains("bind service unbound-service"),
        "{refused}"
    );
    // A transport whose bytes differ from the binding is not run.
    let mut changed = with_host(&lab, &dest);
    changed.programs.get_mut("git").unwrap().sha256 = "0".repeat(64);
    let changed = lab.environment_with(changed);
    let (mut round, git) = single(&lab, &changed, Kind::Push, SERVICE, "refs/heads/x");
    let claim = round.claim("write").unwrap();
    let refused = git
        .observe(
            &round.r,
            &host::source("git.push", "atlas"),
            &claim,
            &moment(),
        )
        .unwrap_err();
    assert!(refused.contains("the binding names"), "{refused}");
    assert_eq!(support::arrivals(&lab, "dest.git"), 0);
    // A transport bound by a relative path is refused when the binding is read.
    let mut relative = with_host(&lab, &dest);
    relative.programs.get_mut("git").unwrap().path = "git".into();
    assert!(Environment::new(relative, env.custody.clone()).is_err());
}

#[test]
fn a_named_obsolete_ref_is_deleted_under_its_lease_and_nothing_else_changes() {
    let lab = Lab::new();
    let work = lab.path("source");
    let commits = support::repository(&work, &[&[("README", Some("one\n"))]]);
    let d = work.display().to_string();
    support::git(&["-C", &d, "branch", "obsolete"]);
    let dest = support::bare(&lab, "dest.git");
    fetch_into(
        &dest,
        &work,
        &[
            "refs/heads/main:refs/heads/main",
            "refs/heads/obsolete:refs/heads/obsolete",
        ],
    );
    let env = lab.environment_with(with_host(&lab, &dest));
    let (all, counted) = adapters(&env, &[Kind::Delete]);
    let mut round = Round::new(
        "delete",
        vec![step("delete", Kind::Delete, Some("refs/heads/obsolete"))],
        all,
        pins(&lab, commits.first().unwrap()),
    );
    let updates = [up(
        "refs/heads/obsolete",
        commits.first().map(String::as_str),
        None,
    )];
    round.prepare("delete", prepared(&lab, &updates, None));
    round.answer(&["delete"], true);
    round.work();
    assert_eq!(round.outcome("delete"), Some(Outcome::Applied));
    let refs = support::refs(&dest);
    assert!(!refs.contains_key("refs/heads/obsolete"));
    assert_eq!(refs.get("refs/heads/main"), commits.first());
    let sends = counted.get("ref.delete").unwrap().sends();
    assert_eq!((sends, support::arrivals(&lab, "dest.git")), (1, 1));
}

#[test]
fn an_evidence_entry_is_used_only_if_it_holds_exactly_its_bytes() {
    let lab = Lab::new();
    let env = lab.environment(None);
    let body = b"evidence body";
    let name = support::sha256_text("evidence body");
    let path = lab.path("evidence").join(&name);
    fs::create_dir_all(lab.path("evidence")).unwrap();
    // A zero-byte file at the digest's path.
    fs::write(&path, b"").unwrap();
    let refused = env.retain("lab/evidence", body).unwrap_err();
    assert!(refused.contains(&path.display().to_string()), "{refused}");
    fs::remove_file(&path).unwrap();
    // A directory at the digest's path.
    fs::create_dir(&path).unwrap();
    let refused = env.retain("lab/evidence", body).unwrap_err();
    assert!(refused.contains(&path.display().to_string()), "{refused}");
    fs::remove_dir(&path).unwrap();
    // A file of exactly the right length with other bytes.
    fs::write(&path, b"evidence bodY").unwrap();
    let refused = env.retain("lab/evidence", body).unwrap_err();
    assert!(refused.contains(&path.display().to_string()), "{refused}");
    fs::remove_file(&path).unwrap();
    // Nothing there: written, and then found with exactly these bytes.
    let first = env.retain("lab/evidence", body).unwrap();
    assert_eq!(fs::read(&path).unwrap(), body);
    assert_eq!(env.retain("lab/evidence", body).unwrap(), first);
}

/// Set a ref of a bare repository whose name is given as raw bytes.
fn set_raw_ref(dest: &Path, name: &[u8], object: &str) {
    use std::os::unix::ffi::OsStrExt as _;
    let git = &support::system_program("git").path;
    let out = Command::new(git)
        .arg(format!("--git-dir={}", dest.display()))
        .arg("update-ref")
        .arg(std::ffi::OsStr::from_bytes(name))
        .arg(object)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    if out.status.success() {
        return;
    }
    // APFS rejects non-UTF-8 loose ref lockfiles (`EILSEQ`), whereas `packed-refs` stores raw
    // byte ref names without filesystem path encoding constraints.
    assert!(
        std::str::from_utf8(name).is_err(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let pack = Command::new(git)
        .arg(format!("--git-dir={}", dest.display()))
        .args(["pack-refs", "--all"])
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    assert!(
        pack.status.success(),
        "{}",
        String::from_utf8_lossy(&pack.stderr)
    );
    let packed_path = dest.join("packed-refs");
    let existing = fs::read(&packed_path).unwrap_or_default();
    let mut entries = BTreeMap::<Vec<u8>, Vec<u8>>::new();
    for line in existing.split(|&b| b == b'\n') {
        if line.is_empty() || line.starts_with(b"#") || line.starts_with(b"^") {
            continue;
        }
        let mut fields = line.splitn(2, |&b| b == b' ');
        if let (Some(oid), Some(name)) = (fields.next(), fields.next()) {
            entries.insert(name.to_vec(), oid.to_vec());
        }
    }
    entries.insert(name.to_vec(), object.as_bytes().to_vec());
    let mut buf = b"# pack-refs with: peeled fully-peeled sorted \n".to_vec();
    for (ref_name, oid) in entries {
        buf.extend_from_slice(&oid);
        buf.push(b' ');
        buf.extend_from_slice(&ref_name);
        buf.push(b'\n');
    }
    fs::write(&packed_path, buf).unwrap();
}

#[test]
fn ref_names_are_read_as_bytes_and_a_replacement_character_names_no_ref() {
    // The destination lacks the branch `release` but advertises `release` followed by a raw 0xFF
    // byte, holding the intended commit.
    let mut t = push_lab("bytes");
    set_raw_ref(&t.dest, b"refs/heads/release\xff", &t.old);
    t.round.work();
    assert_eq!(t.round.outcome("push"), Some(Outcome::Applied));
    let claim = t.round.step("push").claim.clone().unwrap();
    let git = Git::new(Kind::Push, lab_env(&t));
    let read = git
        .observe(
            &t.round.r,
            &host::source("git.push", "atlas"),
            &claim,
            &moment(),
        )
        .unwrap();
    let o = match read {
        Readback::Observed(o) => Some(o),
        Readback::Before { .. } | Readback::Withheld { .. } => None,
    }
    .unwrap();
    // Evidence names the non-UTF-8 ref by the SHA-256 of its bytes and repeats no converted name.
    let reading = t.lab.evidence_json(o.evidence.first().unwrap()).to_string();
    let mut raw = b"refs/heads/release".to_vec();
    raw.push(0xff);
    let digest = Digest::from_bytes(&raw);
    let digest = digest.as_str().trim_start_matches("sha256:");
    assert!(
        reading.contains(&format!("non-UTF-8 name with SHA-256 {digest}")),
        "{reading}"
    );
    assert!(!reading.contains('\u{fffd}'), "{reading}");
    // A bound ref that holds the replacement character is refused when it is read.
    let lab = Lab::new();
    let dest = support::bare(&lab, "dest.git");
    let env = lab.environment_with(with_host(&lab, &dest));
    let (mut round, git) = single(
        &lab,
        &env,
        Kind::Push,
        SERVICE,
        "refs/heads/release\u{fffd}",
    );
    let claim = round.claim("write").unwrap();
    let refused = git
        .observe(
            &round.r,
            &host::source("git.push", "atlas"),
            &claim,
            &moment(),
        )
        .unwrap_err();
    assert!(refused.contains("replacement character"), "{refused}");
}
fn lab_env(t: &PushLab) -> Arc<Environment> {
    t.lab.environment_with(with_host(&t.lab, &t.dest))
}

#[test]
fn an_absent_target_reads_as_absent_while_another_ref_holds_the_intended_commit() {
    let mut t = push_lab("absent-target");
    t.push.fault(Fault::Dropped);
    t.round.work();
    // The target is deleted; another ref holds the intended commit, so the fetched store holds
    // its object.
    fetch_into(&t.dest, &t.work, &["refs/heads/main:refs/heads/copy"]);
    support::git(&[
        &format!("--git-dir={}", t.dest.display()),
        "update-ref",
        "-d",
        "refs/heads/main",
    ]);
    t.round.past_leases();
    t.round.reconcile();
    assert_eq!(t.round.outcome("push"), Some(Outcome::Uncertain));
    let held = t.round.r.held.get("push").unwrap().clone();
    assert!(
        matches!(&held.last_read, Some(Reading::Absent { .. })),
        "the target as fetched is absent: {held:?}"
    );
    assert!(!held.releasable);
}

/// How many prepared stores the lab's scratch directory holds.
fn stores(lab: &Lab) -> usize {
    fs::read_dir(lab.path("scratch")).map_or(0, |dirs| {
        dirs.filter_map(Result::ok)
            .filter_map(|d| fs::read_dir(d.path()).ok())
            .flatten()
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().starts_with("read-"))
            .count()
    })
}
/// A push lab whose push adapter is held directly as well as counted.
fn watched(name: &str) -> (PushLab, Arc<Git>, Arc<Counted>) {
    let mut t = push_lab(name);
    let git = Arc::new(Git::new(Kind::Push, lab_env(&t)));
    let counted = Counted::new(git.clone());
    t.round.replace_adapter("git.push", counted.clone());
    (t, git, counted)
}
/// Deliver a new claim whose answer expires while the reading takes five seconds.
fn deliver_expiring(t: &mut PushLab) {
    let end = t.round.now + 3_000;
    t.round.answer_until(&["push"], true, Some(end));
    t.round.reading_ms = 5_000;
    let claim = t.round.claim("push").unwrap();
    t.round.deliver(&claim);
    t.round.reading_ms = 0;
    // Nothing was sent: the claim is not run, or the earlier held claim is back on record.
    assert_ne!(t.round.outcome("push"), Some(Outcome::Applied));
}

#[test]
fn a_push_is_prepared_only_in_a_delivery_and_none_outlives_its_use() {
    // A delivery whose answer expires during the reading: the host's checks pass at the reading,
    // the host asks the adapter to prepare its push, the hand-over finds the answer expired and
    // sends nothing, and the host releases the prepared push at once.
    let (mut t, git, counted) = watched("prepared");
    deliver_expiring(&mut t);
    assert_eq!((git.prepared(), stores(&t.lab)), (0, 0));
    assert_eq!(counted.prepared_and_released(), (1, 1));
    // The next delivery prepares its push and sends it.
    t.round.answer(&["push"], true);
    let claim = t.round.claim("push").unwrap();
    t.round.deliver(&claim);
    assert_eq!(t.round.outcome("push"), Some(Outcome::Applied));
    assert_eq!((counted.sends(), git.prepared(), stores(&t.lab)), (1, 0, 0));
    assert_eq!(counted.prepared_and_released(), (2, 2));

    // A send the host handed over that never reached the adapter: what was prepared is released
    // when its delivery ends. Reconciliation reads, also the precondition, and never prepares.
    let (mut t, git, counted) = watched("prepared-dropped");
    counted.fault(Fault::Dropped);
    t.round.work();
    assert_eq!((git.prepared(), stores(&t.lab)), (0, 0));
    t.round.past_leases();
    t.round.reconcile();
    assert!(t.round.r.held.get("push").unwrap().releasable);
    assert_eq!((git.prepared(), stores(&t.lab)), (0, 0));
    assert_eq!(counted.prepared_and_released(), (1, 1));
    // A reading that does not show the precondition prepares nothing.
    support::set_ref(&t.dest, "refs/heads/main", &t.third);
    t.round.reconcile();
    assert_eq!((git.prepared(), stores(&t.lab)), (0, 0));
    support::set_ref(&t.dest, "refs/heads/main", &t.old);
    t.round.reconcile();
    assert!(t.round.r.held.get("push").unwrap().releasable);
    // A push prepared and not yet released does not outlive its adapter.
    let round = t.round.r.clone();
    let claim = round.steps.get("push").unwrap().claim.clone().unwrap();
    let params = host::source("git.push", "atlas");
    let shown = Bytes::of(
        critx_wire::Key::parse("git/reading.json").unwrap(),
        b"a reading",
    );
    git.prepare(&round, &params, &claim, &shown, &mut [])
        .unwrap();
    assert_eq!((git.prepared(), stores(&t.lab)), (1, 1));
    t.round.replace_adapter("git.push", t.push.clone());
    drop(counted);
    drop(git);
    assert_eq!(stores(&t.lab), 0);
}

/// The old grounds for preparing a push were the reading itself: a reading of the claim's own
/// delivery (the journal holding the claim with no observation) that showed the precondition and
/// whose claim the round did not show as handed over. A reconciliation of a claim whose controller
/// stopped before recording anything met those grounds too, and prepared a push that stayed until
/// the step was read again. The new grounds are the host's call in the claim's own delivery, after
/// its checks: that reconciliation prepares nothing, here and after a restart.
#[test]
fn a_claim_whose_controller_stopped_before_recording_prepares_nothing_when_reconciled() {
    let (mut t, git, counted) = watched("stopped");
    t.round.answer(&["push"], true);
    // The claim is on record and its delivery recorded nothing.
    let claim = t.round.claim("push").unwrap();
    assert!(t.round.step("push").observed.is_none());
    t.round.past_leases();
    t.round.reconcile();
    assert_eq!((git.prepared(), stores(&t.lab)), (0, 0));
    assert_eq!(counted.prepared_and_released(), (0, 0));
    assert_eq!(counted.sends(), 0);
    // Reconciliation held it: the destination was read, nothing was sent.
    assert_eq!(t.round.outcome("push"), Some(Outcome::Uncertain));
    let _ = claim;
}
