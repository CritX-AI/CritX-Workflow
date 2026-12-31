//! A versioned site of a release.
//!
//! `worker.deploy` makes a sealed version active, or the recorded earlier version again, and is
//! never sent while the site is open to its audience. `access.set` sets the named access rule to
//! one of its two bound values.
//!
//! Both read the same thing. A reading takes the provider's objects (the latest deployment, each
//! of its versions by identifier, the access rule), then every bound path as the audience reads
//! it, with no credential, then the provider's objects again; if they changed, or if any path
//! does not agree with one state, the site could not be read. Closed means every bound path
//! answers the bound refusal status with no content; open means every content path answers 200
//! with exactly its sealed file, with the bound redirects and headers, and 404 for the private
//! and unknown paths.
//!
//! A state names each active version by what is known of it: the sealed content a send of this
//! round created it with (its identifier as the provider returned it to that send), or, on an
//! open site, the sealed content every bound path serves; any other version by its identifier.
//! A tag on a version proves nothing. A deployment's precondition therefore binds the version by
//! identifier and the access state; an opening's binds the deployed content: deploy before
//! opening, and to compensate, close access before rolling back.
use super::cargo_adapter::{
    Curl, Evidence, Pinned, Response, address, bounded, canonical, identity, observation,
    private_directory, regular, segment, text, wait, write_atomic,
};
use super::{
    Adapter, Moment, NativeActivities, Parameters, Readback, Sent, Unit, cloudflare::Params,
};
use critx_state::release::{Claim, Observation, Outcome, RoundCapture, request_identifier};
use critx_wire::{Bytes, Digest, Sha256Hex};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
};

/// The project configuration files the deployment tool discovers from its working directory and
/// every ancestor.
pub const TOOL_CONFIGURATION: &[&str] = &["wrangler.toml", "wrangler.json", "wrangler.jsonc"];

/// An access rule as the provider stores it: who may read, and how the rule decides.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    pub decision: String,
    pub include: Value,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Access {
    pub app: String,
    pub policy: String,
    /// The rule while the site is closed to its audience.
    pub closed: Rule,
    /// The rule that opens the site to its audience.
    pub open: Rule,
    /// The status every bound path answers the audience while the site is closed, with no
    /// content.
    pub closed_status: u16,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Redirect {
    pub path: String,
    pub status: u16,
    pub location: String,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Header {
    pub path: String,
    pub name: String,
    pub value: String,
}

/// The operator's binding of the site adapters. It names files, never secret contents.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Binding {
    pub curl: Pinned,
    /// The provider's deployment tool for prebuilt content.
    pub tool: Pinned,
    /// `PATH` for the tool's interpreter; nothing else of the caller's environment is passed.
    pub search_path: String,
    /// The stable service identity the round's bindings give this site.
    pub service: String,
    /// The scheme of the provider's API and of the origin, `https` for a production site.
    pub scheme: String,
    /// The provider's API base, for example `https://api.cloudflare.com/client/v4`.
    pub api: String,
    pub account: String,
    pub worker: String,
    pub compatibility_date: String,
    /// Where the audience reads the site.
    pub origin: String,
    /// The `Host` header of a served read, when `origin` names an address.
    #[serde(default)]
    pub host: Option<String>,
    pub access: Access,
    /// Served path, and the sealed key (under `site/`) of the content served there.
    pub paths: BTreeMap<String, String>,
    #[serde(default)]
    pub redirects: Vec<Redirect>,
    /// Headers a content path answers with while the site is open.
    #[serde(default)]
    pub headers: Vec<Header>,
    /// Paths that must answer 404 while the site is open.
    #[serde(default)]
    pub private: Vec<String>,
    /// A path no version serves, which must answer 404 while the site is open.
    pub unknown: String,
    /// A file with one `Authorization: ...` header line for the provider's API. The audience's
    /// reading never carries it.
    #[serde(default)]
    pub authorization: Option<PathBuf>,
    /// A file holding the API token the deployment tool reads.
    #[serde(default)]
    pub token: Option<PathBuf>,
    pub evidence: PathBuf,
    /// The scratch directory every program call runs in. No project configuration of the
    /// deployment tool may lie in it or above it, and no link may be on its path.
    pub scratch: PathBuf,
    pub timeout_seconds: u32,
}
impl Binding {
    /// # Errors
    /// A bound program that is relative or whose digest differs, rules that cannot be told apart,
    /// a content path whose key is not under `site/`, an address with another scheme, user
    /// information or a fragment, a path or Host that is not plain, or a scratch directory that
    /// is linked or has a project configuration of the tool in it or above it. That each content
    /// path names a file the deployment seals is checked at the reading, where the sealed files
    /// are known.
    pub fn check(&self) -> Result<(), String> {
        for p in [&self.curl, &self.tool] {
            if !p.path.is_absolute() {
                return Err(format!(
                    "bind the program {} by its absolute path",
                    p.path.display()
                ));
            }
            p.check()?;
        }
        if self.access.closed == self.access.open {
            return Err("bind two different access rules: one closed, one open".into());
        }
        if self.access.closed_status == 200 {
            return Err("bind a refusal status for the closed site, not 200".into());
        }
        if self.paths.is_empty() || self.paths.contains_key(&self.unknown) {
            return Err(
                "bind at least one content path, and an unknown path that is not one".into(),
            );
        }
        if let Some((path, key)) = self
            .paths
            .iter()
            .find(|(_, key)| key.strip_prefix("site/").is_none_or(str::is_empty))
        {
            return Err(format!(
                "the content path {path} names {key}, which is not a sealed site file; bind a key under site/"
            ));
        }
        if let Some(h) = self
            .headers
            .iter()
            .find(|h| !self.paths.contains_key(&h.path))
        {
            return Err(format!(
                "the header {} is bound for {}, which is not a content path",
                h.name, h.path
            ));
        }
        address(&self.api, &self.scheme)?;
        address(&self.origin, &self.scheme)?;
        if let Some(host) = &self.host
            && (host.is_empty()
                || !host
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':')))
        {
            return Err(format!(
                "the bound Host {host} is not a plain host and port"
            ));
        }
        let paths = self
            .paths
            .keys()
            .chain(self.redirects.iter().map(|d| &d.path))
            .chain(self.private.iter())
            .chain(std::iter::once(&self.unknown));
        for path in paths {
            if !path.starts_with('/')
                || !path
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '.' | '_' | '-' | '~'))
            {
                return Err(format!(
                    "the bound path {path} is not a plain absolute path; bind it with letters, digits and / . _ - ~ only"
                ));
            }
        }
        private_directory(&self.scratch, TOOL_CONFIGURATION, "the deployment tool")?;
        Ok(())
    }
    /// The provider's API, with its bound authorization.
    fn api(&self) -> Curl<'_> {
        Curl {
            program: &self.curl,
            timeout_seconds: self.timeout_seconds,
            authorization: self.authorization.as_deref(),
            scratch: &self.scratch,
        }
    }
    /// The audience's reading: no authorization, no token, no cookie.
    fn audience(&self) -> Curl<'_> {
        Curl {
            program: &self.curl,
            timeout_seconds: self.timeout_seconds,
            authorization: None,
            scratch: &self.scratch,
        }
    }
    fn script(&self) -> String {
        format!(
            "{}/accounts/{}/workers/scripts/{}",
            self.api.trim_end_matches('/'),
            self.account,
            self.worker
        )
    }
    fn policy(&self) -> String {
        format!(
            "{}/accounts/{}/access/apps/{}/policies/{}",
            self.api.trim_end_matches('/'),
            self.account,
            self.access.app,
            self.access.policy
        )
    }
}

