//! The composition's resolver: what a claim of each kind is handed (its target, the state it is
//! conditioned on, the state it intends, and its sealed files in key order), from the round's
//! frozen inputs, the judged delivery of the work the owner's answers rest on, the round's
//! journal and the preparation it recorded.
//!
//! The sealed files of a step are exactly the rows the recorder's sheet shows for it: the judged
//! inventory's members its `inputs` select, or the members under `steps/ID/` for a step without
//! inputs (`lifecycle::owner::round::sealed`). A crate upload is handed what the round's own
//! `lock.resolve` sealed, and only while those are the judged files. The table in the interface
//! notes is this file.
use super::{
    Custody,
    targets::{
        MemberReader, cargo_adapter, cloudflare_adapter,
        git_adapter::{self, Environment, UpdateRecord, refs_digest, refs_state},
        github_adapter::{self, CiDispatch, Hosted},
    },
    train_host::{PreparationError, Prepared, PreparedMember, Refusal, Resolver, Result},
};
use crate::{RepositoryRoot, release_description::ReleaseDescription};
use critx_state::release::RoundCapture;
use critx_wire::{Bytes, Digest, Key, RecordRef, canonical_json_bytes};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::Write as _,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

/// The format of what preparation produced for a round.
pub const PREPARED_FORMAT: &str = "critx.release-prepared/1";
const MAX_FROZEN: usize = 1024 * 1024;

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

/// What a site showed when the round was prepared: a deployment is conditioned on it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Active {
    pub active: Vec<(String, u32)>,
    pub rule: cloudflare_adapter::Rule,
}

/// What preparation produced: the round and revision it was prepared for, its frozen description
/// and pins, the work and the exact plan revision the owner's answers and the critic's approval
/// rest on, and what each site deployment is conditioned on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PreparedRecord {
    pub format: String,
    pub round: String,
    pub head: Digest,
    pub description: Bytes,
    pub pins: Bytes,
    pub work: Option<String>,
    pub plan: Option<RecordRef>,
    #[serde(default)]
    pub deployments: BTreeMap<String, Active>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub branches: BTreeMap<String, Vec<git_adapter::RefValue>>,
}
impl PreparedRecord {
    /// The exact bytes of a prepared record, checked against its format.
    /// # Errors
    /// Not a prepared record.
    pub fn read(body: &[u8]) -> Result<Self> {
        let r: Self = serde_json::from_slice(body).map_err(err)?;
        if r.format != PREPARED_FORMAT {
            return Err(format!("expected {PREPARED_FORMAT}"));
        }
        Ok(r)
    }
}

/// The round's frozen inputs in the private enrollment directory, by digest.
#[derive(Debug)]
pub(super) struct Frozen(pub Custody);
impl Frozen {
    pub(super) fn read(&self, b: &Bytes) -> Result<Vec<u8>> {
        let body = self
            .0
            .read(&format!("train-object-{}", b.sha256.as_str()), MAX_FROZEN)
            .map_err(|e| format!("{e}; restore {} in the private release store", b.key))?;
        if Bytes::of(b.key.clone(), &body) != *b {
            return Err(format!("restore the exact bytes of {}", b.key));
        }
        Ok(body)
    }
}
impl git_adapter::Custody for Frozen {
    fn read(&self, _: &RoundCapture, step: Option<&str>, reference: &Bytes) -> Result<Vec<u8>> {
        match step {
            None => Frozen::read(self, reference),
            Some(step) => Err(format!(
                "the resolver reads no sealed member of {step}; it reads the round's frozen inputs only"
            )),
        }
    }
}

