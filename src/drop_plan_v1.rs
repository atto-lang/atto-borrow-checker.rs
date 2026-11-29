//! Drop elaboration and memory strategy: the bridge from a verified
//! ownership graph to zero-GC, fully AOT-compiled code on every backend.
//!
//! A backend that runs this plan needs no tracing garbage collector for the
//! function: every heap owner is released at a statically known point, and
//! the only runtime state is a one-bit drop flag for owners that are owned on
//! some paths to an exit but not on all of them (exactly Rust's MIR drop
//! elaboration). Shared frozen/guarded regions are the one exception: their
//! storage outlives any single owner and must be reclaimed by a runtime region
//! or reference count. That is still deterministic, not a tracing GC, and the
//! plan names it explicitly (`MemoryStrategy::RegionManaged`).
//!
//! Precondition: the graph is ownership-safe (canonical V0 accepted it, or the
//! hybrid verdict accepted it past V0's join/cycle limits). On an unsafe graph
//! the plan is meaningless; `conformance_v1` only computes it after an accept.
//!
//! The analysis is a forward MAY/MUST dataflow over the whole CFG, including
//! joins and loops (unlike V0's straight-line `cleanup_by_exit` proposal):
//! - MAY-owned: owned on at least one path; MUST-owned: owned on every path.
//! - At each exit block, MUST-owned heap owners get an unconditional drop and
//!   MAY-but-not-MUST owners get a flag-guarded drop, in reverse introduction
//!   order. Copy owners hold no heap storage and are never dropped.
//! - Ownership handed to a task or actor (`TaskCaptureMove`, `ActorSendMove`,
//!   committed `ActorSendPrepare`) is transferred: the receiver's own plan
//!   releases it.
//!
//! Every `Op` is matched without a wildcard: a new operation must decide its
//! ownership effect here before the crate compiles.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use crate::{BlockId, Op, OwnerId, Program, SendTicketId, SharedRegionId};

const MAX_WORK: usize = 2_000_000;

/// How a backend must manage this function's memory.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum MemoryStrategy {
    /// Every heap owner is dropped unconditionally at a known point.
    Static,
    /// As `Static`, plus one-bit runtime drop flags for MAY-owned owners.
    StaticWithFlags,
    /// Shared frozen/guarded regions need region or refcount reclamation
    /// (deterministic, not a tracing GC).
    RegionManaged,
}

impl MemoryStrategy {
    pub fn name(self) -> &'static str {
        return match self {
            MemoryStrategy::Static => "STATIC",
            MemoryStrategy::StaticWithFlags => "STATIC_WITH_FLAGS",
            MemoryStrategy::RegionManaged => "REGION_MANAGED",
        };
    }
}

