//! Build-time examples computed by the pure protocol owners. No commands or human actions run.
use anyhow::Result;
use critx_wire::{ArtifactSet, Bytes, Key, SealedArtifact};
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// Exact originals and computed products, also usable by downstream CERT.
pub struct WorkflowCase {
    pub files: BTreeMap<String, Vec<u8>>,
    pub showcase: Value,
}

/// A native digest is a byte identity, not source truth or reviewer authentication.
pub fn artifact(id: &str, label: &str, role: &str, content: &[u8], media: &str) -> Result<Value> {
    Ok(json!({"id":id,"label":label,"role":role,"media_type":media,
        "content":std::str::from_utf8(content)?,"sha256":regen_core::sha256(content)}))
}

/// Derive the review population from the supplied originals, with no simulated judgements.
///
/// # Errors
/// Returns an error for invalid subject keys or originals outside the review limits.
pub fn requirements(
    files: &BTreeMap<String, Vec<u8>>,
) -> Result<critx_protocol::review::Requirements> {
    let held: Vec<_> = files
        .iter()
        .map(|(key, bytes)| SealedArtifact { key, bytes })
        .collect();
    let set = ArtifactSet::new(&held, Default::default())?;
    let subjects = files
        .iter()
        .map(|(k, b)| {
            let path = Key::parse(k)?;
            Ok(critx_protocol::review::Subject {
                original: Bytes::of(path.clone(), b),
                path,
            })
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(critx_protocol::review::derive_requirements(
        (&subjects, &set),
        None,
        &[],
    )?)
}
pub fn workflow() -> Result<WorkflowCase> {
    let mut files=BTreeMap::from([("chapter.md".to_string(),b"# Reviewing original bytes\n\n## Evidence\nFollow [the notes](notes.md), inspect <em>this text</em>, and compare ![chart](chart.png).\n".to_vec())]);
    let units = requirements(&files)?;
    let data = units.canonical_bytes()?;
    let showcase = json!({"format":"regen.static-showcase/1","title":"Prepare a chapter review","summary":"Review units bind the original chapter. No person has judged them.","artifacts":[artifact("chapter","Original chapter","input",&files["chapter.md"],"text/markdown")?,artifact("units","Required review units","output",&data,"application/json")?],"relations":[{"from":"chapter","to":"units","label":"Derive","check":{"title":"Chapter spans","outcome":"held","summary":"Each unit binds a span of the original chapter.","evidence":"units","measure":{"covered":units.units.len(),"total":units.units.len(),"unit":"units"}}}],"notes":["Preparing a unit is not a judgement."]});
    files.insert("requirements.json".into(), data);
    Ok(WorkflowCase { files, showcase })
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::Context;
    #[test]
    fn shown_chapter_spans_reproduce_every_unit() -> Result<()> {
        let case = workflow()?;
        let chapter = case.showcase["artifacts"][0]["content"]
            .as_str()
            .context("shown chapter")?
            .as_bytes();
        let units = critx_protocol::review::Requirements::decode(
            &case.files["requirements.json"],
            &Default::default(),
        )?;
        assert!(!units.units.is_empty());
        for row in units.units {
            let critx_protocol::review::Target::Span { span } = row.unit.anchor.target else {
                anyhow::bail!("expected chapter span")
            };
            assert_eq!(
                row.unit.item_sha256,
                critx_wire::sha256_hex(&chapter[span.start as usize..span.end as usize])
            );
        }
        Ok(())
    }
}
