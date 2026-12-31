//! Release journal entries and their read-only projection. A capture is not a send permit.
use crate::{Error, Result, runtime::ProviderIdentity};
use critx_wire::{Bytes, Digest, RecordRef, canonical_json_bytes};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

mod answer;
pub use answer::{Sheet, SheetRow};

/// Claims of one write member in one round, including attempts that sent nothing.
pub const ATTEMPTS: u32 = 3;
/// The longest identifier the journal keeps in its token form.
const IDENTIFIER_BYTES: usize = 128;
/// The longest statement an operator can declare for a round's reasons.
pub const STATEMENT_BYTES: usize = 400;

/// What a second arrival of the same sealed bytes at the same bound coordinate does, declared by
/// the source that registers a kind and frozen with the round at admission. A duplicate arrival
/// is harmless only where the coordinate, once written, cannot return to the state the write was
/// conditioned on; a lease against an expected old value does not qualify.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Registration {
    pub identity: Digest,
    /// True when a duplicate arrival leaves the state the first arrival produced, or is refused
    /// without changing the destination.
    pub duplicate_harmless: bool,
    /// What sending this kind a second time causes, in the words a release sheet shows.
    pub second_send: String,
    /// What a late arrival of an earlier request of this kind does, in the words a retirement and
    /// a view show, declared by the same source beside `second_send`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub late_arrival: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version_use: Option<VersionUse>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VersionUse {
    DoesNotSpend,
    Spends,
    ByBoundOperation,
}

/// Destination semantics from the operator binding, not a release-description flag.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Operation {
    ChecksWorkflow(String),
    UnpublishedDraft,
    PublishedRelease,
    DiscardableDraftAsset,
    PublishedAsset,
    WriteOnceAsset,
    DigestOnlyImage,
    VersionTaggedImage,
    HostedDraft,
    HostedWriteOnceAssets,
    HostedPublication,
    HostedRehearsal,
}

impl Operation {
    #[must_use]
    pub fn kind(&self) -> &'static str {
        match self {
            Self::ChecksWorkflow(_) => "ci.dispatch",
            Self::UnpublishedDraft | Self::PublishedRelease => "github.release",
            Self::DiscardableDraftAsset | Self::PublishedAsset | Self::WriteOnceAsset => {
                "asset.upload"
            }
            Self::DigestOnlyImage | Self::VersionTaggedImage => "image.push",
            Self::HostedPublication
            | Self::HostedRehearsal
            | Self::HostedDraft
            | Self::HostedWriteOnceAssets => "hosted.release",
        }
    }

    #[must_use]
    pub fn spends(&self) -> bool {
        matches!(
            self,
            Self::PublishedRelease
                | Self::PublishedAsset
                | Self::WriteOnceAsset
                | Self::VersionTaggedImage
                | Self::HostedWriteOnceAssets
                | Self::HostedPublication
        )
    }

    #[must_use]
    pub fn version_use(&self) -> VersionUse {
        if self.spends() {
            VersionUse::Spends
        } else {
            VersionUse::DoesNotSpend
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RetirementPolicy {
    VersionUse,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Predecessor {
    pub round: String,
    pub final_head: Digest,
    pub closed_sequence: u64,
}

/// A kind's fixed lifecycle declaration. The native registration binds it in its identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Lifecycle {
    Opens(&'static str),
    Closes {
        name: &'static str,
        precondition: &'static str,
    },
}

impl Registration {
    #[must_use]
    pub fn lifecycle(kind: &str) -> Option<Lifecycle> {
        match kind {
            "transfer.create" => Some(Lifecycle::Opens("transfer")),
            "transfer.delete" => Some(Lifecycle::Closes {
                name: "transfer",
                precondition: "creation_receipt_identifier_present",
            }),
            _ => None,
        }
    }
}

/// Why an observation ended as it did, from the fixed set the release host owns. A provider's own
/// words are never a reason; they stay in retained private text that a reason may reference.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Category {
    /// The round's preparation was refused: a reviewed correction and new pins are needed.
    PreparationRefused,
    /// Before the send the destination did not show the state the write was conditioned on.
    PreconditionNotShown,
    /// Whether the request arrived is not established; it is not sent again on its own.
    Unreconciled,
    /// The checks at the hand-over no longer passed; nothing was sent.
    DispatchChecksFailed,
    /// The lease ended, or the owner's answer stopped covering the step, before the send.
    LeaseOrAnswerEnded,
    /// The provider refused the request before admitting it.
    RefusedBeforeAdmission,
    /// Before a send: the bound owner does not own the package or coordinate.
    OwnerNotBound,
    /// Before a send: a provider this write depends on is not at the registry yet.
    ProviderNotAtRegistry,
    /// Preparing what the step sends or reads failed on this machine.
    PreparationFailed,
    /// Something the step needs (a runner, a tool, a list) is not available.
    Unavailable,
}
impl Category {
    /// Categories an adapter may give for its own result. The others are the host's.
    #[must_use]
    pub fn adapter_may_give(self) -> bool {
        matches!(
            self,
            Self::OwnerNotBound
                | Self::ProviderNotAtRegistry
                | Self::PreparationFailed
                | Self::Unavailable
        )
    }
}

/// A typed reason: its category, optionally the name of a statement the operator declared in the
/// round's frozen bindings (its text is `Membership.statements[name]`), and optionally a
/// reference to retained private text. No other text is a field of the journal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reason {
    pub category: Category,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub statement: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub private: Option<Bytes>,
}
impl Reason {
    #[must_use]
    pub fn of(category: Category) -> Self {
        Self {
            category,
            statement: None,
            private: None,
        }
    }
}

/// Whether `text` is an identifier the journal keeps: `sha256:` and 64 lowercase hexadecimal
/// digits, or a token of 1 to 128 ASCII letters, digits, `.`, `_`, `-` and `/` that starts with a
/// letter or digit. A URL, a path with a leading `/`, a space or any other text is not.
#[must_use]
pub fn bounded_identifier(text: &str) -> bool {
    if let Some(hex) = text.strip_prefix("sha256:") {
        return hex.len() == 64
            && hex
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    }
    text.len() <= IDENTIFIER_BYTES
        && text
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'/'))
}

/// A reference to private text an adapter retained, under the key the host derives from its
/// digest, `private/HEX`: the journal keeps its length and SHA-256, and no key an adapter chose.
#[must_use]
pub fn private_ref(b: &Bytes) -> Bytes {
    let mut out = b.clone();
    if let Ok(key) = critx_wire::Key::parse(&format!("private/{}", b.sha256.as_str())) {
        out.key = key;
    }
    out
}
/// Whether `b` is under the key derived from its own digest with `prefix`.
fn is_derived(prefix: &str, b: &Bytes) -> bool {
    b.key.as_str() == format!("{prefix}/{}", b.sha256.as_str())
}