/// Register `worker.deploy` and `access.set` under `binding`.
/// # Errors
/// As [`Binding::check`], or a kind already registered.
pub(crate) fn register(native: &mut NativeActivities, binding: Binding) -> Result<(), String> {
    binding.check()?;
    let binding = Arc::new(binding);
    let evidence = Evidence::new(binding.evidence.clone());
    for (kind, deploy) in [("worker.deploy", true), ("access.set", false)] {
        native.register(
            kind,
            Arc::new(Site {
                binding: binding.clone(),
                evidence: evidence.clone(),
                deploy,
            }),
        )?;
    }
    Ok(())
}

/// What the site has active now, through the provider's API, each version named by its
/// identifier, with the access rule: what a deployment's precondition is frozen from when a
/// round is prepared, before any send of the round created a version.
/// # Errors
/// The provider's objects cannot be read.
pub fn active(binding: &Binding) -> Result<(Vec<(String, u32)>, Rule), String> {
    binding.curl.check()?;
    let site = Site {
        binding: Arc::new(binding.clone()),
        evidence: Evidence::new(binding.evidence.clone()),
        deploy: true,
    };
    let o = site.objects()?;
    let rule = Rule {
        decision: str_at(&o.policy, "/decision").to_owned(),
        include: o.policy.get("include").cloned().unwrap_or(Value::Null),
    };
    Ok((
        o.versions.iter().map(|(id, p)| (version(id), *p)).collect(),
        rule,
    ))
}

