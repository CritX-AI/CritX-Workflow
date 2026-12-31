//! The site adapters against the versioned site stand-in, with the stand-in deployment tool.
use super::super::cargo_adapter::standins::{
    self, R, Service, claim_write, fixtures, pinned, target, which,
};
use super::super::{
    Adapter, NativeActivities, Parameters, Readback, Sent, Unit, cloudflare::Params,
};
use super::{
    Access, Binding, Header, Redirect, Rule, access_inputs, content, register, rollback_inputs,
    state, version,
};
use critx_state::release::{Claim, HandOver, Outcome, RoundCapture};
use critx_wire::{Bytes, Digest, Key};
use serde_json::{Value, json};
use std::{collections::BTreeMap, fs, path::Path};

/// The moment a test reading is taken in: these adapters decide nothing from it.
fn moment() -> super::super::Moment {
    super::super::Moment {
        purpose: super::super::Purpose::Reconciliation,
        now_ms: 0,
        lease_until_ms: 0,
    }
}

pub(crate) const DEPLOYMENTS: &str = "/client/v4/accounts/acct/workers/scripts/guide/deployments";

pub(crate) fn rules() -> (Rule, Rule) {
    (
        Rule {
            decision: "allow".into(),
            include: json!([{"email": {"email": "owner@example.org"}}]),
        },
        Rule {
            decision: "bypass".into(),
            include: json!([{"everyone": {}}]),
        },
    )
}
/// The site adapters' binding. Its API calls carry a placeholder authorization header, which the
/// audience's reading must never send.
pub(crate) fn binding(dir: &Path, site: &Service) -> R<Binding> {
    let (closed, open) = rules();
    let authorization = dir.join("api-authorization");
    fs::write(
        &authorization,
        "Authorization: Bearer placeholder-not-a-credential\n",
    )?;
    Ok(Binding {
        curl: pinned(&which("curl")?)?,
        tool: pinned(&fixtures().join("deploy-tool.py"))?,
        search_path: standins::search_path(),
        service: "lab-site".into(),
        scheme: "http".into(),
        api: format!("{}/client/v4", site.url()),
        account: "acct".into(),
        worker: "guide".into(),
        compatibility_date: "2026-11-01".into(),
        origin: site.url(),
        host: None,
        access: Access {
            app: "guide-app".into(),
            policy: "policy".into(),
            closed,
            open,
            closed_status: 302,
        },
        paths: BTreeMap::from([
            ("/".into(), "site/index.html".into()),
            ("/guide/".into(), "site/guide/index.html".into()),
        ]),
        redirects: vec![Redirect {
            path: "/old".into(),
            status: 301,
            location: "/guide/".into(),
        }],
        headers: vec![Header {
            path: "/".into(),
            name: "X-Frame-Options".into(),
            value: "DENY".into(),
        }],
        private: vec!["/_headers".into()],
        unknown: "/missing".into(),
        authorization: Some(authorization),
        token: None,
        evidence: dir.join("evidence"),
        scratch: dir.join("scratch"),
        timeout_seconds: 10,
    })
}
/// The sealed site files of a version, in key order.
pub(crate) fn site_files(dir: &Path, heading: &str) -> R<Vec<(Bytes, fs::File)>> {
    let files = [
        ("site/_headers", "/\n  X-Frame-Options: DENY\n".to_owned()),
        ("site/_redirects", "/old /guide/ 301\n".to_owned()),
        ("site/guide/index.html", "<p>Chapter one</p>\n".to_owned()),
        ("site/index.html", format!("<h1>{heading}</h1>\n")),
    ];
    files
        .into_iter()
        .map(|(key, body)| {
            let path = dir.join("sealed-site").join(heading).join(key);
            fs::create_dir_all(path.parent().ok_or("no directory")?)?;
            fs::write(&path, &body)?;
            Ok((
                Bytes::of(Key::parse(key)?, body.as_bytes()),
                fs::File::open(&path)?,
            ))
        })
        .collect()
}
/// A version activated by a third party, with the given tag.
pub(crate) fn activate(site: &Service, tag: &str) -> R<String> {
    let v = site.control(
        "/_control/version",
        &json!({"tag": tag, "message": "another party", "files": {"index.html": "PGgxPkd1aWRlIDE8L2gxPgo="}}),
    )?;
    let id = v
        .get("id")
        .and_then(Value::as_str)
        .ok_or("no id")?
        .to_owned();
    site.control(
        "/_control/activate",
        &json!({"version_id": id, "message": "another party"}),
    )?;
    Ok(id)
}
/// A version active before the round, carrying no tag.
pub(crate) fn prior(site: &Service) -> R<String> {
    activate(site, "")
}
fn deploy() -> Parameters {
    Parameters::Cloudflare(Params::Deploy(Unit {
        unit: "guide".into(),
    }))
}
fn access() -> Parameters {
    Parameters::Cloudflare(Params::Access(Unit {
        unit: "guide".into(),
    }))
}
/// A claim of `step`, on record in the round as the host keeps it.
fn claim(
    r: &mut RoundCapture,
    step: &str,
    (before, after): (Digest, Digest),
    sealed: &[(Bytes, fs::File)],
) -> R<Claim> {
    let c = claim_write(
        r,
        step,
        target("lab-site", step),
        Some(before),
        after,
        sealed.iter().map(|(b, _)| b.clone()).collect(),
    )?;
    if r.membership.steps.contains_key(step) {
        r.steps.entry(step.into()).or_default().claim = Some(c.clone());
    }
    Ok(c)
}
fn take(v: Vec<(Bytes, fs::File)>) -> Vec<fs::File> {
    v.into_iter().map(|(_, f)| f).collect()
}
/// What the host does with a write: read, send only on the frozen precondition, read again.
fn deliver(
    adapter: &dyn Adapter,
    r: &mut RoundCapture,
    params: &Parameters,
    claim: &Claim,
    mut files: Vec<fs::File>,
) -> R {
    match adapter.observe(r, params, claim, &moment())? {
        Readback::Before {
            state,
            proof,
            withheld: None,
        } if state == claim.intent.before && proof.byte_len > 0 => {}
        other => return Err(format!("precondition not shown: {other:?}").into()),
    }
    let sent = adapter.send(r, params, claim, &mut files)?;
    let Sent::Accepted { correlation } = sent else {
        return Err(format!("not accepted: {sent:?}").into());
    };
    // As the host does: the reading after the send sees the hand-over just made, and the round
    // keeps it.
    *r = handed(r, claim, Some(correlation), true);
    let Readback::Observed(o) = adapter.observe(r, params, claim, &moment())? else {
        return Err("the write is not shown".into());
    };
    assert_eq!(o.outcome, Outcome::Applied);
    o.check(claim)?;
    Ok(())
}
/// The round with the hand-over of `claim` as the host records it: with the identifier the
/// provider returned, acknowledged or (for an unsettled send) not.
fn handed(
    r: &RoundCapture,
    claim: &Claim,
    identifier: Option<String>,
    acknowledged: bool,
) -> RoundCapture {
    r.with_hand_over(
        claim,
        HandOver {
            attempt: claim.attempt,
            at_ms: claim.claimed_at_ms,
            acknowledged_at_ms: acknowledged.then_some(claim.claimed_at_ms),
            identifier,
            refused: false,
        },
    )
}
/// The write's intended state is shown, set by another write: correspondence.
fn corresponds(adapter: &dyn Adapter, r: &RoundCapture, params: &Parameters, claim: &Claim) -> R {
    let Readback::Observed(o) = adapter.observe(r, params, claim, &moment())? else {
        return Err("the intended state is not shown".into());
    };
    assert_eq!(o.outcome, Outcome::Correspondence);
    o.check(claim)?;
    Ok(())
}
/// The state a reading shows when it is not the write's intended state.
fn shows(
    adapter: &dyn Adapter,
    r: &RoundCapture,
    params: &Parameters,
    claim: &Claim,
) -> R<Option<Digest>> {
    match adapter.observe(r, params, claim, &moment())? {
        Readback::Before { state, .. } => Ok(state),
        Readback::Withheld { reason, .. } => Err(format!("withheld: {reason:?}").into()),
        Readback::Observed(o) => Err(format!(
            "read as the write's intended state ({:?}, {}), not as a state before it",
            o.outcome, o.correlation
        )
        .into()),
    }
}
/// A round with a deployment, its opening, and the two steps that compensate them.
fn site_round() -> R<RoundCapture> {
    let steps = ["deploy", "open", "close", "rollback", "redeploy"];
    let rows: Vec<_> = steps
        .iter()
        .map(|s| {
            let kind = if matches!(*s, "open" | "close") {
                "access.set"
            } else {
                "worker.deploy"
            };
            (*s, kind, Some(target("lab-site", s)))
        })
        .collect();
    standins::round(&rows)
}

