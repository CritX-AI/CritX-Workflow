//! Whole-document checks. Keep object names only while counting duplicates in that object.
#![forbid(unsafe_code)]
use std::{
    borrow::Cow,
    collections::HashSet,
    io::{self, Read, Write},
    iter::Peekable,
    str::Chars,
};

// The sender passes the original bytes, including any Unicode encoding signature.
fn text(bytes: &[u8]) -> Option<Cow<'_, str>> {
    let (bytes, width, little) = match bytes {
        [0xff, 0xfe, 0, 0, tail @ ..] => (tail, 4, true),
        [0, 0, 0xfe, 0xff, tail @ ..] => (tail, 4, false),
        [0xff, 0xfe, tail @ ..] => (tail, 2, true),
        [0xfe, 0xff, tail @ ..] => (tail, 2, false),
        [0, 0, _, _, ..] => (bytes, 4, false),
        [_, 0, 0, 0, ..] => (bytes, 4, true),
        [0, _, ..] => (bytes, 2, false),
        [_, 0, ..] => (bytes, 2, true),
        _ => {
            return std::str::from_utf8(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes))
                .ok()
                .map(Cow::Borrowed);
        }
    };
    if !bytes.len().is_multiple_of(width) {
        return None;
    }
    let decoded = if width == 2 {
        let units = bytes.as_chunks::<2>().0.iter().map(|&pair| {
            if little {
                u16::from_le_bytes(pair)
            } else {
                u16::from_be_bytes(pair)
            }
        });
        char::decode_utf16(units)
            .collect::<Result<String, _>>()
            .ok()?
    } else {
        bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|&quad| {
                char::from_u32(if little {
                    u32::from_le_bytes(quad)
                } else {
                    u32::from_be_bytes(quad)
                })
            })
            .collect::<Option<String>>()?
    };
    Some(Cow::Owned(decoded))
}

struct Frame {
    end: char,
    names: Option<HashSet<Vec<u16>>>,
}

struct Scanner<'a> {
    chars: Peekable<Chars<'a>>,
    keys: bool,
    duplicates: usize,
}