/// Reads of a claimed write use the files retained at claim time. A read of an unclaimed
/// member can still require the resolver, but never substitutes for a missing claimed file.
pub(super) struct RoundCustody {
    pub frozen: Frozen,
    pub resolver: Arc<dyn Resolver>,
    pub sealed_dir: PathBuf,
}
impl std::fmt::Debug for RoundCustody {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RoundCustody").finish_non_exhaustive()
    }
}
impl git_adapter::Custody for RoundCustody {
    fn read(&self, round: &RoundCapture, step: Option<&str>, reference: &Bytes) -> Result<Vec<u8>> {
        let Some(step) = step else {
            return self.frozen.read(reference);
        };
        if let Some(claim) = round
            .steps
            .get(step)
            .and_then(|s| s.claim.as_ref())
            .filter(|c| c.intent.coverage.is_some())
        {
            if !claim.intent.sealed.contains(reference) {
                return Err(format!(
                    "{step} did not claim {} ({})",
                    reference.key, reference.sha256
                ));
            }
            return retained(&self.sealed_dir, reference);
        }
        let member = self.resolver.recheck(round, step)?;
        let (_, mut file) = member
            .sealed
            .into_iter()
            .find(|(b, _)| b == reference)
            .ok_or_else(|| format!("{step} seals no member {}", reference.key))?;
        let mut body = Vec::new();
        std::io::Read::read_to_end(&mut file, &mut body).map_err(err)?;
        Ok(body)
    }
}

/// The composition's resolver.
pub(super) struct Composed {
    pub frozen: Frozen,
    /// The workspace and work whose judged delivery the sealed files come from.
    pub work: Option<(RepositoryRoot, String)>,
    /// The staging root: `prepared/` and `sealed/` hold this resolver's copies by digest.
    pub staging: PathBuf,
    /// The transports, with a reader of the round's frozen inputs only: for the projection.
    pub git: Arc<Environment>,
    /// The package adapters' staging directory, where `lock.resolve` seals.
    pub packages: Option<PathBuf>,
    pub registry_service: Option<String>,
    pub site: Option<cloudflare_adapter::Binding>,
    /// Projection digests by (revision, source): a projection is rebuilt only once per revision.
    pub projections: Mutex<BTreeMap<(Digest, String), Digest>>,
}
impl std::fmt::Debug for Composed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Composed").finish_non_exhaustive()
    }
}

pub(crate) fn retained(dir: &Path, reference: &Bytes) -> Result<Vec<u8>> {
    let bytes = fs::read(dir.join(reference.sha256.as_str()))
        .map_err(|e| format!("restore {} ({}): {e}", reference.key, reference.sha256))?;
    if bytes.len() as u64 != reference.byte_len
        || Digest::from_bytes(&bytes) != reference.sha256.to_artifact_digest()
    {
        return Err(format!(
            "restore the original sealed member {}",
            reference.key
        ));
    }
    Ok(bytes)
}

/// Write `body` under `dir/<sha256>` once, and open it.
fn kept(dir: &Path, body: &[u8]) -> Result<File> {
    fs::create_dir_all(dir).map_err(err)?;
    let digest = Digest::from_bytes(body);
    let path = dir.join(digest.as_str().trim_start_matches("sha256:"));
    let fresh = match fs::read(&path) {
        Ok(existing) => existing != body,
        Err(_) => true,
    };
    if fresh {
        let mut tmp = tempfile::NamedTempFile::new_in(dir).map_err(err)?;
        tmp.write_all(body).map_err(err)?;
        tmp.as_file().sync_all().map_err(err)?;
        tmp.persist(&path).map_err(err)?;
    }
    File::open(&path).map_err(err)
}

/// The first sealed member of `format`, found by its format, never by position.
fn record<T: for<'de> Deserialize<'de>>(sealed: &[(Bytes, Vec<u8>)], format: &str) -> Result<T> {
    let mut found = sealed.iter().filter(|(_, body)| {
        serde_json::from_slice::<Value>(body)
            .ok()
            .and_then(|v| v.get("format").and_then(Value::as_str).map(|f| f == format))
            .unwrap_or(false)
    });
    match (found.next(), found.next()) {
        (Some((_, body)), None) => serde_json::from_slice(body).map_err(err),
        _ => Err(format!("seal exactly one {format} record")),
    }
}