/// The content identity of a sealed site inventory: the hex SHA-256 of its canonical form.
/// # Errors
/// The inventory cannot be encoded.
pub fn content(sealed: &[Bytes]) -> Result<String, String> {
    let body = canonical(&serde_json::to_value(sealed).map_err(text)?)?;
    Ok(Digest::from_bytes(&body)
        .as_str()
        .trim_start_matches("sha256:")
        .to_owned())
}
/// How a state names a version that no send of the round created and no sealed content proves:
/// by its identifier.
#[must_use]
pub fn version(id: &str) -> String {
    format!("version:{id}")
}
/// The state of the site when `active` (each version named by [`content`] or [`version`], with
/// its percentage) is deployed under `rule`, and what the audience is served agrees with both.
#[must_use]
pub fn state(active: &[(String, u32)], rule: &Rule) -> Digest {
    let active: Vec<Value> = active
        .iter()
        .map(|(c, p)| json!({"content": c, "percentage": p}))
        .collect();
    Digest::from_bytes(&canonical(&json!({"active": active, "access": rule})).unwrap_or_default())
}

/// One reading of the site.
#[derive(Debug)]
struct Reading {
    active: Vec<(String, u32)>,
    rule: Rule,
    /// The access rule's name: the request identifier of the write that set it.
    name: String,
    /// The latest deployment's message: a send writes its request identifier into it.
    message: String,
    /// The step whose send made the latest deployment, as the provider identified it to that send.
    made_by: Option<String>,
    record: Value,
}
impl Reading {
    fn state(&self) -> Digest {
        state(&self.active, &self.rule)
    }
}

fn success(r: &Response, what: &str) -> Result<Value, String> {
    let v = r.json()?;
    if r.status != 200 || v.get("success").and_then(Value::as_bool) != Some(true) {
        return Err(format!("the provider answered {} for {what}", r.status));
    }
    v.get("result")
        .cloned()
        .ok_or_else(|| format!("no result for {what}"))
}
fn str_at<'v>(v: &'v Value, pointer: &str) -> &'v str {
    v.pointer(pointer)
        .and_then(Value::as_str)
        .unwrap_or_default()
}

/// The provider's objects of one reading: the latest deployment's versions by identifier, each
/// version as the provider returned it for that identifier, and the access rule.
#[derive(Debug, PartialEq)]
struct Objects {
    versions: Vec<(String, u32)>,
    record: Value,
    policy: Value,
}

