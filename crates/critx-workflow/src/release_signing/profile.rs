// SPDX-License-Identifier: Apache-2.0
//! `regen.signer-profile/1`: one public file that names a signer's public material by exact bytes.
//!
//! A profile replaces the separate public signer flags of `artifact-sign` and `artifact-verify`
//! (fingerprint and public key, or certificate, chain, trust roots and signer digest). It never
//! names where a private key lives: GnuPG homes, PKCS#11 URIs, provider paths and hardware
//! identifiers stay on the signer's side and are refused here.
use super::{Cancellation, KIND_CMS, KIND_OPENPGP, Result, SigningError};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    path::{Component, Path, PathBuf},
};

pub const FORMAT_SIGNER_PROFILE: &str = "regen.signer-profile/1";
/// A profile is small; its named public files are bounded like other signing metadata.
pub const PROFILE_BYTES: u64 = 64 * 1024;
const FILE_BYTES: u64 = 1024 * 1024;
const HARDWARE: &str = "signer profile must not carry a hardware identifier (a serial, a PKCS#11 URI, a reader, card or device identifier); keep those in the private signer-side record";

/// One public file next to the profile, named by a plain relative path and pinned by its exact bytes.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct FilePin {
    pub file: String,
    pub sha256: String,
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct OpenPgpProfile {
    /// Full fingerprint of the signing key, uppercase hexadecimal without spaces.
    pub fingerprint: String,
    /// The armored public key exactly as exported (`gpg --armor --export FINGERPRINT`).
    pub public_key: FilePin,
    pub algorithm: String,
    /// `sign`, optionally `certify`.
    pub capabilities: Vec<String>,
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CmsProfile {
    /// PEM code-signing leaf certificate.
    pub certificate: FilePin,
    /// Zero or one PEM file of untrusted intermediates (one file may hold several certificates).
    pub chain: Vec<FilePin>,
    /// Exactly one PEM file of trust roots (one file may hold several certificates).
    pub trust_roots: Vec<FilePin>,
    /// SHA-256 of the leaf certificate's DER encoding.
    pub signer_sha256: String,
    /// SHA-256 of the leaf's DER SubjectPublicKeyInfo.
    pub spki_sha256: String,
    pub pin_policy: String,
    /// Whether a device attestation of the key was verified at enrollment (signer-side statement).
    pub attested: bool,
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SignerProfile {
    pub format: String,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub product: Option<String>,
    /// Which key slot the touch policy describes: `openpgp-sig`, `piv-9a`, `piv-9c`, `piv-9d` or `piv-9e`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slot: Option<String>,
    /// The operator's recorded choice for that slot on every copy.
    pub touch_policy: String,
    /// Plain-language custody statement; never an identifier.
    pub custody: String,
    /// Tokens holding the same key. Copies count as one signer.
    pub copies: u32,
    pub created: String,
    pub expires: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub openpgp: Option<OpenPgpProfile>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cms: Option<CmsProfile>,
}
/// A checked profile with the absolute paths of its files, each already compared with its pin.
#[derive(Debug)]
pub struct LoadedProfile {
    pub profile: SignerProfile,
    /// SHA-256 of the profile file's exact bytes.
    pub sha256: String,
    pub created: u64,
    pub expires: u64,
    pub public_key: Option<PathBuf>,
    pub certificate: Option<PathBuf>,
    pub chain: Option<PathBuf>,
    pub trust_roots: Option<PathBuf>,
}

/// Exactly `YYYY-MM-DDTHH:MM:SSZ`, UTC, as Unix seconds; no other spelling.
pub fn utc_seconds(text: &str) -> Option<u64> {
    let b = text.as_bytes();
    if b.len() != 20
        || [
            (4, b'-'),
            (7, b'-'),
            (10, b'T'),
            (13, b':'),
            (16, b':'),
            (19, b'Z'),
        ]
        .iter()
        .any(|(i, c)| b[*i] != *c)
    {
        return None;
    }
    let number = |from: usize, to: usize| {
        text.get(from..to)
            .filter(|v| v.bytes().all(|c| c.is_ascii_digit()))
            .and_then(|v| v.parse::<u64>().ok())
    };
    let (y, m, d, h, mi, s) = (
        number(0, 4)?,
        number(5, 7)?,
        number(8, 10)?,
        number(11, 13)?,
        number(14, 16)?,
        number(17, 19)?,
    );
    let leap = y % 4 == 0 && (y % 100 != 0 || y % 400 == 0);
    let days = [
        31,
        if leap { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    if y < 1970
        || !(1..=12).contains(&m)
        || d == 0
        || d > days[m as usize - 1]
        || h > 23
        || mi > 59
        || s > 59
    {
        return None;
    }
    let (y, m) = if m <= 2 { (y - 1, m + 9) } else { (y, m - 3) };
    let (era, year) = (y / 400, y % 400);
    let day = era * 146097 + year * 365 + year / 4 - year / 100 + (153 * m + 2) / 5 + d - 1;
    Some((day - 719468) * 86400 + h * 3600 + mi * 60 + s)
}

/// Field names and values that would identify hardware. Checked before the closed shape so the
/// refusal says why, not merely that a field is unknown.
///
/// Every free-text value (custody, product, file names, algorithm, slot and the other short
/// names) is compared after removing whitespace, dashes and underscores, so
/// `YubiKey serial 1234 5678` or `yk-1234-5678` still show their digit run. Digests, fingerprints and times are exempt: their
/// shape is fixed by the schema and they are long hexadecimal or digit strings by design.
fn hardware_identifier(value: &serde_json::Value) -> bool {
    hardware_value(None, value)
}
fn hardware_value(key: Option<&str>, value: &serde_json::Value) -> bool {
    const WORDS: [&str; 10] = [
        "serial", "pkcs11", "uri", "reader", "aid", "device", "usb", "hardware", "yubikey", "token",
    ];
    const EXEMPT: [&str; 6] = [
        "sha256",
        "signer_sha256",
        "spki_sha256",
        "fingerprint",
        "created",
        "expires",
    ];
    match value {
        serde_json::Value::Object(map) => map.iter().any(|(key, value)| {
            key.to_ascii_lowercase()
                .split(|c: char| !c.is_ascii_alphanumeric())
                .any(|word| WORDS.contains(&word))
                || hardware_value(Some(key), value)
        }),
        serde_json::Value::Array(items) => items.iter().any(|item| hardware_value(key, item)),
        serde_json::Value::String(text) if !key.is_some_and(|key| EXEMPT.contains(&key)) => {
            let squeezed: String = text
                .chars()
                .filter(|c| {
                    !(c.is_whitespace()
                        || matches!(c, '-' | '_' | '\u{2010}'..='\u{2015}' | '\u{2212}'))
                })
                .flat_map(char::to_lowercase)
                .collect();
            // A PKCS#11 URI, an OpenPGP card application identifier (D2 76 00 01 24 01 …), or a
            // run of six or more digits, which is how serial numbers look.
            squeezed.contains("pkcs11:") || squeezed.contains("d2760001240") || digit_run(&squeezed)
        }
        _ => false,
    }
}
/// A run of six or more digits.
fn digit_run(text: &str) -> bool {
    text.as_bytes()
        .split(|b| !b.is_ascii_digit())
        .any(|run| run.len() >= 6)
}
fn relative(file: &str) -> bool {
    let path = Path::new(file);
    !file.is_empty()
        && file.len() <= 255
        && !file.ends_with('/')
        && file
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-/".contains(&b))
        && path.components().all(|c| matches!(c, Component::Normal(_)))
}
fn token(text: &str, max: usize) -> bool {
    !text.is_empty()
        && text.len() <= max
        && text.as_bytes()[0].is_ascii_alphanumeric()
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}
fn require(ok: bool, message: &'static str) -> Result<()> {
    if ok {
        Ok(())
    } else {
        Err(SigningError(message))
    }
}

/// The shape rules that need no file: closed fields, exact kinds, digests, times and paths.
pub fn check_profile(profile: &SignerProfile) -> Result<(u64, u64)> {
    require(
        profile.format == FORMAT_SIGNER_PROFILE,
        "signer profile format must be regen.signer-profile/1",
    )?;
    require(
        profile.product.as_deref().is_none_or(|p| token(p, 160)),
        "signer profile product must be a plain product name",
    )?;
    require(
        ["off", "on", "cached", "fixed", "cached-fixed"].contains(&profile.touch_policy.as_str()),
        "signer profile touch_policy must be off, on, cached, fixed or cached-fixed",
    )?;
    require(
        !profile.custody.trim().is_empty()
            && profile.custody.len() <= 512
            && !profile.custody.chars().any(char::is_control),
        "signer profile custody must be one plain statement of at most 512 bytes",
    )?;
    require(
        !serde_json::to_value(profile).is_ok_and(|value| hardware_identifier(&value)),
        HARDWARE,
    )?;
    require(
        (1..=8).contains(&profile.copies),
        "signer profile copies must be 1..8 tokens holding the same key",
    )?;
    let created = utc_seconds(&profile.created).ok_or(SigningError(
        "signer profile created must be UTC as YYYY-MM-DDTHH:MM:SSZ",
    ))?;
    let expires = utc_seconds(&profile.expires).ok_or(SigningError(
        "signer profile expires must be UTC as YYYY-MM-DDTHH:MM:SSZ",
    ))?;
    require(
        created < expires,
        "signer profile expires must be after created",
    )?;
    let mut files = BTreeSet::new();
    let mut pin = |pin: &FilePin| -> Result<()> {
        require(
            relative(&pin.file),
            "signer profile files must be plain relative paths below the profile's directory",
        )?;
        require(
            regen_core::valid_digest(&pin.sha256),
            "signer profile file digests must be lowercase SHA-256",
        )?;
        require(
            files.insert(pin.file.clone()),
            "signer profile names one file twice",
        )
    };
    match (profile.kind.as_str(), &profile.openpgp, &profile.cms) {
        (KIND_OPENPGP, Some(openpgp), None) => {
            require(
                profile.slot.as_deref().is_none_or(|s| s == "openpgp-sig"),
                "an OpenPGP signer profile's slot is openpgp-sig",
            )?;
            require(
                openpgp.fingerprint.len() == 40 || openpgp.fingerprint.len() == 64,
                "signer profile fingerprint must be 40 or 64 uppercase hexadecimal characters",
            )?;
            require(
                super::valid_openpgp_fingerprint(&openpgp.fingerprint),
                "signer profile fingerprint must be 40 or 64 uppercase hexadecimal characters",
            )?;
            require(
                token(&openpgp.algorithm, 32),
                "signer profile algorithm must be a short plain name such as ed25519",
            )?;
            let capabilities: BTreeSet<&str> =
                openpgp.capabilities.iter().map(String::as_str).collect();
            require(
                capabilities.len() == openpgp.capabilities.len()
                    && capabilities.contains("sign")
                    && capabilities.iter().all(|c| ["sign", "certify"].contains(c)),
                "signer profile capabilities must include sign and may add certify",
            )?;
            pin(&openpgp.public_key)?;
        }
        (KIND_CMS, None, Some(cms)) => {
            require(
                profile
                    .slot
                    .as_deref()
                    .is_none_or(|s| ["piv-9a", "piv-9c", "piv-9d", "piv-9e"].contains(&s)),
                "a CMS signer profile's slot is piv-9a, piv-9c, piv-9d or piv-9e",
            )?;
            require(
                regen_core::valid_digest(&cms.signer_sha256)
                    && regen_core::valid_digest(&cms.spki_sha256),
                "signer profile signer_sha256 and spki_sha256 must be lowercase SHA-256",
            )?;
            require(
                [
                    "default",
                    "never",
                    "once",
                    "always",
                    "match-once",
                    "match-always",
                ]
                .contains(&cms.pin_policy.as_str()),
                "signer profile pin_policy must be default, never, once, always, match-once or match-always",
            )?;
            require(
                cms.trust_roots.len() == 1,
                "signer profile names exactly one trust-roots PEM file (it may hold several roots)",
            )?;
            require(
                cms.chain.len() <= 1,
                "signer profile names at most one chain PEM file (it may hold several intermediates)",
            )?;
            pin(&cms.certificate)?;
            for entry in cms.chain.iter().chain(&cms.trust_roots) {
                pin(entry)?;
            }
        }
        (KIND_OPENPGP | KIND_CMS, _, _) => {
            return Err(SigningError(
                "signer profile carries exactly the object of its kind: openpgp or cms",
            ));
        }
        _ => return Err(SigningError("signer profile kind must be openpgp or cms")),
    }
    Ok((created, expires))
}

/// Parse profile bytes: hardware identifiers first, then the closed shape and its rules.
pub fn parse_profile(bytes: &[u8]) -> Result<(SignerProfile, u64, u64)> {
    let value: serde_json::Value = serde_json::from_slice(bytes)
        .map_err(|_| SigningError("signer profile is not one JSON object"))?;
    require(value.is_object(), "signer profile is not one JSON object")?;
    require(!hardware_identifier(&value), HARDWARE)?;
    // From the bytes, not the value: a duplicated field is refused rather than silently resolved.
    let profile: SignerProfile = serde_json::from_slice(bytes).map_err(|_| {
        SigningError("signer profile has missing, unknown, duplicated or mistyped fields")
    })?;
    let (created, expires) = check_profile(&profile)?;
    Ok((profile, created, expires))
}

fn base64(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    let (mut acc, mut bits, mut padding) = (0u32, 0u32, 0usize);
    for b in text.bytes().filter(|b| !b.is_ascii_whitespace()) {
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => {
                padding += 1;
                continue;
            }
            _ => return None,
        };
        if padding > 0 {
            return None;
        }
        acc = (acc << 6) | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    (padding <= 2).then_some(out)
}
/// The DER bodies of every `label` PEM block.
fn pem(text: &str, label: &str) -> Option<Vec<Vec<u8>>> {
    let (begin, end) = (
        format!("-----BEGIN {label}-----"),
        format!("-----END {label}-----"),
    );
    let mut found = Vec::new();
    let mut rest = text;
    while let Some(at) = rest.find(&begin) {
        let body = &rest[at + begin.len()..];
        let stop = body.find(&end)?;
        found.push(base64(&body[..stop])?);
        rest = &body[stop + end.len()..];
    }
    Some(found)
}
/// One DER element at `at`: (tag, content start, end).
fn der(bytes: &[u8], at: usize) -> Option<(u8, usize, usize)> {
    let tag = *bytes.get(at)?;
    let first = *bytes.get(at + 1)?;
    let (length, start) = if first < 0x80 {
        (first as usize, at + 2)
    } else {
        let count = (first & 0x7f) as usize;
        if count == 0 || count > 4 {
            return None;
        }
        let mut length = 0usize;
        for i in 0..count {
            length = (length << 8) | *bytes.get(at + 2 + i)? as usize;
        }
        (length, at + 2 + count)
    };
    let end = start.checked_add(length)?;
    (end <= bytes.len()).then_some((tag, start, end))
}
/// The DER SubjectPublicKeyInfo of an X.509 certificate.
pub fn certificate_spki(certificate: &[u8]) -> Option<&[u8]> {
    let (tag, start, end) = der(certificate, 0)?;
    if tag != 0x30 || end != certificate.len() {
        return None;
    }
    let (tag, mut at, tbs_end) = der(certificate, start)?;
    if tag != 0x30 {
        return None;
    }
    if der(certificate, at)?.0 == 0xa0 {
        at = der(certificate, at)?.2;
    }
    // serialNumber, signature, issuer, validity, subject, then subjectPublicKeyInfo.
    for expected in [0x02, 0x30, 0x30, 0x30, 0x30] {
        let (tag, _, next) = der(certificate, at)?;
        if tag != expected || next > tbs_end {
            return None;
        }
        at = next;
    }
    let (tag, _, next) = der(certificate, at)?;
    (tag == 0x30 && next <= tbs_end).then(|| &certificate[at..next])
}

/// Read and check a profile file and every public file it names. `path` is absolute; its files
/// are resolved below its directory and compared with their pins before anything uses them.
pub fn load_signer_profile(path: &Path, cancel: &dyn Cancellation) -> Result<LoadedProfile> {
    require(
        path.is_absolute(),
        "--signer-profile needs an absolute file",
    )?;
    let bytes = super::capture_file(path, PROFILE_BYTES, cancel).map_err(|_| {
        SigningError("signer profile file is missing, unreadable, linked or larger than 64 KiB")
    })?;
    let (profile, created, expires) = parse_profile(&bytes)?;
    let directory = path
        .parent()
        .ok_or(SigningError("signer profile has no directory"))?;
    let read = |pin: &FilePin| -> Result<(PathBuf, Vec<u8>)> {
        let file = directory.join(&pin.file);
        let bytes = super::capture_file(&file, FILE_BYTES, cancel).map_err(|_| {
            SigningError(
                "a file named by the signer profile is missing, unreadable, linked or too large",
            )
        })?;
        require(
            regen_core::sha256(&bytes) == pin.sha256,
            "a file named by the signer profile does not match its sha256; the profile and its files belong together",
        )?;
        Ok((file, bytes))
    };
    let mut loaded = LoadedProfile {
        sha256: regen_core::sha256(&bytes),
        created,
        expires,
        public_key: None,
        certificate: None,
        chain: None,
        trust_roots: None,
        profile: profile.clone(),
    };
    if let Some(openpgp) = &profile.openpgp {
        let (file, key) = read(&openpgp.public_key)?;
        let text = std::str::from_utf8(&key).map_err(|_| {
            SigningError("signer profile public_key must be an ASCII-armored public key")
        })?;
        require(
            text.contains("-----BEGIN PGP PUBLIC KEY BLOCK-----")
                && !text.contains("PRIVATE KEY BLOCK"),
            "signer profile public_key must be an ASCII-armored public key and nothing secret",
        )?;
        loaded.public_key = Some(file);
    }
    if let Some(cms) = &profile.cms {
        let (file, certificate) = read(&cms.certificate)?;
        let text = std::str::from_utf8(&certificate)
            .map_err(|_| SigningError("signer profile certificate must be PEM"))?;
        require(
            !text.contains("PRIVATE KEY"),
            "signer profile certificate must hold no private key",
        )?;
        let blocks = pem(text, "CERTIFICATE")
            .ok_or(SigningError("signer profile certificate is not valid PEM"))?;
        require(
            blocks.len() == 1,
            "signer profile certificate must hold exactly one certificate",
        )?;
        require(
            regen_core::sha256(&blocks[0]) == cms.signer_sha256,
            "signer profile signer_sha256 does not match its certificate",
        )?;
        let spki = certificate_spki(&blocks[0]).ok_or(SigningError(
            "signer profile certificate is not an X.509 certificate",
        ))?;
        require(
            regen_core::sha256(spki) == cms.spki_sha256,
            "signer profile spki_sha256 does not match its certificate's public key",
        )?;
        loaded.certificate = Some(file);
        for (target, pins) in [
            (&mut loaded.chain, &cms.chain),
            (&mut loaded.trust_roots, &cms.trust_roots),
        ] {
            if let Some(entry) = pins.first() {
                let (file, bytes) = read(entry)?;
                let text = std::str::from_utf8(&bytes).map_err(|_| {
                    SigningError("signer profile chain and trust roots must be PEM certificates")
                })?;
                require(
                    !text.contains("PRIVATE KEY")
                        && pem(text, "CERTIFICATE").is_some_and(|b| !b.is_empty()),
                    "signer profile chain and trust roots must be PEM certificates and nothing secret",
                )?;
                *target = Some(file);
            }
        }
    }
    Ok(loaded)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn openpgp() -> serde_json::Value {
        serde_json::json!({"format":"regen.signer-profile/1","kind":"openpgp","product":"regen","slot":"openpgp-sig","touch_policy":"on",
            "custody":"held on two tokens, one kept off-site","copies":2,"created":"2026-11-12T10:00:00Z","expires":"2028-11-12T10:00:00Z",
            "openpgp":{"fingerprint":"E784C6D920803D3FB4F0CB1A19C98D559C8F21BB","public_key":{"file":"release.asc","sha256":"a".repeat(64)},
                "algorithm":"ed25519","capabilities":["sign","certify"]}})
    }
    fn parse(value: &serde_json::Value) -> Result<(SignerProfile, u64, u64)> {
        parse_profile(value.to_string().as_bytes())
    }
    fn refused(value: &serde_json::Value) -> String {
        parse(value).unwrap_err().to_string()
    }
    #[test]
    fn a_closed_profile_parses_and_refuses_unknown_mistyped_and_inconsistent_fields() {
        let (profile, created, expires) = parse(&openpgp()).unwrap();
        assert_eq!(
            (profile.copies, created + 2 * 365 * 86400 + 86400, expires),
            (2, expires, utc_seconds("2028-11-12T10:00:00Z").unwrap())
        );
        let change = |f: &dyn Fn(&mut serde_json::Value)| {
            let mut v = openpgp();
            f(&mut v);
            v
        };
        assert!(refused(&change(&|v| v["extra"] = true.into())).contains("unknown"));
        assert!(refused(&change(&|v| v["copies"] = "2".into())).contains("mistyped"));
        assert!(
            refused(&change(&|v| v["openpgp"]["fingerprint"] =
                "e784c6d920803d3fb4f0cb1a19c98d559c8f21bb".into()))
            .contains("uppercase")
        );
        assert!(
            refused(&change(&|v| v["touch_policy"] = "sometimes".into())).contains("touch_policy")
        );
        assert!(refused(&change(&|v| v["kind"] = "cms".into())).contains("exactly the object"));
        assert!(
            refused(&change(&|v| v["expires"] = "2026-11-12T09:00:00Z".into()))
                .contains("after created")
        );
        assert!(
            refused(&change(
                &|v| v["openpgp"]["public_key"]["file"] = "../release.asc".into()
            ))
            .contains("relative")
        );
        assert!(
            refused(&change(
                &|v| v["openpgp"]["public_key"]["file"] = "/etc/release.asc".into()
            ))
            .contains("relative")
        );
        assert!(
            refused(&change(
                &|v| v["openpgp"]["capabilities"] = serde_json::json!(["certify"])
            ))
            .contains("include sign")
        );
        let duplicated =
            openpgp()
                .to_string()
                .replacen("\"copies\":2", "\"copies\":2,\"copies\":1", 1);
        assert!(
            parse_profile(duplicated.as_bytes())
                .unwrap_err()
                .to_string()
                .contains("duplicated")
        );
    }
    #[test]
    fn hardware_identifiers_are_refused_by_name_and_by_value() {
        let change = |f: &dyn Fn(&mut serde_json::Value)| {
            let mut v = openpgp();
            f(&mut v);
            refused(&v)
        };
        for refusal in [
            change(&|v| v["serial"] = "12345678".into()),
            change(&|v| v["openpgp"]["card_serial"] = "12345678".into()),
            change(&|v| v["pkcs11_uri"] = "pkcs11:id=%02;type=private".into()),
            change(&|v| v["custody"] = "see pkcs11:token=Release".into()),
            change(&|v| v["custody"] = "YubiKey 5 serial 12345678".into()),
            change(&|v| v["reader"] = "Yubico".into()),
            change(&|v| v["custody"] = "card D2760001240103040006123456780000".into()),
            // Every free-text value, after removing spaces and dashes.
            change(&|v| v["openpgp"]["public_key"]["file"] = "yubikey-12345678.asc".into()),
            change(&|v| v["product"] = "release-yk12345678".into()),
            change(&|v| v["custody"] = "YubiKey serial 1234 5678".into()),
            change(&|v| v["custody"] = "card 0006-1234-5678".into()),
            change(&|v| v["openpgp"]["algorithm"] = "pkcs11:id".into()),
        ] {
            assert!(refusal.contains("hardware identifier"), "{refusal}");
        }
        // Digests, fingerprints and times are long digit or hexadecimal strings by design.
        let mut digits = openpgp();
        digits["openpgp"]["public_key"]["sha256"] = "1".repeat(64).into();
        digits["openpgp"]["fingerprint"] = "1234567890123456789012345678901234567890".into();
        assert!(parse(&digits).is_ok());
        // A short number in free text is not an identifier.
        let mut short = openpgp();
        short["custody"] = "two tokens since 2026, one in safe 12".into();
        short["openpgp"]["algorithm"] = "ed25519".into();
        assert!(parse(&short).is_ok());
        // check_profile alone refuses as well (a profile built in memory, not parsed).
        let mut built = parse(&openpgp()).unwrap().0;
        built.custody = "YubiKey serial 1234 5678".into();
        assert!(
            check_profile(&built)
                .unwrap_err()
                .to_string()
                .contains("hardware identifier")
        );
    }
    #[test]
    fn certificate_public_key_info_is_found_by_structure() {
        // SEQ{ SEQ{ [0]{INT 2}, INT 1, SEQ{}, SEQ{}, SEQ{}, SEQ{}, SEQ{05 00} }, SEQ{}, BIT STRING }
        let tbs: Vec<u8> = [
            &[0xa0, 3, 2, 1, 2][..],
            &[2, 1, 1],
            &[0x30, 0],
            &[0x30, 0],
            &[0x30, 0],
            &[0x30, 0],
            &[0x30, 2, 5, 0],
        ]
        .concat();
        let body: Vec<u8> = [&[0x30, tbs.len() as u8][..], &tbs, &[0x30, 0], &[3, 1, 0]].concat();
        let certificate: Vec<u8> = [&[0x30, body.len() as u8][..], &body].concat();
        assert_eq!(certificate_spki(&certificate), Some(&[0x30, 2, 5, 0][..]));
        assert_eq!(
            certificate_spki(&certificate[..certificate.len() - 1]),
            None
        );
        assert_eq!(base64("TWFu\nTWE=").unwrap(), b"ManMa");
        assert!(base64("TW=u").is_none());
        let wrapped = "-----BEGIN CERTIFICATE-----\nTWFu\n-----END CERTIFICATE-----\n-----BEGIN CERTIFICATE-----\nTWE=\n-----END CERTIFICATE-----\n";
        assert_eq!(
            pem(wrapped, "CERTIFICATE").unwrap(),
            [b"Man".to_vec(), b"Ma".to_vec()]
        );
    }
}
