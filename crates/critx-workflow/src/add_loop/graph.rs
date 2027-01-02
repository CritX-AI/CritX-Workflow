//! Compare live inputs during production and recheck frozen graph facts without rescanning.
use super::capture::{MAX_MANIFEST, MAX_TOTAL, Manifest};
use super::{
    AddBundle, AddGateRow, AddTraceSummary, Bytes, Inputs, Key, Reader, RecordRef, RepositoryRoot,
    Result, Reviews, binding, gate, input_key, present, store,
};
use crate::repo_graph::{
    self, DEFAULT_GRAPH_REL, DEFAULT_OVERLAY_REL, MAX_GRAPH_BYTES, MAX_OVERLAY_BYTES, scan,
};
use critx_protocol::repo_graph::{GraphOverlay, RepoGraph, resolve, trace};
use critx_wire::Limits;
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

// The same selected implementation, verification and policy inputs are
// available to both the live producer and the offline bundle reader.
fn select(graph: &RepoGraph, reviews: &mut Reviews) {
    use critx_protocol::repo_graph::{EdgeKind, InputKind};
    let targets: BTreeSet<_> = graph
        .edges
        .iter()
        .filter(|e| {
            matches!(
                e.kind,
                EdgeKind::ImplementsRequirement | EdgeKind::VerifiesRequirement
            )
        })
        .map(|e| &e.from)
        .chain(
            graph
                .inputs
                .iter()
                .filter(|i| {
                    matches!(
                        i.kind,
                        InputKind::Source | InputKind::PathModule | InputKind::Policy
                    )
                })
                .map(|i| &i.source_id),
        )
        .collect();
    for node in &graph.nodes {
        if let Some(pin) = &node.source {
            reviews.originals.insert(pin.key.clone());
            if targets.contains(&node.id) {
                reviews.required.insert(pin.key.clone());
            }
        }
    }
}

pub(super) struct Assessment {
    pub record: Option<RecordRef>,
    pub overlay: Option<RecordRef>,
    pub trace: AddTraceSummary,
    pub requirement_trace: Option<Value>,
    pub gate: AddGateRow,
    pub pending: Option<Pending>,
}

pub(super) struct Pending {
    pub key: Key,
    pub bytes: Vec<u8>,
    replace: bool,
}

impl Pending {
    pub fn write(&self, root: &RepositoryRoot) -> Result<()> {
        let path = root.state().resolve(Path::new(self.key.as_str()))?;
        fs::create_dir_all(path.parent().ok_or("missing graph directory")?)?;
        store::atomic(&path, &self.bytes, self.replace)
    }
}

// Inspect only the declared originals here. In particular, a frozen handoff
// never consults a workspace cache or the live archive.
fn examine(
    reader: &Reader<'_>,
    graph: &RepoGraph,
    overlay: Option<&GraphOverlay>,
    evidence: &mut Vec<Bytes>,
) -> Result<(AddTraceSummary, bool)> {
    let resolved = resolve(graph, overlay)?;
    let coverage = trace(&resolved);
    let summary = AddTraceSummary {
        requirements_total: coverage.requirements.len() as u64,
        implemented_count: coverage.implemented.len() as u64,
        verified_count: coverage.verified.len() as u64,
        stale_overlay_notes: coverage.stale_overlay_notes as u64,
        unresolved_challenges: 0,
    };
    let mut originals = BTreeMap::new();
    let mut pass = coverage.passes;
    let mut ranges = BTreeMap::<_, Vec<_>>::new();
    for span in overlay
        .into_iter()
        .flat_map(|o| &o.annotations)
        .flat_map(|a| &a.citations)
    {
        ranges.entry(&span.source_key).or_default().push(span);
    }
    let mut remaining = MAX_TOTAL;
    for (key, spans) in ranges {
        let raw = if let Some(prefix) = key.as_str().strip_prefix("captures/") {
            let id = prefix.strip_suffix("/raw").ok_or("invalid capture key")?;
            critx_wire::Sha256Hex::parse(id)?;
            let manifest = input_key(&format!("captures/{id}/manifest"))?;
            let body = reader.bounded(&manifest, MAX_MANIFEST)?;
            let doc = Manifest::decode(&body, id, |bytes| Ok(reader.json(bytes)?))?;
            remaining = remaining
                .checked_sub(doc.bytes)
                .ok_or("capture total exceeds 64 MiB")?;
            originals.insert(manifest.clone(), Bytes::of(manifest, &body));
            let raw = reader.bounded(key, doc.bytes as u64)?;
            doc.visit(&raw, |chunk, part| {
                let name = input_key(&format!("captures/{id}/chunks/{chunk}"))?;
                if !originals.contains_key(&name) {
                    if reader.bounded(&name, part.len() as u64)? != part {
                        return Err("capture chunk binding mismatch".into());
                    }
                    originals.insert(name.clone(), Bytes::of(name, part));
                }
                Ok(())
            })?;
            raw
        } else {
            reader.regular(key)?
        };
        for span in spans {
            span.verify_bytes(&raw)?;
        }
        originals.insert(key.clone(), Bytes::of(key.clone(), &raw));
    }
    // A cited capture may also be a graph source. Read it under the manifest
    // limit once and compare every graph binding to those same bytes.
    for pin in graph.nodes.iter().filter_map(|n| n.source.as_ref()) {
        if let Some(actual) = originals.get(&pin.key) {
            pass &= actual == pin;
            continue;
        }
        if !present(reader.root, pin.key.as_str())? {
            pass = false;
            continue;
        }
        let actual = Bytes::of(pin.key.clone(), &reader.regular(&pin.key)?);
        pass &= &actual == pin;
        originals.insert(pin.key.clone(), actual);
    }
    evidence.extend(originals.into_values());
    Ok((summary, pass))
}

