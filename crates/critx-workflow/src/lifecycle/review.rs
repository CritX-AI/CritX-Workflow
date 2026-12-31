//! Review saves never change a subject. Unjudged units remain unjudged.
use super::*;
use protocol::review::{Purpose, Review, Scope, Subject, Target};
mod inputs;
mod inspection;
pub(super) use inspection::inspect;
#[cfg(feature = "cli")]
pub(super) mod package;
mod routes;

pub(super) const LOCAL_SOURCES: [&str; 2] = ["host-config", "effective-account"];
const CLAIM_ROUTES: [&str; 2] = ["the command line", "the MCP review tool"];

pub(super) fn studio_actor(user: &str, source: &str) -> String {
    format!(
        "studio-{}-{}",
        source,
        &critx_wire::sha256_hex(user.as_bytes()).as_str()[..24]
    )
}

pub(super) fn claim_route(
    journal: &critx_state::store::FileStore,
    r: &Review,
    i: usize,
) -> Result<&'static str> {
    let (actor, row) = ReviewAct::Disposition(i).row(r)?;
    for route in CLAIM_ROUTES {
        let (name, bytes) = ReviewSession::statement(&r.work_id, r, &actor, route, &row)?;
        if journal
            .get_immutable(&name, &critx_wire::Digest::from_bytes(&bytes))
            .is_ok()
        {
            return Ok(route);
        }
    }
    Ok("an unverified source")
}
fn derive(
    originals: &Bodies,
    scope: &[Key],
    subjects: &[Subject],
    before: &[Subject],
    criteria: &BTreeMap<Key, Vec<String>>,
) -> Result<protocol::review::Requirements> {
    let set = store::artifacts(originals)?;
    if criteria.is_empty() {
        return Ok(protocol::review::derive_requirements(
            (subjects, &set),
            Some((before, &set)),
            &[],
        )?);
    }
    let mut requirements = protocol::review::Requirements::default();
    for k in scope {
        let after = subjects
            .iter()
            .find(|s| &s.path == k)
            .map(std::slice::from_ref)
            .unwrap_or_default();
        let old = before
            .iter()
            .find(|s| &s.path == k)
            .map(std::slice::from_ref)
            .unwrap_or_default();
        requirements.units.extend(
            protocol::review::derive_requirements(
                (after, &set),
                Some((old, &set)),
                criteria.get(k).map(Vec::as_slice).unwrap_or_default(),
            )?
            .units,
        );
    }
    Ok(requirements)
}
/// The host index selects the revision, so removing a save cannot resurrect an older one.
pub(super) fn publish(work: &Store, reference: &RecordRef, revision: u64) -> Result<()> {
    journal::record(work, reference, &[], None)?;
    journal::local(work)?.put_immutable(
        &format!("review-saves/{revision}.json"),
        &canonical_json_bytes(reference)?,
    )?;
    Ok(())
}

#[derive(Debug, thiserror::Error)]
#[error("The latest published review {key} is {problem}. Restore the published file at that path.")]
struct PublicationFault {
    key: Key,
    problem: &'static str,
}

/// Select once from the host journal, then authenticate the exact bytes used by the caller.
pub(super) fn latest_publication(work: &Store) -> Result<Option<(RecordRef, Vec<u8>)>> {
    let host = if work.read_only() {
        let Some(host) = journal::existing(work)? else {
            return Ok(None);
        };
        host
    } else {
        RepositoryRoot::open_absolute(journal::local(work)?.root())?
    };
    let dir = host.resolve(Path::new("review-saves"))?;
    if !dir.try_exists()? {
        return Ok(None);
    }
    let mut latest = None;
    for row in std::fs::read_dir(&dir)? {
        let name = row?.file_name();
        let Some(stem) = name.to_str().and_then(|s| s.strip_suffix(".json")) else {
            continue;
        };
        if stem.is_empty() || !stem.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let n = stem
            .parse::<u64>()
            .ok()
            .filter(|n| *n > 0 && !stem.starts_with('0'))
            .ok_or_else(|| {
                format!(
                    "invalid save index {}; move it out of {}",
                    git::display_path(&dir.join(&name)),
                    git::display_path(&dir)
                )
            })?;
        latest = Some(latest.map_or(n, |old: u64| old.max(n)));
    }
    let Some(n) = latest else { return Ok(None) };
    Ok(Some(publication(work, &host, n)?))
}

pub(super) fn publication(
    work: &Store,
    host: &RepositoryRoot,
    n: u64,
) -> Result<(RecordRef, Vec<u8>)> {
    let index = input_key(&format!("review-saves/{n}.json"))?;
    let reference: RecordRef = serde_json::from_value(parse(&store::regular(host, &index)?)?)
        .map_err(|e| located(index.as_str(), "", e))?;
    if reference.key != work.stage("review", "review", n)? {
        return Err(located(
            index.as_str(),
            "",
            "index does not name this work's numbered review; restore the original index",
        ));
    }
    if !work
        .root
        .resolve(Path::new(reference.key.as_str()))?
        .try_exists()?
    {
        return Err(PublicationFault {
            key: reference.key,
            problem: "missing",
        }
        .into());
    }
    let bytes = work.read(&reference.key)?;
    if bind(reference.key.clone(), &bytes, protocol::review::FORMAT) != reference
        || !journal::contains(work, &reference, &[], None)?
    {
        return Err(PublicationFault {
            key: reference.key,
            problem: "altered",
        }
        .into());
    }
    Ok((reference, bytes))
}

pub(super) fn available(work: &Store, revision: u64) -> Result<()> {
    let key = work.stage("review", "review", revision)?;
    let path = work.root.resolve(Path::new(key.as_str()))?;
    match std::fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.into()),
        Ok(_) => Err(format!("{key} is not a Workflow publication and occupies the next review name. Move it aside and try again.").into()),
    }
}
fn review_target(root: &RepositoryRoot, target: &str) -> Result<(String, bool)> {
    let is_work = store::id(target).is_ok()
        && root
            .resolve(Path::new(&format!(".critx/work/{target}")))?
            .is_dir();
    let standalone = !is_work
        && root
            .resolve(Path::new(input_key(target)?.as_str()))?
            .is_file();
    if !is_work && !standalone {
        return Err(located(
            target,
            "",
            "Select an existing work ID or a workspace-relative subject file.",
        ));
    }
    let work_id = if standalone {
        format!(
            "draft-{}",
            critx_wire::sha256_hex(target.as_bytes())
                .as_str()
                .get(..24)
                .ok_or("digest length")?
        )
    } else {
        target.into()
    };
    Ok((work_id, standalone))
}

pub(super) fn prepare_review<'a>(
    root: &'a RepositoryRoot,
    target: &str,
    draft: Option<&str>,
    studio: bool,
) -> Result<(Store<'a>, Review, Bodies, protocol::review::Requirements)> {
    let (work_id, standalone) = review_target(root, target)?;
    let work = if studio {
        Store::try_open(root, &work_id, standalone)?
    } else {
        Store::open(root, &work_id, standalone)?
    };
    let prev = if studio {
        None
    } else {
        latest_publication(&work)?
            .map(|(_, b)| protocol::review::decode(&b, &Limits::default()))
            .transpose()?
    };
    let (r, b, req) = prepare_in(&work, target, standalone, draft, prev, None)?;
    for (key, bytes) in &b {
        work.write(key, bytes, true)?;
    }
    Ok((work, r, b, req))
}

struct Originals {
    profile: RecordRef,
    scope: Scope,
    subjects: Vec<Subject>,
    baselines: Vec<Subject>,
    bodies: Bodies,
    requirements: protocol::review::Requirements,
}

fn selected_baselines(
    work: &Store<'_>,
    selection: Option<&mut Value>,
    baselines: &mut Bodies,
) -> Result<Selection> {
    let s = selected(work)?;
    if s.base_commit != s.base.commit
        || !matches!(s.base_commit.len(), 40 | 64)
        || !s.base_commit.bytes().all(|c| c.is_ascii_hexdigit())
    {
        return Err(located(
            work.key("selection/work-r1.json")?.as_str(),
            "/base_commit",
            "Restore the selection's original Git base commit or select the change again.",
        ));
    }
    if let Some(details) = selection {
        *details = inspection::selected_inputs(work, &s)?;
    }
    for path in &s.changed {
        if let Some(b) = super::base(work.root.canonical_path(), &s.base_commit, path.as_str())? {
            baselines.insert(path.clone(), b);
        }
    }
    Ok(s)
}

