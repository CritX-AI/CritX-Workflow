// SPDX-License-Identifier: Apache-2.0
//! OpenPGP through one explicit GnuPG executable. Decisions come from GnuPG's machine output
//! (status lines and colon listings), never from its human text or an ambient keyring.
use super::*;

pub(super) const MANIFEST_SIGNATURE: &str = "manifest.json.asc";
/// The only ambient values a signing child receives: what the operator's PIN prompt needs.
pub(super) const PROMPT_ENVIRONMENT: [&str; 8] = [
    "GPG_TTY",
    "TERM",
    "DISPLAY",
    "WAYLAND_DISPLAY",
    "XAUTHORITY",
    "XDG_RUNTIME_DIR",
    "XDG_SESSION_TYPE",
    "DBUS_SESSION_BUS_ADDRESS",
];
const OPENPGP_CARD_AID: &str = "D27600012401";
const NOT_CREATED: &str = "GnuPG did not create the signature (cancelled or wrong PIN, missing touch, absent card or unusable key); nothing was published; this was the only attempt, so check the PIN retry counter before trying again";
const REVOKED: &str =
    "OpenPGP key is revoked in the supplied public key file; revocation invalidates its signatures";
const NOT_PINNED: &str = "OpenPGP signature was not made by exactly the pinned fingerprint";

/// Why GnuPG made no signature, from its machine status: `SC_OP_FAILURE` and the error code in `FAILURE`.
pub(super) fn refusal_reason(status: &str) -> &'static str {
    let mut reason = NOT_CREATED;
    for line in status.lines() {
        let Some(rest) = line.strip_prefix("[GNUPG:] ") else {
            continue;
        };
        let mut words = rest.split(' ');
        let code = match (words.next(), words.next(), words.next()) {
            (Some("SC_OP_FAILURE"), Some("1"), _) => 99,
            (Some("SC_OP_FAILURE"), Some("2"), _) => 87,
            (Some("FAILURE"), Some(_), Some(code)) => code.parse::<u64>().map_or(0, |c| c & 0xffff),
            _ => continue,
        };
        reason = match code {
            87 => {
                "the card rejected the PIN and one retry was used; nothing was published. Read the retry counter with the preflight before any further attempt; nothing is retried"
            }
            99 => "the PIN prompt was cancelled; nothing was signed or published",
            85 | 86 => {
                "GnuPG's agent could not show its PIN prompt; nothing was signed. In a terminal run `export GPG_TTY=$(tty)` first, or sign inside your desktop session"
            }
            110 | 112 => {
                "no card holding this key is inserted, or it was removed; nothing was signed. Insert the token and run the preflight"
            }
            91 => {
                "another card is inserted than the one GnuPG expects for this key; nothing was signed. Insert the right token, or run `gpg --card-status` once with this one"
            }
            17 => "GnuPG has no usable secret key for the pinned fingerprint; nothing was signed",
            77 | 119 => {
                "GnuPG could not reach its agent or smartcard daemon; nothing was signed. Check the GnuPG home and that no other program holds the token"
            }
            62 => "GnuPG timed out waiting for the card; nothing was signed",
            _ => continue,
        };
    }
    reason
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Held {
    Public,
    Missing,
    File,
    Card(String),
}
#[derive(Clone, Debug)]
pub(super) struct Key {
    pub primary: bool,
    pub fpr: String,
    pub validity: String,
    pub bits: u32,
    pub algo: u32,
    pub created: u64,
    pub expires: Option<u64>,
    pub caps: String,
    pub held: Held,
}
#[derive(Clone, Debug)]
pub(super) struct Sig {
    pub fpr: String,
    pub created: u64,
    pub algo: u32,
    pub hash: u32,
    pub class: String,
    pub primary: String,
    pub expired_key: bool,
}

