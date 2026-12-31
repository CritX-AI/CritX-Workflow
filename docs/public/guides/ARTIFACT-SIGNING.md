# Sign and authenticate produced Workflow artifacts

Use `artifact-sign` after producing a review, report, source packet, or distribution to create a fresh `critx-signed-release/1` bundle containing the selected original bytes, detached CMS signatures, and an authenticated manifest. `artifact-verify` authenticates that bundle against independently selected certificate trust and signer pins without executing or extracting payloads. Workflow's `release_signing` module calls OpenSSL for CMS and uses `regen-core` for artifact bindings and cancellation, without requiring `regen-build`.

## Prerequisites and scope

The default native product includes the `artifact-signing` feature; library consumers can select it independently, and an explicit CLI build uses:

```sh
cargo build --locked -p critx-workflow --no-default-features --features cli,artifact-signing
```

Add `review` to that feature list for the review studio; the minimal `--no-default-features --features cli` and `--no-default-features --features mcp` builds omit signing. Enabling signing leaves the optional native execution provider disabled and neither enrolls an identity nor obtains credentials.

The native POSIX-custody implementation requires its Linux descriptor backend; other targets refuse rather than substitute weaker custody, and the release owner records native qualification separately. Supply an absolute OpenSSL **3.5 or newer** executable, an explicit PEM trust-root file, and the expected signer's DER-certificate SHA-256 through a separately trusted channel. Signing additionally requires explicit certificate and private-key PEM files, plus an optional intermediate chain and owner-private password file. Private credential files and native path components must satisfy Workflow's ownership and no-follow checks, with an existing output parent and an absent bundle leaf. The CLI performs no trust installation, `PATH` or default-CA discovery, key search, dotenv loading, interactive password prompt, or automatic login; Windows credential stores/Authenticode and Apple keychains/notarization are outside this mechanism.

`--product` and `--version` declare the produced subject while the Workflow receipt separately identifies the tool and its package version. `--source-binding NAME=LOWERCASE_SHA256` records public source and profile byte pins without proving build provenance. Bundle artifact names are portable leaf names rather than output paths; select every intended artifact explicitly with `--artifact NAME=ABS_PATH` because unselected siblings stay outside the bundle. Verification requires the complete expected artifact mapping, public source pins, and exact `--intent`, matching the signed manifest with zero missing or extra entries. Recipient paths may point to received bundle payloads, which are captured as untrusted bytes and authenticated before returning; `--allow-test-only` records recipient consent alongside the exact signed intent declaration.

## Sign a saved review