/// One drop at a function exit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExitDrop {
    pub owner: OwnerId,
    /// True: guard with the owner's drop flag (owned on some paths only).
    pub flagged: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DropPlan {
    /// Drops per exit block, in release order (reverse introduction).
    pub exit_drops: BTreeMap<BlockId, Vec<ExitDrop>>,
    /// Owners that need a runtime drop flag.
    pub flagged_owners: BTreeSet<OwnerId>,
    /// Owners whose storage is handed to a task, actor or shared region.
    pub transferred: BTreeSet<OwnerId>,
    /// Published frozen / guarded regions this function creates.
    pub shared_regions: BTreeSet<SharedRegionId>,
    pub strategy: MemoryStrategy,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct State {
    may: BTreeSet<OwnerId>,
    must: BTreeSet<OwnerId>,
    /// In-flight mailbox escrow: ticket -> owner (MAY), MUST subset by ticket.
    pending_may: BTreeMap<SendTicketId, OwnerId>,
    pending_must: BTreeSet<SendTicketId>,
}

impl State {
    fn own(&mut self, owner: OwnerId) {
        self.may.insert(owner);
        self.must.insert(owner);
    }

    fn release(&mut self, owner: OwnerId) {
        self.may.remove(&owner);
        self.must.remove(&owner);
    }

    /// Join `other` into self; true when self changed.
    fn join(&mut self, other: &State) -> bool {
        let before = self.clone();
        self.may.extend(other.may.iter().copied());
        self.must.retain(|o| other.must.contains(o));
        for (ticket, owner) in &other.pending_may {
            self.pending_may.entry(*ticket).or_insert(*owner);
        }
        self.pending_must.retain(|t| other.pending_must.contains(t));
        return *self != before;
    }
}

/// Facts collected once over the whole graph.
#[derive(Default)]
struct Facts {
    copy: BTreeSet<OwnerId>,
    introduced: Vec<OwnerId>,
    transferred: BTreeSet<OwnerId>,
    regions: BTreeSet<SharedRegionId>,
}

fn introduce(facts: &mut Facts, owner: OwnerId, is_copy: bool) {
    if !facts.introduced.contains(&owner) {
        facts.introduced.push(owner);
    }
    if is_copy {
        facts.copy.insert(owner);
    }
}

fn apply(op: &Op, state: &mut State, facts: &mut Facts) -> Result<(), &'static str> {
    if let Op::ActorSendCommitOwned { owner, ticket } | Op::ActorSendAbortOwned { owner, ticket } =
        *op
    {
        if state.pending_may.get(&ticket) != Some(&owner)
            || !state.pending_must.contains(&ticket)
        {
            return Err("E_CHANNEL_SEND_OWNER_MISMATCH");
        }
    }
    match *op {
        Op::Init { owner, traits } => {
            introduce(facts, owner, traits.is_copy);
            state.own(owner);
        }
        // Destinations inherit Copy from the source (canonical Move/Copy semantics).
        Op::Move { from, into } | Op::Copy { from, into } => {
            let is_copy = facts.copy.contains(&from);
            if let Op::Move { .. } = op {
                state.release(from);
            }
            introduce(facts, into, is_copy);
            state.own(into);
        }
        // Both detached-copy forms inherit the verified source traits,
        // just like Copy. CopyThrough requires an independently proven Copy
        // source in V0; DeepCopy may also clone a non-Copy owner.
        Op::DeepCopy { from, into, .. }
        | Op::CopyThrough {
            owner: from, into, ..
        } => {
            let is_copy = facts.copy.contains(&from);
            introduce(facts, into, is_copy);
            state.own(into);
        }
        // Freeze consumes the mutable owner into a distinct frozen owner that
        // is still locally owned (dropped statically at exit).
        Op::Freeze { from, into, .. } => {
            let is_copy = facts.copy.contains(&from);
            state.release(from);
            introduce(facts, into, is_copy);
            state.own(into);
        }
        Op::Drop { owner } => state.release(owner),
        Op::TaskCaptureMove { owner } | Op::ActorSendMove { owner } => {
            facts.transferred.insert(owner);
            state.release(owner);
        }
        // Escrow: not ours to drop while pending; commit transfers, abort returns.
        Op::ActorSendPrepare { owner, ticket } => {
            state.release(owner);
            state.pending_may.insert(ticket, owner);
            state.pending_must.insert(ticket);
        }
        Op::ActorSendCommit { ticket } | Op::ActorSendCommitOwned { ticket, .. } => {
            if let Some(owner) = state.pending_may.remove(&ticket) {
                facts.transferred.insert(owner);
            }
            state.pending_must.remove(&ticket);
        }
        Op::ActorSendAbort { ticket } | Op::ActorSendAbortOwned { ticket, .. } => {
            let definitely = state.pending_must.remove(&ticket);
            if let Some(owner) = state.pending_may.remove(&ticket) {
                state.may.insert(owner);
                if definitely {
                    state.must.insert(owner);
                }
            }
        }
        // Publication consumes the owner into a runtime-managed shared region.
        Op::PublishFrozen { owner, region, .. } | Op::PromoteGuarded { owner, region } => {
            facts.transferred.insert(owner);
            facts.regions.insert(region);
            state.release(owner);
        }
        Op::CreateWeak { region, .. } => {
            facts.regions.insert(region);
        }
        // No ownership effect: reads, writes, loans, copies of Copy values
        // into tasks/actors, pin/relocate of an owner that stays owned,
        // weak probes, suspension and control.
        Op::Read { .. }
        | Op::Write { .. }
        | Op::Borrow { .. }
        | Op::ReadThrough { .. }
        | Op::WriteThrough { .. }
        | Op::EndBorrow { .. }
        | Op::PinStorage { .. }
        | Op::RelocateStorage { .. }
        | Op::ProbeWeak { .. }
        | Op::TaskCaptureCopy { .. }
        | Op::Suspend
        | Op::ActorHopBorrow { .. }
        | Op::ActorSendCopy { .. }
        | Op::Return => {}
    }
    Ok(())
}