/// Parse `--with-colons --fixed-list-mode` key records; each must be followed by its `fpr` record.
pub(super) fn parse_keys(text: &str) -> Result<Vec<Key>> {
    let mut keys: Vec<Key> = Vec::new();
    let mut pending = false;
    for line in text.lines() {
        let f: Vec<&str> = line.split(':').collect();
        match f[0] {
            "pub" | "sec" | "sub" | "ssb" => {
                require(
                    !pending && f.len() >= 12 && keys.len() < 64,
                    "unexpected GnuPG key listing",
                )?;
                let number = |i: usize| f.get(i).and_then(|v| v.parse::<u64>().ok());
                let secret = matches!(f[0], "sec" | "ssb");
                // Field 15: '+' secret key on disk, '#' stub without a key, otherwise a token serial.
                let held = match f.get(14).copied().unwrap_or("") {
                    _ if !secret => Held::Public,
                    "+" => Held::File,
                    s if (8..=64).contains(&s.len())
                        && s.bytes().all(|b| b.is_ascii_hexdigit()) =>
                    {
                        Held::Card(s.to_ascii_uppercase())
                    }
                    _ => Held::Missing,
                };
                keys.push(Key {
                    primary: matches!(f[0], "pub" | "sec"),
                    fpr: String::new(),
                    validity: f[1].into(),
                    bits: number(2).unwrap_or(0) as u32,
                    algo: number(3).unwrap_or(0) as u32,
                    created: number(5)
                        .ok_or(SigningError("GnuPG key listing lacks a creation time"))?,
                    expires: number(6).filter(|v| *v > 0),
                    caps: f[11].into(),
                    held,
                });
                pending = true;
            }
            "fpr" if pending => {
                let value = f.get(9).copied().unwrap_or("");
                require(
                    valid_openpgp_fingerprint(value),
                    "GnuPG key listing lacks a full fingerprint",
                )?;
                if let Some(key) = keys.last_mut() {
                    key.fpr = value.into();
                }
                pending = false;
            }
            _ => (),
        }
    }
    require(!pending, "GnuPG key listing lacks a full fingerprint")?;
    Ok(keys)
}
/// Exactly one key block whose primary or subkey is the pin; returns the pinned key's index.
pub(super) fn pinned(keys: &[Key], pin: &str, absent: &'static str) -> Result<usize> {
    require(
        !keys.is_empty() && keys[0].primary && keys.iter().filter(|k| k.primary).count() == 1,
        "expected exactly one OpenPGP key for the pinned fingerprint",
    )?;
    keys.iter()
        .position(|k| k.fpr == pin)
        .ok_or(SigningError(absent))
}
/// Require exactly one signature and read its `VALIDSIG` facts. Revocation, a bad signature, a
/// missing key and anything unexpected refuse; an expired key is reported for the time check.
pub(super) fn parse_verification(status: &str) -> Result<Sig> {
    let (mut new, mut good, mut expired, mut valid) = (0, 0, 0, None);
    for line in status.lines() {
        let rest = line
            .strip_prefix("[GNUPG:] ")
            .ok_or(SigningError("unexpected GnuPG output during verification"))?;
        let mut words = rest.split(' ');
        match words.next().unwrap_or("") {
            "NEWSIG" => new += 1,
            "GOODSIG" => good += 1,
            "EXPKEYSIG" => expired += 1,
            "REVKEYSIG" | "KEYREVOKED" => return Err(SigningError(REVOKED)),
            "BADSIG" => {
                return Err(SigningError(
                    "OpenPGP signature does not cover exactly these bytes",
                ));
            }
            "ERRSIG" | "NO_PUBKEY" => {
                return Err(SigningError(
                    "OpenPGP signature was made by a key the explicit public key file does not contain, or cannot be checked",
                ));
            }
            "EXPSIG" => return Err(SigningError("OpenPGP signature itself has expired")),
            "VALIDSIG" => {
                let f: Vec<&str> = words.collect();
                require(
                    valid.is_none() && f.len() >= 10,
                    "unexpected GnuPG VALIDSIG record",
                )?;
                let number = |i: usize| {
                    f[i].parse::<u64>()
                        .map_err(|_| SigningError("unexpected GnuPG VALIDSIG record"))
                };
                valid = Some(Sig {
                    fpr: f[0].into(),
                    created: number(2)?,
                    algo: number(6)? as u32,
                    hash: number(7)? as u32,
                    class: f[8].into(),
                    primary: f[9].into(),
                    expired_key: false,
                });
            }
            "KEY_CONSIDERED"
            | "SIG_ID"
            | "KEYEXPIRED"
            | "PLAINTEXT"
            | "PLAINTEXT_LENGTH"
            | "VERIFICATION_COMPLIANCE_MODE"
            | "DECRYPTION_COMPLIANCE_MODE"
            | "TRUST_UNDEFINED"
            | "TRUST_NEVER"
            | "TRUST_MARGINAL"
            | "TRUST_FULLY"
            | "TRUST_ULTIMATE"
            | "PROGRESS"
            | "NOTATION_NAME"
            | "NOTATION_FLAGS"
            | "NOTATION_DATA"
            | "POLICY_URL" => (),
            _ => {
                return Err(SigningError(
                    "GnuPG reported a failure or an unexpected status during verification",
                ));
            }
        }
    }
    let mut sig = valid.ok_or(SigningError("GnuPG reported no valid OpenPGP signature"))?;
    require(
        new == 1 && good + expired == 1,
        "expected exactly one OpenPGP signature",
    )?;
    sig.expired_key = expired == 1;
    Ok(sig)
}
/// Policy on top of GnuPG's cryptographic result. `evaluated_at` is the verification time and
/// `tolerance` the clock skew admitted for the signer-asserted signature time.
pub(super) fn admit(
    sig: &Sig,
    keys: &[Key],
    pin: &str,
    class: &str,
    evaluated_at: u64,
    tolerance: u64,
) -> Result<&'static str> {
    let key = &keys[pinned(keys, pin, NOT_PINNED)?];
    require(sig.fpr == pin && sig.primary == keys[0].fpr, NOT_PINNED)?;
    require(key.validity != "r" && keys[0].validity != "r", REVOKED)?;
    require(sig.class == class, "unexpected OpenPGP signature class")?;
    require(
        [8, 9, 10].contains(&sig.hash),
        "OpenPGP signature digest is weaker than SHA-256",
    )?;
    require(
        matches!(sig.algo, 19 | 22) || sig.algo == 1 && key.bits >= 2048,
        "OpenPGP public-key algorithm or size is not acceptable",
    )?;
    require(
        key.caps.contains('s'),
        "pinned OpenPGP key is not a signing key",
    )?;
    require(
        sig.created >= key.created && sig.created <= evaluated_at.saturating_add(tolerance),
        "OpenPGP signature time lies outside the key's life or after the verification time",
    )?;
    let expiry = [key.expires, keys[0].expires].into_iter().flatten().min();
    // A signature made before expiry stays valid afterwards; only its signer asserts that time.
    require(
        expiry.is_none_or(|e| sig.created < e),
        "OpenPGP signature was made after its key expired",
    )?;
    require(
        !sig.expired_key || expiry.is_some(),
        "GnuPG reported an expired key without an expiry time",
    )?;
    Ok(if expiry.is_some_and(|e| e <= evaluated_at) {
        "expired_after_signature"
    } else {
        "valid"
    })
}
/// One armored signature block and nothing else: no armor headers, no second object, no trailing bytes.
pub(super) fn armor_only(text: &str) -> bool {
    text.strip_prefix("-----BEGIN PGP SIGNATURE-----\n\n")
        .and_then(|s| s.strip_suffix("-----END PGP SIGNATURE-----\n"))
        .is_some_and(|body| {
            !body.is_empty()
                && body.ends_with('\n')
                && body.lines().all(|l| {
                    !l.is_empty()
                        && l.len() <= 76
                        && l.bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"+/=".contains(&b))
                })
        })
}
/// The companion is exactly: cleartext header, the artifact bytes, one newline, one signature block.
pub(super) fn clearsigned_exact(companion: &[u8], artifact: &[u8]) -> bool {
    let (Ok(text), Ok(original)) = (
        std::str::from_utf8(companion),
        std::str::from_utf8(artifact),
    ) else {
        return false;
    };
    ["SHA256", "SHA384", "SHA512"].iter().any(|hash| {
        text.strip_prefix("-----BEGIN PGP SIGNED MESSAGE-----\nHash: ")
            .and_then(|s| s.strip_prefix(hash))
            .and_then(|s| s.strip_prefix("\n\n"))
            .and_then(|s| s.strip_prefix(original))
            .and_then(|s| s.strip_prefix('\n'))
            .is_some_and(armor_only)
    })
}
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Card {
    pub serial: Option<String>,
    pub pin_retries: Option<[u32; 3]>,
    pub signature_fpr: Option<String>,
    pub pin_every_signature: Option<bool>,
    pub touch: Option<u32>,
}
/// Parse `--card-status --with-colons`. Only the fields a preflight reports are read.
pub(super) fn parse_card(text: &str) -> Card {
    let mut card = Card::default();
    for line in text.lines() {
        let f: Vec<&str> = line.split(':').collect();
        let number = |i: usize| f.get(i).and_then(|v| v.parse::<u32>().ok());
        match f[0] {
            "Reader" => {
                card.serial = f
                    .iter()
                    .position(|v| *v == "AID")
                    .and_then(|i| f.get(i + 1))
                    .filter(|v| !v.is_empty())
                    .map(|v| v.to_ascii_uppercase())
            }
            "pinretry" => {
                card.pin_retries = number(1)
                    .zip(number(2))
                    .zip(number(3))
                    .map(|((a, b), c)| [a, b, c])
            }
            "forcepin" => card.pin_every_signature = number(1).map(|v| v == 1),
            "uif" => card.touch = number(1),
            "fpr" => {
                card.signature_fpr = f
                    .get(1)
                    .filter(|v| valid_openpgp_fingerprint(v))
                    .map(|v| (*v).into())
            }
            _ => (),
        }
    }
    card
}
pub(super) fn application(serial: &str) -> &'static str {
    if serial.starts_with(OPENPGP_CARD_AID) {
        "openpgp"
    } else {
        "other-card-application"
    }
}

