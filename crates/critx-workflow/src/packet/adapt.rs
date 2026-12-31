//! Adapt individually selected JSON elements and ReGen conversion records to packet facts.
use critx_wire::{
    ArtifactSet, Code, Digest, Key, Refusal, canonical_value_bytes,
    packet::{
        BINDER_READER, DERIVATION_FORMAT, DerivationRelation, MAX_ELEMENTS, Pattern, PatternToken,
        element_digests,
    },
    parse_bounded_json, validate_identifier,
};
use serde_json::{Map, Value, json};
fn bad(at: &str) -> Refusal {
    Refusal::new(Code::MalformedInput, None, at)
}
#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Placed {
    pub occurrence: String,
    pub path: String,
}
#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Conversion {
    pub derivation: Placed,
    pub original: Placed,
    pub derivative: Placed,
    pub inventory: Placed,
    pub roundtrip: Option<Placed>,
    pub dispositions: Option<Placed>,
    pub metrics: Option<Placed>,
}
fn pointer_text(tokens: &[String]) -> String {
    tokens
        .iter()
        .map(|token| format!("/{}", token.replace('~', "~0").replace('/', "~1")))
        .collect()
}

fn bounded_paths(
    tokens: &[PatternToken],
    value: &Value,
    at: &mut Vec<String>,
    found: &mut Vec<Vec<String>>,
) -> Result<(), Refusal> {
    let Some((first, rest)) = tokens.split_first() else {
        if found.len() == MAX_ELEMENTS {
            return Err(bad("/pattern: out_of_bounds"));
        }
        found.push(at.clone());
        return Ok(());
    };
    let mut step = |token: String, member: &Value, at: &mut Vec<String>| {
        at.push(token);
        let r = bounded_paths(rest, member, at, found);
        at.pop();
        r
    };
    match (first, value) {
        (PatternToken::Any, Value::Object(map)) => {
            for (name, member) in map {
                step(name.clone(), member, at)?;
            }
        }
        (PatternToken::Any, Value::Array(items)) => {
            for (index, item) in items.iter().enumerate() {
                step(index.to_string(), item, at)?;
            }
        }
        (PatternToken::Key(key), Value::Object(map)) => {
            if let Some(member) = map.get(key) {
                step(key.clone(), member, at)?;
            }
        }
        (PatternToken::Key(key), Value::Array(items)) => {
            if let Some(item) = key
                .parse::<usize>()
                .ok()
                .filter(|index| index.to_string() == *key)
                .and_then(|index| items.get(index))
            {
                step(key.clone(), item, at)?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// `json-elements`: the elements of a JSON file from a pattern and a rule
/// for their identifiers, with all digests.
pub fn json_elements(
    file: &str,
    pattern: &str,
    prefix: &str,
    member: Option<&str>,
    set: &ArtifactSet<'_>,
) -> Result<Value, Refusal> {
    let pattern = Pattern::parse(pattern).ok_or_else(|| bad("/pattern"))?;
    let bytes = set.get(&Key::parse(file)?)?;
    let document = parse_bounded_json(bytes, Default::default())?;
    let mut paths = Vec::new();
    bounded_paths(&pattern.tokens, &document, &mut Vec::new(), &mut paths)?;
    let mut ids = std::collections::BTreeSet::new();
    if paths.is_empty() || paths.len() > MAX_ELEMENTS {
        return Err(bad("/pattern"));
    }
    let mut elements: Vec<(String, String)> = Vec::with_capacity(paths.len());
    for tokens in &paths {
        let pointer = pointer_text(tokens);
        let named = match member {
            None => tokens.last().cloned(),
            Some(member) => crate::packet::disclose::pointer_value(&document, &pointer)
                .and_then(|value| crate::packet::disclose::pointer_value(value, member))
                .and_then(Value::as_str)
                .map(str::to_owned),
        };
        let id = format!("{prefix}{}", named.unwrap_or_default());
        if validate_identifier(&id, "id").is_err() {
            return Err(bad(&pointer));
        }
        // All matches of one parsed pattern have identical depth and distinct paths.
        if !ids.insert(id.clone()) {
            return Err(bad(&pointer));
        }
        elements.push((id, pointer));
    }
    let pairs: Vec<(&str, &str)> = elements
        .iter()
        .map(|(id, pointer)| (id.as_str(), pointer.as_str()))
        .collect();
    let (digests, frame) =
        element_digests(&document, &pairs).map_err(|index| bad(&format!("/pattern/{index}")))?;
    let rows: Vec<Value> = elements
        .iter()
        .zip(&digests)
        .map(|((id, pointer), sha256)| json!({"id": id, "pointer": pointer, "sha256": sha256}))
        .collect();
    let mut derived = Map::new();
    derived.insert(
        "occurrence".into(),
        json!({
            "path": file,
            "bytes": bytes.len(),
            "sha256": Digest::from_bytes(&bytes),
            "elements": rows,
            "frame_sha256": frame,
        }),
    );
    Ok(Value::Object(derived))
}

fn evidence_row(placed: &Placed, role: &str, bytes: &[u8], reader: Value) -> Value {
    json!({
        "id": placed.occurrence,
        "kind": "evidence",
        "role": role,
        "path": placed.path,
        "bytes": bytes.len(),
        "sha256": Digest::from_bytes(bytes),
        "disclosure": "public",
        "reader": reader,
    })
}

pub(super) fn relation_row(
    id: String,
    carrier: &str,
    source: &str,
    relation: &str,
    target: &str,
) -> Value {
    json!({"id": id, "carrier": carrier, "source": source, "relation": relation, "target": target})
}

/// What a ReGen record states about a file: its unprefixed digest and length.
fn stated(value: Option<&Value>) -> Option<(Digest, u64)> {
    let value = value?;
    let digest = Digest::parse(&format!("sha256:{}", value.get("sha256")?.as_str()?)).ok()?;
    let bytes = value.get("bytes")?.as_u64()?;
    Some((digest, bytes))
}

/// `regen-conversion`: a `critx-wire.derivation/1`, the occurrence rows of
/// ReGen's records and the relation rows, from an original, its derivative
/// and the records of the conversion.
pub fn regen_conversion(request: &Conversion, set: &ArtifactSet<'_>) -> Result<Value, Refusal> {
    let Conversion {
        derivation,
        original,
        derivative,
        inventory,
        roundtrip,
        dispositions,
        metrics,
    } = request;
    for item in [
        Some(original),
        Some(derivative),
        Some(inventory),
        Some(derivation),
        roundtrip.as_ref(),
        dispositions.as_ref(),
        metrics.as_ref(),
    ]
    .into_iter()
    .flatten()
    {
        validate_identifier(&item.occurrence, "occurrence")?;
        Key::parse(&item.path)?;
    }
    let get = |k: &str| -> Result<&[u8], Refusal> { Ok(set.get(&Key::parse(k)?)?) };
    let is = |file: &[u8], (digest, bytes): &(Digest, u64)| {
        Digest::from_bytes(file) == *digest && file.len() as u64 == *bytes
    };
    let foreign = |place: &str| Refusal::new(Code::BindingMismatch, None, place);

    let original_bytes = get(&original.path)?;
    let derivative_bytes = get(&derivative.path)?;
    let inventory_bytes = get(&inventory.path)?;
    // The inventory's primary output is the derivative, byte for byte.
    let outputs = parse_bounded_json(inventory_bytes, Default::default())?;
    let rows = outputs
        .get("entries")
        .and_then(Value::as_array)
        .ok_or_else(|| bad("/inventory/outputs"))?;
    let mut primary = rows.iter().filter(|row| {
        row.get("kind")
            .and_then(Value::as_str)
            .is_some_and(|k| k.starts_with("primary"))
    });
    let output = primary
        .next()
        .filter(|_| primary.next().is_none())
        .and_then(|r| r.get("artifact"))
        .ok_or_else(|| bad("/inventory/primary"))?;
    if outputs["format"] != "regen.outputs/1"
        || !stated(Some(output)).is_some_and(|b| is(derivative_bytes, &b))
    {
        return Err(foreign("/inventory"));
    }
    let name = output["id"].as_str().ok_or_else(|| bad("/inventory/id"))?;
    let mut occurrences = vec![evidence_row(
        &inventory,
        "conversion-inventory",
        &inventory_bytes,
        json!({
            "reader_id": "regen.outputs/1",
            "names": [{"native": name, "occurrence": derivative.occurrence}],
        }),
    )];
    let declared = || json!({"reader_id": "declared", "names": []});
    // The round trip restores the source when its verdict passes and what it
    // reconstructed is the input, byte for byte, which is the original.
    let mut restored = false;
    let mut checker = None;
    if let Some(placed) = roundtrip {
        let bytes = get(&placed.path)?;
        let record = parse_bounded_json(bytes, Default::default())?;
        let stated_input = stated(record.get("input"))
            .filter(|_| record.get("format").and_then(Value::as_str) == Some("regen.roundtrip/1"))
            .ok_or_else(|| bad(&placed.path))?;
        if !is(&original_bytes, &stated_input) {
            return Err(foreign("/roundtrip"));
        }
        if stated(record.get("forward_output"))
            .is_some_and(|forward| !is(&derivative_bytes, &forward))
        {
            return Err(foreign("/roundtrip"));
        }
        let passed = record
            .get("relation")
            .and_then(|relation| relation.get("verdict"))
            .and_then(Value::as_str)
            == Some("pass");
        restored = passed
            && stated(record.get("reconstructed_output")).is_some_and(|back| back == stated_input);
        occurrences.push(evidence_row(
            placed,
            "conversion-roundtrip",
            &bytes,
            declared(),
        ));
        checker = Some(json!({
            "check": "regen-roundtrip",
            "result": {"occurrence": placed.occurrence, "sha256": Digest::from_bytes(&bytes)},
        }));
    }
    let mut losses = None;
    if let Some(placed) = dispositions {
        let bytes = get(&placed.path)?;
        occurrences.push(evidence_row(
            placed,
            "conversion-dispositions",
            &bytes,
            declared(),
        ));
        losses =
            Some(json!({"occurrence": placed.occurrence, "sha256": Digest::from_bytes(&bytes)}));
    }
    if let Some(placed) = metrics {
        let bytes = get(&placed.path)?;
        occurrences.push(evidence_row(
            placed,
            "conversion-metrics",
            &bytes,
            declared(),
        ));
    }
    // `value_normalization` only when the round-trip record says the source
    // is restored; otherwise an explicit projection with its losses named.
    let relation = if restored {
        DerivationRelation::ValueNormalization
    } else {
        DerivationRelation::ExplicitProjection
    };
    if !restored && losses.is_none() {
        return Err(Refusal::new(Code::MissingArtifact, None, "/dispositions"));
    }
    let mut record = Map::new();
    record.insert("format".into(), json!(DERIVATION_FORMAT));
    record.insert("id".into(), json!(derivation.occurrence));
    record.insert(
        "original".into(),
        json!({"occurrence": original.occurrence, "sha256": Digest::from_bytes(&original_bytes)}),
    );
    record.insert(
        "derivative".into(),
        json!({"occurrence": derivative.occurrence, "sha256": Digest::from_bytes(&derivative_bytes)}),
    );
    record.insert("relation".into(), json!(relation));
    record.insert(
        "operation".into(),
        json!({"occurrence": inventory.occurrence, "sha256": Digest::from_bytes(&inventory_bytes)}),
    );
    let id = &derivation.occurrence;
    let (carrier, source) = (id.as_str(), derivative.occurrence.as_str());
    let mut relations = vec![
        relation_row(
            format!("{id}.derives"),
            carrier,
            source,
            "derives_from",
            &original.occurrence,
        ),
        relation_row(
            format!("{id}.operation"),
            carrier,
            source,
            "depends_on",
            &inventory.occurrence,
        ),
    ];
    if let (Some(losses), Some(placed)) = (losses.filter(|_| !restored), dispositions) {
        record.insert("losses".into(), losses);
        relations.push(relation_row(
            format!("{id}.losses"),
            carrier,
            source,
            "depends_on",
            &placed.occurrence,
        ));
    }
    if let (Some(checker), Some(placed)) = (checker, roundtrip) {
        record.insert("checker".into(), checker);
        relations.push(relation_row(
            format!("{id}.checker"),
            carrier,
            source,
            "depends_on",
            &placed.occurrence,
        ));
    }
    relations.push(relation_row(
        format!("{id}.verifies"),
        &inventory.occurrence,
        &inventory.occurrence,
        "verifies",
        &derivative.occurrence,
    ));
    let record = Value::Object(record);
    let record_bytes = canonical_value_bytes(&record).map_err(|_| bad("/derivation"))?;
    occurrences.push(json!({
        "id": derivation.occurrence,
        "kind": "derivation",
        "role": "derivation",
        "path": derivation.path,
        "bytes": record_bytes.len(),
        "sha256": Digest::from_bytes(&record_bytes),
        "disclosure": "public",
        "reader": {"reader_id": BINDER_READER, "names": []},
    }));
    let mut derived = Map::new();
    // The record's file is its canonical JSON: the bytes the digest binds.
    derived.insert("derivation".into(), record);
    derived.insert("occurrences".into(), Value::Array(occurrences));
    derived.insert("relations".into(), Value::Array(relations));
    Ok(Value::Object(derived))
}
