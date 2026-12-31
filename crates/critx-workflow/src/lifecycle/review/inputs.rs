//! Bind review citations independently of the verifier's inputs.
use super::{BTreeMap, Bodies, Bytes, Key, Result, Review, Store, bound_input};
use critx_wire::Sha256Hex;

type Binding = (Key, Sha256Hex, u64);

fn binding(b: &Bytes) -> Binding {
    (b.key.clone(), b.sha256.clone(), b.byte_len)
}

fn context(work: &Store<'_>, pin: &Bytes) -> Result<Key> {
    work.key(&format!(
        "review-context/{}/{}",
        critx_wire::sha256_hex(pin.key.as_str().as_bytes()),
        pin.sha256
    ))
}

fn revisions(r: &mut Review) -> impl Iterator<Item = &mut Bytes> {
    r.subjects
        .iter_mut()
        .chain(&mut r.baselines)
        .map(|s| &mut s.original)
        .chain(r.units.iter_mut().map(|u| &mut u.anchor.revision))
        .chain(r.remarks.iter_mut().map(|n| &mut n.anchor.revision))
        .chain(r.comments.iter_mut().filter_map(|c| match &mut c.target {
            critx_protocol::review::CommentTarget::Anchor(a) => Some(&mut a.revision),
            critx_protocol::review::CommentTarget::Remark(_) => None,
        }))
        .chain(r.proposals.iter_mut().map(|p| &mut p.target.revision))
        .chain(
            r.edits
                .iter_mut()
                .flat_map(|e| [&mut e.before, &mut e.after]),
        )
        .chain(r.observations.iter_mut().map(|o| &mut o.revision))
        .chain(r.judgements.iter_mut().map(|j| &mut j.revision))
        .chain(r.waivers.iter_mut().map(|w| &mut w.revision))
}

/// Host keys are seeded only from the checked delivery and baseline originals.
pub(super) fn host_bindings(
    originals: &Bodies,
    subjects: &[critx_protocol::review::Subject],
    delivery: &Bodies,
) -> BTreeMap<Binding, Key> {
    originals
        .iter()
        .chain(
            subjects
                .iter()
                .filter_map(|s| delivery.get_key_value(&s.path)),
        )
        .map(|(k, b)| (binding(&Bytes::of(k.clone(), b)), k.clone()))
        .collect()
}
/// Save retains version bodies by digest. An endpoint without one still gets a
/// key, but does not cause a read from that published path in the checkout.
pub(super) fn project(
    work: &Store<'_>,
    r: &mut Review,
    originals: &mut Bodies,
    mut targets: BTreeMap<Binding, Key>,
) -> Result<bool> {
    let mut changed = false;
    let mut rename = |pin: &Bytes| -> Result<Key> {
        let key = match targets.entry(binding(pin)) {
            std::collections::btree_map::Entry::Occupied(e) => e.into_mut(),
            std::collections::btree_map::Entry::Vacant(e) => e.insert(context(work, pin)?),
        };
        changed |= *key != pin.key;
        Ok(key.clone())
    };
    for pin in r
        .origins
        .iter()
        .map(|o| critx_cert::raw(&o.source))
        .chain(r.evidence.iter().map(|e| match e {
            critx_protocol::review::Evidence::Raw(b) => b.clone(),
            critx_protocol::review::Evidence::Record(pin) => critx_cert::raw(pin),
        }))
    {
        let key = rename(&pin)?;
        if let std::collections::btree_map::Entry::Vacant(slot) = originals.entry(key) {
            slot.insert(bound_input(work, &pin)?);
        }
    }
    let mut evidence = BTreeMap::new();
    for e in &mut r.evidence {
        let (pin, key) = match e {
            critx_protocol::review::Evidence::Raw(b) => (b.clone(), &mut b.key),
            critx_protocol::review::Evidence::Record(p) => (critx_cert::raw(p), &mut p.key),
        };
        *key = rename(&pin)?;
        evidence.insert(pin.key, key.clone());
    }
    for key in r.remarks.iter_mut().flat_map(|n| &mut n.evidence) {
        key.clone_from(evidence.get(key).ok_or("missing published evidence")?);
    }
    for origin in &mut r.origins {
        origin.source.key = rename(&critx_cert::raw(&origin.source))?;
    }
    for pin in revisions(r) {
        let target = rename(pin)?;
        if let std::collections::btree_map::Entry::Vacant(slot) = originals.entry(target.clone()) {
            let blob = work.key(&format!("blobs/{}", pin.sha256))?;
            if work
                .root
                .resolve(std::path::Path::new(blob.as_str()))?
                .try_exists()?
            {
                let bytes = work.read(&blob)?;
                if Bytes::of(pin.key.clone(), &bytes) == *pin {
                    slot.insert(bytes);
                }
            }
        }
        pin.key = target;
    }
    Ok(changed)
}

#[cfg(test)]
mod tests {
    use super::super::{RepositoryRoot, bind, json, prepare_review, store};
    use super::*;
    use critx_protocol::review::{Evidence, Limits};

