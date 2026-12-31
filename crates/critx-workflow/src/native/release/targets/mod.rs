//! Source-owned release activity registrations. A description selects a kind, never an implementation.
use critx_state::release::{Claim, Observation, Reason, Registration, RoundCapture};
use critx_wire::Digest;
use serde::Deserialize;
use std::{collections::BTreeMap, sync::Arc};

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Source {
    pub source: String,
}
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Unit {
    pub unit: String,
}
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum Selector {
    Source(Source),
    Unit(Unit),
}

// Adapter files implement these closed parameter contracts. No missing module is registered.
macro_rules! family {
    ($module:ident { $($variant:ident ($selector:ty) => $kind:literal),+ $(,)? }) => {
        pub mod $module {
            use super::*;
            #[derive(Debug, Clone, Deserialize)]
            #[serde(tag = "kind", content = "params", deny_unknown_fields)]
            pub enum Params { $(#[serde(rename = $kind)] $variant($selector)),+ }
        }
    };
}
family!(git { Project(Source) => "history.project", Scan(Source) => "history.scan", Push(Source) => "git.push", Tag(Source) => "git.tag", Replace(Source) => "history.replace", Delete(Source) => "ref.delete" });
family!(github { Create(Source) => "repo.create", Visibility(Selector) => "visibility.set", Observe(Source) => "ci.observe", Dispatch(Source) => "ci.dispatch", HostedRelease(Source) => "hosted.release", TransferCreate(Source) => "transfer.create", TransferUpload(Source) => "transfer.upload", TransferDelete(Source) => "transfer.delete", Release(Source) => "github.release", Asset(Unit) => "asset.upload" });
family!(oci { Push(Unit) => "image.push" });
family!(cargo { Resolve(Unit) => "lock.resolve", Upload(Unit) => "crate.upload" });
family!(cloudflare { Deploy(Unit) => "worker.deploy", Access(Unit) => "access.set" });
family!(native { Build(Unit) => "build", Verify(Unit) => "release.verify" });

// Adapter implementations, under names distinct from their parameter families.
#[path = "cargo.rs"]
pub mod cargo_adapter;
#[path = "cloudflare.rs"]
pub mod cloudflare_adapter;
pub mod environment;
#[path = "git.rs"]
pub mod git_adapter;
#[path = "github.rs"]
pub mod github_adapter;
#[path = "oci.rs"]
pub mod oci_adapter;

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum Parameters {
    Git(git::Params),
    Github(github::Params),
    Oci(oci::Params),
    Cargo(cargo::Params),
    Cloudflare(cloudflare::Params),
    Native(native::Params),
}

pub(crate) trait MemberReader {
    fn rehearsal(&self) -> bool;
    fn reader_kind(&self) -> &str;
}

impl MemberReader for critx_state::release::Member {
    fn rehearsal(&self) -> bool {
        self.operation == Some(critx_state::release::Operation::HostedRehearsal)
    }

    fn reader_kind(&self) -> &str {
        if self.rehearsal() {
            "ci.dispatch"
        } else {
            &self.kind
        }
    }
}

/// A read at the bound destination. Only an attributed receipt proves authorship.
#[derive(Debug)]
#[expect(
    clippy::large_enum_variant,
    reason = "J-API: one readback per adapter call; boxing the observation would change the adapter contract the adapter families are written against"
)]
pub enum Readback {
    /// The destination's current state, as this call read it: `state` (`None` when nothing is at
    /// the coordinate) and `proof`, the provider's response that shows it. A delivery sends only
    /// when `withheld` is `None` and `state` equals the frozen precondition; anything else is
    /// recorded as not run, since nothing was sent, with this reading.
    ///
    /// `withheld` is the adapter's reason to send nothing after this reading, in the same return:
    /// a category an adapter may give (`Category::adapter_may_give`): the bound owner does not
    /// own the coordinate, a provider is not at the registry yet, preparing what it sends failed,
    /// or something it needs is not available. In the claim's own delivery the host records
    /// `not_run` with that reason and this reading. A reading with a reason is never a reading
    /// that permits a send or returns a held write to its intent.
    Before {
        state: Option<Digest>,
        proof: critx_wire::Bytes,
        withheld: Option<Reason>,
    },
    /// What the destination shows. `state` is the digest of bytes read there, never a value
    /// taken from the claim; `correlation` is the identifier the provider reports for the write.
    Observed(Observation),
    /// The adapter sends nothing and could not read the destination, for a reason an adapter may
    /// give, as for `Before`. In the claim's own delivery the host records `not_run` with that
    /// reason and the destination as unreadable; anywhere else it counts as a reading that failed.
    Withheld { reason: Reason },
}