/// `worker.deploy` or `access.set` at one bound site.
#[derive(Debug)]
pub struct Site {
    binding: Arc<Binding>,
    evidence: Evidence,
    deploy: bool,
}
impl Site {
    fn kind(&self) -> &'static str {
        if self.deploy {
            "worker.deploy"
        } else {
            "access.set"
        }
    }
    fn check_target(&self, params: &Parameters, claim: &Claim) -> Result<(), String> {
        match (params, self.deploy) {
            (Parameters::Cloudflare(Params::Deploy(Unit { .. })), true)
            | (Parameters::Cloudflare(Params::Access(Unit { .. })), false) => (),
            _ => return Err("these parameters belong to another kind".into()),
        }
        let target = claim
            .intent
            .target
            .as_ref()
            .ok_or("a site write needs its bound destination")?;
        if target.service != self.binding.service {
            return Err(format!(
                "the destination {} is not the bound site {}",
                target.service, self.binding.service
            ));
        }
        Ok(())
    }

    fn objects(&self) -> Result<Objects, String> {
        let b = &self.binding;
        let api = b.api();
        let deployments = success(
            &api.get(&format!("{}/deployments", b.script()), &[], false)?,
            "the deployments",
        )?;
        let latest = deployments
            .get("deployments")
            .and_then(Value::as_array)
            .and_then(|d| d.first())
            .cloned()
            .unwrap_or(Value::Null);
        let mut versions = Vec::new();
        let mut shown = Vec::new();
        for v in latest
            .get("versions")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let id = segment(
                str_at(v, "/version_id"),
                "a version identifier from the provider",
            )?;
            let percentage = v
                .get("percentage")
                .and_then(Value::as_u64)
                .filter(|p| *p <= 100)
                .and_then(|p| u32::try_from(p).ok())
                .ok_or("a deployment without a whole percentage")?;
            let version = success(
                &api.get(&format!("{}/versions/{id}", b.script()), &[], false)?,
                "a version",
            )?;
            if id.is_empty() || str_at(&version, "/id") != id {
                return Err(format!(
                    "the provider answered for another version than {id}"
                ));
            }
            versions.push((id.to_owned(), percentage));
            shown.push(version);
        }
        let policy = success(&api.get(&b.policy(), &[], false)?, "the access rule")?;
        Ok(Objects {
            versions,
            record: json!({"deployment": latest, "versions": shown}),
            policy,
        })
    }

    /// The identifiers the provider returned to this round's sends of `step`, as the round records
    /// them with each hand-over that may have arrived (`RoundCapture::arrivals`: also the one just
    /// made, in the reading right after a send, and those of a revision a correction replaced;
    /// never one refused before admission).
    fn returned<'a>(r: &'a RoundCapture, step: &'a str) -> impl Iterator<Item = &'a str> {
        r.arrivals(step)
            .filter_map(|(_, h)| h.identifier.as_deref())
    }
    /// The sealed content a send of this round created each version with: from the identifiers
    /// the round records with its hand-overs (also of a send whose activation's outcome is
    /// unknown, `Sent::Unsettled`), and from the retained records of this round's settled
    /// deployments. With the step of that send.
    fn known(&self, r: &RoundCapture) -> BTreeMap<String, (String, String)> {
        let mut out: BTreeMap<String, (String, String)> = BTreeMap::new();
        for (step, m) in &r.membership.steps {
            if m.kind != "worker.deploy" {
                continue;
            }
            let Some(s) = r.steps.get(step) else { continue };
            // Every attempt of a step sends the same sealed content.
            if let Some(c) = s
                .claim
                .iter()
                .chain(s.predecessor.iter().map(|(c, _)| c))
                .find_map(|claim| content(&claim.intent.sealed).ok())
            {
                for id in Self::returned(r, step).filter_map(|i| {
                    i.strip_prefix("version/")
                        .and_then(|rest| rest.split('/').next())
                }) {
                    out.entry(id.to_owned())
                        .or_insert((c.clone(), step.clone()));
                }
            }
            let pairs = s
                .claim
                .iter()
                .zip(s.observed.iter())
                .chain(s.predecessor.iter().map(|(c, o)| (c, o)));
            for (_, o) in pairs {
                if matches!(o.outcome, Outcome::Applied | Outcome::Correspondence) {
                    for (id, c, by) in self.settled(o) {
                        out.entry(id).or_insert((c, by));
                    }
                }
            }
        }
        out
    }
    /// The step whose send made deployment `id`, as the round records the identifier the
    /// provider returned with each hand-over.
    fn made_by(r: &RoundCapture, id: &str) -> Option<String> {
        if id.is_empty() {
            return None;
        }
        r.membership.steps.keys().find_map(|step| {
            Self::returned(r, step)
                .any(|i| i.split("deployment/").nth(1) == Some(&bounded(id)))
                .then(|| step.clone())
        })
    }
    /// The versions a settled deployment's retained reading names as created by a send.
    fn settled(&self, o: &Observation) -> Vec<(String, String, String)> {
        o.evidence
            .first()
            .and_then(|b| self.evidence.read(b))
            .and_then(|body| serde_json::from_slice::<Value>(&body).ok())
            .and_then(|v| v.get("created").and_then(Value::as_array).cloned())
            .unwrap_or_default()
            .iter()
            .filter_map(|c| {
                Some((
                    c.get("version")?.as_str()?.to_owned(),
                    c.get("content")?.as_str()?.to_owned(),
                    c.get("by")?.as_str()?.to_owned(),
                ))
            })
            .collect()
    }
    /// The sealed inventories of this round's deployments, by content identity.
    fn inventories(r: &RoundCapture) -> BTreeMap<String, Vec<Bytes>> {
        let mut out = BTreeMap::new();
        for (step, m) in &r.membership.steps {
            if m.kind != "worker.deploy" {
                continue;
            }
            let Some(s) = r.steps.get(step) else { continue };
            for claim in s.claim.iter().chain(s.predecessor.iter().map(|(c, _)| c)) {
                if claim
                    .intent
                    .sealed
                    .iter()
                    .all(|b| b.key.as_str().starts_with("site/"))
                    && let Ok(c) = content(&claim.intent.sealed)
                {
                    out.insert(c, claim.intent.sealed.clone());
                }
            }
        }
        out
    }

    /// A closed site serves no file bytes. Match its freshly read immutable version ID
    /// to the settling reading of the same sealed deployment, never to its earlier answer.
    fn shared_versions(
        &self,
        round: &RoundCapture,
        inventories: &BTreeMap<String, Vec<Bytes>>,
    ) -> Result<BTreeMap<String, String>, String> {
        let mut versions = BTreeMap::new();
        let Some(prior) = &round.predecessor else {
            return Ok(versions);
        };
        for (id, m) in &prior.membership.steps {
            if m.kind != "worker.deploy" {
                continue;
            }
            let Some(row) = prior.write_row(id) else {
                continue;
            };
            let (Some(claim), Some(read)) = (row.claim, row.settlement) else {
                continue;
            };
            if row.target.service != self.binding.service
                || !round.membership.steps.values().any(|step| {
                    step.kind == "worker.deploy" && step.target.as_ref() == Some(row.target)
                })
            {
                continue;
            }
            let label = content(&claim.intent.sealed)?;
            if inventories.get(&label) != Some(&claim.intent.sealed) {
                continue;
            }
            let adapter = |r: &RoundCapture| {
                r.membership
                    .registrations
                    .get("worker.deploy")
                    .map(|v| v.identity.clone())
            };
            if adapter(round) != adapter(prior) {
                return Err("restore the site binding used for the earlier deployment before comparing closed content".into());
            }
            let proof = read
                .evidence
                .first()
                .and_then(|b| self.evidence.read(b))
                .ok_or("restore the earlier deployment reading before comparing closed content")?;
            let doc: Value = serde_json::from_slice(&proof).map_err(text)?;
            let active = doc
                .pointer("/provider/deployment/versions")
                .and_then(Value::as_array)
                .ok_or("restore the earlier active version reading")?;
            let [one] = active.as_slice() else {
                return Err("the earlier reading does not identify a single active version".into());
            };
            let version = one
                .get("version_id")
                .and_then(Value::as_str)
                .filter(|_| one.get("percentage").and_then(Value::as_u64) == Some(100))
                .ok_or("the earlier reading does not identify the fully active version")?;
            versions.insert(version.into(), label);
        }
        Ok(versions)
    }

    fn read(&self, r: &RoundCapture) -> Result<Reading, String> {
        let first = self.objects()?;
        let rule = Rule {
            decision: str_at(&first.policy, "/decision").to_owned(),
            include: first.policy.get("include").cloned().unwrap_or(Value::Null),
        };
        // Two passes between the two readings of the provider's objects: they must agree byte
        // for byte, or the origin served more than one state during this reading.
        let served = self.served()?;
        let again = self.served()?;
        if served
            .iter()
            .map(Served::answer)
            .ne(again.iter().map(Served::answer))
        {
            return Err(
                "the site served different answers in two passes of one reading; read it again"
                    .into(),
            );
        }
        if self.objects()? != first {
            return Err("the site changed while it was read; read it again".into());
        }
        let known = self.known(r);
        let inventories = Self::inventories(r);
        let shared = if rule == self.binding.access.closed {
            self.shared_versions(r, &inventories)?
        } else {
            BTreeMap::new()
        };
        let mut active = Vec::new();
        let mut created = Vec::new();
        for (id, percentage) in &first.versions {
            let label = match known.get(id) {
                Some((c, step)) => {
                    created.push(json!({"version": id, "content": c, "by": step}));
                    c.clone()
                }
                None => shared.get(id).cloned().unwrap_or_else(|| version(id)),
            };
            active.push((label, *percentage));
        }
        let b = &self.binding;
        if rule == b.access.closed {
            closed(b, &served)?;
        } else if rule == b.access.open {
            let [(label, 100)] = active.as_mut_slice() else {
                return Err("the open site serves more than one version; read it again".into());
            };
            if let Some(sealed) = inventories.get(label.as_str()) {
                open(b, &served, sealed)?;
            } else {
                // A version no send of this round is known to have created: its content is proved
                // only by every bound path serving one sealed inventory of this round.
                *label = inventories
                    .iter()
                    .find(|(_, sealed)| open(b, &served, sealed).is_ok())
                    .map(|(c, _)| c.clone())
                    .ok_or(
                        "the open site serves content no sealed inventory of this round names",
                    )?;
            }
        } else {
            return Err("the access rule is neither of the two bound rules".into());
        }
        let latest = str_at(&first.record, "/deployment/id").to_owned();
        let made_by = Self::made_by(r, &latest);
        Ok(Reading {
            made_by,
            message: str_at(&first.record, "/deployment/annotations/workers~1message").to_owned(),
            name: str_at(&first.policy, "/name").to_owned(),
            record: json!({"provider": first.record, "access": first.policy, "served": served.iter().map(Served::record).collect::<Vec<_>>(), "created": created}),
            active,
            rule,
        })
    }

    /// Every bound path as the audience reads it.
    fn served(&self) -> Result<Vec<Served>, String> {
        let b = &self.binding;
        let audience = b.audience();
        let host: Vec<String> = b.host.iter().map(|h| format!("Host: {h}")).collect();
        let paths = b
            .paths
            .keys()
            .map(|p| (p.clone(), Role::Content))
            .chain(b.redirects.iter().map(|d| (d.path.clone(), Role::Redirect)))
            .chain(
                b.private
                    .iter()
                    .chain(std::iter::once(&b.unknown))
                    .map(|p| (p.clone(), Role::Missing)),
            );
        let mut out = Vec::new();
        for (path, role) in paths {
            let answer = audience.get(
                &format!("{}{path}", b.origin.trim_end_matches('/')),
                &host,
                false,
            )?;
            out.push(Served { path, role, answer });
        }
        Ok(out)
    }

    fn reading(&self, r: &RoundCapture) -> Result<(Reading, Bytes), String> {
        let reading = self.read(r)?;
        let proof = self.evidence.keep(
            &format!("site/{}/reading.json", self.binding.worker),
            &canonical(&reading.record)?,
        )?;
        Ok((reading, proof))
    }

    /// Run the deployment tool with one fixed argument shape, in a new empty directory of its
    /// own under the scratch directory, checked before this invocation, which is also its home;
    /// its standard output on success.
    fn tool(&self, args: &[String]) -> Result<Option<String>, String> {
        let b = &self.binding;
        let scratch = private_directory(&b.scratch, TOOL_CONFIGURATION, "the deployment tool")?;
        let dir = tempfile::tempdir_in(scratch).map_err(text)?;
        Self::tool_directory(dir.path())?;
        let mut c = b.tool.command()?;
        c.current_dir(dir.path())
            .env("PATH", &b.search_path)
            .env("HOME", dir.path())
            .env("CLOUDFLARE_API_BASE_URL", &b.api)
            .env("CLOUDFLARE_ACCOUNT_ID", &b.account)
            .env("WRANGLER_SEND_METRICS", "false")
            .args(args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(token) = &b.token {
            c.env(
                "CLOUDFLARE_API_TOKEN",
                fs::read_to_string(token).map_err(text)?.trim(),
            );
        }
        let out = c.output().map_err(text)?;
        Ok(out
            .status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).into_owned()))
    }

    fn tool_directory(dir: &Path) -> Result<(), String> {
        private_directory(dir, TOOL_CONFIGURATION, "the deployment tool")?;
        if fs::read_dir(dir).map_err(text)?.next().is_some() {
            return Err(
                "the deployment tool's new directory is not empty; nothing was sent".into(),
            );
        }
        Ok(())
    }
    fn send_deploy(
        &self,
        claim: &Claim,
        sealed: &mut [fs::File],
        request: &str,
    ) -> Result<Sent, String> {
        let b = &self.binding;
        let scratch = private_directory(&b.scratch, TOOL_CONFIGURATION, "the deployment tool")?;
        let keys = &claim.intent.sealed;
        let rolled = rollback(keys, sealed)?;
        let version = if let Some(id) = &rolled {
            segment(id, "the recorded version")?.to_owned()
        } else {
            let assets = tempfile::tempdir_in(&scratch).map_err(text)?;
            stage(keys, sealed, assets.path())?;
            let tag = content(keys)?;
            let upload = [
                "versions".to_owned(),
                "upload".to_owned(),
                format!("--name={}", b.worker),
                format!("--tag={tag}"),
                format!("--message={request}"),
                format!("--assets={}", assets.path().display()),
                format!("--compatibility-date={}", b.compatibility_date),
            ];
            let Some(id) = self.tool(&upload)?.and_then(|out| {
                out.lines()
                    .find_map(|l| l.trim().strip_prefix("Worker Version ID:"))
                    .and_then(|id| segment(id.trim(), "a version identifier").ok())
                    .map(str::to_owned)
            }) else {
                return Ok(Sent::Unknown);
            };
            id
        };
        let deploy = [
            "versions".to_owned(),
            "deploy".to_owned(),
            format!("--version-id={version}"),
            "--percentage=100".to_owned(),
            format!("--name={}", b.worker),
            format!("--message={request}"),
            "--yes".to_owned(),
        ];
        let Some(out) = self.tool(&deploy)? else {
            // The upload created a version and returned its identifier; whether the activation
            // took effect is unknown. The round keeps the identifier with this hand-over.
            return Ok(if rolled.is_some() {
                Sent::Unknown
            } else {
                Sent::Unsettled {
                    returned: format!("version/{}", bounded(&version)),
                }
            });
        };
        let made = out
            .lines()
            .find_map(|l| l.trim().strip_prefix("Deployment ID:"))
            .and_then(|id| segment(id.trim(), "a deployment identifier").ok())
            .map(str::to_owned);
        // A new version's correlation names it and, when returned, the deployment; a rollback's
        // names only the deployment, or that none was returned: it never claims a version.
        let made = made.map(|id| format!("deployment/{}", bounded(&id)));
        Ok(Sent::Accepted {
            correlation: match (rolled.is_some(), made) {
                (true, Some(d)) => format!("rollback/{d}"),
                (true, None) => "rollback/unattributed".into(),
                (false, Some(d)) => format!("version/{}/{d}", bounded(&version)),
                (false, None) => format!("version/{}", bounded(&version)),
            },
        })
    }

    fn send_access(
        &self,
        claim: &Claim,
        sealed: &mut [fs::File],
        request: &str,
    ) -> Result<Sent, String> {
        let b = &self.binding;
        let count = sealed.len();
        let (Some(reference), Some(file), 1) =
            (claim.intent.sealed.first(), sealed.first_mut(), count)
        else {
            return Err("an access change sends exactly its sealed rule".into());
        };
        if reference.key.as_str() != "access/rule.json" {
            return Err("an access change sends exactly its sealed rule".into());
        }
        let mut body = Vec::new();
        file.read_to_end(&mut body).map_err(text)?;
        let rule: Rule = serde_json::from_slice(&body).map_err(text)?;
        if rule != b.access.open && rule != b.access.closed {
            return Err("the sealed rule is neither of the two bound rules".into());
        }
        let payload = serde_json::to_vec(
            &json!({"name": request, "decision": rule.decision, "include": rule.include}),
        )
        .map_err(text)?;
        let Ok(response) = b.api().send(
            &b.policy(),
            "PUT",
            &["Content-Type: application/json".into()],
            &mut |w| w.write_all(&payload),
        ) else {
            return Ok(Sent::Unknown);
        };
        Ok(match response.status {
            200..=299 => Sent::Accepted {
                correlation: request.to_owned(),
            },
            429 => match wait(&response) {
                Some(wait_ms) => Sent::Refused {
                    proof: self.evidence.keep(
                        &format!("site/{}/access-refusal-{}.http", b.worker, claim.fence),
                        &response.record(),
                    )?,
                    wait_ms,
                },
                None => Sent::Unknown,
            },
            _ => Sent::Unknown,
        })
    }
}

