//! Disposable metadata only. A catalog lookup never authenticates source bytes.
//! No automatic live migration or copying: rebuild boundedly from archive entries.
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod unix {
    use crate::archive::Stamp;
    use crate::native::NativeStorage;
    use crate::{
        Archive, CaptureRef, Error, MAX_METADATA_BYTES, MAX_PAGE_ENTRIES, Result, StatusCursor,
        decode, encode,
    };
    use redb::{Database, ReadableDatabase, TableDefinition};
    const RECORDS: TableDefinition<'_, &str, &[u8]> = TableDefinition::new("captures");
    const META: TableDefinition<'_, &str, &[u8]> = TableDefinition::new("metadata");
    fn index<T, E>(result: std::result::Result<T, E>) -> Result<T> {
        result.map_err(|_| Error::Catalog)
    }
    pub struct CatalogRebuild {
        database: Option<Database>,
        temporary: String,
        cursor: Option<StatusCursor>,
        published: bool,
        stamp: Stamp,
    }
    impl std::fmt::Debug for CatalogRebuild {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("CatalogRebuild")
                .field("scanning", &self.database.is_some())
                .field("complete", &self.published)
                .finish()
        }
    }
    impl Archive<NativeStorage> {
        pub fn begin_catalog_rebuild(&mut self) -> Result<CatalogRebuild> {
            self.fresh()?;
            let (temporary, file) = self.store.new_catalog_file()?;
            let mut builder = Database::builder();
            builder.set_cache_size(8 * 1024 * 1024);
            let database = index(builder.create_file(file))?;
            let transaction = index(database.begin_write())?;
            {
                let mut metadata = index(transaction.open_table(META))?;
                let binding = self.binding.id()?;
                index(metadata.insert("binding", binding.as_bytes()))?;
                index(metadata.insert("head", self.stamp.head.as_bytes()))?;
                index(transaction.open_table(RECORDS))?;
            }
            index(transaction.commit())?;
            Ok(CatalogRebuild {
                database: Some(database),
                temporary,
                cursor: None,
                published: false,
                stamp: self.stamp.clone(),
            })
        }
        /// Scans and writes at most `limit` metadata entries; no source verification claim.
        pub fn rebuild_catalog_step(
            &mut self,
            state: &mut CatalogRebuild,
            limit: usize,
        ) -> Result<bool> {
            self.check_stamp(&state.stamp)?;
            crate::check_limit("catalog", "entries", limit, 1..=MAX_PAGE_ENTRIES)?;
            if state.published {
                return Ok(true);
            }
            if let Some(database) = &state.database {
                let page = self.status(state.cursor.as_ref(), limit)?;
                let transaction = index(database.begin_write())?;
                {
                    let mut table = index(transaction.open_table(RECORDS))?;
                    for capture in page.captures {
                        let bytes = encode(&capture)?;
                        index(table.insert(capture.manifest.as_str(), bytes.as_slice()))?;
                    }
                }
                index(transaction.commit())?;
                state.cursor = page.next;
                if state.cursor.is_some() {
                    return Ok(false);
                }
                drop(state.database.take());
            }
            // A failed publication remains pending, never falsely complete on retry.
            self.store.publish_catalog(&state.temporary)?;
            state.published = true;
            Ok(true)
        }
        /// A hint only: callers must use archive read/verification to establish bytes.
        /// Stale or corrupt indexes fail explicitly; rebuild is a separate operation.
        pub fn catalog_hint(&self, manifest: &str) -> Result<Option<CaptureRef>> {
            self.fresh()?;
            if !crate::is_hash(manifest) {
                return Err(Error::Integrity);
            }
            let file = self.store.catalog_file()?;
            let mut builder = Database::builder();
            builder.set_cache_size(8 * 1024 * 1024);
            builder.set_repair_callback(|session| session.abort());
            let database = index(builder.create_file(file))?;
            let transaction = index(database.begin_read())?;
            let metadata = index(transaction.open_table(META))?;
            let binding = index(metadata.get("binding"))?.ok_or(Error::Catalog)?;
            let head = index(metadata.get("head"))?.ok_or(Error::Catalog)?;
            if binding.value() != self.binding.id()?.as_bytes()
                || head.value() != self.stamp.head.as_bytes()
            {
                return Err(Error::Stale);
            }
            let table = index(transaction.open_table(RECORDS))?;
            let found = index(table.get(manifest))?;
            found
                .map(|bytes| {
                    let capture: CaptureRef = decode(bytes.value(), MAX_METADATA_BYTES)?;
                    capture.validate()?;
                    if capture.manifest != manifest {
                        return Err(Error::Catalog);
                    }
                    Ok(capture)
                })
                .transpose()
        }
    }
}
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub use unix::CatalogRebuild;

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
#[derive(Debug)]
pub struct CatalogRebuild;
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
impl crate::Archive<crate::native::NativeStorage> {
    pub fn begin_catalog_rebuild(&mut self) -> crate::Result<CatalogRebuild> {
        Err(crate::Error::UnsupportedPlatform)
    }
    pub fn rebuild_catalog_step(
        &mut self,
        _: &mut CatalogRebuild,
        _: usize,
    ) -> crate::Result<bool> {
        Err(crate::Error::UnsupportedPlatform)
    }
    pub fn catalog_hint(&self, _: &str) -> crate::Result<Option<crate::CaptureRef>> {
        Err(crate::Error::UnsupportedPlatform)
    }
}