impl Composed {
    fn description(&self, r: &RoundCapture) -> Result<ReleaseDescription> {
        ReleaseDescription::read(&self.frozen.read(&r.membership.description)?).map_err(err)
    }
    fn prepared(&self, r: &RoundCapture) -> Result<PreparedRecord> {
        let reference = r
            .preparation
            .as_ref()
            .and_then(|p| p.evidence.first())
            .ok_or("the round has no preparation on record")?;
        let path = self
            .staging
            .join("prepared")
            .join(reference.sha256.as_str());
        let body = fs::read(&path).map_err(|e| format!("{e}: restore {}", path.display()))?;
        if Bytes::of(reference.key.clone(), &body) != *reference {
            return Err("the retained preparation differs from the round's record".into());
        }
        PreparedRecord::read(&body)
    }
    /// The judged inventory's members `step` selects, with their bodies.
    fn judged(
        &self,
        r: &RoundCapture,
        desc: &ReleaseDescription,
        id: &str,
    ) -> Result<Vec<(Bytes, Vec<u8>)>> {
        let (root, work) = self
            .work
            .as_ref()
            .ok_or("bind the work the round's answers rest on in the operator's environment")?;
        let (judged, bodies) = crate::lifecycle::owner::judged_delivery(
            root,
            work,
            root,
            &root.canonical_path().join("out"),
        )
        .map_err(err)?;
        crate::lifecycle::owner::round::keep_delivered(r, desc, &judged).map_err(err)?;
        let step = desc
            .intent()
            .get("steps")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .find(|s| s.get("id").and_then(Value::as_str) == Some(id))
            .ok_or_else(|| format!("unknown step {id}"))?;
        crate::lifecycle::owner::round::sealed(step, id, &judged.inventory)
            .into_iter()
            .map(|b| {
                let body = bodies
                    .get(&b.key)
                    .ok_or_else(|| format!("the judged delivery lacks {}", b.key))?
                    .clone();
                if Bytes::of(b.key.clone(), &body) != b {
                    return Err(format!("the judged delivery's {} differs", b.key));
                }
                Ok((b, body))
            })
            .collect()
    }
    fn open(&self, sealed: Vec<(Bytes, Vec<u8>)>) -> Result<Vec<(Bytes, File)>> {
        let dir = self.staging.join("sealed");
        sealed
            .into_iter()
            .map(|(b, body)| Ok((b, kept(&dir, &body)?)))
            .collect()
    }
    fn site(&self) -> Result<&cloudflare_adapter::Binding> {
        self.site
            .as_ref()
            .ok_or_else(|| "bind the site in the operator's environment".to_owned())
    }
    fn projection(&self, r: &RoundCapture, source: &str) -> Result<Digest> {
        let key = (r.head.clone(), source.to_owned());
        if let Some(d) = self.projections.lock().map_err(err)?.get(&key) {
            return Ok(d.clone());
        }
        let (digest, _) = git_adapter::projection(&self.git, r, source)?;
        self.projections
            .lock()
            .map_err(err)?
            .insert(key, digest.clone());
        Ok(digest)
    }
    /// A site's state with `active` deployed, as the site adapter names it.
    fn site_files(&self, desc: &ReleaseDescription, r: &RoundCapture) -> Result<String> {
        let deploy = r
            .membership
            .steps
            .iter()
            .filter(|(_, m)| m.kind == "worker.deploy")
            .map(|(id, _)| id)
            .collect::<Vec<_>>();
        let [deploy] = deploy.as_slice() else {
            return Err("an access change follows exactly one deployment of the round".into());
        };
        let files: Vec<Bytes> = self
            .judged(r, desc, deploy)?
            .into_iter()
            .map(|(b, _)| b)
            .collect();
        cloudflare_adapter::content(&files)
    }
    fn publication_inputs(
        &self,
        round: &RoundCapture,
        desc: &ReleaseDescription,
        id: &str,
    ) -> Result<(Hosted, Vec<u8>)> {
        if let Some(claim) = round.steps.get(id).and_then(|s| s.claim.as_ref()) {
            let dir = self.staging.join("sealed");
            let seals = &claim.intent.sealed;
            let (_, body) = git_adapter::record_in(seals, github_adapter::HOSTED_FORMAT, |i| {
                retained(&dir, seals.get(i).ok_or("missing publication member")?)
            })?;
            let inventory = seals
                .iter()
                .find(|b| b.key.as_str().rsplit('/').next() == Some("inventory.json"))
                .ok_or("restore the original inventory")?;
            return Ok((
                serde_json::from_slice(&body).map_err(err)?,
                retained(&dir, inventory)?,
            ));
        }
        let files = self.judged(round, desc, id)?;
        let h = record(&files, github_adapter::HOSTED_FORMAT)?;
        let (_, inventory) = files
            .into_iter()
            .find(|(b, _)| b.key.as_str().rsplit('/').next() == Some("inventory.json"))
            .ok_or("seal inventory.json")?;
        Ok((h, inventory))
    }