/// What a bound path is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Role {
    Content,
    Redirect,
    Missing,
}
/// One bound path as the audience was served it.
#[derive(Debug)]
struct Served {
    path: String,
    role: Role,
    answer: Response,
}
impl Served {
    /// What the audience was served: the status, every header except those that change with
    /// time alone (`Date`, `Age`), and the body byte for byte.
    fn answer(&self) -> (&str, u16, Vec<(String, &str)>, &[u8]) {
        let headers = self
            .answer
            .headers
            .iter()
            .map(|(k, v)| (k.to_ascii_lowercase(), v.as_str()))
            .filter(|(k, _)| k != "date" && k != "age")
            .collect();
        (&self.path, self.answer.status, headers, &self.answer.body)
    }
    fn record(&self) -> Value {
        json!({
            "path": self.path,
            "status": self.answer.status,
            "location": self.answer.header("location"),
            "length": self.answer.body.len(),
            "sha256": Sha256Hex::from_bytes(&self.answer.body).as_str(),
        })
    }
}
/// Closed: every bound path answers the bound refusal status with no content.
fn closed(b: &Binding, served: &[Served]) -> Result<(), String> {
    match served
        .iter()
        .find(|s| s.answer.status != b.access.closed_status || !s.answer.body.is_empty())
    {
        Some(s) => Err(format!(
            "the access rule is closed, but {} answers {} with {} bytes; read it again",
            s.path,
            s.answer.status,
            s.answer.body.len()
        )),
        None => Ok(()),
    }
}
/// Open on the content `sealed`: every content path answers 200 with exactly its sealed file and
/// its bound headers, each redirect as bound, and every private and unknown path 404.
fn open(b: &Binding, served: &[Served], sealed: &[Bytes]) -> Result<(), String> {
    for s in served {
        let a = &s.answer;
        let agrees = match s.role {
            Role::Content => {
                let key = b.paths.get(&s.path).map_or("", String::as_str);
                let file = sealed.iter().find(|f| f.key.as_str() == key).ok_or_else(|| format!(
                    "the bound content path {} names {key}, which the deployed inventory does not hold; bind the path to a file the deployment seals", s.path
                ))?;
                a.status == 200
                    && Bytes::of(file.key.clone(), &a.body) == *file
                    && b.headers
                        .iter()
                        .filter(|h| h.path == s.path)
                        .all(|h| a.header(&h.name) == Some(h.value.as_str()))
            }
            Role::Redirect => b.redirects.iter().any(|d| {
                d.path == s.path
                    && a.status == d.status
                    && a.header("location") == Some(d.location.as_str())
            }),
            Role::Missing => a.status == 404,
        };
        if !agrees {
            return Err(format!(
                "the access rule is open, but {} answers {} with {} bytes, which is not the sealed state; read it again",
                s.path,
                a.status,
                a.body.len()
            ));
        }
    }
    Ok(())
}

