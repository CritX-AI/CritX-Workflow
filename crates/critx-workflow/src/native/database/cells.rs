// SPDX-License-Identifier: SUL-1.0
//! Driver-owned scalar storage lends the owning shared DbCell/DbRow types.
//! This is not a JSON row IR; exact wire encodings remain in regen-db::views.
use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use regen_core::contracts::*;
pub(crate) enum Scalar<'a> {
    Null,
    Bool(bool),
    Int(String),
    Decimal(String, i64),
    Float(u64, u8),
    Text(&'a str),
    Bytes(&'a [u8]),
    Uuid(String),
    Date(String),
    Timestamp(String),
    Instant(String),
    Json(&'a str),
    Jsonb(&'a str),
}
impl std::fmt::Debug for Scalar<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Scalar").finish_non_exhaustive()
    }
}
impl Scalar<'_> {
    fn with_cell<T>(
        &self,
        budget: &Budget<'_>,
        f: impl FnOnce(&DbCell<'_>) -> Result<T>,
    ) -> Result<T> {
        match self {
            Self::Null => f(&DbCell::V0(&DbNull { t: DbNullT })),
            Self::Bool(v) => f(&DbCell::V1(&DbBool {
                t: DbBoolT,
                v: &Bool(*v),
            })),
            Self::Int(v) => f(&DbCell::V2(&DbInt { t: DbIntT, v })),
            Self::Decimal(c, e) => f(&DbCell::V3(&DbDecimal {
                t: DbDecimalT,
                c: &DecimalInteger(c),
                e: *e,
            })),
            Self::Float(bits, 32) => f(&DbCell::V4(&DbFloat32 {
                t: DbFloat32T,
                width: DbFloat32Width,
                bits: &format!("{:08x}", *bits as u32),
            })),
            Self::Float(bits, 64) => f(&DbCell::V5(&DbFloat64 {
                t: DbFloat64T,
                width: DbFloat64Width,
                bits: &format!("{bits:016x}"),
            })),
            Self::Float(_, _) => Err(invalid("unsupported_type", "native float width")),
            Self::Text(v) => f(&DbCell::V6(&DbText { t: DbTextT, v })),
            Self::Bytes(v) => f(&DbCell::V7(&DbBytes {
                t: DbBytesT,
                v: &STANDARD.encode(v),
            })),
            Self::Uuid(v) => f(&DbCell::V8(&DbUuid { t: DbUuidT, v })),
            Self::Date(days) => f(&DbCell::V9(&DbDate { t: DbDateT, days })),
            Self::Timestamp(us) => f(&DbCell::V10(&DbTimestamp {
                t: DbTimestampT,
                us,
            })),
            Self::Instant(us) => f(&DbCell::V11(&DbInstant { t: DbInstantT, us })),
            Self::Json(v) => f(&DbCell::V12(&DbJson { t: DbJsonT, v })),
            Self::Jsonb(v) => {
                with_jsonb(v, budget, |v| f(&DbCell::V13(&DbJsonb { t: DbJsonbT, v })))
            }
        }
    }
}
pub(crate) fn encode(
    values: &[Scalar<'_>],
    table: &Json,
    profile: &str,
    budget: &Budget<'_>,
) -> Result<(Vec<u8>, regen_db::cell::Losses)> {
    struct Link<'a> {
        cell: &'a DbCell<'a>,
        previous: Option<&'a Link<'a>>,
    }
    fn row(
        values: &[Scalar<'_>],
        previous: Option<&Link<'_>>,
        table: &Json,
        profile: &str,
        budget: &Budget<'_>,
    ) -> Result<(Vec<u8>, regen_db::cell::Losses)> {
        budget.check()?;
        if let Some((first, rest)) = values.split_first() {
            first.with_cell(budget, |cell| {
                row(rest, Some(&Link { cell, previous }), table, profile, budget)
            })
        } else {
            let mut refs = Vec::new();
            let mut current = previous;
            while let Some(link) = current {
                refs.push(link.cell);
                current = link.previous;
            }
            refs.reverse();
            regen_db::views::row(&DbRow(&refs), table, profile, budget)
        }
    }
    row(values, None, table, profile, budget)
}
/// Exact decimal lexical conversion, including retained fractional scale. PG's
/// binary numeric dscale is converted without a floating-point intermediate.
pub(crate) fn decimal(text: &str, budget: &Budget<'_>) -> Result<(String, i64)> {
    if text.len() as u64 > budget.limits.decoded_cell_bytes {
        return Err(limit());
    }
    let (mantissa, exponent) = if let Some(i) = text.find(['e', 'E']) {
        (
            &text[..i],
            text[i + 1..]
                .parse::<i64>()
                .map_err(|_| invalid("unsupported_type", "numeric exponent"))?,
        )
    } else {
        (text, 0)
    };
    let negative = mantissa.starts_with('-');
    let digits = mantissa.strip_prefix('-').unwrap_or(mantissa);
    let fraction = digits.find('.').map_or(0, |i| digits.len() - i - 1);
    if digits.is_empty()
        || digits.bytes().any(|c| !c.is_ascii_digit() && c != b'.')
        || digits.bytes().filter(|c| *c == b'.').count() > 1
    {
        return Err(invalid("unsupported_type", "finite exact numeric required"));
    }
    let mut c = digits.replace('.', "");
    let first = c
        .bytes()
        .position(|c| c != b'0')
        .unwrap_or(c.len().saturating_sub(1));
    c.drain(..first);
    if negative && c != "0" {
        c.insert(0, '-');
    }
    let e = exponent.checked_sub(fraction as i64).ok_or_else(limit)?;
    if c.trim_start_matches('-').len() as u64 > budget.limits.coefficient_digits
        || e.unsigned_abs() > budget.limits.exponent_abs
    {
        return Err(limit());
    }
    Ok((c, e))
}
// Owned native JSONB nodes retain exact decimal text, never f64 or a row model.
enum JsonbStorage {
    Null,
    Bool(bool),
    String(String),
    Decimal(String, i64),
    Array(Vec<JsonbStorage>),
    Object(Vec<(String, JsonbStorage)>),
}
fn jsonb_storage(text: &str, budget: &Budget<'_>, depth: u64) -> Result<JsonbStorage> {
    budget.check()?;
    if depth > budget.limits.depth {
        return Err(limit());
    }
    let raw = text.trim();
    Ok(if raw == "null" {
        JsonbStorage::Null
    } else if raw == "true" || raw == "false" {
        JsonbStorage::Bool(raw == "true")
    } else if raw.starts_with('"') {
        JsonbStorage::String(serde_json::from_str(raw).map_err(db_error)?)
    } else if raw.starts_with('[') {
        let values: Vec<&serde_json::value::RawValue> =
            serde_json::from_str(raw).map_err(db_error)?;
        JsonbStorage::Array(
            values
                .iter()
                .map(|v| jsonb_storage(v.get(), budget, depth + 1))
                .collect::<Result<_>>()?,
        )
    } else if raw.starts_with('{') {
        let values: std::collections::BTreeMap<String, &serde_json::value::RawValue> =
            serde_json::from_str(raw).map_err(db_error)?;
        JsonbStorage::Object(
            values
                .into_iter()
                .map(|(k, v)| Ok((k, jsonb_storage(v.get(), budget, depth + 1)?)))
                .collect::<Result<_>>()?,
        )
    } else {
        let (c, e) = decimal(raw, budget)?;
        JsonbStorage::Decimal(c, e)
    })
}
enum Node<'a> {
    Null(JsonbNull),
    Bool(JsonbBool<'a>),
    String(JsonbString<'a>),
    Decimal(JsonbDecimal<'a>),
    Array(JsonbArray<'a>),
    Object(JsonbObject<'a>),
}
impl Node<'_> {
    fn view(&self) -> JsonbNode<'_> {
        match self {
            Self::Null(v) => JsonbNode::V0(v),
            Self::Bool(v) => JsonbNode::V1(v),
            Self::String(v) => JsonbNode::V2(v),
            Self::Decimal(v) => JsonbNode::V3(v),
            Self::Array(v) => JsonbNode::V4(v),
            Self::Object(v) => JsonbNode::V5(v),
        }
    }
}
fn with_jsonb<T>(
    text: &str,
    budget: &Budget<'_>,
    f: impl FnOnce(&JsonbNode<'_>) -> Result<T>,
) -> Result<T> {
    // Count lexical nodes/depth without allocating. RawValue children borrow the
    // original native packet; nesting never duplicates a large lexical subtree.
    // The per-node reservation covers owned views and all breadth-level vectors.
    let mut charge = (text.len() as u64).checked_mul(2).ok_or_else(limit)?;
    let mut string = false;
    let mut escaped = false;
    let mut depth = 0u64;
    for byte in text.bytes() {
        budget.check()?;
        if string {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                string = false;
            }
            continue;
        }
        match byte {
            b'"' => {
                string = true;
                charge = charge.checked_add(512).ok_or_else(limit)?;
            }
            b'[' | b'{' => {
                depth = depth.checked_add(1).ok_or_else(limit)?;
                if depth > budget.limits.depth {
                    return Err(limit());
                }
                charge = charge.checked_add(512).ok_or_else(limit)?;
            }
            b']' | b'}' => {
                depth = depth
                    .checked_sub(1)
                    .ok_or_else(|| invalid("unsupported_type", "malformed native JSONB nesting"))?
            }
            b' ' | b'\r' | b'\n' | b'\t' | b',' | b':' => {}
            _ => charge = charge.checked_add(512).ok_or_else(limit)?,
        }
        if charge > budget.working_bytes()? {
            return Err(limit());
        }
    }
    if string || depth != 0 {
        return Err(invalid(
            "unsupported_type",
            "malformed native JSONB lexical closure",
        ));
    }
    let root = jsonb_storage(text, budget, 0)?;
    let mut levels = vec![vec![&root]];
    loop {
        let mut next = Vec::new();
        for node in levels.last().ok_or_else(limit)? {
            match node {
                JsonbStorage::Array(v) => next.extend(v.iter()),
                JsonbStorage::Object(v) => next.extend(v.iter().map(|(_, v)| v)),
                _ => {}
            }
        }
        if next.is_empty() {
            break;
        }
        if levels.len() as u64 > budget.limits.depth {
            return Err(limit());
        }
        levels.push(next);
    }
    fn build(
        values: &[&JsonbStorage],
        children: &[&JsonbNode<'_>],
        consume: &mut dyn FnMut(&[&JsonbNode<'_>]) -> Result<()>,
    ) -> Result<()> {
        let booleans = values
            .iter()
            .map(|v| Bool(matches!(v, JsonbStorage::Bool(true))))
            .collect::<Vec<_>>();
        let coefficients = values
            .iter()
            .map(|v| {
                DecimalInteger(match v {
                    JsonbStorage::Decimal(c, _) => c.as_str(),
                    _ => "0",
                })
            })
            .collect::<Vec<_>>();
        let decimals = values
            .iter()
            .enumerate()
            .map(|(i, v)| JsonbDecimalValue {
                c: &coefficients[i],
                e: match v {
                    JsonbStorage::Decimal(_, e) => *e,
                    _ => 0,
                },
            })
            .collect::<Vec<_>>();
        let mut at = 0;
        let mut ranges = Vec::new();
        let mut objects = Vec::new();
        for value in values {
            let count = match value {
                JsonbStorage::Array(v) => v.len(),
                JsonbStorage::Object(v) => v.len(),
                _ => 0,
            };
            let end = at + count;
            let selected = children.get(at..end).ok_or_else(limit)?;
            ranges.push(selected);
            let mut entries = Vec::new();
            if let JsonbStorage::Object(v) = value {
                for ((key, _), child) in v.iter().zip(selected) {
                    entries.push(JsonbEntry { key, value: child });
                }
            }
            objects.push(entries);
            at = end;
        }
        if at != children.len() {
            return Err(invalid("inconsistent_snapshot", "JSONB child closure"));
        }
        let object_refs = objects
            .iter()
            .map(|v| v.iter().collect::<Vec<_>>())
            .collect::<Vec<_>>();
        let owned = values
            .iter()
            .enumerate()
            .map(|(i, v)| match v {
                JsonbStorage::Null => Node::Null(JsonbNull {
                    kind: JsonbNullKind,
                }),
                JsonbStorage::Bool(_) => Node::Bool(JsonbBool {
                    kind: JsonbBoolKind,
                    value: &booleans[i],
                }),
                JsonbStorage::String(v) => Node::String(JsonbString {
                    kind: JsonbStringKind,
                    value: v,
                }),
                JsonbStorage::Decimal(_, _) => Node::Decimal(JsonbDecimal {
                    kind: JsonbDecimalKind,
                    value: &decimals[i],
                }),
                JsonbStorage::Array(_) => Node::Array(JsonbArray {
                    kind: JsonbArrayKind,
                    value: ranges[i],
                }),
                JsonbStorage::Object(_) => Node::Object(JsonbObject {
                    kind: JsonbObjectKind,
                    value: &object_refs[i],
                }),
            })
            .collect::<Vec<_>>();
        let views = owned.iter().map(Node::view).collect::<Vec<_>>();
        let refs = views.iter().collect::<Vec<_>>();
        consume(&refs)
    }
    fn layer(
        levels: &[Vec<&JsonbStorage>],
        depth: usize,
        consume: &mut dyn FnMut(&[&JsonbNode<'_>]) -> Result<()>,
    ) -> Result<()> {
        if depth + 1 < levels.len() {
            layer(levels, depth + 1, &mut |children| {
                build(&levels[depth], children, consume)
            })
        } else {
            build(&levels[depth], &[], consume)
        }
    }
    let mut callback = Some(f);
    let mut result = None;
    layer(&levels, 0, &mut |nodes| {
        let callback = callback
            .take()
            .ok_or_else(|| invalid("inconsistent_snapshot", "duplicate JSONB root"))?;
        result = Some(callback(nodes.first().ok_or_else(limit)?)?);
        Ok(())
    })?;
    result.ok_or_else(|| invalid("inconsistent_snapshot", "missing JSONB root"))
}
