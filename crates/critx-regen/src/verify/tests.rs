use super::*;

fn fixture(base: &Path, mount: &str, html: &str) -> Result<(PathBuf, PathBuf)> {
    make_manual(base, mount, html, false)
}

fn make_manual(base: &Path, mount: &str, html: &str, hosted: bool) -> Result<(PathBuf, PathBuf)> {
    let source = base.join("docs");
    let root = base.join("manual");
    fs::create_dir_all(source.join("content/en/pages"))?;
    fs::write(source.join("content/en/pages/index.md"), "# Home\n")?;
    let identity = DocumentationIdentity {
        route_prefix: mount.to_owned(),
        ..DocumentationIdentity::default()
    };
    fs::write(source.join("identity.toml"), toml::to_string(&identity)?)?;
    let mut files = vec![
        ("index.html".to_owned(), "<p id='home'>Home</p>"),
        ("topic/nested/index.html".to_owned(), html),
        ("sources/content/en/pages/index.md".to_owned(), "# Home\n"),
    ];
    if mount == "/workflow" {
        for dir in [
            source.join("public/guides"),
            base.join("crates/critx-workflow"),
        ] {
            fs::create_dir_all(&dir)?;
            for guide in GUIDES {
                fs::write(dir.join(guide), "Guide")?;
            }
        }
        files.extend(GUIDES.map(|name| (format!("guides/{name}"), "Guide")));
    }
    if hosted {
        files.push((
            "logo.svg".into(),
            "<svg xmlns='http://www.w3.org/2000/svg'/>",
        ));
    }
    let mut rows = Vec::new();
    let mut bindings = BTreeMap::new();
    for (name, text) in files {
        let name = if hosted {
            format!("{}/{name}", mount.trim_start_matches('/'))
        } else {
            name
        };
        let destination = root.join(&name);
        fs::create_dir_all(destination.parent().context("missing parent")?)?;
        fs::write(destination, text)?;
        let profile = regen_core::BindingStorage::new(
            "asset-inventory-and-opaque-copy",
            "1.0.0",
            regen_core::sha256(regen_core::PROFILES_BYTES),
        )?;
        let artifact = ArtifactStorage::capture(
            "page",
            "document",
            site::media_type(&name),
            profile,
            text.as_bytes(),
        )?;
        rows.push(json!({"destination":name,"artifact":artifact}));
        bindings.insert(name, binding(text.as_bytes()));
    }
    let bytes = serde_json::to_vec(
        &json!({"format":"critx-documentation-inventory/2", "files":rows,
        "inventory_self":"excluded_to_avoid_recursive_digest", "domain_acceptance":false,"external_authority":false}),
    )?;
    fs::write(root.join(MANIFEST), &bytes)?;
    if hosted {
        return Ok((root, source));
    }
    bindings.insert(MANIFEST.into(), binding(&bytes));
    fs::write(
        root.join(EDITION),
        serde_json::to_vec(&json!({"format":"critx-atlas-edition-inventory/1",
        "files":bindings, "entrypoints":{"home":"index.html"}}))?,
    )?;
    Ok((root, source))
}

#[test]
fn nested_file_links_and_both_suite_directions_have_distinct_scopes() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let (root, source) = fixture(
        &temp.path().join("w"),
        "/workflow",
        "<a href='../../index.html?x=1#%68ome'>Home</a><a href='https://critx.ai/cert/topic/nested/#here'>Peer</a><a href='https://example.org/'>Outside</a>",
    )?;
    let workflow = inspect(&root, &source)?;
    let single = serde_json::to_value(links::check(&workflow, std::slice::from_ref(&workflow))?)?;
    assert_eq!(single.get("verified_local"), Some(&json!(1)));
    assert_eq!(single.get("external_not_fetched"), Some(&json!(2)));
    let (root, source) = fixture(
        &temp.path().join("c"),
        "/cert",
        "<a name='here' href='https://critx.ai/workflow/#home'>Peer</a>",
    )?;
    let pair = [workflow, inspect(&root, &source)?];
    for manual in &pair {
        assert_eq!(manual.originals, 1);
        assert_eq!(
            serde_json::to_value(links::check(manual, &pair)?)?.get("cross_manual"),
            Some(&json!(1))
        );
    }
    let (root, source) = fixture(
        &temp.path().join("missing"),
        "/cert",
        "<template><p id='here'>Detached</p></template>",
    )?;
    let [workflow, _] = pair;
    let broken = [workflow, inspect(&root, &source)?];
    assert!(links::check(broken.first().context("missing manual")?, &broken).is_err());
    Ok(())
}