/// A site with its prior version active and closed, the adapters registered, a round.
struct Lab {
    dir: tempfile::TempDir,
    site: Service,
    native: NativeActivities,
    earlier: String,
    r: RoundCapture,
}
impl Lab {
    fn new() -> R<Self> {
        Self::with(|_| {})
    }
    fn with(change: impl FnOnce(&mut Binding)) -> R<Self> {
        let dir = crate::native::release::private_tempdir()?;
        let site = Service::start("site.py", &dir.path().join("site"), &[])?;
        let mut native = NativeActivities::default();
        let mut b = binding(dir.path(), &site)?;
        change(&mut b);
        register(&mut native, b)?;
        let earlier = prior(&site)?;
        Ok(Self {
            dir,
            site,
            native,
            earlier,
            r: site_round()?,
        })
    }
    fn records(&self) -> std::path::PathBuf {
        self.dir.path().join("records")
    }
    /// Deploy `heading` while closed, then open: the new version's content identity.
    fn opened(&mut self, heading: &str) -> R<String> {
        let (closed, open) = rules();
        let files = site_files(self.dir.path(), heading)?;
        let refs: Vec<Bytes> = files.iter().map(|(b, _)| b.clone()).collect();
        let new = vec![(content(&refs)?, 100)];
        let old = vec![(version(&self.earlier), 100)];
        let c = claim(
            &mut self.r,
            "deploy",
            (state(&old, &closed), state(&new, &closed)),
            &files,
        )?;
        deliver(
            self.native.get("worker.deploy")?,
            &mut self.r,
            &deploy(),
            &c,
            take(files),
        )?;
        let opening = access_inputs(&self.records(), &open)?;
        let c = claim(
            &mut self.r,
            "open",
            (state(&new, &closed), state(&new, &open)),
            &opening,
        )?;
        deliver(
            self.native.get("access.set")?,
            &mut self.r,
            &access(),
            &c,
            take(opening),
        )?;
        Ok(content(&refs)?)
    }
}

