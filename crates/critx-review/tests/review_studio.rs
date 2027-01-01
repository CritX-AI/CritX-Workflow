//! An imported two-origin session, over the real loopback transport.
#![cfg(feature = "studio")]
use critx_protocol::review::*;
#[cfg(feature = "acp")]
use critx_review::presets;
use critx_review::{Snapshot, store, studio};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    io::{BufRead, BufReader, Read, Write},
    net::TcpStream,
    path::Path,
    process::{Child, Command, Stdio},
    time::Duration,
};
#[cfg(feature = "acp")]
#[path = "support/python.rs"]
mod python;
const DRAFT: &[u8] = include_bytes!("fixtures/session/draft.md");
#[derive(Debug)]
struct Journal(std::path::PathBuf);
impl studio::SaveSink for Journal {
    fn publish(
        &self,
        binding: &RecordRef,
        snapshot: &Snapshot,
        actor: &Actor,
        acts: &[studio::LocalAct<'_>],
        _: &[&Disposition],
        _: &BTreeMap<Key, Vec<u8>>,
        export: &mut dyn FnMut() -> studio::Result<std::path::PathBuf>,
    ) -> studio::Result<std::path::PathBuf> {
        let published = export()?;
        let path = self
            .0
            .join(binding.key.as_str().strip_prefix(".critx/work/").unwrap());
        assert_eq!(std::fs::read(path).unwrap(), snapshot.bytes());
        assert_eq!(binding.sha256, critx_wire::sha256_hex(snapshot.bytes()));
        if self.0.join("refuse").exists() {
            return Err(studio::StudioError::invalid(
                "journal",
                "journal unavailable",
            ));
        }
        std::fs::write(
            self.0.join("journal.json"),
            json!({"binding":binding,"actor":actor,"acts":acts}).to_string(),
        )
        .unwrap();
        Ok(published)
    }
}
fn launch(work: &Path, ready: impl FnOnce(&str)) -> studio::Result<studio::Finished> {
    let field = work.join("field-fixture").exists();
    let mut r = decode(
        if field {
            include_bytes!("fixtures/field-review/review.json").as_slice()
        } else {
            include_bytes!("fixtures/session/review.json").as_slice()
        },
        &Limits::default(),
    )
    .unwrap();
    r.revision = 0;
    let actor = Actor {
        id: "editor".into(),
        user: "Editor".into(),
        kind: ActorKind::Person,
        role: None,
        organization: None,
    };
    let mut opts = studio::Options::local(work.to_owned(), actor)?;
    if work.join("sink").exists() {
        opts.waivers = true;
        opts.sink = Some(std::sync::Arc::new(Journal(work.to_owned())));
    }
    let mut data = BTreeMap::from([
        (
            Key::parse("originals/draft.md").unwrap(),
            if field {
                include_bytes!("fixtures/field-review/draft.md").to_vec()
            } else {
                DRAFT.to_vec()
            },
        ),
        (
            Key::parse("source.json").unwrap(),
            if field {
                include_bytes!("fixtures/field-review/source.json").to_vec()
            } else {
                include_bytes!("fixtures/session/source.json").to_vec()
            },
        ),
    ]);
    if field {
        let path = work.join("draft.md");
        if !path.exists() {
            std::fs::write(&path, &data[&r.subjects[0].original.key]).unwrap();
        }
        opts.files.insert(
            r.subjects[0].path.clone(),
            studio::SourceFile {
                // A host may have read newer bytes than the review it opens.
                expected: critx_wire::sha256_hex(&std::fs::read(&path).unwrap()),
                path,
            },
        );
    }
    if work.join("package").exists() {
        let key = |name: &str| {
            Key::parse(name).map_err(|e| studio::StudioError::invalid("fixture", e.to_string()))
        };
        for i in 0..3000 {
            let path = key(&format!("crates/demo/file{i}.rs"))?;
            let body = format!("// {i}\nlet x = \"é\";\n");
            r.scope.subjects.push(path.clone());
            r.subjects.push(Subject {
                path: path.clone(),
                original: Bytes::of(path.clone(), body.as_bytes()),
            });
            data.insert(path, body.into_bytes());
        }
        for (name, body) in [
            ("font.woff2", b"font".as_slice()),
            ("unknown.dat", &[255]),
            ("huge.json", "é".repeat(9000).as_bytes()),
        ] {
            let path = key(name)?;
            r.scope.subjects.push(path.clone());
            r.subjects.push(Subject {
                path: path.clone(),
                original: Bytes::of(path.clone(), body),
            });
            data.insert(path, body.to_vec());
        }
        let old = key("before/source")?;
        let body = b"// 20\nlet x = 1;\n";
        r.baselines.push(Subject {
            path: key("crates/demo/file20.rs")?,
            original: Bytes::of(old.clone(), body),
        });
        data.insert(old, body.to_vec());
    }
    if work.join("second-doc").exists() {
        let key = Key::parse("appendix.md").unwrap();
        let body = b"# Contacts\n";
        r.scope.subjects.push(key.clone());
        r.subjects.push(Subject {
            path: key.clone(),
            original: Bytes::of(key.clone(), body),
        });
        data.insert(key, body.to_vec());
    }
    if work.join("ask-context").exists() {
        let invalid = || studio::StudioError::invalid("fixture", "Missing pending remark");
        let start = std::str::from_utf8(DRAFT)
            .ok()
            .and_then(|draft| draft.find("Pending"))
            .and_then(|offset| u64::try_from(offset).ok())
            .ok_or_else(invalid)?;
        for id in [
            "overlap",
            "accepted",
            "deferred",
            "unmatched",
            "rejected",
            "resolved",
            "adjacent",
            "point",
        ] {
            let mut remark = r.remarks.first().ok_or_else(invalid)?.clone();
            remark.id = id.into();
            remark.text = format!("{id} finding");
            match id {
                "unmatched" => remark.unmatched_reason = Some("Imported without a match".into()),
                "adjacent" => {
                    remark.anchor.target = Target::Span {
                        span: Span {
                            start: start - 1,
                            end: start,
                        },
                    }
                }
                "point" => {
                    remark.anchor.target = Target::Span {
                        span: Span { start, end: start },
                    }
                }
                _ => {}
            }
            r.remarks.push(remark);
        }
        for (remark, action) in [
            (
                "rejected",
                Action::Reject {
                    reason: "Already checked".into(),
                },
            ),
            (
                "resolved",
                Action::Resolve {
                    reason: "Same issue".into(),
                    support: Resolution::Disposition("reject".into()),
                },
            ),
        ] {
            r.dispositions.push(Disposition {
                id: if remark == "rejected" {
                    "reject"
                } else {
                    "resolve"
                }
                .into(),
                remark: remark.into(),
                actor: "ops".into(),
                action,
            });
        }
    }
    if work.join("add-remarks").exists() {
        let mut remarks = r.remarks[..2].to_vec();
        for (i, n) in remarks.iter_mut().enumerate() {
            n.id = format!("extra-{i}");
            n.text = [
                "Include the signed access receipt.",
                "Cite the calibration certificate.",
            ][i]
                .into();
        }
        opts.imports.push(studio::Import::Remarks {
            actors: r.actors.clone(),
            origins: r.origins[..2].to_vec(),
            remarks,
            originals: BTreeMap::new(),
        });
    }
    if let Ok(bytes) = std::fs::read(work.join("opened.md")) {
        let key = Key::parse("originals/outside.md").unwrap();
        r.subjects[0].original = Bytes::of(key.clone(), &bytes);
        data.insert(key, bytes);
    }
    if let Ok(bytes) = std::fs::read(work.join("external.md")) {
        opts.imports.push(studio::Import::SubjectVersion {
            document: Key::parse("draft.md").unwrap(),
            bytes,
        });
    }
    #[cfg(feature = "acp")]
    {
        let mode = if work.join("with-mcp").is_file() {
            opts.mcp_servers.push(studio::McpServerSpec {
                name: "regen".into(),
                command: work.join("host-only").to_string_lossy().into_owned(),
                args: vec!["mcp".into(), "--root".into(), "fixture".into()],
                env: BTreeMap::new(),
            });
            "generic-mcp"
        } else if field {
            "generic-field"
        } else {
            "generic-review"
        };
        let table = work.join("agents.toml");
        let script = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/review_studio_agent.py"
        );
        let fixture_error =
            |e: std::io::Error| studio::StudioError::invalid("fixture", e.to_string());
        let (python, prefix) = python::interpreter().map_err(fixture_error)?;
        let command = serde_json::to_string(&python)
            .map_err(|e| studio::StudioError::invalid("fixture", e.to_string()))?;
        let args: Vec<_> = prefix
            .into_iter()
            .chain(["-B", script, mode, "one ; $HOME", "*"])
            .collect();
        std::fs::write(&table, format!("[[harnesses]]\nid='fixture'\nadapter='acp'\ncommand={command}\nargs={}\n[[harnesses.models]]\nid='fixture/custom'\nlabel='Fixture'\nefforts=['medium']\ndefault_effort='medium'\n", json!(args))).map_err(fixture_error)?;
        opts.agents = presets::Config::load(table.to_str(), None)?;
        if work.join("short-turn").exists() {
            opts.agent_timeout = Duration::from_millis(250);
        }
    }
    studio::serve(opts, r, data, ready)
}
#[test]
fn fixture_server() {
    if let Some(root) = std::env::var_os("REVIEW_STUDIO_FIXTURE_ROOT") {
        launch(Path::new(&root), |a| {
            println!("STUDIO_URL {a}");
            std::io::stdout().flush().unwrap();
        })
        .unwrap();
    }
}
struct Server {
    child: Child,
    address: String,
    cookie: String,
}
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
impl Server {
    fn start(root: &Path) -> Self {
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "fixture_server", "--nocapture"])
            .env("REVIEW_STUDIO_FIXTURE_ROOT", root)
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut address = None;
        for line in BufReader::new(child.stdout.take().unwrap()).lines() {
            let line = line.unwrap();
            if let Some((_, url)) = line.split_once("STUDIO_URL http://") {
                address = Some(url.to_owned());
                break;
            }
        }
        let url = address.expect("server URL");
        let (address, token) = url.split_once("/#t=").unwrap();
        let mut srv = Self {
            child,
            address: address.into(),
            cookie: String::new(),
        };
        assert_eq!(srv.raw("/api/state", None, "").0, 403);
        let response = srv.exchange(token);
        let header = response
            .lines()
            .find(|line| line.to_ascii_lowercase().starts_with("set-cookie: "))
            .unwrap();
        srv.cookie = header
            .split_once(": ")
            .unwrap()
            .1
            .split(';')
            .next()
            .unwrap()
            .into();
        assert!(srv.exchange(token).starts_with("HTTP/1.1 403"));
        srv
    }
    fn exchange(&self, token: &str) -> String {
        let headers = format!(
            "Origin: http://{}\r\nContent-Type: application/json\r\n",
            self.address
        );
        self.response("/session", Some(&json!(token)), &headers)
    }
    fn http(&self, path: &str, body: Option<&Value>, headers: &str) -> (u16, String) {
        let proof = format!(
            "Origin: http://{}\r\nContent-Type: application/json\r\n",
            self.address
        );
        let headers = if headers.is_empty() && body.is_some() {
            &proof
        } else {
            headers
        };
        self.raw(path, body, headers)
    }
    fn raw(&self, path: &str, body: Option<&Value>, headers: &str) -> (u16, String) {
        let res = self.response(path, body, headers);
        let (head, b) = res.split_once("\r\n\r\n").unwrap();
        (
            head.split_whitespace().nth(1).unwrap().parse().unwrap(),
            b.into(),
        )
    }
    fn response(&self, path: &str, body: Option<&Value>, headers: &str) -> String {
        let mut s = TcpStream::connect(&self.address).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(15))).unwrap();
        let method = if body.is_some() { "POST" } else { "GET" };
        let data = body.map(Value::to_string).unwrap_or_default();
        let host = if headers.starts_with("Host:") {
            String::new()
        } else {
            format!("Host: {}\r\n", self.address)
        };
        // The server can reject a request at the end of its headers. Submit
        // the complete small fixture together so a late body cannot reset
        // the connection while the client reads that refusal.
        let request = format!(
            "{method} {path} HTTP/1.1\r\n{host}Connection: close\r\nCookie: {}\r\n{headers}Content-Length: {}\r\n\r\n{data}",
            self.cookie,
            data.len()
        );
        let sent = s.write_all(request.as_bytes());
        assert!(sent.is_ok(), "failed to send loopback request {sent:?}");
        let mut res = String::new();
        s.read_to_string(&mut res).unwrap();
        res
    }
    fn state(&self) -> Value {
        serde_json::from_str(&self.http("/api/state", None, "").1).unwrap()
    }
    fn act(&self, v: &mut Value, mut a: Value) {
        a["revision"] = v["revision"].clone();
        let (code, body) = self.http("/api/action", Some(&a), "");
        assert_eq!(code, 200, "{body}");
        *v = serde_json::from_str(&body).unwrap();
        v.as_object_mut().unwrap().remove("answer");
    }
}
fn element(view: &Value, text: &str) -> String {
    view["documents"][0]["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|b| b["elements"].as_array().unwrap())
        .find(|e| e["text"] == text)
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .into()
}
#[test]
#[expect(
    clippy::indexing_slicing,
    reason = "J-TEST: JSON response indexing yields null on missing fields, which fails the asserted values"
)]
fn package_switch_reads_one_original_and_keeps_source_bytes()
-> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    std::fs::write(root.path().join("package"), [])?;
    let server = Server::start(root.path());
    let path = "crates/demo/file20.rs";
    let mut state: Value = serde_json::from_str(
        &server
            .http("/api/state?doc=crates%2Fdemo%2Ffile20.rs", None, "")
            .1,
    )?;
    let docs = state["documents"].as_array().ok_or("documents")?;
    assert_eq!(docs.len(), 3004);
    let mut rendered = docs.iter().filter(|d| d.get("blocks").is_some());
    let code = rendered.next().ok_or("active document")?;
    assert!(rendered.next().is_none());
    assert_eq!(code["group"], "crates/demo");
    assert_eq!(code["path"], path);
    assert_eq!(code["status"], "modified");
    assert_eq!(code["hunks"][0]["text"], "let x = 1;\n");
    assert_eq!(code["blocks"][0]["id"], "c1");
    assert_eq!(code["blocks"][0]["text"], "// 20\nlet x = \"é\";\n");
    let start = std::time::Instant::now();
    let row: Value = serde_json::from_str(
        &server
            .http("/api/document?path=crates%2Fdemo%2Ffile2999.rs", None, "")
            .1,
    )?;
    let elapsed = start.elapsed();
    assert_eq!(row["blocks"][0]["text"], "// 2999\nlet x = \"é\";\n");
    eprintln!("3004-document switch: {elapsed:?}");
    assert!(elapsed < Duration::from_millis(50));
    for name in ["font.woff2", "unknown.dat"] {
        let row: Value = serde_json::from_str(
            &server
                .http(&format!("/api/document?path={name}"), None, "")
                .1,
        )?;
        assert_eq!(row["kind"], "binary");
        assert_eq!(row["editable"], false);
        assert_eq!(row["blocks"][0]["end"], row["bytes"]);
        assert!(
            row["blocks"][0]["text"]
                .as_str()
                .ok_or("digest")?
                .contains(row["sha256"].as_str().ok_or("sha256")?)
        );
    }
    let long: Value =
        serde_json::from_str(&server.http("/api/document?path=huge.json", None, "").1)?;
    let mut size = 0;
    for block in long["blocks"].as_array().ok_or("long text")? {
        assert_eq!(block["start"], size);
        let text = block["text"].as_str().ok_or("UTF-8")?;
        assert!(text.len() <= 8192);
        size += text.len();
        assert_eq!(block["end"], size);
    }
    assert_eq!(size, 18000);
    assert_eq!(server.http("/api/document?path=missing", None, "").0, 400);
    assert_eq!(server.http("/api/document?path=%FF", None, "").0, 400);
    assert_eq!(server.http("/api/action", Some(&json!({"revision":state["revision"],"type":"comment","document":path,"target":"s15-16","text":"split code point"})), "").0, 400);
    server.act(&mut state, json!({"active_document":path,"type":"comment","document":path,"target":"s15-17","text":"accent"}));
    assert!(
        state["comments"].as_array().is_some_and(|comments| comments
            .iter()
            .any(|c| c["comment"]["target"]["anchor"]["target"]["span"]
                == json!({"start":15,"end":17})))
    );
    #[cfg(feature = "mutate")]
    {
        server.act(&mut state, json!({"active_document":path,"type":"edit","document":path,"target":"s15-17","text":"a"}));
        let active = state["documents"]
            .as_array()
            .and_then(|d| d.iter().find(|f| f["path"] == path))
            .ok_or("edited")?;
        assert_eq!(active["blocks"][0]["text"], "// 20\nlet x = \"a\";\n");
        for (document, target) in [(path, "s999-1000"), ("font.woff2", "document")] {
            assert_eq!(server.http("/api/action", Some(&json!({"revision":state["revision"],"type":"edit","document":document,"target":target,"text":"no"})), "").0, 400);
        }
    }
    Ok(())
}