/// One attempt of a write whose request was handed to an adapter, kept for the whole round
/// whatever later readings show: when it was handed over, whether and when the provider
/// acknowledged it, with the identifier it returned, and whether the destination refused it
/// before admission.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HandOver {
    pub attempt: u32,
    /// The ledger's time immediately before the request was handed to the adapter.
    pub at_ms: u64,
    /// The ledger's time at which the provider acknowledged the request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acknowledged_at_ms: Option<u64>,
    /// The identifier the provider returned to the send (a deployment's, a version's), in the
    /// bounded identifier form, whatever the reading after the send settled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identifier: Option<String>,
    /// True when the destination refused the request before admission, with its own proof and
    /// a wait: the request did not arrive.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub refused: bool,
}
impl HandOver {
    /// Whether this request may have arrived at the destination: acknowledged, or with an unknown
    /// result. A request the destination refused before admission never did, and attributes
    /// nothing found there to this write.
    #[must_use]
    pub fn may_have_arrived(&self) -> bool {
        !self.refused
    }
}

/// An attempt that a correction replaced: the step, its claim, its outcome and reason, and the
/// ledger's time of its observation when the observation recorded one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Replaced {
    /// The revision the correction replaced.
    pub head: Digest,
    /// The journal entry of the correction.
    pub sequence: u64,
    pub step: String,
    pub claim: Claim,
    pub outcome: Outcome,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<Reason>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at_ms: Option<u64>,
    /// Every hand-over of the step's write in the replaced revision, by fence.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub handed_over: BTreeMap<u64, HandOver>,
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub in_flight: BTreeSet<u64>,
}

/// A later attempt that sent nothing while an earlier send stayed on record: which attempt, its
/// outcome (`not_run` or `not_applied`), why, and the ledger's time of its observation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Unsent {
    pub attempt: u32,
    pub fence: u64,
    pub outcome: Outcome,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<Reason>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at_ms: Option<u64>,
}

/// What one reading at a destination found, with the ledger's time of the reading.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "read", rename_all = "snake_case", deny_unknown_fields)]
pub enum Reading {
    /// The destination holds bytes with this digest.
    Present {
        digest: Digest,
        evidence: Bytes,
        at_ms: u64,
    },
    /// The destination was read and holds nothing at the coordinate.
    Absent { evidence: Bytes, at_ms: u64 },
    /// The destination could not be read.
    Unreadable { at_ms: u64 },
}
impl Reading {
    fn bound(&self) -> bool {
        match self {
            Self::Present { evidence, .. } | Self::Absent { evidence, .. } => evidence.byte_len > 0,
            Self::Unreadable { .. } => true,
        }
    }
}

