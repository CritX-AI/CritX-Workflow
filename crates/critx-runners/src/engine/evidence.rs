//! Native retention agreement; byte capacity never confers effect authority.
use super::{EngineError, Result};
use critx_state::runtime as checks;
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvidenceRequirements {
    pub maximum_object_bytes: u64,
    pub maximum_total_bytes: u64,
    pub maximum_objects: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EvidenceLimits {
    pub maximum_object_bytes: u64,
    pub maximum_total_bytes: u64,
    pub maximum_objects: usize,
}
impl EvidenceLimits {
    pub const FILES: Self = Self {
        maximum_object_bytes: 512 * 1024 * 1024,
        maximum_total_bytes: 512 * 1024 * 1024,
        maximum_objects: checks::MAX_ARTIFACTS,
    };
    pub const POSTGRES: Self = Self {
        maximum_object_bytes: 8 * 1024 * 1024,
        maximum_total_bytes: 64 * 1024 * 1024,
        maximum_objects: checks::MAX_ARTIFACTS,
    };
    pub fn artifact_limits(self) -> critx_wire::ArtifactLimits {
        critx_wire::ArtifactLimits {
            max_files: self.maximum_objects,
            max_file_bytes: self.maximum_object_bytes,
            max_total_bytes: self.maximum_total_bytes,
            ..Default::default()
        }
    }
    pub fn admit(self, required: EvidenceRequirements) -> Result<()> {
        if required.maximum_objects == 0
            || required.maximum_object_bytes == 0
            || required.maximum_object_bytes > required.maximum_total_bytes
            || required.maximum_object_bytes > self.maximum_object_bytes
            || required.maximum_total_bytes > self.maximum_total_bytes
            || required.maximum_objects > self.maximum_objects
        {
            return Err(EngineError::Capacity("complete native evidence agreement"));
        }
        Ok(())
    }
}
impl EvidenceRequirements {
    pub fn covers(self, other: Self) -> Result<()> {
        EvidenceLimits {
            maximum_object_bytes: self.maximum_object_bytes,
            maximum_total_bytes: self.maximum_total_bytes,
            maximum_objects: self.maximum_objects,
        }
        .admit(other)
    }
    pub fn union(self, other: Self) -> Self {
        Self {
            maximum_object_bytes: self.maximum_object_bytes.max(other.maximum_object_bytes),
            maximum_total_bytes: self.maximum_total_bytes.max(other.maximum_total_bytes),
            maximum_objects: self.maximum_objects.max(other.maximum_objects),
        }
    }
    /// Check the exact immutable closure against the agreement, without copying
    /// bodies. Aliases are conservatively counted as separate objects.
    pub fn check<'a>(self, objects: impl IntoIterator<Item = &'a [u8]>) -> Result<()> {
        let mut count = 0_usize;
        let mut total = 0_u64;
        for bytes in objects {
            count = count
                .checked_add(1)
                .ok_or(EngineError::Capacity("evidence population overflow"))?;
            total = total
                .checked_add(bytes.len() as u64)
                .ok_or(EngineError::Capacity("evidence byte overflow"))?;
            if bytes.len() as u64 > self.maximum_object_bytes
                || count > self.maximum_objects
                || total > self.maximum_total_bytes
            {
                return Err(EngineError::Capacity("native evidence exceeds agreement"));
            }
        }
        Ok(())
    }
}