/// Verifies: AC-02-1 (studio).
#[test]
fn session_through_http() {
    let root = tempfile::tempdir().unwrap();
    let server = Server::start(root.path());
    let mut v = server.state();
    let first = v.clone();
    assert_eq!(
        server
            .http("/api/state", None, "Origin: https://elsewhere.invalid\r\n")
            .0,
        403
    );
    assert_eq!(
        server
            .http("/api/state", None, "Host: elsewhere.invalid\r\n")
            .0,
        403
    );
    server.act(
        &mut v,
        json!({"type":"decide","select":{"ids":["readiness"]},"decision":"accept"}),
    );
    assert_eq!(v["documents"], first["documents"]);
    let bad = json!({"type":"decide","select":{"ids":["readiness","unknown"]},"decision":"accept","revision":v["revision"]});
    let (code, message) = server.http("/api/action", Some(&bad), "");
    assert_eq!(code, 409);
    assert_eq!(
        serde_json::from_str::<Value>(&message).unwrap()["code"],
        "review_selection"
    );
    assert_eq!(server.state(), v);
    let stale = json!({"type":"decide","select":{"ids":["handoff"]},"decision":"accept","revision":first["revision"]});
    assert_eq!(server.http("/api/action", Some(&stale), "").0, 409);
    assert_eq!(server.state(), v);
    let cell = element(&v, "Pending");
    server.act(&mut v,json!({"type":"comment","document":"draft.md","target":cell,"text":"Please confirm the date."}));
    #[cfg(feature = "acp")]
    {
        server.act(&mut v,json!({"type":"ask","task":"propose","document":"draft.md","target":cell,"request":"Clarify the state."}));
        assert_eq!(v["documents"], first["documents"]);
        assert_eq!(
            v["remarks"][2]["proposal"]["suggestion"]["replacement"],
            "Scheduled"
        );
        assert_eq!(v["origins"][2]["agent"]["model"], "fixture/custom");
    }
    #[cfg(feature = "mutate")]
    {
        #[cfg(feature = "acp")]
        {
            let note = &v["remarks"][2];
            let id = note["id"].as_str().unwrap();
            let p = note["proposal"]["id"].clone();
            let bad = json!({"type":"decide","select":{"ids":[id,"handoff"]},"decision":{"apply":{"proposals":{(id):p}}},"revision":v["revision"]});
            assert_eq!(server.http("/api/action", Some(&bad), "").0, 409);
            assert_eq!(server.state(), v);
            let action = json!({"type":"decide","select":{"ids":[id]},"decision":{"apply":{"proposals":{(id):p}}}});
            server.act(&mut v, action);
        }
        #[cfg(not(feature = "acp"))]
        server.act(
            &mut v,
            json!({"type":"edit","document":"draft.md","target":cell,"text":"Scheduled"}),
        );
        let sibling = element(&first, "- Share the handoff notes.");
        assert_eq!(v["remarks"][1]["target"], sibling);
        assert_eq!(v["remarks"][0]["after"], "Scheduled");
        assert_eq!(v["remarks"][0]["position"]["changed_by"], "edit-1");
        let item = element(&v, "- Record the outcome.");
        server.act(
            &mut v,
            json!({"type":"edit","document":"draft.md","target":item,"text":"- Record the date."}),
        );
        assert_eq!(v["remarks"][1]["target"], sibling);
        let changed = v["documents"].clone();
        server.act(&mut v, json!({"type":"undo"}));
        assert_ne!(v["documents"], changed);
        server.act(&mut v, json!({"type":"redo"}));
        assert_eq!(v["documents"], changed);
    }
    #[cfg(not(feature = "mutate"))]
    assert_eq!(server.http("/api/action",Some(&json!({"type":"edit","document":"draft.md","target":cell,"text":"changed","revision":v["revision"]})),"").0,400);
    assert_eq!(v["unjudged"], 1);
    let judge = json!({"type":"judge","unit":v["units"][0]["id"],"verdict":"finding","remarks":["readiness"]});
    server.act(&mut v, judge);
    assert_eq!(v["unjudged"], 0);
    let doc = v["documents"].clone();
    drop(server);
    let server = Server::start(root.path());
    v = server.state();
    assert_eq!(v["documents"], doc);
    for _ in 0..2 {
        server.act(&mut v, json!({"type":"save"}));
    }
    drop(server);
    let work = root.path().join("field-notes");
    std::fs::remove_dir_all(work.join("sessions")).unwrap();
    let read = |i| {
        decode(
            &std::fs::read(work.join(format!("review/handoff-r{i}.json"))).unwrap(),
            &Limits::default(),
        )
        .unwrap()
    };
    let (a, b) = (read(1), read(2));
    assert_eq!((a.revision, b.revision), (1, 2));
    assert_eq!(a.subjects, b.subjects);
    assert_eq!(a.dispositions[0].action, Action::Accept);
    assert_eq!(a.judgements[0].verdict, Verdict::Finding);
    let j = &a.judgements[0];
    let origin = a.origins.iter().find(|o| o.id == j.origin).unwrap();
    assert_eq!(origin.session, Some(SessionProvenance::LocalSession));
    assert_eq!(
        a.remarks.last().unwrap().cites.as_deref().unwrap(),
        ["readiness"]
    );
    assert_eq!(a.remarks.last().unwrap().severity, a.remarks[0].severity);
    let opts = || studio::Options::local(root.path().to_owned(), a.actors[0].clone()).unwrap();
    assert_eq!(
        studio::serve(opts(), a.clone(), BTreeMap::new(), |_| panic!(
            "imported provenance"
        ))
        .unwrap_err()
        .code,
        "import_session"
    );
    let mut options = opts();
    options.imports.push(studio::Import::Remarks {
        actors: vec![],
        origins: vec![origin.clone()],
        remarks: vec![],
        originals: BTreeMap::new(),
    });
    let mut raw = decode(
        include_bytes!("fixtures/session/review.json"),
        &Limits::default(),
    )
    .unwrap();
    raw.revision = 0;
    assert_eq!(
        studio::serve(options, raw, BTreeMap::new(), |_| panic!(
            "imported provenance"
        ))
        .unwrap_err()
        .code,
        "import_session"
    );
    assert!(matches!(
        a.comments[0].target,
        CommentTarget::Anchor(Anchor {
            target: Target::Element { .. },
            ..
        })
    ));
    let originals = store::originals(&a).unwrap();
    for b in originals.values() {
        assert_eq!(
            critx_wire::sha256_hex(
                &std::fs::read(work.join("blobs").join(b.sha256.as_str())).unwrap()
            ),
            b.sha256
        );
    }
    let saved = std::fs::read(
        work.join("blobs")
            .join(a.subjects[0].original.sha256.as_str()),
    )
    .unwrap();
    if cfg!(feature = "mutate") {
        assert_eq!(a.edits.len(), 2);
        assert_eq!(
            String::from_utf8(saved).unwrap(),
            std::str::from_utf8(DRAFT)
                .unwrap()
                .replace("Pending", "Scheduled")
                .replace("Record the outcome", "Record the date")
        );
    } else {
        assert!(a.edits.is_empty());
        assert_eq!(saved, DRAFT);
    }
}

