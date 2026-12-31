//! Export one replayed round. Only the operator's stores select source directories;
//! journal keys remain labels, including when a correction reuses a key.
use super::{
    Bytes, Closure, Code, Entry, Key, Outcome, Reading, Refusal, Result, State,
    canonical_json_bytes, operator, original, restore, run::status_document,
};
use crate::{
    lifecycle::{
        self,
        owner::round::projection::{decision_record, preparation_records},
        store,
    },
    native::release::{resolver::PreparedRecord, targets::environment},
};
use critx_duroxide::round::{JournalRecord, RoundObservation};
use critx_wire::{Limits, inventory_bytes};
use serde_json::{Value, json};
use std::{collections::BTreeMap, fs, io::Read, os::unix::fs::PermissionsExt, path::Path};

fn output_error(e: impl std::fmt::Display) -> Refusal {
    operator(format!(
        "handoff: {e}; choose a new --out directory under a writable parent"
    ))
}

fn work_record<T>(record: lifecycle::Result<T>, what: &str) -> Result<T, Refusal> {
    record.map_err(|e| {
        if e.is::<store::WorkBusy>() {
            Refusal::new(Code::WorkBusy, store::BUSY)
        } else {
            restore(format!("{e}; restore {what}"))
        }
    })
}

struct Package<'a> {
    dir: &'a Path,
    limits: Limits,
    remaining: u64,
    files: BTreeMap<Key, Bytes>,
}

