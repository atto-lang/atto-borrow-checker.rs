//! A deliberately strict envelope for the restricted canonical V0 checker.
//!
//! A producer must independently enumerate every ownership-relevant instruction.
//! This wrapper detects inconsistent, incomplete *submitted* inventories. It is
//! not an independent authentication of the source compiler or its emitted code.

use std::collections::BTreeSet;
pub mod concurrency;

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
    verify_wait_profile(function, census, resolver, crate::Profile::Paired)
}

/// For a task whose suspended frame may resume or be destroyed on another
/// worker. The adapter must derive transitive Send for every owner (including
/// destructors) and expose all frame state. No cross-actor transfer, native
/// thread creation or shared-reference authority is granted by this proof.
/// Compose actor sends with the separate transfer evidence gate.
pub fn verify_mobile_task_v1(
    function: &MirFunction,
    census: &WaitCensus,
    resolver: &mut dyn WaitEvidenceResolver,
) -> Result<Proof, WaitCensusError> {
    verify_wait_profile(function, census, resolver, crate::Profile::MobileTask)
}

fn verify_wait_profile(
    function: &MirFunction,
    census: &WaitCensus,
    resolver: &mut dyn WaitEvidenceResolver,
    profile: crate::Profile,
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
    let program = validate_and_lower(function).map_err(WaitCensusError::Canonical)?;
    let proof = crate::verify_internal(&program, None, profile)
        .map_err(|error| WaitCensusError::Canonical(MirError::Unsafe(error)))?;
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

/// Operand identities in compiler IR, not runtime endpoint credentials.
/// Dynamic values must be resolved and authenticated by the runtime.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TransferEndpoint {
    HostActor {
        actor: u64,
        incarnation: u64,
    },
    TenantActor {
        vm: u64,
        vm_incarnation: u64,
        actor: u64,
        incarnation: u64,
    },
}

impl TransferEndpoint {
    fn valid(&self) -> bool {
        match *self {
            Self::HostActor { actor, incarnation } => actor != 0 && incarnation != 0,
            Self::TenantActor {
                vm,
                vm_incarnation,
                actor,
                incarnation,
            } => vm != 0 && vm_incarnation != 0 && actor != 0 && incarnation != 0,
        }
    }

    fn tenant(&self) -> bool {
        matches!(self, Self::TenantActor { .. })
    }
}

/// Independently verified lowering plan references. They are not runtime
/// handles and a numeric witness ID alone proves nothing.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TransferBacking {
    DetachedLease {
        allocator_witness: u64,
    },
    Relocated {
        allocator_witness: u64,
    },
    MediatedCodec {
        allocator_witness: u64,
        codec_witness: u64,
        policy_witness: u64,
    },
}