/// A write that may or may not have arrived: what a release sheet row shows for it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Held {
    /// Fence of the claim whose send may have arrived.
    pub fence: u64,
    /// The latest successful reading of this write, present or absent, kept across its attempts.
    pub last_read: Option<Reading>,
    /// The ledger's time of the latest failed reading, shown beside the last successful one.
    pub unreadable_at_ms: Option<u64>,
    /// The kind's stated consequence of a second send.
    pub second_send: String,
    /// True only while the latest reading recorded for the write, in the journal's order,
    /// succeeded and shows its frozen precondition: the destination looks as if the write never
    /// arrived. Only such a row can be released. The readings' times are shown, never compared.
    pub releasable: bool,
    /// True when the latest reading recorded for the write, in the journal's order, failed.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub latest_read_failed: bool,
    /// The ledger's time at which the provider acknowledged the request of this claim, if it did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acknowledged_at_ms: Option<u64>,
    /// True when the write has used all its attempts: an allow releases nothing.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub budget_used: bool,
}
/// The canonical request identifier of an intent: `LABEL.HEX`, where `LABEL` is 1 to 32 bytes of
/// lowercase ASCII letters, digits or `-`, and `HEX` is the 64 hexadecimal digits of exactly one
/// effect digest.
#[must_use]
pub fn request_identifier(label: &str, effect: &Digest) -> String {
    format!("{label}.{}", effect.as_str().trim_start_matches("sha256:"))
}
fn request_effect(request: &str) -> Option<&str> {
    let (label, hex) = request.split_once('.')?;
    (!label.is_empty()
        && label.len() <= 32
        && label
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && hex.len() == 64
        && hex
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))
    .then_some(hex)
}
#[cfg(test)]
mod tests;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Target {
    /// Stable service/account or repository identity, not the operator's alias.
    pub service: String,
    pub coordinate: String,
    pub audience: String,
    pub authority: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Member {
    pub kind: String,
    pub needs: BTreeSet<String>,
    pub target: Option<Target>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operation: Option<Operation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version_use: Option<VersionUse>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Membership {
    pub round: String,
    pub product: String,
    pub version: String,
    pub environment: String,
    pub description: Bytes,
    pub bindings: Bytes,
    /// Statements the operator declared in the round's bindings, by name, frozen at admission. A
    /// reason can name one; no other declared text reaches the journal.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub statements: BTreeMap<String, String>,
    pub registrations: BTreeMap<String, Registration>,
    pub steps: BTreeMap<String, Member>,
    pub batches: BTreeMap<String, BTreeSet<String>>,
    pub probes: BTreeSet<String>,
    pub leases: BTreeMap<String, Digest>,
    pub worker: String,
    pub provider: ProviderIdentity,
    pub history: Digest,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retirement_policy: Option<RetirementPolicy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub follows: Option<Predecessor>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Revision {
    pub pins: Bytes,
    pub correction: Option<Bytes>,
    pub parent: Option<Digest>,
}
impl Revision {
    /// # Errors
    /// Returns an encoding error if the frozen inputs cannot be bound.
    pub fn head(&self, membership: &Membership) -> Result<Digest> {
        Ok(Digest::from_bytes(&canonical_json_bytes(&(
            membership, self,
        ))?))
    }
}

/// The selected member of a live recorder's answer, not the whole batch. No CLI imports it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Coverage {
    pub answer: Digest,
    pub decision: Digest,
    pub sheet: Digest,
    pub sheet_number: u64,
    pub round: String,
    pub head: Digest,
    pub environment: Bytes,
    pub step: String,
    pub target: Target,
    pub entries: Vec<Bytes>,
    pub allow: bool,
    pub expires_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Intent {
    pub effect: Digest,
    /// Optional provider request identifier fixed before dispatch.
    pub request: Option<String>,
    pub step: String,
    pub target: Option<Target>,
    pub before: Option<Digest>,
    pub after: Digest,
    pub sealed: Vec<Bytes>,
    pub coverage: Option<Coverage>,
}

impl Intent {
    /// # Errors
    /// Rejects a different release, member, destination, inventory, denial or expiry.
    pub fn check(&self, round: &RoundCapture, now: u64) -> Result<()> {
        let member = round
            .membership
            .steps
            .get(&self.step)
            .ok_or(Error::Denied)?;
        let original = Digest::from_bytes(&canonical_json_bytes(&(
            &round.membership.round,
            &round.head,
            &self.step,
        ))?);
        // A request identifier attributes a destination change to this intent only if its one
        // effect field is this intent's effect digest. A natural key such as a tag or a version,
        // or an identifier naming several effects, could be shared with another write.
        let effect = self
            .effect
            .as_str()
            .strip_prefix("sha256:")
            .ok_or(Error::Denied)?;
        if self.effect != original
            || self.target != member.target
            || self
                .request
                .as_deref()
                .is_some_and(|request| request_effect(request) != Some(effect))
        {
            return Err(Error::Denied);
        }
        match (&self.coverage, &member.target) {
            (None, None) => Ok(()),
            (Some(a), Some(target))
                if round.coverage(&self.step, now) == Some(a)
                    && &a.target == target
                    && a.entries == self.sealed =>
            {
                Ok(())
            }
            _ => Err(Error::Denied),
        }
    }
    /// The same write: effect, request, destination, precondition, expected state and sealed
    /// inventory. Coverage is not compared; a retry takes the coverage current when it is claimed.
    #[must_use]
    pub fn same_write(&self, other: &Self) -> bool {
        self.effect == other.effect
            && self.request == other.request
            && self.step == other.step
            && self.target == other.target
            && self.before == other.before
            && self.after == other.after
            && self.sealed == other.sealed
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Claim {
    pub intent: Intent,
    pub attempt: u32,
    pub fence: u64,
    pub worker: String,
    pub claimed_at_ms: u64,
    pub lease_until_ms: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Prepared,
    Read,
    Applied,
    Correspondence,
    NotApplied,
    Failed,
    Refused,
    Missing,
    NotRun,
    Uncertain,
    /// A held write of a kind whose duplicate arrival is harmless returned to its intent.
    Returned,
}
impl Outcome {
    #[must_use]
    pub fn satisfies(self) -> bool {
        matches!(self, Self::Read | Self::Applied | Self::Correspondence)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Observation {
    /// None denotes preparation of the revision, never an effect.
    pub step: Option<String>,
    pub fence: u64,
    pub outcome: Outcome,
    pub state: Option<Digest>,
    /// The provider's identifier for the request or write: empty, or in the bounded form of
    /// `bounded_identifier`. The journal refuses any other text.
    pub correlation: String,
    pub evidence: Vec<Bytes>,
    /// Why it ended so. Required for `not_run`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<Reason>,
    pub retry_after_ms: Option<u64>,
    /// The ledger's time at which the host recorded this observation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at_ms: Option<u64>,
    /// Set only on the observation of a hand-over: the ledger's time immediately before the
    /// request was handed to the adapter.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handed_over_at_ms: Option<u64>,
    /// Set only on the observation of a hand-over the provider acknowledged: the ledger's time of
    /// the acknowledgment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acknowledged_at_ms: Option<u64>,
    /// Set only by the host on the observation of a hand-over: the identifier the provider
    /// returned to the send, in the bounded identifier form, apart from `correlation`, which
    /// attributes what a reading found. With `acknowledged_at_ms` the provider acknowledged the
    /// request; without it the write is uncertain and the provider returned the identifier for
    /// part of the request (an unsettled send). The hand-over keeps it whatever the reading
    /// settled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub returned: Option<String>,
    /// For an uncertain write, or a delivery that sent nothing: what the reading at the
    /// destination found.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reading: Option<Reading>,
    /// For an uncertain send: the delivery's successful reading before the send, recorded before
    /// `reading` in the journal's order.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_before: Option<Reading>,
}
/// A zero-length reference names no bytes: it never counts as evidence.
fn unbound(evidence: &[Bytes]) -> bool {
    evidence.iter().any(|b| b.byte_len == 0)
}
impl Observation {
    /// Whether the reason and the identifier are in the forms the journal keeps: a non-empty
    /// correlation in the bounded form, a private reference that names at least one byte.
    /// The host's own reasons carry neither a statement nor private text.
    fn typed(&self) -> bool {
        (self.correlation.is_empty() || bounded_identifier(&self.correlation))
            && self.reason.as_ref().is_none_or(|r| {
                r.private
                    .as_ref()
                    .is_none_or(|b| b.byte_len > 0 && is_derived("private", b))
            })
            && self.reason.as_ref().is_none_or(|r| {
                r.category.adapter_may_give() || r.statement.is_none() && r.private.is_none()
            })
    }
    /// Every evidence and reading reference of a step's observation is under a logical key in the
    /// bounded identifier form (no address, user information, space or control character). The
    /// journal stores such a key as the adapter gave it; that the key names only what the round's
    /// description and bindings name, and never a provider's text, is the adapter's obligation.
    fn keys_bounded(&self) -> bool {
        let read = |r: &Reading| match r {
            Reading::Present { evidence, .. } | Reading::Absent { evidence, .. } => {
                bounded_identifier(evidence.key.as_str())
            }
            Reading::Unreadable { .. } => true,
        };
        self.evidence
            .iter()
            .all(|b| bounded_identifier(b.key.as_str()))
            && self.reading.as_ref().is_none_or(read)
            && self.read_before.as_ref().is_none_or(read)
    }
    /// # Errors
    /// Rejects unbound or zero-length evidence, attribution without correlation, a read used as a
    /// write receipt, a refusal whose wait does not lie after the claim, and a return to the
    /// intent, which only the reconciliation route writes. Rejects a correlation outside the
    /// bounded form, a `not_run` without a reason, a hand-over or acknowledgment time on an
    /// observation that is not a hand-over of a write, or before its claim, and a returned
    /// identifier outside the bounded form, or on an observation that is not a hand-over, or
    /// without an acknowledgment unless the write is uncertain.
    pub fn check(&self, claim: &Claim) -> Result<()> {
        let not_applied = self.outcome == Outcome::NotApplied;
        let write = claim.intent.target.is_some();
        if !self.typed()
            || !self.keys_bounded()
            || self.outcome == Outcome::NotRun && self.reason.is_none()
            || self.at_ms.is_some_and(|t| t < claim.claimed_at_ms)
            || self.handed_over_at_ms.is_some_and(|t| {
                !write || self.outcome == Outcome::NotRun || t < claim.claimed_at_ms
            })
            || self.acknowledged_at_ms.is_some_and(|t| {
                !matches!(self.outcome, Outcome::Uncertain | Outcome::Applied)
                    || self.handed_over_at_ms.is_none_or(|h| t < h)
            })
            || self.returned.as_ref().is_some_and(|i| {
                self.handed_over_at_ms.is_none()
                    || self.acknowledged_at_ms.is_none() && self.outcome != Outcome::Uncertain
                    || !bounded_identifier(i)
            })
        {
            return Err(Error::Invalid("unbound release observation"));
        }
        if self.step.as_ref() != Some(&claim.intent.step)
            || self.fence != claim.fence
            || matches!(self.outcome, Outcome::Prepared | Outcome::Returned)
            || unbound(&self.evidence)
            || self.reading.as_ref().is_some_and(|r| {
                !matches!(self.outcome, Outcome::Uncertain | Outcome::NotRun) || !r.bound()
            })
            || self.read_before.as_ref().is_some_and(|r| {
                self.outcome != Outcome::Uncertain
                    || !r.bound()
                    || matches!(r, Reading::Unreadable { .. })
            })
            || self.outcome.satisfies()
                && (self.outcome == Outcome::Read) != claim.intent.target.is_none()
            || (self.outcome.satisfies() || self.outcome == Outcome::NotApplied)
                && self.evidence.is_empty()
            || matches!(self.outcome, Outcome::Applied | Outcome::Correspondence)
                && self.state.as_ref() != Some(&claim.intent.after)
            || self.outcome == Outcome::Applied
                && self.correlation != claim.intent.effect.as_str()
                && Some(self.correlation.as_str()) != claim.intent.request.as_deref()
            || not_applied != self.retry_after_ms.is_some()
            || self
                .retry_after_ms
                .is_some_and(|wait| wait <= claim.claimed_at_ms)
        {
            return Err(Error::Invalid("unbound release observation"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
pub enum Closure {
    /// What the declared probes read at the ledger's time `read_at_ms`; a statement about that
    /// moment, not a guarantee about later states of the destination.
    Verified {
        probes: BTreeMap<String, Bytes>,
        #[serde(default)]
        read_at_ms: u64,
    },
    Retired,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "entry", rename_all = "snake_case", deny_unknown_fields)]
#[expect(
    clippy::large_enum_variant,
    reason = "J-API: one journal entry is decoded and applied at a time; boxing the observation would change how every route, adapter and fixture builds an entry"
)]
pub enum Entry {
    Admission {
        revision: Revision,
        membership: Option<Box<Membership>>,
    },
    Answer {
        sheet: Box<Sheet>,
        /// Exact UTF-8 bytes of the recorder's critx.release-authorization/2.
        authorization: String,
    },
    Closed {
        closure: Closure,
    },
    Intent {
        claim: Box<Claim>,
    },
    Observation {
        observed: Observation,
    },
    /// Written only by the reconciliation route, with the ledger's time read under the round's
    /// lock: a held write of a duplicate-harmless kind returns to its intent after its lease,
    /// on a fresh reading that shows the frozen precondition.
    Returned {
        step: String,
        fence: u64,
        at_ms: u64,
        state: Option<Digest>,
        evidence: Bytes,
    },
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct StepCapture {
    pub claim: Option<Claim>,
    pub observed: Option<Observation>,
    /// The fence of a held claim whose row the owner released while it was releasable; one new
    /// claim consumes it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub released: Option<u64>,
    /// A provider's wait (the ledger's time) after a refusal before admission, kept for the step
    /// even when an earlier claim is put back on record.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wait_until_ms: Option<u64>,
    /// The earlier claim whose send may still arrive, with its observation, kept while a later
    /// attempt is in flight. An attempt that sends nothing puts it back on record.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub predecessor: Option<(Claim, Observation)>,
    /// Claims made for this member so far, including attempts that sent nothing.
    pub attempts: u32,
    /// The latest successful reading of this write, kept across its attempts and its return.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_read: Option<Reading>,
    /// The ledger's time of the latest failed reading of this write.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unreadable_at_ms: Option<u64>,
    /// Whether the latest reading recorded, in the journal's order, succeeded and showed the
    /// write's frozen precondition.
    pub precondition_read: bool,
    /// Fences of claims whose request was handed to an adapter and never seen to arrive or be
    /// refused: an earlier request of this write may still arrive, whatever the step shows now.
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub in_flight: BTreeSet<u64>,
    /// Whether the latest reading recorded, in the journal's order, failed.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub latest_read_failed: bool,
    /// Every attempt of this write whose request was handed to an adapter, by its claim's fence,
    /// kept for the round whatever later readings and observations show.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub handed_over: BTreeMap<u64, HandOver>,
    /// The latest later attempt that sent nothing while an earlier send went back on record, and
    /// why. Cleared by the step's next claim.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unsent: Option<Unsent>,
}
impl StepCapture {
    /// Record one reading in the journal's order. Which reading is the latest follows that order;
    /// a failed reading never replaces the last successful one. A reading that fails or shows
    /// anything but the precondition ends the owner's release.
    fn record(&mut self, reading: &Reading, before: Option<&Digest>) {
        match reading {
            Reading::Unreadable { at_ms } => {
                self.unreadable_at_ms = Some(*at_ms);
                self.precondition_read = false;
                self.latest_read_failed = true;
            }
            read => {
                self.precondition_read = match (read, before) {
                    (Reading::Present { digest, .. }, Some(expected)) => digest == expected,
                    (Reading::Absent { .. }, None) => true,
                    _ => false,
                };
                self.latest_read_failed = false;
                self.last_read = Some(read.clone());
            }
        }
        if !self.precondition_read {
            self.released = None;
        }
    }
    fn held(&self, fence: u64, second_send: String) -> Held {
        Held {
            fence,
            last_read: self.last_read.clone(),
            unreadable_at_ms: self.unreadable_at_ms,
            second_send,
            releasable: self.precondition_read,
            latest_read_failed: self.latest_read_failed,
            acknowledged_at_ms: self
                .handed_over
                .get(&fence)
                .and_then(|h| h.acknowledged_at_ms),
            budget_used: self.attempts >= ATTEMPTS,
        }
    }
    /// A request handed to an adapter stays named with its attempt, its hand-over time, the
    /// provider's acknowledgment with the identifier it returned, and whether the destination
    /// refused it before admission, whatever later readings show.
    fn hand_over(&mut self, observed: &Observation) {
        let attempt = self.claim.as_ref().map_or(0, |c| c.attempt);
        if let Some(at_ms) = observed.handed_over_at_ms {
            self.handed_over
                .entry(observed.fence)
                .or_insert_with(|| HandOver {
                    attempt,
                    at_ms,
                    acknowledged_at_ms: observed.acknowledged_at_ms,
                    identifier: observed.returned.clone(),
                    refused: observed.outcome == Outcome::NotApplied,
                });
        }
    }
    /// The hand-overs of this write in this revision whose request may have arrived, by fence:
    /// see [`HandOver::may_have_arrived`].
    pub fn arrivals(&self) -> impl Iterator<Item = (u64, &HandOver)> {
        self.handed_over
            .iter()
            .filter(|(_, h)| h.may_have_arrived())
            .map(|(fence, h)| (*fence, h))
    }
    /// Why a later attempt sent nothing stays in the capture when the earlier one goes back on
    /// record.
    fn sent_nothing(&mut self, observed: &Observation) {
        self.unsent = Some(Unsent {
            attempt: self.claim.as_ref().map_or(0, |c| c.attempt),
            fence: observed.fence,
            outcome: observed.outcome,
            reason: observed.reason.clone(),
            at_ms: observed.at_ms,
        });
    }
    #[must_use]
    pub fn unresolved(&self) -> bool {
        self.claim.is_some()
            && self
                .observed
                .as_ref()
                .is_none_or(|o| o.outcome == Outcome::Uncertain)
    }

    /// `now` is the ledger's time. A read that ended `failed` or `missing` can be claimed again
    /// in the same revision (its cause restored); a write that ended so cannot.
    #[must_use]
    pub fn available(&self, now: u64) -> bool {
        let fence = self.claim.as_ref().map(|c| c.fence);
        let read = self
            .claim
            .as_ref()
            .is_some_and(|c| c.intent.target.is_none());
        self.wait_until_ms.is_none_or(|t| t <= now)
            && (self.claim.is_none()
                || self.observed.as_ref().is_some_and(|o| match o.outcome {
                    Outcome::NotRun | Outcome::Returned | Outcome::NotApplied => true,
                    Outcome::Failed | Outcome::Missing => read,
                    Outcome::Uncertain => self.released.is_some() && self.released == fence,
                    _ => false,
                }))
    }

    /// After a send, a new attempt must be the same write; nothing sent leaves it free.
    #[must_use]
    pub fn retry_matches(&self, intent: &Intent) -> bool {
        self.observed.as_ref().is_none_or(|o| {
            !matches!(
                o.outcome,
                Outcome::NotApplied | Outcome::Returned | Outcome::Uncertain
            )
        }) || self
            .claim
            .as_ref()
            .is_some_and(|c| c.intent.same_write(intent))
    }
}

/// Immutable references in the answer that covered a write. Unlike current coverage this
/// index survives a later answer or admission. It is not a grant.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct DecisionBasis {
    pub work_id: String,
    pub decision: RecordRef,
    pub candidate: RecordRef,
}

#[derive(Debug, Clone, Serialize)]
pub struct RoundCapture {
    pub sequence: u64,
    pub membership: Membership,
    pub genesis: Digest,
    pub head: Digest,
    pub revision: Revision,
    pub preparation: Option<Observation>,
    pub steps: BTreeMap<String, StepCapture>,
    pub closure: Option<Closure>,
    /// Read-only context from the enrolled ledger. Neither is a journal entry.
    #[serde(skip)]
    pub predecessor: Option<std::sync::Arc<RoundCapture>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_follower: Option<String>,
    pub sheet: Option<(u64, Digest)>,
    pub answers: BTreeMap<String, Coverage>,
    /// The owner's time (UTC microseconds) of the latest journaled answer for each row: when the
    /// owner spoke for a conversation answer, the answer time otherwise. A further answer for a
    /// row must be later. Kept for the whole round, across a successor.
    pub owner_time_us: BTreeMap<String, i64>,
    pub answer_sequence: u64,
    /// The dispatch history used by legacy retirement policies.
    pub sent: BTreeSet<String>,
    /// Writes that may or may not have arrived, with what a sheet row shows for each.
    pub held: BTreeMap<String, Held>,
    /// The latest ledger time this round has recorded. The time a round uses never goes back
    /// below it, even when the database's clock is set back.
    pub latest_ms: u64,
    /// The attempts that corrections replaced, oldest first: per reset step, its claim, outcome,
    /// reason and time, as they stood before the correction.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub replaced: Vec<Replaced>,
    #[serde(skip)]
    admissions: BTreeMap<Digest, Revision>,
    #[serde(skip)]
    decisions: BTreeMap<Digest, DecisionBasis>,
    #[serde(skip)]
    latest_answer: Option<Digest>,
    #[serde(skip)]
    answer_ids: BTreeSet<String>,
}
/// Journal portion of a write row. Both views start here; a reader with object custody can
/// resolve its decision and decode the files without taking another capture.
#[derive(Debug)]
pub struct WriteRow<'a> {
    pub target: &'a Target,
    pub claim: Option<&'a Claim>,
    pub settlement: Option<&'a Observation>,
    pub head: &'a Digest,
    pub decision: Option<&'a DecisionBasis>,
}

impl RoundCapture {
    #[must_use]
    pub fn write_row(&self, id: &str) -> Option<WriteRow<'_>> {
        let target = self.membership.steps.get(id)?.target.as_ref()?;
        let state = self.steps.get(id);
        let settlement = state
            .and_then(|s| s.observed.as_ref())
            .filter(|o| matches!(o.outcome, Outcome::Applied | Outcome::Correspondence));
        let claim = state
            .and_then(|s| s.claim.as_ref())
            .filter(|_| settlement.is_some() || self.held.contains_key(id));
        let coverage = claim.and_then(|c| c.intent.coverage.as_ref());
        Some(WriteRow {
            target: claim
                .and_then(|c| c.intent.target.as_ref())
                .unwrap_or(target),
            claim,
            settlement,
            head: coverage.map_or(&self.head, |c| &c.head),
            decision: coverage
                .map_or_else(|| self.latest_basis(), |c| self.answer_basis(&c.answer)),
        })
    }

    /// A link identifies history. A decision used to cover that history cannot cover a
    /// following delivery, even if the inputs have not changed.
    /// # Errors
    /// The predecessor already recorded an answer on this decision.
    pub fn check_following_decision(&self, decision: &RecordRef) -> Result<()> {
        if self.membership.follows.is_some() && self.predecessor.is_none() {
            return Err(Error::Invalid(
                "restore the predecessor before answering this following round",
            ));
        }
        if self.predecessor.as_ref().is_some_and(|a| {
            a.decisions
                .values()
                .any(|basis| basis.decision.sha256 == decision.sha256)
        }) {
            return Err(Error::Invalid(
                "decide the following round's candidate; the predecessor's decision does not cover this round",
            ));
        }
        Ok(())
    }

    #[must_use]
    pub fn admission(&self, head: &Digest) -> Option<&Revision> {
        self.admissions.get(head)
    }

    #[must_use]
    pub fn contains_admission_input(&self, input: &Bytes) -> bool {
        self.admissions
            .values()
            .any(|revision| &revision.pins == input || revision.correction.as_ref() == Some(input))
    }

    #[must_use]
    pub fn answer_basis(&self, answer: &Digest) -> Option<&DecisionBasis> {
        self.decisions.get(answer)
    }

    #[must_use]
    pub fn latest_basis(&self) -> Option<&DecisionBasis> {
        self.answer_basis(self.latest_answer.as_ref()?)
    }

    fn answered(&mut self, sequence: u64, sheet: &Sheet, raw: &str) -> Result<()> {
        self.record_answer(sheet, raw)?;
        let basis = serde_json::from_str(raw).map_err(|e| Error::Backend(e.to_string()))?;
        let answer = Digest::from_bytes(raw.as_bytes());
        self.decisions.insert(answer.clone(), basis);
        self.latest_answer = Some(answer);
        self.answer_sequence = sequence;
        Ok(())
    }

    /// # Errors
    /// Rejects a successor without its original admission.
    pub fn first(entry: Entry) -> Result<Self> {
        let Entry::Admission {
            membership: Some(membership),
            revision,
        } = entry
        else {
            return Err(Error::Unavailable);
        };
        if revision.parent.is_some() || revision.correction.is_some() {
            return Err(Error::StaleHead);
        }
        // A declared statement is one bounded line under a name.
        if membership.statements.iter().any(|(name, text)| {
            name.is_empty()
                || text.is_empty()
                || text.len() > STATEMENT_BYTES
                || text.chars().any(char::is_control)
        }) {
            return Err(Error::Invalid(
                "declare each statement as one line of bounded length under a name",
            ));
        }
        if membership
            .registrations
            .iter()
            .any(|(kind, r)| r.duplicate_harmless && Registration::lifecycle(kind).is_some())
        {
            return Err(Error::Invalid(
                "a transfer lifecycle write is not duplicate-harmless",
            ));
        }
        if membership.retirement_policy.is_some() {
            if membership
                .registrations
                .values()
                .any(|r| r.version_use.is_none())
            {
                return Err(Error::Invalid(
                    "declare version use for every registered kind",
                ));
            }
            for m in membership.steps.values() {
                let use_ = membership
                    .registrations
                    .get(&m.kind)
                    .and_then(|r| r.version_use)
                    .ok_or(Error::Invalid("member has no declared version use"))?;
                let needs_role = use_ == VersionUse::ByBoundOperation || m.kind == "ci.dispatch";
                if needs_role != m.operation.is_some()
                    || m.version_use != m.operation.as_ref().map(Operation::version_use)
                    || m.operation
                        .as_ref()
                        .is_some_and(|op| op.kind() != m.kind || m.target.is_none())
                {
                    return Err(Error::Invalid(
                        "bind the member's operation at its effective destination",
                    ));
                }
            }
        }
        let head = revision.head(&membership)?;
        let steps = membership
            .steps
            .keys()
            .map(|k| (k.clone(), StepCapture::default()))
            .collect();
        Ok(Self {
            sequence: 1,
            membership: *membership,
            genesis: head.clone(),
            admissions: BTreeMap::from([(head.clone(), revision.clone())]),
            decisions: BTreeMap::new(),
            latest_answer: None,
            head,
            revision,
            preparation: None,
            steps,
            closure: None,
            predecessor: None,
            current_follower: None,
            sheet: None,
            answers: BTreeMap::new(),
            owner_time_us: BTreeMap::new(),
            answer_sequence: 0,
            sent: BTreeSet::new(),
            held: BTreeMap::new(),
            latest_ms: 0,
            replaced: Vec::new(),
            answer_ids: BTreeSet::new(),
        })
    }

    /// # Errors
    /// A replay gap, stale head/fence, double claim or incompatible successor refuses the transition.
    pub fn append(&mut self, sequence: u64, head: &Digest, entry: Entry) -> Result<()> {
        if self.sequence.checked_add(1) != Some(sequence) || head != &self.head {
            return Err(Error::StaleHead);
        }
        if self.closure.is_some() {
            return Err(Error::Invalid("release round is closed"));
        }
        match entry {
            Entry::Admission {
                revision,
                membership: None,
            } => {
                // No successor while an earlier send may still arrive: a held write, or a
                // returned one whose first request can still land.
                if revision.parent.as_ref() != Some(head)
                    || revision.correction.is_none()
                    || revision.pins == self.revision.pins
                    || self.steps.values().any(|s| {
                        s.unresolved()
                            || s.observed
                                .as_ref()
                                .is_some_and(|o| o.outcome == Outcome::Returned)
                    })
                    || !self.held.is_empty()
                    || !self.failed()
                {
                    return Err(Error::StaleHead);
                }
                let replaced_head = self.head.clone();
                self.head = revision.head(&self.membership)?;
                self.admissions.insert(self.head.clone(), revision.clone());
                self.latest_answer = None;
                self.revision = revision;
                self.preparation = None;
                self.answers.clear();
                for (id, state) in &mut self.steps {
                    // A successor never re-sends an observed write. Verification reads the destination again.
                    if !state.observed.as_ref().is_some_and(|o| {
                        matches!(o.outcome, Outcome::Applied | Outcome::Correspondence)
                    }) {
                        // What the correction replaced stays in the capture.
                        if let (Some(claim), Some(o)) = (state.claim.take(), state.observed.take())
                        {
                            self.replaced.push(Replaced {
                                head: replaced_head.clone(),
                                sequence,
                                step: id.clone(),
                                claim,
                                outcome: o.outcome,
                                reason: o.reason,
                                at_ms: o.at_ms,
                                handed_over: std::mem::take(&mut state.handed_over),
                                in_flight: std::mem::take(&mut state.in_flight),
                            });
                        }
                        *state = StepCapture::default();
                    }
                }
            }
            Entry::Admission { .. } => return Err(Error::RequestConflict),
            Entry::Answer {
                sheet,
                authorization,
            } => self.answered(sequence, &sheet, &authorization)?,
            Entry::Closed { closure } => {
                // A claim without any observation may still be sending. A held write can be
                // retired; its version stays reserved because its send was invoked.
                if self
                    .steps
                    .values()
                    .any(|s| s.claim.is_some() && s.observed.is_none())
                {
                    return Err(Error::Invalid(
                        "reconcile unresolved claims before closing the round",
                    ));
                }
                if let Closure::Verified { probes, .. } = &closure
                    && (!self.complete()
                        || !self.membership.probes.iter().eq(probes.keys())
                        || probes.values().any(|b| b.byte_len == 0))
                {
                    return Err(Error::Invalid(
                        "release obligations or declared probes are missing",
                    ));
                }
                if let Closure::Verified { read_at_ms, .. } = &closure {
                    self.latest_ms = self.latest_ms.max(*read_at_ms);
                }
                self.closure = Some(closure);
            }
            Entry::Intent { claim } => self.claim(sequence, *claim)?,
            Entry::Observation { observed } => self.observe(observed)?,
            Entry::Returned {
                step,
                fence,
                at_ms,
                state,
                evidence,
            } => self.returned(step, fence, at_ms, state, evidence)?,
        }
        self.sequence = sequence;
        Ok(())
    }
    fn claim(&mut self, sequence: u64, claim: Claim) -> Result<()> {
        claim.intent.check(self, claim.claimed_at_ms)?;
        if self
            .preparation
            .as_ref()
            .is_none_or(|o| o.outcome != Outcome::Prepared)
            || claim.worker != self.membership.worker
            || claim.fence != sequence
            || claim.lease_until_ms <= claim.claimed_at_ms
        {
            return Err(Error::Denied);
        }
        // Two members never share a request identifier, so one reported identifier attributes
        // a destination change to at most one write.
        if let Some(request) = &claim.intent.request
            && self.steps.iter().any(|(id, s)| {
                id != &claim.intent.step
                    && s.claim
                        .as_ref()
                        .is_some_and(|c| c.intent.request.as_ref() == Some(request))
            })
        {
            return Err(Error::RequestConflict);
        }
        let held = self.held.get(&claim.intent.step).cloned();
        let state = self
            .steps
            .get_mut(&claim.intent.step)
            .ok_or(Error::Denied)?;
        // A held write is claimed again only under the owner's release, given while the
        // destination showed the write's frozen precondition and still in force.
        if held
            .as_ref()
            .is_some_and(|h| !h.releasable || state.released != Some(h.fence))
        {
            return Err(Error::RequestConflict);
        }
        // No member is claimed more often than its attempt budget, a read claimed again included.
        if !state.available(claim.claimed_at_ms)
            || claim.attempt > ATTEMPTS
            || Some(claim.attempt) != state.attempts.checked_add(1)
            || !state.retry_matches(&claim.intent)
        {
            return Err(Error::RequestConflict);
        }
        // The earlier send that may still arrive stays on record while this attempt is in flight.
        state.predecessor = match (state.claim.take(), state.observed.take()) {
            (Some(c), Some(o)) if matches!(o.outcome, Outcome::Uncertain | Outcome::Returned) => {
                Some((c, o))
            }
            _ => None,
        };
        state.attempts = claim.attempt;
        self.latest_ms = self.latest_ms.max(claim.claimed_at_ms);
        let step = claim.intent.step.clone();
        state.claim = Some(claim);
        state.released = None;
        state.wait_until_ms = None;
        state.unsent = None;
        let budget_used = state.attempts >= ATTEMPTS;
        if let Some(h) = self.held.get_mut(&step) {
            h.budget_used = budget_used;
        }
        Ok(())
    }
    fn returned(
        &mut self,
        step: String,
        fence: u64,
        at_ms: u64,
        state: Option<Digest>,
        evidence: Bytes,
    ) -> Result<()> {
        let member = self.membership.steps.get(&step).ok_or(Error::Denied)?;
        let harmless = self
            .membership
            .registrations
            .get(&member.kind)
            .is_some_and(|r| r.duplicate_harmless);
        let write = member.target.is_some();
        let current = self.steps.get_mut(&step).ok_or(Error::Denied)?;
        let claim = current.claim.as_ref().ok_or(Error::StaleHead)?;
        if !harmless
            || !write
            || !current.unresolved()
            || claim.fence != fence
            || at_ms < claim.lease_until_ms
            || state != claim.intent.before
            || evidence.byte_len == 0
            || !bounded_identifier(evidence.key.as_str())
        {
            return Err(Error::Invalid(
                "a held write returns to its intent only for a kind whose duplicate arrival is harmless, after its lease, on a reading of the frozen precondition",
            ));
        }
        // The reading that justified the return is the write's last successful reading.
        let reading = match &state {
            Some(digest) => Reading::Present {
                digest: digest.clone(),
                evidence: evidence.clone(),
                at_ms,
            },
            None => Reading::Absent {
                evidence: evidence.clone(),
                at_ms,
            },
        };
        let before = claim.intent.before.clone();
        current.record(&reading, before.as_ref());
        current.observed = Some(Observation {
            step: Some(step.clone()),
            fence,
            outcome: Outcome::Returned,
            state,
            correlation: String::new(),
            evidence: vec![evidence],
            reason: None,
            retry_after_ms: None,
            at_ms: Some(at_ms),
            handed_over_at_ms: None,
            acknowledged_at_ms: None,
            returned: None,
            reading: None,
            read_before: None,
        });
        current.released = None;
        // Its request was handed over and has not been seen to arrive.
        current.in_flight.insert(fence);
        self.latest_ms = self.latest_ms.max(at_ms);
        self.held.remove(&step);
        self.sent.insert(step);
        Ok(())
    }
    /// A reason may name only a statement the round froze from its bindings.
    fn declared(&self, observed: &Observation) -> Result<()> {
        if observed
            .reason
            .as_ref()
            .and_then(|r| r.statement.as_ref())
            .is_some_and(|name| !self.membership.statements.contains_key(name))
        {
            return Err(Error::Invalid(
                "a reason names a statement the round's bindings do not declare",
            ));
        }
        Ok(())
    }
    /// The revision's preparation: once, with bound evidence and no step's fields.
    fn prepared(&mut self, observed: Observation) -> Result<()> {
        if self.preparation.is_some()
            || !observed.typed()
            || observed.handed_over_at_ms.is_some()
            || observed.acknowledged_at_ms.is_some()
            || unbound(&observed.evidence)
            || observed.fence != 0
            || !matches!(observed.outcome, Outcome::Prepared | Outcome::Refused)
        {
            return Err(Error::RequestConflict);
        }
        if let Some(at) = observed.at_ms {
            self.latest_ms = self.latest_ms.max(at);
        }
        self.preparation = Some(observed);
        Ok(())
    }
    fn observe(&mut self, observed: Observation) -> Result<()> {
        self.declared(&observed)?;
        if let Some(step) = &observed.step {
            let state = self.steps.get_mut(step).ok_or(Error::Denied)?;
            if !state.unresolved() {
                return Err(Error::StaleHead);
            }
            let claim = state.claim.as_ref().ok_or(Error::StaleHead)?;
            observed.check(claim)?;
            if let Some(at) = observed.at_ms {
                self.latest_ms = self.latest_ms.max(at);
            }
            state.hand_over(&observed);
            let write = state
                .claim
                .as_ref()
                .is_some_and(|c| c.intent.target.is_some());
            // A read can be observed again. An uncertain write leaves through this route only
            // with destination evidence; its return to the intent is a separate entry.
            if write
                && state.observed.is_some()
                && !matches!(
                    observed.outcome,
                    Outcome::Applied | Outcome::Correspondence | Outcome::Uncertain
                )
            {
                return Err(Error::Invalid(
                    "uncertain send requires destination evidence",
                ));
            }
            if write && observed.outcome != Outcome::NotRun {
                self.sent.insert(step.clone());
            }
            if !write {
                state.observed = Some(observed);
                return Ok(());
            }
            // A provider's wait holds for the step, whatever claim is on record.
            if let Some(wait) = observed.retry_after_ms {
                state.wait_until_ms = state.wait_until_ms.max(Some(wait));
            }
            let second_send = state
                .claim
                .as_ref()
                .and_then(|c| self.membership.steps.get(&c.intent.step))
                .and_then(|m| self.membership.registrations.get(&m.kind))
                .map_or_else(String::new, |r| r.second_send.clone());
            let before = state
                .predecessor
                .as_ref()
                .map(|(c, _)| c)
                .or(state.claim.as_ref())
                .and_then(|c| c.intent.before.clone());
            for read in observed.read_before.iter().chain(&observed.reading) {
                state.record(read, before.as_ref());
                let (Reading::Present { at_ms, .. }
                | Reading::Absent { at_ms, .. }
                | Reading::Unreadable { at_ms }) = read;
                self.latest_ms = self.latest_ms.max(*at_ms);
            }
            match observed.outcome {
                Outcome::Uncertain => {
                    state.in_flight.insert(observed.fence);
                    self.held
                        .insert(step.clone(), state.held(observed.fence, second_send));
                    state.predecessor = None;
                    state.observed = Some(observed);
                }
                // This attempt was not taken: the earlier send that may still arrive is back on
                // record, with what its delivery read before the send.
                Outcome::NotRun | Outcome::NotApplied if state.predecessor.is_some() => {
                    state.sent_nothing(&observed);
                    if let Some((claim, earlier)) = state.predecessor.take() {
                        if let Some(prior) = self.held.get(step).map(|h| h.fence) {
                            self.held
                                .insert(step.clone(), state.held(prior, second_send));
                        }
                        state.claim = Some(claim);
                        state.observed = Some(earlier);
                    }
                    state.released = None;
                }
                outcome => {
                    if matches!(outcome, Outcome::Applied | Outcome::Correspondence) {
                        self.held.remove(step);
                        state.predecessor = None;
                    }
                    // The request of this claim was seen to arrive.
                    if outcome == Outcome::Applied {
                        state.in_flight.remove(&observed.fence);
                    }
                    state.released = None;
                    state.observed = Some(observed);
                }
            }
        } else {
            self.prepared(observed)?;
        }
        Ok(())
    }

    /// The round as the reading right after a send sees it: the hand-over just made is recorded
    /// for the claim's step, before the journal holds it. Nothing is appended, and a hand-over is
    /// no permit to send; an adapter reads it to attribute what it finds at the destination.
    #[must_use]
    pub fn with_hand_over(&self, claim: &Claim, hand_over: HandOver) -> Self {
        let mut r = self.clone();
        if let Some(s) = r.steps.get_mut(&claim.intent.step) {
            s.handed_over.entry(claim.fence).or_insert(hand_over);
        }
        r
    }
    /// The recorded hand-overs of `step`'s write whose request may have arrived, by fence: in
    /// this revision and in every revision a correction replaced, never one the destination
    /// refused before admission ([`HandOver::may_have_arrived`]).
    pub fn arrivals<'a>(&'a self, step: &'a str) -> impl Iterator<Item = (u64, &'a HandOver)> {
        self.steps
            .get(step)
            .into_iter()
            .flat_map(StepCapture::arrivals)
            .chain(
                self.replaced
                    .iter()
                    .filter(move |x| x.step == step)
                    .flat_map(|x| x.handed_over.iter())
                    .filter(|(_, h)| h.may_have_arrived())
                    .map(|(fence, h)| (*fence, h)),
            )
    }
    /// Whether a request of `step`'s write may have arrived at its destination, the one ground on
    /// which an adapter attributes what it finds there to this round (`applied`): a recorded
    /// hand-over that was acknowledged or whose result is unknown, in this revision or one a
    /// correction replaced ([`Self::arrivals`]). A hand-over refused before admission counts for
    /// nothing, and neither does a claim whose hand-over the journal does not show: with no
    /// other hand-over on record, what the destination shows corresponds to the write and was not
    /// made by it.
    #[must_use]
    pub fn may_have_arrived(&self, step: &str) -> bool {
        self.arrivals(step).next().is_some()
    }
    #[must_use]
    pub fn failed(&self) -> bool {
        self.preparation
            .iter()
            .chain(self.steps.values().filter_map(|s| s.observed.as_ref()))
            .any(|o| {
                matches!(
                    o.outcome,
                    Outcome::Failed | Outcome::Refused | Outcome::Missing
                )
            })
    }
    /// True once the send of any write member was invoked, whatever was recorded afterwards.
    /// Retirement then keeps the release coordinate.
    #[must_use]
    pub fn dispatched(&self) -> bool {
        !self.sent.is_empty()
    }

    #[must_use]
    pub fn lineage(&self) -> Vec<String> {
        let mut lines = Vec::new();
        if let Some(link) = &self.membership.follows {
            if let Some(a) = &self.predecessor {
                lines.push(format!(
                    "Follows {} at final head {}, sequence {}, version {}. {}",
                    link.round,
                    link.final_head,
                    link.closed_sequence,
                    a.membership.version,
                    a.version_disposition().reason
                ));
                for id in a.membership.steps.keys() {
                    if let Some(row) = a.write_row(id)
                        && let (Some(claim), Some(read)) = (row.claim, row.settlement)
                    {
                        let label = if read.outcome == Outcome::Applied {
                            "Applied by this round"
                        } else {
                            "Found in place"
                        };
                        let files = claim
                            .intent
                            .sealed
                            .iter()
                            .map(|b| format!("{} {}", b.key, b.sha256))
                            .collect::<Vec<_>>()
                            .join(", ");
                        let evidence = read
                            .evidence
                            .iter()
                            .map(|b| format!("{} {}", b.key, b.sha256))
                            .collect::<Vec<_>>()
                            .join(", ");
                        lines.push(format!("Earlier round {}, step {id}: {label} at {} {}. Files: {files}. Reading: {evidence}.", link.round, row.target.service, row.target.coordinate));
                    }
                }
            } else {
                lines.push(format!(
                    "Follows {} at final head {}. Earlier delivery evidence unavailable.",
                    link.round, link.final_head
                ));
            }
        }
        if let Some(b) = &self.current_follower {
            lines.push(format!("Current link: followed by {b}."));
        }
        lines
    }

    /// What retirement does to this round's version slot, not its present owner.
    #[must_use]
    pub fn version_disposition(&self) -> VersionDisposition {
        let closed = self.closure.is_some();
        let mut reasons = Vec::new();
        let mut unsettled = false;
        let mut irrevocable = false;
        if let Some((id, s)) = self
            .steps
            .iter()
            .find(|(_, s)| s.claim.is_some() && s.observed.is_none())
        {
            return VersionDisposition {
                released: false,
                reason: format!(
                    "{id} has a claim without an observation (fence {}). Resume after its lease to reconcile it before retiring.",
                    s.claim.as_ref().map_or(0, |c| c.fence)
                ),
            };
        }
        if matches!(self.closure, Some(Closure::Verified { .. })) {
            reasons.push("verification closed the release".to_owned());
        } else if self.membership.retirement_policy.is_none() {
            if self.dispatched() {
                reasons.push("the admission retained the version after dispatch".to_owned());
            }
        } else {
            for old in self.replaced.iter().filter(|old| !old.in_flight.is_empty()) {
                if let Some(t) = &old.claim.intent.target {
                    irrevocable = true;
                    reasons.push(format!(
                        "{} at {} {}: {:?}; outstanding fences {:?}",
                        old.step, t.service, t.coordinate, old.outcome, old.in_flight
                    ));
                }
            }
            for (id, m) in &self.membership.steps {
                let (Some(t), Some(s)) = (&m.target, self.steps.get(id)) else {
                    continue;
                };
                let outcome = s.observed.as_ref().map(|o| o.outcome);
                let pending = self.held.contains_key(id)
                    || s.unresolved()
                    || outcome == Some(Outcome::Returned);
                let spends = match self
                    .membership
                    .registrations
                    .get(&m.kind)
                    .and_then(|r| r.version_use)
                {
                    Some(VersionUse::DoesNotSpend) => false,
                    Some(VersionUse::ByBoundOperation) => m.version_use == Some(VersionUse::Spends),
                    _ => true,
                };
                let settled_spend =
                    spends && matches!(outcome, Some(Outcome::Applied | Outcome::Correspondence));
                let outstanding = !s.in_flight.is_empty();
                if pending || outstanding || settled_spend {
                    irrevocable |= settled_spend || (outstanding && !pending);
                    let state = outcome
                        .map_or_else(|| "claim without observation".into(), |o| format!("{o:?}"));
                    let fences = if outstanding {
                        format!("; outstanding fences {:?}", s.in_flight)
                    } else {
                        String::new()
                    };
                    reasons.push(format!(
                        "{id} at {} {}: {state}{fences}",
                        t.service, t.coordinate
                    ));
                    unsettled |= pending;
                }
            }
        }
        let released = reasons.is_empty();
        let reason = if released {
            let why = if self.membership.retirement_policy.is_some() {
                "no spending or unresolved write kept the version"
            } else {
                "no write was dispatched under its original retirement policy"
            };
            if closed {
                format!(
                    "Round {} released the version: {why}. This does not establish current availability.",
                    self.membership.round
                )
            } else {
                format!("Retiring now would release the version: {why}.")
            }
        } else {
            let remedy = if closed {
                "This round is closed; use a new version."
            } else if unsettled && !irrevocable {
                "Resolve these before retiring if you need this version."
            } else {
                "Use a new version for a different delivery."
            };
            format!(
                "The version stays reserved: {}. {remedy}",
                reasons.join("; ")
            )
        };
        VersionDisposition { released, reason }
    }
    #[must_use]
    pub fn complete(&self) -> bool {
        self.preparation
            .as_ref()
            .is_some_and(|o| o.outcome == Outcome::Prepared)
            && self
                .steps
                .values()
                .all(|s| s.observed.as_ref().is_some_and(|o| o.outcome.satisfies()))
    }
}

#[derive(Debug, Serialize)]
pub struct VersionDisposition {
    pub released: bool,
    pub reason: String,
}
