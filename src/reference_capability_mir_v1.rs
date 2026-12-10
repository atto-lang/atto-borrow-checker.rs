//! Conservative typed-MIR verifier for Pony-inspired reference capabilities.
//! Host model only: no .atto parsing, compiler/MIR authentication, graph-completeness
//! proof, physical leases, runtime admission, or backend code-generation authority.
use std::collections::{BTreeMap, BTreeSet};

pub const CONTRACT_VERSION: &str = "atto-reference-capability-mir-v1";
const MAX_BLOCKS: usize = 4096;
const MAX_EDGES: usize = 16_384;
const MAX_OPS_PER_BLOCK: usize = 1024;
const MAX_OPS: usize = 100_000;
const MAX_HANDLES: usize = 16_384;
const MAX_STATE_FANOUT_WORK: usize = 1_000_000;
const MAX_STATE_VALIDATION_WORK: usize = 2_000_000;

pub type ValueId = u32;
pub type ActorId = u32;
pub type DomainId = u32;
pub type BlockId = u32;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum Capability {
    Iso,
    Val,
    Ref,
    Box,
    Trn,
    Tag,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Effect {
    Ownership,
    ActorBoundary,
    Control,
    Unsupported,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Op {
    Init {
        value: ValueId,
        capability: Capability,
        actor: ActorId,
        domain: DomainId,
    },
    Read {
        value: ValueId,
        actor: ActorId,
        domain: DomainId,
    },
    Write {
        value: ValueId,
        actor: ActorId,
        domain: DomainId,
    },
    View {
        from: ValueId,
        into: ValueId,
        capability: Capability,
        actor: ActorId,
        domain: DomainId,
        into_actor: ActorId,
        into_domain: DomainId,
    },
    EndView {
        value: ValueId,
        actor: ActorId,
        domain: DomainId,
    },
    Freeze {
        from: ValueId,
        into: ValueId,
        actor: ActorId,
        domain: DomainId,
    },
    TransferIso {
        from: ValueId,
        into: ValueId,
        to_actor: ActorId,
        to_domain: DomainId,
        actor: ActorId,
        domain: DomainId,
    },
    ShareVal {
        from: ValueId,
        into: ValueId,
        to_actor: ActorId,
        to_domain: DomainId,
        actor: ActorId,
        domain: DomainId,
    },
    Move {
        from: ValueId,
        into: ValueId,
        actor: ActorId,
        domain: DomainId,
    },
    Identity {
        left: ValueId,
        right: ValueId,
        actor: ActorId,
        domain: DomainId,
    },
    Return,
}

#[derive(Clone, Debug)]
pub struct Instruction {
    pub instruction_id: u64,
    pub source_node_id: u64,
    pub effect: Effect,
    pub operation: Op,
}
#[derive(Clone, Debug)]
pub struct Block {
    pub id: BlockId,
    pub instructions: Vec<Instruction>,
    pub successors: Vec<BlockId>,
}
#[derive(Clone, Debug)]
pub struct Producer {
    pub compiler_git_sha: String,
    pub source_sha256: String,
    pub source_unit_id: u64,
    pub function_id: u64,
}
#[derive(Clone, Debug)]
pub struct Function {
    pub version: String,
    pub producer: Producer,
    pub entry: BlockId,
    pub expected_instruction_ids: Vec<u64>,
    pub blocks: Vec<Block>,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Diagnostic {
    pub code: &'static str,
    pub block: BlockId,
    pub instruction: usize,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Proof {
    pub live_owners_by_exit: BTreeMap<BlockId, Vec<ValueId>>,
    /// Shared immutable handles remain valid at exit and are released by scope cleanup.
    pub shared_val_handles_by_exit: BTreeMap<BlockId, Vec<ValueId>>,
    pub checked_instructions: usize,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Handle {
    allocation: ValueId,
    capability: Capability,
    actor: ActorId,
    domain: DomainId,
    owning: bool,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Allocation {
    owner: ValueId,
    actor: ActorId,
    domain: DomainId,
    frozen: bool,
}
#[derive(Clone, Debug, Default, Eq, PartialEq)]
struct State {
    handles: BTreeMap<ValueId, Handle>,
    allocations: BTreeMap<ValueId, Allocation>,
    /// Bounded O(log n) count of live Box views per allocation; avoids
    /// rescanning every handle on each write/move/freeze transition.
    box_view_counts: BTreeMap<ValueId, usize>,
    ever_handles: BTreeSet<ValueId>,
}

pub fn expected_effect(op: &Op) -> Effect {
    match op {
        Op::TransferIso { .. } | Op::ShareVal { .. } => Effect::ActorBoundary,
        Op::View {
            actor,
            domain,
            into_actor,
            into_domain,
            ..
        } if actor != into_actor || domain != into_domain => Effect::ActorBoundary,
        Op::Return => Effect::Control,
        _ => Effect::Ownership,
    }
}

/// Checks a bounded typed-MIR graph with exact-state inductive loop invariants. The expected ID census and
/// producer fields are self-consistency inputs, not independently authenticated facts.
pub fn verify(function: &Function) -> Result<Proof, Diagnostic> {
    validate_envelope(function)?;
    let mut blocks = BTreeMap::new();
    let mut indegree = BTreeMap::<BlockId, usize>::new();
    let mut checked_instructions = 0usize;
    for block in &function.blocks {
        if blocks.insert(block.id, block).is_some() {
            return Err(diag("E_CAP_MIR_DUPLICATE_BLOCK", block.id, 0));
        }
        indegree.insert(block.id, 0);
        checked_instructions = checked_instructions.saturating_add(block.instructions.len());
    }
    if !blocks.contains_key(&function.entry) {
        return Err(diag("E_CAP_MIR_ENTRY", function.entry, 0));
    }
    for block in &function.blocks {
        let mut seen_successors = BTreeSet::new();
        for &next in &block.successors {
            if !seen_successors.insert(next) {
                return Err(diag("E_CAP_MIR_DUPLICATE_SUCCESSOR", block.id, 0));
            }
            let Some(degree) = indegree.get_mut(&next) else {
                return Err(diag("E_CAP_MIR_UNKNOWN_SUCCESSOR", block.id, 0));
            };
            *degree = degree.saturating_add(1);
        }
        validate_exit_shape(block)?;
    }
    if indegree.get(&function.entry) != Some(&0) {
        return Err(diag("E_CAP_MIR_ENTRY_HAS_PREDECESSOR", function.entry, 0));
    }

    // Assign one entry state to each reachable block. Every subsequent
    // incoming edge (including backedges) must establish the same state.
    // This is a conservative inductive invariant, not a widening analysis.
    let mut incoming = BTreeMap::<BlockId, State>::new();
    incoming.insert(function.entry, State::default());
    let mut ready = BTreeSet::from([function.entry]);
    let mut exits = BTreeMap::new();
    let mut shared_vals = BTreeMap::new();
    // Charge full state comparisons/clones at every outgoing edge. A small
    // CFG with a large owner set must not amplify into unbounded work.
    let mut state_fanout_work = 0usize;
    let mut state_validation_work = 0usize;
    while let Some(id) = ready.pop_first() {
        let mut state = incoming[&id].clone();
        state_fanout_work = state_fanout_work.saturating_add(state_work(&state));
        if state_fanout_work > MAX_STATE_FANOUT_WORK {
            return Err(diag("E_CAP_MIR_STATE_WORK_BUDGET", id, 0));
        }
        let block = blocks[&id];
        for (index, instruction) in block.instructions.iter().enumerate() {
            apply(&mut state, &instruction.operation, id, index)?;
            state_validation_work = state_validation_work
                .saturating_add(state.handles.len())
                .saturating_add(state.allocations.len())
                .saturating_add(state.box_view_counts.len());
            if state_validation_work > MAX_STATE_VALIDATION_WORK {
                return Err(diag("E_CAP_MIR_STATE_VALIDATION_WORK_BUDGET", id, index));
            }
            validate_state(&state).map_err(|code| diag(code, id, index))?;
        }
        if block.successors.is_empty() {
            if state
                .handles
                .values()
                .any(|h| matches!(h.capability, Capability::Box | Capability::Tag))
            {
                return Err(diag(
                    "E_CAP_VIEW_LEAK_AT_EXIT",
                    id,
                    block.instructions.len(),
                ));
            }
            let mut owners: Vec<_> = state
                .handles
                .iter()
                .filter_map(|(&v, h)| h.owning.then_some(v))
                .collect();
            let mut shared: Vec<_> = state
                .handles
                .iter()
                .filter_map(|(&v, h)| (!h.owning && h.capability == Capability::Val).then_some(v))
                .collect();
            owners.sort_unstable();
            shared.sort_unstable();
            exits.insert(id, owners);
            shared_vals.insert(id, shared);
        }
        let state_cost = state_work(&state);
        for &next in &block.successors {
            state_fanout_work = state_fanout_work.saturating_add(state_cost);
            if state_fanout_work > MAX_STATE_FANOUT_WORK {
                return Err(diag(
                    "E_CAP_MIR_STATE_WORK_BUDGET",
                    id,
                    block.instructions.len(),
                ));
            }
            if let Some(previous) = incoming.get(&next) {
                if previous != &state {
                    return Err(diag("E_CAP_MIR_JOIN_UNPROVEN", next, 0));
                }
            } else {
                incoming.insert(next, state.clone());
                ready.insert(next);
            }
        }
    }
    if incoming.len() != blocks.len() {
        let unreachable = blocks
            .keys()
            .find(|id| !incoming.contains_key(*id))
            .copied()
            .unwrap_or(function.entry);
        return Err(diag("E_CAP_MIR_UNREACHABLE", unreachable, 0));
    }
    if exits.is_empty() {
        return Err(diag("E_CAP_MIR_NO_RETURN", function.entry, 0));
    }
    Ok(Proof {
        live_owners_by_exit: exits,
        shared_val_handles_by_exit: shared_vals,
        checked_instructions,
    })
}

fn state_work(state: &State) -> usize {
    state
        .handles
        .len()
        .saturating_add(state.allocations.len())
        .saturating_add(state.ever_handles.len())
        .saturating_add(state.box_view_counts.len())
}

fn validate_envelope(function: &Function) -> Result<(), Diagnostic> {
    let entry = function.entry;
    if function.version != CONTRACT_VERSION {
        return Err(diag("E_CAP_MIR_VERSION", entry, 0));
    }
    if function.blocks.is_empty() || function.blocks.len() > MAX_BLOCKS {
        return Err(diag("E_CAP_MIR_BLOCK_BUDGET", entry, 0));
    }
    let p = &function.producer;
    if !is_hex(&p.compiler_git_sha, 40)
        || !is_hex(&p.source_sha256, 64)
        || p.source_unit_id == 0
        || p.function_id == 0
    {
        return Err(diag("E_CAP_MIR_PRODUCER", entry, 0));
    }
    let mut total = 0usize;
    let mut edges = 0usize;
    for block in &function.blocks {
        total = total.saturating_add(block.instructions.len());
        edges = edges.saturating_add(block.successors.len());
        if block.instructions.len() > MAX_OPS_PER_BLOCK || total > MAX_OPS || edges > MAX_EDGES {
            return Err(diag("E_CAP_MIR_BUDGET", block.id, 0));
        }
    }
    if total == 0 || function.expected_instruction_ids.len() != total {
        return Err(diag("E_CAP_MIR_INVENTORY", entry, 0));
    }
    let mut expected = BTreeSet::new();
    for &id in &function.expected_instruction_ids {
        if id == 0 || !expected.insert(id) {
            return Err(diag("E_CAP_MIR_DUPLICATE_EXPECTED_ID", entry, 0));
        }
    }
    let mut observed = BTreeSet::new();
    for block in &function.blocks {
        for (index, instruction) in block.instructions.iter().enumerate() {
            if instruction.instruction_id == 0
                || instruction.source_node_id == 0
                || !observed.insert(instruction.instruction_id)
            {
                return Err(diag("E_CAP_MIR_DUPLICATE_INSTRUCTION", block.id, index));
            }
            if instruction.effect == Effect::Unsupported
                || instruction.effect != expected_effect(&instruction.operation)
            {
                return Err(diag("E_CAP_MIR_EFFECT", block.id, index));
            }
        }
    }
    if expected != observed {
        return Err(diag("E_CAP_MIR_INVENTORY", entry, 0));
    }
    Ok(())
}

fn validate_exit_shape(block: &Block) -> Result<(), Diagnostic> {
    let returns: Vec<_> = block
        .instructions
        .iter()
        .enumerate()
        .filter_map(|(i, x)| matches!(&x.operation, Op::Return).then_some(i))
        .collect();
    if block.successors.is_empty() {
        if returns.as_slice() != [block.instructions.len().saturating_sub(1)] {
            return Err(diag(
                "E_CAP_MIR_EXIT_SHAPE",
                block.id,
                block.instructions.len(),
            ));
        }
    } else if let Some(&i) = returns.first() {
        return Err(diag("E_CAP_MIR_RETURN_WITH_SUCCESSOR", block.id, i));
    }
    Ok(())
}

fn apply(state: &mut State, op: &Op, block: BlockId, index: usize) -> Result<(), Diagnostic> {
    let bad = |code| diag(code, block, index);
    match *op {
        Op::Init {
            value,
            capability,
            actor,
            domain,
        } => {
            if value == 0 || actor == 0 || domain == 0 {
                return Err(bad("E_CAP_ZERO_ID"));
            }
            if !matches!(
                capability,
                Capability::Iso | Capability::Ref | Capability::Trn
            ) {
                return Err(bad("E_CAP_INIT_KIND"));
            }
            if state.ever_handles.contains(&value) || state.ever_handles.len() >= MAX_HANDLES {
                return Err(bad("E_CAP_HANDLE_REUSED_OR_BUDGET"));
            }
            state.ever_handles.insert(value);
            state.handles.insert(
                value,
                Handle {
                    allocation: value,
                    capability,
                    actor,
                    domain,
                    owning: true,
                },
            );
            state.allocations.insert(
                value,
                Allocation {
                    owner: value,
                    actor,
                    domain,
                    frozen: false,
                },
            );
        }
        Op::Read {
            value,
            actor,
            domain,
        } => {
            let h = handle(state, value).ok_or_else(|| bad("E_CAP_UNKNOWN_HANDLE"))?;
            if h.capability == Capability::Tag {
                return Err(bad("E_CAP_TAG_DEREFERENCE"));
            }
            check_access(state, h, actor, domain).map_err(bad)?;
        }
        Op::Write {
            value,
            actor,
            domain,
        } => {
            let h = handle(state, value).ok_or_else(|| bad("E_CAP_UNKNOWN_HANDLE"))?;
            if !matches!(
                h.capability,
                Capability::Iso | Capability::Ref | Capability::Trn
            ) || !h.owning
            {
                return Err(bad("E_CAP_WRITE_RIGHT_REQUIRED"));
            }
            check_access(state, h, actor, domain).map_err(bad)?;
            let a = state
                .allocations
                .get(&h.allocation)
                .ok_or_else(|| bad("E_CAP_RETIRED"))?;
            if a.frozen {
                return Err(bad("E_CAP_FROZEN_WRITE"));
            }
            if has_box_view(state, h.allocation) {
                return Err(bad("E_CAP_BOX_VIEW_ACTIVE"));
            }
        }
        Op::View {
            from,
            into,
            capability,
            actor,
            domain,
            into_actor,
            into_domain,
        } => {
            let source = handle(state, from).ok_or_else(|| bad("E_CAP_UNKNOWN_HANDLE"))?;
            if into == 0
                || state.ever_handles.contains(&into)
                || state.ever_handles.len() >= MAX_HANDLES
            {
                return Err(bad("E_CAP_HANDLE_REUSED_OR_BUDGET"));
            }
            if !matches!(capability, Capability::Box | Capability::Tag) {
                return Err(bad("E_CAP_VIEW_KIND"));
            }
            if into_actor == 0 || into_domain == 0 {
                return Err(bad("E_CAP_ZERO_ID"));
            }
            if source.capability == Capability::Tag {
                if source.actor != actor || source.domain != domain {
                    return Err(bad("E_CAP_ACTOR_DOMAIN"));
                }
            } else {
                check_access(state, source, actor, domain).map_err(bad)?;
            }
            if into_actor != actor || into_domain != domain {
                return Err(bad("E_CAP_LOCAL_VIEW_REQUIRED"));
            }
            if capability == Capability::Box && source.capability == Capability::Tag {
                return Err(bad("E_CAP_TAG_DEREFERENCE"));
            }
            let next_box_count = if capability == Capability::Box {
                Some(
                    state
                        .box_view_counts
                        .get(&source.allocation)
                        .copied()
                        .unwrap_or(0)
                        .checked_add(1)
                        .ok_or_else(|| bad("E_CAP_VIEW_COUNT_OVERFLOW"))?,
                )
            } else {
                None
            };
            state.ever_handles.insert(into);
            state.handles.insert(
                into,
                Handle {
                    allocation: source.allocation,
                    capability,
                    actor: into_actor,
                    domain: into_domain,
                    owning: false,
                },
            );
            if let Some(count) = next_box_count {
                state.box_view_counts.insert(source.allocation, count);
            }
        }
        Op::EndView {
            value,
            actor,
            domain,
        } => {
            let h = handle(state, value).ok_or_else(|| bad("E_CAP_UNKNOWN_HANDLE"))?;
            if h.owning || !matches!(h.capability, Capability::Box | Capability::Tag) {
                return Err(bad("E_CAP_ENDVIEW_OWNER"));
            }
            if h.actor != actor || h.domain != domain {
                return Err(bad("E_CAP_ACTOR_DOMAIN"));
            }
            let next_box_count = if h.capability == Capability::Box {
                let Some(count) = state.box_view_counts.get(&h.allocation).copied() else {
                    return Err(bad("E_CAP_VIEW_COUNT_CORRUPT"));
                };
                if count == 0 {
                    return Err(bad("E_CAP_VIEW_COUNT_CORRUPT"));
                }
                Some(count - 1)
            } else {
                None
            };
            state.handles.remove(&value);
            if let Some(count) = next_box_count {
                if count == 0 {
                    state.box_view_counts.remove(&h.allocation);
                } else {
                    state.box_view_counts.insert(h.allocation, count);
                }
            }
        }
        Op::Freeze {
            from,
            into,
            actor,
            domain,
        } => {
            let source = handle(state, from).ok_or_else(|| bad("E_CAP_UNKNOWN_HANDLE"))?;
            if !source.owning || !matches!(source.capability, Capability::Iso | Capability::Trn) {
                return Err(bad("E_CAP_FREEZE_REQUIRES_ISO_OR_TRN"));
            }
            check_access(state, source, actor, domain).map_err(bad)?;
            if into == 0
                || state.ever_handles.contains(&into)
                || state.ever_handles.len() >= MAX_HANDLES
            {
                return Err(bad("E_CAP_HANDLE_REUSED_OR_BUDGET"));
            }
            if has_box_view(state, source.allocation) {
                return Err(bad("E_CAP_BOX_VIEW_ACTIVE"));
            }
            let a = state
                .allocations
                .get_mut(&source.allocation)
                .ok_or_else(|| bad("E_CAP_RETIRED"))?;
            if a.owner != from || a.frozen {
                return Err(bad("E_CAP_NOT_UNIQUE_OWNER"));
            }
            a.owner = into;
            a.frozen = true;
            state.handles.remove(&from);
            state.ever_handles.insert(into);
            state.handles.insert(
                into,
                Handle {
                    allocation: source.allocation,
                    capability: Capability::Val,
                    actor: source.actor,
                    domain: source.domain,
                    owning: true,
                },
            );
        }
        Op::TransferIso {
            from,
            into,
            to_actor,
            to_domain,
            actor,
            domain,
        } => {
            let source = handle(state, from).ok_or_else(|| bad("E_CAP_UNKNOWN_HANDLE"))?;
            if !source.owning || source.capability != Capability::Iso {
                return Err(bad("E_CAP_TRANSFER_REQUIRES_ISO"));
            }
            check_access(state, source, actor, domain).map_err(bad)?;
            if to_actor == 0
                || to_domain == 0
                || into == 0
                || state.ever_handles.contains(&into)
                || state.ever_handles.len() >= MAX_HANDLES
            {
                return Err(bad("E_CAP_HANDLE_REUSED_OR_BUDGET"));
            }
            if has_box_view(state, source.allocation) {
                return Err(bad("E_CAP_BOX_VIEW_ACTIVE"));
            }
            let a = state
                .allocations
                .get_mut(&source.allocation)
                .ok_or_else(|| bad("E_CAP_RETIRED"))?;
            if a.owner != from || a.frozen {
                return Err(bad("E_CAP_NOT_UNIQUE_OWNER"));
            }
            a.owner = into;
            a.actor = to_actor;
            a.domain = to_domain;
            state.handles.remove(&from);
            state.ever_handles.insert(into);
            state.handles.insert(
                into,
                Handle {
                    allocation: source.allocation,
                    capability: Capability::Iso,
                    actor: to_actor,
                    domain: to_domain,
                    owning: true,
                },
            );
        }
        Op::ShareVal {
            from,
            into,
            to_actor,
            to_domain,
            actor,
            domain,
        } => {
            let source = handle(state, from).ok_or_else(|| bad("E_CAP_UNKNOWN_HANDLE"))?;
            if source.capability != Capability::Val {
                return Err(bad("E_CAP_SHARE_REQUIRES_VAL"));
            }
            check_access(state, source, actor, domain).map_err(bad)?;
            if to_actor == 0
                || to_domain == 0
                || into == 0
                || state.ever_handles.contains(&into)
                || state.ever_handles.len() >= MAX_HANDLES
            {
                return Err(bad("E_CAP_HANDLE_REUSED_OR_BUDGET"));
            }
            let a = state
                .allocations
                .get(&source.allocation)
                .ok_or_else(|| bad("E_CAP_RETIRED"))?;
            if !a.frozen {
                return Err(bad("E_CAP_VAL_NOT_FROZEN"));
            }
            state.ever_handles.insert(into);
            state.handles.insert(
                into,
                Handle {
                    allocation: source.allocation,
                    capability: Capability::Val,
                    actor: to_actor,
                    domain: to_domain,
                    owning: false,
                },
            );
        }
        Op::Move {
            from,
            into,
            actor,
            domain,
        } => {
            let source = handle(state, from).ok_or_else(|| bad("E_CAP_UNKNOWN_HANDLE"))?;
            if !source.owning {
                return Err(bad("E_CAP_MOVE_VIEW"));
            }
            check_access(state, source, actor, domain).map_err(bad)?;
            if into == 0
                || state.ever_handles.contains(&into)
                || state.ever_handles.len() >= MAX_HANDLES
            {
                return Err(bad("E_CAP_HANDLE_REUSED_OR_BUDGET"));
            }
            if has_box_view(state, source.allocation) {
                return Err(bad("E_CAP_BOX_VIEW_ACTIVE"));
            }
            let a = state
                .allocations
                .get_mut(&source.allocation)
                .ok_or_else(|| bad("E_CAP_RETIRED"))?;
            if a.owner != from {
                return Err(bad("E_CAP_NOT_UNIQUE_OWNER"));
            }
            a.owner = into;
            state.handles.remove(&from);
            state.ever_handles.insert(into);
            state.handles.insert(
                into,
                Handle {
                    actor: source.actor,
                    domain: source.domain,
                    ..source
                },
            );
        }
        Op::Identity {
            left,
            right,
            actor,
            domain,
        } => {
            let l = handle(state, left).ok_or_else(|| bad("E_CAP_UNKNOWN_HANDLE"))?;
            let r = handle(state, right).ok_or_else(|| bad("E_CAP_UNKNOWN_HANDLE"))?;
            if l.actor != actor || l.domain != domain || r.actor != actor || r.domain != domain {
                return Err(bad("E_CAP_ACTOR_DOMAIN"));
            }
        }
        Op::Return => {}
    }
    Ok(())
}

/// Recomputes the internal ownership/view invariants independently after every
/// MIR operation. The scan is bounded by MAX_HANDLES and prevents counter drift,
/// duplicated owners, stale allocation references, or capability/frozen-state skew.
fn validate_state(state: &State) -> Result<(), &'static str> {
    let mut owners = BTreeMap::<ValueId, usize>::new();
    let mut boxes = BTreeMap::<ValueId, usize>::new();

    for (&value, handle) in &state.handles {
        if value == 0 || handle.actor == 0 || handle.domain == 0 {
            return Err("E_CAP_STATE_ZERO_HANDLE");
        }
        if !state.ever_handles.contains(&value) {
            return Err("E_CAP_STATE_UNISSUED_HANDLE");
        }
        let allocation = state
            .allocations
            .get(&handle.allocation)
            .ok_or("E_CAP_STATE_MISSING_ALLOCATION")?;

        match handle.capability {
            Capability::Val => {
                if !allocation.frozen {
                    return Err("E_CAP_STATE_VAL_NOT_FROZEN");
                }
            }
            Capability::Iso | Capability::Ref | Capability::Trn => {
                if allocation.frozen || !handle.owning {
                    return Err("E_CAP_STATE_MUTABLE_OWNER_SHAPE");
                }
            }
            Capability::Box | Capability::Tag => {
                if handle.owning {
                    return Err("E_CAP_STATE_VIEW_OWNS");
                }
            }
        }

        if handle.owning {
            let count = owners.entry(handle.allocation).or_insert(0);
            *count = count
                .checked_add(1)
                .ok_or("E_CAP_STATE_OWNER_COUNT_OVERFLOW")?;
            if allocation.owner != value
                || allocation.actor != handle.actor
                || allocation.domain != handle.domain
            {
                return Err("E_CAP_STATE_OWNER_MISMATCH");
            }
        }
        if handle.capability == Capability::Box {
            if !allocation.frozen
                && (handle.actor != allocation.actor || handle.domain != allocation.domain)
            {
                return Err("E_CAP_STATE_BOX_DOMAIN");
            }
            let count = boxes.entry(handle.allocation).or_insert(0);
            *count = count
                .checked_add(1)
                .ok_or("E_CAP_STATE_VIEW_COUNT_OVERFLOW")?;
        }
    }

    for (&allocation_id, allocation) in &state.allocations {
        if allocation_id == 0 {
            return Err("E_CAP_STATE_ZERO_ALLOCATION");
        }
        if owners.get(&allocation_id).copied() != Some(1) {
            return Err("E_CAP_STATE_OWNER_CARDINALITY");
        }
        let owner = state
            .handles
            .get(&allocation.owner)
            .ok_or("E_CAP_STATE_OWNER_HANDLE_MISSING")?;
        if !owner.owning || owner.allocation != allocation_id {
            return Err("E_CAP_STATE_OWNER_HANDLE_MISMATCH");
        }
        if allocation.frozen != (owner.capability == Capability::Val) {
            return Err("E_CAP_STATE_FROZEN_CAPABILITY_MISMATCH");
        }
        if boxes.get(&allocation_id).copied().unwrap_or(0)
            != state
                .box_view_counts
                .get(&allocation_id)
                .copied()
                .unwrap_or(0)
        {
            return Err("E_CAP_STATE_BOX_COUNT_MISMATCH");
        }
    }

    for (&allocation_id, &count) in &state.box_view_counts {
        if count == 0 || !state.allocations.contains_key(&allocation_id) {
            return Err("E_CAP_STATE_ORPHAN_BOX_COUNT");
        }
    }
    Ok(())
}

fn handle(state: &State, value: ValueId) -> Option<Handle> {
    state.handles.get(&value).copied()
}

fn check_access(
    state: &State,
    h: Handle,
    actor: ActorId,
    domain: DomainId,
) -> Result<(), &'static str> {
    let a = state
        .allocations
        .get(&h.allocation)
        .ok_or("E_CAP_RETIRED")?;
    if actor != h.actor || domain != h.domain {
        return Err("E_CAP_ACTOR_DOMAIN");
    }
    if h.capability == Capability::Val && !a.frozen {
        return Err("E_CAP_VAL_NOT_FROZEN");
    }
    if !a.frozen && (actor != a.actor || domain != a.domain) {
        return Err("E_CAP_ACTOR_DOMAIN");
    }
    Ok(())
}
fn has_box_view(state: &State, allocation: ValueId) -> bool {
    state.box_view_counts.get(&allocation).copied().unwrap_or(0) > 0
}
fn is_hex(value: &str, size: usize) -> bool {
    value.len() == size && value.bytes().all(|b| b.is_ascii_hexdigit())
}
fn diag(code: &'static str, block: BlockId, instruction: usize) -> Diagnostic {
    Diagnostic {
        code,
        block,
        instruction,
    }
}
