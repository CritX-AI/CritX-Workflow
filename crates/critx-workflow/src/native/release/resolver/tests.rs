use super::*;
use critx_state::{
    release::{Entry, Member, Membership, Operation, Revision, Target},
    runtime::ProviderIdentity,
};
use serde_json::json;
use std::collections::BTreeSet;

fn round() -> Result<RoundCapture> {
    let body = Bytes::of(Key::parse("fixture").map_err(err)?, b"fixture");
    let history = Digest::from_bytes(b"fixture");
    RoundCapture::first(Entry::Admission {
        membership: Some(Box::new(Membership {
            round: "round".into(),
            product: "atlas".into(),
            version: "1.4.0".into(),
            environment: "lab".into(),
            worker: "worker".into(),
            description: body.clone(),
            bindings: body.clone(),
            retirement_policy: None,
            follows: None,
            statements: BTreeMap::new(),
            registrations: BTreeMap::new(),
            steps: BTreeMap::new(),
            batches: BTreeMap::new(),
            probes: BTreeSet::new(),
            leases: BTreeMap::new(),
            provider: ProviderIdentity {
                implementation: "pg".into(),
                version: "1".into(),
                namespace: "lab".into(),
                binding: history.clone(),
            },
            history,
        })),
        revision: Revision {
            pins: body,
            parent: None,
            correction: None,
        },
    })
    .map_err(err)
}

fn member(operation: Operation, coordinate: &str) -> Member {
    Member {
        kind: operation.kind().into(),
        version_use: Some(operation.version_use()),
        operation: Some(operation),
        needs: BTreeSet::new(),
        target: Some(Target {
            service: "git".into(),
            coordinate: coordinate.into(),
            authority: "owner".into(),
            audience: "local".into(),
        }),
    }
}

fn sealed(key: &str, value: &impl Serialize) -> Result<(Bytes, Vec<u8>)> {
    let raw = canonical_json_bytes(value).map_err(err)?;
    Ok((Bytes::of(Key::parse(key).map_err(err)?, &raw), raw))
}

#[test]
fn hosted_inventory_must_match_the_frozen_operation() -> Result<()> {
    let r = round()?;
    let commit = "1".repeat(40);
    for publishes in [false, true] {
        let mut children = vec![
            json!({"id":"release-draft","kind":"release-draft","tag":"v1.4.0","title":"Atlas","notes":""}),
            json!({"id":"asset:atlas.tar","kind":"release-asset","file":"atlas.tar"}),
        ];
        if publishes {
            children.push(json!({"id":"release-publish","kind":"release-publish"}));
        }
        let inventory = sealed(
            "inventory.json",
            &json!({
                "format":"regen.release-inventory/1","repository":"lab/atlas","version":"1.4.0",
                "commit":commit, "children":children,
                "files":[{"key":"atlas.tar","length":1,"sha256":"2".repeat(64)}]
            }),
        )?;
        let hosted = Hosted {
            format: github_adapter::HOSTED_FORMAT.into(),
            repository: "lab/atlas".into(),
            workflow_sha256: "3".repeat(64),
            commit: commit.clone(),
            inventory_sha256: inventory.0.sha256.as_str().into(),
            expires: "2027-01-01T00:00:00Z".into(),
            transfer: "transfer-atlas".into(),
            registry: None,
        };
        let files = [sealed("publication.json", &hosted)?, inventory];
        for operation in [
            Operation::HostedDraft,
            Operation::HostedPublication,
            Operation::HostedRehearsal,
        ] {
            let accepted =
                operation != Operation::HostedRehearsal && operation.spends() == publishes;
            let m = member(operation, "v1.4.0");
            let result = Composed::launch_states(&m, &r, m.target.as_ref(), &files);
            if accepted {
                result?;
            } else {
                assert_eq!(
                    result,
                    Err(
                        "the sealed publication inventory does not match the enrolled operation"
                            .into()
                    )
                );
            }
        }
    }
    Ok(())
}

#[test]
fn dispatch_must_match_the_enrolled_workflow_repository_and_rehearsal_inputs() -> Result<()> {
    let r = round()?;
    let dir = tempfile::tempdir().map_err(err)?;
    let root = dir.path();
    let git = Environment::new(
        git_adapter::Binding {
            format: git_adapter::BINDING_FORMAT.into(),
            programs: BTreeMap::new(),
            hosts: BTreeMap::from([(
                "git".into(),
                git_adapter::Host {
                    host: "github.example".into(),
                    repository: "lab/atlas".into(),
                    git: String::new(),
                },
            )]),
            sources: BTreeMap::new(),
            scratch: root.join("scratch"),
            evidence: root.join("evidence"),
        },
        Arc::new(git_adapter::Directory(root.join("custody"))),
    )?;
    let checks = ".github/workflows/check.yml";
    let mut d = CiDispatch {
        format: github_adapter::CI_DISPATCH_FORMAT.into(),
        repository: "lab/atlas".into(),
        workflow: checks.into(),
        workflow_sha256: "2".repeat(64),
        reference: "ci/all/atlas".into(),
        commit: "1".repeat(40),
        inputs: BTreeMap::new(),
        occurrence: None,
    };
    let resolve =
        |m, d: &CiDispatch| Composed::dispatch_states(&git, &r, m, &[sealed("dispatch.json", d)?]);
    let m = member(Operation::ChecksWorkflow(checks.into()), "checks");
    resolve(&m, &d)?;
    let mut other = d.clone();
    other.workflow = ".github/workflows/other.yml".into();
    let mismatch = "the judged dispatch differs from its enrolled workflow and repository";
    assert!(matches!(resolve(&m, &other), Err(message) if message.starts_with(mismatch)));
    other.workflow.clone_from(&d.workflow);
    other.repository = "lab/other".into();
    assert!(matches!(resolve(&m, &other), Err(message) if message.starts_with(mismatch)));

    let m = member(Operation::HostedRehearsal, "v1.4.0");
    d.workflow = github_adapter::WORKFLOW.into();
    d.inputs = BTreeMap::from([
        ("mode".into(), "rehearse".into()),
        ("version".into(), "1.4.0".into()),
    ]);
    resolve(&m, &d)?;
    for (key, value) in [("mode", "publish"), ("version", "1.4.1"), ("extra", "true")] {
        let mut other = d.clone();
        other.inputs.insert(key.into(), value.into());
        assert!(matches!(resolve(&m, &other), Err(message) if message.contains("mode=rehearse")));
    }
    Ok(())
}