#[test]
fn access_is_closed_before_the_recorded_version_returns() -> R {
    let mut lab = Lab::new()?;
    let (closed, open) = rules();
    let new = vec![(lab.opened("Guide 2")?, 100)];
    let old = vec![(version(&lab.earlier), 100)];
    // The same rule set by another write: correspondence, not authorship.
    let same = claim(
        &mut lab.r,
        "open-again",
        (state(&new, &closed), state(&new, &open)),
        &[],
    )?;
    corresponds(lab.native.get("access.set")?, &lab.r, &access(), &same)?;
    assert_eq!(
        lab.site.http("GET", "/", b"")?,
        (200, b"<h1>Guide 2</h1>\n".to_vec())
    );
    let deployments = lab.site.count("POST", DEPLOYMENTS);
    let deployer = lab.native.get("worker.deploy")?;

    // The reverse order: rolling back while open shows another state than the rollback's
    // precondition, so the host sends nothing; a precondition that asks for an open site is
    // refused by the adapter itself.
    let rollback = rollback_inputs(&lab.records(), &lab.earlier)?;
    let mut r = lab.r.clone();
    let c = claim(
        &mut r,
        "rollback",
        (state(&new, &closed), state(&old, &closed)),
        &rollback,
    )?;
    let found = shows(deployer, &r, &deploy(), &c)?;
    assert_eq!(found, Some(state(&new, &open)));
    assert_ne!(found, c.intent.before);
    let wrong = claim(
        &mut r,
        "rollback",
        (state(&new, &open), state(&old, &open)),
        &rollback,
    )?;
    let e = deployer
        .observe(&r, &deploy(), &wrong, &moment())
        .err()
        .ok_or("a deployment offered while open")?;
    assert!(e.contains("close access"), "{e}");
    assert_eq!(lab.site.count("POST", DEPLOYMENTS), deployments);

    // Compensation: close access first, then restore the recorded version.
    let closing = access_inputs(&lab.records(), &closed)?;
    let c = claim(
        &mut r,
        "close",
        (state(&new, &open), state(&new, &closed)),
        &closing,
    )?;
    deliver(
        lab.native.get("access.set")?,
        &mut r,
        &access(),
        &c,
        take(closing),
    )?;
    assert_eq!(lab.site.http("GET", "/", b"")?.0, 302);
    let c = claim(
        &mut r,
        "rollback",
        (state(&new, &closed), state(&old, &closed)),
        &rollback,
    )?;
    deliver(deployer, &mut r, &deploy(), &c, take(rollback))?;
    assert_eq!(lab.site.count("POST", DEPLOYMENTS), deployments + 1);

    // A rate-limit answer to an access change is the provider's refusal with its stated wait.
    lab.site
        .control("/_control/mode", &json!({"access": "429-once"}))?;
    let opening = access_inputs(&lab.records(), &open)?;
    let c = claim(
        &mut r,
        "open",
        (state(&old, &closed), state(&old, &open)),
        &opening,
    )?;
    match lab
        .native
        .get("access.set")?
        .send(&r, &access(), &c, &mut take(opening))?
    {
        Sent::Refused { proof, wait_ms } => {
            assert!(proof.byte_len > 0 && wait_ms > 0);
        }
        other => return Err(format!("{other:?}").into()),
    }
    assert_eq!(lab.site.http("GET", "/", b"")?.0, 302);
    println!(
        "ACCESS_BEFORE_ROLLBACK deploy=applied open=applied set_by_another_write=correspondence rollback_while_open=precondition_not_shown open_precondition=refused close=applied rollback=applied access_429=refused_with_wait"
    );
    Ok(())
}

