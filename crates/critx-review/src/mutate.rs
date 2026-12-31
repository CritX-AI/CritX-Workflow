//! Explicit, revision-bound edits over caller-owned originals. No filesystem access.
use critx_protocol::review::{
    Bytes, Edit, Error, Key, LOCATION_BUDGET, Location, Proposal, Replacement, Subject, Suggestion,
    locate,
};
use critx_wire::{Code, sha256_hex};

/// Produce one new subject version. The caller installs the returned edit and original together.
pub fn edit(
    subject: &Subject,
    before: &[u8],
    actor: &str,
    id: &str,
    changes: Vec<Replacement>,
) -> Result<(Edit, Vec<u8>), Error> {
    let bad = || {
        Error::new(
            Code::InvalidRelationship,
            Some(subject.path.clone()),
            "/edit",
        )
    };
    if Bytes::of(subject.original.key.clone(), before) != subject.original || changes.is_empty() {
        return Err(bad());
    }
    let index = locate::SubjectIndex::new(before);
    let mut budget = LOCATION_BUDGET;
    let mut spans = Vec::with_capacity(changes.len());
    for change in &changes {
        let Location::Exact(range) = index.locate(&change.target, true, &mut budget)? else {
            return Err(bad());
        };
        spans.push((range, change));
    }
    spans.sort_unstable_by_key(|(range, _)| range.start);
    let mut after = Vec::new();
    let mut end = 0;
    for (i, (range, change)) in spans.iter().enumerate() {
        if range.start < end || i > 0 && spans[i - 1].0.start == range.start {
            return Err(bad());
        }
        after.extend_from_slice(&before[end..range.start]);
        after.extend_from_slice(change.replacement.as_bytes());
        end = range.end;
    }
    after.extend_from_slice(&before[end..]);
    let digest = sha256_hex(&after);
    if digest == subject.original.sha256 {
        return Err(bad());
    }
    // Distinct documents may have identical bytes. Their retained versions still need distinct keys.
    let key = Key::parse(&format!(
        "originals/{}/{}",
        sha256_hex(subject.path.as_str().as_bytes()),
        digest
    ))?;
    Ok((
        Edit {
            id: id.into(),
            actor: actor.into(),
            document: subject.path.clone(),
            before: subject.original.clone(),
            after: Bytes::of(key, &after),
            replacements: changes,
        },
        after,
    ))
}

/// Admit a named proposal against this exact subject, before it joins a batch edit.
pub fn proposal(subject: &Subject, before: &[u8], p: &Proposal) -> Result<Replacement, Error> {
    let bad = || {
        Error::new(
            Code::InvalidRelationship,
            Some(subject.path.clone()),
            format!("/proposals/{}", p.id),
        )
    };
    if p.target.document != subject.path
        || p.target.revision != subject.original
        || Bytes::of(subject.original.key.clone(), before) != subject.original
    {
        return Err(bad());
    }
    let Location::Exact(span) = locate(&p.target, before) else {
        return Err(bad());
    };
    if sha256_hex(&before[span.clone()]) != p.expected_sha256 {
        return Err(bad());
    }
    let replacement = match &p.suggestion {
        Suggestion::Replacement(s) => s,
        Suggestion::Insertion(s) if span.is_empty() => s,
        _ => return Err(bad()),
    };
    Ok(Replacement {
        target: p.target.target.clone(),
        replacement: replacement.clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use critx_protocol::review::{Anchor, Span, Target};
    #[test]
    fn refuses_changed_original_and_stale_proposal() {
        let before = b"row";
        let key = Key::parse("draft.md").unwrap();
        let subject = Subject {
            path: key.clone(),
            original: Bytes::of(key, before),
        };
        let mut p = Proposal {
            id: "p".into(),
            origin: "agent".into(),
            target: Anchor {
                document: subject.path.clone(),
                revision: subject.original.clone(),
                target: Target::Span {
                    span: Span { start: 0, end: 3 },
                },
            },
            expected_sha256: sha256_hex(before),
            suggestion: Suggestion::Replacement("new".into()),
        };
        let change = proposal(&subject, before, &p).unwrap();
        assert!(edit(&subject, b"bad", "owner", "e", vec![change.clone()]).is_err());
        assert!(
            edit(
                &subject,
                before,
                "owner",
                "e",
                vec![change.clone(), change.clone()]
            )
            .is_err()
        );
        let (edit, new) = edit(&subject, before, "owner", "e", vec![change]).unwrap();
        assert_eq!(new, b"new");
        assert_eq!(edit.after.sha256, sha256_hex(&new));
        p.expected_sha256 = sha256_hex(b"old");
        assert!(proposal(&subject, before, &p).is_err());
    }
}