impl Package<'_> {
    fn add(&mut self, b: Bytes, body: &[u8]) -> Result<(), Refusal> {
        if self.files.len() >= self.limits.artifacts.max_files
            || b.byte_len > self.limits.artifacts.max_file_bytes
            || b.byte_len > self.remaining
        {
            return Err(operator(
                "round exceeds the wire inventory limits; keep the original history",
            ));
        }
        fs::write(self.dir.join(b.key.as_str()), body).map_err(output_error)?;
        self.remaining -= b.byte_len;
        self.files.insert(b.key.clone(), b);
        Ok(())
    }

    fn object(
        &mut self,
        b: &Bytes,
        load: impl FnOnce() -> Result<Vec<u8>, Refusal>,
    ) -> Result<(), Refusal> {
        let key = Key::parse(&format!("objects/{}", b.sha256)).map_err(output_error)?;
        let mismatch = || {
            restore(format!(
                "restore {} ({} bytes, sha256:{})",
                b.key, b.byte_len, b.sha256
            ))
        };
        if let Some(prior) = self.files.get(&key) {
            return if prior.byte_len == b.byte_len {
                Ok(())
            } else {
                Err(mismatch())
            };
        }
        if b.byte_len > self.limits.artifacts.max_file_bytes || b.byte_len > self.remaining {
            return Err(operator(format!(
                "{} exceeds the wire inventory limits; keep the original history",
                b.key
            )));
        }
        let body = load()?;
        let member = Bytes::of(key, &body);
        if member.byte_len != b.byte_len || member.sha256 != b.sha256 {
            return Err(mismatch());
        }
        self.add(member, &body)
    }

    fn evidence(&mut self, env: &environment::Operator, b: &Bytes) -> Result<(), Refusal> {
        self.object(b, || {
            let packages = env.packages.as_ref().map(|p| p.staging.join("evidence"));
            let dirs = [
                Some(&env.transports.evidence),
                packages.as_ref(),
                env.site.as_ref().map(|s| &s.evidence),
            ];
            let dir = dirs
                .into_iter()
                .flatten()
                .find(|dir| dir.join(b.sha256.as_str()).is_file())
                .ok_or_else(|| {
                    restore(format!("restore adapter evidence {} ({})", b.key, b.sha256))
                })?;
            read(dir, b)
        })
    }

    fn preparation(
        &mut self,
        env: &environment::Operator,
        round: &RoundObservation,
        row: &JournalRecord,
        evidence: &[Bytes],
    ) -> Result<(), Refusal> {
        let missing = || {
            restore(
                "restore the original preparation, work and approving verdict for this revision",
            )
        };
        let [prepared, verdict] = evidence else {
            return Err(missing());
        };
        let work = env.work.as_ref().ok_or_else(missing)?;
        let body = read(&env.staging.join("prepared"), prepared)?;
        if Bytes::of(prepared.key.clone(), &body) != *prepared {
            return Err(missing());
        }
        let p = PreparedRecord::read(&body).map_err(|_invalid| missing())?;
        let plan = p.plan.as_ref().ok_or_else(missing)?;
        if p.round != round.capture.membership.round
            || p.head != row.head
            || p.description != round.capture.membership.description
            || p.work.as_ref() != Some(&work.work)
            || round
                .capture
                .admission(&row.head)
                .is_none_or(|revision| revision.pins != p.pins)
        {
            return Err(missing());
        }
        self.object(prepared, || Ok(body))?;
        let (plan_body, approval) = work_record(
            preparation_records(work, plan, verdict),
            "the original work records",
        )?;
        self.object(
            &Bytes {
                key: plan.key.clone(),
                byte_len: plan.byte_len,
                sha256: plan.sha256.clone(),
            },
            || Ok(plan_body),
        )?;
        self.object(verdict, || Ok(approval))
    }

    fn collect(&mut self, state: &State, round: &RoundObservation) -> Result<(), Refusal> {
        let env = state
            .custody
            .read(environment::FILE, environment::MAX_BYTES)
            .map_err(|_missing| {
                restore("restore the original environment.json to locate retained evidence")
            })?;
        let env = environment::Operator::read(&env).map_err(restore)?;
        let membership = &round.capture.membership;
        for b in [&membership.description, &membership.bindings] {
            self.object(b, || original(state, b))?;
        }
        for record in
            serde_json::Deserializer::from_slice(&round.journal).into_iter::<JournalRecord>()
        {
            let row =
                record.map_err(|_invalid| restore("restore the original journal and reader"))?;
            match &row.entry {
                Entry::Admission { revision, .. } => {
                    for b in std::iter::once(&revision.pins).chain(&revision.correction) {
                        self.object(b, || original(state, b))?;
                    }
                }
                Entry::Observation { observed } if observed.outcome == Outcome::Prepared => {
                    self.preparation(&env, round, &row, &observed.evidence)?;
                }
                Entry::Observation { observed } => {
                    for b in &observed.evidence {
                        self.evidence(&env, b)?;
                    }
                    for reading in observed.read_before.iter().chain(&observed.reading) {
                        if let Reading::Present { evidence, .. }
                        | Reading::Absent { evidence, .. } = reading
                        {
                            self.evidence(&env, evidence)?;
                        }
                    }
                }
                Entry::Returned { evidence, .. } => self.evidence(&env, evidence)?,
                Entry::Closed {
                    closure: Closure::Verified { probes, .. },
                } => {
                    for b in probes.values() {
                        self.evidence(&env, b)?;
                    }
                }
                Entry::Intent { claim } => {
                    // Package inputs are already present as lock.resolve evidence.
                    for b in &claim.intent.sealed {
                        self.object(b, || read(&env.staging.join("sealed"), b))?;
                    }
                }
                Entry::Answer { sheet, .. } => {
                    let work = env
                        .work
                        .as_ref()
                        .ok_or_else(|| restore("restore the original work binding"))?;
                    let decision = &sheet.decision;
                    let reference = Bytes {
                        key: decision.key.clone(),
                        byte_len: decision.byte_len,
                        sha256: decision.sha256.clone(),
                    };
                    self.object(&reference, || {
                        work_record(
                            decision_record(work, decision),
                            "the decision cited on the sheet",
                        )
                    })?;
                }
                Entry::Closed {
                    closure: Closure::Retired,
                } => {}
            }
        }
        let status = canonical_json_bytes(&status_document(round)).map_err(output_error)?;
        for (key, body) in [("journal.jsonl", &round.journal), ("status.json", &status)] {
            self.add(
                Bytes::of(Key::parse(key).map_err(output_error)?, body),
                body,
            )?;
        }
        Ok(())
    }
}

fn read(dir: &Path, b: &Bytes) -> Result<Vec<u8>, Refusal> {
    let path = dir.join(b.sha256.as_str());
    let missing = || restore(format!("restore the original {} ({})", b.key, b.sha256));
    if b.byte_len > Limits::default().artifacts.max_file_bytes
        || !path
            .symlink_metadata()
            .is_ok_and(|m| m.is_file() && m.len() == b.byte_len)
    {
        return Err(missing());
    }
    let mut body = Vec::new();
    fs::File::open(path)
        .and_then(|f| f.take(b.byte_len + 1).read_to_end(&mut body))
        .map_err(|_io| missing())?;
    Ok(body)
}

