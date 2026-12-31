//! Substitute local directories without reserializing (or otherwise changing) report bytes.
use crate::{Result, invalid};
use std::path::Path;

// Return the decoded bytes and the source length of one percent byte or JSON Unicode scalar.
fn escape(s: &[u8]) -> Option<([u8; 4], usize, usize)> {
    fn hex(s: &[u8]) -> Option<u32> {
        s.iter()
            .try_fold(0, |n, &b| Some(n * 16 + char::from(b).to_digit(16)?))
    }
    if s.first() == Some(&b'%') {
        return Some(([hex(s.get(1..3)?)? as u8, 0, 0, 0], 1, 3));
    }
    let u = s.strip_prefix(br"\u")?;
    let mut scalar = hex(u.get(..4)?)?;
    let mut consumed = 6;
    if (0xd800..=0xdbff).contains(&scalar) {
        let low = hex(u.get(4..)?.strip_prefix(br"\u")?.get(..4)?)?;
        if !(0xdc00..=0xdfff).contains(&low) {
            return None;
        }
        scalar = 0x10000 + ((scalar - 0xd800) << 10) + low - 0xdc00;
        consumed = 12;
    }
    let mut bytes = [0; 4];
    let len = char::from_u32(scalar)?.encode_utf8(&mut bytes).len();
    Some((bytes, len, consumed))
}

fn decoded_char(mut s: &[u8]) -> Option<(char, &[u8])> {
    let mut scalar = [0; 4];
    let mut len = 0;
    loop {
        let (bytes, n, used) = escape(s).or_else(|| Some(([*s.first()?, 0, 0, 0], 1, 1)))?;
        scalar.get_mut(len..len + n)?.copy_from_slice(&bytes[..n]);
        len += n;
        s = &s[used..];
        if let Ok(text) = std::str::from_utf8(&scalar[..len]) {
            return Some((text.chars().next()?, s));
        }
    }
}

fn continues(c: char, next_is_alnum: bool) -> bool {
    c.is_alphanumeric() || matches!(c, '-' | '_' | '~') || (c == '.' && next_is_alnum)
}

fn boundary(s: &[u8]) -> bool {
    decoded_char(s).is_none_or(|(c, rest)| {
        !continues(
            c,
            c == '.' && decoded_char(rest).is_some_and(|(next, _)| next.is_alphanumeric()),
        )
    })
}

struct Form<'a> {
    bytes: Vec<u8>,
    marker: &'a str,
    windows: bool,
}
impl Form<'_> {
    fn consumed(&self, input: &[u8]) -> Option<usize> {
        let equal = |a: &[u8], b: &[u8]| {
            if self.windows {
                a.eq_ignore_ascii_case(b)
            } else {
                a == b
            }
        };
        if let Some(raw) = input.get(..self.bytes.len())
            && equal(raw, &self.bytes)
            && boundary(&input[raw.len()..])
        {
            return Some(raw.len());
        }
        let mut want = self.bytes.as_slice();
        let mut tail = input;
        while !want.is_empty() {
            let (bytes, n, used) = if let Some(e) = escape(tail) {
                e
            } else {
                ([*tail.first()?, 0, 0, 0], 1, 1)
            };
            if !equal(want.get(..n)?, &bytes[..n]) {
                return None;
            }
            want = &want[n..];
            tail = &tail[used..];
        }
        boundary(tail).then_some(input.len() - tail.len())
    }
}

