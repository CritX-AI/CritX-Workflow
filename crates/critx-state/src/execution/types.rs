use crate::{records::Receipt, runtime::ArtifactBinding};
use critx_wire::Digest;
/// Read-only native delivery identity. Cloning its Arc cannot mint an effect permit.
#[derive(Debug)]
pub struct PermitIdentity {
    pub(crate) store: Digest,
    pub(crate) attempt: String,
    pub(crate) activity: String,
    pub(crate) effect: String,
    pub(crate) plan: Digest,
    pub(crate) fence: u64,
    pub(crate) deadline_ms: u64,
    pub(crate) owner: String,
}
impl PermitIdentity {
    pub fn ledger_binding(&self) -> &Digest {
        &self.store
    }
    pub fn attempt(&self) -> &str {
        &self.attempt
    }
    pub fn activity(&self) -> &str {
        &self.activity
    }
    pub fn effect(&self) -> &str {
        &self.effect
    }
    pub fn plan(&self) -> &Digest {
        &self.plan
    }
    pub fn fence(&self) -> u64 {
        self.fence
    }
    pub fn deadline_ms(&self) -> u64 {
        self.deadline_ms
    }
    pub fn owner(&self) -> &str {
        &self.owner
    }
}
/// Only a newly durable start produces this non-cloneable/non-serde permit.
#[derive(Debug)]
pub struct StepPermit {
    pub(crate) identity: std::sync::Arc<PermitIdentity>,
}
impl StepPermit {
    pub(crate) fn new(identity: PermitIdentity) -> Self {
        Self {
            identity: std::sync::Arc::new(identity),
        }
    }
    pub fn read_identity(&self) -> std::sync::Arc<PermitIdentity> {
        std::sync::Arc::clone(&self.identity)
    }
    pub fn ledger_binding(&self) -> &Digest {
        &self.identity.store
    }
    pub fn attempt(&self) -> &str {
        &self.identity.attempt
    }
    pub fn activity(&self) -> &str {
        &self.identity.activity
    }
    pub fn effect(&self) -> &str {
        &self.identity.effect
    }
    pub fn plan(&self) -> &Digest {
        &self.identity.plan
    }
    pub fn fence(&self) -> u64 {
        self.identity.fence
    }
    pub fn deadline_ms(&self) -> u64 {
        self.identity.deadline_ms
    }
    pub fn owner(&self) -> &str {
        &self.identity.owner
    }
}
#[derive(Debug)]
pub enum StepAdmission {
    Ready {
        permit: StepPermit,
        receipt: Receipt,
    },
    Known(Receipt),
    Unresolved {
        request: String,
        binding: Digest,
    },
}
/// Native observer input. Non-success variants require a closed typed effect
/// observation (or the existing complete CheckObservation), not arbitrary bytes.
#[derive(Debug)]
pub enum Settlement<'a> {
    Run(&'a crate::lifecycle::ValidatedRecord),
    /// Terminal no-effect disposition, including named engine admission holds.
    /// Requires typed justification; cancellation is not an observed stop.
    NoEffect {
        observation: &'a ArtifactBinding,
        bytes: &'a [u8],
    },
    Failed {
        observation: &'a ArtifactBinding,
        bytes: &'a [u8],
    },
    Stopped {
        observation: &'a ArtifactBinding,
        bytes: &'a [u8],
    },
    Unknown {
        observation: &'a ArtifactBinding,
        bytes: &'a [u8],
    },
}
/// NoEffect retry requires capability-bound typed native justification.
#[derive(Debug)]
pub enum Reconciliation<'a> {
    Run {
        run: &'a crate::lifecycle::ValidatedRecord,
        completed_at_ms: Option<u64>,
    },
    NoEffect {
        observation: &'a ArtifactBinding,
        bytes: &'a [u8],
    },
    Stopped {
        observation: &'a ArtifactBinding,
        bytes: &'a [u8],
    },
    Unknown {
        observation: &'a ArtifactBinding,
        bytes: &'a [u8],
    },
}