/// Compute the drop plan of an ownership-safe graph. Fails closed on
/// malformed CFGs (unknown entry or successor) and on analysis budgets.
pub fn plan(program: &Program) -> Result<DropPlan, &'static str> {
    let index: BTreeMap<BlockId, usize> = program
        .blocks
        .iter()
        .enumerate()
        .map(|(i, b)| (b.id, i))
        .collect();
    if index.len() != program.blocks.len() {
        return Err("E_CFG_DUPLICATE_BLOCK");
    }
    let Some(&entry) = index.get(&program.entry) else {
        return Err("E_CFG_ENTRY");
    };
    for block in &program.blocks {
        if block.successors.iter().any(|s| !index.contains_key(s)) {
            return Err("E_CFG_EDGE");
        }
    }

    let mut facts = Facts::default();
    let mut incoming: Vec<Option<State>> = vec![None; program.blocks.len()];
    let mut outgoing: Vec<Option<State>> = vec![None; program.blocks.len()];
    incoming[entry] = Some(State::default());
    let mut queue = VecDeque::from([entry]);
    let mut queued = vec![false; program.blocks.len()];
    queued[entry] = true;
    let mut work = 0usize;
    while let Some(i) = queue.pop_front() {
        queued[i] = false;
        let block = &program.blocks[i];
        work = work.saturating_add(1 + block.operations.len());
        if work > MAX_WORK {
            return Err("E_CFG_BUDGET");
        }
        let mut state = incoming[i].clone().expect("queued blocks have a state");
        for op in &block.operations {
            apply(op, &mut state, &mut facts)?;
        }
        outgoing[i] = Some(state.clone());
        for succ in &block.successors {
            let j = index[succ];
            let changed = match &mut incoming[j] {
                slot @ None => {
                    *slot = Some(state.clone());
                    true
                }
                Some(existing) => existing.join(&state),
            };
            if changed && !queued[j] {
                queued[j] = true;
                queue.push_back(j);
            }
        }
    }

    let mut exit_drops = BTreeMap::new();
    let mut flagged_owners = BTreeSet::new();
    for (i, block) in program.blocks.iter().enumerate() {
        if !block.successors.is_empty() {
            continue;
        }
        let Some(state) = &outgoing[i] else { continue }; // unreachable exit
        let mut drops = Vec::new();
        for &owner in facts.introduced.iter().rev() {
            if facts.copy.contains(&owner) || !state.may.contains(&owner) {
                continue;
            }
            let flagged = !state.must.contains(&owner);
            if flagged {
                flagged_owners.insert(owner);
            }
            drops.push(ExitDrop { owner, flagged });
        }
        exit_drops.insert(block.id, drops);
    }
    let strategy = if !facts.regions.is_empty() {
        MemoryStrategy::RegionManaged
    } else if !flagged_owners.is_empty() {
        MemoryStrategy::StaticWithFlags
    } else {
        MemoryStrategy::Static
    };
    return Ok(DropPlan {
        exit_drops,
        flagged_owners,
        transferred: facts.transferred,
        shared_regions: facts.regions,
        strategy,
    });
}