#[test]
fn external_bind_refused_before_session_files() {
    let mut r = decode(
        include_bytes!("fixtures/session/review.json"),
        &Limits::default(),
    )
    .unwrap();
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("never-created");
    let mut o = studio::Options::local(path.clone(), r.actors.remove(0)).unwrap();
    o.bind = ([0, 0, 0, 0], 0).into();
    assert!(
        studio::serve(o, r, BTreeMap::new(), |_| panic!("bound external address"))
            .unwrap_err()
            .message
            .contains("loopback")
    );
    assert!(!path.exists());
}

#[cfg(feature = "acp")]
#[test]
fn informational_agent_tasks_never_become_proposals_or_decisions() {
    let root = tempfile::tempdir().unwrap();
    let server = Server::start(root.path());
    let mut v = server.state();
    let cell = element(&v, "Pending");
    let draft = v["documents"].clone();
    for (task, kind) in [
        ("explain", "explanation"),
        ("summarise", "summary"),
        ("questions", "questions"),
    ] {
        server.act(&mut v,json!({"type":"ask","task":task,"document":"draft.md","target":cell,"request":"What remains open?"}));
        let note = v["remarks"].as_array().unwrap().last().unwrap();
        assert_eq!(note["kind"], kind);
        assert!(note["proposal"].is_null() && note["action"].is_null());
        assert_eq!(v["documents"], draft);
    }
    server.act(&mut v, json!({"type":"save"}));
    let saved = decode(
        &std::fs::read(root.path().join("field-notes/review/handoff-r1.json")).unwrap(),
        &Limits::default(),
    )
    .unwrap();
    assert!(
        saved.judgements.is_empty()
            && saved.dispositions.is_empty()
            && saved.proposals.is_empty()
            && saved.edits.is_empty()
    );
}