fn plan_inputs(
    work: &Store<'_>,
    selection: Option<&mut Value>,
    baselines: &mut Bodies,
    criteria: &mut BTreeMap<Key, Vec<String>>,
) -> Result<(Vec<Key>, RecordRef, RecordRef)> {
    let (k, p) = work.latest_plan()?;
    let mut b = plan::baseline(work, &k)?;
    if let Some(details) = selection {
        *details = json!({
            "kind":"plan", "objective":p.objective, "scope":p.scope,
            "criteria":p.criteria, "routes":p.routes, "basis":p.basis,
            "observed_commits":p.observed_commits,
        });
    }
    for subject in &p.scope.subjects {
        baselines.insert(
            subject.key.clone(),
            b.remove(&subject.key).ok_or("missing retained baseline")?,
        );
    }
    for c in p.criteria {
        criteria.entry(c.subject).or_default().push(c.id);
    }
    let paths = p
        .scope
        .outputs
        .into_iter()
        .chain(baselines.keys().cloned())
        .collect::<BTreeSet<_>>();
    Ok((
        paths.into_iter().collect(),
        p.context.profile,
        work.saved(&k, protocol::Plan::FORMAT)?,
    ))
}

/// The review writer and the read-only comparison must use the same path selection and diff.
fn originals(
    work: &Store<'_>,
    target: &str,
    standalone: bool,
    package: Option<(Bodies, Bodies)>,
    selection: Option<&mut Value>,
) -> Result<Originals> {
    let root = work.root;
    let inspecting = selection.is_some();
    let mut baselines = Bodies::new();
    let mut criteria = BTreeMap::<Key, Vec<String>>::new();
    let mut tracked = None;
    let (paths, profile, plan) = if standalone || package.is_some() {
        let (key, bytes) = protocol::BUILTIN_PROFILES
            .iter()
            .find(|(k, _)| k.contains("/quick/"))
            .ok_or("quick profile missing")?;
        let paths = if let Some((current, old)) = package {
            baselines = old;
            let paths = current
                .keys()
                .chain(baselines.keys())
                .cloned()
                .collect::<BTreeSet<_>>();
            tracked = Some(current);
            paths.into_iter().collect()
        } else {
            vec![input_key(target)?]
        };
        (
            paths,
            bind(Key::parse(key)?, bytes, protocol::Profile::FORMAT),
            None,
        )
    } else if work.list("plan")?.is_empty() {
        let s = selected_baselines(work, selection, &mut baselines)?;
        (s.changed, s.context.profile, None)
    } else {
        let (paths, profile, plan) = plan_inputs(work, selection, &mut baselines, &mut criteria)?;
        (paths, profile, Some(plan))
    };
    let mut originals = Bodies::new();
    let mut subjects = vec![];
    let mut before = vec![];
    let mut scope = vec![];
    for k in paths {
        let mut add = |v: Vec<u8>| -> Result<Subject> {
            let blob = work.key(&format!("originals/{}/{}", critx_wire::sha256_hex(&v), k))?;
            let original = Bytes::of(blob.clone(), &v);
            originals.insert(blob, v);
            Ok(Subject {
                path: k.clone(),
                original,
            })
        };
        if let Some(v) = baselines.remove(&k) {
            before.push(add(v)?)
        }
        if let Some(files) = &mut tracked {
            if let Some(body) = files.remove(&k) {
                subjects.push(add(body)?);
            }
        } else if root.resolve(Path::new(k.as_str()))?.try_exists()? {
            subjects.push(add(work.read(&k)?)?)
        } else if inspecting && before.last().is_none_or(|s| s.path != k) {
            return Err(located(
                k.as_str(),
                "",
                "No delivery or baseline for this selected path. Restore the file or revise the selection.",
            ));
        }
        if subjects.last().is_some_and(|s| s.path == k)
            || before.last().is_some_and(|s| s.path == k)
        {
            scope.push(k)
        }
    }
    if scope.is_empty() {
        return Err("no delivered subjects for review; check the selected paths and supply the delivery or its baseline".into());
    }
    let requirements = derive(&originals, &scope, &subjects, &before, &criteria)?;
    Ok(Originals {
        profile,
        scope: Scope {
            subjects: scope,
            criteria: criteria.into_values().flatten().collect(),
            plan,
        },
        subjects,
        baselines: before,
        bodies: originals,
        requirements,
    })
}

fn prepare_in(
    work: &Store,
    target: &str,
    standalone: bool,
    draft: Option<&str>,
    prev: Option<Review>,
    package: Option<(Bodies, Bodies)>,
) -> Result<(Review, Bodies, protocol::review::Requirements)> {
    let work_id = &work.work;
    let purpose = if standalone {
        Purpose::Draft
    } else {
        Purpose::DeliveredChange
    };
    let Originals {
        profile,
        scope,
        subjects,
        baselines,
        bodies,
        requirements,
    } = originals(work, target, standalone, package, None)?;
    let revised = prev.as_ref().is_some_and(|r| r.scope.plan != scope.plan);
    let n = prev.as_ref().map_or(0, |r| r.revision);
    let mut review = if let Some(source) = draft {
        let bytes = work.read(&input_key(source)?)?;
        let r = protocol::review::decode(&bytes, &Limits::default()).map_err(|error| {
            // A missing cited remark can also break another row's references. Name the loss first.
            if let Some(prev) = &prev
                && let Ok(value) = parse(&bytes)
            {
                for (i, old) in prev.remarks.iter().enumerate() {
                    if value["remarks"]
                        .get(i)
                        .and_then(|v| protocol::review::Remark::deserialize(v).ok())
                        .as_ref()
                        != Some(old)
                    {
                        return located(
                            source,
                            &format!("/remarks/{i}"),
                            format!("Keep published remark {} unchanged.", old.id),
                        );
                    }
                }
            }
            Box::new(error) as Box<dyn std::error::Error + Send + Sync>
        })?;
        if let Some(prev) = &prev {
            if revised {
                preserve_remarks(source, prev, &r, |_| false)?;
                if r.scope.plan != scope.plan {
                    return Err(located(
                        source,
                        "/scope/plan",
                        "Prepare this draft on the revised plan before publishing it.",
                    ));
                }
            } else {
                preserve_draft(source, prev, &r)?;
            }
        }
        if r.origins
            .iter()
            .any(|o| o.session.is_some() && !prev.as_ref().is_some_and(|p| p.origins.contains(o)))
        {
            return Err(located(
                source,
                "/origins",
                "session provenance cannot be imported",
            ));
        }
        if &r.work_id != work_id || r.id != "review" || r.revision != n {
            return Err("draft does not name the latest saved review".into());
        }
        r
    } else if let Some(r) = prev {
        r
    } else {
        Review {
            format: protocol::review::FORMAT.into(),
            work_id: work_id.clone(),
            id: "review".into(),
            revision: 0,
            purpose,
            profile: profile.clone(),
            scope: Scope {
                subjects: vec![],
                criteria: vec![],
                plan: None,
            },
            subjects: vec![],
            baselines: vec![],
            evidence: vec![],
            units: vec![],
            observations: vec![],
            judgements: vec![],
            waivers: vec![],
            actors: vec![],
            origins: vec![],
            remarks: vec![],
            comments: vec![],
            proposals: vec![],
            dispositions: vec![],
            edits: vec![],
        }
    };
    if revised && draft.is_none() {
        review.judgements.clear();
        review.observations.clear();
        review.waivers.clear();
        review.dispositions.clear();
        review.comments.clear();
        review.proposals.clear();
        review.edits.clear();
    }
    review.purpose = purpose;
    review.profile = profile;
    review.subjects = subjects;
    review.baselines = baselines;
    review.scope = scope;
    let old_units = std::mem::take(&mut review.units);
    review.units = requirements.units.iter().map(|r| r.unit.clone()).collect();
    critx_review::retain_remark_context(&mut review, &old_units);
    Ok((review, bodies, requirements))
}

/// Drafts may add claims, not rewrite the record to which they are being appended.
pub(super) fn preserve_draft(source: &str, prev: &Review, next: &Review) -> Result<()> {
    preserve_remarks(source, prev, next, |_| false)?;
    preserve_rows(source, prev, next, |_, _| false)
}

pub(super) fn check_publication(work: &Store, next: &Review) -> Result<()> {
    if let Some((reference, bytes)) = latest_publication(work)? {
        let prev = protocol::review::decode(&bytes, &Limits::default())?;
        if prev.revision.checked_add(1) != Some(next.revision) {
            return Err(format!(
                "{}: expected the successor of revision {}.",
                reference.key, prev.revision
            )
            .into());
        }
        if prev.scope.plan == next.scope.plan {
            preserve_draft(reference.key.as_str(), &prev, next)?;
        } else {
            preserve_remarks(reference.key.as_str(), &prev, next, |_| false)?;
        }
    }
    Ok(())
}