pub(super) fn verify(
    reader: &Reader<'_>,
    bundle: &AddBundle,
    entries: &[Bytes],
    reviews: &mut Reviews,
) -> Result<bool> {
    let graph = RepoGraph::decode(
        &reader.bounded(&bundle.repo_graph.key, MAX_GRAPH_BYTES)?,
        &Limits::default(),
    )?;
    select(&graph, reviews);
    let overlay = bundle
        .repo_graph_overlay
        .as_ref()
        .map(|r| -> Result<_> {
            Ok(GraphOverlay::decode(
                &reader.bounded(&r.key, MAX_OVERLAY_BYTES)?,
                &Limits::default(),
            )?)
        })
        .transpose()?;
    let mut evidence = vec![binding(&bundle.repo_graph)];
    evidence.extend(bundle.repo_graph_overlay.iter().map(binding));
    let (summary, pass) = examine(reader, &graph, overlay.as_ref(), &mut evidence)?;
    let row = gate("GRAPH-IMPACT", pass, evidence, "");
    // A verified handoff has no unresolved challenges. Recheck review closure separately.
    Ok(pass
        && summary == bundle.trace_summary
        && bundle.gates.contains(&row)
        && row.evidence.iter().all(|b| {
            entries
                .binary_search_by(|e| e.key.cmp(&b.key))
                .ok()
                .and_then(|i| entries.get(i))
                == Some(b)
        }))
}

pub(super) fn assess(
    reader: &Reader<'_>,
    inputs: &Inputs,
    destination: Option<&Path>,
    reviews: &mut Reviews,
) -> Result<Assessment> {
    let root = reader.root;
    let name = inputs.graph.as_deref().unwrap_or(DEFAULT_GRAPH_REL);
    let exists = present(root, name)?;
    let mut assessment = Assessment {
        record: None,
        overlay: None,
        pending: None,
        requirement_trace: None,
        trace: AddTraceSummary {
            requirements_total: 0,
            implemented_count: 0,
            verified_count: 0,
            stale_overlay_notes: 0,
            unresolved_challenges: 0,
        },
        gate: gate(
            "GRAPH-IMPACT",
            false,
            vec![],
            "Build the repository graph or use --auto-graph.",
        ),
    };
    if !exists && !inputs.auto_graph {
        return Ok(assessment);
    }
    let key = input_key(name)?;
    let mut bytes = if exists {
        reader.bounded(&key, MAX_GRAPH_BYTES)?
    } else {
        vec![]
    };
    let saved = if exists
        && !(inputs.auto_graph && inputs.graph.is_none() && repo_graph::legacy_cache(&bytes))
    {
        Some(RepoGraph::decode(&bytes, &Limits::default())?)
    } else {
        None
    };
    let roots: Vec<_> = saved
        .iter()
        .flat_map(|g| &g.include_roots)
        .map(ToString::to_string)
        .collect();
    let live = scan::build_graph_with(root, &roots, |rel, max| -> Result<_> {
        reader.bounded(&input_key(rel)?, max)
    })?;
    let current = saved.as_ref() == Some(&live);
    if inputs.auto_graph && !current {
        bytes = live.encode()?;
        if let Some(dir) = destination {
            let path = root.state().resolve(Path::new(name))?;
            let graph_path = crate::lifecycle::folded(&path.to_string_lossy()).into_owned();
            let output = crate::lifecycle::folded(&dir.to_string_lossy()).into_owned();
            if Path::new(&graph_path).starts_with(&output)
                || Path::new(&output).starts_with(&graph_path)
            {
                return Err("place the workspace graph outside the handoff directory".into());
            }
        }
        assessment.pending = Some(Pending {
            key: key.clone(),
            bytes: bytes.clone(),
            replace: exists,
        });
    }
    let reference = store::bind(key, &bytes, RepoGraph::FORMAT);
    let mut evidence = vec![binding(&reference)];
    assessment.record = Some(reference);
    let overlay_key = inputs
        .graph_overlay
        .as_deref()
        .unwrap_or(DEFAULT_OVERLAY_REL);
    if inputs.graph_overlay.is_none() {
        repo_graph::overlay::load_overlay(root, &live)?;
    }
    let overlay = if present(root, overlay_key)? {
        let key = input_key(overlay_key)?;
        let bytes = reader.bounded(&key, MAX_OVERLAY_BYTES)?;
        let record = store::bind(key, &bytes, GraphOverlay::FORMAT);
        evidence.push(binding(&record));
        assessment.overlay = Some(record);
        Some(GraphOverlay::decode(&bytes, &Limits::default())?)
    } else {
        None
    };
    let (summary, pass) = examine(reader, &live, overlay.as_ref(), &mut evidence)?;
    select(&live, reviews);
    assessment.trace = summary;
    assessment.requirement_trace = Some(super::evidence::summarize_requirement_trace(&live));
    assessment.gate = gate(
        "GRAPH-IMPACT",
        pass && (inputs.auto_graph || current)
            && (inputs.graph_overlay.is_none() || overlay.is_some()),
        evidence,
        "Refresh the graph and architectural overlay, then link implementation and verification for every requirement.",
    );
    Ok(assessment)
}