fn arguments(home: &str, fresh: bool, rest: &[&str]) -> Vec<String> {
    let mut args = strings(&[
        "--homedir",
        home,
        "--no-options",
        "--batch",
        "--no-tty",
        "--no-auto-key-locate",
        "--disable-dirmngr",
        "--no-auto-check-trustdb",
        "--trust-model",
        "always",
    ]);
    if fresh {
        args.push("--no-autostart".into());
    }
    args.extend(strings(rest));
    args
}
fn text(bytes: Vec<u8>) -> Result<String> {
    String::from_utf8(bytes).map_err(|_| SigningError("GnuPG output is not UTF-8"))
}

/// The operator's own GnuPG home: listing, export and signing. Nothing here reads secret key material.
pub(super) struct Operator<'s> {
    signer: &'s OpenPgpSigner,
    home: String,
    pub keys: Vec<Key>,
    pub at: usize,
}
impl<'s> Operator<'s> {
    /// `HOME` is derived from the explicit home so a default-layout home reaches its running agent.
    /// Exactly the named prompt variables are forwarded and nothing else: any of these calls may be
    /// the one that starts the operator's agent, and its PIN prompt needs a terminal or display.
    fn environment(&self) -> Vec<(String, String)> {
        let mut env = Vec::new();
        if self.signer.home.file_name() == Some(OsStr::new(".gnupg"))
            && let Some(parent) = self.signer.home.parent().and_then(Path::to_str)
        {
            env.push(("HOME".into(), parent.into()));
        }
        for name in PROMPT_ENVIRONMENT {
            if let Some(value) = std::env::var_os(name)
                .and_then(|v| v.into_string().ok())
                .filter(|v| !v.is_empty() && v.len() <= 4096)
            {
                env.push((name.into(), value));
            }
        }
        env
    }
    pub(super) fn open(native: &mut Native<'_>, signer: &'s OpenPgpSigner) -> Result<Self> {
        let meta = io(directory(&signer.home, false)?.metadata())?;
        require(
            meta.uid() == rustix::process::getuid().as_raw() && meta.mode() & 0o077 == 0,
            "explicit GnuPG home must be a current-user owner-only directory reached without links",
        )?;
        let mut operator = Self {
            signer,
            home: path(&signer.home)?.into(),
            keys: Vec::new(),
            at: 0,
        };
        let (ok, out) = native.exec(
            true,
            &arguments(
                &operator.home,
                false,
                &[
                    "--with-colons",
                    "--fixed-list-mode",
                    "--list-secret-keys",
                    &signer.fingerprint,
                ],
            ),
            &operator.environment(),
            None,
        )?;
        require(
            ok,
            "selected GnuPG home has no secret key for the pinned fingerprint",
        )?;
        operator.keys = parse_keys(&text(out)?)?;
        operator.at = pinned(
            &operator.keys,
            &signer.fingerprint,
            "selected GnuPG home has no secret key for the pinned fingerprint",
        )?;
        Ok(operator)
    }
    pub(super) fn key(&self) -> &Key {
        &self.keys[self.at]
    }
    /// Public key only, minimal, for the same self-verification a recipient performs.
    pub(super) fn export(&self, native: &mut Native<'_>, destination: &Path) -> Result<()> {
        let (ok, _) = native.exec(
            true,
            &arguments(
                &self.home,
                false,
                &[
                    "--armor",
                    "--export-options",
                    "export-minimal",
                    "--output",
                    path(destination)?,
                    "--export",
                    &self.keys[0].fpr,
                ],
            ),
            &self.environment(),
            None,
        )?;
        require(
            ok && io(std::fs::metadata(destination))?.len() > 0,
            "GnuPG could not export the pinned public key",
        )
    }
    /// One private-key operation, one attempt. `!` binds GnuPG to exactly the pinned key.
    pub(super) fn sign(
        &self,
        native: &mut Native<'_>,
        content: &Path,
        signature: &Path,
        clear: bool,
    ) -> Result<()> {
        let user = format!("{}!", self.signer.fingerprint);
        let (ok, out) = native.exec(
            true,
            &arguments(
                &self.home,
                false,
                &[
                    "--status-fd",
                    "1",
                    "--digest-algo",
                    "SHA512",
                    "--local-user",
                    &user,
                    "--armor",
                    if clear {
                        "--clear-sign"
                    } else {
                        "--detach-sign"
                    },
                    "--output",
                    path(signature)?,
                    path(content)?,
                ],
            ),
            &self.environment(),
            None,
        )?;
        let status = text(out)?;
        let created = status.lines().any(|l| {
            l.strip_prefix("[GNUPG:] SIG_CREATED ").is_some_and(|r| {
                r.starts_with(if clear { "C " } else { "D " })
                    && r.split(' ').next_back() == Some(self.signer.fingerprint.as_str())
            })
        });
        require(ok && created, refusal_reason(&status))
    }
    pub(super) fn card(&self, native: &mut Native<'_>) -> Result<Option<Card>> {
        let (ok, out) = native.exec(
            true,
            &arguments(&self.home, false, &["--with-colons", "--card-status"]),
            &self.environment(),
            None,
        )?;
        Ok(if ok {
            Some(parse_card(&text(out)?))
        } else {
            None
        })
    }
}
/// A recipient's view: a fresh private home holding only the explicitly supplied public key.
pub(super) struct Recipient {
    home: String,
    pub keys: Vec<Key>,
    pub pin: String,
    pub public_key: BytePin,
    time: Option<u64>,
    pub manifest: Option<Sig>,
    pub state: &'static str,
}
impl Recipient {
    /// `key` names a file already captured into the private workspace.
    pub(super) fn open(
        native: &mut Native<'_>,
        key: &Path,
        public_key: BytePin,
        pin: &str,
        time: Option<u64>,
    ) -> Result<Self> {
        let home = native.work.gnupg()?;
        let (ok, out) = native.exec(
            true,
            &arguments(&home, true, &["--status-fd", "1", "--import", path(key)?]),
            &[],
            None,
        )?;
        let out = text(out)?;
        let result: Vec<u64> = out
            .lines()
            .find_map(|l| l.strip_prefix("[GNUPG:] IMPORT_RES "))
            .map(|r| r.split(' ').filter_map(|v| v.parse().ok()).collect())
            .unwrap_or_default();
        require(
            ok && result.len() >= 14
                && result[0] == 1
                && result[2] == 1
                && result[9] == 0
                && result[13] == 0,
            "explicit OpenPGP public key file must contain exactly one public key and no secret key",
        )?;
        // Listed at the host clock on purpose: a revocation in the file counts whatever time is evaluated.
        let (ok, out) = native.exec(
            true,
            &arguments(
                &home,
                true,
                &["--with-colons", "--fixed-list-mode", "--list-keys"],
            ),
            &[],
            None,
        )?;
        require(ok, "GnuPG could not list the supplied public key")?;
        let keys = parse_keys(&text(out)?)?;
        let at = pinned(
            &keys,
            pin,
            "explicit OpenPGP public key file does not contain the pinned fingerprint",
        )?;
        require(keys[at].validity != "r" && keys[0].validity != "r", REVOKED)?;
        Ok(Self {
            home,
            keys,
            pin: pin.into(),
            public_key,
            time,
            manifest: None,
            state: "valid",
        })
    }
    fn check(&mut self, native: &mut Native<'_>, operation: &[&str], class: &str) -> Result<Sig> {
        let frozen = self.time.map(|t| format!("{t}!"));
        let mut rest = vec!["--status-fd", "1"];
        if let Some(time) = &frozen {
            rest.extend(["--faked-system-time", time.as_str()]);
        }
        rest.extend(operation);
        let (ok, out) = native.exec(true, &arguments(&self.home, true, &rest), &[], None)?;
        let sig = parse_verification(&text(out)?)?;
        require(ok, "GnuPG rejected the OpenPGP signature")?;
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|_| SigningError("host clock is before the Unix epoch"))?
            .as_secs();
        if admit(
            &sig,
            &self.keys,
            &self.pin,
            class,
            self.time.unwrap_or(now),
            if self.time.is_some() { 0 } else { 600 },
        )? != "valid"
        {
            self.state = "expired_after_signature";
        }
        Ok(sig)
    }
    /// Binary detached signature over exactly the content bytes.
    pub(super) fn detached(
        &mut self,
        native: &mut Native<'_>,
        content: &Path,
        signature: &Path,
    ) -> Result<Sig> {
        let armored = text(read_work(native, signature, native.limits.signature_bytes)?)?;
        require(
            armor_only(&armored),
            "OpenPGP signature must be one ASCII-armored signature block without trailing bytes",
        )?;
        self.check(
            native,
            &["--verify", path(signature)?, path(content)?],
            "00",
        )
    }
    /// The companion's cleartext and GnuPG's extracted text must both equal the artifact bytes.
    pub(super) fn clearsigned(
        &mut self,
        native: &mut Native<'_>,
        artifact: &Path,
        companion: &Path,
    ) -> Result<()> {
        let original = read_work(native, artifact, native.limits.signature_bytes)?;
        require(
            clearsign_refusal(&original).is_none()
                && clearsigned_exact(
                    &read_work(native, companion, native.limits.signature_bytes)?,
                    &original,
                ),
            "clearsigned companion does not reproduce the artifact bytes exactly",
        )?;
        let extracted = native.work.path("clearsigned.out");
        let _ = fs::unlinkat(&native.work.dir, "clearsigned.out", AtFlags::empty());
        self.check(
            native,
            &["--output", path(&extracted)?, "--decrypt", path(companion)?],
            "01",
        )?;
        require(
            read_work(native, &extracted, native.limits.signature_bytes)? == original,
            "clearsigned signature covers other text than the artifact bytes",
        )
    }
    pub(super) fn observation(&self) -> Result<OpenPgpObservation> {
        let at = pinned(&self.keys, &self.pin, NOT_PINNED)?;
        let manifest = self
            .manifest
            .as_ref()
            .ok_or(SigningError("OpenPGP manifest signature was not verified"))?;
        Ok(OpenPgpObservation {
            fingerprint: self.pin.clone(),
            primary_fingerprint: self.keys[0].fpr.clone(),
            public_key: self.public_key.clone(),
            public_key_algorithm: self.keys[at].algo,
            signature_created: manifest.created,
            signature_time: "asserted by the signer".into(),
            key_state: self.state.into(),
            revocation: "checked in the supplied public key file only".into(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const PRIMARY: &str = "E784C6D920803D3FB4F0CB1A19C98D559C8F21BB";
    const SUBKEY: &str = "5E3F0312E99F03F841B3BE9AF95AACD943167976";
    fn listing(token: &str) -> String {
        format!(
            "sec:u:255:22:19C98D559C8F21BB:1700000000:1800000000::u:::scSC:::{token}::ed25519:::0:\nfpr:::::::::{PRIMARY}:\ngrp:::::::::7AF77EA22C71BCBB4DFB6847A573719E5DA82077:\nuid:u::::1700000000::CEC5::Throwaway <t@example.invalid>::::::::::0:\nssb:u:255:22:F95AACD943167976:1700000100::::::s:::{token}::ed25519::\nfpr:::::::::{SUBKEY}:\n"
        )
    }
    fn status(kind: &str, hash: u32, class: &str, fpr: &str) -> String {
        format!(
            "[GNUPG:] NEWSIG\n[GNUPG:] KEY_CONSIDERED {PRIMARY} 0\n[GNUPG:] {kind} 19C98D559C8F21BB Throwaway\n[GNUPG:] VALIDSIG {fpr} 2026-11-10 1750000000 0 4 0 22 {hash} {class} {PRIMARY}\n"
        )
    }
    #[test]
    fn secret_listing_distinguishes_card_stub_file_and_missing_keys() {
        let card = parse_keys(&listing("D2760001240103040006123456780000")).unwrap();
        assert_eq!(
            card[1].held,
            Held::Card("D2760001240103040006123456780000".into())
        );
        assert_eq!(application("D2760001240103040006123456780000"), "openpgp");
        assert_eq!(application("FF020001008A77C1"), "other-card-application");
        assert_eq!(pinned(&card, SUBKEY, "absent").unwrap(), 1);
        assert!(
            card[0].primary
                && !card[1].primary
                && card[0].expires == Some(1800000000)
                && card[1].expires.is_none()
        );
        assert_eq!(parse_keys(&listing("+")).unwrap()[0].held, Held::File);
        assert_eq!(parse_keys(&listing("#")).unwrap()[0].held, Held::Missing);
        assert_eq!(parse_keys(&listing("")).unwrap()[0].held, Held::Missing);
        assert!(pinned(&card, &"A".repeat(40), "absent").is_err());
        assert!(
            parse_keys("sec:u:255:22:19C98D559C8F21BB:1700000000:::u:::scSC:::+:\nuid:u:\n")
                .is_err(),
            "a key record without a fingerprint refuses"
        );
        let two = format!("{}{}", listing("+"), listing("+"));
        assert!(
            pinned(&parse_keys(&two).unwrap(), PRIMARY, "absent").is_err(),
            "two key blocks never satisfy one pin"
        );
    }
    #[test]
    fn status_policy_pins_signer_digest_class_and_time() {
        let keys = parse_keys(&listing("+")).unwrap();
        let good = parse_verification(&status("GOODSIG", 10, "00", PRIMARY)).unwrap();
        assert_eq!(
            admit(&good, &keys, PRIMARY, "00", 1760000000, 0).unwrap(),
            "valid"
        );
        assert!(
            admit(&good, &keys, SUBKEY, "00", 1760000000, 0).is_err(),
            "a signature by the primary does not satisfy a subkey pin"
        );
        assert!(
            admit(&good, &keys, PRIMARY, "01", 1760000000, 0).is_err(),
            "detached and cleartext classes are not interchangeable"
        );
        assert!(
            admit(&good, &keys, PRIMARY, "00", 1740000000, 0).is_err(),
            "a signature newer than the evaluation time refuses"
        );
        for weak in [1, 2, 3, 11] {
            let sig = parse_verification(&status("GOODSIG", weak, "00", PRIMARY)).unwrap();
            assert!(
                admit(&sig, &keys, PRIMARY, "00", 1760000000, 0)
                    .unwrap_err()
                    .to_string()
                    .contains("weaker than SHA-256")
            );
        }
        // Expired key: valid when the signer-asserted time precedes expiry, refused when it does not.
        let expired = parse_verification(&status("EXPKEYSIG", 10, "00", PRIMARY)).unwrap();
        assert_eq!(
            admit(&expired, &keys, PRIMARY, "00", 1900000000, 0).unwrap(),
            "expired_after_signature"
        );
        let mut late = expired.clone();
        late.created = 1800000001;
        assert!(
            admit(&late, &keys, PRIMARY, "00", 1900000000, 0)
                .unwrap_err()
                .to_string()
                .contains("after its key expired")
        );
        let mut revoked = keys.clone();
        revoked[0].validity = "r".into();
        assert!(
            admit(&good, &revoked, PRIMARY, "00", 1760000000, 0)
                .unwrap_err()
                .to_string()
                .contains("revoked")
        );
        for refused in ["REVKEYSIG", "BADSIG", "EXPSIG", "ERRSIG"] {
            assert!(
                parse_verification(&status(refused, 10, "00", PRIMARY)).is_err(),
                "{refused}"
            );
        }
        let twice = format!("{0}{0}", status("GOODSIG", 10, "00", PRIMARY));
        assert!(
            parse_verification(&twice).is_err(),
            "two signatures are never read as one"
        );
        assert!(
            parse_verification("[GNUPG:] NEWSIG\n[GNUPG:] GOODSIG 19C98D559C8F21BB Throwaway\n")
                .is_err(),
            "GOODSIG without VALIDSIG refuses"
        );
        assert!(
            parse_verification("gpg: Good signature\n").is_err(),
            "human text is never a decision"
        );
        assert!(
            parse_verification(&format!(
                "{}[GNUPG:] FAILURE gpg-exit 1\n",
                status("GOODSIG", 10, "00", PRIMARY)
            ))
            .is_err()
        );
    }
    #[test]
    fn signing_refusals_name_the_tool_reason_from_machine_status() {
        // GnuPG reports errors as source<<24 | code; only the code selects the message.
        for (status, expected) in [
            (
                "[GNUPG:] SC_OP_FAILURE 2\n[GNUPG:] FAILURE sign 100663383\n",
                "rejected the PIN",
            ),
            ("[GNUPG:] FAILURE sign 67108963\n", "cancelled"),
            ("[GNUPG:] SC_OP_FAILURE 1\n", "cancelled"),
            ("[GNUPG:] FAILURE sign 67108949\n", "GPG_TTY"),
            (
                "[GNUPG:] FAILURE sign 100663408\n",
                "no card holding this key",
            ),
            (
                "[GNUPG:] INV_SGNR 9 KEY\n[GNUPG:] FAILURE sign 17\n",
                "no usable secret key",
            ),
            (
                "[GNUPG:] FAILURE sign 4242\n",
                "GnuPG did not create the signature",
            ),
            (
                "gpg: signing failed: Bad PIN\n",
                "GnuPG did not create the signature",
            ),
        ] {
            assert!(refusal_reason(status).contains(expected), "{status}");
        }
    }
    #[test]
    fn armor_and_cleartext_shapes_are_exact() {
        let block = "-----BEGIN PGP SIGNATURE-----\n\niHUEABYKAB0WIQTn\n=M8eg\n-----END PGP SIGNATURE-----\n";
        assert!(armor_only(block));
        assert!(!armor_only(&format!("{block}trailing")));
        assert!(!armor_only(&format!("{block}{block}")));
        assert!(!armor_only(
            &block.replace("\n\niHU", "\nComment: injected\n\niHU")
        ));
        let companion =
            format!("-----BEGIN PGP SIGNED MESSAGE-----\nHash: SHA512\n\nalpha\nbeta\n\n{block}");
        assert!(clearsigned_exact(companion.as_bytes(), b"alpha\nbeta\n"));
        assert!(!clearsigned_exact(companion.as_bytes(), b"alpha\nbeta \n"));
        assert!(!clearsigned_exact(
            companion.replace("SHA512", "SHA1").as_bytes(),
            b"alpha\nbeta\n"
        ));
    }
    #[test]
    fn card_status_reports_retry_counters_without_requiring_the_serial() {
        let card = parse_card(&format!(
            "Reader:Vendor Token 00 00:AID:D2760001240103040006123456780000:openpgp-card:\nversion:0304:\nserial:12345678:\nforcepin:1:::\npinretry:3:0:2:\nsigcount:7:::\nuif:1:0:0:\nfpr:{PRIMARY}:::\n"
        ));
        assert_eq!(card.pin_retries, Some([3, 0, 2]));
        assert_eq!(card.signature_fpr.as_deref(), Some(PRIMARY));
        assert_eq!(card.pin_every_signature, Some(true));
        assert_eq!(card.touch, Some(1));
        assert_eq!(
            card.serial.as_deref(),
            Some("D2760001240103040006123456780000")
        );
        assert_eq!(parse_card("gpg: no card\n"), Card::default());
    }
}
