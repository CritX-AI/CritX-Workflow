use super::{
    GraphError, GraphView, MAX_BUNDLE_FILE_BYTES, build_regen_bubble_book, read_bounded_regular,
    run_regen, write_stage_json,
};
use crate::repo_graph::sbom::Bom;
use serde_json::Value;
use std::{fmt::Write as _, fs, io, path::Path};

fn stage_error(err: &io::Error) -> GraphError {
    GraphError::refuse(
        "render_stage_failed",
        "ledger",
        err.to_string(),
        "check render directory permissions and available space",
    )
}

pub(super) fn bubbles(
    bin: &Path,
    stage: &Path,
    root: &str,
    graph: &GraphView,
    semantic: bool,
) -> Result<bool, GraphError> {
    // ReGen installs into a fresh output directory. Move the model there only
    // after rendering, before sealing the combined bundle.
    let output = if semantic { "semantic" } else { "bubbles" };
    let input = stage.join("bubble-book.json");
    let book = if semantic {
        super::bubbles::semantic(graph)
    } else {
        build_regen_bubble_book(graph)
    };
    write_stage_json(&input, &book)?;
    let target = stage.join(output);
    let args = [
        "diagram",
        "--root",
        root,
        "--input",
        "bubble-book.json",
        "--output",
        output,
        "--to",
        "html",
        "--capacity",
        "large",
        "--json",
    ];
    let rendered = match run_regen(bin, &args, stage, "regen bubble graph") {
        Ok(()) => true,
        Err(err)
            if err.code == "regen_render_failed"
                && err.message.contains("unknown variant")
                && err.message.contains("bubble_graph") =>
        {
            fs::create_dir_all(&target).map_err(|error| stage_error(&error))?;
            fs::write(target.join("index.html"),format!(r#"{HEAD}<title>Repository sizes</title><main>
                <a href="../ledger/index.html">Graph ledger</a><h1>Repository sizes</h1>
                <p>This renderer cannot draw bubble graphs. Open the <a href="bubble-book.json">diagram book</a>
                with a ReGen version that supports bubble_graph.</p></main>"#)).map_err(|error|stage_error(&error))?;
            false
        }
        Err(err) => return Err(err),
    };
    fs::rename(&input, target.join("bubble-book.json")).map_err(|error| stage_error(&error))?;
    Ok(rendered)
}

const HEAD: &str = r#"<!doctype html><html lang="en"><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<style>
:root{color-scheme:dark;background:#101318;color:#f5f7fa;font:1rem/1.5 "Exo 2",system-ui,sans-serif}
body{margin:0;border-top:3px solid #ffb364}main{max-width:76rem;margin:auto;padding:2rem 4vw}
a{color:#76ddff;text-underline-offset:.2em}a:focus-visible{outline:2px solid #ffb364;outline-offset:3px}
nav,ul{display:flex;flex-wrap:wrap;gap:.65rem 1.5rem;padding:0;list-style:none}p,li{color:#ccdbe7}
h1,h2{font-family:"Space Grotesk",system-ui,sans-serif;line-height:1.2;margin:1.5em 0 .45em}
strong{color:#ffb364}div{overflow:auto}table{width:100%;border-collapse:collapse;font-variant-numeric:tabular-nums}
th,td{text-align:left;padding:.6rem .8rem;border-bottom:1px solid #49515c;vertical-align:top}
thead{background:#212a36;color:#ccdbe7}tbody tr:nth-child(even){background:#171d24}tbody tr:hover{background:#212a36}
code{font:1rem "Terminess Nerd Font Mono",monospace;overflow-wrap:normal;word-break:normal}
th:is(:nth-child(2),:nth-child(4),:nth-child(5)),td:is(:nth-child(2),:nth-child(4),:nth-child(5)){white-space:nowrap}
td:is(:nth-child(2),:nth-child(4),:nth-child(5)) code{overflow-wrap:normal}
td:is(:nth-child(1),:nth-child(3)),td:is(:nth-child(1),:nth-child(3)) code{overflow-wrap:normal;word-break:normal}
td:nth-child(6){min-width:12rem}td:nth-child(6) code{overflow-wrap:anywhere}
</style>"#;

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn ledger(bom: &Bom) -> String {
    let summary = &bom.summary;
    let aggregate = bom
        .document
        .pointer("/compositions/0/aggregate")
        .and_then(Value::as_str)
        .unwrap_or("incomplete");
    let mut html = format!(
        r#"{HEAD}<title>Licenses and dependencies</title><main>
<nav><a href="../ledger/index.html">Graph ledger</a><a href="../bubbles/index.html">Repository sizes</a>
<a href="sbom.cdx.json" download>Download CycloneDX 1.6 JSON</a></nav>
<h1>Licenses and dependencies</h1>
<p>{} workspace packages use {} dependencies ({} direct and {} transitive). Development dependencies are excluded.</p>
<p>The inventory is <strong>{aggregate}</strong>. Local evidence leaves {} licenses unknown.</p>
<h2>License counts</h2><ul>"#,
        summary.workspace_packages,
        summary.used_dependencies,
        summary.direct_dependencies,
        summary.transitive_dependencies,
        summary.unknown_license_components.len()
    );
    for (license, count) in &summary.by_license {
        let _ = write!(
            html,
            "<li>{} <strong>{count}</strong></li>",
            escape(license)
        );
    }
    html.push_str(r#"</ul><h2>Components</h2><div tabindex="0" role="region" aria-label="Component details"><table>
        <thead><tr><th>Package</th><th>Version</th><th>License</th><th>Scope</th><th>Origin</th><th>Source</th></tr></thead><tbody>"#);
    for row in bom
        .document
        .get("components")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let property = |name| {
            row.get("properties")
                .and_then(Value::as_array)?
                .iter()
                .find(|prop| prop.get("name").and_then(Value::as_str) == Some(name))?
                .get("value")?
                .as_str()
        };
        html.push_str("<tr>");
        for cell in [
            row.get("name").and_then(Value::as_str),
            row.get("version").and_then(Value::as_str),
            property("critx:license"),
            property("critx:scope"),
            property("critx:origin"),
            property("critx:manifest"),
        ] {
            let _ = write!(
                html,
                "<td><code>{}</code></td>",
                escape(cell.unwrap_or("unknown"))
            );
        }
        html.push_str("</tr>");
    }
    html.push_str("</tbody></table></div></main></html>");
    html
}

pub(super) fn publish(stage: &Path, bom: &Bom) -> Result<(), GraphError> {
    let sbom = stage.join("sbom");
    fs::create_dir(&sbom).map_err(|error| stage_error(&error))?;
    fs::write(sbom.join("sbom.cdx.json"), &bom.bytes).map_err(|error| stage_error(&error))?;
    fs::write(sbom.join("index.html"), ledger(bom)).map_err(|error| stage_error(&error))?;
    let index = stage.join("ledger/index.html");
    let bytes = read_bounded_regular(&index, MAX_BUNDLE_FILE_BYTES, "ledger/index.html")?;
    let mut html = String::from_utf8(bytes)
        .map_err(|_utf8| stage_error(&io::ErrorKind::InvalidData.into()))?;
    let start = html.find("</header>").unwrap_or(html.len());
    html.insert_str(
        start,
        r#"<nav aria-label="Repository views"><a href="../architecture/index.html">Architecture</a>
        <a href="../bubbles/index.html">Repository sizes</a>
        <a href="../semantic/index.html">Subsystems and assurance</a>
        <a href="../sbom/index.html">Licenses and dependencies</a></nav>"#,
    );
    fs::write(index, html).map_err(|error| stage_error(&error))
}

#[cfg(test)]
mod tests {
    use super::HEAD;

    #[test]
    fn sbom_table_css_protects_compact_columns_and_wraps_sources() {
        assert!(HEAD.contains(
            "th:is(:nth-child(2),:nth-child(4),:nth-child(5)),td:is(:nth-child(2),:nth-child(4),:nth-child(5)){white-space:nowrap}"
        ));
        assert!(HEAD.contains(
            "td:is(:nth-child(2),:nth-child(4),:nth-child(5)) code{overflow-wrap:normal}"
        ));
        assert!(HEAD.contains(
            "td:is(:nth-child(1),:nth-child(3)),td:is(:nth-child(1),:nth-child(3)) code{overflow-wrap:normal;word-break:normal}"
        ));
        assert!(HEAD.contains(
            "td:nth-child(6){min-width:12rem}td:nth-child(6) code{overflow-wrap:anywhere}"
        ));
    }
}