/// What a duplicate arrival of each kind does: the same sealed bytes sent a second time to the
/// same bound coordinate. `true` only where that coordinate, once written, cannot return to the
/// state the write was conditioned on, or where the kind writes nothing outside this machine. A
/// lease against an expected old value is not enough: a third party can restore the old value
/// between two arrivals. The first text is what a second send can cause, as a release sheet
/// shows it; the second is what a late arrival of an earlier request does, as a retirement and
/// the round's view show it. A kind without a declaration cannot be registered.
#[must_use]
pub fn duplicate(kind: &str) -> Option<(bool, &'static str, &'static str)> {
    local(kind).or_else(|| outside(kind))
}

/// The kinds that write nothing outside this machine.
fn local(kind: &str) -> Option<(bool, &'static str, &'static str)> {
    Some(match kind {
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
        "ci.observe" => (
            true,
            "reads the same run again; nothing outside changes",
            "reads the same run again; nothing outside changes",
        ),
        "lock.resolve" => (
            true,
            "resolves the same lock again on this machine; nothing outside changes",
            "resolves the same lock again on this machine; nothing outside changes",
        ),
        "build" => (
            true,
            "builds the same sealed inputs again; nothing outside changes",
            "builds the same sealed inputs again; nothing outside changes",
        ),
        "release.verify" => (
            true,
            "reads the destinations again; nothing outside changes",
            "reads the destinations again; nothing outside changes",
        ),
        _ => return None,
    })
}

/// The kinds that write outside this machine. Of these only a crate version is harmless.
fn outside(kind: &str) -> Option<(bool, &'static str, &'static str)> {
    Some(match kind {
        "crate.upload" => (
            true,
            "is refused without changing anything, because the registry never replaces an existing version; deleting a version is possible only under the registry's own narrow conditions, and nobody may delete it while the round is open",
            "publishes the sealed version if the registry does not hold it yet, and is refused if it does; it never replaces a published version",
        ),
        "git.push" => (
            false,
            "can move the branch again if someone restored its old commit in between, and start its checks again",
            "moves the branch to the checked commit if the branch holds the old commit it was leased against at that moment, and starts its checks",
        ),
        "git.tag" => (
            false,
            "can create the tag again if someone deleted it in between",
            "creates the tag at the checked commit if no tag of that name exists at that moment",
        ),
        "history.replace" => (
            false,
            "can replace the history again if someone restored the old objects in between",
            "replaces the history if the refs hold the old objects it was leased against at that moment",
        ),
        "ref.delete" => (
            false,
            "can delete the ref again if someone recreated it in between",
            "deletes the ref if it holds the object it was leased against at that moment",
        ),
        "repo.create" => (
            false,
            "can create a repository under a name another party took in between",
            "creates the repository if the name is free at that moment",
        ),
        "visibility.set" => (
            false,
            "can change the visibility back if someone changed it in between",
            "sets the bound visibility, even if someone changed it after this round",
        ),
        "ci.dispatch" => (
            false,
            "starts another workflow run",
            "starts a workflow run",
        ),
        "hosted.release" => (
            false,
            "starts another hosted publication run",
            "starts a hosted publication run, which writes only the listed children whose destinations lack them",
        ),
        "transfer.create" => (
            false,
            "can create a second unpublished transfer draft at the same coordinate",
            "creates another unpublished transfer draft",
        ),
        "transfer.upload" => (
            false,
            "can restore the asset if it was removed from the transfer draft",
            "uploads the sealed asset to the original transfer draft if its name is free",
        ),
        "transfer.delete" => (
            false,
            "repeats deletion of the identifier in the creation receipt, only if that identifier is present",
            "deletes the original transfer draft by identifier; a run that still appears will find no transfer and publish nothing",
        ),
        "github.release" => (
            false,
            "can create another draft release for the same tag",
            "creates a draft release for the tag",
        ),
        "asset.upload" => (
            false,
            "can upload the asset again if someone deleted it in between",
            "uploads the asset if the release holds no asset of that name at that moment",
        ),
        "image.push" => (
            false,
            "can move the image tag back if someone moved it in between",
            "moves the image tag to the sealed image, even if someone moved it after this round",
        ),
        "worker.deploy" => (
            false,
            "creates and activates another deployment version",
            "creates and activates a deployment version of the sealed files",
        ),
        "access.set" => (
            false,
            "can change the access rule back if someone changed it in between",
            "sets the bound access rule, even if someone changed it after this round",
        ),
        _ => return None,
    })
}