    fn publishers(&self, round: &RoundCapture, desc: &ReleaseDescription) -> Result<()> {
        use github_adapter::inventory::Child;
        let mut owners = BTreeMap::new();
        let mut reserve = |service: String, coordinate: String, publisher: &str| -> Result<()> {
            if let Some(first) = owners.insert((service, coordinate.clone()), publisher.to_owned())
                && first != publisher
            {
                return Err(format!("{first} and {publisher} both publish {coordinate}"));
            }
            Ok(())
        };
        for (id, m) in &round.membership.steps {
            let Some(t) = &m.target else {
                continue;
            };
            if m.kind == "hosted.release" && !m.rehearsal() {
                let (record, bytes) = self.publication_inputs(round, desc, id)?;
                let (inventory, _, _) = record.resolve(&bytes, &t.coordinate)?;
                if record
                    .registry
                    .as_ref()
                    .is_some_and(|a| Some(&a.service) != self.registry_service.as_ref())
                {
                    return Err("the sealed crate registry differs from the bound reader".into());
                }
                let host = self.git.host(&t.service)?;
                if record.repository != host.repository {
                    return Err("publication repository differs from the binding".into());
                }
                let repo = format!("{}/{}", host.host, host.repository);
                for child in &inventory.children {
                    let (service, coord) = match child {
                        Child::Crate { name, version, .. } => (
                            self.registry_service
                                .clone()
                                .ok_or("bind the hosted registry reader")?,
                            format!("{name}/{version}"),
                        ),
                        Child::Image { reference, .. } => ("image".to_owned(), reference.clone()),
                        Child::ReleaseDraft { tag, .. } => (repo.clone(), tag.clone()),
                        Child::ReleaseAsset { file, .. } => {
                            (repo.clone(), format!("v{}/{file}", inventory.version))
                        }
                        Child::ReleasePublish { .. } => {
                            (repo.clone(), format!("v{}", inventory.version))
                        }
                    };
                    reserve(service, coord, id)?;
                }
            } else if matches!(
                m.kind.as_str(),
                "github.release"
                    | "asset.upload"
                    | "transfer.create"
                    | "transfer.upload"
                    | "crate.upload"
                    | "image.push"
            ) {
                let service = match m.kind.as_str() {
                    "crate.upload" => t.service.clone(),
                    "image.push" => "image".into(),
                    _ => {
                        let host = self.git.host(&t.service)?;
                        format!("{}/{}", host.host, host.repository)
                    }
                };
                reserve(service, t.coordinate.clone(), id)?;
            }
        }
        Ok(())
    }