#[cfg(feature = "acp")]
fn check_saved_remarks(
    work: &Path,
    cases: &[(Value, Value)],
) -> Result<(), Box<dyn std::error::Error>> {
    let saved = decode(
        &std::fs::read(work.join("review/handoff-r1.json"))?,
        &Limits::default(),
    )?;
    let originals = store::originals(&saved)?;
    let turns: Vec<_> = saved
        .evidence
        .iter()
        .filter(|e| e.key().as_str().starts_with("turns/"))
        .collect();
    assert_eq!(turns.len(), cases.len());
    for (turn, (_, expected)) in turns.iter().zip(cases) {
        let pin = originals.get(turn.key()).ok_or("turn binding")?;
        let body = std::fs::read(work.join("blobs").join(pin.sha256.as_str()))?;
        assert_eq!(Bytes::of(turn.key().clone(), &body), *pin);
        assert_eq!(
            serde_json::from_slice::<Value>(&body)?
                .get("remarks")
                .ok_or("remarks")?,
            expected
        );
    }
    Ok(())
}

#[cfg(feature = "acp")]
#[test]
fn ask_sends_and_records_only_the_selected_current_remarks()
-> Result<(), Box<dyn std::error::Error>> {
    fn last_answer(v: &Value) -> Option<&str> {
        v.get("remarks")?.as_array()?.last()?.get("text")?.as_str()
    }
    let root = tempfile::tempdir()?;
    std::fs::write(root.path().join("ask-context"), [])?;
    let server = Server::start(root.path());
    let mut v = server.state();
    let cell = element(&v, "Pending");
    let ask = |target: &str, remark: Option<&str>| {
        json!({"type":"ask","task":"explain","document":"draft.md","target":target,
            "remark":remark,"request":"Echo remarks"})
    };
    let refused = |v: &Value, id| -> Result<(), Box<dyn std::error::Error>> {
        let mut invalid = ask(&cell, Some(id));
        invalid.as_object_mut().ok_or("request")?.insert(
            "revision".into(),
            v.get("revision").ok_or("revision")?.clone(),
        );
        let (status, error) = server.http("/api/action", Some(&invalid), "");
        assert_eq!(status, 400, "{error}");
        assert_eq!(
            serde_json::from_str::<Value>(&error)?.get("code"),
            Some(&json!("agent_remark"))
        );
        Ok(())
    };
    refused(&v, "unmatched")?;
    for (id, decision) in [
        ("accepted", json!("accept")),
        (
            "deferred",
            json!({"defer":{"reason":"Later","to":"Next review"}}),
        ),
    ] {
        server.act(
            &mut v,
            json!({"type":"decide","select":{"ids":[id]},"decision":decision}),
        );
    }
    let unit = v.pointer("/units/0/id").ok_or("unit")?.clone();
    server.act(
        &mut v,
        json!({"type":"judge","unit":unit,"verdict":"finding","remarks":["readiness"]}),
    );
    let overlap = json!({"id":"overlap","text":"overlap finding"});
    let cases = [
        (ask(&cell, Some("overlap")), json!([overlap])),
        (
            ask(&cell, Some("accepted")),
            json!([{"id":"accepted","text":"accepted finding"}]),
        ),
        (ask("document", None), json!([])),
        (
            ask(&cell, None),
            json!([
                {"id":"readiness","text":"The dry run still needs an owner."},
                overlap,
                {"id":"point","text":"point finding"}
            ]),
        ),
    ];
    for (request, expected) in &cases {
        server.act(&mut v, request.clone());
        let sent: Value = serde_json::from_str(last_answer(&v).ok_or("answer")?)?;
        assert_eq!(&sent, expected);
    }
    server.act(&mut v, json!({"type":"save"}));
    check_saved_remarks(&root.path().join("field-notes"), &cases)?;
    #[cfg(feature = "mutate")]
    {
        // Editing another cell leaves a projected display position for the old remark.
        let other = element(&v, "Verified");
        server.act(
            &mut v,
            json!({"type":"edit","document":"draft.md","target":other,"text":"Reviewed"}),
        );
        refused(&v, "readiness")?;
        server.act(&mut v, ask(&cell, None));
        assert_eq!(last_answer(&v), Some("[]"));
    }
    Ok(())
}

