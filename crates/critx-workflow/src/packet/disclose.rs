//! `packet-disclose`: the public projection of a packet (annex part I).
//!
//! The operation returns the files of the public packet and, apart from
//! them, the openings record. It writes nothing.

use std::collections::{BTreeMap, BTreeSet};

use critx_wire::{
    ArtifactSet, Code, Digest, Limits, RecordRef, Refusal, canonical_value_bytes,
    kernel::{extension, keys},
    packet::{
        self, BINDER_READER, ByteBinding, DECLARED_READER, Disclosure, DisclosureRecord, FileState,
        Interpretation, Kind, MAX_OCCURRENCES, MAX_RELATIONS, ManifestOpening, Occurrence,
        Omission, Opening, OpeningsRecord, RelationName, RelationRow, WITHHELD_MARKER, Withheld,
    },
    validate_identifier,
};
use serde_json::{Value, json};
const CUSTODY_EXCEEDED: &str = "limit_exceeded";
#[derive(Debug)]
enum Next {
    FixInput,
    SelectLess,
    SupplyArtifact,
    Report,
}
fn mentions_digest_any_case(bytes: &[u8], digest: &Digest) -> bool {
    let n = digest.as_str().trim_start_matches("sha256:").as_bytes();
    bytes.windows(n.len()).any(|w| w.eq_ignore_ascii_case(n))
}
/// What `packet-disclose` is asked to do.
#[derive(Clone, Debug)]
pub struct DiscloseParameters {
    /// The custody ceilings of the request; they can only lower the baseline.
    pub limits: Limits,
    /// The caller's observation that the output directory already exists.
    /// The operation then refuses: it never adds to a directory.
    pub output_exists: bool,
    /// The identifier and the key of the disclosure record in the public packet.
    pub record_id: String,
    pub record_path: String,
}

impl Default for DiscloseParameters {
    fn default() -> Self {
        Self {
            limits: Limits::default(),
            output_exists: false,
            record_id: "disclosure".into(),
            record_path: "disclosure.json".into(),
        }
    }
}

/// One file of the public packet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PublicFile {
    /// The key relative to the public manifest's directory.
    pub key: String,
    pub bytes: Vec<u8>,
}

/// What the caller writes: the public packet into the new directory, the
/// openings record beside it and never inside it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PublicPacket {
    /// The manifest first, under the key of the private manifest; then the
    /// disclosure record; then every public file.
    pub files: Vec<PublicFile>,
    /// The `critx-wire.openings/1` record.
    pub openings: Vec<u8>,
}

/// `sha256:` and the SHA-256 of the 32 salt bytes followed by the 32 digest
/// bytes of the withheld content.
pub fn commitment(salt: &[u8; 32], digest: &Digest) -> Digest {
    let mut material = Vec::with_capacity(64);
    material.extend_from_slice(salt);
    let hex = digest.as_str().trim_start_matches("sha256:").as_bytes();
    for pair in hex.chunks_exact(2) {
        let nibble = |b: u8| if b <= b'9' { b - b'0' } else { b - b'a' + 10 };
        material.push(nibble(pair[0]) * 16 + nibble(pair[1]));
    }
    Digest::from_bytes(&material)
}

/// The reference tokens of an RFC 6901 pointer, unescaped.
pub(crate) fn pointer_tokens(pointer: &str) -> Option<Vec<String>> {
    if pointer.is_empty() {
        return Some(Vec::new());
    }
    let rest = pointer.strip_prefix('/')?;
    rest.split('/')
        .map(|token| {
            let mut out = String::with_capacity(token.len());
            let mut characters = token.chars();
            while let Some(character) = characters.next() {
                if character == '~' {
                    out.push(match characters.next()? {
                        '0' => '~',
                        '1' => '/',
                        _ => return None,
                    });
                } else {
                    out.push(character);
                }
            }
            Some(out)
        })
        .collect()
}

fn step<'a>(value: &'a Value, token: &str) -> Option<&'a Value> {
    match value {
        Value::Object(map) => map.get(token),
        Value::Array(items) => items.get(array_index(token)?),
        _ => None,
    }
}