    fn launch_states(
        m: &critx_state::release::Member,
        r: &RoundCapture,
        target: Option<&critx_state::release::Target>,
        sealed: &[(Bytes, Vec<u8>)],
    ) -> Result<(Option<Digest>, Digest)> {
        let kind = m.kind.as_str();
        Ok(match kind {
            "transfer.create" | "transfer.delete" => {
                let draft: github_adapter::Transfer =
                    record(sealed, github_adapter::TRANSFER_FORMAT)?;
                if target.is_none_or(|t| t.coordinate != draft.tag)
                    || draft.tag == format!("v{}", r.membership.version)
                {
                    return Err("bind a separate unpublished transfer coordinate".into());
                }
                if kind == "transfer.create" {
                    (None, draft.present())
                } else {
                    (Some(draft.present()), github_adapter::transfer_absent())
                }
            }
            "transfer.upload" => {
                let [(file, _)] = sealed else {
                    return Err("a transfer upload seals exactly one file".into());
                };
                (None, file.sha256.to_artifact_digest())
            }
            "hosted.release" => {
                let h: Hosted = record(sealed, github_adapter::HOSTED_FORMAT)?;
                let inv = sealed
                    .iter()
                    .find(|(b, _)| b.key.as_str().rsplit('/').next() == Some("inventory.json"))
                    .ok_or("seal the inventory bytes with the hosted record")?;
                let (inventory, open, complete) = h.resolve(
                    &inv.1,
                    &target.ok_or("publication lacks a destination")?.coordinate,
                )?;
                if let Some(role) = &m.operation {
                    use github_adapter::inventory::Child;
                    let spends = inventory.children.iter().any(|child| {
                        matches!(
                            child,
                            Child::ReleasePublish { .. }
                                | Child::Crate { .. }
                                | Child::Image { .. }
                        ) || (matches!(child, Child::ReleaseAsset { .. })
                            && *role == critx_state::release::Operation::HostedWriteOnceAssets)
                    });
                    if spends != role.spends() || m.rehearsal() {
                        return Err("the sealed publication inventory does not match the enrolled operation".into());
                    }
                }
                if inventory.version != r.membership.version {
                    return Err(
                        "the hosted inventory must match the round version and destination tag"
                            .into(),
                    );
                }
                (Some(open), complete)
            }
            _ => return Err(format!("unknown publication kind {kind}")),
        })
    }

    /// Validate the sealed dispatch against the enrolled operation and derive its state.
    fn dispatch_states(
        git: &Environment,
        round: &RoundCapture,
        m: &critx_state::release::Member,
        sealed: &[(Bytes, Vec<u8>)],
    ) -> Result<(Option<Digest>, Digest)> {
        let d: CiDispatch = record(sealed, github_adapter::CI_DISPATCH_FORMAT)?;
        if let Some(role) = &m.operation {
            let repository = &git
                .host(
                    &m.target
                        .as_ref()
                        .ok_or("bind the checks destination")?
                        .service,
                )?
                .repository;
            let workflow = match role {
                critx_state::release::Operation::HostedRehearsal if d.inputs.len() == 2 && d.inputs.get("mode").map(String::as_str) == Some("rehearse")
                    && d.inputs.get("version") == Some(&round.membership.version) => github_adapter::WORKFLOW,
                critx_state::release::Operation::ChecksWorkflow(path) => path,
                _ => return Err("a checks-only rehearsal requires the bound release workflow, version and mode=rehearse".into()),
            };
            if workflow != d.workflow || repository != &d.repository {
                return Err("the judged dispatch differs from its enrolled workflow and repository; seal the enrolled workflow and repository".into());
            }
        }
        Ok((None, github_adapter::dispatch_state(&d)))
    }