/// A send acknowledgment is not destination evidence. Only a proved pre-admission refusal permits retry.
#[derive(Debug)]
pub enum Sent {
    /// The provider acknowledged the request; the destination is read again before settling.
    Accepted { correlation: String },
    /// The provider refused the request before admitting it. `proof` is the provider's own
    /// refusal bytes; `wait_ms` is the wait the provider stated, as it stated it (a stated zero
    /// stays zero), a duration that the host adds to the ledger's time when it records the
    /// refusal. An empty proof or a zero wait is held as uncertain.
    Refused {
        proof: critx_wire::Bytes,
        wait_ms: u64,
    },
    /// The adapter cannot tell whether the provider admitted the request.
    Unknown,
    /// The provider returned an identifier for part of the request (for example the version a
    /// deployment's upload created), and the adapter cannot tell whether the whole request took
    /// effect. The host holds the write as uncertain, as for `Unknown`, and the round keeps the
    /// identifier with the hand-over, so that a later reading, also after a restart, can name
    /// what this request created.
    Unsettled { returned: String },
}

/// Why the host reads a destination, as the host knows it: no adapter has to infer it from what
/// it did itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Purpose {
    /// The claim's own delivery, before anything is handed over: a reading that shows the
    /// frozen precondition is followed by `Adapter::prepare` and the hand-over.
    Delivery,
    /// The reading right after this claim's request was handed over, in the same delivery.
    AfterSend,
    /// Reconciliation of an unresolved claim, after its lease ended by the ledger's clock.
    Reconciliation,
    /// `train verify` reading the destination of a settled write again.
    Verification,
}

/// What the host tells an adapter about one reading: why it reads, the ledger's time read under
/// the round's lock immediately before the call, and the lease of the claim being read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Moment {
    pub purpose: Purpose,
    pub now_ms: u64,
    pub lease_until_ms: u64,
}
/// Native adapters own provider-specific preconditions, sealed handoff and independent readback.
/// `send` receives the very stream handles checked by the host, never caller-selected paths.
pub trait Adapter: Send + Sync {
    fn identity(&self) -> Digest;
    /// Read the destination. `moment` says why the host reads, with the ledger's time and the
    /// claim's lease. A reading never prepares a request.
    /// # Errors
    /// Unavailable or inconclusive readback must never grant a resend.
    fn observe(
        &self,
        round: &RoundCapture,
        params: &Parameters,
        claim: &Claim,
        moment: &Moment,
    ) -> Result<Readback, String>;
    /// Prepare the one request `send` makes for this claim. The host calls it only in the claim's
    /// own delivery, after a reading (`reading`, the proof that reading returned) showed the
    /// frozen precondition and after the host's dispatch checks passed, and immediately before
    /// it takes the ledger's time for the hand-over. `sealed` are the handles the host checked;
    /// the host rewinds them before `send`. Whatever is prepared lives until `send` or `release`
    /// for this claim.
    /// # Errors
    /// Nothing can be prepared: nothing is sent, and the host records `not_run`.
    fn prepare(
        &self,
        round: &RoundCapture,
        params: &Parameters,
        claim: &Claim,
        reading: &critx_wire::Bytes,
        sealed: &mut [std::fs::File],
    ) -> Result<(), String> {
        let _ = (round, params, claim, reading, sealed);
        Ok(())
    }
    /// An additional deadline in the sealed request, checked at the ledger's hand-over time.
    fn within_deadline(&self, _: &RoundCapture, _: &Claim, _: u64) -> bool {
        true
    }
    /// The delivery of `claim` ended, with or without `send`: discard whatever `prepare` made
    /// for it that `send` did not take.
    fn release(&self, round: &RoundCapture, claim: &Claim) {
        let _ = (round, claim);
    }
    /// Start the request at once: the host checked the lease and the owner's answer immediately
    /// before this call, and a wait added here would fall outside that check.
    /// # Errors
    /// Refuse a changed destination or precondition; a lost reply requires readback.
    fn send(
        &self,
        round: &RoundCapture,
        params: &Parameters,
        claim: &Claim,
        sealed: &mut [std::fs::File],
    ) -> Result<Sent, String>;
}