/// Dispositions are keyed by remark in this format. Only a witnessed studio
/// decision may replace the effective row; never infer a replacement from an omission.
pub(super) fn preserve_rows(
    source: &str,
    prev: &Review,
    next: &Review,
    replacement: impl Fn(&protocol::review::Disposition, &protocol::review::Disposition) -> bool,
) -> Result<()> {
    macro_rules! prefix {
        ($field:ident, $name:ident) => {
            for (i, old) in prev.$field.iter().enumerate() {
                if next.$field.get(i) != Some(old) {
                    return Err(located(
                        source,
                        &format!("/{}/{i}", stringify!($field)),
                        format!(
                            "{source}: Keep published {} row {} unchanged.",
                            stringify!($field),
                            old.$name
                        ),
                    ));
                }
            }
        };
    }
    prefix!(judgements, unit);
    prefix!(observations, unit);
    prefix!(comments, id);
    prefix!(waivers, unit);
    prefix!(proposals, id);
    prefix!(edits, id);
    for (i, old) in prev.dispositions.iter().enumerate() {
        if !next.dispositions.get(i).is_some_and(|new| {
            new == old || (new.id == old.id && new.remark == old.remark && replacement(old, new))
        }) {
            return Err(located(
                source,
                &format!("/dispositions/{i}"),
                format!(
                    "{source}: Keep published decision {} on {} unchanged.",
                    old.id, old.remark
                ),
            ));
        }
    }
    Ok(())
}

pub(super) fn preserve_remarks(
    source: &str,
    prev: &Review,
    next: &Review,
    derived: impl Fn(&protocol::review::Remark) -> bool,
) -> Result<()> {
    for (i, old) in prev.remarks.iter().enumerate() {
        let same = next.remarks.get(i).is_some_and(|new| {
            old == new
                || (derived(new)
                    && old.cites.is_some()
                    && statement_remark(prev, old) == statement_remark(next, new))
        });
        if !same {
            return Err(located(
                source,
                &format!("/remarks/{i}"),
                format!("{source}: Keep published remark {} unchanged.", old.id),
            ));
        }
    }
    for old in &prev.origins {
        if !next.origins.contains(old)
            || !prev
                .actors
                .iter()
                .find(|a| a.id == old.actor)
                .is_some_and(|a| next.actors.contains(a))
        {
            let remark = prev
                .remarks
                .iter()
                .find(|r| r.origin == old.id)
                .map(|r| r.id.as_str())
                .unwrap_or(&old.id);
            return Err(located(
                source,
                "/origins",
                format!("{source}: Keep the origin and actor of {remark} unchanged."),
            ));
        }
    }
    if let Some(a) = prev.actors.iter().find(|a| !next.actors.contains(a)) {
        return Err(located(
            source,
            "/actors",
            format!("{source}: Keep published actor {} unchanged.", a.id),
        ));
    }
    if let Some(e) = prev.evidence.iter().find(|e| !next.evidence.contains(e)) {
        return Err(located(
            source,
            "/evidence",
            format!("{source}: Keep published evidence {} unchanged.", e.key()),
        ));
    }
    Ok(())
}

#[derive(Default)]
pub(super) struct ReviewNotes {
    pub ignored: Vec<String>,
    pub unavailable: Option<(Key, &'static str)>,
    pub reason: Option<String>,
    pub closures: Vec<Value>,
    pub route_issues: Vec<Value>,
    pub selected_routes: Vec<routes::Selected>,
    pub examination: Option<(RecordRef, RecordRef)>,
}

pub(super) fn save(
    root: &RepositoryRoot,
    target: &str,
    draft: Option<&str>,
    mcp: bool,
) -> Result<Value> {
    let (work, mut review, originals, requirements) = prepare_review(root, target, draft, false)?;
    available(
        &work,
        review.revision.checked_add(1).ok_or("no next revision")?,
    )?;
    if draft.is_some() {
        let prior = latest_publication(&work)?
            .map(|(_, b)| protocol::review::decode(&b, &Limits::default()))
            .transpose()?;
        let route = CLAIM_ROUTES[usize::from(mcp)];
        for i in prior
            .as_ref()
            .filter(|p| p.scope.plan == review.scope.plan)
            .map_or(0, |p| p.dispositions.len())..review.dispositions.len()
        {
            let d = &mut review.dispositions[i];
            if !closing(d) {
                continue;
            }
            if d.actor == "local-editor" || d.actor.starts_with("studio-") {
                let mut claimant = review
                    .actors
                    .iter()
                    .find(|a| a.id == d.actor)
                    .ok_or("missing claimant")?
                    .clone();
                claimant.id = format!(
                    "claim-{}-{}",
                    if mcp { "mcp" } else { "cli" },
                    &critx_wire::sha256_hex(claimant.id.as_bytes()).as_str()[..24]
                );
                d.actor.clone_from(&claimant.id);
                if !review.actors.contains(&claimant) {
                    review.actors.push(claimant);
                }
            }
            let (actor, row) = ReviewAct::Disposition(i).row(&review)?;
            let (key, bytes) = ReviewSession::receipt(&work, &review, &actor, route, &row)?;
            journal::local(&work)?.put_immutable(&key, &bytes)?;
        }
    }
    save_prepared(&work, review, originals, &requirements)
}

fn save_prepared(
    work: &Store<'_>,
    review: Review,
    mut originals: Bodies,
    requirements: &protocol::review::Requirements,
) -> Result<Value> {
    let work_id = &work.work;
    let saved = critx_review::save(review)?;
    check_publication(work, saved.review())?;
    bind_annotations(work, saved.review(), &mut originals, |_, _| {})?;
    for body in originals.values() {
        work.blob(body)?;
    }
    let coverage = protocol::review::check_published(
        saved.review(),
        &store::artifacts(&originals)?,
        requirements,
    )?;
    let revision = saved.review().revision;
    let key = work.stage("review", "review", revision)?;
    work.write(
        &work.stage("review-requirements", "units", revision)?,
        &requirements.canonical_bytes()?,
        true,
    )?;
    work.write(&key, saved.bytes(), false)?;
    publish(
        work,
        &bind(key.clone(), saved.bytes(), protocol::review::FORMAT),
        revision,
    )?;
    Ok(
        json!({"work_id":work_id,"review":bind(key,saved.bytes(),protocol::review::FORMAT),"revision":revision,"unjudged":coverage.unjudged.len(),"judgements":{"basis":"claimed","credited":0,"imported":saved.review().judgements.len(),"waivers":saved.review().waivers.len()}}),
    )
}

pub(crate) fn anchor_revisions(r: &Review) -> impl Iterator<Item = &Bytes> {
    r.remarks
        .iter()
        .map(|n| &n.anchor.revision)
        .chain(r.units.iter().map(|u| &u.anchor.revision))
        .chain(r.comments.iter().filter_map(|c| match &c.target {
            protocol::review::CommentTarget::Anchor(a) => Some(&a.revision),
            protocol::review::CommentTarget::Remark(_) => None,
        }))
        .chain(r.proposals.iter().map(|p| &p.target.revision))
        .chain(r.judgements.iter().map(|j| &j.revision))
        .chain(r.observations.iter().map(|o| &o.revision))
}

fn bind_annotations(
    work: &Store<'_>,
    r: &Review,
    originals: &mut Bodies,
    mut retained: impl FnMut(&Key, Key),
) -> Result<()> {
    let mut add = |pin: &Bytes| -> Result<()> {
        if !originals.contains_key(&pin.key) {
            let (bytes, blob) = resolve_input(work, pin)?;
            if let Some(key) = blob {
                retained(&pin.key, key);
            }
            originals.insert(pin.key.clone(), bytes);
        }
        Ok(())
    };
    for origin in &r.origins {
        add(&critx_cert::raw(&origin.source))?;
    }
    for evidence in &r.evidence {
        match evidence {
            protocol::review::Evidence::Raw(b) => add(b)?,
            protocol::review::Evidence::Record(r) => add(&critx_cert::raw(r))?,
        }
    }
    for b in anchor_revisions(r) {
        add(b)?;
    }
    Ok(())
}

fn bound_input(work: &Store<'_>, b: &Bytes) -> Result<Vec<u8>> {
    Ok(resolve_input(work, b)?.0)
}

fn resolve_input(work: &Store<'_>, b: &Bytes) -> Result<(Vec<u8>, Option<Key>)> {
    if let Ok(data) = work.read(&b.key)
        && Bytes::of(b.key.clone(), &data) == *b
    {
        return Ok((data, None));
    }
    let blob = work.key(&format!("blobs/{}", b.sha256))?;
    let restore = || {
        located(
            b.key.as_str(),
            "",
            format!(
                "Review evidence binding differs. Restore {} bytes with SHA-256 {} at {} or {blob}.",
                b.byte_len, b.sha256, b.key
            ),
        )
    };
    let data = work.read(&blob).map_err(|_read| restore())?;
    if Bytes::of(b.key.clone(), &data) != *b {
        return Err(restore());
    }
    Ok((data, Some(blob)))
}
fn origin_bytes(work: &Store, r: &RecordRef) -> Result<Vec<u8>> {
    bound_input(work, &critx_cert::raw(r))
}

pub(super) fn insert_bound(bodies: &mut Bodies, key: Key, bytes: Vec<u8>) -> Result<()> {
    use std::collections::btree_map::Entry;
    match bodies.entry(key) {
        Entry::Occupied(slot) if slot.get() != &bytes => {
            Err(format!("{}: different bytes already bound at this key", slot.key()).into())
        }
        Entry::Occupied(_) => Ok(()),
        Entry::Vacant(slot) => {
            slot.insert(bytes);
            Ok(())
        }
    }
}

pub(super) fn planned_agent(p: &protocol::Plan, provider: &str, model: &str) -> bool {
    p.routes.iter().flatten().any(|r|
        r.subject == protocol::RouteSubject::Delivery
        && matches!(&r.reviewer, protocol::Actor::Agent(a) if a.provider == provider && a.model == model))
}

fn agent_origins(r: &Review) -> BTreeSet<&String> {
    let agent_actors: BTreeSet<_> = r
        .actors
        .iter()
        .filter(|a| a.kind == protocol::review::ActorKind::Agent)
        .map(|a| &a.id)
        .collect();
    r.origins
        .iter()
        .filter(|o| agent_actors.contains(&o.actor))
        .map(|o| &o.id)
        .collect()
}

fn item_text(unit: &protocol::review::Unit) -> String {
    let passage = match &unit.anchor.target {
        Target::Span { span } | Target::Element { span, .. } => {
            format!("bytes {}–{}", span.start, span.end)
        }
        Target::Section { heading } => format!("section {heading}"),
        Target::Quote { quote, .. } => format!("“{quote}”"),
    };
    format!("{}: {passage}", unit.subject)
}

fn judgement_action(plan: &protocol::Plan, independent: bool) -> String {
    if independent
        && let Some(route) = plan
            .routes
            .iter()
            .flatten()
            .find(|r| r.subject == protocol::RouteSubject::Delivery)
    {
        return match &route.reviewer {
            protocol::Actor::Person(name) => format!(
                "To count, {name} judges this item in critx-workflow review WORK --studio with person set to {name} in reviewer.json."
            ),
            protocol::Actor::Agent(a) => {
                format!("Dispatch the planned reviewer: {}/{}.", a.provider, a.model)
            }
        };
    }
    "Judge this item in critx-workflow review WORK --studio.".into()
}

impl ReviewNotes {
    fn explain(&mut self, sentence: String) {
        if self.reason.is_none() {
            self.reason = Some(sentence);
            return;
        }
        let reason = self.reason.get_or_insert_default();
        if !reason.is_empty() {
            reason.push(' ');
        }
        reason.push_str(&sentence);
    }
    pub(super) fn missed_route<'a>(
        &mut self,
        unit: &protocol::review::Unit,
        plan: &protocol::Plan,
        rows: impl Iterator<Item = &'a Value>,
    ) -> bool {
        let mut account_only = None;
        let mut dispatched = false;
        for row in rows {
            dispatched |= row.get("basis").and_then(Value::as_str) == Some("admitted-dispatch");
            account_only = Some(
                account_only.unwrap_or(true)
                    && row.get("identity_source").and_then(Value::as_str) == Some(LOCAL_SOURCES[1]),
            );
        }
        if !dispatched {
            if account_only == Some(true)
                && plan.routes.iter().flatten().any(|r| {
                    r.subject == protocol::RouteSubject::Delivery
                        && matches!(r.reviewer, protocol::Actor::Person(_))
                })
            {
                return true;
            }
            if account_only.is_some() {
                self.explain(format!(
                    "{}: {}",
                    item_text(unit),
                    judgement_action(plan, true)
                ));
            }
            return false;
        }
        let agents = plan
            .routes
            .iter()
            .flatten()
            .filter(|r| r.subject == protocol::RouteSubject::Delivery)
            .filter_map(|r| match &r.reviewer {
                protocol::Actor::Agent(a) => Some(format!("{}/{}", a.provider, a.model)),
                protocol::Actor::Person(_) => None,
            })
            .collect::<Vec<_>>();
        if agents.is_empty() {
            self.explain(format!(
                "{}: {}",
                item_text(unit),
                judgement_action(plan, true)
            ));
        } else {
            self.explain(format!(
                "{}: dispatch the planned reviewer: {}.",
                item_text(unit),
                agents.join(" or ")
            ));
        }
        false
    }
    pub(super) fn account_reason(&mut self, name: &str) {
        self.explain(format!("The route names {name}. Judgements saved as the login account do not count: set person in reviewer.json, reopen the studio and judge these items again."));
    }
}

