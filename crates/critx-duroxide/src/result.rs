use crate::{Error, Result, runtime::DurableExecutor};
use critx_state::execution::transaction::{PreparedTransaction, TransactionOutcome};
use critx_state::{
    ledger::{LedgerSnapshot, OperationRecord, Permission},
    records as state,
    runtime::{self as checks, ArtifactBinding},
};
use critx_wire::{Digest, canonical_json_bytes};
use std::collections::BTreeMap;

/// Native ledger observation and its selected sealed artifact closure. Runtime
/// completion, domain check result, acceptance and publication remain distinct.
#[derive(Debug)]
pub struct ExecutionResult {
    pub operation: OperationRecord,
    pub artifacts: Vec<ArtifactBinding>,
    pub objects: BTreeMap<Digest, Vec<u8>>,
}
impl DurableExecutor {
    pub async fn result(&self, attempt: &str, digest: &Digest) -> Result<ExecutionResult> {
        let context = self.context(attempt, digest)?;
        let mut locked = self.store.lock().await?;
        context.recheck(Permission::Read, &context.read, self.host.now_ms())?;
        let mut snapshot: LedgerSnapshot =
            state::decode(locked.history.snapshot.as_deref().ok_or(Error::Conflict)?)
                .map_err(|_| Error::Conflict)?;
        let operation = snapshot.operations.remove(attempt).ok_or(Error::Conflict)?;
        if operation.plan != *context.plan.binding() {
            return Err(Error::Conflict);
        }
        let mut selected: BTreeMap<(String, Digest), ArtifactBinding> = BTreeMap::new();
        let mut add = |binding: &ArtifactBinding| -> Result<()> {
            binding.validate().map_err(|_| Error::Conflict)?;
            let bytes = locked
                .history
                .objects
                .get(&binding.digest)
                .ok_or(Error::Conflict)?;
            // The locked native loader has checked each digest once. Aliases
            // retain their metadata without copying or rehashing large bodies.
            if binding.bytes != bytes.len() as u64 {
                return Err(Error::Conflict);
            }
            let key = (binding.id.clone(), binding.digest.clone());
            if let Some(previous) = selected.get(&key) {
                if previous != binding {
                    return Err(Error::Conflict);
                }
            } else {
                selected.insert(key, binding.clone());
            }
            Ok(())
        };
        add(context.plan.binding())?;
        for r in &operation.retained_inputs {
            add(r)?;
        }
        for stage in &context.plan.plan().stages {
            add(&ArtifactBinding::catalog(&stage.definition))?;
        }
        for activity in operation.activities.values() {
            for r in activity
                .result
                .iter()
                .chain(activity.last_observation.iter())
            {
                add(r)?;
            }
            if let Some(r) = &activity.result {
                let raw = locked
                    .history
                    .objects
                    .get(&r.digest)
                    .ok_or(Error::Conflict)?;
                // Reopen only admitted, validated stage runs in this operation.
                let critx_protocol::Record::Run(run) =
                    critx_protocol::decode(critx_protocol::Run::FORMAT, raw, &Default::default())
                        .map_err(|_| Error::Conflict)?
                else {
                    return Err(Error::Conflict);
                };
                for r in run.native.iter().flatten() {
                    add(&ArtifactBinding::record(r))?;
                }
                for output in &run.outputs {
                    add(&ArtifactBinding::raw_bytes(output))?;
                }
            }
            if let Some(reference) = &activity.last_observation
                && reference.format == critx_state::ledger::effect::FORMAT
            {
                let observation = critx_state::ledger::effect::decode(
                    locked
                        .history
                        .objects
                        .get(&reference.digest)
                        .ok_or(Error::Conflict)?,
                )
                .map_err(|_| Error::Conflict)?;
                for reference in observation.sources() {
                    add(reference)?;
                }
            }
        }
        if let Some(reference) = &operation.receipt {
            add(reference)?;
        }
        // Producer result assertions never expand read scope. Only approved
        // inputs and native-attested observed inventories select exported bodies.
        let mut objects = BTreeMap::new();
        for binding in selected.values() {
            if !objects.contains_key(&binding.digest) {
                objects.insert(
                    binding.digest.clone(),
                    locked
                        .history
                        .objects
                        .remove(&binding.digest)
                        .ok_or(Error::Conflict)?,
                );
            }
        }
        Ok(ExecutionResult {
            operation,
            artifacts: selected.into_values().collect(),
            objects,
        })
    }
    /// Publish caller-supplied typed terminal evidence under native Observe
    /// authority. The shared transition guard verifies the full exact population;
    /// this provider does not invent a domain receipt from runtime status.
    pub async fn record_receipt(
        &self,
        attempt: &str,
        digest: &Digest,
        request: &str,
        reference: &ArtifactBinding,
        bytes: &[u8],
    ) -> Result<TransactionOutcome> {
        let context = self.context(attempt, digest)?;
        let locked = self.store.lock().await?;
        let (mut input, mut publisher) = locked.into_native(
            &self.store,
            &context.governance,
            self.host.as_ref(),
            Some(attempt),
        )?;
        let now = self.host.now_ms();
        context.recheck(Permission::Observe, &context.observe, now)?;
        if bytes.len() > checks::MAX_RECORD_BYTES {
            return Err(Error::Capacity("terminal check receipt object bound"));
        }
        if !reference.matches(bytes) {
            return Err(Error::Conflict);
        }
        let mut next: LedgerSnapshot =
            state::decode(input.snapshot.as_deref().ok_or(Error::Conflict)?)
                .map_err(|_| Error::Conflict)?;
        let operation = next.operations.get_mut(attempt).ok_or(Error::Conflict)?;
        operation.receipt = Some(reference.clone());
        operation.remaining_reservations = 0;
        crate::execution::retain(&mut input, reference, bytes)?;
        let identity = Digest::from_bytes(
            &canonical_json_bytes(&(
                "terminal receipt",
                attempt,
                digest,
                reference,
                context.observe.principal(),
            ))
            .map_err(|_| Error::Invalid("receipt request binding"))?,
        );
        let head = input.head.as_ref().ok_or(Error::Conflict)?;
        next.revision = head
            .revision
            .checked_add(1)
            .ok_or(Error::Invalid("ledger revision overflow"))?;
        next.parent = Some(head.digest.clone());
        let prepared = PreparedTransaction::prepare(
            input,
            request,
            identity,
            next,
            Permission::Observe,
            Some(digest),
            &context.governance,
            &context.observe,
            now,
        )?;
        Ok(prepared.publish(&mut publisher).await?)
    }
}