#[test]
fn only_hosted_roots_resolve_absolute_paths_and_only_https_has_suite_credit() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let (root, source) = make_manual(
        temp.path(),
        "/cert",
        "<a href='/cert/#home'>Home</a><img src='/cert/logo.svg'><a href='http://critx.ai/cert/missing'>Unverified</a><a href='https://example.org/a%2Fb%ff'>External</a>",
        true,
    )?;
    let manual = inspect(&root, &source)?;
    let counts = serde_json::to_value(links::check(&manual, std::slice::from_ref(&manual))?)?;
    assert_eq!(counts.get("verified_suite"), Some(&json!(2)));
    assert_eq!(counts.get("external_not_fetched"), Some(&json!(2)));
    Ok(())
}

#[test]
fn srcset_url_tokens_and_image_set_strings_resolve_exact_inventory_keys() -> Result<()> {
    for (html, target) in [
        ("<img srcset='a.png,b.png 1x'>", "a.png,b.png"),
        (
            r#"<style>p {background: image-set(url("../../index.html") 1x, "missing.png" type("image/png") 2x)}</style>"#,
            "missing.png",
        ),
    ] {
        let temp = tempfile::tempdir()?;
        let (root, source) = fixture(temp.path(), "/cert", html)?;
        let mut manual = inspect(&root, &source)?;
        let key = |name| format!("topic/nested/{name}");
        manual.files.extend([key("a.png"), key("b.png")]);
        assert!(links::check(&manual, std::slice::from_ref(&manual)).is_err());
        manual.files.remove(&key("a.png"));
        manual.files.remove(&key("b.png"));
        manual.files.insert(key(target));
        links::check(&manual, std::slice::from_ref(&manual))?;
    }
    Ok(())
}

#[test]
fn srcset_keeps_embedded_commas_and_checks_following_files() -> Result<()> {
    for descriptor in ["", " 2x"] {
        let temp = tempfile::tempdir()?;
        let file =
            |target| format!("<img srcset='data:image/svg+xml,a,b{descriptor}, {target} 3x'>");
        let (root, source) = fixture(
            &temp.path().join("good"),
            "/cert",
            &file("../../index.html"),
        )?;
        let manual = inspect(&root, &source)?;
        let counts = serde_json::to_value(links::check(&manual, std::slice::from_ref(&manual))?)?;
        assert_eq!(counts.get("embedded"), Some(&json!(1)));
        assert_eq!(counts.get("verified_local"), Some(&json!(1)));
        let (root, source) = fixture(
            &temp.path().join("bad"),
            "/cert",
            &file("private-path?private-token"),
        )?;
        let manual = inspect(&root, &source)?;
        let error = links::check(&manual, std::slice::from_ref(&manual))
            .err()
            .context("missing target passed")?;
        assert!(!format!("{error:#}").contains("private"));
    }
    Ok(())
}

#[test]
fn exact_inventories_do_not_excuse_broken_references() -> Result<()> {
    for markup in [
        "<a href='/cert/#home'>Root-relative</a>",
        "<a href='../../../index.html'>Escape</a>",
        "<a href='../../%2e%2e/index.html'>Encoded escape</a>",
        "<a href='../../index.html#absent'>Fragment</a>",
        "<img src='missing.png'>",
        "<svg><use href='#absent'/></svg>",
        "<style>/* url(fake) */ body { background: url(../missing.png) }</style>",
        "<link rel='stylesheet' href='https://example.org/style.css'>",
    ] {
        let temp = tempfile::tempdir()?;
        let (root, source) = fixture(temp.path(), "/cert", markup)?;
        let manual = inspect(&root, &source)?;
        assert!(
            links::check(&manual, std::slice::from_ref(&manual)).is_err(),
            "{markup}"
        );
    }
    Ok(())
}

