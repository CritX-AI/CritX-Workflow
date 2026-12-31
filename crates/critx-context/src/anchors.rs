//! Extract bounded, sorted hints from folded observations.
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeSet;

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct MechanicalAnchors {
    pub paths: BTreeSet<String>,
    pub tools: BTreeSet<String>,
    pub diagnostic_codes: BTreeSet<String>,
    pub git_digests: BTreeSet<String>,
}

fn add(set: &mut BTreeSet<String>, token: &str) {
    if set.len() < 6 && (1..=96).contains(&token.len()) && !token.chars().any(char::is_control) {
        set.insert(token.to_owned());
    }
}

impl MechanicalAnchors {
    fn scan(&mut self, text: &str) {
        for token in text.split(|c: char| c.is_whitespace() || "[](){}<>,:;`'\"=".contains(c)) {
            if token.len() > 96 || token.is_empty() {
                continue;
            }
            if (7..=64).contains(&token.len()) && token.bytes().all(|b| b.is_ascii_hexdigit()) {
                add(&mut self.git_digests, token);
            } else if token
                .split_once(|c: char| c.is_ascii_digit())
                .is_some_and(|(key, rest)| {
                    !key.is_empty()
                        && key.bytes().all(|b| b.is_ascii_uppercase() || b == b'-')
                        && rest.bytes().all(|b| b.is_ascii_digit())
                })
                || token.starts_with("CX-")
            {
                add(&mut self.diagnostic_codes, token);
            } else if (token.contains('/')
                || token.contains('\\')
                || token.rsplit_once('.').is_some_and(|(name, ext)| {
                    !name.is_empty()
                        && !ext.is_empty()
                        && ext.bytes().all(|b| b.is_ascii_alphabetic())
                }))
                && !token.starts_with("//")
            {
                add(&mut self.paths, token);
            }
        }
    }

    fn visit(&mut self, value: &Value) {
        match value {
            Value::String(s) => self.scan(s),
            Value::Array(values) => {
                for v in values {
                    self.visit(v);
                }
            }
            Value::Object(object) => {
                let tool = object
                    .get("toolName")
                    .or_else(|| {
                        (object.get("type").and_then(Value::as_str) == Some("toolCall"))
                            .then(|| object.get("name"))
                            .flatten()
                    })
                    .and_then(Value::as_str);
                if let Some(name) = tool {
                    add(&mut self.tools, name);
                    if name.len() <= 80
                        && let Some(exit) = object
                            .get("exitCode")
                            .or_else(|| value.pointer("/details/exitCode"))
                            .and_then(Value::as_i64)
                    {
                        add(&mut self.tools, &format!("{name} exit={exit}"));
                    }
                }
                for (key, v) in object {
                    // Archive provenance digests are not Git identifiers.
                    if key == "critxSource" {
                        continue;
                    }
                    if matches!(key.as_str(), "path" | "file" | "file_path" | "filePath")
                        && let Some(s) = v.as_str()
                    {
                        add(&mut self.paths, s);
                    }
                    self.visit(v);
                }
            }
            _ => {}
        }
    }

    pub(crate) fn collect(messages: &[Value]) -> Self {
        let mut anchors = Self::default();
        for m in messages {
            anchors.visit(m);
        }
        anchors
    }
}

#[test]
fn hints_are_mechanical_and_bounded() {
    let hints = MechanicalAnchors::collect(&[
        serde_json::json!({"role":"toolResult","toolName":"build","exitCode":1,"content":"error[E0425] at src/main.rs:13 deadbee1 deadbee2 src/main.rs"}),
    ]);
    assert!(hints.paths.contains("src/main.rs"));
    assert!(hints.tools.contains("build exit=1"));
    assert!(hints.diagnostic_codes.contains("E0425"));
    assert_eq!(hints.git_digests.len(), 2);
}
