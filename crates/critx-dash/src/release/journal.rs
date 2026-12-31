//! Journal entries for a synthetic release round. Test-only: the same entries replay in memory and
//! are appended to a private PostgreSQL ledger through the round's public journal routes.
#![expect(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "J-TEST: synthetic journal entries for an isolated fixture; a refused entry fails the test"
)]
use critx_state::{
    release::{
        Claim, Entry, Intent, Member, Membership, Observation, Outcome, Reason, Registration,
        Revision, RoundCapture, Sheet, SheetRow, Target,
    },
    runtime::ProviderIdentity,
};
use critx_wire::{Bytes, Digest, Key, RecordRef, canonical_json_bytes};
use std::collections::{BTreeMap, BTreeSet};

pub const WORKER: &str = "fixture-worker";

pub const LEASE_MS: u64 = 60_000;

/// What a second send and a late arrival of each kind used here do, as the registering source
/// declares them.
fn declared(kind: &str) -> (bool, &'static str, &'static str) {
    match kind {
        "git.tag" => (
            false,
            "can create the tag again if someone deleted it in between",
            "creates the tag at the checked commit if no tag of that name exists at that moment",
        ),
        "git.push" => (
            false,
            "can move the branch again if someone restored its old commit in between, and start its checks again",
            "moves the branch to the checked commit if the branch holds the old commit it was leased against at that moment, and starts its checks",
        ),
        "crate.upload" => (
            true,
            "is refused without changing anything, because the registry never replaces an existing version; deleting a version is possible only under the registry's own narrow conditions, and nobody may delete it while the round is open",
            "publishes the sealed version if the registry does not hold it yet, and is refused if it does; it never replaces a published version",
        ),
        "hosted.release" => (
            false,
            "starts another hosted publication run",
            "starts a hosted publication run, which writes only the listed children whose destinations lack them",
        ),
        "history.project" => (
            true,
            "builds the same projection again in a scratch object store; nothing outside changes",
            "builds the same projection again in a scratch object store; nothing outside changes",
        ),
        "history.scan" => (
            true,
            "scans the same objects again; nothing outside changes",
            "scans the same objects again; nothing outside changes",
        ),
        _ => (
            true,
            "builds the same sealed inputs again; nothing outside changes",
            "builds the same sealed inputs again; nothing outside changes",
        ),
    }
}

/// The operator's statement for the launch, declared in the round's bindings.
pub const MAC_UNAVAILABLE: &str = "apple-arm64-unavailable";
pub const MAC_UNAVAILABLE_TEXT: &str =
    "the Apple arm64 runner is not available; its checks run when it is back";

pub fn bytes(key: &str, data: &[u8]) -> Bytes {
    Bytes::of(Key::parse(key).unwrap(), data)
}

/// One member: id, kind, needs, and the coordinate for a write.
pub struct Step<'a> {
    pub id: &'a str,
    pub kind: &'a str,
    pub needs: &'a [&'a str],
    pub coordinate: Option<&'a str>,
}