pub(crate) fn substitute<const N: usize>(
    key: &str,
    raw: &[u8],
    prefixes: [(Option<&Path>, &str); N],
) -> Result<Vec<u8>> {
    std::str::from_utf8(raw).map_err(|_| invalid(format!("non-UTF8 report {key}")))?;
    let mut forms = Vec::new();
    let mut components = Vec::new();
    let mut starts = [false; 256];
    for (path, marker) in prefixes {
        let Some(path) = path else { continue };
        // A root or dot-only input must not acquire a substitutable name by canonicalization.
        if path.file_name().is_none() {
            continue;
        }
        let canonical = path.canonicalize().ok();
        let spellings = std::iter::once(path).chain(canonical.as_deref());
        #[cfg(target_os = "macos")]
        let public = canonical
            .as_ref()
            .and_then(|p| {
                p.strip_prefix("/private")
                    .ok()
                    .map(|v| Path::new("/").join(v))
            })
            .filter(|p| p.canonicalize().ok().as_ref() == canonical.as_ref());
        #[cfg(target_os = "macos")]
        let spellings = spellings.chain(public.as_deref());
        for path in spellings {
            let given = path
                .to_str()
                .ok_or_else(|| invalid("non-UTF8 report prefix"))?;
            let given = given.trim_end_matches(['/', '\\']);
            let bare = given.strip_prefix(r"\\?\").unwrap_or(given);
            let plain = bare.strip_prefix(r"UNC\").map(|unc| format!(r"\\{unc}"));
            let plain = plain.as_deref().unwrap_or(bare);
            let slash = plain.replace('\\', "/");
            let drive = slash.as_bytes().get(1) == Some(&b':');
            let unc = slash.starts_with("//");
            let tail = if drive {
                &slash[2..]
            } else if unc {
                slash[2..].splitn(3, '/').nth(2).unwrap_or("")
            } else {
                &slash
            };
            let mut parts = tail
                .rsplit('/')
                .filter(|s| !s.is_empty() && *s != "." && *s != "..");
            let Some(name) = parts.next() else { continue };
            let windows = cfg!(windows) || drive || unc;
            let parent = parts.next();
            let verbatim = if unc {
                format!(r"\\?\UNC\{}", slash[2..].replace('/', "\\"))
            } else if drive {
                format!(r"\\?\{}", slash.replace('/', "\\"))
            } else {
                String::new()
            };
            let full = [given, plain, &slash, &verbatim];
            for spelling in full {
                for bytes in [
                    spelling.to_owned(),
                    json_body(spelling)?,
                    quick_xml::escape::escape(spelling).into_owned(),
                ] {
                    if bytes.is_empty()
                        || forms
                            .iter()
                            .any(|f: &Form<'_>| f.bytes == bytes.as_bytes() && f.marker == marker)
                    {
                        continue;
                    }
                    let b = bytes.as_bytes()[0];
                    starts[usize::from(b)] = true;
                    if windows {
                        starts[usize::from(b.to_ascii_uppercase())] = true;
                        starts[usize::from(b.to_ascii_lowercase())] = true;
                    }
                    forms.push(Form {
                        bytes: bytes.into_bytes(),
                        marker,
                        windows,
                    });
                }
            }
            let residual = if marker == "{attempt}" {
                vec![name.to_owned()]
            } else if let Some(parent) = parent {
                vec![format!("{parent}/{name}"), format!(r"{parent}\{name}")]
            } else {
                full.into_iter()
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .collect()
            };
            for spelling in residual {
                for component in [
                    quick_xml::escape::escape(&spelling).into_owned(),
                    json_body(&spelling)?,
                    spelling,
                ] {
                    let entry = (component, marker, windows || cfg!(target_os = "macos"));
                    if !components.contains(&entry) {
                        components.push(entry);
                    }
                }
            }
        }
    }
    starts[usize::from(b'%')] = true;
    starts[usize::from(b'\\')] = true;
    let mut clean = Vec::new();
    let mut last = 0;
    let mut pos = 0;
    while let Some(skip) = raw[pos..].iter().position(|&b| starts[usize::from(b)]) {
        pos += skip;
        if let Some((n, marker)) = forms
            .iter()
            .filter_map(|f| Some((f.consumed(&raw[pos..])?, f.marker)))
            .max_by_key(|m| m.0)
        {
            clean.extend_from_slice(&raw[last..pos]);
            clean.extend_from_slice(marker.as_bytes());
            pos += n;
            last = pos;
        } else {
            pos += 1;
        }
    }
    clean.extend_from_slice(&raw[last..]);

    // Independently search for identifying components, not for a prefix we just removed.
    let check = |text: &str, spelling: &str, at_boundary: fn(&str) -> bool| -> Result<()> {
        let folded = components
            .iter()
            .any(|(_, _, fold)| *fold)
            .then(|| text.to_lowercase());
        for (name, marker, fold) in &components {
            let lower;
            let (text, name) = if *fold {
                lower = name.to_lowercase();
                (folded.as_deref().unwrap(), lower.as_str())
            } else {
                (text, name.as_str())
            };
            if let Some((_, matched)) = text.match_indices(name).find(|&(pos, _)| {
                *marker == "{attempt}"
                    || (text[..pos]
                        .chars()
                        .next_back()
                        .is_none_or(|c| !continues(c, name.starts_with(char::is_alphanumeric)))
                        && text.get(pos + name.len()..).is_some_and(at_boundary))
            }) {
                return Err(invalid(format!(
                    "report {key} still contains {marker} text {matched:?} ({spelling})"
                )));
            }
        }
        Ok(())
    };
    let Ok(literal) = std::str::from_utf8(&clean) else {
        return Err(invalid(format!("non-UTF8 redacted report {key}")));
    };
    let mut decoded = Vec::new();
    let mut last = 0;
    let mut pos = 0;
    let mut encodings = (false, false);
    while let Some(i) = clean[pos..].iter().position(|&b| b == b'%' || b == b'\\') {
        pos += i;
        if let Some((b, n, used)) = escape(&clean[pos..]) {
            if clean[pos] == b'%' {
                encodings.0 = true;
            } else {
                encodings.1 = true;
            }
            decoded.extend_from_slice(&clean[last..pos]);
            decoded.extend_from_slice(&b[..n]);
            pos += used;
            last = pos;
        } else {
            pos += 1;
        }
    }
    let (view, spelling) = if decoded.is_empty() {
        (
            std::borrow::Cow::Borrowed(literal),
            "literal or escaped path",
        )
    } else {
        // Also protect literal path spellings containing characters such as "%20".
        check(literal, "literal or escaped path", |s| {
            boundary(s.as_bytes())
        })?;
        decoded.extend_from_slice(&clean[last..]);
        let spelling = match encodings {
            (true, true) => "percent/JSON Unicode escapes",
            (true, _) => "percent encoding",
            _ => "JSON Unicode escapes",
        };
        (String::from_utf8_lossy(&decoded), spelling)
    };
    // The consumer view has already been decoded. Folding a path for comparison
    // must not introduce another escape at the component boundary.
    check(&view, spelling, |suffix| {
        let mut chars = suffix.chars();
        chars.next().is_none_or(|c| {
            !continues(
                c,
                c == '.' && chars.next().is_some_and(char::is_alphanumeric),
            )
        })
    })?;
    Ok(clean)
}

fn json_body(s: &str) -> Result<String> {
    let json = serde_json::to_string(s).map_err(|_| invalid("report prefix encoding"))?;
    Ok(json[1..json.len() - 1].to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn home(path: &str, report: &str) -> Result<String> {
        substitute(
            "a1-test/report",
            report.as_bytes(),
            [(Some(Path::new(path)), "{home}")],
        )
        .map(|b| String::from_utf8(b).unwrap())
    }

    #[test]
    fn roots_and_longer_directory_names_stay_as_printed() {
        let junit = r#"<testcase name="C:\windows/a"></testcase>"#;
        for root in ["/", r"C:\", r"\\?\C:\", r"\\server\share", "."] {
            assert_eq!(home(root, junit).unwrap(), junit);
        }
        assert_eq!(
            home("/home/al", "/home/alice/a /home/al#x").unwrap(),
            "/home/alice/a {home}#x"
        );
    }

    #[test]
    fn common_home_names_do_not_block_tool_reports() {
        let attempt = Path::new("/scratch/user/local-91fd");
        let clippy = include_str!("../catalog/fixtures/clippy/clippy.jsonl");
        let junit = include_str!("../catalog/fixtures/failed-test/a1-test/report");
        let scanner = include_str!("../catalog/fixtures/sample/a1-json-keys/diagnostics");
        let artifact = r#"{"reason":"build-script-executed","out_dir":"/scratch/user/local-91fd/target/debug/build/pkg/out"}"#;
        for path in [
            "/home/src",
            "/home/build",
            "/home/deps",
            "/home/debug",
            "/home/target",
            "/home/workspace",
            "/home/n",
            "/home/a",
            "/home/home",
            "/workspace",
            "/scratch/user",
        ] {
            let prefixes = [
                (Some(attempt), "{attempt}"),
                (Some(Path::new(path)), "{home}"),
            ];
            for text in [clippy, junit, scanner, artifact] {
                assert_eq!(
                    substitute("report", text.as_bytes(), prefixes).unwrap(),
                    text.replace("/scratch/user/local-91fd", "{attempt}")
                        .as_bytes(),
                    "{path}"
                );
            }
            for tail in ["`", ":next", ";next", ")", "."] {
                assert_eq!(
                    home(path, &format!("{path}{tail}")).unwrap(),
                    format!("{{home}}{tail}")
                );
            }
        }
    }

    #[test]
    fn decoded_suffix_decides_the_boundary() {
        for tail in [".txt", "%2e%31", r"\u002e\u00e9", "%c3%a9", "~", "-", "_"] {
            let text = format!("/home/al{tail}");
            assert_eq!(home("/home/al", &text).unwrap(), text);
        }
        for tail in ["%2e", "%3a", r"\u003b", ".)", ".%20"] {
            assert_eq!(
                home("/home/al", &format!("/home/al{tail}")).unwrap(),
                format!("{{home}}{tail}")
            );
        }
    }

    #[test]
    fn unc_drive_and_escaped_spellings() {
        let unc = r"\\server\share\élève";
        for path in [
            r"\\server\share\élève",
            r"\\?\UNC\server\share\élève",
            r"\\\\server\\share\\\u00e9l\u00E8ve",
            "file://server/share/%c3%A9l%C3%a8ve",
        ] {
            assert!(
                home(unc, &format!("{path}/child"))
                    .unwrap()
                    .ends_with("{home}/child")
            );
        }
        assert_eq!(
            home(r"C:\Users\é x", "file:///c:/Users/%c3%a9%20x/file").unwrap(),
            "file:///{home}/file"
        );
    }

    #[test]
    fn windows_case_folding_does_not_create_unicode_escapes() -> Result<()> {
        for home_path in [r"C:\Users\é x", r"\\host\share\Users\é x"] {
            assert!(home(home_path, r"Users/é x\U0041").is_err());
            assert_eq!(home(home_path, r"Users/é x\u0041")?, r"Users/é x\u0041");
        }
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn both_spellings_of_linked_directories_are_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("canonical");
        std::fs::create_dir(&target).unwrap();
        let alias = dir.path().join("alias");
        std::os::unix::fs::symlink(&target, &alias).unwrap();
        let text = format!(
            "{}/a {}/b",
            alias.display(),
            target.canonicalize().unwrap().display()
        );
        assert_eq!(
            home(alias.to_str().unwrap(), &text).unwrap(),
            "{home}/a {home}/b"
        );
    }

    #[test]
    fn residual_boundary_uses_one_decoded_layer() -> Result<()> {
        for home_path in [
            "/work/parent/name",
            r"C:\Parent\Name",
            r"\\host\share\Parent\Name",
        ] {
            for tail in ["%2f", "%252f", "%2541", "%5cu0041", ".%2541"] {
                let report = format!("alias:parent/name{tail}");
                assert!(home(home_path, &report).is_err());
            }
            for tail in ["%41", r"\u0041", ".%41"] {
                let report = format!("alias:parent/name{tail}");
                assert_eq!(home(home_path, &report)?, report);
            }
        }
        Ok(())
    }

    #[test]
    fn unc_report_with_literal_home_component_is_refused() {
        let [mode, report @ ..] = include_bytes!("../../../fuzz/corpus/report_paths/unc-boundary");
        assert_eq!(*mode, b'U');
        assert!(
            substitute(
                "report",
                report,
                [(Some(Path::new(r"\\server\share\Users\é x")), "{home}")]
            )
            .is_err()
        );
    }

    #[test]
    fn unknown_prefix_with_identifying_component_is_refused() {
        for report in [
            r"Z:\other\Users\jos\u00e9\x",
            "file:///z:/other/USERS/JO%53%c3%89/x",
            r"Z:\\other\\Users\\José)",
            "alias:Users/José;",
        ] {
            let err = home(r"C:\Users\José", report).unwrap_err().to_string();
            assert!(
                err.contains("a1-test/report") && err.contains("josé"),
                "{err}"
            );
        }
        for text in [
            "Z:/other/José/x",
            "xUsers/José/",
            "Users/José.txt",
            "Users/José-%61",
        ] {
            assert_eq!(home(r"C:\Users\José", text).unwrap(), text);
        }
        assert!(
            substitute(
                "key",
                b"detached local-%78YZ suffix",
                [(Some(Path::new("/tmp/local-xYZ")), "{attempt}")]
            )
            .is_err()
        );
    }
}
