//! Canonical padded base64 keeps retained binary artifacts inside bounded JSON
//! string nodes instead of creating one parser node per byte. This codec grants
//! no trust: callers still validate the exact artifact binding and record bounds.
use super::ArtifactBinding;
use base64::{Engine as _, display::Base64Display, engine::general_purpose::STANDARD};
use serde::{Deserialize, Deserializer, Serialize, Serializer, de, ser::SerializeSeq};

const MAX_BYTES: usize = 8 * 1024 * 1024;

struct Borrowed<'a>(&'a [u8]);
impl Serialize for Borrowed<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(&Base64Display::new(self.0, &STANDARD))
    }
}
struct Owned(Vec<u8>);
impl<'de> Deserialize<'de> for Owned {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl de::Visitor<'_> for Visitor {
            type Value = Owned;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("bounded canonical padded base64 bytes")
            }
            fn visit_str<E: de::Error>(self, value: &str) -> Result<Owned, E> {
                if value.len() > MAX_BYTES.div_ceil(3) * 4 {
                    return Err(E::custom("retained artifact exceeds byte bound"));
                }
                let bytes = STANDARD
                    .decode(value)
                    .map_err(|_| E::custom("invalid retained base64"))?;
                if bytes.len() > MAX_BYTES {
                    return Err(E::custom("retained artifact exceeds byte bound"));
                }
                Ok(Owned(bytes))
            }
        }
        deserializer.deserialize_str(Visitor)
    }
}

pub fn serialize<S: Serializer>(bytes: &[u8], serializer: S) -> Result<S::Ok, S::Error> {
    Borrowed(bytes).serialize(serializer)
}
pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<u8>, D::Error> {
    Ok(Owned::deserialize(deserializer)?.0)
}

pub mod optional {
    use super::*;
    pub fn serialize<S: Serializer>(
        bytes: &Option<Vec<u8>>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        bytes.as_deref().map(Borrowed).serialize(serializer)
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<Vec<u8>>, D::Error> {
        Ok(Option::<Owned>::deserialize(deserializer)?.map(|b| b.0))
    }
}

pub mod sources {
    use super::*;
    pub fn serialize<S: Serializer>(
        sources: &[(ArtifactBinding, Vec<u8>)],
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        let mut sequence = serializer.serialize_seq(Some(sources.len()))?;
        for (binding, bytes) in sources {
            sequence.serialize_element(&(binding, Borrowed(bytes)))?;
        }
        sequence.end()
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Vec<(ArtifactBinding, Vec<u8>)>, D::Error> {
        Ok(Vec::<(ArtifactBinding, Owned)>::deserialize(deserializer)?
            .into_iter()
            .map(|(binding, bytes)| (binding, bytes.0))
            .collect())
    }
}