#[test]
fn each_tool_invocation_needs_an_empty_unconfigured_directory() -> R {
    let dir = standins::clean_staging()?;
    super::Site::tool_directory(dir.path())?;
    for (name, reason) in [
        ("unexpected", "not empty"),
        ("wrangler.json", "would be read"),
    ] {
        let file = dir.path().join(name);
        fs::write(&file, b"{}")?;
        assert!(
            super::Site::tool_directory(dir.path())
                .err()
                .ok_or("accepted a dirty tool directory")?
                .contains(reason)
        );
        fs::remove_file(file)?;
    }
    Ok(())
}

#[test]
fn the_audience_reading_is_exact_and_carries_no_credential() -> R {
    let mut lab = Lab::new()?;
    let (closed, open) = rules();
    let new = vec![(lab.opened("Guide 2")?, 100)];
    let same = claim(
        &mut lab.r,
        "open-again",
        (state(&new, &closed), state(&new, &open)),
        &[],
    )?;
    let opener = lab.native.get("access.set")?;
    // The status alone, the body alone, and both: none is the open state.
    for mode in ["other-status", "wrong-body", "partial"] {
        lab.site
            .control("/_control/mode", &json!({"served": mode}))?;
        let e = opener
            .observe(&lab.r, &access(), &same, &moment())
            .err()
            .ok_or(format!("read the {mode} site as the open state"))?;
        assert!(e.contains("not the sealed state"), "{mode}: {e}");
    }
    // Both passes satisfy every bound status, body and required header. Only an
    // unbound response header differs; the two-pass comparison must catch it.
    lab.site
        .control("/_control/mode", &json!({"served":"changing-header"}))?;
    assert!(opener.observe(&lab.r, &access(), &same, &moment()).is_err());
    // An origin that serves two revisions in turn: the two passes disagree.
    lab.site
        .control("/_control/mode", &json!({"served": "alternate"}))?;
    let e = opener
        .observe(&lab.r, &access(), &same, &moment())
        .err()
        .ok_or("read two revisions as one")?;
    assert!(e.contains("two passes"), "{e}");
    lab.site
        .control("/_control/mode", &json!({"served": "normal"}))?;
    corresponds(opener, &lab.r, &access(), &same)?;
    let log = fs::read_to_string(lab.dir.path().join("site/requests.log"))?;
    let (mut api, mut audience) = ((0, 0), (0, 0));
    for line in log.lines() {
        let v: Value = serde_json::from_str(line)?;
        let path = v.get("path").and_then(Value::as_str).unwrap_or_default();
        let auth = v.get("auth") == Some(&json!(true));
        // The stand-in deployment tool's own requests (POST) carry no credential of the adapter.
        let by_tool = v.get("method") == Some(&json!("POST"));
        let counter = if path.starts_with("/client/") {
            if by_tool {
                continue;
            }
            &mut api
        } else if path.starts_with("/_control/") {
            continue;
        } else {
            &mut audience
        };
        counter.0 += 1;
        counter.1 += usize::from(auth);
    }
    assert!(api.0 > 0 && api.1 == api.0, "{api:?}");
    assert!(audience.0 > 0 && audience.1 == 0, "{audience:?}");
    println!(
        "AUDIENCE other_status=could_not_be_read wrong_body=could_not_be_read partial_content=could_not_be_read alternating_revisions=could_not_be_read exact=correspondence api_requests_with_credential={}/{} audience_requests_with_credential=0/{}",
        api.1, api.0, audience.0
    );
    Ok(())
}

