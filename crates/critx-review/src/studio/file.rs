//! A host-selected file and the exact bytes last read or written by this session.
use super::*;
use std::io::{Read, Write};

#[derive(Debug, Clone, serde::Serialize)]
pub struct SourceFile {
    pub path: PathBuf,
    pub expected: Sha256Hex,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct SavedSubject {
    pub document: Key,
    pub version: Bytes,
    pub blob: PathBuf,
    pub source: Option<SourceFile>,
    #[serde(skip)]
    last_written: Option<Sha256Hex>,
}

fn read_file(path: &std::path::Path) -> Result<Vec<u8>> {
    let f = std::fs::File::open(path).map_err(error)?;
    let max = Limits::default().artifacts.max_file_bytes;
    if !f.metadata().map_err(error)?.is_file() {
        return Err(invalid("Choose a regular subject file"));
    }
    let mut data = Vec::new();
    f.take(max + 1).read_to_end(&mut data).map_err(error)?;
    if data.len() as u64 > max {
        return Err(invalid("File exceeds the original size limit"));
    }
    Ok(data)
}
impl SourceFile {
    pub(super) fn read(&self) -> Result<Vec<u8>> {
        read_file(&self.path)
    }
}
impl SavedSubject {
    pub(super) fn new(
        document: Key,
        version: Bytes,
        blob: PathBuf,
        source: Option<SourceFile>,
        last_written: Option<Sha256Hex>,
    ) -> Self {
        Self {
            document,
            version,
            blob,
            source,
            last_written,
        }
    }
    /// Explicitly replace the host-selected file, never part of Save. Keep the updated binding.
    pub fn write_to_file(&mut self) -> Result<()> {
        let source = self
            .source
            .as_mut()
            .ok_or_else(|| invalid("No file was opened for this subject"))?;
        let data = read_file(&self.blob)?;
        if Bytes::of(self.version.key.clone(), &data) != self.version {
            return Err(invalid("The saved subject no longer matches its receipt"));
        }
        let path = &source.path;
        let meta = std::fs::symlink_metadata(path).map_err(error)?;
        if !meta.is_file() || meta.permissions().readonly() {
            return Err(invalid("The destination must be a writable regular file"));
        }
        let mut temp =
            tempfile::NamedTempFile::new_in(path.parent().unwrap_or(std::path::Path::new(".")))
                .map_err(error)?;
        temp.write_all(&data).map_err(error)?;
        temp.as_file()
            .set_permissions(meta.permissions())
            .map_err(error)?;
        temp.as_file().sync_all().map_err(error)?;
        let disk = critx_wire::sha256_hex(&source.read()?);
        if disk != source.expected && Some(&disk) != self.last_written.as_ref() {
            return Err(StudioError::invalid(
                "file_changed",
                "The file changed outside the studio. Nothing was written. Review the outside version first.",
            ));
        }
        temp.persist(path).map_err(error)?;
        self.last_written = Some(self.version.sha256.clone());
        Ok(())
    }
}
