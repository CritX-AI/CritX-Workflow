#![cfg(feature = "render")]

use anyhow::{Context, Result, ensure};
use critx_regen::DocumentationIdentity;
use std::fs;
use std::path::Path;
use std::process::Command;

const PAGE: &str = "content/en/pages/product-case.md";
const PROSE: &str = "+++\ntitle='Product case'\ndescription='Inspect the argument.'\nslug='product-case'\nnav='product-case'\n+++\n\nRead the claim first.";
const BOOK: &[u8] = include_bytes!("../../../examples/projects/corpus/isolette/argument.json");

#[test]
fn publisher_error_is_one_line_without_toml_source_or_backtrace() -> Result<()> {
    let temp = manual()?;
    let root = temp.path();
    fs::write(root.join("docs/regen.toml"), "invalid = 'private token")?;
    let failure = build(root, "out")
        .arg("--suite-shell")
        .env("RUST_BACKTRACE", "1")
        .output()?;
    assert_eq!(failure.status.code(), Some(1));
    let message = String::from_utf8(failure.stderr)?;
    assert_eq!(message.lines().count(), 1);
    ensure!(
        message.contains("regen.toml") && !message.contains("private token"),
        "{message}"
    );
    assert!(failure.stdout.is_empty() && !root.join("out").exists());
    Ok(())
}

fn manual() -> Result<tempfile::TempDir> {
    let root = tempfile::tempdir()?;
    let docs = root.path().join("docs");
    let shared = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs");
    fs::create_dir_all(docs.join("content/en/pages"))?;
    fs::create_dir(docs.join("assets"))?;
    let mut identity = DocumentationIdentity {
        route_prefix: "/cert".into(),
        online_url: "https://critx.ai/cert/".into(),
        ..DocumentationIdentity::default()
    };
    identity.nav.truncate(1);
    for asset in [
        &identity.animated_asset,
        &identity.static_asset,
        &identity.mono_asset,
    ] {
        fs::copy(
            shared.join("assets").join(asset),
            docs.join("assets").join(asset),
        )?;
    }
    fs::write(docs.join("identity.toml"), toml::to_string(&identity)?)?;
    fs::write(
        docs.join("regen.toml"),
        fs::read_to_string(shared.join("regen.toml"))?.replace("/workflow", "/cert"),
    )?;
    fs::copy(
        shared.join("content/en/site.yaml"),
        docs.join("content/en/site.yaml"),
    )?;
    fs::write(
        docs.join("content/en/pages/index.md"),
        "+++\ntitle='Home'\ndescription='Guide'\nslug=''\nnav='overview'\n+++\n\n[Case](/cert/product-case/)\n",
    )?;
    for slug in ["examples", "integrations"] {
        fs::write(
            docs.join(format!("content/en/pages/{slug}.md")),
            format!(
                "+++\ntitle='{slug}'\ndescription='Guide'\nnav='{slug}'\n+++\n\n[Home](/cert/)\n"
            ),
        )?;
    }
    fs::write(docs.join(PAGE), PROSE)?;
    Ok(root)
}

fn publisher(root: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_critx-regen"));
    command.current_dir(root);
    command
}

fn build(root: &Path, output: &str) -> Command {
    let mut command = publisher(root);
    command.args(["--source", "docs", "--offline", "--output", output]);
    command
}