/// An array index of RFC 6901: `0`, or digits without a leading zero.
fn array_index(token: &str) -> Option<usize> {
    if token.is_empty() || (token.len() > 1 && token.starts_with('0')) {
        return None;
    }
    if !token.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    token.parse().ok()
}

/// The value at an RFC 6901 pointer.
pub(crate) fn pointer_value<'a>(document: &'a Value, pointer: &str) -> Option<&'a Value> {
    pointer_tokens(pointer)?
        .iter()
        .try_fold(document, |value, token| step(value, token))
}

pub(crate) fn pointer_slot<'a>(
    document: &'a mut Value,
    tokens: &[String],
) -> Option<&'a mut Value> {
    tokens
        .iter()
        .try_fold(document, |value, token| match value {
            Value::Object(map) => map.get_mut(token.as_str()),
            Value::Array(items) => items.get_mut(array_index(token)?),
            _ => None,
        })
}

struct Refused(&'static str, String, Next);

struct Projection {
    files: Vec<PublicFile>,
    occurrences: Vec<Occurrence>,
    relations: Vec<RelationRow>,
    omissions: Vec<Omission>,
    openings: Vec<Opening>,
    copied: u64,
    projected: u64,
}

/// A JSON occurrence with regions: each region's value replaced by its
/// commitment, as a new file.
fn project_regions(
    index: usize,
    occurrence: &Occurrence,
    bytes: &[u8],
    salt: &mut dyn FnMut() -> [u8; 32],
    out: &mut Projection,
) -> Result<(), Refused> {
    let place = format!("/occurrences/{index}/regions");
    let mut document = critx_wire::parse_bounded_json(bytes, Default::default())
        .map_err(|_| Refused("region_unresolved", place.clone(), Next::FixInput))?;
    let mut pointers = Vec::new();
    for (number, region) in occurrence.regions.iter().enumerate() {
        let tokens = pointer_tokens(&region.pointer)
            .filter(|tokens| {
                pointer_value(&document, &region.pointer).is_some() && !tokens.is_empty()
            })
            .ok_or_else(|| {
                Refused(
                    "region_unresolved",
                    format!("{place}/{number}/pointer"),
                    Next::FixInput,
                )
            })?;
        pointers.push(tokens);
    }
    // Selected pointers must be distinct and none may be an ancestor of another.
    let mut interned: BTreeMap<&str, extension::Token> = BTreeMap::new();
    let mut numbered: Vec<Vec<extension::Token>> = Vec::new();
    for tokens in &pointers {
        let mut numbers = Vec::with_capacity(tokens.len());
        for token in tokens {
            let next = interned.len();
            let number = match interned.get(token.as_str()) {
                Some(number) => *number,
                None => {
                    let number = extension::Token::try_from(next)
                        .map_err(|_| Refused("limit_exceeded", place.clone(), Next::SelectLess))?;
                    interned.insert(token, number);
                    number
                }
            };
            numbers.push(number);
        }
        numbered.push(numbers);
    }
    let regions: Vec<&[extension::Token]> = numbered.iter().map(Vec::as_slice).collect();
    if !extension::disjoint_regions(&regions) {
        return Err(Refused("regions_meet", place, Next::FixInput));
    }
    for (region, tokens) in occurrence.regions.iter().zip(&pointers) {
        let Some(slot) = pointer_slot(&mut document, tokens) else {
            return Err(Refused("region_unresolved", place, Next::FixInput));
        };
        let content = canonical_value_bytes(slot)
            .map_err(|_| Refused("region_unresolved", place.clone(), Next::FixInput))?;
        let digest = Digest::from_bytes(&content);
        let salt = salt();
        let committed = commitment(&salt, &digest);
        *slot = json!({WITHHELD_MARKER: {"class": region.class, "commitment": committed}});
        let restricted = region.class == Disclosure::Restricted;
        out.omissions.push(Omission {
            occurrence: occurrence.id.clone(),
            pointer: Some(region.pointer.clone()),
            class: region.class,
            bytes: restricted.then_some(content.len() as u64),
            sha256: restricted.then(|| digest.clone()),
            commitment: Some(committed),
            annotations: false,
        });
        out.openings.push(Opening {
            occurrence: occurrence.id.clone(),
            pointer: Some(region.pointer.clone()),
            salt,
            sha256: digest,
            bytes: content.len() as u64,
        });
    }
    let public = canonical_value_bytes(&document)
        .map_err(|_| Refused("region_unresolved", place.clone(), Next::FixInput))?;
    let id = format!("{}.public", occurrence.id);
    let path = format!("{}.public.json", occurrence.path);
    let relation = format!("{id}.projects");
    if validate_identifier(&relation, "id").is_err() {
        return Err(Refused("name_conflict", place, Next::FixInput));
    }
    out.occurrences.push(Occurrence {
        id: id.clone(),
        kind: Kind::Report,
        kind_name: None,
        role: "public-projection".into(),
        path: path.clone(),
        bytes: Some(public.len() as u64),
        sha256: Some(Digest::from_bytes(&public)),
        withheld: None,
        disclosure: Disclosure::Public,
        format: occurrence.format.clone(),
        media_type: occurrence.media_type.clone(),
        regions: Vec::new(),
        elements: Vec::new(),
        frame_sha256: None,
        interpretation: Interpretation::Reader {
            reader_id: DECLARED_READER.into(),
            names: Vec::new(),
        },
        extensions: None,
    });
    out.relations.push(RelationRow {
        id: relation,
        carrier: id.clone(),
        source: id,
        relation: RelationName::Projects,
        relation_name: None,
        target: occurrence.id.clone(),
        extensions: None,
    });
    out.files.push(PublicFile {
        key: path,
        bytes: public,
    });
    out.projected += 1;
    Ok(())
}

/// Withhold an occurrence as `internal`: its entry keeps a salted commitment
/// in place of its digest, length, elements and frame digest, and the
/// openings record gets the opening.
fn withhold_internal(
    public: &mut Occurrence,
    occurrence: &Occurrence,
    sha256: &Digest,
    length: u64,
    annotations: bool,
    salt: &mut dyn FnMut() -> [u8; 32],
    out: &mut Projection,
) {
    let salt = salt();
    let committed = commitment(&salt, sha256);
    public.bytes = None;
    public.sha256 = None;
    // The digest of an element of an internal file is a digest of internal
    // content, and the frame of a file with an internal region holds it.
    public.elements = Vec::new();
    public.disclosure = Disclosure::Internal;
    public.regions.clear();
    public.frame_sha256 = None;
    public.withheld = Some(Withheld {
        class: Disclosure::Internal,
        commitment: Some(committed.clone()),
    });
    out.omissions.push(Omission {
        occurrence: occurrence.id.clone(),
        pointer: None,
        class: Disclosure::Internal,
        bytes: None,
        sha256: None,
        commitment: Some(committed),
        annotations,
    });
    out.openings.push(Opening {
        occurrence: occurrence.id.clone(),
        pointer: None,
        salt,
        sha256: sha256.clone(),
        bytes: length,
    });
}

/// An occurrence that is withheld as `internal`: an internal one, and the
/// original of a public JSON file with an internal region, whose digest
/// would let a guess at the region be tested against its projection.
fn withheld_internal(occurrence: &Occurrence) -> bool {
    occurrence.disclosure == Disclosure::Internal
        || (occurrence.disclosure == Disclosure::Public
            && occurrence
                .regions
                .iter()
                .any(|region| region.class == Disclosure::Internal))
}

/// Make the public form of a packet (`packet-disclose`).
///
/// `salt` supplies 32 fresh bytes from the operating system's random source
/// for each commitment: in table order, within an occurrence first for each
/// of its regions in their order and then for the occurrence, and last for
/// the private manifest, which the disclosure record binds by a commitment
/// as well.
pub fn disclose(
    reference: &RecordRef,
    set: &ArtifactSet<'_>,
    parameters: &DiscloseParameters,
    salt: &mut dyn FnMut() -> [u8; 32],
) -> Result<PublicPacket, Refusal> {
    let fail = |Refused(code, at, next): Refused| {
        Err(Refusal::new(
            match next {
                Next::SelectLess => Code::Limit,
                Next::SupplyArtifact => Code::MissingArtifact,
                _ => Code::InvalidRelationship,
            },
            Some(reference.key.clone()),
            format!("{at}: {code}"),
        ))
    };
    if parameters.output_exists {
        return fail(Refused("output_exists", ":output".into(), Next::FixInput));
    }
    let facts = packet::examine(
        reference,
        set,
        packet::Level::Declared,
        &Default::default(),
        &parameters.limits,
    )?;
    let packet = &critx_wire::packet::read_bound_packet(
        reference,
        set,
        facts.profile.as_ref(),
        &parameters.limits,
    )?;
    let entry = reference.key.as_str();
    let original_binding = ByteBinding::of(set.bind(reference)?);
    if packet.is_public() {
        return fail(Refused(
            "already_public",
            "/occurrences".into(),
            Next::FixInput,
        ));
    }
    // What is copied byte for byte, hashed or committed to has to be the
    // bytes the manifest declares.
    if let Some(index) = facts.files.iter().position(|state| state.bytes().is_none()) {
        return fail(Refused(
            "file_unverified",
            format!("/occurrences/{index}"),
            Next::SupplyArtifact,
        ));
    }
    let internal = |root: &String| {
        packet
            .occurrence(root)
            .is_some_and(|occurrence| occurrence.disclosure == Disclosure::Internal)
    };
    if let Some(index) = packet.roots.iter().position(internal) {
        return fail(Refused(
            "internal_root",
            format!("/roots/{index}"),
            Next::FixInput,
        ));
    }
    // What is withheld as internal keeps no element declarations: the digest
    // of an element, and the frame that holds a region, are digests of its
    // content. A relation row that names such an element would name an
    // undeclared end in the public manifest, so the projection is refused
    // rather than written with a dangling row or with the row dropped.
    let withheld_elements: BTreeSet<&str> = packet
        .occurrences
        .iter()
        .filter(|occurrence| withheld_internal(occurrence))
        .flat_map(|occurrence| {
            occurrence
                .elements
                .iter()
                .map(|element| element.id.as_str())
        })
        .collect();
    if let Some(index) = packet.relations.iter().position(|row| {
        [&row.carrier, &row.source, &row.target]
            .iter()
            .any(|end| withheld_elements.contains(end.as_str()))
    }) {
        return fail(Refused(
            "internal_element_related",
            format!("/relations/{index}"),
            Next::FixInput,
        ));
    }

    let mut out = Projection {
        files: Vec::new(),
        occurrences: Vec::new(),
        relations: Vec::new(),
        omissions: Vec::new(),
        openings: Vec::new(),
        copied: 0,
        projected: 0,
    };
    let mut entries = Vec::with_capacity(packet.occurrences.len());
    for (index, (occurrence, state)) in packet.occurrences.iter().zip(&facts.files).enumerate() {
        let (FileState::Verified(bytes), Some(sha256), Some(length)) =
            (state, &occurrence.sha256, occurrence.bytes)
        else {
            return fail(Refused(
                "file_unverified",
                format!("/occurrences/{index}"),
                Next::SupplyArtifact,
            ));
        };
        // An annotation is carried like the rest of a public object. No rule
        // reads it and no class says what it may show, so the entry of an
        // occurrence that is withheld carries none, and the omission of the
        // occurrence says that one was dropped.
        let mut public = occurrence.clone();
        if occurrence.disclosure != Disclosure::Public || !occurrence.regions.is_empty() {
            public.extensions = None;
        }
        let annotations = occurrence.extensions.is_some();
        match occurrence.disclosure {
            Disclosure::Public if occurrence.regions.is_empty() => {
                out.files.push(PublicFile {
                    key: occurrence.path.clone(),
                    bytes: bytes.to_vec(),
                });
                out.copied += 1;
            }
            Disclosure::Public | Disclosure::Restricted => {
                if occurrence.disclosure == Disclosure::Public
                    && let Err(refusal) = project_regions(index, occurrence, bytes, salt, &mut out)
                {
                    return fail(refusal);
                }
                // The original of a projection: withheld as internal when a
                // region is internal, as restricted otherwise.
                if withheld_internal(occurrence) {
                    withhold_internal(
                        &mut public,
                        occurrence,
                        sha256,
                        length,
                        annotations,
                        salt,
                        &mut out,
                    );
                } else {
                    public.withheld = Some(Withheld {
                        class: Disclosure::Restricted,
                        commitment: None,
                    });
                    out.omissions.push(Omission {
                        occurrence: occurrence.id.clone(),
                        pointer: None,
                        class: Disclosure::Restricted,
                        bytes: Some(length),
                        sha256: Some(sha256.clone()),
                        commitment: None,
                        annotations,
                    });
                }
            }
            Disclosure::Internal => withhold_internal(
                &mut public,
                occurrence,
                sha256,
                length,
                annotations,
                salt,
                &mut out,
            ),
        }
        entries.push(public);
    }

    // The disclosure record, an occurrence of the public packet. It binds
    // the private manifest by a salted commitment: the manifest states the
    // digests of internal occurrences, so its own digest would be a test of
    // a guess at them.
    let manifest_salt = salt();
    let original = ManifestOpening {
        salt: manifest_salt,
        sha256: original_binding.sha256.clone(),
        bytes: original_binding.bytes,
    };
    let record = DisclosureRecord {
        id: parameters.record_id.clone(),
        original: commitment(&manifest_salt, &original_binding.sha256),
        omissions: out.omissions,
    };
    let Ok(record_bytes) = canonical_value_bytes(&record.to_value()) else {
        return fail(Refused("name_conflict", ":record".into(), Next::Report));
    };
    let mut public = packet.clone();
    public.occurrences = entries;
    public.occurrences.append(&mut out.occurrences);
    public.relations.append(&mut out.relations);
    public.occurrences.push(Occurrence {
        id: parameters.record_id.clone(),
        kind: Kind::Policy,
        kind_name: None,
        role: "disclosure-record".into(),
        path: parameters.record_path.clone(),
        bytes: Some(record_bytes.len() as u64),
        sha256: Some(Digest::from_bytes(&record_bytes)),
        withheld: None,
        disclosure: Disclosure::Public,
        format: Some(packet::DISCLOSURE_FORMAT.into()),
        media_type: None,
        regions: Vec::new(),
        elements: Vec::new(),
        frame_sha256: None,
        interpretation: Interpretation::Reader {
            reader_id: BINDER_READER.into(),
            names: Vec::new(),
        },
        extensions: None,
    });

    // The public table is a table: within its bounds, identifiers distinct,
    // no two keys in conflict.
    if public.occurrences.len() > MAX_OCCURRENCES || public.relations.len() > MAX_RELATIONS {
        return fail(Refused(
            CUSTODY_EXCEEDED,
            ":sources".into(),
            Next::SelectLess,
        ));
    }
    let mut key_set: Vec<&[u8]> = vec![entry.as_bytes()];
    key_set.extend(public.occurrences.iter().map(|entry| entry.path.as_bytes()));
    let distinct = |ids: Vec<&str>| {
        let mut sorted = ids.clone();
        sorted.sort_unstable();
        sorted.dedup();
        sorted.len() == ids.len()
    };
    if validate_identifier(&parameters.record_id, "id").is_err()
        || !keys::admit_keys(keys::MAX_KEY_BYTES, keys::MAX_SEGMENT_BYTES, &key_set)
        || !distinct(
            public
                .occurrences
                .iter()
                .map(|entry| entry.id.as_str())
                .collect(),
        )
        || !distinct(public.relations.iter().map(|row| row.id.as_str()).collect())
        || public
            .occurrences
            .iter()
            .any(|entry| validate_identifier(&entry.id, "id").is_err())
    {
        return fail(Refused(
            "name_conflict",
            "/occurrences".into(),
            Next::FixInput,
        ));
    }
    let Ok(manifest_bytes) = canonical_value_bytes(&public.to_value()) else {
        return fail(Refused("name_conflict", ":manifest".into(), Next::Report));
    };

    let mut files = vec![
        PublicFile {
            key: entry.to_owned(),
            bytes: manifest_bytes,
        },
        PublicFile {
            key: parameters.record_path.clone(),
            bytes: record_bytes,
        },
    ];
    files.append(&mut out.files);

    // `internal` is the class of content whose digest must not be published
    // either, personal data first among it: the digest of low-entropy content
    // can be guessed. No public byte may name what is withheld as internal by
    // its raw digest: an internal occurrence, the original of a projection
    // with an internal region, or an internal region.
    for (index, occurrence) in packet.occurrences.iter().enumerate() {
        let regions: Vec<&Digest> = out
            .openings
            .iter()
            .filter(|opening| opening.occurrence == occurrence.id)
            .filter(|opening| {
                occurrence.regions.iter().any(|region| {
                    region.class == Disclosure::Internal
                        && opening.pointer.as_deref() == Some(region.pointer.as_str())
                })
            })
            .map(|opening| &opening.sha256)
            .collect();
        let named = regions.iter().any(|digest| {
            files
                .iter()
                .any(|file| mentions_digest_any_case(&file.bytes, digest))
        });
        if named {
            return fail(Refused(
                "internal_digest_in_public_bytes",
                format!("/occurrences/{index}/regions"),
                Next::FixInput,
            ));
        }
        let Some(sha256) = occurrence
            .sha256
            .as_ref()
            .filter(|_| withheld_internal(occurrence))
        else {
            continue;
        };
        let digests = std::iter::once(sha256).chain(
            occurrence
                .elements
                .iter()
                .map(|element| &element.sha256)
                .chain(occurrence.frame_sha256.as_ref()),
        );
        let mut digests = digests;
        let named = digests.any(|digest| {
            files
                .iter()
                .any(|file| mentions_digest_any_case(&file.bytes, digest))
        });
        if named {
            return fail(Refused(
                "internal_digest_in_public_bytes",
                format!("/occurrences/{index}"),
                Next::FixInput,
            ));
        }
    }

    let openings = OpeningsRecord {
        id: format!("{}.openings", parameters.record_id),
        disclosure: ByteBinding::of(&files[1].bytes),
        original,
        openings: out.openings,
    };
    let Ok(openings_bytes) = canonical_value_bytes(&openings.to_value()) else {
        return fail(Refused("name_conflict", ":openings".into(), Next::Report));
    };

    // The record: the private bytes were the declared ones, and every
    // withheld occurrence and region has exactly one omission entry.
    let regions: u64 = packet
        .occurrences
        .iter()
        .map(|entry| entry.regions.len() as u64)
        .sum();
    let withheld: Vec<&Occurrence> = public
        .occurrences
        .iter()
        .filter(|entry| entry.withheld.is_some())
        .collect();
    let count = |pointer: bool, class: Disclosure| {
        record
            .omissions
            .iter()
            .filter(|omission| omission.pointer.is_some() == pointer && omission.class == class)
            .count() as u64
    };
    let accounted = withheld.iter().all(|entry| {
        record
            .omissions
            .iter()
            .filter(|omission| omission.pointer.is_none() && omission.occurrence == entry.id)
            .count()
            == 1
    }) && count(false, Disclosure::Restricted) + count(false, Disclosure::Internal)
        == withheld.len() as u64
        && count(true, Disclosure::Restricted) + count(true, Disclosure::Internal) == regions;
    if !accounted {
        return fail(Refused(
            "omission_missing",
            "/occurrences".into(),
            Next::Report,
        ));
    }
    Ok(PublicPacket {
        files,
        openings: openings_bytes,
    })
}
