use std::{borrow::Cow, path::Path};

// Decode one layer, including mixed percent bytes and JSON UTF-16 escapes.
fn decoded(mut text: &[u8]) -> Cow<'_, [u8]> {
    fn hex(bytes: &[u8]) -> Option<u16> {
        bytes.iter().try_fold(0u16, |n, &b| {
            Some(n * 16 + char::from(b).to_digit(16)? as u16)
        })
    }
    if !text.contains(&b'%') && !text.windows(2).any(|p| p == br"\u") {
        return Cow::Borrowed(text);
    }
    let mut out = Vec::with_capacity(text.len());
    while let Some((&ch, rest)) = text.split_first() {
        if ch == b'%'
            && let Some((pair, tail)) = rest.split_at_checked(2)
            && let Some(byte) = hex(pair)
        {
            out.push(byte as u8);
            text = tail;
            continue;
        }
        if let Some((digits, tail)) = text
            .strip_prefix(br"\u")
            .and_then(|r| r.split_at_checked(4))
            && let Some(unit) = hex(digits)
        {
            let pair = tail
                .strip_prefix(br"\u")
                .and_then(|r| r.split_at_checked(4));
            let second = pair.and_then(|(digits, _)| hex(digits));
            let mut scalars = char::decode_utf16([unit].into_iter().chain(second));
            if let Some(Ok(c)) = scalars.next() {
                out.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes());
                text = if c.len_utf16() == 2 {
                    pair.map_or(tail, |(_, r)| r)
                } else {
                    tail
                };
                continue;
            }
        }
        out.push(ch);
        text = rest;
    }
    Cow::Owned(out)
}

fn name_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '-' | '_' | '~')
}

pub fn report(input: &[u8]) {
    let Some((&mode, report)) = input.split_first() else {
        return;
    };
    let (path, needles, fold) = match mode {
        b'D' => (
            r"C:\Users\é x",
            ["users/é x", r"users\é x", r"users\\é x"],
            true,
        ),
        b'U' => (
            r"\\server\share\Users\é x",
            ["users/é x", r"users\é x", r"users\\é x"],
            true,
        ),
        b'L' => (
            concat!(env!("CARGO_MANIFEST_DIR"), "/corpus/../corpus/report_paths"),
            [
                "corpus/report_paths",
                r"corpus\report_paths",
                r"corpus\\report_paths",
            ],
            false,
        ),
        _ => ("/work/é x", ["work/é x", r"work\é x", r"work\\é x"], false),
    };
    let canonical;
    let report = if mode == b'L' {
        canonical = [
            concat!(env!("CARGO_MANIFEST_DIR"), "/corpus/report_paths").as_bytes(),
            report,
        ]
        .concat();
        canonical.as_slice()
    } else {
        report
    };
    let Ok(clean) =
        super::report_paths::substitute("report", report, [(Some(Path::new(path)), "{home}")])
    else {
        return;
    };
    let bytes = decoded(&clean);
    let mut text = String::from_utf8_lossy(&bytes);
    if fold {
        text = text.to_lowercase().into();
    }
    for needle in needles {
        for (pos, component) in text.match_indices(needle) {
            let left = text.get(..pos).and_then(|s| s.chars().next_back());
            let mut right = text
                .get(pos + component.len()..)
                .into_iter()
                .flat_map(str::chars);
            let attached = left.is_some_and(|c| name_char(c) || c == '.')
                || right.next().is_some_and(|c| {
                    name_char(c) || (c == '.' && right.next().is_some_and(char::is_alphanumeric))
                });
            assert!(attached, "accepted report retained home components");
        }
    }
}