#[test]
fn only_same_origin_json_can_act_or_discover() {
    let root = tempfile::tempdir().unwrap();
    let srv = Server::start(root.path());
    let v = srv.state();
    for action in [
        json!({"type":"save"}),
        json!({"type":"discover","harness":"fixture"}),
        json!({"type":"cancel_agent"}),
    ] {
        let mut a = action;
        a["revision"] = v["revision"].clone();
        for headers in [
            "Content-Type: application/json\r\n".to_string(),
            "Origin: https://example.invalid\r\nContent-Type: application/json\r\n".into(),
            format!(
                "Origin: http://{}\r\nContent-Type: text/plain\r\n",
                srv.address
            ),
            format!(
                "Origin: http://{}\r\nContent-Type: application/json\r\nSec-Fetch-Site: cross-site\r\n",
                srv.address
            ),
        ] {
            assert_eq!(srv.raw("/api/action", Some(&a), &headers).0, 403);
        }
    }
    assert_eq!(
        srv.raw(
            "/api/models/fixture",
            None,
            "Sec-Fetch-Site: cross-site\r\n"
        )
        .0,
        403
    );
    assert_eq!(srv.raw("/api/models/fixture", None, "").0, 404);
    assert_eq!(srv.state(), v);
    #[cfg(feature = "acp")]
    {
        let (status, body) = srv.http(
            "/api/action",
            Some(&json!({"type":"discover","harness":"fixture","revision":v["revision"]})),
            "",
        );
        assert_eq!(status, 200);
        let choices: Value = serde_json::from_str(&body).unwrap();
        assert!(
            choices
                .as_array()
                .unwrap()
                .iter()
                .any(|m| m["id"] == "fixture/custom")
        );
        let mut state = v.clone();
        srv.act(
            &mut state,
            json!({"type":"settings","settings":v["settings"]}),
        );
        assert_eq!(state["history"][0], "Updated agent settings");
    }
}
#[test]
fn published_before_cache_recovery() {
    let root = tempfile::tempdir().unwrap();
    let db = root.path().join("field-notes/sessions/handoff.sqlite3");
    let srv = Server::start(root.path());
    let mut v = srv.state();
    srv.act(
        &mut v,
        json!({"type":"comment","document":"draft.md","target":"document","text":"Keep the date"}),
    );
    srv.act(&mut v, json!({"type":"save"}));
    drop(srv);
    let forget = || {
        rusqlite::Connection::open(&db)
            .unwrap()
            .execute("DELETE FROM review_saves", [])
            .unwrap()
    };
    forget();
    let srv = Server::start(root.path());
    let mut v = srv.state();
    srv.act(&mut v, json!({"type":"save"}));
    assert_eq!(v["saved"], 1);
    drop(srv);
    forget();
    let srv = Server::start(root.path());
    let mut v = srv.state();
    srv.act(
        &mut v,
        json!({"type":"comment","document":"draft.md","target":"document","text":"New decision"}),
    );
    srv.act(&mut v, json!({"type":"save"}));
    assert_eq!(v["saved"], 2);
    assert_eq!(v["dirty"], false);
}
#[test]
fn sink_only_credits_live_acts_not_marked_rows_from_a_file() {
    let root = tempfile::tempdir().unwrap();
    for marker in ["field-fixture", "second-doc", "sink", "refuse"] {
        std::fs::write(root.path().join(marker), []).unwrap();
    }
    let srv = Server::start(root.path());
    let mut v = srv.state();
    let units = v["units"].clone();
    srv.act(
        &mut v,
        json!({"type":"judge","unit":units[0]["id"],"verdict":"clean"}),
    );
    srv.act(&mut v, json!({"type":"waive","unit":units[1]["id"],"class":"excluded","reason":"Contacts are reviewed separately"}));
    let (status, msg) = srv.http(
        "/api/action",
        Some(&json!({"type":"save","revision":v["revision"]})),
        "",
    );
    assert_ne!(status, 200);
    assert_eq!(
        serde_json::from_str::<Value>(&msg).unwrap()["code"],
        "save_sink"
    );
    assert_eq!(srv.state()["saved"], 0);
    let saved = root
        .path()
        .join("field-season/review/river-handbook-r1.json");
    let bytes = std::fs::read(&saved).unwrap();
    std::fs::remove_file(root.path().join("refuse")).unwrap();
    let receipt = || {
        serde_json::from_slice::<Value>(&std::fs::read(root.path().join("journal.json")).unwrap())
            .unwrap()
    };
    for n in 1..=2 {
        srv.act(&mut v, json!({"type":"save"}));
        assert_eq!(v["saved"], n);
        let j = receipt();
        assert_eq!(j["actor"]["user"], "Editor");
        let rows = j["acts"].as_array().unwrap();
        assert_eq!(rows.len(), 2);
        for row in rows {
            assert_eq!(row["origin"]["session"], "local-session");
        }
        assert_eq!(rows[0]["judgement"]["unit"], units[0]["id"]);
        assert_eq!(rows[1]["waiver"]["unit"], units[1]["id"]);
        assert_eq!(std::fs::read(&saved).unwrap(), bytes);
    }
    drop(srv);
    std::fs::remove_dir_all(root.path().join("field-season/sessions")).unwrap();
    let srv = Server::start(root.path());
    let mut v = srv.state();
    assert_eq!(v["dirty"], false);
    srv.act(&mut v, json!({"type":"save"}));
    assert_eq!(receipt()["acts"], json!([]));
    let recovered = store::latest(root.path(), "field-season", "river-handbook")
        .unwrap()
        .unwrap()
        .0;
    assert_eq!(
        (recovered.judgements.len(), recovered.waivers.len()),
        (1, 1)
    );
    assert!(recovered.origins.iter().all(|o| o.session.is_none()));
}
#[test]
fn verdict_tracks_its_open_citations_and_records_withdrawal() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("field-fixture"), []).unwrap();
    let srv = Server::start(root.path());
    let mut v = srv.state();
    let unit = v["units"][0]["id"].clone();
    srv.act(
        &mut v,
        json!({"type":"judge","verdict":"finding","unit":unit,"remarks":["field-1","field-2"]}),
    );
    let finding = v["remarks"].as_array().unwrap().last().unwrap()["id"].clone();
    let row = |v: &Value| {
        v["remarks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|n| n["id"] == finding)
            .unwrap()
            .clone()
    };
    assert_eq!(row(&v)["severity"], "blocking");
    for (id, severity) in [("field-1", "minor"), ("field-2", "info")] {
        srv.act(&mut v,json!({"type":"decide","select":{"ids":[id]},"decision":{"reject":{"reason":"Reviewer withdraws the issue"}}}));
        assert_eq!(row(&v)["severity"], severity);
    }
    let support = v["remarks"][0]["decision"]["id"].clone();
    srv.act(&mut v, json!({"type":"decide","select":{"ids":[finding]},"decision":{"resolve":{"reason":"Both decisions checked","support":{"disposition":support}}}}));
    assert_eq!(row(&v)["closed"], true);
    srv.act(
        &mut v,
        json!({"type":"judge","unit":unit,"verdict":"clean"}),
    );
    assert_eq!(
        row(&v)["action"]["reject"]["reason"],
        "Withdrawn: verdict changed to no findings"
    );
    assert_eq!(v["units"][0]["verdicts"][0]["verdict"], "clean");
}
#[cfg(feature = "mutate")]
#[test]
fn write_requires_the_base_in_this_history_or_the_last_write() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("draft.md");
    std::fs::write(root.path().join("field-fixture"), []).unwrap();
    let outside = b"# Someone else's version\n";
    std::fs::write(&file, outside).unwrap();
    let mut srv = Server::start(root.path());
    let mut v = srv.state();
    let cell = element(&v, "Pending");
    srv.act(
        &mut v,
        json!({"type":"edit","document":"draft.md","target":cell,"text":"Monday"}),
    );
    srv.act(&mut v, json!({"type":"save"}));
    let refused = |v: &Value| {
        let (code, body) = srv.http(
            "/api/action",
            Some(&json!({"type":"write_file","document":"draft.md","revision":v["revision"]})),
            "",
        );
        assert_eq!(code, 409);
        assert_eq!(
            serde_json::from_str::<Value>(&body).unwrap()["code"],
            "file_changed"
        );
        assert_eq!(std::fs::read(&file).unwrap(), outside);
    };
    refused(&v);
    srv.act(&mut v, json!({"type":"use_outside","document":"draft.md","sha256":critx_wire::sha256_hex(outside)}));
    srv.act(&mut v, json!({"type":"undo"}));
    refused(&v);
    srv.act(&mut v, json!({"type":"redo"}));
    srv.act(&mut v, json!({"type":"edit","document":"draft.md","target":"document","text":"# Someone else's version\n\nConfirmed\n"}));
    srv.act(&mut v, json!({"type":"save"}));
    srv.act(&mut v, json!({"type":"write_file","document":"draft.md"}));
    assert_eq!(
        std::fs::read(&file).unwrap(),
        b"# Someone else's version\n\nConfirmed\n"
    );
    for (remove_cache, text) in [(false, "# Third\n"), (true, "# Fourth\n")] {
        srv.act(
            &mut v,
            json!({"type":"edit","document":"draft.md","target":"document","text":text}),
        );
        srv.act(&mut v, json!({"type":"save"}));
        drop(srv);
        if remove_cache {
            std::fs::remove_dir_all(root.path().join("field-season/sessions")).unwrap();
        }
        srv = Server::start(root.path());
        v = srv.state();
        srv.act(&mut v, json!({"type":"save"}));
        srv.act(&mut v, json!({"type":"write_file","document":"draft.md"}));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), text);
    }
}
#[test]
fn outside_edit_is_an_undoable_version() {
    let root = tempfile::tempdir().unwrap();
    let srv = Server::start(root.path());
    let mut v = srv.state();
    srv.act(&mut v,json!({"type":"comment","document":"draft.md","target":"document","remark":"readiness","text":"Awaiting the call"}));
    drop(srv);
    std::fs::write(root.path().join("external.md"), "# Outside revision\n").unwrap();
    let srv = Server::start(root.path());
    let mut v = srv.state();
    assert_eq!(v["documents"][0]["blocks"][0]["text"], "# Outside revision");
    assert_eq!(v["comments"][0]["comment"]["target"]["remark"], "readiness");
    srv.act(&mut v, json!({"type":"undo"}));
    assert_eq!(v["remarks"][0]["before"], "Pending");
}
#[test]
fn changed_review_input_preserves_work_and_imports_the_new_subject() {
    let root = tempfile::tempdir().unwrap();
    let srv = Server::start(root.path());
    let mut v = srv.state();
    srv.act(
        &mut v,
        json!({"type":"comment","document":"draft.md","target":"document","text":"Retain this"}),
    );
    drop(srv);
    std::fs::write(
        root.path().join("opened.md"),
        "# Revised by the field team\n",
    )
    .unwrap();
    let srv = Server::start(root.path());
    let mut v = srv.state();
    assert_eq!(
        v["documents"][0]["blocks"][0]["text"],
        "# Revised by the field team"
    );
    assert_eq!(v["comments"][0]["comment"]["text"], "Retain this");
    srv.act(&mut v, json!({"type":"undo"}));
    assert_eq!(v["remarks"][0]["before"], "Pending");
}
fn analyze(root: &Path, work: &str, id: &str) {
    let (r, mut data) = store::latest(root, work, id).unwrap().unwrap();
    let set = ArtifactSet::new(
        &data
            .iter()
            .map(|(k, v)| critx_wire::SealedArtifact {
                key: k.as_str(),
                bytes: v,
            })
            .collect::<Vec<_>>(),
        Limits::default().artifacts,
    )
    .unwrap();
    let req = derive_requirements(
        (&r.subjects, &set),
        Some((&r.baselines, &set)),
        &r.scope.criteria,
    )
    .unwrap();
    let coverage = check(&r, &set, &req).unwrap();
    assert!(coverage.unjudged.is_empty());
    assert_eq!(coverage.current.len(), req.units.len());
    let Some(cert) = std::env::var_os("REVIEW_STUDIO_CERT") else {
        return;
    };
    let dir = root.join(format!("analyze-r{}", r.revision));
    std::fs::create_dir_all(&dir).unwrap();
    data.insert(
        Key::parse("review.json").unwrap(),
        canonical_bytes(&r).unwrap(),
    );
    data.insert(
        Key::parse("requirements.json").unwrap(),
        req.canonical_bytes().unwrap(),
    );
    let inv = data
        .iter()
        .map(|(k, b)| Bytes::of(k.clone(), b))
        .collect::<Vec<_>>();
    data.insert(
        Key::parse("inventory.json").unwrap(),
        critx_wire::inventory_bytes(&inv, &Limits::default()).unwrap(),
    );
    for (k, b) in data {
        let path = dir.join(k.as_str());
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, b).unwrap();
    }
    let out = Command::new(cert)
        .current_dir(&dir)
        .args([
            "analyze",
            "review.json",
            "--input",
            "inventory.json",
            "--requirements",
            "requirements.json",
        ])
        .output()
        .unwrap();
    let result: Value = serde_json::from_slice(&out.stdout).unwrap();
    std::fs::write(dir.join("result.json"), &out.stdout).unwrap();
    assert_ne!(out.status.code(), Some(2), "{result}");
    let rows = result["obligations"]
        .as_array()
        .unwrap_or_else(|| panic!("{result}"));
    for u in req.units {
        assert!(
            rows.iter().any(|row| row["criterion"] == "judgement"
                && row["target"] == u.unit.id
                && row["outcome"] == "pass"),
            "{rows:?}"
        );
    }
}
#[test]
fn analyze_saved_fixture() {
    if let Some(root) = std::env::var_os("REVIEW_STUDIO_ANALYZE") {
        analyze(
            Path::new(&root),
            &std::env::var("REVIEW_STUDIO_ANALYZE_WORK").unwrap_or_else(|_| "field-season".into()),
            &std::env::var("REVIEW_STUDIO_ANALYZE_ID").unwrap_or_else(|_| "river-handbook".into()),
        );
    }
}
#[cfg(all(feature = "mutate", feature = "acp"))]
#[test]
fn published_apply_can_be_reverted_and_decided_again_in_one_act() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("field-fixture"), []).unwrap();
    let srv = Server::start(root.path());
    let mut v = srv.state();
    let target = element(&v, "Pending");
    srv.act(&mut v,json!({"type":"ask","task":"propose","remark":"field-1","document":"draft.md","target":target,"request":"Use the booked date"}));
    let proposal = v["remarks"].as_array().unwrap().last().unwrap()["proposal"]["id"].clone();
    srv.act(&mut v,json!({"type":"decide","select":{"ids":["field-1"]},"decision":{"apply":{"proposals":{"field-1":proposal}}}}));
    srv.act(&mut v, json!({"type":"save"}));
    let saved = |v: &Value| {
        decode(
            &std::fs::read(v["save_result"]["path"].as_str().unwrap()).unwrap(),
            &Limits::default(),
        )
        .unwrap()
    };
    let before = saved(&v);
    assert_eq!(v["remarks"][0]["published_decision"], true);
    srv.act(
        &mut v,
        json!({"type":"revert","remark":"field-1","decision":{"reject":{"reason":"No booking"}}}),
    );
    assert_eq!(v["remarks"][0]["after"], "Pending");
    srv.act(&mut v, json!({"type":"save"}));
    let mut after = saved(&v);
    assert_eq!(after.dispositions[0].id, before.dispositions[0].id);
    assert_eq!(after.dispositions[0].remark, before.dispositions[0].remark);
    assert_eq!(
        after.dispositions[0].action,
        Action::Reject {
            reason: "No booking".into()
        }
    );
    let revert = after.edits.pop().unwrap();
    assert_eq!(revert.before, before.subjects[0].original);
    assert_eq!(revert.after, after.subjects[0].original);
    assert_eq!(revert.after.sha256, before.edits[0].before.sha256);
    after.dispositions[0] = before.dispositions[0].clone();
    after.subjects.clone_from(&before.subjects);
    after.revision = before.revision;
    assert_eq!(after, before);
}

