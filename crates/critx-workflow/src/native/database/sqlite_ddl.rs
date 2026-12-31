// SPDX-License-Identifier: SUL-1.0
//! SQLite's catalog does not expose constraint names or FK deferral. Read only
//! this native catalog DDL, admit the closed ordinary-table grammar, and cross
//! check column/type/flag facts with engine pragmas. Never execute captured DDL.
use super::*;
#[derive(Clone)]
struct Token {
    text: String,
    quoted: bool,
    start: usize,
    end: usize,
}
impl std::fmt::Debug for Token {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Token").finish_non_exhaustive()
    }
}
fn tokens(sql: &str, limits: Limits) -> Result<Vec<Token>> {
    if sql.len() as u64 > limits.schema_bytes {
        return Err(limit());
    }
    let token_limit = (limits.rss_bytes.saturating_sub(limits.sort_run_bytes)
        / 4
        / (size_of::<Token>() as u64 + 48))
        .min(limits.schema_bytes / 16);
    let b = sql.as_bytes();
    let mut i = 0;
    let mut out = Vec::new();
    while i < b.len() {
        if b[i].is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if b[i..].starts_with(b"--") {
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b[i..].starts_with(b"/*") {
            i += 2;
            while i + 1 < b.len() && !b[i..].starts_with(b"*/") {
                i += 1;
            }
            if i + 1 >= b.len() {
                return Err(unsupported());
            }
            i += 2;
            continue;
        }
        let start = i;
        let mut text = String::new();
        let quoted = matches!(b[i], b'\'' | b'"' | b'`' | b'[');
        if quoted {
            let close = if b[i] == b'[' { b']' } else { b[i] };
            i += 1;
            let content = i;
            let mut at = content;
            loop {
                if i >= b.len() {
                    return Err(unsupported());
                }
                if b[i] == close {
                    text.push_str(&sql[at..i]);
                    i += 1;
                    if close != b']' && i < b.len() && b[i] == close {
                        text.push(close as char);
                        i += 1;
                        at = i;
                        continue;
                    }
                    break;
                }
                i += 1;
            }
        } else if b"(),;.".contains(&b[i]) {
            text.push(b[i] as char);
            i += 1;
        } else {
            while i < b.len() && !b[i].is_ascii_whitespace() && !b"(),;.\"'`[".contains(&b[i]) {
                i += 1;
            }
            if i == start {
                return Err(unsupported());
            }
            text.push_str(&sql[start..i]);
        }
        if out.len() as u64 >= token_limit {
            return Err(limit());
        }
        out.push(Token {
            text,
            quoted,
            start,
            end: i,
        });
    }
    Ok(out)
}
fn unsupported() -> regen_core::Error {
    regen_db::unsupported(
        "unsupported_schema_object",
        "SQLite catalog DDL is outside ordinary declared columns and primary/unique/foreign-key constraints",
    )
}
struct Parser<'a> {
    tokens: Vec<Token>,
    at: usize,
    sql: &'a str,
    limits: Limits,
    serial: u64,
}
impl Parser<'_> {
    fn eat(&mut self, s: &str) -> bool {
        if self
            .tokens
            .get(self.at)
            .is_some_and(|t| !t.quoted && t.text.eq_ignore_ascii_case(s))
        {
            self.at += 1;
            true
        } else {
            false
        }
    }
    fn need(&mut self, s: &str) -> Result<()> {
        if self.eat(s) {
            Ok(())
        } else {
            Err(unsupported())
        }
    }
    fn name(&mut self) -> Result<String> {
        let t = self.tokens.get(self.at).ok_or_else(unsupported)?;
        if !t.quoted && ["(", ")", ",", ";", "."].contains(&t.text.as_str()) {
            return Err(unsupported());
        }
        identifier(&t.text, self.limits)?;
        self.at += 1;
        Ok(t.text.clone())
    }
    fn cols(&mut self) -> Result<Vec<String>> {
        self.need("(")?;
        let mut names = vec![self.name()?];
        while self.eat(",") {
            names.push(self.name()?);
            if names.len() as u64 > self.limits.columns {
                return Err(limit());
            }
        }
        self.need(")")?;
        Ok(names)
    }
    fn action(&mut self) -> Result<String> {
        if self.eat("NO") {
            self.need("ACTION")?;
            Ok("no_action".into())
        } else if self.eat("SET") {
            if self.eat("NULL") {
                Ok("set_null".into())
            } else {
                self.need("DEFAULT")?;
                Ok("set_default".into())
            }
        } else if self.eat("CASCADE") {
            Ok("cascade".into())
        } else {
            self.need("RESTRICT")?;
            Ok("restrict".into())
        }
    }
    fn constraint(
        &mut self,
        kind: &str,
        name: Option<String>,
        cols: Vec<String>,
        schema: &str,
    ) -> Result<Json> {
        self.serial += 1;
        let name = name.unwrap_or_else(|| format!("{kind}-{}", self.serial));
        let mut fields = vec![
            ("kind", Json::string(kind)),
            ("name", Json::string(name)),
            (
                "columns",
                Json::Array(cols.into_iter().map(Json::string).collect()),
            ),
        ];
        if kind == "unique" {
            fields.push(("nulls_distinct", Json::Bool(true)));
        }
        if kind == "foreign_key" {
            self.need("REFERENCES")?;
            let table = self.name()?;
            let referenced = if self
                .tokens
                .get(self.at)
                .is_some_and(|t| !t.quoted && t.text == "(")
            {
                self.cols()?
            } else {
                Vec::new()
            };
            let mut delete = "no_action".to_string();
            let mut update = delete.clone();
            let mut deferred = false;
            let mut deferrable = false;
            loop {
                if self.eat("ON") {
                    if self.eat("DELETE") {
                        delete = self.action()?;
                    } else {
                        self.need("UPDATE")?;
                        update = self.action()?;
                    }
                } else if self.eat("MATCH") {
                    if !self.eat("SIMPLE") {
                        return Err(unsupported());
                    }
                } else if self.eat("DEFERRABLE") {
                    deferrable = true;
                    if self.eat("INITIALLY") {
                        deferred = if self.eat("DEFERRED") {
                            true
                        } else {
                            self.need("IMMEDIATE")?;
                            false
                        };
                    }
                } else if self.eat("NOT") {
                    self.need("DEFERRABLE")?;
                    if self.eat("INITIALLY") {
                        if !self.eat("IMMEDIATE") {
                            return Err(unsupported());
                        }
                    }
                } else {
                    break;
                }
            }
            fields.extend([
                ("referenced_schema", Json::string(schema)),
                ("referenced_table", Json::string(table)),
                (
                    "referenced_columns",
                    Json::Array(referenced.into_iter().map(Json::string).collect()),
                ),
                ("on_delete", Json::string(delete)),
                ("on_update", Json::string(update)),
                ("match", Json::string("simple")),
                ("deferrable", Json::Bool(deferrable)),
                ("initially_deferred", Json::Bool(deferred)),
            ]);
        }
        Ok(Json::object(fields))
    }
}
/// DDL-derived constraints and flags, plus engine-normalized declared types are
/// cross checked by the caller. Unsupported expressions never enter a schema.
pub(super) fn parse(
    sql: &str,
    r: &Relation,
    limits: Limits,
) -> Result<(Vec<Json>, Vec<(String, String, bool)>, bool, bool)> {
    let mut p = Parser {
        tokens: tokens(sql, limits)?,
        at: 0,
        sql,
        limits,
        serial: 0,
    };
    p.need("CREATE")?;
    p.need("TABLE")?;
    if p.eat("IF") {
        p.need("NOT")?;
        p.need("EXISTS")?;
    }
    let mut table = p.name()?;
    if p.eat(".") {
        if table != r.schema {
            return Err(unsupported());
        }
        table = p.name()?;
    }
    if table != r.table {
        return Err(unsupported());
    }
    p.need("(")?;
    let mut constraints = Vec::new();
    let mut columns = Vec::new();
    loop {
        let named = if p.eat("CONSTRAINT") {
            Some(p.name()?)
        } else {
            None
        };
        if p.eat("PRIMARY") {
            p.need("KEY")?;
            let cols = p.cols()?;
            constraints.push(p.constraint("primary_key", named, cols, &r.schema)?);
        } else if p.eat("UNIQUE") {
            let cols = p.cols()?;
            constraints.push(p.constraint("unique", named, cols, &r.schema)?);
        } else if p.eat("FOREIGN") {
            p.need("KEY")?;
            let cols = p.cols()?;
            constraints.push(p.constraint("foreign_key", named, cols, &r.schema)?);
        } else {
            if named.is_some() {
                return Err(unsupported());
            }
            let name = p.name()?;
            let start = p.at;
            let mut depth = 0;
            while let Some(t) = p.tokens.get(p.at) {
                if depth == 0
                    && !t.quoted
                    && [
                        ",",
                        ")",
                        "CONSTRAINT",
                        "PRIMARY",
                        "NOT",
                        "NULL",
                        "UNIQUE",
                        "REFERENCES",
                        "CHECK",
                        "DEFAULT",
                        "COLLATE",
                        "GENERATED",
                        "AS",
                    ]
                    .iter()
                    .any(|s| t.text.eq_ignore_ascii_case(s))
                {
                    break;
                }
                if !t.quoted && t.text == "(" {
                    depth += 1;
                } else if !t.quoted && t.text == ")" {
                    if depth == 0 {
                        break;
                    }
                    depth -= 1;
                }
                p.at += 1;
            }
            if depth != 0 {
                return Err(unsupported());
            }
            let declared = if start == p.at {
                String::new()
            } else {
                p.sql[p.tokens[start].start..p.tokens[p.at - 1].end]
                    .trim()
                    .to_owned()
            };
            let mut nullable = true;
            loop {
                let named = if p.eat("CONSTRAINT") {
                    Some(p.name()?)
                } else {
                    None
                };
                if p.eat("NOT") {
                    p.need("NULL")?;
                    nullable = false;
                } else if p.eat("NULL") {
                } else if p.eat("PRIMARY") {
                    p.need("KEY")?;
                    if p.eat("DESC") {
                        return Err(unsupported());
                    }
                    p.eat("ASC");
                    constraints.push(p.constraint(
                        "primary_key",
                        named,
                        vec![name.clone()],
                        &r.schema,
                    )?);
                } else if p.eat("UNIQUE") {
                    constraints.push(p.constraint(
                        "unique",
                        named,
                        vec![name.clone()],
                        &r.schema,
                    )?);
                } else if p
                    .tokens
                    .get(p.at)
                    .is_some_and(|t| !t.quoted && t.text.eq_ignore_ascii_case("REFERENCES"))
                {
                    constraints.push(p.constraint(
                        "foreign_key",
                        named,
                        vec![name.clone()],
                        &r.schema,
                    )?);
                } else {
                    if named.is_some() {
                        return Err(unsupported());
                    }
                    break;
                }
            }
            columns.push((name, declared, nullable));
            if columns.len() as u64 > limits.columns {
                return Err(limit());
            }
        }
        if p.eat(",") {
            continue;
        }
        p.need(")")?;
        break;
    }
    let mut strict = false;
    let mut without = false;
    loop {
        if p.eat("STRICT") {
            if strict {
                return Err(unsupported());
            }
            strict = true;
        } else if p.eat("WITHOUT") {
            p.need("ROWID")?;
            if without {
                return Err(unsupported());
            }
            without = true;
        } else {
            break;
        }
        if !p.eat(",") {
            break;
        }
    }
    p.eat(";");
    if p.at != p.tokens.len() {
        return Err(unsupported());
    }
    Ok((constraints, columns, strict, without))
}
