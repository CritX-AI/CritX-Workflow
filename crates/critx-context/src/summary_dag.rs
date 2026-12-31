//! Bind derived, non-authoritative summaries to exact archived source spans.
use crate::{
    Archive, BindingMode, CaptureRef, Error, MAX_CAPTURE_BYTES, MAX_TRANSFER_BYTES, Result,
    Storage, bound, capture::message_ranges, decode, encode, hash, is_hash,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;

const FORMAT: &str = "critx.context.summary-dag/1";
const MAX_NODES: usize = 512;
const MAX_SPANS: usize = 256;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SummaryTier {
    Tier1,
    Tier2,
    Tier3,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KeepRecord {
    pub paths: Vec<String>,
    pub symbols: Vec<String>,
    pub error_codes: Vec<String>,
    pub decisions: Vec<String>,
    pub open_blockers: Vec<String>,
}

/// Both ranges are zero-based, end-exclusive. Bytes include inner separators.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceSpan {
    pub capture: CaptureRef,
    pub message_ordinals: Range<usize>,
    pub raw_byte_offsets: Range<usize>,
}

fn offsets(ranges: &[Range<usize>], ordinals: Range<usize>) -> Result<Range<usize>> {
    let selected = ranges.get(ordinals).ok_or(Error::Integrity)?;
    Ok(selected.first().ok_or(Error::Integrity)?.start
        ..selected.last().ok_or(Error::Integrity)?.end)
}

fn ranges(bytes: &[u8], capture: &CaptureRef, format: &str) -> Result<Vec<Range<usize>>> {
    if format == crate::artifact::PI_SOURCE {
        Ok(crate::pi_session::raw_ranges(bytes)?.1)
    } else if format == crate::artifact::OBSERVATION_SOURCE {
        Ok(Vec::new())
    } else {
        message_ranges(bytes, capture.messages)
    }
}

impl SourceSpan {
    /// An observation has no message ordinals. Its span is an exact byte interval.
    ///
    /// # Errors
    /// Requires an authenticated observation and a nonempty in-bounds range.
    pub fn observation<S: Storage>(
        archive: &Archive<S>,
        capture: &CaptureRef,
        bytes: Range<usize>,
    ) -> Result<Self> {
        archive.fresh()?;
        if archive.ensure_member(capture)?.format != crate::artifact::OBSERVATION_SOURCE
            || bytes.is_empty()
            || bytes.end > capture.bytes
        {
            return Err(Error::Integrity);
        }
        Ok(Self {
            capture: capture.clone(),
            message_ordinals: 0..0,
            raw_byte_offsets: bytes,
        })
    }

    /// # Errors
    /// Requires a complete authenticated message capture and a nonempty interval.
    pub fn messages<S: Storage>(
        archive: &Archive<S>,
        capture: &CaptureRef,
        ordinals: Range<usize>,
    ) -> Result<Self> {
        let ranges = ranges(
            &archive.authenticated_bytes(capture)?,
            capture,
            &archive.ensure_member(capture)?.format,
        )?;
        Ok(Self {
            capture: capture.clone(),
            raw_byte_offsets: offsets(&ranges, ordinals.clone())?,
            message_ordinals: ordinals,
        })
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SummaryNode {
    pub format: String,
    pub derived_observation: bool,
    pub tier: SummaryTier,
    pub children: Vec<String>,
    pub effective_captures: Vec<CaptureRef>,
    pub spans: Vec<SourceSpan>,
    pub doctrine_sha256: String,
    pub model_id: String,
    pub keep: KeepRecord,
    pub summary: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SummaryDag {
    pub format: String,
    pub derived_observation: bool,
    pub nodes: BTreeMap<String, SummaryNode>,
}

impl Default for SummaryDag {
    fn default() -> Self {
        Self {
            format: FORMAT.into(),
            derived_observation: true,
            nodes: BTreeMap::new(),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct ExpandedSpan {
    pub span: SourceSpan,
    pub bytes: Vec<u8>,
    pub authenticated_chunks: Vec<String>,
}

fn captures(spans: &[SourceSpan]) -> Vec<CaptureRef> {
    let mut seen = BTreeSet::new();
    spans
        .iter()
        .filter(|s| seen.insert(&s.capture.manifest))
        .map(|s| s.capture.clone())
        .collect()
}

impl SummaryNode {
    /// Construct a candidate leaf. Publication authenticates its source spans.
    #[must_use]
    pub fn leaf(
        spans: Vec<SourceSpan>,
        doctrine_sha256: String,
        model_id: String,
        keep: KeepRecord,
        summary: String,
    ) -> Self {
        Self {
            format: FORMAT.into(),
            derived_observation: true,
            tier: SummaryTier::Tier1,
            children: Vec::new(),
            effective_captures: captures(&spans),
            spans,
            doctrine_sha256,
            model_id,
            keep,
            summary,
        }
    }

    fn encoded(&self) -> Result<Vec<u8>> {
        if self.format != FORMAT
            || !self.derived_observation
            || !is_hash(&self.doctrine_sha256)
            || self.model_id.trim().is_empty()
            || self.summary.trim().is_empty()
            || self.spans.is_empty()
        {
            return Err(Error::Integrity);
        }
        bound("summary", "model bytes", self.model_id.len(), 256)?;
        bound("summary", "text bytes", self.summary.len(), 64 * 1024)?;
        bound("summary", "spans", self.spans.len(), MAX_SPANS)?;
        bound("summary", "children", self.children.len(), MAX_NODES)?;
        let mut total = 0usize;
        for set in [
            &self.keep.paths,
            &self.keep.symbols,
            &self.keep.error_codes,
            &self.keep.decisions,
            &self.keep.open_blockers,
        ] {
            bound("summary", "keep entries", set.len(), 256)?;
            for item in set {
                total = total.saturating_add(item.len());
                bound("summary", "keep bytes", total, 64 * 1024)?;
            }
        }
        for span in &self.spans {
            span.capture.validate()?;
        }
        if self.effective_captures != captures(&self.spans)
            || self.children.iter().any(|id| !is_hash(id))
        {
            return Err(Error::Integrity);
        }
        encode(self)
    }
}

impl SummaryDag {
    fn lineage(&self, tier: SummaryTier, children: &[String]) -> Result<Vec<SourceSpan>> {
        let lower = match tier {
            SummaryTier::Tier1 => return Err(Error::Integrity),
            SummaryTier::Tier2 => SummaryTier::Tier1,
            SummaryTier::Tier3 => SummaryTier::Tier2,
        };
        bound("summary", "children", children.len(), MAX_NODES)?;
        if children.len() < 2 || children.iter().collect::<BTreeSet<_>>().len() != children.len() {
            return Err(Error::Integrity);
        }
        let mut spans = Vec::new();
        let mut seen = BTreeSet::new();
        for id in children {
            let child = self.nodes.get(id).ok_or(Error::Missing)?;
            // A strict tier decrease on every edge also excludes cycles.
            if child.tier != lower {
                return Err(Error::Integrity);
            }
            bound("summary", "spans", child.spans.len(), MAX_SPANS)?;
            for span in &child.spans {
                if seen.insert((
                    &span.capture.manifest,
                    span.message_ordinals.start,
                    span.message_ordinals.end,
                    span.raw_byte_offsets.start,
                    span.raw_byte_offsets.end,
                )) {
                    bound("summary", "spans", spans.len() + 1, MAX_SPANS)?;
                    spans.push(span.clone());
                }
            }
        }
        Ok(spans)
    }

    /// # Errors
    /// Requires two or more distinct children from the immediately lower tier.
    pub fn parent(
        &self,
        tier: SummaryTier,
        children: Vec<String>,
        doctrine_sha256: String,
        model_id: String,
        keep: KeepRecord,
        summary: String,
    ) -> Result<SummaryNode> {
        let spans = self.lineage(tier, &children)?;
        let mut node = SummaryNode::leaf(spans, doctrine_sha256, model_id, keep, summary);
        node.tier = tier;
        node.children = children;
        Ok(node)
    }

    /// # Errors
    /// Rejects inconsistent lineage, invalid metadata and excessive graph sizes.
    pub fn insert(&mut self, node: SummaryNode) -> Result<String> {
        let id = hash(&node.encoded()?);
        self.check_edges(&node)?;
        if !self.nodes.contains_key(&id) {
            bound("summary", "nodes", self.nodes.len() + 1, MAX_NODES)?;
        }
        self.nodes.insert(id.clone(), node);
        Ok(id)
    }

    fn check_edges(&self, node: &SummaryNode) -> Result<()> {
        if node.tier == SummaryTier::Tier1 {
            if !node.children.is_empty() {
                return Err(Error::Integrity);
            }
        } else if node.spans != self.lineage(node.tier, &node.children)? {
            return Err(Error::Integrity);
        }
        Ok(())
    }

    fn check(&self) -> Result<()> {
        if self.format != FORMAT || !self.derived_observation || self.nodes.is_empty() {
            return Err(Error::Integrity);
        }
        bound("summary", "nodes", self.nodes.len(), MAX_NODES)?;
        let mut bytes = 0;
        for (id, node) in &self.nodes {
            let encoded = node.encoded()?;
            bytes += encoded.len();
            bound("summary DAG", "bytes", bytes, MAX_CAPTURE_BYTES)?;
            if hash(&encoded) != *id {
                return Err(Error::Integrity);
            }
            self.check_edges(node)?;
        }
        Ok(())
    }

    /// Authenticate all leaf ranges without materializing their contents.
    ///
    /// # Errors
    /// Refuses inconsistent lineage, unavailable sources or invalid ranges.
    pub fn verify_sources<S: Storage>(&self, archive: &Archive<S>) -> Result<()> {
        self.check()?;
        let mut leaves = Vec::new();
        for node in self.nodes.values().filter(|n| n.tier == SummaryTier::Tier1) {
            bound(
                "summary",
                "leaf spans",
                leaves.len() + node.spans.len(),
                MAX_SPANS,
            )?;
            leaves.extend_from_slice(&node.spans);
        }
        expand(archive, &leaves, false)?;
        Ok(())
    }

    /// Publish separate immutable node and graph objects after authenticating the leaves.
    ///
    /// # Errors
    /// Refuses corrupt lineage, read-only bindings, missing sources and storage failures.
    pub fn save<S: Storage>(&self, archive: &mut Archive<S>) -> Result<String> {
        archive.fresh()?;
        if archive.binding.mode != BindingMode::Writable {
            return Err(Error::ReadOnly);
        }
        let bytes = encode(self)?;
        bound("summary DAG", "bytes", bytes.len(), MAX_CAPTURE_BYTES)?;
        // Enforce the same aggregate decoder budget as a subsequent load.
        decode::<Self>(&bytes, MAX_CAPTURE_BYTES)?;
        self.verify_sources(archive)?;
        for (id, node) in &self.nodes {
            archive
                .store
                .put_immutable(&format!("{id}.summary"), &encode(node)?)?;
        }
        let id = hash(&bytes);
        archive.store.put_immutable(&format!("{id}.dag"), &bytes)?;
        Ok(id)
    }

    /// # Errors
    /// Refuses missing objects, digest mismatches and invalid graphs.
    pub fn load<S: Storage>(archive: &Archive<S>, id: &str) -> Result<Self> {
        archive.fresh()?;
        let graph: Self = decode(
            &archive.object(id, "dag", MAX_CAPTURE_BYTES)?,
            MAX_CAPTURE_BYTES,
        )?;
        graph.check()?;
        if hash(&encode(&graph)?) != id {
            return Err(Error::Integrity);
        }
        for key in graph.nodes.keys() {
            archive.object(key, "summary", MAX_CAPTURE_BYTES)?;
        }
        Ok(graph)
    }
}

fn expand<S: Storage>(
    archive: &Archive<S>,
    spans: &[SourceSpan],
    materialize: bool,
) -> Result<Vec<ExpandedSpan>> {
    let mut sources = BTreeMap::new();
    let mut total = 0usize;
    let mut result = Vec::new();
    let mut returned = 0usize;
    for span in spans {
        let capture = &span.capture;
        if let std::collections::btree_map::Entry::Vacant(slot) = sources.entry(&capture.manifest) {
            total = total.saturating_add(capture.bytes);
            bound("summary sources", "bytes", total, MAX_TRANSFER_BYTES)?;
            let mut job = archive.begin_source_verification(capture)?;
            while archive.verify_source_step(&mut job, 16)?.complete.is_none() {}
            let bytes = archive.authenticated_bytes(capture)?;
            let manifest = archive.ensure_member(capture)?;
            let ranges = ranges(&bytes, capture, &manifest.format)?;
            slot.insert((capture, bytes, ranges, manifest));
        }
        let (source, bytes, ranges, manifest) =
            sources.get(&capture.manifest).ok_or(Error::Integrity)?;
        let range = if manifest.format == crate::artifact::OBSERVATION_SOURCE {
            if span.message_ordinals != (0..0)
                || span.raw_byte_offsets.is_empty()
                || span.raw_byte_offsets.end > bytes.len()
            {
                return Err(Error::Integrity);
            }
            span.raw_byte_offsets.clone()
        } else {
            offsets(ranges, span.message_ordinals.clone())?
        };
        if *source != capture || range != span.raw_byte_offsets {
            return Err(Error::Integrity);
        }
        if materialize {
            returned = returned.saturating_add(range.len());
            bound("summary expansion", "bytes", returned, MAX_TRANSFER_BYTES)?;
            let mut pos = 0;
            let mut authenticated_chunks = Vec::new();
            for chunk in &manifest.chunks {
                if pos < range.end && pos + chunk.bytes > range.start {
                    authenticated_chunks.push(chunk.id.clone());
                }
                pos += chunk.bytes;
            }
            result.push(ExpandedSpan {
                span: span.clone(),
                bytes: bytes.get(range).ok_or(Error::Integrity)?.to_vec(),
                authenticated_chunks,
            });
        }
    }
    Ok(result)
}

/// Check every digest and edge, then authenticate and return the selected raw spans.
/// Derived text never substitutes for the source or confers review authority.
///
/// # Errors
/// Refuses inconsistent digests, tiers, lineage, ordinals, byte ranges or raw data.
pub fn verify_and_expand_summary<S: Storage>(
    archive: &Archive<S>,
    dag: &SummaryDag,
    node_id: &str,
) -> Result<Vec<ExpandedSpan>> {
    dag.check()?;
    let node = dag.nodes.get(node_id).ok_or(Error::Missing)?;
    expand(archive, &node.spans, true)
}

#[test]
fn raw_pi_and_observation_intervals_keep_exact_offsets() -> Result<()> {
    use crate::{
        Binding, Completeness, MemoryStorage, PiCaptureMode, Scope, ScopeKind, begin_observation,
        capture_pi_jsonl,
    };
    let mut store = Archive::create(
        MemoryStorage::new(),
        Binding::writable(
            Scope {
                installation: "test".into(),
                subject: ScopeKind::Session("s".into()),
            },
            "nonce".into(),
        )?,
    )?;
    let header = r#"{"type":"session","version":3,"id":"pi","timestamp":"2026-01-02T03:04:05.123Z","cwd":"/project"}"#;
    let message = r#"{ "type": "message", "id": "a", "parentId": null, "message": {"role":"user","content":"ö"} }"#;
    let raw = format!("{header}\r\n{message}\r\n");
    let pi = capture_pi_jsonl(&mut store, raw.as_bytes(), PiCaptureMode::FullTree)?;
    let mut writer = begin_observation(&mut store)?;
    writer.append(b"first error tail")?;
    let observation = writer.finish(Some(1), Completeness::Complete)?;
    let reference = store.resolve(&observation.manifest)?;
    let mut dag = SummaryDag::default();
    let mut children = Vec::new();
    for span in [
        SourceSpan::messages(&store, &pi.raw, 0..1)?,
        SourceSpan::observation(&store, &reference, 6..11)?,
    ] {
        children.push(dag.insert(SummaryNode::leaf(
            vec![span],
            hash(b"prompt"),
            "test".into(),
            KeepRecord::default(),
            "summary".into(),
        ))?);
    }
    let root = dag.parent(
        SummaryTier::Tier2,
        children,
        hash(b"prompt"),
        "test".into(),
        KeepRecord::default(),
        "combined".into(),
    )?;
    let id = dag.insert(root)?;
    let saved = dag.save(&mut store)?;
    let loaded = SummaryDag::load(&store, &saved)?;
    let spans = verify_and_expand_summary(&store, &loaded, &id)?;
    let [line, diagnostic] = spans.as_slice() else {
        return Err(Error::Integrity);
    };
    assert_eq!(line.bytes, message.as_bytes());
    assert_eq!(diagnostic.bytes, b"error");
    Ok(())
}