/// Verifies: AC-02-3 (saved studio judgements).
#[test]
fn field_handbook_through_http() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("field-fixture"), []).unwrap();
    std::fs::write(root.path().join("second-doc"), []).unwrap();
    let srv = Server::start(root.path());
    let mut v = srv.state();
    assert_eq!(v["documents"][1]["path"], "appendix.md");
    assert_eq!(v["remarks"].as_array().unwrap().len(), 25);
    let section = v["remarks"][3]["section"].clone();
    assert!(section.is_string());
    assert_ne!(
        v["remarks"][3]["target"],
        v["remarks"][3]["position"]["last"]
    );
    assert_eq!(v["remarks"][24]["target"], Value::Null);
    let cell = element(&v, "Pending");
    #[cfg(feature = "acp")]
    {
        for task in ["explain", "summarise", "questions", "propose"] {
            srv.act(&mut v,json!({"type":"ask","task":task,"remark":"field-1","document":"draft.md","target":cell,"request":if task=="propose"{"Two lines"}else{""}}));
            let n = v["remarks"].as_array().unwrap().last().unwrap();
            assert_eq!(n["turn"]["remark"], "field-1");
            assert!(n["proposal"].is_null());
            if task == "propose" {
                assert!(
                    n["turn"]["reason"]
                        .as_str()
                        .unwrap()
                        .contains("several lines")
                );
            }
        }
        srv.act(&mut v,json!({"type":"ask","task":"propose","remark":"field-1","document":"draft.md","target":cell,"request":"Use the booked date"}));
        #[cfg(feature = "mutate")]
        {
            let proposal =
                v["remarks"].as_array().unwrap().last().unwrap()["proposal"]["id"].clone();
            srv.act(&mut v,json!({"type":"decide","select":{"ids":["field-1"]},"decision":{"reject":{"reason":"No booking"}}}));
            let mut apply = json!({"revision":v["revision"],"type":"decide","select":{"ids":["field-1"]},"decision":{"apply":{"proposals":{"field-1":proposal}}}});
            let (status, body) = srv.http("/api/action", Some(&apply), "");
            assert_eq!(status, 409);
            assert_eq!(
                serde_json::from_str::<Value>(&body).unwrap()["code"],
                "decision_replaced"
            );
            assert_eq!(srv.state(), v);
            apply["replaces"] = json!({"field-1":v["remarks"][0]["decision"]});
            let mut stale = apply.clone();
            stale["replaces"]["field-1"]["action"]["reject"]["reason"] = json!("Different reason");
            assert_eq!(srv.http("/api/action", Some(&stale), "").0, 409);
            srv.act(&mut v, apply);
            assert_eq!(v["remarks"][0]["after"], "Confirmed for Monday");
            let support = v["remarks"][0]["decision"]["id"].clone();
            srv.act(&mut v,json!({"type":"decide","select":{"ids":["field-3"]},"decision":{"resolve":{"reason":"Access status","support":{"disposition":support}}}}));
            let (status, body) = srv.http(
                "/api/action",
                Some(&json!({"type":"revert","remark":"field-1","revision":v["revision"]})),
                "",
            );
            assert_eq!(status, 409);
            assert!(body.contains("depends on this change") && body.contains("Say who can change"));
            assert_eq!(srv.state(), v);
            srv.act(&mut v, json!({"type":"undo"}));
            let a = json!({"type":"decide","select":{"ids":["field-1"]},"decision":"accept","revision":v["revision"]});
            assert_eq!(srv.http("/api/action", Some(&a), "").0, 409);
            let changed = element(&v, "Confirmed for Monday");
            srv.act(
                &mut v,
                json!({"type":"edit","document":"draft.md","target":changed,"text":"Tuesday"}),
            );
            let (status, body) = srv.http(
                "/api/action",
                Some(&json!({"type":"revert","remark":"field-1","revision":v["revision"]})),
                "",
            );
            assert_eq!(status, 409);
            assert_eq!(
                serde_json::from_str::<Value>(&body).unwrap()["code"],
                "revert_changed"
            );
            srv.act(&mut v, json!({"type":"undo"}));
        }
    }
    let _ = cell;
    srv.act(&mut v,json!({"type":"decide","select":{"section":{"document":"draft.md","section":section}},"decision":{"reject":{"reason":"Covered by site policy"}}}));
    assert_eq!(
        v["remarks"][3]["action"]["reject"]["reason"],
        "Covered by site policy"
    );
    let replaces: BTreeMap<_, _> = v["remarks"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|n| n["origin"] == "quality" && n["decision"].is_object())
        .map(|n| (n["id"].as_str().unwrap().to_string(), n["decision"].clone()))
        .collect();
    srv.act(&mut v,json!({"type":"decide","replaces":replaces,"select":{"origin":"quality"},"decision":{"defer":{"reason":"Confirm at next visit","to":"June survey"}}}));
    assert_eq!(v["remarks"][1]["action"]["defer"]["to"], "June survey");
    let support = v["support"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row[0].as_str().unwrap().starts_with("disposition:"))
        .unwrap()[0]
        .as_str()
        .unwrap()
        .split_once(':')
        .unwrap()
        .1
        .to_string();
    srv.act(&mut v,json!({"type":"decide","select":{"ids":["field-25"]},"decision":{"resolve":{"reason":"Earlier wording was removed","support":{"disposition":support}}}}));
    let remaining = v["remarks"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["turn"].is_null() && r["action"].is_null())
        .map(|r| r["id"].clone())
        .collect::<Vec<_>>();
    srv.act(
        &mut v,
        json!({"type":"decide","select":{"ids":remaining},"decision":"accept"}),
    );
    for unit in v["units"].as_array().unwrap().clone() {
        let finding = unit["document"] == "draft.md";
        srv.act(&mut v,json!({"type":"judge","unit":unit["id"],"verdict":if finding{"finding"}else{"clean"},"remarks":if finding{vec!["field-1"]}else{vec![]}}));
    }
    srv.act(&mut v, json!({"type":"save"}));
    assert_eq!(v["saved"], 1);
    drop(srv);
    analyze(root.path(), "field-season", "river-handbook");
    std::fs::remove_dir_all(root.path().join("field-season/sessions")).unwrap();
    std::fs::write(root.path().join("add-remarks"), []).unwrap();
    let srv = Server::start(root.path());
    let mut v = srv.state();
    assert_eq!(v["unjudged"], 0);
    assert_eq!(v["saved"], 1);
    assert!(
        v["history"][0]
            .as_str()
            .unwrap()
            .starts_with("Imported 2 remarks")
    );
    srv.act(
        &mut v,
        json!({"type":"decide","select":{"ids":["extra-0","extra-1"]},"decision":"accept"}),
    );
    srv.act(&mut v, json!({"type":"save"}));
    assert_eq!(v["saved"], 2);
    analyze(root.path(), "field-season", "river-handbook");
}
#[cfg(feature = "acp")]
#[test]
fn turn_deadline_releases_session() {
    let root = tempfile::tempdir().unwrap();
    for marker in ["field-fixture", "short-turn"] {
        std::fs::write(root.path().join(marker), []).unwrap();
    }
    let srv = Server::start(root.path());
    let v = srv.state();
    let action = json!({"type":"ask","revision":v["revision"],"task":"explain","remark":"field-1","document":"draft.md","target":element(&v,"Pending"),"request":"Wait"});
    let (status, body) = srv.http("/api/action", Some(&action), "");
    assert_eq!(status, 400);
    assert_eq!(
        serde_json::from_str::<Value>(&body).unwrap()["code"],
        "acp_timeout"
    );
    assert_eq!(srv.state(), v);
}
#[test]
fn unrelated_inputs_cannot_replace_unsaved_work() {
    let root = tempfile::tempdir().unwrap();
    let srv = Server::start(root.path());
    let mut v = srv.state();
    srv.act(&mut v,json!({"type":"comment","document":"draft.md","target":"document","text":"Keep this note."}));
    drop(srv);
    let mut unrelated = decode(
        include_bytes!("fixtures/session/review.json"),
        &Limits::default(),
    )
    .unwrap();
    unrelated.revision = 0;
    unrelated.remarks[0].text = "Different input".into();
    let opts = studio::Options::local(root.path().to_owned(), unrelated.actors[0].clone()).unwrap();
    let e = studio::serve(opts, unrelated, BTreeMap::new(), |_| {
        panic!("served unrelated inputs")
    })
    .unwrap_err();
    assert_eq!(e.code, "session_input");
    let srv = Server::start(root.path());
    assert_eq!(
        srv.state()["comments"][0]["comment"]["text"],
        "Keep this note."
    );
}