    fn states(
        &self,
        r: &RoundCapture,
        desc: &ReleaseDescription,
        id: &str,
        target: Option<&critx_state::release::Target>,
        sealed: &[(Bytes, Vec<u8>)],
    ) -> Result<(Option<Digest>, Digest)> {
        let m = r.membership.steps.get(id).ok_or("missing admitted step")?;
        let kind = m.reader_kind();
        let any = || Digest::from_bytes(id.as_bytes());
        Ok(match kind {
            "git.push" | "git.tag" | "history.replace" | "ref.delete" => {
                let u: UpdateRecord = record(sealed, git_adapter::UPDATE_FORMAT)?;
                let refs: Vec<&str> = target
                    .ok_or("a git write names its refs")?
                    .coordinate
                    .split(' ')
                    .collect();
                let value = |old: bool| -> Result<Vec<git_adapter::RefValue>> {
                    refs.iter()
                        .map(|name| {
                            let update = u
                                .updates
                                .iter()
                                .find(|x| x.reference == *name)
                                .ok_or_else(|| format!("the update names no {name}"))?;
                            Ok((
                                (*name).to_owned(),
                                if old {
                                    update.old.clone()
                                } else {
                                    update.new.clone()
                                },
                            ))
                        })
                        .collect()
                };
                let old = value(true)?;
                let new = value(false)?;
                if kind == "git.push" && r.membership.follows.is_some() {
                    let prepared = self.prepared(r)?;
                    let base = prepared
                        .branches
                        .get(id)
                        .ok_or("restore the branch reading made at preparation")?;
                    if base == &new && base != &old {
                        // Already there at preparation. Only a reading of that result can settle it.
                        let found = refs_digest(&new);
                        return Ok((Some(found.clone()), found));
                    }
                    if base != &old {
                        return Err("the judged old object differs from the observed branch; review and seal the forward move again".into());
                    }
                }
                (refs_state(&old), refs_digest(&new))
            }
            "ci.observe" => (None, any()),
            "ci.dispatch" => Self::dispatch_states(&self.git, r, m, sealed)?,
            "transfer.create" | "transfer.upload" | "transfer.delete" | "hosted.release" => {
                Self::launch_states(m, r, target, sealed)?
            }
            "worker.deploy" => {
                if sealed
                    .iter()
                    .any(|(b, _)| !b.key.as_str().starts_with("site/"))
                {
                    return Err("a deployment seals site files only; a rollback is not composed in this build".into());
                }
                let prior = self
                    .prepared(r)?
                    .deployments
                    .get(id)
                    .cloned()
                    .ok_or("the preparation recorded no site state for this deployment")?;
                let files: Vec<Bytes> = sealed.iter().map(|(b, _)| b.clone()).collect();
                let new = vec![(cloudflare_adapter::content(&files)?, 100)];
                (
                    Some(cloudflare_adapter::state(&prior.active, &prior.rule)),
                    cloudflare_adapter::state(&new, &prior.rule),
                )
            }
            "access.set" => {
                let ([(b, body)], Ok(site)) = (sealed, self.site()) else {
                    return Err("an access change seals exactly its rule".into());
                };
                if b.key.as_str() != "access/rule.json" {
                    return Err("an access change seals access/rule.json".into());
                }
                let rule: cloudflare_adapter::Rule = serde_json::from_slice(body).map_err(err)?;
                let other = if rule == site.access.open {
                    &site.access.closed
                } else if rule == site.access.closed {
                    &site.access.open
                } else {
                    return Err("the sealed rule is neither of the two bound rules".into());
                };
                let deployed = vec![(self.site_files(desc, r)?, 100)];
                (
                    Some(cloudflare_adapter::state(&deployed, other)),
                    cloudflare_adapter::state(&deployed, &rule),
                )
            }
            other => return Err(format!("no composed resolution for {other}")),
        })
    }
}