/// The recorded version a sealed rollback record names, if the sealed inputs are one.
fn rollback(keys: &[Bytes], sealed: &mut [fs::File]) -> Result<Option<String>, String> {
    let ([only], Some(file)) = (keys, sealed.first_mut()) else {
        return Ok(None);
    };
    if only.key.as_str() != "deployment/rollback.json" {
        return Ok(None);
    }
    let mut body = Vec::new();
    file.read_to_end(&mut body).map_err(text)?;
    let record: Value = serde_json::from_slice(&body).map_err(text)?;
    let id = str_at(&record, "/version_id");
    if id.is_empty() {
        return Err("the sealed rollback names no version".into());
    }
    Ok(Some(id.to_owned()))
}
/// Copy the checked sealed site files into `assets` for the tool, checking each again.
fn stage(keys: &[Bytes], sealed: &mut [fs::File], assets: &Path) -> Result<(), String> {
    for (reference, file) in keys.iter().zip(sealed.iter_mut()) {
        let relative = reference
            .key
            .as_str()
            .strip_prefix("site/")
            .ok_or("a deployment sends only sealed site files")?;
        let mut body = Vec::new();
        file.read_to_end(&mut body).map_err(text)?;
        if &Bytes::of(reference.key.clone(), &body) != reference {
            return Err("a sealed site file changed after it was checked".into());
        }
        let path = assets.join(relative);
        fs::create_dir_all(path.parent().ok_or("a site file needs a directory")?).map_err(text)?;
        fs::File::create(&path)
            .and_then(|mut f| f.write_all(&body))
            .map_err(text)?;
    }
    Ok(())
}