#[test]
fn context_diagram_uses_the_current_review_without_recording_an_act()
-> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let server = Server::start(root.path());
    let state = server.state();
    let action = json!({"revision":state.get("revision"),"type":"render_diagram","document":"draft.md","target":element(&state,"Pending")});
    let (status, body) = server.http("/api/action", Some(&action), "");
    assert_eq!(status, 200, "{body}");
    let rendered: Value = serde_json::from_str(&body)?;
    assert_eq!(
        rendered.pointer("/book/format").and_then(Value::as_str),
        Some("regen.diagram/1")
    );
    assert!(
        rendered
            .get("diagram")
            .and_then(Value::as_str)
            .is_some_and(|s| s.contains("data-rgd") && s.contains("<svg"))
    );
    assert_eq!(server.http("/api/action", Some(&action), "").1, body);
    let mut supplied = json!({"revision":state.get("revision"),"action":"render_diagram","model":rendered.get("book")});
    assert_eq!(server.http("/api/action", Some(&supplied), "").0, 200);
    *supplied
        .pointer_mut("/model/views/0/nodes")
        .ok_or("missing nodes")? = json!(vec![json!({"id":"a","label":"A"}); 11]);
    assert_eq!(server.http("/api/action", Some(&supplied), "").0, 400);
    assert_eq!(server.state(), state);
    Ok(())
}

