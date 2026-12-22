//! A deliberately strict envelope for the restricted canonical V0 checker.
//!
//! A producer must independently enumerate every ownership-relevant instruction.
//! This wrapper detects inconsistent, incomplete *submitted* inventories. It is
//! not an independent authentication of the source compiler or its emitted code.

use std::collections::BTreeSet;

use crate::{verify, verify_with_shadow_v0, Block, Diagnostic, Op, Program, Proof, ShadowEventV0};

pub const CONTRACT_VERSION: &str = "atto-borrow-mir-v1";
const MAX_MIR_OPERATIONS: usize = crate::MAX_OPERATIONS;
const MAX_MIR_BLOCKS: usize = 4096;

/// Metadata needed for reproducibility, NOT cryptographic attestation.
/// Trusted CI must bind these claims to checked-out bytes independently.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Producer {
    pub compiler_git_sha: String,
    pub source_sha256: String,
    pub source_unit_id: u64,
    pub function_id: u64,
}

/// Every ownership-relevant operation must have a closed effect category.
/// A compiler adapter must reject anything it cannot faithfully represent.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Effect {
    Ownership,
    Suspension,
    ActorBoundary,
    /// Verified compiler-supplied lexical critical event, not a lock grant.
    CriticalRegion,
    Control,
    /// Native FFI, unwind, cancellation, unknown lowering etc. fail closed.
    Unsupported,
}

#[derive(Clone, Debug)]
pub struct Instruction {
    pub instruction_id: u64,
    pub source_node_id: u64,
    pub effect: Effect,
    pub operation: Op,
}

#[derive(Clone, Debug)]
pub struct MirBlock {
    pub id: u32,
    pub instructions: Vec<Instruction>,
    pub successors: Vec<u32>,
}