#[derive(Default)]
pub struct NativeActivities(BTreeMap<String, Arc<dyn Adapter>>);
impl std::fmt::Debug for NativeActivities {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list().entries(self.0.keys()).finish()
    }
}
impl NativeActivities {
    /// # Errors
    /// A native host cannot replace a registration in place.
    pub fn register(&mut self, kind: &str, adapter: Arc<dyn Adapter>) -> Result<(), String> {
        if duplicate(kind).is_none() {
            return Err(format!("declare what a duplicate arrival of {kind} does"));
        }
        if version_use(kind).is_none() {
            return Err(format!("declare how {kind} uses the product version"));
        }
        let std::collections::btree_map::Entry::Vacant(slot) = self.0.entry(kind.into()) else {
            return Err(format!("duplicate activity {kind}"));
        };
        slot.insert(adapter);
        Ok(())
    }
    /// The registrations a round freezes at admission: each adapter's identity with its kind's
    /// declared duplicate behaviour.
    #[must_use]
    pub fn identities(&self) -> BTreeMap<String, Registration> {
        self.0
            .iter()
            .filter_map(|(k, a)| Some((k.clone(), registration(k, a.identity())?)))
            .collect()
    }
    /// # Errors
    /// Names the exact adapter to install if this host lacks the frozen kind.
    pub fn get(&self, kind: &str) -> Result<&dyn Adapter, String> {
        self.0.get(kind).map(AsRef::as_ref).ok_or_else(|| {
            match github_adapter::PENDING
                .iter()
                .chain(oci_adapter::PENDING)
                .find(|(k, _)| *k == kind)
            {
                Some((_, needs)) => format!(
                    "install the {kind} release adapter; this build does not implement it yet: it still needs {needs}"
                ),
                None => format!("install the {kind} release adapter"),
            }
        })
    }
}

/// Version use at settlement, independent of the consequences of a duplicate arrival.
#[must_use]
pub fn version_use(kind: &str) -> Option<critx_state::release::VersionUse> {
    use critx_state::release::VersionUse::{ByBoundOperation, DoesNotSpend, Spends};
    Some(match kind {
        "git.tag" | "crate.upload" => Spends,
        "asset.upload" | "image.push" | "github.release" | "hosted.release" => ByBoundOperation,
        "history.project" | "history.scan" | "build" | "ci.observe" | "lock.resolve"
        | "release.verify" | "git.push" | "history.replace" | "ref.delete" | "repo.create"
        | "visibility.set" | "ci.dispatch" | "worker.deploy" | "access.set" | "transfer.create"
        | "transfer.upload" | "transfer.delete" => DoesNotSpend,
        _ => return None,
    })
}

/// The registration of `kind` with `identity`, if the kind declares its duplicate behaviour.
#[must_use]
pub fn registration(kind: &str, identity: Digest) -> Option<Registration> {
    let (duplicate_harmless, second_send, late_arrival) = duplicate(kind)?;
    Some(Registration {
        version_use: Some(version_use(kind)?),
        identity,
        duplicate_harmless,
        second_send: format!("a second send {second_send}"),
        late_arrival: format!("a late arrival {late_arrival}"),
    })
}