#[test]
fn a_version_is_named_by_identifier_not_by_tag() -> R {
    let mut lab = Lab::new()?;
    let (closed, _) = rules();
    let files = site_files(lab.dir.path(), "Guide 2")?;
    let refs: Vec<Bytes> = files.iter().map(|(b, _)| b.clone()).collect();
    let new = vec![(content(&refs)?, 100)];
    let old = vec![(version(&lab.earlier), 100)];
    let deployer = lab.native.get("worker.deploy")?;
    let c = claim(
        &mut lab.r,
        "deploy",
        (state(&old, &closed), state(&new, &closed)),
        &files,
    )?;
    deliver(deployer, &mut lab.r, &deploy(), &c, take(files))?;

    // Another version with the same tag active: neither the precondition nor the intended state.
    let other = activate(&lab.site, &content(&refs)?)?;
    let found = shows(deployer, &lab.r, &deploy(), &c)?;
    assert_eq!(found, Some(state(&[(version(&other), 100)], &closed)));
    assert_ne!(found, c.intent.before);
    assert_ne!(found, Some(c.intent.after.clone()));

    // A deployment the provider accepts and does not apply reads as what the provider shows.
    let again = site_files(lab.dir.path(), "Guide 3")?;
    let refs: Vec<Bytes> = again.iter().map(|(b, _)| b.clone()).collect();
    let shown = vec![(version(&other), 100)];
    let c = claim(
        &mut lab.r,
        "redeploy",
        (
            state(&shown, &closed),
            state(&[(content(&refs)?, 100)], &closed),
        ),
        &again,
    )?;
    assert_eq!(shows(deployer, &lab.r, &deploy(), &c)?, c.intent.before);
    lab.site
        .control("/_control/mode", &json!({"deploy": "ack-not-applied-once"}))?;
    let sent = deployer.send(&lab.r, &deploy(), &c, &mut take(again))?;
    assert!(matches!(sent, Sent::Accepted { .. }), "{sent:?}");
    assert_eq!(shows(deployer, &lab.r, &deploy(), &c)?, c.intent.before);

    // A scratch directory with a project configuration of the deployment tool above it.
    let mut b = binding(lab.dir.path(), &lab.site)?;
    fs::create_dir_all(lab.dir.path().join("configured"))?;
    fs::write(
        lab.dir.path().join("configured/wrangler.toml"),
        "name = \"other\"\n",
    )?;
    b.scratch = lab.dir.path().join("configured/scratch");
    let e = register(&mut NativeActivities::default(), b)
        .err()
        .ok_or("registered")?;
    assert!(e.contains("would be read by the deployment tool"), "{e}");
    // An origin with user information, a fragment, or another scheme than the bound one.
    let port = lab.site.port;
    for (origin, says) in [
        (
            format!("http://operator@127.0.0.1:{port}"),
            "user information",
        ),
        (format!("http://127.0.0.1:{port}/#part"), "fragment"),
        (
            format!("https://127.0.0.1:{port}"),
            "does not use the bound scheme",
        ),
    ] {
        let mut b = binding(lab.dir.path(), &lab.site)?;
        b.origin = origin;
        let e = register(&mut NativeActivities::default(), b)
            .err()
            .ok_or("registered")?;
        assert!(e.contains(says), "{e}");
    }
    println!(
        "IDENTIFIER same_tag_other_version=neither_precondition_nor_intended accepted_not_applied=reads_as_shown tool_configuration_above_scratch=refused origin_with_user_information=refused origin_with_fragment=refused other_scheme=refused"
    );
    Ok(())
}