impl TransferBacking {
    fn valid_for(&self, tenant: bool) -> bool {
        match *self {
            Self::DetachedLease { allocator_witness } | Self::Relocated { allocator_witness } => {
                !tenant && allocator_witness != 0
            }
            Self::MediatedCodec {
                allocator_witness,
                codec_witness,
                policy_witness,
            } => allocator_witness != 0 && codec_witness != 0 && policy_witness != 0,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TransferBinding {
    pub owner: crate::OwnerId,
    pub ticket: crate::SendTicketId,
    pub source: TransferEndpoint,
    pub destination: TransferEndpoint,
    pub backing: TransferBacking,
    /// Digest of the independently derived reachable ownership/representation
    /// obligation and complete callable contract, not a self-issued proof.
    pub evidence_sha256: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TransferPhase {
    Prepare,
    Commit,
    Abort,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TransferSite {
    pub block: u32,
    pub ordinal: usize,
    pub instruction_id: u64,
    pub source_node_id: u64,
    pub phase: TransferPhase,
    pub binding: TransferBinding,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TransferCensus {
    pub producer: Producer,
    pub sites: Vec<TransferSite>,
}

/// Implementations must independently derive full typed source/MIR inventory,
/// graph closure, capability and allocator/codec obligations, and confirm
/// that runtime-admission success and failure select the matching CFG edges.
/// An echo of submitted fields or unconditional true is not authentication.
pub trait TransferEvidenceResolver {
    fn attest_complete(&mut self, function: &MirFunction, census: &TransferCensus) -> bool;
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TransferCensusError {
    Canonical(MirError),
    Invalid(&'static str),
    Site {
        instruction_id: u64,
        code: &'static str,
    },
}

/// Opt-in strict paired affine move profile; legacy MIR consumers unchanged.
/// This gate augments the canonical CFG verifier, not a competing borrow
/// checker. Other actor-boundary operations require separate evidence and
/// fail closed here. Compose with the independent wait-effect/complete
/// callable-contract gates. No runtime, guest or compiler-integration claim.
pub fn verify_mir_domain_transfers_v1(
    function: &MirFunction,
    census: &TransferCensus,
    resolver: &mut dyn TransferEvidenceResolver,
) -> Result<Proof, TransferCensusError> {
    use std::collections::BTreeMap;
    if census.sites.len() > MAX_MIR_OPERATIONS {
        return Err(TransferCensusError::Invalid("E_TRANSFER_CENSUS_BUDGET"));
    }
    if census.producer != function.producer {
        return Err(TransferCensusError::Invalid("E_TRANSFER_CENSUS_PRODUCER"));
    }
    let proof = verify_mir_paired_sends_v1(function).map_err(TransferCensusError::Canonical)?;
    let mut sites = BTreeMap::new();
    for site in &census.sites {
        if site.instruction_id == 0 || sites.insert(site.instruction_id, site).is_some() {
            return Err(TransferCensusError::Invalid("E_TRANSFER_CENSUS_DUPLICATE"));
        }
    }
    let mut tickets: BTreeMap<crate::SendTicketId, (&TransferBinding, u8)> = BTreeMap::new();
    for block in &function.blocks {
        for (ordinal, instruction) in block.instructions.iter().enumerate() {
            let id = instruction.instruction_id;
            let error = |code| TransferCensusError::Site {
                instruction_id: id,
                code,
            };
            let (owner, ticket, phase, flag) = match instruction.operation {
                Op::ActorSendPrepare { owner, ticket } => {
                    (owner, ticket, TransferPhase::Prepare, 1)
                }
                Op::ActorSendCommitOwned { owner, ticket } => {
                    (owner, ticket, TransferPhase::Commit, 2)
                }
                Op::ActorSendAbortOwned { owner, ticket } => {
                    (owner, ticket, TransferPhase::Abort, 4)
                }
                _ if instruction.effect == Effect::ActorBoundary => {
                    return Err(error("E_TRANSFER_BOUNDARY_UNSUPPORTED"));
                }
                _ => continue,
            };
            let site = sites
                .remove(&id)
                .ok_or_else(|| error("E_TRANSFER_CENSUS_MISSING"))?;
            if site.block != block.id
                || site.ordinal != ordinal
                || site.source_node_id != instruction.source_node_id
                || site.phase != phase
                || site.binding.owner != owner
                || site.binding.ticket != ticket
            {
                return Err(error("E_TRANSFER_CENSUS_SITE"));
            }
            let b = &site.binding;
            if !b.source.valid()
                || !b.destination.valid()
                || !b
                    .backing
                    .valid_for(b.source.tenant() || b.destination.tenant())
                || !is_hex(&b.evidence_sha256, 64)
                || b.evidence_sha256.bytes().all(|byte| byte == b'0')
            {
                return Err(error("E_TRANSFER_DOMAIN_OR_BACKING"));
            }
            let (prior, flags) = tickets.entry(ticket).or_insert((b, 0));
            if *prior != b {
                return Err(error("E_TRANSFER_BINDING_CHANGED"));
            }
            *flags |= flag;
        }
    }
    if !sites.is_empty() {
        return Err(TransferCensusError::Invalid("E_TRANSFER_CENSUS_EXTRA"));
    }
    // Conservative profile: explicit success AND failure paths. The base
    // checker verifies each CFG path's pending-owner state; the resolver
    // establishes actual correspondence to runtime admission outcomes.
    if tickets.values().any(|(_, phases)| *phases != 7) {
        return Err(TransferCensusError::Invalid("E_TRANSFER_OUTCOME_COVERAGE"));
    }
    if !resolver.attest_complete(function, census) {
        return Err(TransferCensusError::Invalid("E_TRANSFER_CENSUS_UNATTESTED"));
    }
    Ok(proof)
}

#[cfg(test)]
mod domain_transfer_tests {
    use super::*;
    use crate::Traits;

    struct Resolver {
        called: bool,
        permit: bool,
    }

    impl TransferEvidenceResolver for Resolver {
        fn attest_complete(&mut self, _function: &MirFunction, _census: &TransferCensus) -> bool {
            self.called = true;
            self.permit
        }
    }

    fn instruction(id: u64, operation: Op) -> Instruction {
        Instruction {
            instruction_id: id,
            source_node_id: id + 100,
            effect: expected_effect(&operation),
            operation,
        }
    }

    pub(super) fn fixture() -> (MirFunction, TransferCensus) {
        let producer = Producer {
            compiler_git_sha: "a".repeat(40),
            source_sha256: "b".repeat(64),
            source_unit_id: 1,
            function_id: 2,
        };
        let function = MirFunction {
            version: CONTRACT_VERSION.into(),
            producer: producer.clone(),
            entry: 1,
            expected_instruction_ids: (1..=6).collect(),
            blocks: vec![
                MirBlock {
                    id: 1,
                    instructions: vec![
                        instruction(
                            1,
                            Op::Init {
                                owner: 1,
                                traits: Traits {
                                    is_copy: false,
                                    is_send: true,
                                },
                            },
                        ),
                        instruction(
                            2,
                            Op::ActorSendPrepare {
                                owner: 1,
                                ticket: 1,
                            },
                        ),
                    ],
                    successors: vec![2, 3],
                },
                MirBlock {
                    id: 2,
                    instructions: vec![
                        instruction(
                            3,
                            Op::ActorSendCommitOwned {
                                owner: 1,
                                ticket: 1,
                            },
                        ),
                        instruction(4, Op::Return),
                    ],
                    successors: vec![],
                },
                MirBlock {
                    id: 3,
                    instructions: vec![
                        instruction(
                            5,
                            Op::ActorSendAbortOwned {
                                owner: 1,
                                ticket: 1,
                            },
                        ),
                        instruction(6, Op::Return),
                    ],
                    successors: vec![],
                },
            ],
        };
        let binding = TransferBinding {
            owner: 1,
            ticket: 1,
            source: TransferEndpoint::HostActor {
                actor: 10,
                incarnation: 11,
            },
            destination: TransferEndpoint::TenantActor {
                vm: 20,
                vm_incarnation: 21,
                actor: 22,
                incarnation: 23,
            },
            backing: TransferBacking::MediatedCodec {
                allocator_witness: 30,
                codec_witness: 31,
                policy_witness: 32,
            },
            evidence_sha256: "c".repeat(64),
        };
        let sites = [
            (1, 1, 2, TransferPhase::Prepare),
            (2, 0, 3, TransferPhase::Commit),
            (3, 0, 5, TransferPhase::Abort),
        ]
        .into_iter()
        .map(|(block, ordinal, id, phase)| TransferSite {
            block,
            ordinal,
            instruction_id: id,
            source_node_id: id + 100,
            phase,
            binding: binding.clone(),
        })
        .collect();
        (function, TransferCensus { producer, sites })
    }

    fn check(
        function: &MirFunction,
        census: &TransferCensus,
    ) -> Result<Proof, TransferCensusError> {
        let mut resolver = Resolver {
            called: false,
            permit: true,
        };
        verify_mir_domain_transfers_v1(function, census, &mut resolver)
    }

    #[test]
    fn domain_move_reuses_canonical_commit_abort_ownership() {
        let (function, census) = fixture();
        let proof = check(&function, &census).expect("synthetic attested paired send");
        assert!(proof.cleanup_by_exit[&2].is_empty());
        assert_eq!(proof.cleanup_by_exit[&3], vec![1]);
    }

    #[test]
    fn changed_vm_incarnation_on_settlement_is_rejected() {
        let (function, mut census) = fixture();
        if let TransferEndpoint::TenantActor { vm_incarnation, .. } =
            &mut census.sites[1].binding.destination
        {
            *vm_incarnation += 1;
        }
        assert_eq!(
            check(&function, &census),
            Err(TransferCensusError::Site {
                instruction_id: 3,
                code: "E_TRANSFER_BINDING_CHANGED",
            })
        );
    }

    #[test]
    fn tenant_requires_mediated_codec_not_detached_native_lease() {
        let (function, mut census) = fixture();
        for site in &mut census.sites {
            site.binding.backing = TransferBacking::DetachedLease {
                allocator_witness: 30,
            };
        }
        assert_eq!(
            check(&function, &census),
            Err(TransferCensusError::Site {
                instruction_id: 2,
                code: "E_TRANSFER_DOMAIN_OR_BACKING",
            })
        );
    }

    #[test]
    fn trusted_host_transfer_can_use_detached_witness() {
        let (function, mut census) = fixture();
        for site in &mut census.sites {
            site.binding.destination = TransferEndpoint::HostActor {
                actor: 22,
                incarnation: 23,
            };
            site.binding.backing = TransferBacking::DetachedLease {
                allocator_witness: 30,
            };
        }
        assert!(check(&function, &census).is_ok());
    }

    #[test]
    fn missing_duplicate_and_extra_sites_fail_closed() {
        let (function, census) = fixture();
        let mut missing = census.clone();
        missing.sites.pop();
        assert_eq!(
            check(&function, &missing),
            Err(TransferCensusError::Site {
                instruction_id: 5,
                code: "E_TRANSFER_CENSUS_MISSING",
            })
        );
        let mut duplicate = census.clone();
        duplicate.sites.push(duplicate.sites[0].clone());
        assert_eq!(
            check(&function, &duplicate),
            Err(TransferCensusError::Invalid("E_TRANSFER_CENSUS_DUPLICATE"))
        );
        let mut extra = census;
        let mut site = extra.sites[0].clone();
        site.instruction_id = 6;
        extra.sites.push(site);
        assert_eq!(
            check(&function, &extra),
            Err(TransferCensusError::Invalid("E_TRANSFER_CENSUS_EXTRA"))
        );
    }

    #[test]
    fn canonical_move_check_precedes_resolver_and_rejects_live_borrow() {
        let (mut function, census) = fixture();
        function.blocks[0].instructions.insert(
            1,
            instruction(
                7,
                Op::Borrow {
                    owner: 1,
                    loan: 1,
                    kind: crate::BorrowKind::Shared,
                },
            ),
        );
        function.expected_instruction_ids.push(7);
        let mut resolver = Resolver {
            called: false,
            permit: true,
        };
        assert!(matches!(
            verify_mir_domain_transfers_v1(&function, &census, &mut resolver),
            Err(TransferCensusError::Canonical(MirError::Unsafe(_)))
        ));
        assert!(!resolver.called);
    }

    #[test]
    fn rejected_attestation_cannot_publish_proof() {
        let (function, census) = fixture();
        let mut resolver = Resolver {
            called: false,
            permit: false,
        };
        assert_eq!(
            verify_mir_domain_transfers_v1(&function, &census, &mut resolver),
            Err(TransferCensusError::Invalid("E_TRANSFER_CENSUS_UNATTESTED"))
        );
        assert!(resolver.called);
    }

    #[test]
    fn missing_abort_successor_is_not_a_complete_outcome_contract() {
        let (mut function, mut census) = fixture();
        function.blocks.pop();
        function.blocks[0].successors.pop();
        function.expected_instruction_ids.truncate(4);
        census.sites.pop();
        assert_eq!(
            check(&function, &census),
            Err(TransferCensusError::Invalid("E_TRANSFER_OUTCOME_COVERAGE"))
        );
    }
}

#[cfg(test)]
mod mobile_tests {
    use super::*;

    struct Synthetic(bool);
    impl WaitEvidenceResolver for Synthetic {
        fn attest_complete(&mut self, _: &MirFunction, _: &WaitCensus) -> bool {
            self.0 = true;
            true
        }
    }

    pub(super) fn frame(send: bool, middle: Op) -> (MirFunction, WaitCensus) {
        let producer = Producer {
            compiler_git_sha: "a".repeat(40),
            source_sha256: "b".repeat(64),
            source_unit_id: 1,
            function_id: 2,
        };
        let mut census = WaitCensus {
            producer: producer.clone(),
            sites: vec![],
        };
        let mut blocks = vec![];
        for (i, operation) in [
            Op::Init {
                owner: 1,
                traits: crate::Traits {
                    is_send: send,
                    is_copy: false,
                },
            },
            middle,
            Op::Suspend,
            Op::Return,
        ]
        .into_iter()
        .enumerate()
        {
            let id = i as u64 + 1;
            census.sites.push(WaitSite {
                block: id as u32,
                ordinal: 0,
                instruction_id: id,
                source_node_id: id,
                effect: if i == 2 {
                    WaitEffect::MayWait
                } else {
                    WaitEffect::NoWait
                },
            });
            blocks.push(MirBlock {
                id: id as u32,
                instructions: vec![Instruction {
                    instruction_id: id,
                    source_node_id: id,
                    effect: expected_effect(&operation),
                    operation,
                }],
                successors: if i == 3 { vec![] } else { vec![id as u32 + 1] },
            });
        }
        (
            MirFunction {
                version: CONTRACT_VERSION.into(),
                producer,
                entry: 1,
                expected_instruction_ids: vec![1, 2, 3, 4],
                blocks,
            },
            census,
        )
    }

    #[test]
    fn worker_local_cleanup_cannot_travel_even_after_freeze() {
        let (f, c) = frame(
            false,
            Op::Freeze {
                from: 1,
                into: 2,
                deep_proven: true,
            },
        );
        let mut r = Synthetic(false);
        assert!(matches!(
            verify_mobile_task_v1(&f, &c, &mut r),
            Err(WaitCensusError::Canonical(MirError::Unsafe(Diagnostic {
                code: "E_TASK_RESUME_SEND",
                block: 3,
                operation: 0
            })))
        ));
        assert!(!r.0);
        verify_mir_wait_census_v1(&f, &c, &mut r).unwrap();
    }

    #[test]
    fn retired_local_or_live_send_can_resume() {
        for (f, c) in [
            frame(false, Op::Drop { owner: 1 }),
            frame(
                true,
                Op::Freeze {
                    from: 1,
                    into: 2,
                    deep_proven: true,
                },
            ),
        ] {
            let mut r = Synthetic(false);
            verify_mobile_task_v1(&f, &c, &mut r).unwrap();
            assert!(r.0);
        }
    }

    #[test]
    fn pinned_frame_needs_additional_evidence() {
        let (f, c) = frame(
            true,
            Op::PinStorage {
                owner: 1,
                stable_address_proven: true,
            },
        );
        assert!(matches!(
            verify_mobile_task_v1(&f, &c, &mut Synthetic(false)),
            Err(WaitCensusError::Canonical(MirError::Unsafe(Diagnostic {
                code: "E_TASK_RESUME_PIN",
                ..
            })))
        ));
    }
}