#[test]
fn changes_to_either_population_or_any_original_are_refused() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let (root, source) = fixture(temp.path(), "/workflow", "<p>Topic</p>")?;
    let manual = inspect(&root, &source)?;
    assert!(manual.edition.is_some());
    for path in [
        root.join("index.html"),
        root.join(MANIFEST),
        root.join(EDITION),
        source.join("content/en/pages/index.md"),
        source.join("public/guides/NATIVE.md"),
        source.join("public/guides/DURABLE-HANDOFF.md"),
        temp.path().join("crates/critx-workflow/DURABLE-HANDOFF.md"),
        temp.path().join("crates/critx-workflow/HOSTS.md"),
    ] {
        let bytes = fs::read(&path)?;
        let mut changed = bytes.clone();
        changed.push(b' ');
        if path.ends_with(EDITION) {
            changed = String::from_utf8(changed)?
                .replace("index.html", "other.html")
                .into_bytes();
        }
        fs::write(&path, changed)?;
        assert!(inspect(&root, &source).is_err(), "{}", path.display());
        fs::write(path, bytes)?;
    }
    for path in [
        root.join("unlisted"),
        source.join("content/en/pages/omitted.md"),
    ] {
        fs::write(&path, "extra")?;
        assert!(inspect(&root, &source).is_err());
        fs::remove_file(path)?;
    }
    fs::remove_file(root.join(EDITION))?;
    assert!(inspect(&root, &source)?.edition.is_none());
    let path = root.join(MANIFEST);
    let bytes = fs::read_to_string(&path)?;
    fs::write(&path, bytes.replacen('{', "{\"format\":0,", 1))?;
    assert!(inspect(&root, &source).is_err());
    Ok(())
}

#[cfg(unix)]
#[test]
fn system_aliases_are_allowed_but_the_roots_and_originals_cannot_be_links() -> Result<()> {
    use std::os::unix::fs::symlink;
    let temp = tempfile::tempdir()?;
    let (root, source) = fixture(&temp.path().join("real"), "/cert", "<p>Topic</p>")?;
    let alias = temp.path().join("alias");
    symlink(temp.path().join("real"), &alias)?;
    let checked = inspect(&alias.join("manual"), &alias.join("docs"))?;
    assert_eq!(checked.originals, 1);
    let linked_root = temp.path().join("manual");
    let linked_source = temp.path().join("docs");
    symlink(&root, &linked_root)?;
    symlink(&source, &linked_source)?;
    assert!(inspect(&linked_root, &source).is_err());
    assert!(inspect(&root, &linked_source).is_err());
    let path = source.join("content/en/pages/index.md");
    fs::remove_file(&path)?;
    symlink(root.join("sources/content/en/pages/index.md"), path)?;
    assert!(inspect(&root, &source).is_err());
    Ok(())
}