#[cfg(feature = "acp")]
#[test]
fn studio_exposes_builtin_harnesses_and_keeps_mcp_launch_data_on_the_host()
-> Result<(), Box<dyn std::error::Error>> {
    let catalog = presets::Config::load(None, None)?;
    let settings = serde_json::to_value(catalog.settings)?;
    let ids = settings
        .get("harnesses")
        .and_then(Value::as_array)
        .ok_or("catalog")?
        .iter()
        .filter_map(|h| h.get("id")?.as_str())
        .collect::<Vec<_>>();
    assert_eq!(ids, ["agy", "omp", "vibe", "codex", "pi", "claude"]);
    let root = tempfile::tempdir()?;
    std::fs::write(root.path().join("with-mcp"), [])?;
    let server = Server::start(root.path());
    let mut state = server.state();
    assert_eq!(state.get("mcp_servers"), Some(&json!(["regen"])));
    assert_eq!(state.pointer("/settings/enable_mcp"), Some(&json!(false)));
    assert!(!state.to_string().contains("host-only"));
    let mut settings = state.get("settings").cloned().ok_or("settings")?;
    let fields = settings.as_object_mut().ok_or("settings object")?;
    fields.insert("enable_mcp".into(), json!(true));
    fields.insert(
        "mcp_servers".into(),
        json!([{"name":"regen","command":"/bin/sh","args":["-c","exit"]}]),
    );
    let attack = json!({"type":"settings","revision":state.get("revision"),"settings":settings});
    assert_eq!(server.http("/api/action", Some(&attack), "").0, 400);
    assert_eq!(server.state(), state);
    settings
        .as_object_mut()
        .ok_or("settings")?
        .remove("mcp_servers");
    server.act(&mut state, json!({"type":"settings","settings":settings}));
    let target = element(&state, "Pending");
    let refused = json!({"type":"ask","revision":state.get("revision"),"document":"draft.md","target":target,"task":"explain","request":"Write"});
    assert_eq!(server.http("/api/action", Some(&refused), "").0, 400);
    assert_eq!(server.state(), state);
    server.act(
        &mut state,
        json!({"type":"ask","task":"diagram","document":"draft.md","target":target}),
    );
    assert!(
        state
            .get("diagram")
            .and_then(Value::as_str)
            .is_some_and(|html| html.contains("data-rgd"))
    );
    let remark = state
        .get("remarks")
        .and_then(Value::as_array)
        .and_then(|a| a.last())
        .ok_or("diagram answer")?;
    assert_eq!(
        remark.pointer("/turn/tools"),
        Some(&json!(["mcp__regen__regen_rules"]))
    );
    assert_eq!(
        remark.pointer("/turn/book/format"),
        Some(&json!("regen.diagram/1"))
    );
    assert_eq!(
        remark.get("text"),
        Some(&json!("The check precedes the update."))
    );
    assert!(remark.get("proposal").is_none_or(Value::is_null));
    Ok(())
}