In the JSON heading project from [getting started](https://critx.ai/workflow/getting-started/), `critx-workflow review heading` returns the relative key of the saved `critx.review/1` record in `result.review.key`. Set `$REVIEW` to its absolute path; signing authenticates the review bytes without validating its judgments.

In a separate local signing phase, select operator-owned paths explicitly: `$WORK` is the absolute source root, `$SIGNING` is an absolute private directory holding your **test-only** certificate material, `$OPENSSL` is your absolute OpenSSL 3.5+ executable, `$SIGNER_DER_SHA256` is the independently supplied 64-character lowercase DER-certificate pin, and `$SOURCE_SHA256` is the 64-character lowercase SHA-256 of the exact `subject.json` bytes from your source-capture procedure. Set these shell variables explicitly because the CLI reads neither ambient environment conventions nor a project `.env`.

```sh
critx-workflow artifact-sign \
  --openssl "$OPENSSL" --roots "$SIGNING/roots.pem" \
  --signer-sha256 "$SIGNER_DER_SHA256" \
  --certificate "$SIGNING/signer.pem" --private-key "$SIGNING/key.pem" \
  --password-file "$SIGNING/password" \
  --product output-handling-review --version 1.0.0 --intent test-only \
  --source-binding "selected-source=$SOURCE_SHA256" \
  --artifact "review.json=$REVIEW" \
  "$WORK/signed-review"

critx-workflow artifact-verify \
  --openssl "$OPENSSL" --roots "$SIGNING/roots.pem" \
  --signer-sha256 "$SIGNER_DER_SHA256" \
  --product output-handling-review --version 1.0.0 --intent test-only --allow-test-only \
  --source-binding "selected-source=$SOURCE_SHA256" \
  --artifact "review.json=$WORK/signed-review/review.json" \
  "$WORK/signed-review"
```

Omit `--password-file` only for an explicitly supplied unencrypted private key, and pass `--chain ABS_PEM` when intermediates are required. Recipients obtain trust roots and the expected signer pin independently rather than from an untrusted bundle or its receipt. `artifact-sign` uses the file-key CMS path and refuses production intent; recipients refuse a test-only bundle unless `--allow-test-only` is passed, and passing verification confers no publication authority.

## What verification establishes

The shared wire format binds product, version, test intent, public source bindings, the exact artifact population, and the fixed signature policy. Native validation checks current certificate validity, strict code-signing purpose, security level 2, detached binary SHA-256 CMS/CAdES signer-certificate binding, and the explicit DER signer pin. The manifest is authenticated before its JSON is parsed; malformed, duplicate-key, unexpected-entry, and trailing-CMS inputs refuse.

Supply repeatable `--crls ABS_PEM` for explicit CRL-only revocation inputs, which cannot add trust roots. Without CRLs, revocation is reported as not checked with no implicit live OCSP lookup or trusted timestamp; a passing verification today makes no promise after certificate expiry or revocation-policy changes.

Native descriptor-relative capture rejects symlink indirection, bounds credential, artifact, and subprocess captures, and enforces finite deadlines with cancellation and child cleanup. Publication is exclusive and no-clobber so failures neither overwrite an existing bundle nor fall back to unsigned output, and signing invokes no build, review, artifact, or deployment command.

Retain the emitted receipt as a recorded observation with its exact byte bindings. Certificate authentication identifies the signing certificate and signed bytes without establishing observation truth, reviewer independence, review completion, claim validity, domain acceptance, or publication authority; the domain owner and external-action authorities retain their separate decisions.

## Rust consumers

The public `critx_workflow::signing` module exposes Workflow-owned entrypoints and types from `release_signing` and `regen-core`. Pass borrowed original `ArtifactStorage` bindings with their exact bytes, host-only signer and trust configuration, explicit product, version, source bindings, test intent, limits, and a cancellation token; a modified artifact refuses before signing, and callers must never relabel new bytes with an old binding. Signer options cannot be deserialized from artifacts, and ordinary MCP tools, review inputs, and rendering APIs expose no route to select key paths or request signing.

`sign_artifacts(inputs, identity, output, signer, limits, cancel)` and `verify_artifacts(bundle, inputs, identity, trust, limits, cancel)` return a serializable Workflow `SigningReceipt` or a `SigningError`. The receipt's `tool` field stays separate from `result.manifest`'s authenticated product identity and carries no signed publisher assertion; `result` preserves the native manifest, trust-root and CRL byte pins, signature status, and honest revocation scope while excluding key paths and private material.

The module exposes these types for direct composition:

| Type | Explicit inputs |
| --- | --- |
| `ArtifactInput<'a>` | Public `name`, borrowed original `binding: &ArtifactStorage`, `bytes: &[u8]` |
| `ReleaseIdentity<'a>` | `product`, semantic `version`, borrowed `source_bindings: &BTreeMap<String, String>`, exact `test_only` |
| `TrustOptions` | Absolute `openssl`, `trust_roots`, independent raw-hex `signer_sha256`, `crls`, recipient `allow_test_only` |
| `SignerOptions` | `trust`, absolute `certificate`, owner-private `private_key`, optional `password_file` and `chain` |
| `Limits` | `artifact_bytes`, `total_bytes`, `metadata_bytes`, `signature_bytes`, finite whole-native-operation `operation_timeout` |
| `Cancellation` | Caller implementation of `is_cancelled()`; `NeverCancel` is available when cancellation is not selected |

For an existing produced HTML binding and bytes, the complete signing call is:

```rust
use std::{collections::BTreeMap, path::Path};
use critx_workflow::signing::{
    ArtifactInput, ArtifactStorage, Cancellation, Limits, ReleaseIdentity,
    SignerOptions, SigningError, SigningReceipt, sign_artifacts,
};

fn sign_produced_review(
    binding: &ArtifactStorage,
    html: &[u8],
    source_bindings: &BTreeMap<String, String>,
    output: &Path,
    signer: &SignerOptions,
    cancel: &dyn Cancellation,
) -> Result<SigningReceipt, SigningError> {
    let inputs = [ArtifactInput { name: "review.html", binding, bytes: html }];
    let identity = ReleaseIdentity {
        product: "workflow-review", version: "1.0.0", source_bindings, test_only: true,
    };
    sign_artifacts(&inputs, &identity, output, signer, &Limits::default(), cancel)
}
```

For verification, pass the same full requested mapping and identity to
`verify_artifacts`, together with independently selected `TrustOptions`. For a
test-only identity, explicitly set `allow_test_only: true` as well.
`capture_file(path, max_bytes, cancel)` exposes bounded no-follow
capture for explicitly selected native files; the CLI uses it to construct
byte-bound `application/octet-stream` artifact inputs. Rendering and its original
typed metadata remain separate from that post-production file capture.

## Qualification

Public-consumer tests exercise produced review bytes, explicit trust and test intent, authentication, tampering refusal, and preservation of existing output. The native cryptographic fixture test is opt-in and requires an explicit test OpenSSL executable, failing when prerequisites are absent rather than fabricating signature success. Native and cross-language interoperability checks run separately under operator control; this guide specifies the API contract without asserting that those checks have been run.

To run the opt-in CLI test, supply a fresh private test-only fixture directory holding `signer.pem`, unencrypted owner-private `key.pem`, `roots.pem`, and unrelated `other-root.pem`, alongside an independent `CRITX_TEST_SIGNER_SHA256` DER pin:

```sh
CRITX_TEST_OPENSSL="$OPENSSL" \
CRITX_TEST_SIGNING_FIXTURE="$TEST_FIXTURES" \
CRITX_TEST_SIGNER_SHA256="$SIGNER_DER_SHA256" \
  cargo test --locked -p critx-workflow --test artifact_signing \
  native_cli_signs_real_review_and_refuses_tampering_or_untrusted_bytes -- --ignored
```

Without these explicit prerequisites the selected test fails, and ordinary test runs report it as ignored rather than cryptographic evidence; never supply production credentials to this test.
