//! Source-owned artifact pagination. No fields are dropped and no parser limit
//! is raised: complete subtrees live on linked pages; oversized containers get
//! an index whose links retain their original JSON pointers.
use super::*;

pub(super) const MAX_BODY: usize = 393_216;
#[derive(Clone, Debug)]
pub(super) enum Part {
    Values(Vec<String>),
    Index {
        pointer: String,
        children: Vec<String>,
    },
}
#[derive(Clone, Debug)]
pub(super) struct Layout {
    pub(super) parts: Vec<Part>,
    locations: BTreeMap<String, usize>,
}
struct Measured {
    pointer: String,
    weight: usize,
    children: Vec<Measured>,
}
fn measure(value: &Value, pointer: String, label_bytes: usize, depth: usize) -> Result<Measured> {
    ensure!(
        depth <= MAX_TREE_DEPTH,
        "artifact value exceeds 64 nesting levels"
    );
    let mut weight = 1024usize
        .checked_add(pointer.len().saturating_add(label_bytes).saturating_mul(16))
        .context("artifact pagination size overflow")?;
    let mut children = Vec::new();
    match value {
        Value::Object(values) => {
            for (key, child) in values {
                children.push(measure(
                    child,
                    pointer_join(&pointer, key),
                    key.len(),
                    depth + 1,
                )?);
            }
        }
        Value::Array(values) => {
            for (index, child) in values.iter().enumerate() {
                let key = index.to_string();
                children.push(measure(
                    child,
                    pointer_join(&pointer, &key),
                    key.len() + 2,
                    depth + 1,
                )?);
            }
        }
        Value::String(value) => {
            weight = weight
                .checked_add(value.len().saturating_mul(16))
                .context("artifact pagination size overflow")?
        }
        Value::Number(_) => weight += 128,
        _ => (),
    }
    for child in &children {
        weight = weight
            .checked_add(child.weight)
            .context("artifact pagination size overflow")?;
    }
    Ok(Measured {
        pointer,
        weight,
        children,
    })
}
impl Layout {
    pub(super) fn new(value: Option<&Value>) -> Result<Self> {
        let mut layout = Self {
            parts: Vec::new(),
            locations: BTreeMap::new(),
        };
        if let Some(value) = value {
            layout.branch(measure(value, String::new(), 4, 0)?)?;
        } else {
            layout.parts.push(Part::Values(Vec::new()));
            layout.locations.insert(String::new(), 0);
        }
        Ok(layout)
    }
    fn group(&mut self, roots: &mut Vec<String>) {
        if roots.is_empty() {
            return;
        }
        let index = self.parts.len();
        for pointer in roots.iter() {
            self.locations.insert(pointer.clone(), index);
        }
        self.parts.push(Part::Values(std::mem::take(roots)));
    }
    fn branch(&mut self, node: Measured) -> Result<()> {
        if node.weight <= MAX_BODY || node.children.is_empty() {
            self.group(&mut vec![node.pointer]);
            return Ok(());
        }
        let index = self.parts.len();
        self.locations.insert(node.pointer.clone(), index);
        self.parts.push(Part::Index {
            pointer: node.pointer,
            children: node
                .children
                .iter()
                .map(|child| child.pointer.clone())
                .collect(),
        });
        let mut group = Vec::new();
        let mut weight = 0usize;
        for child in node.children {
            if child.weight > MAX_BODY {
                self.group(&mut group);
                weight = 0;
                self.branch(child)?;
            } else {
                if weight + child.weight > MAX_BODY {
                    self.group(&mut group);
                    weight = 0;
                }
                weight += child.weight;
                group.push(child.pointer);
            }
        }
        self.group(&mut group);
        Ok(())
    }
    pub(super) fn page_for(&self, pointer: &str) -> usize {
        let mut parent = pointer;
        loop {
            if let Some(page) = self.locations.get(parent) {
                return *page;
            }
            parent = parent.rsplit_once('/').map_or("", |(parent, _)| parent);
        }
    }
}
pub(super) fn slug(id: &str, part: usize) -> String {
    let base = format!("artifacts/explore/{id}");
    if part == 0 {
        base
    } else {
        format!("{base}/part-{part}")
    }
}
pub(super) fn href(catalog: &ArtifactCatalog, id: &str, pointer: &str, prefix: &str) -> String {
    let part = catalog.layouts[id].page_for(pointer);
    format!(
        "{}{}/index.html#{}",
        prefix,
        slug(id, part),
        pointer_id(id, pointer)
    )
}
fn label(root: &Value, pointer: &str) -> String {
    let Some((parent, token)) = pointer.rsplit_once('/') else {
        return "root".into();
    };
    let token = token.replace("~1", "/").replace("~0", "~");
    if root.pointer(parent).is_some_and(Value::is_array) {
        format!("[{token}]")
    } else {
        token
    }
}
pub(super) fn tree(
    record: &ArtifactRecord,
    catalog: &ArtifactCatalog,
    part: usize,
    prefix: &str,
) -> Result<String> {
    let resource = &catalog.resources[&record.id];
    let Some(root) = resource.value.as_ref() else {
        return Ok(format!(
            "<p class=\"structured-source-only\" id=\"{}\">This source is text. Open the exact source below; no structured field projection is inferred.</p>",
            html_escape(&pointer_id(&record.id, ""))
        ));
    };
    let schema_id = if record.kind == "schema" {
        Some(record.id.as_str())
    } else {
        record.schema.as_deref()
    };
    let schema = schema_id.map(|id| {
        (
            id,
            catalog.resources[id]
                .value
                .as_ref()
                .expect("validated schema"),
        )
    });
    let mut output = String::new();
    match &catalog.layouts[&record.id].parts[part] {
        Part::Values(roots) => {
            for pointer in roots {
                let value = root
                    .pointer(pointer)
                    .context("artifact partition no longer selects its original source")?;
                output.push_str(&render_value(
                    value,
                    pointer,
                    &label(root, pointer),
                    record,
                    schema,
                    0,
                    (catalog, prefix),
                )?);
            }
        }
        Part::Index { pointer, children } => {
            let selected = root
                .pointer(pointer)
                .context("artifact index no longer selects its original source")?;
            let kind = if selected.is_array() {
                "array"
            } else {
                "object"
            };
            output.push_str(&format!("<section class=\"structured-node structured-{kind}\" data-structured-pointer=\"{}\" id=\"{}\"><h2><code>{}</code> <span class=\"structured-type\">{kind}</span></h2><p>All {} direct fields are linked below. Each link retains the field’s original JSON pointer.</p><ul>",html_escape(pointer),html_escape(&pointer_id(&record.id,pointer)),html_escape_literal(&label(root,pointer)),children.len()));
            for child in children {
                output.push_str(&format!(
                    "<li data-structured-entry=\"{}\"><a href=\"{}\"><code>{}</code></a></li>",
                    html_escape(child),
                    html_escape(&href(catalog, &record.id, child, prefix)),
                    html_escape_literal(&label(root, child))
                ));
            }
            output.push_str("</ul></section>");
        }
    }
    ensure!(
        output.len() <= MAX_BODY,
        "artifact detail exceeds the bounded page body profile"
    );
    Ok(output)
}