pub(super) fn route_issues(r: &Review, routes: &routes::Examination) -> Vec<Value> {
    let agents = agent_origins(r);
    let rows: BTreeSet<_> = r
        .judgements
        .iter()
        .filter(|j| agents.contains(&j.origin))
        .map(|j| (j.unit.clone(), j.origin.clone()))
        .collect();
    let units: BTreeMap<_, _> = r.units.iter().map(|u| (&u.id, u)).collect();
    rows.into_iter().filter_map(|key| {
        let (code, message) = routes.issue(&key)?;
        let unit = units.get(&key.0)?;

        let mut issue = json!({"unit":key.0,"origin":key.1,"item":item_text(unit),"code":code,"message":message});
        if let Some(origin) = routes.counting.get(&key.0) {
            let fields = issue.as_object_mut()?;
            fields.insert("superseded_by".into(), json!(origin));
            fields.insert("message".into(), json!(format!("Superseded by dispatch {origin}; no action needed.")));
        }
        Some(issue)
    }).collect()
}

/// Re-derive selected units independently of the saved review and re-bind delivered originals before deciding.
pub(super) fn assess(
    work: &Store,
    p: &protocol::Plan,
    plan: &RecordRef,
    base: &Bodies,
    delivery: &mut Bodies,
    decision_id: &str,
    session: Option<&ReviewSession<'_>>,
    notes: &mut ReviewNotes,
) -> Result<bool> {
    let latest = match latest_publication(work) {
        Ok(published) => published,
        Err(e) => {
            let Some(fault) = e.downcast_ref::<PublicationFault>() else {
                return Err(e);
            };
            notes.unavailable = Some((fault.key.clone(), fault.problem));
            notes.reason = Some(e.to_string());
            None
        }
    };
    let ignored = &mut notes.ignored;
    let dir = work.root.resolve(Path::new(work.key("review")?.as_str()))?;
    if dir.try_exists()? {
        for row in std::fs::read_dir(dir)? {
            if ignored.len() >= Limits::default().artifacts.max_files {
                return Err("too many review files".into());
            }
            let entry = row?;
            let name = entry.file_name();
            let name = name.to_string_lossy();
            let path = format!(".critx/work/{}/review/{name}", work.work);
            if latest.as_ref().is_some_and(|(r, _)| r.key.as_str() == path) {
                continue;
            }
            if latest.is_some()
                && entry.file_type()?.is_file()
                && name.ends_with(".json")
                && let Ok(k) = input_key(&path)
                && let Ok(reference) = work.saved(&k, protocol::review::FORMAT)
                && journal::contains(work, &reference, &[], None)?
            {
                continue;
            }
            ignored.push(path);
        }
    }
    ignored.sort();
    let Some((review, data)) = latest else {
        if !notes.ignored.is_empty() && notes.unavailable.is_none() {
            notes.explain("Review files are present, but none is a publication confirmed by this checkout’s journal (review_unconfirmed). Move the listed ignored_review_files aside and save the review again".into());
        }
        return Ok(false);
    };
    let mut r = protocol::review::decode(&data, &Limits::default())?;
    if r.work_id != p.work_id || r.purpose != Purpose::DeliveredChange {
        return Ok(false);
    }
    delivery.insert(review.key.clone(), data);
    let revised = r.scope.plan.as_ref() != Some(plan);
    if revised {
        // Inspect the carried statements even before the first save on this plan.
        // Keep this input distinct from the publication; it earns no judgement credit.
        r = prepare_in(work, &work.work, false, None, Some(r), None)?.0;
    }
    let mut originals = Bodies::new();
    let expected: BTreeSet<_> = p
        .scope
        .outputs
        .iter()
        .chain(p.scope.subjects.iter().map(|b| &b.key))
        .collect();
    let paths = r.subjects.iter().map(|s| &s.path).collect::<BTreeSet<_>>();
    if paths != expected {
        return Ok(false);
    }
    for s in &r.subjects {
        let Some(b) = delivery.get(&s.path) else {
            return Ok(false);
        };
        if s.original != Bytes::of(s.original.key.clone(), b) {
            return Ok(false);
        }
        originals.insert(s.original.key.clone(), b.clone());
    }
    for s in &r.baselines {
        if !expected.contains(&s.path)
            && r.remarks
                .iter()
                .any(|n| n.anchor.document == s.path && n.anchor.revision == s.original)
        {
            continue;
        }
        let Some(b) = base.get(&s.path) else {
            return Ok(false);
        };
        if s.original != Bytes::of(s.original.key.clone(), b) {
            return Ok(false);
        }
        originals.insert(s.original.key.clone(), b.clone());
    }
    if r.baselines
        .iter()
        .map(|s| &s.path)
        .filter(|k| expected.contains(*k))
        .collect::<BTreeSet<_>>()
        != p.scope.subjects.iter().map(|b| &b.key).collect()
    {
        return Ok(false);
    }
    let mut criteria = BTreeMap::<Key, Vec<String>>::new();
    for c in &p.criteria {
        criteria
            .entry(c.subject.clone())
            .or_default()
            .push(c.id.clone());
    }
    let units = derive(
        &originals,
        &expected.into_iter().cloned().collect::<Vec<_>>(),
        &r.subjects,
        &r.baselines,
        &criteria,
    )?;
    let host_bindings = inputs::host_bindings(&originals, &r.subjects, delivery);
    insert_bound(
        &mut originals,
        review.key.clone(),
        delivery
            .get(&review.key)
            .ok_or("missing publication")?
            .clone(),
    )?;
    let mut routes = if revised {
        routes::Examination::default()
    } else {
        routes::examine(work, &r, &review, &units, &mut originals, session)?
    };
    let mut credit_rows = Vec::new();
    let mut unreceipted = BTreeSet::new();
    if let Some(session) = session {
        session.credit_rows(
            work,
            &r,
            &review,
            &mut routes,
            &mut credit_rows,
            &mut unreceipted,
        )?;
    } else {
        unreceipted.extend(ReviewSession::closing_ids(&r));
    }
    notes.route_issues = route_issues(&r, &routes);
    let journal = session.map(|_| journal::local(work)).transpose()?;
    for (i, d) in r
        .dispositions
        .iter()
        .enumerate()
        .filter(|(_, d)| unreceipted.contains(&d.id))
    {
        let actor = r
            .actors
            .iter()
            .find(|a| a.id == d.actor)
            .ok_or("missing claimant")?;
        let via = match &journal {
            Some(journal) => claim_route(journal, &r, i)?,
            None => "not checked without a review session",
        };
        notes
            .closures
            .push(json!({"decision":d.id,"remark":d.remark,"claimed_by":actor.user,"via":via}));
    }
    let witnessed_sources = r
        .origins
        .iter()
        .filter(|o| routes.witnessed.contains_key(&o.id))
        .map(|o| (o.id.clone(), o.source.clone()))
        .collect::<BTreeMap<_, _>>();
    let changed = inputs::project(work, &mut r, &mut originals, host_bindings)?;
    protocol::review::check(&r, &store::artifacts(&originals)?, &units)?;
    // A host-selected receipt pins this key as well as its bytes.
    for origin in &mut r.origins {
        if let Some(pin) = witnessed_sources.get(&origin.id) {
            origin.source.clone_from(pin);
        }
    }
    for route in &mut routes.selected {
        route.witnessed = routes.witnessed.remove(&route.origin).unwrap_or_default();
    }
    routes
        .selected
        .sort_by_key(|route| route.witnessed.is_empty());
    notes.selected_routes = routes.selected;
    let mut acts = vec![None; r.judgements.len()];
    let mut waived = BTreeSet::new();
    for row in &credit_rows {
        if let Some(index) = row["judgement"]
            .as_u64()
            .and_then(|i| usize::try_from(i).ok())
        {
            *acts.get_mut(index).ok_or("invalid credited judgement")? = Some(row);
        }
        if let Some(index) = row.get("waiver").and_then(Value::as_u64) {
            waived.insert(usize::try_from(index)?);
        }
    }
    let omitted = acts.iter().any(Option::is_none) || waived.len() != r.waivers.len();
    let mut claims = BTreeMap::<_, Vec<_>>::new();
    if omitted && session.is_some() {
        let people: BTreeMap<_, _> = r
            .actors
            .iter()
            .filter(|a| a.kind == protocol::review::ActorKind::Person)
            .map(|a| (&a.id, &a.user))
            .collect();
        let origins: BTreeMap<_, _> = r
            .origins
            .iter()
            .filter_map(|o| Some((&o.id, *people.get(&o.actor)?)))
            .collect();
        for (index, (j, act)) in r.judgements.iter().zip(&acts).enumerate() {
            if act.is_none()
                && let Some(person) = origins.get(&j.origin)
            {
                claims
                    .entry(j.unit.clone())
                    .or_default()
                    .push(("judgement", index, *person));
            }
        }
        for (index, w) in r.waivers.iter().enumerate() {
            if !waived.contains(&index)
                && let Some(person) = people.get(&w.actor)
            {
                claims
                    .entry(w.unit.clone())
                    .or_default()
                    .push(("waiver", index, *person));
            }
        }
    }
    if omitted {
        let mut indexes = (0..r.waivers.len()).map(|i| waived.contains(&i));
        r.waivers.retain(|_| indexes.next() == Some(true));
        let mut rows = acts.iter();
        r.judgements
            .retain(|_| rows.next().is_some_and(Option::is_some));
        acts.retain(Option::is_some);
    }
    let uk = work.stage("review-requirements", "units", r.revision)?;
    let bytes = units.canonical_bytes()?;
    let selected = bind(uk.clone(), &bytes, protocol::review::REQUIREMENTS_FORMAT);
    insert_bound(&mut originals, uk, bytes)?;
    // Filter unsupported acts from the examination, not the original publication.
    let examined = if !revised && !changed && !omitted && unreceipted.is_empty() {
        review.clone()
    } else {
        let mut dependents = BTreeMap::<_, Vec<_>>::new();
        for d in &r.dispositions {
            if let protocol::review::Action::Resolve {
                support: protocol::review::Resolution::Disposition(id),
                ..
            } = &d.action
            {
                dependents
                    .entry(id.as_str())
                    .or_default()
                    .push(d.id.as_str());
            }
        }
        let mut pending: Vec<_> = unreceipted.iter().cloned().collect();
        while let Some(id) = pending.pop() {
            for &child in dependents.get(id.as_str()).into_iter().flatten() {
                if unreceipted.insert(child.to_owned()) {
                    pending.push(child.to_owned());
                }
            }
        }
        r.dispositions.retain(|d| !unreceipted.contains(&d.id));
        review_input(
            work,
            &r,
            "review-examination-input",
            decision_id,
            &mut originals,
        )?
    };
    let independent =
        p.context.risk_class != protocol::RiskClass::Routine || plan::needs_critic(p, base)?;
    let mut route_met = !independent;
    if independent {
        let routes = p
            .routes
            .iter()
            .flatten()
            .filter(|route| route.subject == protocol::RouteSubject::Delivery)
            .collect::<Vec<_>>();
        let checked = protocol::review::check(&r, &store::artifacts(&originals)?, &units)?;
        let by_judgement: BTreeMap<_, _> = r
            .judgements
            .iter()
            .zip(&acts)
            .filter_map(|(j, act)| Some((std::ptr::from_ref(j), (*act)?)))
            .collect();
        let credit_for =
            |j: &protocol::review::Judgement| by_judgement.get(&std::ptr::from_ref(j)).copied();
        let mut account_only = false;
        route_met = true;
        for u in units.units.iter().filter(|u| u.judge) {
            let met = checked.current.iter().any(|((id, origin), j)| {
                *id == u.unit.id
                    && r.origins.iter().find(|o| o.id == *origin).is_some_and(|o| {
                        let actor = r.actors.iter().find(|a| a.id == o.actor);
                        routes.iter().any(|route| match &route.reviewer {
                            protocol::Actor::Person(name) => actor.is_some_and(|a| {
                                a.kind == protocol::review::ActorKind::Person
                                    && a.user == *name
                                    && credit_for(j).is_some_and(|row| {
                                        row["basis"] == "attested"
                                            || row["identity_source"] == LOCAL_SOURCES[0]
                                    })
                            }),
                            protocol::Actor::Agent(agent) => actor.is_some_and(|a| {
                                a.kind == protocol::review::ActorKind::Agent
                                    && credit_for(j)
                                        .is_some_and(|row| row["basis"] == "admitted-dispatch")
                                    && a.user == format!("{}/{}", agent.provider, agent.model)
                            }),
                        })
                    })
            });
            if !met {
                route_met = false;
                let rows = checked
                    .current
                    .iter()
                    .filter(|((id, _), _)| *id == u.unit.id)
                    .filter_map(|(_, j)| credit_for(j));
                account_only |= notes.missed_route(&u.unit, p, rows);
            }
        }
        if account_only
            && let Some(name) = routes.iter().find_map(|route| match &route.reviewer {
                protocol::Actor::Person(name) => Some(name),
                protocol::Actor::Agent(_) => None,
            })
        {
            notes.account_reason(name);
        }
    }
    let credit_key = work.stage("review-credit", decision_id, 1)?;
    let credits = canonical_json_bytes(
        &json!({"review":review,"examined_review":examined,"requirements":selected,"plan":plan,"acts":credit_rows,"selected_routes":notes.selected_routes,"no_witness":notes.route_issues,"unreceipted_closures":unreceipted,"independent_route_met":route_met}),
    )?;
    insert_bound(&mut originals, credit_key, credits)?;
    let inv = work.view(&originals)?;
    insert_bound(&mut originals, inv.key.clone(), work.read(&inv.key)?)?;
    let mut views = protocol::BindingViews::default();
    views
        .sets
        .insert(protocol::ViewId::Delivery, store::artifacts(&originals)?);
    notes.examination = Some((examined.clone(), selected.clone()));
    let result = critx_cert::examine(
        critx_cert::Purpose::Analyze,
        &critx_cert::Selection {
            inventory: Some(inv),
            subjects: vec![examined],
            requirements: Some(selected),
            // Route admission was checked against the private journal above. CERT examines
            // coverage and findings, not capabilities it has not been supplied.
            ..Default::default()
        },
        views,
        &Limits::default(),
    )?;
    if !claims.is_empty() {
        let missing: BTreeSet<_> = result
            .obligations
            .iter()
            .filter(|row| row.criterion == "review-unit")
            .map(|row| &row.target)
            .collect();
        for u in &units.units {
            if missing.contains(&u.unit.id)
                && let Some(rows) = claims.remove(&u.unit.id)
            {
                let item = item_text(&u.unit);
                let action = judgement_action(p, independent);
                for (kind, index, person) in rows {
                    notes.explain(format!("{item}: {person}’s {kind} {index} has no host statement and earns no credit. {action}"));
                }
            }
        }
    }
    let k = work.stage(
        "examination",
        &format!("review-{decision_id}-{}", r.revision),
        1,
    )?;
    let data = result.canonical_bytes()?;
    work.write(&k, &data, true)?;
    insert_bound(delivery, k, data)?;
    for (key, bytes) in originals {
        insert_bound(delivery, key, bytes)?;
    }
    Ok(!revised && route_met && !units.units.is_empty() && result.complete())
}