pub fn membership(
    round: &str,
    provider: ProviderIdentity,
    history: Digest,
    steps: &[Step<'_>],
    batches: &[(&str, &[&str])],
) -> Membership {
    let mut registrations = BTreeMap::new();
    for s in steps {
        let (harmless, text, late) = declared(s.kind);
        registrations.insert(
            s.kind.to_owned(),
            Registration {
                version_use: None,
                identity: Digest::from_bytes(s.kind.as_bytes()),
                duplicate_harmless: harmless,
                second_send: format!("a second send {text}"),
                late_arrival: format!("a late arrival {late}"),
            },
        );
    }
    Membership {
        follows: None,
        retirement_policy: None,
        round: round.into(),
        product: "suite".into(),
        version: "0.2.0".into(),
        environment: "lab".into(),
        description: bytes("release.json", b"description"),
        bindings: bytes("bindings.json", b"lab bindings"),
        statements: BTreeMap::from([(MAC_UNAVAILABLE.into(), MAC_UNAVAILABLE_TEXT.into())]),
        registrations,
        steps: steps
            .iter()
            .map(|s| {
                (
                    s.id.to_owned(),
                    Member {
                        operation: None,
                        version_use: None,
                        kind: s.kind.into(),
                        needs: s.needs.iter().map(|n| (*n).to_owned()).collect(),
                        target: s.coordinate.map(|c| Target {
                            service: "lab-host".into(),
                            coordinate: c.into(),
                            audience: "public".into(),
                            authority: "local-owner".into(),
                        }),
                    },
                )
            })
            .collect(),
        batches: batches
            .iter()
            .map(|(n, s)| {
                (
                    (*n).to_owned(),
                    s.iter().map(|x| (*x).to_owned()).collect::<BTreeSet<_>>(),
                )
            })
            .collect(),
        probes: BTreeSet::from(["readable".to_owned()]),
        leases: BTreeMap::new(),
        worker: WORKER.into(),
        provider,
        history,
    }
}

pub fn first_revision() -> Revision {
    Revision {
        pins: bytes("pins.json", b"pins one"),
        correction: None,
        parent: None,
    }
}

pub fn admission(m: Membership) -> Entry {
    Entry::Admission {
        revision: first_revision(),
        membership: Some(Box::new(m)),
    }
}

pub fn prepared() -> Entry {
    Entry::Observation {
        observed: Observation {
            step: None,
            fence: 0,
            outcome: Outcome::Prepared,
            state: None,
            correlation: String::new(),
            evidence: vec![bytes("prepared.json", b"prepared")],
            reason: None,
            retry_after_ms: None,
            at_ms: None,
            handed_over_at_ms: None,
            acknowledged_at_ms: None,
            returned: None,
            reading: None,
            read_before: None,
        },
    }
}

/// The shortest UTC text of a millisecond time, as the protocol requires.
fn utc(ms: u64) -> String {
    let text = critx_wire::format_utc_millis(i128::from(ms)).unwrap();
    let (seconds, fraction) = text.trim_end_matches('Z').split_once('.').unwrap();
    let fraction = fraction.trim_end_matches('0');
    if fraction.is_empty() {
        format!("{seconds}Z")
    } else {
        format!("{seconds}.{fraction}Z")
    }
}

fn reference(b: &Bytes, format: &str) -> RecordRef {
    RecordRef {
        key: b.key.clone(),
        sha256: b.sha256.clone(),
        byte_len: b.byte_len,
        format: format.into(),
    }
}

/// The owner's answer to `steps` on the next sheet, given at `answered_ms`. A held row shows the
/// journal's held entry unchanged.
pub fn answer(
    r: &RoundCapture,
    steps: &[&str],
    allow: bool,
    answered_ms: u64,
    expires: Option<u64>,
) -> Entry {
    let round = r.membership.round.as_str();
    let steps: BTreeSet<&str> = steps.iter().copied().collect();
    let entry = bytes("payload", r.membership.version.as_bytes());
    let sheet = Sheet {
        round: round.into(),
        head: r.head.clone(),
        number: r.sheet.as_ref().map_or(1, |(n, _)| n + 1),
        decision: reference(
            &bytes("decision", r.head.as_str().as_bytes()),
            "critx.decision/1",
        ),
        rows: r
            .membership
            .steps
            .iter()
            .filter_map(|(id, m)| {
                Some((
                    id.clone(),
                    SheetRow {
                        target: m.target.clone()?,
                        entries: vec![entry.clone()],
                        held: r.held.get(id).cloned(),
                    },
                ))
            })
            .collect(),
    };
    let mut a = serde_json::json!({"format":"critx.release-authorization/2","id":format!("fixture-{}-{answered_ms}",r.sequence),"work_id":"lab","revision":1,"round":round,
        "description":reference(&r.membership.description,"critx.release-description/1"),"environment":{"kind":"lab","binding":r.membership.bindings},
        "sheet":{"number":sheet.number,"sha256":sheet.digest().unwrap().as_str().trim_start_matches("sha256:")},"members":steps.iter().map(|id|serde_json::json!({"step":id,"entries":[entry]})).collect::<Vec<_>>(),
        "authority":"local-owner","instruction":"synthetic local fixture","corrections":"none","channel":"terminal","answered_at":utc(answered_ms),"answer":if allow{"allow"}else{"deny"},
        "decision":sheet.decision,"candidate":reference(&entry,"critx.inventory/1"),"argument":reference(&entry,"critx.assurance-case/2")});
    if let Some(t) = expires {
        a.as_object_mut()
            .unwrap()
            .insert("expires".into(), serde_json::json!(utc(t)));
    }
    Entry::Answer {
        sheet: Box::new(sheet),
        authorization: a.to_string(),
    }
}

/// The intent of `step` as the round would claim it at `at_ms`: same write on every attempt.
pub fn claim(
    r: &RoundCapture,
    step: &str,
    at_ms: u64,
    before: Option<&[u8]>,
    after: &[u8],
) -> Entry {
    let member = &r.membership.steps[step];
    let coverage = r.coverage(step, at_ms).cloned();
    let sealed = coverage
        .as_ref()
        .map_or_else(Vec::new, |c| c.entries.clone());
    let effect =
        Digest::from_bytes(&canonical_json_bytes(&(&r.membership.round, &r.head, step)).unwrap());
    Entry::Intent {
        claim: Box::new(Claim {
            intent: Intent {
                effect,
                request: None,
                step: step.into(),
                target: member.target.clone(),
                before: before.map(Digest::from_bytes),
                after: Digest::from_bytes(after),
                sealed,
                coverage,
            },
            attempt: r.steps[step].attempts + 1,
            fence: r.sequence + 1,
            worker: WORKER.into(),
            claimed_at_ms: at_ms,
            lease_until_ms: at_ms + LEASE_MS,
        }),
    }
}

/// An observation of the claim currently on record for `step`, with the reason the host gives.
pub fn observe(
    r: &RoundCapture,
    step: &str,
    outcome: Outcome,
    reason: Option<Reason>,
) -> Observation {
    let c = r.steps[step].claim.as_ref().unwrap();
    let applied = matches!(outcome, Outcome::Applied | Outcome::Correspondence);
    Observation {
        step: Some(step.into()),
        fence: c.fence,
        outcome,
        state: applied.then(|| c.intent.after.clone()),
        correlation: if outcome == Outcome::Applied {
            c.intent.effect.as_str().into()
        } else {
            String::new()
        },
        evidence: if outcome == Outcome::Uncertain || outcome == Outcome::NotRun {
            vec![]
        } else {
            vec![bytes(
                "evidence.json",
                format!("{step} {outcome:?}").as_bytes(),
            )]
        },
        reason,
        retry_after_ms: (outcome == Outcome::NotApplied).then(|| c.claimed_at_ms + 30_000),
        at_ms: None,
        handed_over_at_ms: None,
        acknowledged_at_ms: None,
        returned: None,
        reading: None,
        read_before: None,
    }
}

/// A round replayed in memory, appended entry by entry as the journal would.
pub struct Replay(pub RoundCapture);

impl Replay {
    pub fn admit(m: Membership) -> Self {
        Self(RoundCapture::first(admission(m)).unwrap())
    }
    pub fn add(&mut self, entry: Entry) -> &RoundCapture {
        let head = self.0.head.clone();
        let next = self.0.sequence + 1;
        self.0.append(next, &head, entry).unwrap();
        &self.0
    }
    /// Apply `f` to the current capture and append what it returns.
    pub fn with(&mut self, f: impl FnOnce(&RoundCapture) -> Entry) -> &RoundCapture {
        let entry = f(&self.0);
        self.add(entry)
    }
}

/// 2026-11-30 22:13:20 UTC, the fixture's first ledger time.
pub const T0: u64 = 1_796_076_800_000;

pub fn identity() -> ProviderIdentity {
    ProviderIdentity {
        implementation: "duroxide-pg".into(),
        version: "0.1.35".into(),
        namespace: "critx_release_fixture".into(),
        binding: Digest::from_bytes(b"fixture binding"),
    }
}

pub fn observed(r: &RoundCapture, step: &str, outcome: Outcome, reason: Option<Reason>) -> Entry {
    Entry::Observation {
        observed: observe(r, step, outcome, reason),
    }
}
