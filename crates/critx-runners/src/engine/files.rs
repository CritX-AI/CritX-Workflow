//! Native file-ledger admission. This layer returns a durable delivery permit;
//! only a separately qualified executor may consume it to perform an effect.
use super::{CompiledPlan, GateSupport, Registry, Result, RuntimeSelection};
use critx_state::{
    execution::{ExecutionStore, StepAdmission},
    governance::{Capability, Governance},
    store::Publication,
};
use critx_state::{ledger::Permission, records::Head};
use critx_wire::Digest;

#[derive(Debug)]
pub struct AdmissionContext<'a> {
    pub registry: &'a Registry,
    pub runtime: &'a RuntimeSelection,
    pub semantic_preferences: &'a Digest,
    pub governance: &'a Governance,
    pub gates: &'a [GateSupport<'a>],
    pub now_ms: u64,
}
impl CompiledPlan {
    pub fn reserve_files(
        &self,
        store: &mut ExecutionStore,
        expected: &Head,
        sources: &critx_wire::ArtifactSet<'_>,
        admit: &Capability,
        context: &AdmissionContext<'_>,
    ) -> Result<Publication> {
        self.recheck(
            context.registry,
            context.runtime,
            context.semantic_preferences,
            context.governance,
            context.now_ms,
        )?;
        self.validate_authority(context.governance, admit, Permission::Admit, context.now_ms)?;
        self.validate_gates(
            context.registry,
            context.gates,
            context.governance,
            context.now_ms,
        )?;
        Ok(store.reserve(
            expected,
            self.admission(),
            sources,
            context.governance,
            admit,
            context.now_ms,
        )?)
    }
    #[allow(clippy::too_many_arguments)]
    pub fn begin_files(
        &self,
        store: &mut ExecutionStore,
        expected: &Head,
        activity: &str,
        request: &str,
        worker: &str,
        lease_ms: u64,
        execute: &Capability,
        context: &AdmissionContext<'_>,
    ) -> Result<StepAdmission> {
        self.recheck(
            context.registry,
            context.runtime,
            context.semantic_preferences,
            context.governance,
            context.now_ms,
        )?;
        self.validate_authority(
            context.governance,
            execute,
            Permission::Execute,
            context.now_ms,
        )?;
        self.validate_gates(
            context.registry,
            context.gates,
            context.governance,
            context.now_ms,
        )?;
        self.check(activity)?;
        Ok(store.begin(
            expected,
            self.admission(),
            activity,
            request,
            worker,
            lease_ms,
            context.governance,
            execute,
            context.now_ms,
        )?)
    }
}