#[test]
fn an_activation_is_applied_only_when_this_send_made_it() -> R {
    let mut lab = Lab::new()?;
    let (closed, _) = rules();
    let files = site_files(lab.dir.path(), "Guide 2")?;
    let refs: Vec<Bytes> = files.iter().map(|(b, _)| b.clone()).collect();
    let new = vec![(content(&refs)?, 100)];
    let old = vec![(version(&lab.earlier), 100)];
    let deployer = lab.native.get("worker.deploy")?;
    // This send creates the version, but its activation is not applied; another party then
    // activates that same version: correspondence, not this send's activation.
    let c = claim(
        &mut lab.r,
        "deploy",
        (state(&old, &closed), state(&new, &closed)),
        &files,
    )?;
    assert_eq!(shows(deployer, &lab.r, &deploy(), &c)?, c.intent.before);
    lab.site
        .control("/_control/mode", &json!({"deploy": "ack-not-applied-once"}))?;
    let sent = deployer.send(&lab.r, &deploy(), &c, &mut take(files))?;
    let Sent::Accepted { correlation } = sent else {
        return Err(format!("not accepted: {sent:?}").into());
    };
    lab.r = handed(&lab.r, &c, Some(correlation), true);
    let created = lab.site.control("/_control/latest-version", &json!({}))?;
    let id = created
        .get("id")
        .and_then(Value::as_str)
        .ok_or("no version")?
        .to_owned();
    activate_again(&lab.site, &id)?;
    corresponds(deployer, &lab.r, &deploy(), &c)?;

    // A rollback accepted without a deployment identifier is never taken for a version it
    // created: when another party makes the prior version active, it corresponds.
    let rollback = rollback_inputs(&lab.records(), &lab.earlier)?;
    let rb = claim(
        &mut lab.r,
        "rollback",
        (state(&new, &closed), state(&old, &closed)),
        &rollback,
    )?;
    assert_eq!(shows(deployer, &lab.r, &deploy(), &rb)?, rb.intent.before);
    lab.site
        .control("/_control/mode", &json!({"deploy": "ack-no-id-once"}))?;
    let Sent::Accepted { correlation } =
        deployer.send(&lab.r, &deploy(), &rb, &mut take(rollback))?
    else {
        return Err("the rollback was not accepted".into());
    };
    assert_eq!(correlation, "rollback/unattributed");
    // The host keeps that acceptance on the step as an uncertain send.
    let mut held = super::super::cargo_adapter::observation(&rb, Outcome::Uncertain);
    held.correlation = correlation;
    lab.r.steps.entry("rollback".into()).or_default().observed = Some(held);
    assert_eq!(shows(deployer, &lab.r, &deploy(), &rb)?, rb.intent.before);
    activate_again(&lab.site, &lab.earlier)?;
    corresponds(deployer, &lab.r, &deploy(), &rb)?;
    println!(
        "ACTIVATION created_by_this_send_activated_by_another=correspondence rollback_without_deployment_identifier=rollback/unattributed,correspondence"
    );
    Ok(())
}
/// Another party makes the version `id` active.
fn activate_again(site: &Service, id: &str) -> R {
    site.control(
        "/_control/activate",
        &json!({"version_id": id, "message": "another party"}),
    )?;
    Ok(())
}

