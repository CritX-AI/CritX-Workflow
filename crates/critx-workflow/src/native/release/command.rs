use std::path::PathBuf;

pub const MAX_WAIT_SECONDS: u64 = 86_400;

#[derive(Debug, clap::Subcommand)]
pub enum RoundCommand {
    /// Freeze the inputs and reserve the coordinate and destinations on the enrolled ledger.
    Start {
        description: PathBuf,
        #[arg(long)]
        pins: PathBuf,
        #[arg(long)]
        bindings: String,
        #[arg(long)]
        round: String,
        /// Retired round this release follows in the enrolled ledger.
        #[arg(long)]
        follows: Option<String>,
        /// Seconds to keep the worker attached (0 submits without waiting; maximum 86400).
        #[arg(long, default_value_t = 10, value_parser = clap::value_parser!(u64).range(0..=MAX_WAIT_SECONDS))]
        wait_seconds: u64,
    },
    /// Reconcile original claims and wake the same provider history.
    Resume {
        round: String,
        /// Seconds to keep the worker attached (0 wakes without waiting; maximum 86400).
        #[arg(long, default_value_t = 10, value_parser = clap::value_parser!(u64).range(0..=MAX_WAIT_SECONDS))]
        wait_seconds: u64,
    },
    /// Freeze one reviewed successor of a failed revision.
    Rebind {
        round: String,
        #[arg(long)]
        from: String,
        #[arg(long)]
        pins: PathBuf,
        #[arg(long)]
        change: PathBuf,
    },
    /// Close a round with no unresolved claim and release its destination reservations.
    Retire { round: String },
    /// Read one consistent journal capture without starting a worker.
    Status { round: String },
    /// Export the original journal, frozen inputs and observed evidence for offline audit.
    Handoff {
        round: String,
        /// New private directory under an existing parent.
        #[arg(long)]
        out: PathBuf,
    },
    /// Check the declared probes and record completion before releasing destinations.
    Verify { round: String },
}
impl RoundCommand {
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Start { .. } => "train start",
            Self::Resume { .. } => "train resume",
            Self::Rebind { .. } => "train rebind",
            Self::Retire { .. } => "train retire",
            Self::Status { .. } => "train status",
            Self::Handoff { .. } => "train handoff",
            Self::Verify { .. } => "train verify",
        }
    }
    #[must_use]
    pub fn round(&self) -> &str {
        match self {
            Self::Start { round, .. }
            | Self::Resume { round, .. }
            | Self::Rebind { round, .. }
            | Self::Retire { round }
            | Self::Status { round }
            | Self::Handoff { round, .. }
            | Self::Verify { round } => round,
        }
    }
}
