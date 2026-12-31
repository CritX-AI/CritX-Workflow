use crate::{Error, Result};
use std::collections::BTreeMap;

/// Exclusive capability over one archive namespace. Native implementations must
/// reject traversal, symlinks, foreign/non-private objects and replacement races.
/// Immutable puts and mutable head replacement publish complete durable bytes
/// atomically; `publish` atomically exposes a private staging namespace with no
/// replacement. No live database copying or recursive root copying is involved.
pub trait Storage: std::fmt::Debug {
    fn read(&self, name: &str, maximum: usize) -> Result<Option<Vec<u8>>>;
    fn put_immutable(&mut self, name: &str, bytes: &[u8]) -> Result<()>;
    fn replace_head(&mut self, bytes: &[u8]) -> Result<()>;
    /// Require an empty, unpublished private namespace before any creation/import write.
    fn admit_creation(&self) -> Result<()>;
    fn publish(&mut self) -> Result<()>;
    /// Open a disposable private search database, independent of source custody.
    ///
    /// # Errors
    /// Refuses unsafe sidecars and database creation failures.
    #[cfg(feature = "sqlite-index")]
    fn open_search_index(&self) -> Result<rusqlite::Connection> {
        rusqlite::Connection::open_in_memory().map_err(|_db| Error::Catalog)
    }
}
pub(crate) fn component(name: &str) -> Result<()> {
    if name.is_empty()
        || name.len() > 128
        || name == "."
        || name == ".."
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_'))
    {
        return Err(Error::UnsafePath);
    }
    Ok(())
}
#[derive(Debug, Default)]
pub struct MemoryStorage {
    objects: BTreeMap<String, Vec<u8>>,
    published: bool,
}
impl MemoryStorage {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn is_published(&self) -> bool {
        self.published
    }
}
impl Storage for MemoryStorage {
    fn read(&self, name: &str, maximum: usize) -> Result<Option<Vec<u8>>> {
        component(name)?;
        self.objects
            .get(name)
            .map(|bytes| {
                crate::bound("archive object", "bytes", bytes.len(), maximum)?;
                Ok(bytes.clone())
            })
            .transpose()
    }
    fn put_immutable(&mut self, name: &str, bytes: &[u8]) -> Result<()> {
        component(name)?;
        if let Some(existing) = self.objects.get(name) {
            if existing != bytes {
                return Err(Error::Integrity);
            }
        } else {
            self.objects.insert(name.to_owned(), bytes.to_vec());
        }
        Ok(())
    }
    fn replace_head(&mut self, bytes: &[u8]) -> Result<()> {
        self.objects.insert("head.json".into(), bytes.to_vec());
        Ok(())
    }
    fn admit_creation(&self) -> Result<()> {
        if self.published || !self.objects.is_empty() {
            return Err(Error::Binding);
        }
        Ok(())
    }
    fn publish(&mut self) -> Result<()> {
        if self.published {
            return Err(Error::Binding);
        }
        self.published = true;
        Ok(())
    }
}