/// expected_instruction_ids is supplied by an *independent* compiler-side
/// census over validated typed MIR, never by filtering this same event stream.
/// This contract checks internal consistency, not the census's authenticity.
#[derive(Clone, Debug)]
pub struct MirFunction {
    pub version: String,
    pub producer: Producer,
    pub entry: u32,
    pub expected_instruction_ids: Vec<u64>,
    pub blocks: Vec<MirBlock>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MirError {
    Invalid(&'static str),
    Unsafe(Diagnostic),
}

pub(crate) fn is_hex(value: &str, expected_len: usize) -> bool {
    value.len() == expected_len && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// The effect class an op must be tagged with; backends tag instructions with this.
pub fn expected_effect(op: &Op) -> Effect {
    match op {
        Op::Suspend => Effect::Suspension,
        Op::ActorHopBorrow { .. }
        | Op::ActorSendPrepare { .. }
        | Op::ActorSendCommit { .. }
        | Op::ActorSendAbort { .. }
        | Op::ActorSendCommitOwned { .. }
        | Op::ActorSendAbortOwned { .. }
        | Op::ActorSendMove { .. }
        | Op::ActorSendCopy { .. }
        | Op::PublishFrozen { .. }
        | Op::PromoteGuarded { .. } => Effect::ActorBoundary,
        Op::CriticalReadEnter { .. }
        | Op::CriticalWriteEnter { .. }
        | Op::CriticalReadAccess { .. }
        | Op::CriticalWriteAccess { .. }
        | Op::CriticalCopyI64 { .. }
        | Op::CriticalExit { .. } => Effect::CriticalRegion,
        Op::Return => Effect::Control,
        _ => Effect::Ownership,
    }
}

/// Validate the envelope, then invoke the original restricted V0 semantics.
///
/// Success is a MODEL result, not compiled-guest execution or verified
/// source-to-MIR-to-machine-code completeness.
pub fn verify_mir(function: &MirFunction) -> Result<Proof, MirError> {
    return verify(&validate_and_lower(function)?).map_err(MirError::Unsafe);
}

/// Verify a complete submitted MIR inventory under the paired-send profile.
/// Source-to-MIR completeness and actual runtime settlement remain separate.
pub fn verify_mir_paired_sends_v1(function: &MirFunction) -> Result<Proof, MirError> {
    crate::verify_paired_sends_v1(&validate_and_lower(function)?).map_err(MirError::Unsafe)
}

/// Validate the complete MIR inventory before observing the verified CFG.
/// Invalid inventories and unsafe graphs publish no events. A sink failure
/// prevents a proof, but already performed observer side effects cannot roll back.
pub fn verify_mir_with_shadow_v0(
    function: &MirFunction,
    sink: &mut dyn FnMut(ShadowEventV0) -> Result<(), Diagnostic>,
) -> Result<Proof, MirError> {
    return verify_with_shadow_v0(&validate_and_lower(function)?, sink).map_err(MirError::Unsafe);
}

pub(crate) fn validate_and_lower(function: &MirFunction) -> Result<Program, MirError> {
    if function.version != CONTRACT_VERSION {
        return Err(MirError::Invalid("E_MIR_VERSION"));
    }
    // Bound the input before allocating the internal CFG copy. The underlying
    // V0 verifier checks the same block limit, but that happens after cloning.
    if function.blocks.is_empty() || function.blocks.len() > MAX_MIR_BLOCKS {
        return Err(MirError::Invalid("E_MIR_CFG_BUDGET"));
    }
    // Preflight every vector length before cloning any caller-owned CFG data.
    let mut edges = 0usize;
    let mut operations = 0usize;
    for block in &function.blocks {
        edges = edges.saturating_add(block.successors.len());
        operations = operations.saturating_add(block.instructions.len());
        if block.instructions.len() > crate::MAX_OPERATIONS_PER_BLOCK || edges > crate::MAX_EDGES {
            return Err(MirError::Invalid("E_MIR_CFG_BUDGET"));
        }
        if operations > MAX_MIR_OPERATIONS {
            return Err(MirError::Invalid("E_MIR_INVENTORY_BUDGET"));
        }
    }
    let producer = &function.producer;
    if !is_hex(&producer.compiler_git_sha, 40)
        || !is_hex(&producer.source_sha256, 64)
        || producer.source_unit_id == 0
        || producer.function_id == 0
    {
        return Err(MirError::Invalid("E_MIR_PRODUCER"));
    }
    if function.expected_instruction_ids.is_empty()
        || function.expected_instruction_ids.len() > MAX_MIR_OPERATIONS
    {
        return Err(MirError::Invalid("E_MIR_INVENTORY_BUDGET"));
    }
    let mut expected = BTreeSet::new();
    for &id in &function.expected_instruction_ids {
        if id == 0 || !expected.insert(id) {
            return Err(MirError::Invalid("E_MIR_DUPLICATE_EXPECTED_ID"));
        }
    }
    let mut observed = BTreeSet::new();
    let mut unsupported = false;
    let mut total = 0usize;
    let mut blocks = Vec::with_capacity(function.blocks.len());
    for block in &function.blocks {
        total = total.saturating_add(block.instructions.len());
        if total > MAX_MIR_OPERATIONS {
            return Err(MirError::Invalid("E_MIR_INVENTORY_BUDGET"));
        }
        let mut ops = Vec::with_capacity(block.instructions.len());
        for instruction in &block.instructions {
            if instruction.instruction_id == 0
                || instruction.source_node_id == 0
                || !observed.insert(instruction.instruction_id)
            {
                return Err(MirError::Invalid("E_MIR_DUPLICATE_OR_MISSING_ID"));
            }
            if instruction.effect == Effect::Unsupported {
                unsupported = true;
            } else if instruction.effect != expected_effect(&instruction.operation) {
                return Err(MirError::Invalid("E_MIR_EFFECT_MISMATCH"));
            }
            ops.push(instruction.operation.clone());
        }
        blocks.push(Block {
            id: block.id,
            operations: ops,
            successors: block.successors.clone(),
        });
    }
    if expected != observed {
        return Err(MirError::Invalid("E_MIR_INCOMPLETE_INVENTORY"));
    }
    if unsupported {
        return Err(MirError::Invalid("E_MIR_UNSUPPORTED_EFFECT"));
    }
    return Ok(Program {
        entry: function.entry,
        blocks,
    });
}

/// Independent wait-effect census for the restricted typed MIR profile.
/// "MayWait" includes indirect calls, cleanup, FFI, admission and cooperation
/// whenever they can suspend or block. It is not a claim of bounded completion.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WaitEffect {
    NoWait,
    MayWait,
    Unknown,
}

/// Bind the effect to its exact source node and position in the MIR CFG.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WaitSite {
    pub block: u32,
    pub ordinal: usize,
    pub instruction_id: u64,
    pub source_node_id: u64,
    pub effect: WaitEffect,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WaitCensus {
    pub producer: Producer,
    pub sites: Vec<WaitSite>,
}

/// Trusted integration boundary. Implementations must compare an independently
/// derived typed source/effect inventory, including implicit cleanup and
/// transitive effects, against the complete lowered instruction inventory.
/// Merely echoing the supplied rows or returning true is not evidence.
pub trait WaitEvidenceResolver {
    fn attest_complete(&mut self, function: &MirFunction, census: &WaitCensus) -> bool;
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum WaitCensusError {
    Canonical(MirError),
    Invalid(&'static str),
    Site {
        instruction_id: u64,
        code: &'static str,
    },
}

/// Does not widen the canonical paired-send MIR gate. A potentially waiting
/// effect must occupy its own explicit Suspend event; combined ownership and
/// wait operations require independently verified splitting and ordering.
/// This conservative profile does not establish deadlock freedom, scheduler
/// fairness, cancellation cleanup, or completeness of an untrusted producer.
pub fn verify_mir_wait_census_v1(
    function: &MirFunction,
    census: &WaitCensus,
    resolver: &mut dyn WaitEvidenceResolver,
) -> Result<Proof, WaitCensusError> {
    use std::collections::BTreeMap;

    if census.sites.is_empty() || census.sites.len() > MAX_MIR_OPERATIONS {
        return Err(WaitCensusError::Invalid("E_WAIT_CENSUS_BUDGET"));
    }
    if census.producer != function.producer {
        return Err(WaitCensusError::Invalid("E_WAIT_CENSUS_PRODUCER"));
    }
    // No resolver invocation until canonical structural and ownership checks
    // and the complete submitted effect inventory have passed.
    let proof = verify_mir_paired_sends_v1(function).map_err(WaitCensusError::Canonical)?;
    let mut sites = BTreeMap::new();
    for site in &census.sites {
        if site.instruction_id == 0 || sites.insert(site.instruction_id, site).is_some() {
            return Err(WaitCensusError::Invalid("E_WAIT_CENSUS_DUPLICATE"));
        }
    }
    for block in &function.blocks {
        for (ordinal, instruction) in block.instructions.iter().enumerate() {
            let id = instruction.instruction_id;
            let error = |code| WaitCensusError::Site {
                instruction_id: id,
                code,
            };
            let site = sites
                .remove(&id)
                .ok_or_else(|| error("E_WAIT_CENSUS_MISSING"))?;
            if site.block != block.id
                || site.ordinal != ordinal
                || site.source_node_id != instruction.source_node_id
            {
                return Err(error("E_WAIT_CENSUS_SITE"));
            }
            if site.effect == WaitEffect::Unknown {
                return Err(error("E_WAIT_EFFECT_UNKNOWN"));
            }
            let suspend = matches!(&instruction.operation, Op::Suspend);
            if suspend != (site.effect == WaitEffect::MayWait) {
                return Err(error("E_WAIT_EFFECT_LOWERING"));
            }
        }
    }
    if !sites.is_empty() {
        return Err(WaitCensusError::Invalid("E_WAIT_CENSUS_EXTRA"));
    }
    if !resolver.attest_complete(function, census) {
        return Err(WaitCensusError::Invalid("E_WAIT_CENSUS_UNATTESTED"));
    }
    Ok(proof)
}