/// The effect a request identifier names, as the destination shows it.
fn effect(request: &str) -> Option<Digest> {
    let (_, hex) = request.split_once('.')?;
    Digest::parse(&format!("sha256:{hex}")).ok()
}

impl Adapter for Site {
    fn identity(&self) -> Digest {
        identity(self.kind(), &*self.binding)
    }
    fn observe(
        &self,
        r: &RoundCapture,
        params: &Parameters,
        claim: &Claim,
        _moment: &Moment,
    ) -> Result<Readback, String> {
        self.check_target(params, claim)?;
        let (reading, proof) = self.reading(r)?;
        let found = reading.state();
        if found == claim.intent.after {
            // A deployment or a rollback is applied when this send made the activation: the latest
            // deployment carries the identifier the tool returned to this step's send, or the
            // request identifier this send wrote into its message. A version this send created
            // but another party activated corresponds. Access is applied when the rule carries
            // this write's request identifier.
            let applied = if self.deploy {
                reading.made_by.as_ref() == Some(&claim.intent.step)
                    || reading.message == request_identifier("deploy", &claim.intent.effect)
            } else {
                effect(&reading.name).is_some_and(|e| e == claim.intent.effect)
            };
            let mut o = observation(
                claim,
                if applied {
                    Outcome::Applied
                } else {
                    Outcome::Correspondence
                },
            );
            o.state = Some(found);
            o.correlation = if applied {
                claim.intent.effect.to_string()
            } else {
                format!("site/{}/other-write", bounded(&self.binding.worker))
            };
            o.evidence = vec![proof];
            return Ok(Readback::Observed(o));
        }
        // A deployment is never sent while the site is open, whatever precondition was frozen.
        if self.deploy
            && reading.rule == self.binding.access.open
            && claim.intent.before.as_ref() == Some(&found)
        {
            return Err("the site is open to its audience; close access before a deployment changes the served version".into());
        }
        Ok(Readback::Before {
            state: Some(found),
            proof,
            withheld: None,
        })
    }
    fn send(
        &self,
        _: &RoundCapture,
        params: &Parameters,
        claim: &Claim,
        sealed: &mut [fs::File],
    ) -> Result<Sent, String> {
        self.check_target(params, claim)?;
        let label = if self.deploy { "deploy" } else { "access" };
        let request = request_identifier(label, &claim.intent.effect);
        if self.deploy {
            self.binding.tool.check()?;
            self.send_deploy(claim, sealed, &request)
        } else {
            self.binding.curl.check()?;
            self.send_access(claim, sealed, &request)
        }
    }
}