fn success(command: &mut Command) -> Result<()> {
    let output = command.output()?;
    ensure!(
        output.status.success(),
        "{command:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}

#[test]
fn suite_shell_accepts_only_matching_source_assets_and_templates() -> Result<()> {
    let temp = manual()?;
    let root = temp.path();
    let docs = root.join("docs");
    let shared = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs");
    let copies = [
        ("assets/workflow.css", "source asset workflow.css"),
        ("templates/base.html", "source template base.html"),
    ];
    fs::create_dir(docs.join("templates"))?;
    for (name, _) in copies {
        fs::copy(shared.join(name), docs.join(name))?;
    }
    success(build(root, "matching").arg("--suite-shell"))?;

    for (name, diagnostic) in copies {
        let path = docs.join(name);
        let mut bytes = fs::read(&path)?;
        *bytes.first_mut().context("empty shell fixture")? ^= 1;
        fs::write(&path, bytes)?;
        let result = build(root, "out").arg("--suite-shell").output()?;
        let error = String::from_utf8(result.stderr)?;
        assert_eq!(result.status.code(), Some(1), "{name}");
        assert!(
            error.contains(diagnostic) && error.contains("differs"),
            "{error}"
        );
        assert!(!root.join("out").exists());
        fs::copy(shared.join(name), path)?;
    }
    Ok(())
}

#[cfg(unix)]
#[test]
fn suite_shell_refuses_linked_and_dangling_source_templates() -> Result<()> {
    let temp = manual()?;
    let root = temp.path();
    let templates = root.join("docs/templates");
    fs::create_dir(&templates)?;
    let path = templates.join("base.html");
    let original = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/templates/base.html");
    for target in [original, templates.join("missing")] {
        std::os::unix::fs::symlink(target, &path)?;
        let result = build(root, "out").arg("--suite-shell").output()?;
        assert_eq!(result.status.code(), Some(1));
        assert!(String::from_utf8(result.stderr)?.contains("expected a regular file"));
        assert!(!root.join("out").exists());
        fs::remove_file(&path)?;
    }
    Ok(())
}

#[test]
fn embedded_and_editable_shells_publish_the_same_verified_manual() -> Result<()> {
    let temp = manual()?;
    let root = temp.path();
    fs::write(
        root.join("docs").join(PAGE),
        format!("{PROSE}\n\n:::guide-map\n:::\n\nCheck the evidence.\n"),
    )?;
    let checkout = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    success(
        build(root, "shared")
            .arg("--shared-source")
            .arg(checkout.join("docs"))
            .arg("--glossary")
            .arg(checkout.join("glossary.json")),
    )?;
    success(build(root, "embedded").arg("--suite-shell"))?;
    let identity = DocumentationIdentity::default();
    for name in ["shared", "embedded"] {
        for mark in [
            &identity.animated_asset,
            &identity.static_asset,
            &identity.mono_asset,
        ] {
            let output = root.join(name);
            assert!(output.join("identity").join(mark).is_file());
            assert!(!output.join(mark).exists());
        }
        success(publisher(root).args(["verify", "--source", "docs", "--root", name]))?;
    }
    assert_eq!(
        fs::read(root.join("shared/regen-manifest.json"))?,
        fs::read(root.join("embedded/regen-manifest.json"))?
    );
    let html =
        fs::read_to_string(root.join("embedded/product-case/index.html"))?.replace("&#x2F;", "/");
    let source = fs::read(root.join("docs").join(PAGE))?;
    assert!(html.contains("<summary>Page source and route</summary>"));
    assert!(html.contains(&format!(
        r#"href="../sources/{PAGE}">docs/{PAGE}</a> ({} bytes)"#,
        source.len()
    )));
    let digest = regen_core::sha256(&source);
    assert!(html.contains(&digest));
    assert!(html.contains("<code>product-case/index.html</code>"));
    let index = fs::read_to_string(root.join("embedded/assets/regen-search-data.js"))?;
    assert!(index.contains("Read the claim first."));
    for field in [
        "Page source and route",
        "Source SHA-256",
        "Planned route",
        &digest,
    ] {
        assert!(!index.contains(field), "indexed page metadata: {field}");
    }
    assert!(html.contains("<footer class=\"guide-footer\">"));
    assert!(html.contains("© 2027 Jan Toennemann"));
    assert!(html.contains(r#"href="../licenses/LICENSE.txt">License (SUL-1.0)</a>"#));
    assert!(html.contains(r#"href="../licenses/NOTICE.txt">Notices</a>"#));
    assert!(!html.contains("data-rgd-initial"));
    let (before, map) = html
        .split_once("<div class=\"cx-guide-map\">")
        .context("guide map")?;
    assert!(before.contains("Read the claim first."));
    let (map, _) = map
        .split_once("Check the evidence.")
        .context("text after map")?;
    assert!(map.contains("aria-labelledby=\"map-start\""));
    assert!(map.contains("class=\"cx-guide-map__link\" href=\"../index.html\""));
    assert!(map.contains("<p>Guide</p>"));
    Ok(())
}

#[test]
fn localized_pages_show_their_installed_routes() -> Result<()> {
    let temp = manual()?;
    let root = temp.path();
    let docs = root.join("docs");
    let config = docs.join("regen.toml");
    fs::write(
        &config,
        format!(
            "{}\n[[languages]]\ncode='de'\nname='Deutsch'\n",
            fs::read_to_string(&config)?
        ),
    )?;
    let translated = docs.join("content/de");
    fs::create_dir_all(translated.join("pages"))?;
    fs::copy(
        docs.join("content/en/site.yaml"),
        translated.join("site.yaml"),
    )?;
    for entry in fs::read_dir(docs.join("content/en/pages"))? {
        let file = entry?;
        fs::copy(file.path(), translated.join("pages").join(file.file_name()))?;
    }
    success(publisher(root).args(["--source", "docs", "--output", "out", "--suite-shell"]))?;
    for route in ["index.html", "de/index.html", "de/product-case/index.html"] {
        let html = fs::read_to_string(root.join("out/cert").join(route))?.replace("&#x2F;", "/");
        assert!(html.contains(&format!("<code>{route}</code>")), "{route}");
    }
    Ok(())
}

#[test]
fn generated_artifact_discloses_only_its_planned_route() -> Result<()> {
    let temp = manual()?;
    let root = temp.path();
    let docs = root.join("docs");
    fs::write(
        docs.join(PAGE),
        format!("{PROSE}\n\n:::artifacts family=cert\n:::\n"),
    )?;
    fs::write(
        docs.join("artifact-catalog.json"),
        r#"{"format":"critx-doc-artifacts/1","artifacts":[
            {"id":"example","label":"Example","family":"cert","kind":"example",
             "source":"example.json","summary":"Summary","boundary":"Boundary"}
        ],"relations":[]}"#,
    )?;
    fs::create_dir(root.join("records"))?;
    fs::write(root.join("records/example.json"), "{}")?;
    success(build(root, "out").args(["--suite-shell", "--artifact-root", "records"]))?;
    let route = "artifacts/explore/example/index.html";
    let html = fs::read_to_string(root.join("out").join(route))?.replace("&#x2F;", "/");
    let (note, _) = html
        .split_once("<summary>Page source and route</summary>")
        .and_then(|(_, rest)| rest.split_once("</details>"))
        .context("artifact source disclosure")?;
    assert!(note.contains("<dt>Planned route</dt>"));
    assert!(note.contains(&format!("<code>{route}</code>")));
    assert!(!note.contains("Source file"));
    assert!(!note.contains("Source SHA-256"));
    Ok(())
}

const PROJECT_GROUPS: &str =
    "\n:::native-projects engineering=true\n:::\n\n:::native-projects integrations=true\n:::\n";

fn check_entrances(html: &str, cert: bool) -> Result<()> {
    let mut groups = html.split("<ul class=\"doc-projects\"").skip(1);
    for (section, expected) in [
        ("examples", ["satellite", "automotive", "medical", "amr"]),
        (
            "integrations",
            ["isolette", "cfs-monitor", "fprime-health", "score-delivery"],
        ),
    ] {
        let (list, _) = groups
            .next()
            .and_then(|group| group.split_once("</ul>"))
            .context("missing project group")?;
        let mut cards = list.split("<li class=\"doc-project\">").skip(1);
        for id in expected {
            let card = cards.next().context("missing illustrated project")?;
            let anchor = if id == "score-delivery" { "score" } else { id };
            let route = if cert {
                format!("{section}/index.html#{anchor}")
            } else {
                format!("examples/{id}/index.html")
            };
            assert!(card.contains(&format!("href=\"./{route}\"")), "{route}");
            assert!(card.contains(&format!("src=\"showcase/project-{id}.svg\"")));
            let languages: Vec<_> = card
                .split("data-language=\"")
                .skip(1)
                .filter_map(|attr| attr.split_once('"').map(|(value, _)| value))
                .collect();
            let expected: &[&str] = match id {
                "isolette" => &["Rust"],
                "cfs-monitor" => &["C"],
                "fprime-health" => &["C++"],
                "score-delivery" => &["Rust", "C++"],
                _ => &[],
            };
            assert_eq!(languages, expected, "{id}");
        }
        assert!(cards.next().is_none());
    }
    assert!(groups.next().is_none());
    Ok(())
}

fn check_source_trails(root: &Path) -> Result<()> {
    use serde_json::Value;
    use sha2::{Digest, Sha256};

    let examples = root.join("examples");
    let records = examples.join("records");
    let corpus = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/projects/corpus");
    for (project, requirement, anchor, witness) in [
        ("satellite", "SAT-R01", "replay-trace", "good(3U,150U)"),
        (
            "automotive",
            "AUTO-SW-007",
            "survivor-trace",
            "PASS fallback_loss_with_good_primary",
        ),
        ("medical", "MED-SW-002", "epoch-trace", "f.epoch = 8;"),
        ("amr", "AMR-R03", "clearance-trace", "measured_speed=1000"),
        (
            "isolette",
            "REQ_MA_3",
            "alarm-trace",
            "tests::req_ma_3 ... FAILED",
        ),
        (
            "cfs-monitor",
            "REQ-MON-4",
            "wrap-trace",
            "cSB4311\t-\tnone (service behavior)\tnot tested",
        ),
        (
            "fprime-health",
            "HTH-002",
            "warning-trace",
            "name=\"WarningTlm\"",
        ),
        (
            "score-delivery",
            "SUP_DEFAULT",
            "default-trace",
            "kIgnored = 2",
        ),
    ] {
        let dir = examples.join(project);
        let trace: Value = serde_json::from_slice(&fs::read(dir.join("source-trace.json"))?)?;
        let steps = trace["steps"].as_array().context("missing trace steps")?;
        assert_eq!(trace["anchor"], anchor);
        assert_eq!(trace["requirement"], requirement);
        assert!(trace["unobserved"].as_str().is_some_and(|s| !s.is_empty()));
        assert!(
            steps
                .iter()
                .any(|s| s["quote"].as_str().is_some_and(|q| q.contains(witness))),
            "{project}"
        );
        for step in steps {
            let path = step["source"].as_str().context("source")?;
            let first = usize::try_from(step["first_line"].as_u64().context("first line")?)?;
            let last = usize::try_from(step["last_line"].as_u64().context("last line")?)?;
            let bytes = fs::read(corpus.join(path))?;
            assert_eq!(
                fs::read(records.join(format!("{path}.txt")))?,
                bytes,
                "{path}"
            );
            assert_eq!(step["sha256"], format!("{:x}", Sha256::digest(&bytes)));
            let text = std::str::from_utf8(&bytes)?;
            let lines = text.split_terminator('\n').collect::<Vec<_>>();
            let selected = lines
                .get(first - 1..last)
                .context("quoted lines")?
                .join("\n");
            let quote = selected.strip_suffix('\r').unwrap_or(&selected);
            assert_eq!(step["quote"], quote, "{path}");
        }
    }

    // Follow the mapped GoogleTest byte range independently of the quoted
    // line number. An XML result from a different build is not this witness.
    let native = records.join("fprime-health/records");
    let xml = fs::read(native.join("native/health.xml.txt"))?;
    let run: Value = serde_json::from_slice(&fs::read(native.join("native/run.json.txt"))?)?;
    assert_eq!(run["xml_sha256"], format!("{:x}", Sha256::digest(&xml)));
    let report: Value = serde_json::from_slice(&fs::read(native.join("findings.json.txt"))?)?;
    let row = report.pointer("/rows/1").context("mapped warning case")?;
    let offset = |key: &str| -> Result<usize> {
        Ok(usize::try_from(
            row["bytes"][key].as_u64().context("byte offset")?,
        )?)
    };
    let found = xml
        .get(offset("start")?..offset("end")?)
        .context("XML span")?;
    let trace: Value =
        serde_json::from_slice(&fs::read(examples.join("fprime-health/source-trace.json"))?)?;
    assert_eq!(row["case"]["name"], "WarningTlm");
    assert_eq!(
        trace
            .pointer("/steps/5/quote")
            .and_then(Value::as_str)
            .map(str::trim),
        Some(std::str::from_utf8(found)?)
    );
    Ok(())
}

#[test]
fn workflow_projects_link_to_the_local_implementation() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let checkout = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let output = temp.path().join("workflow");
    success(
        publisher(&checkout)
            .args(["--source", "docs", "--offline", "--output"])
            .arg(&output),
    )?;
    check_entrances(&fs::read_to_string(output.join("index.html"))?, false)?;
    check_source_trails(&output)?;
    success(
        publisher(&checkout)
            .args(["verify", "--source", "docs", "--root"])
            .arg(output),
    )
}

#[test]
fn standalone_cert_entrances_resolve_assessment_fragments_without_the_corpus() -> Result<()> {
    let temp = manual()?;
    let root = temp.path();
    let pages = root.join("docs/content/en/pages");
    for (slug, anchors) in [
        ("examples", ["satellite", "automotive", "medical", "amr"]),
        (
            "integrations",
            ["isolette", "cfs-monitor", "fprime-health", "score"],
        ),
    ] {
        let path = pages.join(format!("{slug}.md"));
        let mut page = fs::read_to_string(&path)?;
        for anchor in anchors {
            use std::fmt::Write as _;
            writeln!(page, "\n:::heading level=2 id={anchor}\n{anchor}\n:::")?;
        }
        fs::write(path, page)?;
    }
    let home = pages.join("index.md");
    fs::write(&home, fs::read_to_string(&home)? + PROJECT_GROUPS)?;
    let config = root.join("docs/identity.toml");
    let mut identity = DocumentationIdentity::from_toml_bytes(&fs::read(&config)?)?;
    "Test <scope> & limits".clone_into(&mut identity.slogan);
    fs::write(config, toml::to_string(&identity)?)?;
    success(build(root, "out").arg("--suite-shell"))?;
    let html = fs::read_to_string(root.join("out/index.html"))?;
    check_entrances(&html, true)?;
    assert_eq!(
        fs::read(root.join("out/licenses/project-illustrations.txt"))?,
        include_bytes!("../../../examples/projects/corpus/LICENSE").as_slice()
    );
    let slogan = "Test &lt;scope&gt; &amp; limits";
    assert_eq!(html.matches(slogan).count(), 1);
    assert!(html.contains(&format!("<p class=\"doc-slogan\">{slogan}</p>")));
    assert!(!root.join("out/examples/records").exists());
    success(publisher(root).args(["verify", "--source", "docs", "--root", "out"]))
}

#[test]
fn downstream_projects_replace_builtin_artwork_and_license() -> Result<()> {
    let temp = manual()?;
    let root = temp.path();
    let home = root.join("docs/content/en/pages/index.md");
    let fallback = "\n\n:::native-projects\nSee the supplier catalog.\n:::\n";
    fs::write(&home, fs::read_to_string(&home)? + fallback)?;
    fs::write(
        root.join("examples.json"),
        serde_json::to_vec(&serde_json::json!({
            "format": "critx-documentation-examples/1",
            "projects": [],
            "showcase": {"format": "regen.static-showcase/1", "artifacts": []}
        }))?,
    )?;
    success(build(root, "out").args(["--suite-shell", "--showcase", "examples.json"]))?;
    assert!(fs::read_to_string(root.join("out/index.html"))?.contains("See the supplier catalog."));
    assert!(!root.join("out/showcase/project-satellite.svg").exists());
    assert!(!root.join("out/licenses/project-illustrations.txt").exists());
    Ok(())
}

#[test]
fn native_case_follows_prose_without_changing_the_download() -> Result<()> {
    let temp = manual()?;
    let root = temp.path();
    let mut book: serde_json::Value = serde_json::from_slice(BOOK)?;
    *book.get_mut("description").context("book description")? =
        "Inspect <script>untrusted()</script>".into();
    let mut bytes = serde_json::to_vec(&book)?;
    bytes.resize(1024 * 1024, b' ');
    fs::write(root.join("book.json"), &bytes)?;
    success(build(root, "out").args(["--suite-shell", "--case-book", "book.json"]))?;
    success(publisher(root).args(["verify", "--source", "docs", "--root", "out"]))?;
    assert_eq!(
        fs::read(root.join("out/sources").join(PAGE))?,
        PROSE.as_bytes()
    );
    let html = fs::read_to_string(root.join("out/product-case/index.html"))?;
    let (_, after) = html
        .split_once("Read the claim first.")
        .context("missing prose")?;
    assert_eq!(after.matches("data-rgd-initial=").count(), 1);
    assert!(after.contains("Sustain the warning") && after.contains("untrusted()"));
    assert!(!html.contains("<script>untrusted()"));
    let installed = root.join("out/inputs/case-book.json");
    assert_eq!(fs::read(&installed)?, bytes);
    assert!(!root.join("out/regen-site.json").exists());
    fs::write(installed, BOOK)?;
    let result = publisher(root)
        .args(["verify", "--source", "docs", "--root", "out"])
        .output()?;
    assert!(!result.status.success());
    assert!(
        String::from_utf8(result.stderr)?.contains("installed bytes differ: inputs/case-book.json")
    );
    Ok(())
}

#[test]
fn ambiguous_shells_and_unbound_cases_never_install() -> Result<()> {
    let temp = manual()?;
    let root = temp.path();
    let refuse = |args: &[&str], reason: &str| -> Result<()> {
        let result = build(root, "out").args(args).output()?;
        let error = String::from_utf8(result.stderr)?;
        ensure!(
            !result.status.success() && error.contains(reason),
            "{args:?}: {error}"
        );
        assert!(!root.join("out").exists());
        Ok(())
    };
    refuse(&[], "templates")?;
    for flag in ["--shared-source", "--glossary", "--suite-shell"] {
        let mut args = vec!["--suite-shell", flag];
        if flag != "--suite-shell" {
            args.push("other");
        }
        refuse(&args, flag)?;
    }
    let args = ["--suite-shell", "--case-book", "book.json"];
    refuse(
        &["--case-book", "first", "--case-book", "second"],
        "--case-book",
    )?;
    refuse(&args, "--case-book")?;
    let book = root.join("book.json");
    fs::write(&book, vec![b' '; 1024 * 1024 + 1])?;
    refuse(&args, "1 MiB")?;
    fs::write(&book, b"{\"format\":")?;
    refuse(&args, "regen.diagram/1")?;
    fs::write(
        &book,
        include_bytes!("../../../examples/projects/corpus/fprime-health/ports.json"),
    )?;
    refuse(&args, "assurance_case")?;
    fs::write(&book, BOOK)?;
    let target = root.join("docs").join(PAGE);
    fs::remove_file(&target)?;
    refuse(&args, "product-case.md")?;
    fs::write(
        &target,
        PROSE.replace("slug='product-case'", "slug='elsewhere'"),
    )?;
    refuse(&args, "product-case.md")?;
    fs::write(&target, PROSE)?;
    fs::write(target.with_file_name("another.md"), PROSE)?;
    refuse(&args, "product-case slug")?;
    Ok(())
}

fn populate_cert_example_pages(root: &Path, include_record_links: bool) -> Result<()> {
    let pages = root.join("docs/content/en/pages");
    fs::create_dir_all(pages.join("examples"))?;
    let home = pages.join("index.md");
    fs::write(&home, fs::read_to_string(&home)? + PROJECT_GROUPS)?;
    for id in ["satellite", "automotive", "medical", "amr"] {
        let record_link = if include_record_links {
            format!(
                "\n[Original requirements](../records/safety-workflows/{id}/requirements.json.txt)\n"
            )
        } else {
            String::new()
        };
        fs::write(
            pages.join(format!("examples/{id}.md")),
            format!(
                "+++\ntitle = '{id}'\ndescription = 'Examine {id}.'\nslug = 'examples/{id}'\nnav = 'examples'\nparent_title = 'examples'\nparent_url = '/cert/examples/'\nflagship = '{id}'\nfigure = 'Scene for {id}.'\n+++\n\n{record_link}:::project-note kind=judgment\nHold activation.\n:::\n\n:::project-chain id={id}\n:::\n"
            ),
        )?;
    }
    for id in ["isolette", "cfs-monitor", "fprime-health", "score-delivery"] {
        let trace_heading = if matches!(id, "cfs-monitor" | "fprime-health") {
            "\n:::heading level=2 id=trace\nTrace\n:::\n"
        } else {
            ""
        };
        fs::write(
            pages.join(format!("examples/{id}.md")),
            format!(
                "+++\ntitle = '{id}'\ndescription = 'Examine {id}.'\nslug = 'examples/{id}'\nnav = 'integrations'\nparent_title = 'integrations'\nparent_url = '/cert/integrations/'\nflagship = '{id}'\ndomain = 'Integration'\nfigure = 'Diagram for {id}.'\n+++\n{trace_heading}\n:::project-note kind=measurement\nRecorded obligations.\n:::\n\n:::project-chain id={id}\n:::\n"
            ),
        )?;
    }
    Ok(())
}

#[test]
fn cert_with_atlas_root_renders_interactive_project_workbenches_and_verifies() -> Result<()> {
    let temp = manual()?;
    let root = temp.path();
    populate_cert_example_pages(root, true)?;
    let checkout = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let corpus = checkout.join("examples/projects/corpus");
    let formats = checkout.join("examples/projects/requirements");

    // Offline CERT manual with full interactive project workbenches.
    success(
        build(root, "cert-offline")
            .arg("--suite-shell")
            .arg("--atlas-root")
            .arg(&corpus)
            .arg("--example-formats")
            .arg(&formats),
    )?;
    let home = fs::read_to_string(root.join("cert-offline/index.html"))?;
    check_entrances(&home, false)?;
    // CERT cards use the assessment prompt, not Workflow's engineering situation.
    assert!(home.contains("The monitor rejected a replay."));
    assert!(!home.contains("Packets arrive on time."));
    for asset in [
        "projects.css",
        "projects.js",
        "stories.css",
        "stories.js",
        "regen-search.js",
        "assets/regen-search-data.js",
    ] {
        assert!(root.join("cert-offline").join(asset).is_file(), "{asset}");
    }
    assert!(
        root.join("cert-offline/examples/satellite/plates.svg")
            .is_file()
    );
    let sat = fs::read_to_string(root.join("cert-offline/examples/satellite/index.html"))?;
    assert!(sat.contains("data-story=\"satellite\"") && sat.contains("data-atlas-chain"));
    let iso = fs::read_to_string(root.join("cert-offline/examples/isolette/index.html"))?;
    assert!(iso.contains("data-atlas-chain") && iso.contains("project-measurement"));
    success(publisher(root).args(["verify", "--source", "docs", "--root", "cert-offline"]))?;

    // Hosted CERT manual under /cert/ prefix.
    success(
        publisher(root)
            .args([
                "--source",
                "docs",
                "--suite-shell",
                "--output",
                "cert-hosted",
            ])
            .arg("--atlas-root")
            .arg(&corpus)
            .arg("--example-formats")
            .arg(&formats),
    )?;
    assert!(
        root.join("cert-hosted/cert/examples/satellite/plates.svg")
            .is_file()
    );
    assert!(root.join("cert-hosted/cert/assets/projects.js").is_file());
    assert!(
        root.join("cert-hosted/cert/assets/regen-search-data.js")
            .is_file()
    );
    let hosted_home = fs::read_to_string(root.join("cert-hosted/cert/index.html"))?;
    assert!(hosted_home.contains("href=\"/cert/examples/satellite/\""));
    success(publisher(root).args(["verify", "--source", "docs", "--root", "cert-hosted"]))
}

#[test]
fn standalone_cert_with_dedicated_example_pages_links_and_verifies_without_atlas_root() -> Result<()>
{
    let temp = manual()?;
    let root = temp.path();
    populate_cert_example_pages(root, false)?;
    success(build(root, "cert-standalone").arg("--suite-shell"))?;
    let home = fs::read_to_string(root.join("cert-standalone/index.html"))?;
    check_entrances(&home, false)?;
    assert!(home.contains("The monitor rejected a replay."));
    let sat = fs::read_to_string(root.join("cert-standalone/examples/satellite/index.html"))?;
    assert!(sat.contains("id=\"chain\"") && sat.contains("project-judgment"));
    success(publisher(root).args(["verify", "--source", "docs", "--root", "cert-standalone"]))
}