#[test]
fn a_content_path_without_a_sealed_file_is_a_binding_error() -> R {
    let mut lab = Lab::with(|b| {
        // The origin serves 200 and the right headers here, but the bound key is absent.
        b.paths.insert("/".into(), "site/extra.html".into());
    })?;
    let (closed, open) = rules();
    let files = site_files(lab.dir.path(), "Guide 2")?;
    let refs: Vec<Bytes> = files.iter().map(|(b, _)| b.clone()).collect();
    let new = vec![(content(&refs)?, 100)];
    let old = vec![(version(&lab.earlier), 100)];
    let c = claim(
        &mut lab.r,
        "deploy",
        (state(&old, &closed), state(&new, &closed)),
        &files,
    )?;
    deliver(
        lab.native.get("worker.deploy")?,
        &mut lab.r,
        &deploy(),
        &c,
        take(files),
    )?;
    let opening = access_inputs(&lab.records(), &open)?;
    let c = claim(
        &mut lab.r,
        "open",
        (state(&new, &closed), state(&new, &open)),
        &opening,
    )?;
    let opener = lab.native.get("access.set")?;
    let sent = opener.send(&lab.r, &access(), &c, &mut take(opening))?;
    assert!(matches!(sent, Sent::Accepted { .. }), "{sent:?}");
    let e = opener
        .observe(&lab.r, &access(), &c, &moment())
        .err()
        .ok_or("read without the sealed file")?;
    assert!(
        e.contains("site/extra.html") && e.contains("does not hold"),
        "{e}"
    );
    println!("BINDING content_path_without_sealed_file=binding_error_naming_the_path");
    Ok(())
}

/// An activation whose reply is lost after the upload created its version: the send is unsettled
/// and returns the version's identifier, which the round keeps with the hand-over. The old grounds
/// were this process's memory of the versions its own sends created; the new ones are the round's
/// record, and they decide the same while the process lives and also after a restart. Where the
/// round records no hand-over (a controller that stopped between the send and its record), both
/// name the version by its identifier: other content, never the intended state.
#[test]
fn an_unsettled_activation_keeps_the_version_it_created_across_a_restart() -> R {
    let mut lab = Lab::new()?;
    let (closed, _) = rules();
    let files = site_files(lab.dir.path(), "Guide 2")?;
    let refs: Vec<Bytes> = files.iter().map(|(b, _)| b.clone()).collect();
    let new = vec![(content(&refs)?, 100)];
    let old = vec![(version(&lab.earlier), 100)];
    let c = claim(
        &mut lab.r,
        "deploy",
        (state(&old, &closed), state(&new, &closed)),
        &files,
    )?;
    let deployer = lab.native.get("worker.deploy")?;
    assert_eq!(shows(deployer, &lab.r, &deploy(), &c)?, c.intent.before);
    lab.site
        .control("/_control/mode", &json!({"deploy": "lose-reply-once"}))?;
    let sent = deployer.send(&lab.r, &deploy(), &c, &mut take(files))?;
    let Sent::Unsettled { returned } = sent else {
        return Err(format!("not unsettled: {sent:?}").into());
    };
    let id = returned
        .strip_prefix("version/")
        .ok_or("the identifier names no version")?
        .to_owned();
    // Another party activates the version this send created.
    activate_again(&lab.site, &id)?;
    // No hand-over on record: the version is named by its identifier.
    assert_eq!(
        shows(deployer, &lab.r, &deploy(), &c)?,
        Some(state(&[(version(&id), 100)], &closed))
    );
    // The hand-over as the host records an unsettled send: the version is named by the content
    // this round's send created it with, and another party's activation corresponds.
    lab.r = handed(&lab.r, &c, Some(returned.clone()), false);
    corresponds(deployer, &lab.r, &deploy(), &c)?;
    // A restarted controller's new adapter knows only the round's record, and decides the same.
    let mut fresh = NativeActivities::default();
    register(&mut fresh, binding(lab.dir.path(), &lab.site)?)?;
    corresponds(fresh.get("worker.deploy")?, &lab.r, &deploy(), &c)?;
    println!("SITE unsettled={returned} restart=correspondence unrecorded=other_content");
    Ok(())
}