#[test]
fn html_fragments_accept_top_and_match_raw_before_decoded_ids() -> Result<()> {
    let temp = tempfile::tempdir()?;
    // Same-page `#top`/`#ToP`, cross-page `#top`/`#TOP`, and raw percent-encoded IDs.
    let (root, source) = fixture(
        &temp.path().join("raw"),
        "/workflow",
        "<div id='a%20b'>Raw space</div><div id='%FF'>Raw bytes</div>\
         <a href='#top'>Top</a><a href='#ToP'>Mixed top</a>\
         <a href='../../index.html#top'>Home top</a><a href='../../index.html#TOP'>Home TOP</a>\
         <a href='#a%20b'>Raw encoded</a><a href='#%FF'>Raw non-UTF-8</a>\
         <a href='https://critx.ai/cert/topic/nested/#TOP'>Peer TOP</a>",
    )?;
    let workflow = inspect(&root, &source)?;
    let (peer_root, peer_source) = fixture(&temp.path().join("peer"), "/cert", "<p>Peer</p>")?;
    let pair = [workflow, inspect(&peer_root, &peer_source)?];
    let counts = serde_json::to_value(links::check(
        pair.first().context("missing workflow manual")?,
        &pair,
    )?)?;
    assert_eq!(counts.get("verified_local"), Some(&json!(6)));
    assert_eq!(counts.get("cross_manual"), Some(&json!(1)));

    // Separate document with only the decoded ID `id="a b"` (no raw `a%20b`) verifies fallback.
    let (root, source) = fixture(
        &temp.path().join("decoded"),
        "/cert",
        "<div id='a b'>Decoded space</div><a name='é'></a>\
         <a href='#a%20b'>Decoded space link</a><a href='#%C3%A9'>Decoded UTF-8 link</a>",
    )?;
    let manual = inspect(&root, &source)?;
    let counts = serde_json::to_value(links::check(&manual, std::slice::from_ref(&manual))?)?;
    assert_eq!(counts.get("verified_local"), Some(&json!(2)));

    // `#top` does not excuse missing files or non-HTML SVG targets, and missing `%FF` fails.
    for markup in [
        "<a href='missing.html#top'>Missing file with top</a>",
        "<img src='/cert/logo.svg#top'>",
        "<a href='#%FF'>Missing non-UTF-8 fragment</a>",
    ] {
        let dir = tempfile::tempdir()?;
        let (root, source) = make_manual(dir.path(), "/cert", markup, true)?;
        let manual = inspect(&root, &source)?;
        assert!(
            links::check(&manual, std::slice::from_ref(&manual)).is_err(),
            "{markup}"
        );
    }
    Ok(())
}

#[test]
fn inert_template_subtrees_exclude_ids_and_check_references() -> Result<()> {
    for markup in [
        "<template><div id='ghost'></div></template><a href='#ghost'>Ghost</a>",
        "<template><a href='missing.html'>Broken inert link</a></template>",
    ] {
        let temp = tempfile::tempdir()?;
        let (root, source) = fixture(temp.path(), "/cert", markup)?;
        let manual = inspect(&root, &source)?;
        assert!(
            links::check(&manual, std::slice::from_ref(&manual)).is_err(),
            "{markup}"
        );
    }
    let temp = tempfile::tempdir()?;
    let (root, source) = fixture(
        temp.path(),
        "/cert",
        "<template id='tpl'><div id='ghost'></div><a href='../../index.html#home'>Valid</a></template><a href='#tpl'>Template element</a>",
    )?;
    let manual = inspect(&root, &source)?;
    let counts = serde_json::to_value(links::check(&manual, std::slice::from_ref(&manual))?)?;
    assert_eq!(counts.get("verified_local"), Some(&json!(2)));
    Ok(())
}

#[test]
fn formaction_imagesrcset_and_srcset_detect_broken_targets() -> Result<()> {
    for markup in [
        "<form formaction='missing.html'></form>",
        "<button formaction='missing.html'>Submit</button>",
        "<input type='submit' formaction='missing.html'>",
        "<link rel='preload' as='image' imagesrcset='../../index.html 1x, missing.png 2x'>",
        "<picture><source srcset='../../index.html 1x, missing.png 2x'><img src='../../index.html'></picture>",
    ] {
        let temp = tempfile::tempdir()?;
        let (root, source) = fixture(temp.path(), "/cert", markup)?;
        let manual = inspect(&root, &source)?;
        assert!(
            links::check(&manual, std::slice::from_ref(&manual)).is_err(),
            "{markup}"
        );
    }
    let temp = tempfile::tempdir()?;
    let (root, source) = fixture(
        temp.path(),
        "/cert",
        "<form formaction='../../index.html'><button formaction='../../index.html#home'>Go</button><input type='submit' formaction='../../index.html#top'></form>\
         <link rel='preload' as='image' imagesrcset='../../index.html 1x, ../../index.html#top 2x'>\
         <picture><source srcset='../../index.html 1x'><img srcset='../../index.html 2x'></picture>",
    )?;
    let manual = inspect(&root, &source)?;
    let counts = serde_json::to_value(links::check(&manual, std::slice::from_ref(&manual))?)?;
    assert_eq!(counts.get("verified_local"), Some(&json!(7)));
    Ok(())
}
