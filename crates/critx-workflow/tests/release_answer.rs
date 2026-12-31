//! The call that records an owner's answer, reached from outside the crate as a recorder reaches it.
//! On a fresh enrollment it can only be refused: no round is started from outside.
#![cfg(all(feature = "durable-release", unix))]

use critx_state::release::Sheet;
use critx_wire::{Bytes, Digest, Key, RecordRef};
use critx_workflow::native::release::{OperatorOptions, ReleaseHost, train_host::Code};
use std::{collections::BTreeMap, path::PathBuf};

type Outcome = Result<(), Box<dyn std::error::Error>>;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires a fresh private PostgreSQL database and its URL file"]
async fn record_answer_from_outside_refuses_a_missing_round_and_an_invalid_name() -> Outcome {
    let url: PathBuf = std::env::var_os("CRITX_DUROXIDE_TEST_PG_URL_FILE")
        .ok_or("set CRITX_DUROXIDE_TEST_PG_URL_FILE to a private PostgreSQL URL file")?
        .into();
    let dir = tempfile::tempdir_in(std::env::temp_dir().canonicalize()?)?;
    let options = || OperatorOptions {
        root: dir.path().join("state"),
        credential_file: url.clone(),
    };
    let now = u64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_millis(),
    )?;
    ReleaseHost::bootstrap(options(), dir.path().join("local-target"), now + 600_000).await?;
    let host = ReleaseHost::open_train(&options()).await?;
    let decision = Bytes::of(Key::parse("decision")?, b"decision");
    let sheet = Sheet {
        round: "atlas-14".into(),
        head: Digest::from_bytes(b"head shown with sheet 7"),
        number: 7,
        decision: RecordRef {
            key: decision.key,
            byte_len: decision.byte_len,
            sha256: decision.sha256,
            format: "critx.decision/1".into(),
        },
        rows: BTreeMap::new(),
    };
    let head = sheet.head.clone();
    let missing = host
        .train()
        .record_answer("atlas-14", &head, sheet.clone(), "{}".into())
        .await
        .err()
        .ok_or("an answer was recorded for a round that was never started")?;
    assert_eq!(missing.code, Code::RoundMissing);
    let invalid = host
        .train()
        .record_answer("atlas/14", &head, sheet, "{}".into())
        .await
        .err()
        .ok_or("an answer was recorded under an invalid round name")?;
    assert_eq!(invalid.code, Code::InvalidInput);
    println!(
        "OUTSIDE round_missing={:?} invalid_input={:?}",
        missing.code, invalid.code
    );
    host.shutdown().await?;
    Ok(())
}