pub(super) fn export(
    state: &State,
    round: &RoundObservation,
    out: &Path,
) -> Result<Value, Refusal> {
    let parent = out
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let parent = parent.canonicalize().map_err(output_error)?;
    if parent.starts_with(&state.custody.root)
        || parent.starts_with(&state.enrollment.destination)
        || out.try_exists().map_err(output_error)?
    {
        return Err(output_error(
            "destination exists or lies inside the enrollment or local target",
        ));
    }
    let temp = tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in(parent)
        .map_err(output_error)?;
    fs::create_dir(temp.path().join("objects")).map_err(output_error)?;
    let limits = Limits::default();
    let mut package = Package {
        dir: temp.path(),
        remaining: limits.artifacts.max_total_bytes,
        limits,
        files: BTreeMap::new(),
    };
    package.collect(state, round)?;
    let entries = package.files.into_values().collect::<Vec<_>>();
    let inventory = inventory_bytes(&entries, &package.limits).map_err(output_error)?;
    fs::write(temp.path().join("inventory.json"), &inventory).map_err(output_error)?;
    // Publish only a complete directory. An interrupted or repeated export cannot
    // replace a previously examined inventory, even an empty destination directory.
    rustix::fs::renameat_with(
        rustix::fs::CWD,
        temp.path(),
        rustix::fs::CWD,
        out,
        rustix::fs::RenameFlags::NOREPLACE,
    )
    .map_err(output_error)?;
    let r = &round.capture;
    Ok(
        json!({"round":r.membership.round,"genesis":r.genesis,"head":r.head,"sequence":r.sequence,
        "instance":round.instance,"inventory":Bytes::of(Key::parse("inventory.json").map_err(output_error)?, &inventory)}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn corrections_keep_both_originals_and_charge_distinct_bytes()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        fs::create_dir(dir.path().join("objects"))?;
        let mut package = Package {
            dir: dir.path(),
            remaining: 6,
            limits: Limits::default(),
            files: BTreeMap::new(),
        };
        let key = Key::parse("pins.json")?;
        let a = Bytes::of(key.clone(), b"old");
        let b = Bytes::of(key.clone(), b"new");
        assert!(package.object(&a, || Ok(b"bad".to_vec())).is_err());
        package.object(&a, || Ok(b"old".to_vec()))?;
        package.object(&b, || Ok(b"new".to_vec()))?;
        package.object(&a, || {
            Err(restore("duplicate should use the retained body"))
        })?;
        assert!(
            package
                .object(&Bytes::of(key, b"x"), || Ok(vec![b'x']))
                .is_err()
        );
        for (reference, expected) in [(a, b"old"), (b, b"new")] {
            assert_eq!(
                fs::read(dir.path().join("objects").join(reference.sha256.as_str()))?,
                expected
            );
        }
        Ok(())
    }

    #[test]
    fn busy_work_precedes_a_missing_or_changed_decision() -> Result<(), Box<dyn std::error::Error>>
    {
        let dir = tempfile::tempdir()?;
        let work = environment::Work {
            workspace: dir.path().to_owned(),
            work: "atlas".into(),
            critic_journal: None,
        };
        let path = dir.path().join(".critx/work/atlas");
        fs::create_dir_all(path.join("decision"))?;
        let decision = store::bind(
            Key::parse(".critx/work/atlas/decision/1.json")?,
            b"original",
            "critx.decision/1",
        );
        let read = || work_record(decision_record(&work, &decision), "the cited decision");
        let writer = fs::File::open(&path)?;
        writer.lock()?;
        assert!(
            matches!(read(), Err(e) if e.code == Code::WorkBusy && e.to_string() == store::BUSY)
        );
        drop(writer);
        assert!(matches!(read(), Err(e) if e.code == Code::RestoreRequired));
        let file = dir.path().join(decision.key.as_str());
        fs::write(&file, b"modified")?;
        assert!(matches!(read(), Err(e) if e.code == Code::RestoreRequired));
        fs::write(file, b"original")?;
        assert_eq!(read()?, b"original");
        Ok(())
    }

    #[tokio::test]
    async fn inspection_never_installs_adapters_or_bootstraps()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::native::release::{
            OperatorOptions, command::RoundCommand, train_host::TrainHost,
        };
        let dir = tempfile::tempdir()?;
        // A malformed adapter binding must not even be parsed to inspect enrollment.
        fs::write(dir.path().join(environment::FILE), b"{")?;
        let out = dir.path().join("export");
        for command in [
            RoundCommand::Status {
                round: "atlas".into(),
            },
            RoundCommand::Handoff {
                round: "atlas".into(),
                out,
            },
        ] {
            let options = OperatorOptions {
                root: dir.path().to_owned(),
                credential_file: dir.path().join("absent"),
            };
            let response = TrainHost::execute(Some(options), &command).await;
            assert_eq!(
                response.refusal.map(|r| r.code),
                Some(Code::EnrollmentUnavailable)
            );
            assert_eq!(dir.path().read_dir()?.count(), 1);
        }
        Ok(())
    }
}