fn review_input(
    work: &Store<'_>,
    r: &Review,
    stage: &str,
    decision: &str,
    bodies: &mut Bodies,
) -> Result<RecordRef> {
    let key = work.stage(stage, decision, 1)?;
    let bytes = protocol::review::canonical_bytes(r)?;
    let pin = bind(key.clone(), &bytes, protocol::review::FORMAT);
    insert_bound(bodies, key, bytes)?;
    Ok(pin)
}

pub(super) fn closing(d: &protocol::review::Disposition) -> bool {
    !matches!(
        d.action,
        protocol::review::Action::Accept | protocol::review::Action::Defer { .. }
    )
}

/// A private host-attached journal; a saved review alone is never its own provenance.
pub struct ReviewSession<'a> {
    pub journal: &'a critx_state::store::FileStore,
}
impl ReviewSession<'_> {
    fn confirmed_by(&self, local: &Path) -> &'static str {
        if self.journal.root() == local {
            "checkout-local"
        } else {
            "attached-session"
        }
    }
    fn outside(&self, work: &Store) -> Result<()> {
        if self.journal.root().starts_with(work.root.canonical_path()) {
            return Err("review provenance must be outside workspace".into());
        }
        Ok(())
    }
    pub(super) fn receipt(
        work: &Store,
        review: &Review,
        actor: &str,
        basis: &str,
        statement: &Value,
    ) -> Result<(String, Vec<u8>)> {
        Self::statement(&work.work, review, actor, basis, statement)
    }
    pub(super) fn statement(
        work: &str,
        review: &Review,
        actor: &str,
        basis: &str,
        statement: &Value,
    ) -> Result<(String, Vec<u8>)> {
        let body = canonical_json_bytes(
            &json!({"work":work,"plan":review.scope.plan,"review":review.id,"actor":review.actors.iter().find(|a|a.id==actor).ok_or("missing actor")?,"basis":basis,"statement":statement}),
        )?;
        Ok((
            format!("review-origins/{}.json", critx_wire::sha256_hex(&body)),
            body,
        ))
    }
    /// Verify a person's statement against a key selected by base configuration.
    pub fn attest_person(
        &self,
        root: &RepositoryRoot,
        id: &str,
        review: &RecordRef,
        act: ReviewAct,
        pin: &RecordRef,
        signature: [u8; 64],
    ) -> Result<()> {
        let w = Store::open(root, id, false)?;
        self.outside(&w)?;
        let (key, p) = w.latest_plan()?;
        let pr = w.saved(&key, protocol::Plan::FORMAT)?;

        let bytes = w.read(&review.key)?;
        if *review != bind(review.key.clone(), &bytes, protocol::review::FORMAT) {
            return Err("review digest differs".into());
        }
        let r = protocol::review::decode(&bytes, &Limits::default())?;
        if r.scope.plan.as_ref() != Some(&pr)
            || r.work_id != id
            || w.stage("review", &r.id, r.revision)? != review.key
        {
            return Err("wrong planned review".into());
        }
        let (actor, row) = act.row(&r)?;
        let base = plan::baseline(&w, &key)?;
        self.verify_attestation(&w, &p, &r, &pr, &base, &actor, &row, pin, signature)?;
        let (name, body) = Self::receipt(&w, &r, &actor, "attested", &row)?;
        let proof = canonical_json_bytes(&json!({"pin":pin,"signature":signature.as_slice()}))?;
        w.write(
            &w.key(&format!(
                "attestations/{}.json",
                critx_wire::sha256_hex(&body)
            ))?,
            &proof,
            true,
        )?;
        self.journal.put_immutable(&name, &body)?;
        Ok(())
    }
    fn verify_attestation(
        &self,
        w: &Store,
        p: &protocol::Plan,
        r: &Review,
        pr: &RecordRef,
        base: &Bodies,
        actor: &str,
        row: &Value,
        pin: &RecordRef,
        signature: [u8; 64],
    ) -> Result<()> {
        let bytes = base.get(&pin.key).ok_or("missing pinned key")?;
        if pin.format != "critx.review-key/1"
            || !configured(&p.context, base, &pin.key, |cfg, k| {
                cfg.review_keys.iter().any(|s| s == k)
            })?
            || !p.context.rules.contains(&Bytes::of(pin.key.clone(), bytes))
            || bind(pin.key.clone(), bytes, &pin.format) != *pin
        {
            return Err("review key not selected at the base".into());
        }
        let key = parse(bytes)?;
        if key["actor"] != actor
            || !r.actors.iter().any(|a| {
                a.id == actor
                    && a.kind == protocol::review::ActorKind::Person
                    && key.get("person").unwrap_or(&key["actor"]) == a.user.as_str()
            })
        {
            return Err("key not pinned for this person".into());
        }
        let public: [u8; 32] = serde_json::from_value(key["ed25519"].clone())?;
        let (_, payload) = Self::receipt(w, r, actor, "attested", row)?;
        let message = canonical_json_bytes(&json!([
            "critx.review-attestation/1",
            pr,
            pin,
            critx_wire::sha256_hex(&payload)
        ]))?;
        ed25519_dalek::VerifyingKey::from_bytes(&public)?
            .verify_strict(&message, &ed25519_dalek::Signature::from_bytes(&signature))?;

        Ok(())
    }
    /// Examine the exact saved revision against this host's receipts; does not save or attest.
    pub fn credited(&self, root: &RepositoryRoot, id: &str, reference: &RecordRef) -> Result<bool> {
        let w = Store::open(root, id, false)?;
        let bytes = w.read(&reference.key)?;
        if bind(reference.key.clone(), &bytes, protocol::review::FORMAT) != *reference {
            return Err("review digest differs".into());
        }
        self.credits(
            &w,
            &protocol::review::decode(&bytes, &Limits::default())?,
            reference,
        )
    }
    fn credits(&self, w: &Store, r: &Review, reference: &RecordRef) -> Result<bool> {
        let mut unreceipted = BTreeSet::new();
        let mut routes = self.saved_routes(w, r, reference)?;
        let supported = self.credit_rows(
            w,
            r,
            reference,
            &mut routes,
            &mut Vec::new(),
            &mut unreceipted,
        )?;
        Ok(supported
            && unreceipted.is_empty()
            && route_issues(r, &routes)
                .iter()
                .all(|issue| issue.get("superseded_by").is_some()))
    }
    pub(super) fn saved_routes(
        &self,
        w: &Store<'_>,
        r: &Review,
        reference: &RecordRef,
    ) -> Result<routes::Examination> {
        if !r
            .actors
            .iter()
            .any(|a| a.kind == protocol::review::ActorKind::Agent)
        {
            return Ok(routes::Examination::default());
        }
        let (_, mut originals, units) = prepare_in(w, &w.work, false, None, None, None)?;
        originals.insert(reference.key.clone(), w.read(&reference.key)?);
        routes::examine(w, r, reference, &units, &mut originals, Some(self))
    }
    fn delegated_credits(
        p: &protocol::Plan,
        routes: &mut routes::Examination,
        credited: &mut Vec<Value>,
        confirmed_by: &str,
    ) -> Result<()> {
        for ((unit, origin), row) in &routes.rows {
            let Ok(witness) = row else { continue };
            let (actor, statement) = routes
                .stated
                .get(&witness.index)
                .ok_or("missing dispatch statement")?;
            routes
                .witnessed
                .entry(origin.clone())
                .or_default()
                .insert(unit.clone());
            if planned_agent(p, &witness.route.provider, &witness.route.model) {
                routes.counting.insert(unit.clone(), origin.clone());
            }
            credited.push(json!({"actor":actor,"basis":"admitted-dispatch","statement":statement,"confirmed_by":confirmed_by,"judgement":witness.index}));
        }
        credited.sort_by_key(|row| row.get("judgement").and_then(Value::as_u64));
        Ok(())
    }
    fn closing_ids(r: &Review) -> impl Iterator<Item = String> + '_ {
        r.dispositions
            .iter()
            .filter(|d| closing(d))
            .map(|d| d.id.clone())
    }
    pub(super) fn credit_rows(
        &self,
        w: &Store,
        r: &Review,
        reference: &RecordRef,
        routes: &mut routes::Examination,
        credited: &mut Vec<Value>,
        unreceipted: &mut BTreeSet<String>,
    ) -> Result<bool> {
        self.outside(w)?;
        let (pk, p) = w.latest_plan()?;
        let pr = w.saved(&pk, protocol::Plan::FORMAT)?;
        if r.work_id != w.work
            || r.scope.plan.as_ref() != Some(&pr)
            || w.stage("review", &r.id, r.revision)? != reference.key
        {
            unreceipted.extend(Self::closing_ids(r));
            return Ok(false);
        }
        let base = plan::baseline(w, &pk)?;
        let closing = r
            .dispositions
            .iter()
            .enumerate()
            .filter(|(_, d)| closing(d))
            .map(|(i, _)| ReviewAct::Disposition(i));
        let mut supported = true;
        let confirmed_by = self.confirmed_by(journal::local(w)?.root());
        let origins = agent_origins(r);
        Self::delegated_credits(&p, routes, credited, confirmed_by)?;
        for act in r
            .judgements
            .iter()
            .enumerate()
            .filter_map(|(index, j)| (!origins.contains(&j.origin)).then_some(index))
            .map(ReviewAct::Judgement)
            .chain((0..r.waivers.len()).map(ReviewAct::Waiver))
            .chain(closing)
        {
            let (actor, row) = act.row(r)?;
            let a = r
                .actors
                .iter()
                .find(|a| a.id == actor)
                .ok_or("missing review actor")?;
            let bases: &[&str] = if a.kind == protocol::review::ActorKind::Person {
                &["attested", LOCAL_SOURCES[0], LOCAL_SOURCES[1]]
            } else {
                &[]
            };
            if !bases.iter().any(|basis| {
                Self::receipt(w, r, &actor, basis, &row).is_ok_and(|(name, b)| {
                    if self.journal.get_immutable(&name, &critx_wire::Digest::from_bytes(&b)).is_err() {
                        return false;
                    }
                    let verified = if LOCAL_SOURCES.contains(basis) {
                        match act {
                            ReviewAct::Judgement(_) => row["origin"]["session"] == "local-session",
                            ReviewAct::Waiver(i) => {
                                let run = canonical_json_bytes(&r.waivers[i]).map(|b| format!("studio-waiver-{}", critx_wire::sha256_hex(&b)));
                                r.origins.iter().any(|o| o.actor == actor && o.session.is_some() && run.as_ref().is_ok_and(|id| *id == o.run_id))
                            }
                            ReviewAct::Disposition(_) => true,
                        }
                    } else {
                        (|| -> Result<()> {
                            let proof = parse(&w.read(&w.key(&format!(
                                "attestations/{}.json",
                                critx_wire::sha256_hex(&b)
                            ))?)?)?;
                            let pin = serde_json::from_value(proof["pin"].clone())?;
                            let signature: Vec<u8> =
                                serde_json::from_value(proof["signature"].clone())?;
                            self.verify_attestation(
                                w,
                                &p,
                                r,
                                &pr,
                                &base,
                                &actor,
                                &row,
                                &pin,
                                signature.try_into().map_err(|_| "signature length")?,
                            )
                        })()
                        .is_ok()
                    };
                    if verified {
                        let local = LOCAL_SOURCES.contains(basis);
                        let mut credit = json!({"actor":actor,"basis":if local {"local-session"} else {basis},"statement":critx_wire::sha256_hex(&b),"confirmed_by":confirmed_by});
                        if local {credit["identity_source"]=json!(basis);}
                        if let (Some(fields), Some((key,index))) = (credit.as_object_mut(), act.credit_index()) {
                            fields.insert(key.into(), json!(index));
                        }
                        credited.push(credit);
                    }
                    verified
                })
            }) {
                if let ReviewAct::Disposition(i) = act {
                    unreceipted.insert(r.dispositions[i].id.clone());
                    continue;
                }
                supported = false;
            }
        }
        Ok(supported)
    }
}
/// Statements explicitly made in this studio action; other saved rows remain claims.
#[derive(Debug, Copy, Clone)]
pub enum ReviewAct {
    Judgement(usize),
    Waiver(usize),
    Disposition(usize),
}
impl ReviewAct {
    fn credit_index(self) -> Option<(&'static str, usize)> {
        match self {
            Self::Judgement(i) => Some(("judgement", i)),
            Self::Waiver(i) => Some(("waiver", i)),
            Self::Disposition(_) => None,
        }
    }
}
fn statement_remark(r: &Review, n: &protocol::review::Remark) -> Value {
    let mut row = json!(n);
    // The person states the citations; Save derives severity from those still open.
    if n.cites.is_some()
        && r.origins
            .iter()
            .any(|o| o.id == n.origin && o.session.is_some())
    {
        row.as_object_mut().unwrap().remove("severity");
    }
    row
}
impl ReviewAct {
    pub(super) fn row(self, r: &Review) -> Result<(String, Value)> {
        Ok(match self {
            Self::Judgement(i) => {
                let j = r.judgements.get(i).ok_or("missing judgement")?;
                let origin = r
                    .origins
                    .iter()
                    .find(|o| o.id == j.origin)
                    .ok_or("missing judgement origin")?;
                let direct: BTreeSet<_> = j.remarks.iter().collect();
                let nested = r
                    .remarks
                    .iter()
                    .filter(|n| direct.contains(&n.id))
                    .flat_map(|n| n.cites.iter().flatten())
                    .collect::<BTreeSet<_>>();
                let cited = r
                    .remarks
                    .iter()
                    .filter(|n| direct.contains(&n.id) || nested.contains(&n.id))
                    .map(|n| statement_remark(r, n))
                    .collect::<Vec<_>>();
                (
                    origin.actor.clone(),
                    json!({"judgement":j,"origin":origin,"remarks":cited}),
                )
            }
            Self::Disposition(i) => {
                let d = r.dispositions.get(i).ok_or("missing disposition")?;
                let remark = r
                    .remarks
                    .iter()
                    .find(|n| n.id == d.remark)
                    .ok_or("missing disposed remark")?;
                (
                    d.actor.clone(),
                    json!({"disposition":d,"remark":statement_remark(r, remark)}),
                )
            }
            Self::Waiver(i) => {
                let a = r.waivers.get(i).ok_or("missing waiver")?;
                let run = format!(
                    "studio-waiver-{}",
                    critx_wire::sha256_hex(&canonical_json_bytes(a)?)
                );
                let origin = r
                    .origins
                    .iter()
                    .find(|o| o.run_id == run && o.actor == a.actor);
                (a.actor.clone(), json!({"waiver":a,"origin":origin}))
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};
    #[test]
    fn studio_only_credits_explicit_acts_and_attestations_verify_the_pinned_key() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = RepositoryRoot::open_absolute(dir.path())?;
        let external = journal::fixture_directory()?;
        let journal = critx_state::store::FileStore::open_objects(
            external.path(),
            "chapter",
            critx_state::store::StoreKind::Mission,
        )?;
        let session = ReviewSession { journal: &journal };
        let sign = SigningKey::from_bytes(&[11; 32]);
        let key_bytes = canonical_json_bytes(
            &json!({"format":"critx.review-key/1","actor":"editor","ed25519":sign.verifying_key().to_bytes()}),
        )?;
        let pin = bind(Key::parse("key.json")?, &key_bytes, "critx.review-key/1");
        let other = bind(Key::parse("other.json")?, &key_bytes, &pin.format);
        let mut plan = parse(include_bytes!("../../tests/fixtures/lifecycle/plan.json"))?;
        plan["basis"] = json!([other]);
        std::fs::create_dir(dir.path().join(".critx"))?;
        for (name, bytes) in [
            ("plan.json", canonical_json_bytes(&plan)?),
            ("chapter.md", b"# Chapter\nWords.\n".to_vec()),
            (
                "critx-guidelines.lock",
                include_bytes!("../../../../critx-guidelines.lock").to_vec(),
            ),
            (
                ".critx/workflow.json",
                br#"{"review_keys":["key.json"]}"#.to_vec(),
            ),
            ("key.json", key_bytes.clone()),
            ("other.json", key_bytes),
        ] {
            std::fs::write(dir.path().join(name), bytes)?;
        }
        for args in [
            vec!["init", "-q", "-b", "main"],
            vec!["add", "."],
            vec![
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=f@example.invalid",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-qm",
                "base",
            ],
            vec!["update-ref", "refs/remotes/origin/main", "HEAD"],
        ] {
            assert!(
                owner::tests::git_env::run(|git| git.current_dir(dir.path()).args(args).status())
                    .success()
            );
        }
        prepare_checkouts(
            &root,
            Work {
                profile: Some("mission".into()),
                source: Some("plan.json".into()),
                ..Default::default()
            },
            None,
            None,
        )?;
        let read = |v: &Value| -> Result<(RecordRef, Review)> {
            let rr: RecordRef = serde_json::from_value(v["review"].clone())?;
            let r = protocol::review::decode(
                &std::fs::read(root.resolve(Path::new(rr.key.as_str()))?)?,
                &Limits::default(),
            )?;
            Ok((rr, r))
        };
        let (_, mut r) = read(&save(&root, "chapter", None, false)?)?;
        let indexes = journal::for_work(&root, "chapter")?
            .root()
            .join("review-saves");
        std::fs::write(indexes.join(".DS_Store"), b"ignored")?;
        std::fs::write(indexes.join("100.json~"), b"ignored")?;
        r.actors.push(serde_json::from_value(
            json!({"id":"editor","kind":"person","user":"editor"}),
        )?);
        let u = &r.units[0];
        r.waivers.push(serde_json::from_value(json!({"actor":"editor","unit":u.id,"revision":u.anchor.revision,"item_sha256":u.item_sha256,"class":"mechanical","reason":"person checked"}))?);
        std::fs::write(
            dir.path().join("draft.json"),
            protocol::review::canonical_bytes(&r)?,
        )?;
        let (rr, r) = read(&save(&root, "chapter", Some("draft.json"), false)?)?;
        let credited = |rr: &RecordRef, r: &Review| {
            session.credits(&Store::open(&root, "chapter", false)?, r, rr)
        };
        assert!(!credited(&rr, &r)?);
        let r = &r;
        let act = ReviewAct::Waiver(0);
        let (actor, row) = act.row(r)?;
        let pr = r.scope.plan.as_ref().unwrap();
        let (_, payload) = ReviewSession::receipt(
            &Store::open(&root, "chapter", false)?,
            r,
            &actor,
            "attested",
            &row,
        )?;
        let sig = |key: &RecordRef| {
            sign.sign(
                &canonical_json_bytes(&json!([
                    "critx.review-attestation/1",
                    pr,
                    key,
                    critx_wire::sha256_hex(&payload)
                ]))
                .unwrap(),
            )
            .to_bytes()
        };
        assert!(
            session
                .attest_person(&root, "chapter", &rr, act, &other, sig(&other))
                .is_err()
        );
        assert!(
            session
                .attest_person(&root, "chapter", &rr, act, &pin, [0; 64])
                .is_err()
        );
        session.attest_person(&root, "chapter", &rr, act, &pin, sig(&pin))?;
        assert!(credited(&rr, r)?);
        let (later, mut r) = read(&save(&root, "chapter", None, false)?)?;
        assert!(credited(&later, &r)?);
        let decide = || Operation::Decide {
            work: "chapter".into(),
            owner: None,
        };
        let bare = execute(&root, decide());
        assert_eq!(bare["ok"], true, "{bare}");
        let reason = bare
            .pointer("/result/reason")
            .and_then(Value::as_str)
            .ok_or("missing reason")?;
        assert_eq!(
            reason
                .matches("This decide does not read the journal’s runner")
                .count(),
            1
        );
        assert!(!reason.contains("earns no credit"));
        let exams = || -> Result<usize> {
            Ok(Store::open(&root, "chapter", false)?
                .list("examination")?
                .iter()
                .filter(|k| k.as_str().contains("/review-decision-"))
                .count())
        };
        assert_eq!(exams()?, 1);
        let attached = execute_in_session(&root, decide(), None, None, Some(&session));
        assert_eq!(attached["ok"], true, "{attached}");
        assert_eq!(exams()?, 2);
        let mut mixed = r.clone();
        let mut claim = mixed
            .waivers
            .first()
            .ok_or("missing stated waiver")?
            .clone();
        let mut other_unit = mixed.units.first().ok_or("missing original unit")?.clone();
        other_unit.id = "another-unit".into();
        claim.unit.clone_from(&other_unit.id);
        mixed.units.push(other_unit);
        claim.reason = "Imported claim".into();
        mixed.waivers.push(claim);
        std::fs::write(
            dir.path().join("mixed.json"),
            protocol::review::canonical_bytes(&mixed)?,
        )?;
        save(&root, "chapter", Some("mixed.json"), false)?;
        let mixed = execute_in_session(&root, decide(), None, None, Some(&session));
        let reference = |name: &str| -> Result<RecordRef> {
            Ok(serde_json::from_value(
                mixed
                    .pointer(&format!("/result/{name}"))
                    .ok_or("missing decision binding")?
                    .clone(),
            )?)
        };
        let view = open(&root, "chapter")?.view(&reference("snapshot")?)?;
        let examined = protocol::review::decode(
            view.get(&reference("examined_review")?.key)
                .ok_or("missing examined review")?,
            &Limits::default(),
        )?;
        assert_eq!(examined.waivers, r.waivers);
        assert!(
            mixed
                .pointer("/result/reason")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.contains("earns no credit"))
        );
        r.waivers[0].reason = "changed".into();
        std::fs::write(
            dir.path().join("draft.json"),
            protocol::review::canonical_bytes(&r)?,
        )?;
        assert!(save(&root, "chapter", Some("draft.json"), false).is_err());
        assert!(!credited(&later, &r)?);
        r.waivers[0].reason = "person checked".into();
        let w = Store::open(&root, "chapter", false)?;
        let proof = w.key(&format!(
            "attestations/{}.json",
            critx_wire::sha256_hex(&payload)
        ))?;
        let file = root.resolve(Path::new(proof.as_str()))?;
        let mut tampered = parse(&std::fs::read(&file)?)?;
        tampered["signature"] = json!(vec![0u8; 64]);
        std::fs::write(file, canonical_json_bytes(&tampered)?)?;
        drop(w);
        assert!(!credited(&later, &r)?);
        let bare = execute(
            &root,
            Operation::Review {
                work: "chapter".into(),
                draft: None,
            },
        );
        assert_eq!(bare["result"]["judgements"]["credited"], 0);
        for bytes in [b"{".to_vec(), std::fs::read(indexes.join("1.json"))?] {
            std::fs::write(indexes.join("100.json"), bytes)?;
            assert!(save(&root, "chapter", None, false).is_err());
            assert_eq!(execute(&root, decide())["ok"], false);
        }
        Ok(())
    }
}