impl Resolver for Composed {
    fn prepare(
        &self,
        r: &RoundCapture,
        desc: &ReleaseDescription,
        pins: &[u8],
    ) -> Result<Prepared, PreparationError> {
        if Bytes::of(r.revision.pins.key.clone(), pins) != r.revision.pins {
            return Err(PreparationError::Unavailable);
        }
        let plan = match &self.work {
            Some((root, work)) => Some(
                crate::lifecycle::owner::round::current_plan(root, work)
                    .map_err(|_unavailable| PreparationError::Unavailable)?,
            ),
            None => None,
        };
        let mut deployments = BTreeMap::new();
        let mut branches = BTreeMap::new();
        for (id, m) in &r.membership.steps {
            if r.membership.follows.is_some() && m.kind == "git.push" {
                let source = desc
                    .intent()
                    .get("steps")
                    .and_then(Value::as_array)
                    .and_then(|steps| {
                        steps
                            .iter()
                            .find(|s| s.get("id").and_then(Value::as_str) == Some(id))
                    })
                    .and_then(|s| s.pointer("/params/source"))
                    .and_then(Value::as_str)
                    .ok_or(PreparationError::Correction)?;
                let git = git_adapter::Git::new(git_adapter::Kind::Push, self.git.clone());
                branches.insert(
                    id.clone(),
                    git.branch_values(
                        r,
                        source,
                        m.target.as_ref().ok_or(PreparationError::Correction)?,
                    )
                    .map_err(|_unreadable| PreparationError::Unavailable)?,
                );
            }
            if m.kind == "worker.deploy" {
                let (active, rule) = cloudflare_adapter::active(
                    self.site()
                        .map_err(|_unbound| PreparationError::Unavailable)?,
                )
                .map_err(|_unreadable| PreparationError::Unavailable)?;
                deployments.insert(id.clone(), Active { active, rule });
            }
        }
        let record = PreparedRecord {
            format: PREPARED_FORMAT.into(),
            round: r.membership.round.clone(),
            head: r.head.clone(),
            description: r.membership.description.clone(),
            pins: r.revision.pins.clone(),
            work: self.work.as_ref().map(|(_, w)| w.clone()),
            plan,
            deployments,
            branches,
        };
        let body =
            canonical_json_bytes(&record).map_err(|_unavailable| PreparationError::Unavailable)?;
        let reference = Bytes::of(
            Key::parse("prepared.json").map_err(|_unavailable| PreparationError::Unavailable)?,
            &body,
        );
        let dir = self.staging.join("prepared");
        fs::create_dir_all(&dir).map_err(|_unavailable| PreparationError::Unavailable)?;
        let path = dir.join(reference.sha256.as_str());
        if fs::read(&path).ok().as_deref() != Some(body.as_slice()) {
            fs::write(&path, &body).map_err(|_unavailable| PreparationError::Unavailable)?;
        }
        Ok(Prepared { reference, body })
    }
    fn recheck(&self, r: &RoundCapture, id: &str) -> Result<PreparedMember> {
        let m = r
            .membership
            .steps
            .get(id)
            .ok_or_else(|| format!("unknown step {id}"))?;
        let target = m.target.clone();
        let any = || Digest::from_bytes(id.as_bytes());
        let member = |before, after, sealed| PreparedMember {
            target: target.clone(),
            before,
            after,
            request: None,
            sealed,
        };
        let desc = self.description(r)?;
        let source = || -> Result<String> {
            desc.intent()
                .get("steps")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .find(|s| s.get("id").and_then(Value::as_str) == Some(id))
                .and_then(|s| s.pointer("/params/source"))
                .and_then(Value::as_str)
                .map(str::to_owned)
                .ok_or_else(|| format!("{id} names no source"))
        };
        if matches!(
            m.kind.as_str(),
            "hosted.release" | "crate.upload" | "transfer.create" | "transfer.upload"
        ) && r
            .membership
            .steps
            .values()
            .any(|m| m.kind == "hosted.release")
        {
            self.publishers(r, &desc)?;
        }
        Ok(match m.kind.as_str() {
            // Reads that seal nothing: their state compares nothing.
            "lock.resolve" | "history.scan" | "build" | "release.verify" => {
                member(None, any(), vec![])
            }
            "history.project" => member(None, self.projection(r, &source()?)?, vec![]),
            "crate.upload" => {
                let t = target
                    .as_ref()
                    .ok_or("a crate upload writes to a registry")?;
                let (name, version) = t
                    .coordinate
                    .split_once('/')
                    .ok_or("a crate upload's coordinate is NAME/VERSION")?;
                let staging = self
                    .packages
                    .as_ref()
                    .ok_or("bind the package adapters in the operator's environment")?;
                let (sealed, after) = cargo_adapter::upload_inputs(r, staging, name, version)?;
                // Only the files the decision judged leave: what the round sealed must be them.
                let judged: Vec<Bytes> = self
                    .judged(r, &desc, id)?
                    .into_iter()
                    .map(|(b, _)| b)
                    .collect();
                let resolved: Vec<Bytes> = sealed.iter().map(|(b, _)| b.clone()).collect();
                if judged != resolved {
                    return Err(format!(
                        "the archive the round sealed for {name} {version} is not the judged one; nothing is sent"
                    ));
                }
                member(None, after, sealed)
            }
            _ => {
                let sealed = self.judged(r, &desc, id)?;
                let (before, after) = self.states(r, &desc, id, target.as_ref(), &sealed)?;
                member(before, after, self.open(sealed)?)
            }
        })
    }
    fn reviewed_correction(
        &self,
        r: &RoundCapture,
        pins: &Bytes,
        change: &Bytes,
    ) -> Result<(), Refusal> {
        let (root, work) = self
            .work
            .as_ref()
            .ok_or_else(|| Refusal::unreviewed("bind the work the round's answers rest on"))?;
        crate::lifecycle::owner::round::reviewed_correction(
            root,
            work,
            r,
            &self
                .frozen
                .read(pins)
                .map_err(|_private| Refusal::unreviewed("the retained pins could not be read"))?,
            &self
                .frozen
                .read(change)
                .map_err(|_private| Refusal::unreviewed("the retained change could not be read"))?,
        )
    }
    fn verify(
        &self,
        r: &RoundCapture,
        description: &ReleaseDescription,
    ) -> Result<BTreeMap<String, Bytes>> {
        for (id, m) in &r.membership.steps {
            if matches!(m.kind.as_str(), "transfer.create" | "transfer.upload") {
                let o = r
                    .steps
                    .get(id)
                    .and_then(|s| s.observed.as_ref())
                    .filter(|o| o.outcome.satisfies())
                    .ok_or("transfer never settled")?;
                for evidence in &o.evidence {
                    self.git.evidence(evidence)?;
                }
            }
        }
        let validation = description
            .intent()
            .get("validation")
            .and_then(Value::as_object)
            .ok_or("the description declares no probes")?;
        let mut out = BTreeMap::new();
        for name in &r.membership.probes {
            let probe = validation
                .get(name)
                .ok_or_else(|| format!("probe {name} is not declared"))?;
            let destination = probe
                .get("destination")
                .and_then(Value::as_str)
                .ok_or_else(|| format!("probe {name} names no destination"))?;
            // The probe's evidence is the settled observation of the write to its destination;
            // the host reads every written destination again before it records verification.
            let step = description
                .intent()
                .get("steps")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter(|s| s.get("destination").and_then(Value::as_str) == Some(destination))
                .filter_map(|s| s.get("id").and_then(Value::as_str))
                .find_map(|id| {
                    r.steps
                        .get(id)
                        .and_then(|s| s.observed.as_ref())
                        .filter(|o| o.outcome.satisfies())
                        .and_then(|o| o.evidence.first().cloned())
                })
                .ok_or_else(|| {
                    format!("probe {name}: its destination {destination} is not settled")
                })?;
            out.insert(name.clone(), step);
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests;
