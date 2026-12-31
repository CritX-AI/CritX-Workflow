//! Interactive CLI applications; no browser or session authority is exposed by MCP.
use super::*;
use std::{
    path::PathBuf,
    process::{Command, Stdio},
    sync::Arc,
};

fn announce(url: &str) -> Result<()> {
    crate::terminal::output(url)?;
    let manual =
        "warning: automatic browser launch unavailable; open the printed loopback URL in a browser";
    let name = if cfg!(target_os = "windows") {
        "rundll32.exe"
    } else if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    let Some(exe) = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .filter(|p| p.is_absolute())
        .map(|p| p.join(name))
        .find(|p| p.is_file())
    else {
        crate::terminal::diagnostic(manual);
        return Ok(());
    };
    let mut open = Command::new(exe);
    #[cfg(target_os = "windows")]
    open.arg("url.dll,FileProtocolHandler");
    if let Ok(mut child) = open
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        std::thread::spawn(move || {
            if !child.wait().is_ok_and(|status| status.success()) {
                crate::terminal::diagnostic(manual);
            }
        });
    } else {
        crate::terminal::diagnostic(manual);
    }
    Ok(())
}

#[cfg(feature = "review")]
mod studio_host {
    use super::*;
    use critx_review::{
        Snapshot,
        studio::{self, LocalAct},
    };
    use protocol::review::{Actor, ActorKind};
    #[derive(Debug)]
    struct Sink {
        root: RepositoryRoot,
        work: String,
        plan: Option<RecordRef>,
        source: &'static str,
    }
    fn act_index(r: &protocol::review::Review, act: &LocalAct<'_>) -> Result<ReviewAct> {
        match act {
            LocalAct::Judgement { judgement, .. } => r
                .judgements
                .iter()
                .position(|j| j == *judgement)
                .map(ReviewAct::Judgement),
            LocalAct::Waiver { waiver, .. } => r
                .waivers
                .iter()
                .position(|w| w == *waiver)
                .map(ReviewAct::Waiver),
        }
        .ok_or_else(|| "statement not in session".into())
    }
    impl Sink {
        fn work(&self, r: &protocol::review::Review) -> Result<Store<'_>> {
            let w = Store::try_open(&self.root, &self.work, false)?;
            if r.work_id != self.work || r.id != "review" || r.scope.plan != self.plan {
                return Err(
                    "The working review no longer matches the work and plan opened in this studio."
                        .into(),
                );
            }
            if self.plan.is_some() || !w.list("plan")?.is_empty() {
                let (key, current) = w.latest_plan()?;
                if Some(w.saved(&key, protocol::Plan::FORMAT)?) != self.plan {
                    return Err(format!("The plan changed to revision {} ({}). Copy any unsaved text or comments from this tab before closing it. Reopen with critx-workflow review {} --studio. Published remarks carry forward; judge the revised plan again.",current.revision,key,self.work).into());
                }
            }
            Ok(w)
        }
        fn preserve(
            &self,
            key: &Key,
            previous: &protocol::review::Review,
            r: &protocol::review::Review,
            person: &Actor,
            coverage: &protocol::review::Coverage<'_>,
        ) -> Result<()> {
            let closed = protocol::review::closed_remarks(coverage, |a, b| {
                a.text == b.text
                    && a.kind == b.kind
                    && a.criterion == b.criterion
                    && a.anchor == b.anchor
            });
            let derived = studio::endorsement_severities(r, person, &closed);
            review::preserve_remarks(key.as_str(), previous, r, |new| {
                previous
                    .origins
                    .iter()
                    .any(|o| o.id == new.origin && o.actor == person.id && o.session.is_some())
                    && derived
                        .iter()
                        .any(|(i, s)| r.remarks[*i].id == new.id && *s == new.severity)
            })?;
            if previous.scope.plan == r.scope.plan {
                let journal = journal::for_work(&self.root, &self.work)?;
                review::preserve_rows(key.as_str(), previous, r, |_, new| {
                    r.dispositions
                        .iter()
                        .position(|d| d == new)
                        .and_then(|i| ReviewAct::Disposition(i).row(r).ok())
                        .is_some_and(|(actor, row)| {
                            actor == person.id
                                && ReviewSession::statement(
                                    &self.work,
                                    r,
                                    &actor,
                                    self.source,
                                    &row,
                                )
                                .is_ok_and(|(key, bytes)| {
                                    journal
                                        .get_immutable(
                                            &format!("pending/{key}"),
                                            &critx_wire::Digest::from_bytes(&bytes),
                                        )
                                        .is_ok()
                                })
                        })
                })?;
            }
            Ok(())
        }
        fn record(
            &self,
            binding: &RecordRef,
            snapshot: &Snapshot,
            person: &Actor,
            bodies: &Bodies,
            export: &mut dyn FnMut() -> studio::Result<PathBuf>,
        ) -> Result<PathBuf> {
            let w = self.work(snapshot.review())?;
            let r = snapshot.review();
            let key = w.stage("review", &r.id, r.revision)?;
            if *binding != bind(key.clone(), snapshot.bytes(), protocol::review::FORMAT) {
                return Err("studio export binding differs".into());
            }
            let coverage = protocol::review::check_published(
                r,
                &store::artifacts(bodies)?,
                &protocol::review::Requirements::default(),
            )?;
            if let Some((prior, bytes)) = review::latest_publication(&w)? {
                let previous = protocol::review::decode(&bytes, &Limits::default())?;
                if previous.revision.checked_add(1) != Some(r.revision) {
                    return Err(format!(
                        "{} was published during Save. Save again to include its rows.",
                        prior.key
                    )
                    .into());
                }
                self.preserve(&prior.key, &previous, r, person, &coverage)?;
            } else if r.revision != 1 {
                return Err("No published predecessor for this revision.".into());
            }
            if let Err(occupied) = review::available(&w, r.revision)
                && !w.read(&key).is_ok_and(|bytes| bytes == snapshot.bytes())
            {
                return Err(occupied);
            }
            let path = export()?;
            #[cfg(test)]
            publication_orders::interrupt("export")?;
            if *binding != w.saved(&key, protocol::review::FORMAT)? {
                return Err(format!("{key}: export binding differs").into());
            }
            let journal = journal::local(&w)?;
            // A reopened cache supplies rows, never identity. Promote only an exact
            // statement witnessed by this host at the time of the unsaved action.
            for act in (0..r.judgements.len())
                .map(ReviewAct::Judgement)
                .chain((0..r.waivers.len()).map(ReviewAct::Waiver))
                .chain((0..r.dispositions.len()).map(ReviewAct::Disposition))
            {
                let (actor, row) = act.row(r)?;
                if actor != person.id {
                    continue;
                }
                let (key, bytes) = ReviewSession::receipt(&w, r, &actor, self.source, &row)?;
                if journal
                    .get_immutable(
                        &format!("pending/{key}"),
                        &critx_wire::Digest::from_bytes(&bytes),
                    )
                    .is_ok()
                {
                    journal.put_immutable(&key, &bytes)?;
                }
            }
            review::publish(&w, binding, r.revision)?;
            #[cfg(test)]
            publication_orders::interrupt("journal")?;
            Ok(path)
        }
    }
    fn sink_error(e: impl std::fmt::Display) -> studio::StudioError {
        studio::StudioError::invalid("save_sink", e.to_string())
    }
    impl studio::SaveSink for Sink {
        fn journaled(&self) -> bool {
            true
        }
        fn published_routes(
            &self,
            candidate: &protocol::review::Review,
        ) -> studio::Result<studio::PublishedRoutes> {
            if self.plan.is_none() {
                return Ok(studio::PublishedRoutes::default());
            }
            (|| -> Result<_> {
                let w = self.work(candidate)?;
                let Some((reference, bytes)) = review::latest_publication(&w)? else {
                    return Ok(studio::PublishedRoutes::default());
                };
                let published = protocol::review::decode(&bytes, &Limits::default())?;
                if published.scope.plan != self.plan {
                    return Ok(studio::PublishedRoutes::default());
                }
                let journal = journal::local(&w)?;
                let session = ReviewSession { journal: &journal };
                let mut routes = session.saved_routes(&w, &published, &reference)?;
                session.credit_rows(
                    &w,
                    &published,
                    &reference,
                    &mut routes,
                    &mut Vec::new(),
                    &mut BTreeSet::new(),
                )?;
                let (_, plan) = w.latest_plan()?;
                Ok(studio::PublishedRoutes {
                    issues: review::route_issues(&published, &routes),
                    witnesses: routes.studio_witnesses(&published, &plan),
                })
            })()
            .map_err(sink_error)
        }
        fn rekeyed(
            &self,
            before: &protocol::review::Review,
            after: &protocol::review::Review,
        ) -> studio::Result<()> {
            (|| -> Result<()> {
                let journal = journal::for_work(&self.root, &self.work)?;
                for act in (0..before.judgements.len())
                    .map(ReviewAct::Judgement)
                    .chain((0..before.waivers.len()).map(ReviewAct::Waiver))
                    .chain((0..before.dispositions.len()).map(ReviewAct::Disposition))
                {
                    let (actor, old) = act.row(before)?;
                    let (_, new) = act.row(after)?;
                    if old == new {
                        continue;
                    }
                    for source in review::LOCAL_SOURCES {
                        let (key, bytes) =
                            ReviewSession::statement(&self.work, before, &actor, source, &old)?;
                        if journal
                            .get_immutable(
                                &format!("pending/{key}"),
                                &critx_wire::Digest::from_bytes(&bytes),
                            )
                            .is_ok()
                        {
                            let (key, bytes) =
                                ReviewSession::statement(&self.work, after, &actor, source, &new)?;
                            journal.put_immutable(&format!("pending/{key}"), &bytes)?;
                        }
                    }
                }
                Ok(())
            })()
            .map_err(sink_error)
        }
        fn pending(
            &self,
            r: &protocol::review::Review,
            person: &Actor,
            act: Option<&LocalAct<'_>>,
            decisions: &[&protocol::review::Disposition],
        ) -> studio::Result<()> {
            (|| -> Result<()> {
                if r.work_id != self.work || r.scope.plan != self.plan {
                    return Err("session scope differs".into());
                }
                let journal = journal::for_work(&self.root, &self.work)?;
                let mut acts = Vec::new();
                if let Some(a) = act {
                    acts.push(act_index(r, a)?);
                }
                for d in decisions {
                    acts.push(ReviewAct::Disposition(
                        r.dispositions
                            .iter()
                            .position(|v| v == *d)
                            .ok_or("unknown decision")?,
                    ));
                }
                for act in acts {
                    let (actor, row) = act.row(r)?;
                    if actor != person.id || !r.actors.contains(person) {
                        return Err("session actor differs".into());
                    }
                    let (key, bytes) =
                        ReviewSession::statement(&self.work, r, &actor, self.source, &row)?;
                    journal.put_immutable(&format!("pending/{key}"), &bytes)?;
                }
                Ok(())
            })()
            .map_err(sink_error)
        }
        fn predecessor(
            &self,
            _: &Path,
            candidate: &protocol::review::Review,
            _: Option<u64>,
        ) -> studio::Result<Option<protocol::review::Review>> {
            (|| -> Result<_> {
                let w = self.work(candidate)?;
                review::latest_publication(&w)?
                    .map(|(_, b)| Ok(protocol::review::decode(&b, &Limits::default())?))
                    .transpose()
            })()
            .map_err(sink_error)
        }
        fn publication(
            &self,
            candidate: &protocol::review::Review,
            revision: u64,
        ) -> studio::Result<Option<protocol::review::Review>> {
            (|| -> Result<_> {
                let w = self.work(candidate)?;
                let host = RepositoryRoot::open_absolute(journal::local(&w)?.root())?;
                let (_, bytes) = review::publication(&w, &host, revision)?;
                Ok(Some(protocol::review::decode(&bytes, &Limits::default())?))
            })()
            .map_err(sink_error)
        }
        fn exported(
            &self,
            candidate: &protocol::review::Review,
            revision: u64,
            digest: &str,
        ) -> studio::Result<Option<protocol::review::Review>> {
            (|| -> Result<_> {
                let w = self.work(candidate)?;
                let key = w.stage("review", &candidate.id, revision)?;
                if !w.root.resolve(Path::new(key.as_str()))?.try_exists()? {
                    return Ok(None);
                }
                let bytes = w.read(&key)?;
                if critx_wire::sha256_hex(&bytes).as_str() != digest {
                    return Ok(None);
                }
                Ok(Some(protocol::review::decode(&bytes, &Limits::default())?))
            })()
            .map_err(sink_error)
        }
        fn claimed_via(
            &self,
            r: &protocol::review::Review,
            d: &protocol::review::Disposition,
        ) -> studio::Result<Option<&'static str>> {
            if !review::closing(d) {
                return Ok(None);
            }
            (|| -> Result<_> {
                let i = r
                    .dispositions
                    .iter()
                    .position(|v| v == d)
                    .ok_or("unknown decision")?;
                let (actor, row) = ReviewAct::Disposition(i).row(r)?;
                let journal = journal::for_work(&self.root, &self.work)?;
                for basis in review::LOCAL_SOURCES.into_iter().chain(["attested"]) {
                    let (name, bytes) =
                        ReviewSession::statement(&self.work, r, &actor, basis, &row)?;
                    let digest = critx_wire::Digest::from_bytes(&bytes);
                    if journal.get_immutable(&name, &digest).is_ok()
                        || (review::LOCAL_SOURCES.contains(&basis)
                            && journal
                                .get_immutable(&format!("pending/{name}"), &digest)
                                .is_ok())
                    {
                        return Ok(None);
                    }
                }
                Ok(Some(review::claim_route(&journal, r, i)?))
            })()
            .map_err(sink_error)
        }
        fn recognized(
            &self,
            r: &protocol::review::Review,
            act: &LocalAct<'_>,
        ) -> studio::Result<bool> {
            (|| -> Result<bool> {
                // An exact receipt already binds the plan. Viewing it needs no writer lock.
                let which = act_index(r, act)?;
                let (actor, row) = which.row(r)?;
                let journal = journal::for_work(&self.root, &self.work)?;
                for basis in review::LOCAL_SOURCES {
                    let (name, bytes) =
                        ReviewSession::statement(&self.work, r, &actor, basis, &row)?;
                    let digest = critx_wire::Digest::from_bytes(&bytes);
                    if journal.get_immutable(&name, &digest).is_ok()
                        || journal
                            .get_immutable(&format!("pending/{name}"), &digest)
                            .is_ok()
                    {
                        return Ok(true);
                    }
                }
                Ok(false)
            })()
            .map_err(sink_error)
        }
        fn publish(
            &self,
            b: &RecordRef,
            s: &Snapshot,
            a: &Actor,
            _: &[LocalAct<'_>],
            _: &[&protocol::review::Disposition],
            bodies: &Bodies,
            export: &mut dyn FnMut() -> studio::Result<PathBuf>,
        ) -> studio::Result<PathBuf> {
            self.record(b, s, a, bodies, export).map_err(sink_error)
        }
    }
    #[cfg(test)]
    mod publication_orders;
    pub fn open(root: &RepositoryRoot, target: &str, imports: &[String]) -> Result<()> {
        let (w, review, originals, _) = review::prepare_review(root, target, None, true)?;
        open_prepared(w, review, originals, target, imports, false)
    }

    pub(super) fn open_prepared(
        w: Store<'_>,
        review: protocol::review::Review,
        originals: Bodies,
        target: &str,
        imports: &[String],
        package: bool,
    ) -> Result<()> {
        let root = w.root;
        let mut options = studio_options(&w, &review, package)?;
        options.reader = Some(Arc::new(crate::assurance_case::studio::Reader));
        if !package
            && review.purpose == protocol::review::Purpose::Draft
            && let [subject] = review.subjects.as_slice()
        {
            options.argument = Some(crate::assurance_case::studio::open(
                root,
                Path::new(subject.path.as_str()),
            ));
        }
        for path in imports {
            let key = input_key(path)?;
            let file = root.require_file(Path::new(key.as_str()))?;
            let import_root =
                RepositoryRoot::open_absolute(file.parent().ok_or("no import directory")?)?;
            let mut imported = protocol::review::decode(&w.read(&key)?, &Limits::default())?;
            let mut bodies = Bodies::new();
            for (k, b) in critx_review::store::originals(&imported)? {
                let bytes = if let Some(body) = originals
                    .values()
                    .find(|body| Bytes::of(k.clone(), body) == b)
                {
                    body.clone()
                } else {
                    store::regular(&import_root, &k)
                        .or_else(|_| w.read(&w.key(&format!("blobs/{}", b.sha256))?))?
                };
                if Bytes::of(k.clone(), &bytes) != b {
                    return Err(located(path, "/originals", format!("binding differs: {k}")));
                }
                bodies.insert(k, bytes);
            }
            for n in &mut imported.remarks {
                if let Some(s) = review.subjects.iter().find(|s| {
                    s.path == n.anchor.document
                        && s.original.byte_len == n.anchor.revision.byte_len
                        && s.original.sha256 == n.anchor.revision.sha256
                }) {
                    n.anchor.revision = s.original.clone();
                }
            }
            options.imports.push(studio::Import::Remarks {
                actors: imported.actors,
                origins: imported.origins,
                remarks: imported.remarks,
                originals: bodies,
            });
        }
        drop(w);
        finish(root, options, review, originals, target)
    }

    mod neighborhood;

    fn studio_options(
        w: &Store<'_>,
        review: &protocol::review::Review,
        package: bool,
    ) -> Result<studio::Options> {
        let root = w.root;
        let config = crate::user_state::directory(root.canonical_path(), true)?;
        let (user, source) = if config.join("reviewer.json").try_exists()? {
            let host = RepositoryRoot::open_absolute(&config)?;
            let config = parse(&store::regular(&host, &input_key("reviewer.json")?)?)?;
            (
                config
                    .get("person")
                    .and_then(Value::as_str)
                    .ok_or("reviewer.json requires person")?
                    .to_owned(),
                review::LOCAL_SOURCES[0],
            )
        } else {
            (whoami::username()?, review::LOCAL_SOURCES[1])
        };
        let mut options = studio::Options::local(
            root.resolve(Path::new(".critx/work"))?,
            Actor {
                id: review::studio_actor(&user, source),
                user,
                kind: ActorKind::Person,
                role: None,
                organization: None,
            },
        )?;
        options.sink = Some(Arc::new(Sink {
            root: root.clone(),
            work: w.work.clone(),
            plan: review.scope.plan.clone(),
            source,
        }));
        let catalog =
            crate::user_state::directory(root.canonical_path(), true)?.join("review-agents.toml");
        if catalog.try_exists()? {
            if catalog.canonicalize()?.starts_with(root.canonical_path()) {
                return Err("agent catalog must be external".into());
            }
            options.agents = critx_review::presets::Config::load(
                Some(catalog.to_str().ok_or("invalid config path")?),
                None,
            )?;
        }
        let table = config.join("delegation.toml");
        match std::env::var("CRITX_DELEGATION_CONFIG") {
            Ok(file) if !file.trim().is_empty() => options
                .agents
                .load_roles(root.canonical_path(), Path::new(&file))?,
            Err(std::env::VarError::NotPresent) => {
                if table.try_exists()? {
                    options.agents.load_roles(root.canonical_path(), &table)?;
                }
            }
            _ => {
                return Err(
                    "set CRITX_DELEGATION_CONFIG to a nonempty UTF-8 value or unset it".into(),
                );
            }
        }
        options.mcp_servers = crate::studio_mcp::servers(root.canonical_path());
        if let Ok(graph) =
            crate::repo_graph::load_or_build_graph(root, Some(crate::repo_graph::DEFAULT_GRAPH_REL))
        {
            options.neighbors = neighborhood::project(&graph, review);
        }
        options.waivers = package;
        options.package = package;
        for subject in &review.subjects {
            if package
                && !std::fs::symlink_metadata(root.canonical_path().join(subject.path.as_str()))?
                    .is_file()
            {
                continue;
            }
            options.files.insert(
                subject.path.clone(),
                studio::SourceFile {
                    path: root.require_file(Path::new(subject.path.as_str()))?,
                    expected: subject.original.sha256.clone(),
                },
            );
        }
        Ok(options)
    }

    fn finish(
        root: &RepositoryRoot,
        options: studio::Options,
        review: protocol::review::Review,
        originals: Bodies,
        target: &str,
    ) -> Result<()> {
        let standalone = review.purpose == protocol::review::Purpose::Draft;
        let (stop, failed) = tokio::sync::oneshot::channel();
        let mut announcement = Ok(());
        let ready = |url: &str| {
            announcement = announce(url);
            if announcement.is_err() {
                let _ = stop.send(());
                return;
            }
            let suffix = if standalone { "" } else { " --studio" };
            crate::terminal::diagnostic(format_args!(
                "Press Ctrl+C here to finish. Reopen with critx-workflow review {target}{suffix}. Recorded changes resume on the same plan; unsubmitted form text stays in this tab."
            ));
        };
        let session = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?
            .block_on(studio::serve_until(
                options,
                review,
                originals,
                ready,
                async {
                    if failed.await.is_err() {
                        let _ = tokio::signal::ctrl_c().await;
                    }
                },
            ))?;
        announcement?;
        if let Some(s) = session.saves.last() {
            crate::terminal::output(crate::terminal::line(format_args!(
                "Saved revision {}: {}",
                s.revision,
                git::display_path(&s.path)
            )))?;
        } else {
            crate::terminal::output("No new revision saved.")?;
        }
        if standalone && cfg!(feature = "mutate") {
            let key = input_key(target)?;
            if let Some(n) = session.written.get(&key) {
                crate::terminal::output(format_args!(
                    "{} holds revision {n}",
                    crate::terminal::line(target)
                ))?;
            } else if let Some(subject) = session.saves.last().and_then(|s| {
                s.subjects
                    .iter()
                    .find(|v| v.document == key && v.source.is_some())
            }) && critx_wire::sha256_hex(&store::regular(root, &key)?)
                != subject.version.sha256
            {
                crate::terminal::diagnostic(format_args!(
                    "warning: {} not written; the edited text is saved with the review. Compare the current file before applying it.",
                    crate::terminal::line(target)
                ));
            }
        }
        Ok(())
    }
}
#[cfg(feature = "review")]
pub use studio_host::open as review;
#[cfg(feature = "review")]
pub(super) fn package_studio(
    w: Store<'_>,
    r: protocol::review::Review,
    originals: Bodies,
    target: &str,
) -> Result<()> {
    studio_host::open_prepared(w, r, originals, target, &[], true)
}
pub use review::package::packages;

