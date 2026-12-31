//! Purge history is a private, explicitly ArchiveRead-admitted namespace.
//! It is not raw session capture and cannot appear in context status/projection.
use super::{Result, fail, fresh};
use critx_context::{Storage, native::NativeStorage};
use critx_state::knowledge::ArchiveSink;
use critx_wire::Digest;
use std::{path::Path, sync::Mutex};
#[derive(Debug)]
pub(super) struct PrivateArchive {
    storage: Mutex<NativeStorage>,
}
impl PrivateArchive {
    pub(super) fn open(root: &Path, mission: &str, session: &str, create: bool) -> Result<Self> {
        let mut storage = if create {
            NativeStorage::stage(root, "purged", &fresh()?)?
        } else {
            NativeStorage::open(root, "purged")?
        };
        let binding = critx_wire::canonical_json_bytes(
            &serde_json::json!({"format":"critx.workflow.purge-custody/1","mission":mission,"session":session}),
        )?;
        if create {
            storage.admit_creation()?;
            storage.put_immutable("binding.json", &binding)?;
            storage.publish()?;
        } else if storage.read("binding.json", 128 * 1024)?.as_deref() != Some(binding.as_slice()) {
            return Err(fail("purge custody binding mismatch"));
        }
        Ok(Self {
            storage: Mutex::new(storage),
        })
    }
}
impl ArchiveSink for PrivateArchive {
    fn preserve(&self, bytes: &[u8], _restricted: bool) -> critx_state::Result<Digest> {
        if bytes.len() > 64 * 1024 * 1024 {
            return Err(critx_state::Error::Invalid("purge archive size"));
        }
        let digest = Digest::from_bytes(bytes);
        let name = format!("{}.bundle", critx_wire::sha256_hex(bytes));
        self.storage
            .lock()
            .map_err(|_| critx_state::Error::Indeterminate)?
            .put_immutable(&name, bytes)
            .map_err(|_| critx_state::Error::Unavailable)?;
        Ok(digest)
    }
    fn read(&self, digest: &Digest) -> critx_state::Result<Vec<u8>> {
        let name = format!("{}.bundle", &digest.as_str()[7..]);
        let bytes = self
            .storage
            .lock()
            .map_err(|_| critx_state::Error::Indeterminate)?
            .read(&name, 64 * 1024 * 1024)
            .map_err(|_| critx_state::Error::Unavailable)?
            .ok_or(critx_state::Error::Unavailable)?;
        if Digest::from_bytes(&bytes) != *digest {
            return Err(critx_state::Error::Invalid("purge bundle digest"));
        }
        Ok(bytes)
    }
}
