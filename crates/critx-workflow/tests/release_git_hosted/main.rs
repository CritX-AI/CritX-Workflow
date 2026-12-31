//! The release adapters for Git, the hosted provider and OCI, composed for tests outside the
//! crate: real `git` against bare repositories in temporary directories, a `gh` stand-in that
//! answers from a scripted state, and the round's own journal (`critx-state`) settled by the train
//! host's own decision (`TrainHost::settle_claim`) over an in-memory ledger.
#![cfg(all(feature = "durable-release", unix))]
#![expect(
    clippy::unwrap_used,
    reason = "J-TEST: fixture setup and journal transitions are assertions in temporary directories"
)]

// The adapters as the crate declares them, with the targets module's items beside them.
pub use critx_workflow::native::release::targets::*;
mod targets {
    pub use critx_workflow::native::release::targets::*;
}
mod contract;
mod git_cases;
mod host;
mod hosted_cases;
mod support;

/// Every kind this composition registers declares its duplicate behaviour, and the kinds left
/// for later are not registered.
#[test]
fn registration_covers_the_implemented_kinds_only() {
    let lab = support::Lab::new();
    let env = lab.environment(None);
    let mut native = NativeActivities::default();
    git_adapter::register(&mut native, &env).unwrap();
    github_adapter::register(&mut native, &env, None).unwrap();
    let kinds: Vec<String> = native.identities().into_keys().collect();
    assert_eq!(
        kinds,
        [
            "ci.dispatch",
            "ci.observe",
            "git.push",
            "git.tag",
            "history.project",
            "history.replace",
            "history.scan",
            "hosted.release",
            "ref.delete",
            "transfer.create",
            "transfer.delete",
            "transfer.upload"
        ]
    );
    for (kind, registration) in native.identities() {
        let harmless = matches!(
            kind.as_str(),
            "history.project" | "history.scan" | "ci.observe"
        );
        assert_eq!(registration.duplicate_harmless, harmless, "{kind}");
    }
    for (kind, missing) in github_adapter::PENDING.iter().chain(oci_adapter::PENDING) {
        assert!(native.get(kind).is_err() && !missing.is_empty(), "{kind}");
        assert!(duplicate(kind).is_some(), "{kind}");
    }
    // A second registration of the same kind is refused.
    assert!(git_adapter::register(&mut native, &env).is_err());
    // The identity binds the transports: another program digest is another adapter.
    let mut other = env.binding.clone();
    other.programs.get_mut("git").unwrap().sha256 = "0".repeat(64);
    let other =
        std::sync::Arc::new(git_adapter::Environment::new(other, env.custody.clone()).unwrap());
    let mut second = NativeActivities::default();
    git_adapter::register(&mut second, &other).unwrap();
    assert_ne!(
        native.identities().get("git.push").unwrap().identity,
        second.identities().get("git.push").unwrap().identity
    );
}

#[test]
fn each_release_kind_declares_its_version_use() {
    use critx_state::release::{Operation::*, VersionUse::*};
    for (expected, kinds) in [
        (
            DoesNotSpend,
            &[
                "history.project",
                "history.scan",
                "build",
                "ci.observe",
                "lock.resolve",
                "release.verify",
                "git.push",
                "history.replace",
                "ref.delete",
                "repo.create",
                "visibility.set",
                "ci.dispatch",
                "worker.deploy",
                "access.set",
                "transfer.create",
                "transfer.upload",
                "transfer.delete",
            ][..],
        ),
        (Spends, &["git.tag", "crate.upload"]),
        (
            ByBoundOperation,
            &[
                "github.release",
                "asset.upload",
                "image.push",
                "hosted.release",
            ],
        ),
    ] {
        for kind in kinds {
            assert_eq!(
                registration(kind, critx_wire::Digest::from_bytes(b"binding"))
                    .unwrap()
                    .version_use,
                Some(expected),
                "{kind}"
            );
        }
    }
    assert_eq!(version_use("unknown"), None);
    for (op, spends) in [
        (UnpublishedDraft, false),
        (PublishedRelease, true),
        (DiscardableDraftAsset, false),
        (PublishedAsset, true),
        (WriteOnceAsset, true),
        (DigestOnlyImage, false),
        (VersionTaggedImage, true),
        (HostedPublication, true),
        (HostedRehearsal, false),
        (HostedDraft, false),
        (HostedWriteOnceAssets, true),
    ] {
        assert_eq!(op.spends(), spends, "{op:?}");
    }
}