#[cfg(all(feature = "durable-release", unix))]
mod durable;
pub(super) fn current(
    root: &RepositoryRoot,
    run: Option<&critx_dash::RunId>,
) -> Result<critx_dash::Current> {
    let work = root.resolve(Path::new(".critx/work"))?;
    let limits = Limits::default();
    let mut records = Vec::new();
    if work.try_exists()? {
        for entry in std::fs::read_dir(&work)? {
            let e = entry?;
            if !e.file_type()?.is_dir() {
                continue;
            }
            let name = e
                .file_name()
                .into_string()
                .map_err(|_| "invalid work name")?;
            store::id(&name)?;
            for (kind, format) in [
                ("plan", protocol::Plan::FORMAT),
                ("run", protocol::Run::FORMAT),
                ("verdict", protocol::CriticVerdict::FORMAT),
                ("decision", protocol::Decision::FORMAT),
                ("authorization", protocol::ReleaseAuthorization::FORMAT),
            ] {
                let path = PathBuf::from(format!(".critx/work/{name}/{kind}"));
                let dir = root.resolve(&path)?;
                if !dir.try_exists()? {
                    continue;
                }
                for row in std::fs::read_dir(dir)? {
                    let row = row?;
                    if !row.file_type()?.is_file()
                        || row.path().extension().is_none_or(|e| e != "json")
                    {
                        continue;
                    }
                    if records.len() >= limits.artifacts.max_files {
                        return Err("max_files exceeded".into());
                    }
                    let key = input_key(
                        path.join(row.file_name())
                            .to_str()
                            .ok_or("invalid record name")?
                            .replace('\\', "/")
                            .as_str(),
                    )?;
                    let bytes = store::regular(root, &key)?;
                    // An answer to a release round's sheet is kept beside the single-operation
                    // grants; read each by the format it names.
                    let format = if kind == "authorization"
                        && parse(&bytes).is_ok_and(|v| {
                            v.get("format").and_then(Value::as_str)
                                == Some(protocol::ReleaseAuthorizationV2::FORMAT)
                        }) {
                        protocol::ReleaseAuthorizationV2::FORMAT
                    } else {
                        format
                    };
                    records.push(
                        critx_dash::workspace_record(&bind(key, &bytes, format), &bytes, &limits)
                            .map_err(|e| e.message())?,
                    );
                }
            }
        }
    }
    records.sort_by(|a, b| (&a.id, &a.sha256).cmp(&(&b.id, &b.sha256)));
    #[cfg(all(feature = "durable-release", unix))]
    let rounds = durable::rounds(root, run)?;
    #[cfg(not(all(feature = "durable-release", unix)))]
    let rounds = {
        let _ = run;
        None
    };
    Ok(critx_dash::Current {
        head: None,
        records,
        rounds,
    })
}
pub fn dash(root: RepositoryRoot, run: Option<String>) -> Result<()> {
    if let Some(id) = &run {
        store::id(id)?;
    }
    let viewer = critx_dash::Viewer::new(
        move |id: Option<&critx_dash::RunId>| {
            current(&root, id).map_err(|_| critx_dash::ReadError::Unavailable)
        },
        64,
    );
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let server = critx_dash::Dashboard::bind(Arc::new(viewer)).await?;
            let mut url = server.url();
            if let Some(id) = run {
                url.push_str(&format!("?run={id}"));
            }
            announce(&url)?;
            server.serve().await?;
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
        })?;
    Ok(())
}