impl Scanner<'_> {
    fn space(&mut self) {
        while self
            .chars
            .next_if(|c| matches!(c, ' ' | '\n' | '\r' | '\t'))
            .is_some()
        {}
    }

    fn digits(&mut self) -> Option<usize> {
        self.chars.next_if(char::is_ascii_digit)?;
        let mut len = 1;
        while self.chars.next_if(char::is_ascii_digit).is_some() {
            len += 1;
        }
        Some(len)
    }

    fn number(&mut self) -> Option<()> {
        self.chars.next_if_eq(&'-');
        let digits = if self.chars.next_if_eq(&'0').is_some() {
            1
        } else {
            self.digits()?
        };
        let fraction = self.chars.next_if_eq(&'.').is_some();
        if fraction {
            self.digits()?;
        }
        if self.chars.next_if(|c| matches!(c, 'e' | 'E')).is_some() {
            self.chars.next_if(|c| matches!(c, '+' | '-'));
            self.digits()?;
        } else if !fraction && digits > 4300 {
            // Preserve the installed scanner's decimal integer conversion bound.
            return None;
        }
        Some(())
    }

    // UTF-16 units compare escaped surrogate pairs and literal scalar values alike.
    fn string(&mut self, keep: bool) -> Option<Vec<u16>> {
        self.chars.next_if_eq(&'"')?;
        let mut key = Vec::new();
        loop {
            let c = match self.chars.next()? {
                '"' => return Some(key),
                '\\' => match self.chars.next()? {
                    c @ ('"' | '\\' | '/') => c,
                    'b' => '\x08',
                    'f' => '\x0c',
                    'n' => '\n',
                    'r' => '\r',
                    't' => '\t',
                    'u' => {
                        let mut unit = 0;
                        for _ in 0..4 {
                            unit = (unit << 4)
                                | u16::try_from(self.chars.next()?.to_digit(16)?).ok()?;
                        }
                        if keep {
                            key.push(unit);
                        }
                        continue;
                    }
                    _ => return None,
                },
                '\0'..='\x1f' => return None,
                c => c,
            };
            if keep {
                key.extend_from_slice(c.encode_utf16(&mut [0; 2]));
            }
        }
    }

    fn scalar(&mut self) -> Option<()> {
        match self.chars.peek()? {
            '"' => {
                self.string(false)?;
            }
            '-' | '0'..='9' => self.number()?,
            c => {
                let literal = match c {
                    't' => "true",
                    'f' => "false",
                    'n' => "null",
                    _ => return None,
                };
                for expected in literal.chars() {
                    self.chars.next_if_eq(&expected)?;
                }
            }
        }
        Some(())
    }

    fn value(&mut self) -> Option<()> {
        let mut stack = Vec::<Frame>::new();
        loop {
            self.space();
            if let Some(Frame { end: '}', names }) = stack.last_mut() {
                let key = self.string(names.is_some())?;
                if let Some(names) = names
                    && !names.insert(key)
                {
                    self.duplicates += 1;
                }
                self.space();
                self.chars.next_if_eq(&':')?;
                self.space();
            }

            if let Some(open) = self.chars.next_if(|c| matches!(c, '{' | '[')) {
                if stack.len() == 990 {
                    return None;
                }
                let end = if open == '{' { '}' } else { ']' };
                self.space();
                if self.chars.next_if_eq(&end).is_none() {
                    stack.push(Frame {
                        end,
                        names: (self.keys && open == '{').then(HashSet::new),
                    });
                    continue;
                }
            } else {
                self.scalar()?;
            }

            // Only a freshly opened container may be empty. A comma requires another value.
            loop {
                let Some(frame) = stack.last() else {
                    return Some(());
                };
                self.space();
                if self.chars.next_if_eq(&frame.end).is_none() {
                    self.chars.next_if_eq(&',')?;
                    break;
                }
                stack.pop();
            }
        }
    }
}

pub(crate) fn scan(bytes: &[u8], keys: bool) -> Option<usize> {
    let document = text(bytes)?;
    let mut scanner = Scanner {
        chars: document.chars().peekable(),
        keys,
        duplicates: 0,
    };
    scanner.value()?;
    scanner.space();
    scanner.chars.next().is_none().then_some(scanner.duplicates)
}

fn main() -> io::Result<()> {
    let mut args = std::env::args_os().skip(1);
    let keys = match args.next().as_deref().and_then(std::ffi::OsStr::to_str) {
        Some("json-keys") => true,
        Some("json-syntax") => false,
        _ => return Err(io::Error::other("select json-keys or json-syntax")),
    };
    if args.next().is_some() {
        return Err(io::Error::other("unexpected scanner argument"));
    }
    let mut input = Vec::new();
    io::stdin().take((64 << 20) + 1).read_to_end(&mut input)?;
    if input.len() > 64 << 20 {
        return Err(io::Error::other("subject exceeds 64 MiB"));
    }
    let result = scan(&input, keys);
    let mut output = io::stdout().lock();
    if keys {
        let finding = match result {
            None => r#"{"code":"invalid-json","count":1}"#.into(),
            Some(0) => String::new(),
            Some(count) => format!(r#"{{"code":"duplicate-key","count":{count}}}"#),
        };
        writeln!(output, r#"{{"findings":[{finding}]}}"#)
    } else {
        let finding = if result.is_none() {
            r#"{"ruleId": "syntax", "level": "error", "message": {"text": "Invalid JSON"}, "locations": [{"physicalLocation": {"artifactLocation": {"uri": "subject.json"}}}]}"#
        } else {
            ""
        };
        writeln!(
            output,
            r#"{{"version": "2.1.0", "runs": [{{"tool": {{"driver": {{"name": "json-syntax"}}}}, "invocations": [{{"executionSuccessful": true}}], "results": [{finding}]}}]}}"#
        )
    }
}
