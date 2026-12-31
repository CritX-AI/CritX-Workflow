//! Locked record access for native runners and read-only consumers.
use super::*;
use protocol::{Plan, Record, Run, ViewId};
/// All returned views and records are captured while the same work lock is held.
pub struct WorkHandle<'a>(
    pub(super) Store<'a>,
    pub(super) Option<&'a critx_state::store::FileStore>,
);
pub fn open<'a>(root: &'a RepositoryRoot, id: &str) -> Result<WorkHandle<'a>> {
    Ok(WorkHandle(Store::open(root, id, false)?, None))
}
#[derive(Debug)]
pub enum WorkRecord {
    Stage(RecordRef, Record, bool),
    Review(RecordRef, protocol::review::Review),
}
impl WorkRecord {
    /// Whether Workflow published this record; individual review acts have separate receipts.
    pub fn journaled(&self) -> bool {
        matches!(self, Self::Stage(_, _, true))
    }
}
impl<'a> WorkHandle<'a> {
    pub fn attach_journal(&mut self, journal: &'a critx_state::store::FileStore) -> Result<()> {
        if journal.root().starts_with(self.0.root.canonical_path()) {
            return Err("journal must be external to the checkout".into());
        }
        self.1 = Some(journal);
        Ok(())
    }
    pub fn plan(&self) -> Result<(RecordRef, Plan)> {
        let (k, p) = self.0.latest_plan()?;
        Ok((self.0.saved(&k, Plan::FORMAT)?, p))
    }
    pub fn baseline(&self) -> Result<Bodies> {
        let (r, _) = self.plan()?;
        plan::baseline(&self.0, &r.key)
    }
    fn recheck_scope(&self, p: &Plan, base: &Bodies) -> Result<critx_wire::Sha256Hex> {
        let evidence = classification(p, base)?;
        let (risk, triggers) = plan::scope_triggers(
            self.0.root,
            p,
            evidence["repositories"]
                .as_object()
                .ok_or("missing classifications")?,
        )?;
        if risk > p.context.risk_class {
            return Err(located(
                &self.0.work,
                "/scope",
                "declared scope exceeds frozen risk; revise the plan",
            ));
        }
        if let Some(new) = triggers.iter().find(|k| !p.context.triggers.contains(k)) {
            return Err(located(
                &self.0.work,
                "/scope",
                format!("{new}; revise the plan"),
            ));
        }
        let lowered_by = evidence
            .get("risk_lowered_by")
            .map(|n| -> Result<_> {
                let index = serde_json::from_value::<usize>(n.clone())?;
                p.tailorings
                    .as_deref()
                    .and_then(|rows| rows.get(index))
                    .ok_or_else(|| "missing frozen risk tailoring".into())
            })
            .transpose()?;
        let mut observed = BTreeMap::new();
        for (name, repo) in evidence["repositories"]
            .as_object()
            .ok_or("missing repository classifications")?
        {
            let dir = if name.is_empty() {
                self.0.root.canonical_path().to_owned()
            } else {
                self.0.root.resolve(Path::new(name))?
            };
            let changed = git::changes(
                &dir,
                repo["base"]["commit"]
                    .as_str()
                    .ok_or("missing base commit")?,
            )?;
            let known: Vec<Key> = serde_json::from_value(repo["changed"].clone())?;
            let floors = serde_json::from_value(repo["floors"].clone())?;
            let matchers = floor_matchers(&floors)?;
            let patterns: Vec<String> = serde_json::from_value(repo["documentation"].clone())?;
            let docs = patterns
                .iter()
                .map(|s| globset::Glob::new(s).map(|g| g.compile_matcher()))
                .collect::<std::result::Result<Vec<_>, _>>()?;
            let mut scope: BTreeSet<String> = serde_json::from_value(repo["scope"].clone())?;
            for k in p
                .scope
                .outputs
                .iter()
                .chain(p.scope.subjects.iter().map(|s| &s.key))
            {
                let path = if name.is_empty() {
                    Some(k.as_str())
                } else {
                    k.as_str()
                        .strip_prefix(name)
                        .and_then(|s| s.strip_prefix('/'))
                };
                if let Some(path) = path {
                    scope.extend(impacted(&input_key(path)?, &matchers, &docs));
                }
            }
            for k in changed.iter().filter(|k| !known.contains(k)) {
                let groups = impacted(k, &matchers, &docs);
                let outside_tailoring = lowered_by.is_some_and(|row| {
                    if name.is_empty() {
                        !row.scope.contains(k)
                    } else {
                        !row.scope.iter().any(|s| {
                            s.as_str()
                                .strip_prefix(name)
                                .and_then(|local| local.strip_prefix('/'))
                                == Some(k.as_str())
                        })
                    }
                });
                if outside_tailoring
                    || !groups.is_subset(&scope)
                    || (protected(k.as_str())
                        && p.context.risk_class < protocol::RiskClass::Consequential)
                    || groups
                        .iter()
                        .filter_map(|g| floors.get(g))
                        .any(|f| *f > p.context.risk_class)
                {
                    return Err(located(
                        k.as_str(),
                        "/scope",
                        "risk or affected scope grew; revise the plan",
                    ));
                }
            }
            observed.insert(name.clone(), changed);
        }
        Ok(critx_wire::sha256_hex(&canonical_json_bytes(&(
            evidence, triggers, observed,
        ))?))
    }
    pub fn dispatch_basis(&self) -> Result<Option<RecordRef>> {
        let (r, p) = self.plan()?;
        let base = plan::baseline(&self.0, &r.key)?;
        let classification = self.recheck_scope(&p, &base)?;
        let answer = if !plan::needs_critic(&p, &base)? {
            None
        } else {
            let issues = plan::conflicts(&p, &base)?;
            if !issues.is_empty() {
                return Err(issues.join("; ").into());
            }
            Some(
                critic::approval(&self.0, &r.key, self.1)?
                    .ok_or("no approving verdict on the current revision")?,
            )
        };
        let heads = plan::observe_frozen(self.0.root, &p, &base)?;
        let journal = self.1.ok_or("dispatch journal not attached")?;
        let (key, body) = Self::dispatch_entry(&r, answer.as_ref(), &heads, &classification)?;
        journal.put_immutable(&key, &body)?;
        Ok(answer)
    }
    fn dispatch_entry(
        plan: &RecordRef,
        verdict: Option<&RecordRef>,
        heads: &BTreeMap<String, String>,
        classification: &critx_wire::Sha256Hex,
    ) -> Result<(String, Vec<u8>)> {
        let body = canonical_json_bytes(
            &json!({"plan":plan,"answer":verdict,"observed_commits":heads,"classification_sha256":classification}),
        )?;
        Ok((
            format!("dispatch-bases/{}.json", critx_wire::sha256_hex(&body)),
            body,
        ))
    }
    /// Write the attempt manifest before exposing its run, preserving separate input/output versions.
    pub fn append_run(
        &self,
        run: Run,
        mut attempt: Bodies,
        mut inputs: Bodies,
    ) -> Result<RecordRef> {
        let w = &self.0;
        let (plan, p) = self.plan()?;
        if run.plan.as_ref() != Some(&plan)
            || run.work_id != p.work_id
            || run.revision.get() != 1
            || run.role == protocol::Role::Delegate
        {
            return Err("expected native build or verify attempt for this plan".into());
        }
        let base = plan::baseline(w, &plan.key)?;
        let journal = self.1.ok_or("runner mission journal not attached")?;
        let mut prior = BTreeMap::new();
        if run.role == protocol::Role::Build {
            let heads = run
                .observed_commits
                .as_ref()
                .ok_or("missing dispatch heads")?;
            if &plan::observe_frozen(w.root, &p, &base)? != heads {
                return Err("checkout commit changed after the dispatch basis".into());
            }
            let classification = self.recheck_scope(&p, &base)?;
            let (key, body) =
                Self::dispatch_entry(&plan, run.dispatch_basis.as_ref(), heads, &classification)?;
            journal
                .get_immutable(&key, &critx_wire::Digest::from_bytes(&body))
                .map_err(|_| "dispatch basis was not consumed before the build")?;
        }
        if run.role == protocol::Role::Build && plan::needs_critic(&p, &base)? {
            let issues = plan::conflicts(&p, &base)?;
            if !issues.is_empty() {
                return Err(issues.join("; ").into());
            }
            let selected = run
                .dispatch_basis
                .as_ref()
                .ok_or("missing dispatch basis")?;
            if critic::selected_approval(w, &plan.key, self.1, Some(selected))?.is_none() {
                return Err("wrong dispatch basis".into());
            }
            let bytes = w.read(&selected.key)?;
            let v = protocol::decode(protocol::CriticVerdict::FORMAT, &bytes, &Default::default())?;
            prior = self.record_views(&v, &selected.key, &bytes)?;
            if let Some(m) = prior.remove(&ViewId::Delivery) {
                attempt.extend(m);
            }
        }
        let receipts = run
            .native
            .as_ref()
            .filter(|v| !v.is_empty())
            .ok_or("missing runner receipt")?;
        for r in receipts {
            let b = attempt.get(&r.key).ok_or("missing native receipt bytes")?;
            if bind(r.key.clone(), b, &r.format) != *r {
                return Err("runner receipt binding mismatch".into());
            }
        }
        let inventory = w.view(&inputs)?;
        if inventory != run.inputs {
            return Err("run input inventory differs".into());
        }
        let k = w.stage("run", &run.id, 1)?;
        let ix = w.key(&format!("attempts/{}.json", run.id))?;
        let receipts = receipts.clone();
        let b = protocol::encode(&Record::Run(Box::new(run)))?;
        let rr = bind(k.clone(), &b, Run::FORMAT);
        attempt.insert(plan.key.clone(), w.read(&plan.key)?);
        attempt.insert(k.clone(), b.clone());
        inputs.insert(inventory.key.clone(), w.read(&inventory.key)?);
        let mut views = protocol::BindingViews::default();
        for (id, b) in &prior {
            views.sets.insert(id.clone(), store::artifacts(b)?);
        }
        views
            .sets
            .insert(ViewId::Baseline(plan.key), store::artifacts(&base)?);
        views
            .sets
            .insert(ViewId::AttemptInputs(k.clone()), store::artifacts(&inputs)?);
        let id = ViewId::Attempt(k.clone());
        views.sets.insert(id.clone(), store::artifacts(&attempt)?);
        views
            .sets
            .insert(ViewId::Delivery, store::artifacts(&attempt)?);
        protocol::validate(Run::FORMAT, (id, &k), &views, &Limits::default())?;
        let reference = w.view(&attempt)?;
        w.write(&ix, &canonical_json_bytes(&reference)?, true)?;
        journal::record(w, &rr, &receipts, Some(journal))?;
        w.write(&k, &b, false)?;
        Ok(rr)
    }
    /// Reopen the exact bytes named by a baseline, attempt or delivery inventory.
    pub fn view(&self, manifest: &RecordRef) -> Result<Bodies> {
        self.0.load_view(manifest)
    }
    pub fn attempt(&self, id: &str) -> Result<Bodies> {
        let k = self.0.key(&format!("attempts/{}.json", store::id(id)?))?;
        self.view(&serde_json::from_value(parse(&self.0.read(&k)?)?)?)
    }
    pub(super) fn record_views(
        &self,
        record: &Record,
        k: &Key,
        bytes: &[u8],
    ) -> Result<BTreeMap<ViewId, Bodies>> {
        let w = &self.0;
        let mut sets = BTreeMap::new();
        let mut delivery = Bodies::from([(k.clone(), bytes.to_vec())]);
        let mut runs = vec![];
        let mut baseline_key = None;
        match record {
            Record::Plan(_) => baseline_key = Some(k.clone()),
            Record::Run(run) => {
                runs.push((k.clone(), run.as_ref().clone()));
                baseline_key = run.plan.as_ref().map(|r| r.key.clone());
                if let Some(v) = &run.dispatch_basis {
                    let b = w.read(&v.key)?;
                    let vrec =
                        protocol::decode(protocol::CriticVerdict::FORMAT, &b, &Default::default())?;
                    let mut prior = self.record_views(&vrec, &v.key, &b)?;
                    if let Some(m) = prior.remove(&ViewId::Delivery) {
                        delivery.extend(m);
                    }
                    sets.extend(prior);
                }
            }
            Record::CriticVerdict(v) => {
                let rb = w.read(&v.critic_run.key)?;
                let Record::Run(run) = protocol::decode(Run::FORMAT, &rb, &Default::default())?
                else {
                    return Err("expected run".into());
                };
                runs.push((v.critic_run.key.clone(), *run));
                delivery.insert(v.critic_run.key.clone(), rb);
                baseline_key = Some(v.plan.key.clone());
            }
            Record::Decision(d) => {
                let snapshot = w.load_view(&d.snapshot)?;
                delivery.extend(snapshot);
                delivery.insert(d.snapshot.key.clone(), w.read(&d.snapshot.key)?);
                baseline_key = Some(d.plan.key.clone());
                for r in d
                    .results
                    .values()
                    .flat_map(|r| &r.support)
                    .filter(|r| r.format == Run::FORMAT)
                {
                    let Record::Run(run) = protocol::decode(
                        Run::FORMAT,
                        delivery.get(&r.key).ok_or("missing judged run")?,
                        &Default::default(),
                    )?
                    else {
                        return Err("expected judged run".into());
                    };
                    runs.push((r.key.clone(), *run));
                }
                for r in d.predecessor.iter() {
                    delivery.insert(r.key.clone(), w.read(&r.key)?);
                }
                for b in d.owner_input.iter() {
                    delivery.insert(b.key.clone(), w.read(&b.key)?);
                }
            }
            Record::ReleaseAuthorization(a) => {
                let db = w.read(&a.decision.key)?;
                let d = protocol::decode(protocol::Decision::FORMAT, &db, &Default::default())?;
                sets = self.record_views(&d, &a.decision.key, &db)?;
                delivery.extend(sets.remove(&ViewId::Delivery).ok_or("missing decision")?);
                delivery.insert(a.instruction.key.clone(), w.read(&a.instruction.key)?);
            }
            Record::ReleaseAuthorizationV2(_) => {
                return Err(
                    "critx.release-authorization/2 is not a single-effect work stage".into(),
                );
            }
            _ => return Err("not a work stage".into()),
        }
        if let Some(key) = baseline_key {
            let base = plan::baseline(w, &key)?;
            delivery.insert(key.clone(), w.read(&key)?);
            sets.insert(ViewId::Baseline(key), base);
        }
        for (key, run) in runs {
            let mut input = w.load_view(&run.inputs)?;
            input.insert(run.inputs.key.clone(), w.read(&run.inputs.key)?);
            sets.insert(ViewId::AttemptInputs(key.clone()), input);
            sets.insert(ViewId::Attempt(key), self.attempt(&run.id)?);
        }
        sets.insert(ViewId::Delivery, delivery);
        Ok(sets)
    }
    pub fn records(&self) -> Result<Vec<WorkRecord>> {
        let mut out = vec![];
        for (kind, fmt) in [
            ("plan", Plan::FORMAT),
            ("run", Run::FORMAT),
            ("verdict", protocol::CriticVerdict::FORMAT),
            ("decision", protocol::Decision::FORMAT),
            ("authorization", protocol::ReleaseAuthorization::FORMAT),
            ("review", protocol::review::FORMAT),
        ] {
            for k in self.0.list(kind)? {
                let b = self.0.read(&k)?;
                let r = bind(k.clone(), &b, fmt);
                if kind == "review" {
                    out.push(WorkRecord::Review(
                        r,
                        protocol::review::decode(&b, &Limits::default())?,
                    ));
                } else {
                    let decoded = protocol::decode(fmt, &b, &Limits::default())?;
                    let sets = self.record_views(&decoded, &k, &b)?;
                    let mut views = protocol::BindingViews::default();
                    for (v, bs) in &sets {
                        views.sets.insert(v.clone(), store::artifacts(bs)?);
                    }
                    let v = match decoded {
                        Record::Plan(_) => ViewId::Baseline(k.clone()),
                        Record::Run(_) => ViewId::Attempt(k.clone()),
                        _ => ViewId::Delivery,
                    };
                    let checked = protocol::validate(fmt, (v, &k), &views, &Default::default())?;
                    let receipts = match &checked.record {
                        Record::Run(run) => run.native.as_deref().unwrap_or_default(),
                        _ => &[],
                    };
                    let journaled = if matches!(checked.record, Record::Plan(_)) {
                        plan::baseline(&self.0, &r.key).is_ok()
                    } else {
                        journal::contains(&self.0, &r, receipts, self.1)?
                    };
                    out.push(WorkRecord::Stage(r, checked.record, journaled));
                }
            }
        }
        Ok(out)
    }
}