/// The sealed inputs of an access change to `rule`.
/// # Errors
/// The record cannot be written.
pub fn access_inputs(dir: &Path, rule: &Rule) -> Result<Vec<(Bytes, fs::File)>, String> {
    let body = canonical(&serde_json::to_value(rule).map_err(text)?)?;
    sealed_record(dir, "access/rule.json", &body)
}
/// The sealed inputs of a rollback to the recorded version `id`.
/// # Errors
/// The record cannot be written.
pub fn rollback_inputs(dir: &Path, id: &str) -> Result<Vec<(Bytes, fs::File)>, String> {
    let body = canonical(&json!({"version_id": id}))?;
    sealed_record(dir, "deployment/rollback.json", &body)
}
fn sealed_record(dir: &Path, key: &str, body: &[u8]) -> Result<Vec<(Bytes, fs::File)>, String> {
    let reference = Bytes::of(critx_wire::Key::parse(key).map_err(text)?, body);
    let path = dir.join(reference.sha256.as_str());
    if regular(&path).as_deref() != Some(body) {
        write_atomic(&path, body)?;
    }
    Ok(vec![(reference, fs::File::open(&path).map_err(text)?)])
}

#[cfg(test)]
#[path = "cloudflare_tests.rs"]
pub(crate) mod tests;