    #[test]
    fn projecting_keys_preserves_findings_and_judgements() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = RepositoryRoot::open_absolute(dir.path())?;
        std::fs::write(dir.path().join("chapter.md"), b"# Chapter\ncurrent\n")?;
        let (work, seed, host, requirements) = prepare_review(&root, "chapter.md", None, false)?;
        let mut state = 1649_u32;
        for i in 0..256 {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let mut publication = seed.clone();
            let mut supplied = host.clone();
            let mut expected = Vec::new();
            let mut members = Vec::new();
            for j in 0..=state % 4 {
                let body = format!("revision {}", (state >> j) % 7).into_bytes();
                work.blob(&body)?;
                let path = match (state >> (j + 5)) % 4 {
                    0 => format!("Chapter{j}.md"),
                    1 => format!("chapter.md/detail-{j}"),
                    2 => format!(".critx/work/{}/originals/bad/chapter-{j}", work.work),
                    _ => format!("é/draft-{j}"),
                };
                let pin = Bytes::of(Key::parse(&path)?, &body);
                supplied.insert(pin.key.clone(), body.clone());
                let target = context(&work, &pin)?;
                expected.push((target, body));
                let anchor = json!({"document":"chapter.md","revision":pin,"target":{"kind":"span","span":{"start":0,"end":1}}});
                publication.remarks.push(serde_json::from_value(json!({
                    "id":format!("open-{j}"),"origin":"reader","kind":"finding","severity":"blocking",
                    "text":"Published finding","anchor":anchor,"evidence":[pin.key]
                }))?);
                let unit = seed.units.first().ok_or("missing unit")?;
                publication.judgements.push(serde_json::from_value(json!({
                    "origin":"reader","unit":unit.id,"revision":pin,"item_sha256":unit.item_sha256,
                    "verdict":"finding","remarks":[format!("open-{j}")]
                }))?);
                members.push(pin.clone());
                publication.evidence.push(Evidence::Raw(pin));
            }
            origin(&work, &members, &mut publication, &mut supplied)?;
            let saved = critx_review::save(publication)?;
            critx_protocol::review::check_published(
                saved.review(),
                &store::artifacts(&supplied)?,
                &requirements,
            )?;
            let mut examined = saved.review().clone();
            let mut originals = host.clone();
            let targets = host_bindings(&host, &[], &Bodies::new());
            project(&work, &mut examined, &mut originals, targets)?;
            let mut wanted = saved.review().clone();
            for ((n, e), (key, bytes)) in wanted
                .remarks
                .iter_mut()
                .zip(&mut wanted.evidence)
                .zip(expected)
            {
                n.anchor.revision.key = key.clone();
                n.evidence = vec![key.clone()];
                *e = Evidence::Raw(n.anchor.revision.clone());
                assert_eq!(originals.get(&key), Some(&bytes), "shape {i}");
            }
            for (j, n) in wanted.judgements.iter_mut().zip(&wanted.remarks) {
                j.revision.key.clone_from(&n.anchor.revision.key);
            }
            for o in &mut wanted.origins {
                o.source.key = context(&work, &critx_cert::raw(&o.source))?;
            }
            assert_eq!(examined, wanted, "shape {i}");
            let checked = critx_protocol::review::check(
                &examined,
                &store::artifacts(&originals)?,
                &requirements,
            )?;
            assert!(critx_protocol::review::closed_remarks(&checked, |a, b| a == b).is_empty());
            if i == 0 {
                let republished = critx_review::save(examined.clone())?;
                let Err(error) = critx_protocol::review::check_published(
                    republished.review(),
                    &store::artifacts(&originals)?,
                    &requirements,
                ) else {
                    return Err("a new publication requires literal inventory membership".into());
                };
                assert_eq!(error.pointer, "/judgements/0/revision");
            }
            let rows = examine(&work, &examined, originals)?;
            for finding in &saved.review().remarks {
                assert!(
                    rows.obligations.iter().any(|row| row.target == finding.id
                        && row.reason == "finding_open"
                        && row.outcome == critx_cert::Outcome::Fail),
                    "shape {i}: {}",
                    finding.id
                );
            }
        }
        Ok(())
    }

    fn origin(
        work: &Store<'_>,
        members: &[Bytes],
        publication: &mut Review,
        supplied: &mut Bodies,
    ) -> Result<()> {
        let source = critx_wire::inventory_bytes(members, &Limits::default())?;
        let pin = bind(
            Key::parse("source.json")?,
            &source,
            critx_wire::INVENTORY_FORMAT,
        );
        work.blob(&source)?;
        supplied.insert(pin.key.clone(), source);
        publication.actors.push(serde_json::from_value(
            json!({"id":"reader","kind":"person","user":"reader"}),
        )?);
        publication.origins.push(serde_json::from_value(
            json!({"id":"reader","actor":"reader","run_id":"notes","source":pin}),
        )?);
        Ok(())
    }

    fn examine(
        work: &Store<'_>,
        r: &Review,
        mut originals: Bodies,
    ) -> Result<critx_cert::Examination> {
        let bytes = critx_protocol::review::canonical_bytes(r)?;
        let pin = bind(
            Key::parse("review.json")?,
            &bytes,
            critx_protocol::review::FORMAT,
        );
        originals.insert(pin.key.clone(), bytes);
        let inv = work.view(&originals)?;
        originals.insert(inv.key.clone(), work.read(&inv.key)?);
        let mut views = critx_protocol::BindingViews::default();
        views.sets.insert(
            critx_protocol::ViewId::Delivery,
            store::artifacts(&originals)?,
        );
        Ok(critx_cert::examine(
            critx_cert::Purpose::Analyze,
            &critx_cert::Selection {
                inventory: Some(inv),
                subjects: vec![pin],
                ..Default::default()
            },
            views,
            &Limits::default(),
        )?)
    }
}
