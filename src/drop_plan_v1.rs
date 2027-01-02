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
//!   MAY-but-not-MUST owners get a flag-guarded drop, in reverse acquisition
//!   order when a common static precedence exists. Copy owners hold no heap storage and are never dropped.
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
    /// Drops per exit block, in release order (reverse acquisition).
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
    transferred: BTreeSet<OwnerId>,
    regions: BTreeSet<SharedRegionId>,
    /// Owners released by a DropIfOwned while only MAY-owned (in-loop flags).
    flagged_inline: BTreeSet<OwnerId>,
}

fn introduce(facts: &mut Facts, owner: OwnerId, is_copy: bool) {
    if is_copy {
        facts.copy.insert(owner);
    }
}

fn apply(op: &Op, state: &mut State, facts: &mut Facts) -> Result<(), &'static str> {
    if let Op::ActorSendCommitOwned { owner, ticket } | Op::ActorSendAbortOwned { owner, ticket } =
        *op
    {
        if state.pending_may.get(&ticket) != Some(&owner) || !state.pending_must.contains(&ticket) {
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
        // A detached i64 copied out of sealed actor state: a Copy owner.
        Op::CriticalCopyI64 { into, .. } => {
            introduce(facts, into, true);
            state.own(into);
        }
        // Lexical critical-scope markers: no local ownership effect.
        Op::CriticalReadEnter { .. }
        | Op::CriticalWriteEnter { .. }
        | Op::CriticalReadAccess { .. }
        | Op::CriticalWriteAccess { .. }
        | Op::CriticalExit { .. } => {}
        // Freeze consumes the mutable owner into a distinct frozen owner that
        // is still locally owned (dropped statically at exit).
        Op::Freeze { from, into, .. } => {
            let is_copy = facts.copy.contains(&from);
            state.release(from);
            introduce(facts, into, is_copy);
            state.own(into);
        }
        Op::Drop { owner } => state.release(owner),
        // MAY-but-not-MUST owned here: the release is guarded by the owner's
        // runtime drop flag. Monotone under the fixpoint (MAY grows, MUST shrinks).
        Op::DropIfOwned { owner } => {
            if state.may.contains(&owner) && !state.must.contains(&owner) {
                facts.flagged_inline.insert(owner);
            }
            state.release(owner);
        }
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

// The V0 proof preserves acquisition stamps across moves, freeze and
// escrow abort. For the hybrid root-only subset, independently explore
// ordered owner lists, not worklist discovery order. A finite fixed point
// covers all syntactic paths within this bounded abstraction.
fn hybrid_exit_orders(
    program: &Program,
    index: &BTreeMap<BlockId, usize>,
    entry: usize,
    copies: &BTreeSet<OwnerId>,
) -> Result<BTreeMap<BlockId, Vec<OwnerId>>, &'static str> {
    const MAX_ORDER_STATES: usize = 8192;
    let mut seen = BTreeSet::new();
    let mut queue = VecDeque::from([(entry, Vec::<OwnerId>::new())]);
    seen.insert((entry, Vec::<OwnerId>::new()));
    let mut exits = BTreeMap::<BlockId, BTreeSet<Vec<OwnerId>>>::new();
    let mut work = 0usize;
    while let Some((i, mut live)) = queue.pop_front() {
        let block = &program.blocks[i];
        for op in &block.operations {
            work = work.saturating_add(1 + live.len());
            if work > MAX_WORK {
                return Err("E_DROP_ORDER_BUDGET");
            }
            match *op {
                Op::Init { owner, .. } | Op::Copy { into: owner, .. } => {
                    if live.contains(&owner) || live.len() >= crate::MAX_OWNERS {
                        return Err("E_DROP_ORDER_STATE");
                    }
                    live.push(owner);
                }
                Op::Move { from, into } => {
                    if live.contains(&into) {
                        return Err("E_DROP_ORDER_STATE");
                    }
                    let position = live
                        .iter()
                        .position(|&o| o == from)
                        .ok_or("E_DROP_ORDER_STATE")?;
                    live[position] = into; // same acquisition, different owner
                }
                Op::Drop { owner }
                | Op::TaskCaptureMove { owner }
                | Op::ActorSendMove { owner } => {
                    let position = live
                        .iter()
                        .position(|&o| o == owner)
                        .ok_or("E_DROP_ORDER_STATE")?;
                    live.remove(position);
                }
                Op::DropIfOwned { owner } => {
                    // Path-sensitive: present on this path means owned here.
                    live.retain(|&o| o != owner);
                }
                Op::Read { .. }
                | Op::Write { .. }
                | Op::Borrow { .. }
                | Op::ReadThrough { .. }
                | Op::WriteThrough { .. }
                | Op::EndBorrow { .. }
                | Op::Suspend
                | Op::Return => {}
                _ => return Err("E_DROP_ORDER_UNSUPPORTED"),
            }
        }
        if block.successors.is_empty() {
            live.retain(|o| !copies.contains(o));
            exits.entry(block.id).or_default().insert(live);
        } else {
            for successor in &block.successors {
                work = work.saturating_add(1 + live.len());
                if work > MAX_WORK {
                    return Err("E_DROP_ORDER_BUDGET");
                }
                let key = (index[successor], live.clone());
                if !seen.contains(&key) {
                    if seen.len() >= MAX_ORDER_STATES {
                        return Err("E_DROP_ORDER_BUDGET");
                    }
                    seen.insert(key.clone());
                    queue.push_back(key);
                }
            }
        }
    }
    let mut result = BTreeMap::new();
    for (exit, paths) in exits {
        result.insert(exit, static_exit_order(&paths)?);
    }
    Ok(result)
}

// Each adjacent pair in each filtered path imposes a destruction precedence.
// A topological ordering satisfies every path; a cycle requires a richer
// path-sensitive cleanup plan, which v1 cannot express. Ties are stable.
fn static_exit_order(paths: &BTreeSet<Vec<OwnerId>>) -> Result<Vec<OwnerId>, &'static str> {
    let mut degrees = BTreeMap::<OwnerId, usize>::new();
    let mut edges = BTreeMap::<OwnerId, BTreeSet<OwnerId>>::new();
    for path in paths {
        for &owner in path {
            degrees.entry(owner).or_default();
        }
        for pair in path.windows(2) {
            let (older, newer) = (pair[0], pair[1]);
            if edges.entry(newer).or_default().insert(older) {
                *degrees.entry(older).or_default() += 1;
            }
        }
    }
    let mut ready: BTreeSet<_> = degrees
        .iter()
        .filter_map(|(&owner, &degree)| (degree == 0).then_some(owner))
        .collect();
    let mut order = Vec::new();
    while let Some(owner) = ready.pop_last() {
        order.push(owner);
        if let Some(next) = edges.get(&owner) {
            for dest in next {
                let degree = degrees.get_mut(dest).expect("indexed precedence");
                *degree -= 1;
                if *degree == 0 {
                    ready.insert(*dest);
                }
            }
        }
    }
    if order.len() != degrees.len() {
        return Err("E_DROP_ORDER_PATH_DEPENDENT");
    }
    Ok(order)
}

/// Compute the drop plan of an ownership-safe graph. Fails closed on
/// malformed CFGs (unknown entry or successor) and on analysis budgets.
pub fn plan(program: &Program) -> Result<DropPlan, &'static str> {
    // Bound direct callers before building the index or traversing edges.
    if program.blocks.is_empty() || program.blocks.len() > crate::MAX_BLOCKS {
        return Err("E_CFG_BUDGET");
    }
    let mut edges = 0usize;
    let mut operations = 0usize;
    for block in &program.blocks {
        edges = edges.saturating_add(block.successors.len());
        operations = operations.saturating_add(block.operations.len());
        if edges > crate::MAX_EDGES
            || operations > crate::MAX_OPERATIONS
            || block.operations.len() > crate::MAX_OPERATIONS_PER_BLOCK
        {
            return Err("E_CFG_BUDGET");
        }
    }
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

    // Never construct an executable cleanup proposal from an unsafe graph.
    let v0 = match crate::verify(program) {
        Ok(proof) => Some(proof),
        Err(error) if crate::hybrid_v1::is_cfg_model_limit(error.code) => {
            match crate::hybrid_v1::check(program) {
                Some(Ok(())) => None,
                Some(Err(error)) => return Err(error.code),
                None => return Err("E_DROP_ORDER_UNSUPPORTED"),
            }
        }
        Err(error) => return Err(error.code),
    };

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

    let orders = if let Some(proof) = v0 {
        proof
            .cleanup_by_exit
            .into_iter()
            .map(|(exit, mut owners)| {
                owners.retain(|owner| !facts.copy.contains(owner));
                (exit, owners)
            })
            .collect()
    } else {
        hybrid_exit_orders(program, &index, entry, &facts.copy)?
    };
    let mut exit_drops = BTreeMap::new();
    let mut flagged_owners = facts.flagged_inline.clone();
    for (i, block) in program.blocks.iter().enumerate() {
        if !block.successors.is_empty() {
            continue;
        }
        let Some(state) = &outgoing[i] else { continue }; // unreachable exit
        let mut drops = Vec::new();
        let order = orders.get(&block.id).ok_or("E_DROP_ORDER_STATE")?;
        let expected: BTreeSet<_> = state
            .may
            .iter()
            .copied()
            .filter(|owner| !facts.copy.contains(owner))
            .collect();
        if order.iter().copied().collect::<BTreeSet<_>>() != expected {
            return Err("E_DROP_ORDER_STATE");
        }
        for &owner in order {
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

/// A point where a backend may panic or trap: before operation `operation`
/// of block `block` runs (`operation == len` means after the block's last op,
/// at its terminator).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct PanicSite {
    pub block: BlockId,
    pub operation: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct OrderedState {
    state: State,
    /// For each path that reaches this point, its live heap owners in
    /// acquisition order. An owner in mailbox escrow keeps its place. Paths are
    /// not merged into one list: the order in which the worklist finds them says
    /// nothing about the order in which the program acquires owners.
    orders: BTreeSet<Vec<OwnerId>>,
}

impl OrderedState {
    /// The function entry: one path, nothing acquired.
    fn entry() -> OrderedState {
        return OrderedState {
            state: State::default(),
            orders: BTreeSet::from([Vec::new()]),
        };
    }

    fn apply(&mut self, op: &Op, facts: &mut Facts) -> Result<(), &'static str> {
        // A commit names only its ticket, and `apply` forgets the ticket.
        let committed = match op {
            Op::ActorSendCommit { ticket } | Op::ActorSendCommitOwned { ticket, .. } => {
                self.state.pending_may.get(ticket).copied()
            }
            _ => None,
        };
        apply(op, &mut self.state, facts)?;
        self.orders = std::mem::take(&mut self.orders)
            .into_iter()
            .map(|mut live| {
                reorder(op, &mut live, committed, &facts.copy);
                live
            })
            .collect();
        return Ok(());
    }

    fn join(&mut self, other: &OrderedState) -> bool {
        let paths = self.orders.len();
        self.orders.extend(other.orders.iter().cloned());
        // Not `||`: the states have to be joined in any case.
        return self.state.join(&other.state) | (self.orders.len() != paths);
    }

    fn size(&self) -> usize {
        return self.orders.iter().map(|live| 1 + live.len()).sum();
    }
}

/// What `op` does to the acquisition order on one path. Like `apply`, this has
/// no wildcard.
fn reorder(
    op: &Op,
    live: &mut Vec<OwnerId>,
    committed: Option<OwnerId>,
    copies: &BTreeSet<OwnerId>,
) {
    match *op {
        // Newly acquired. Copy owners hold no heap storage.
        Op::Init { owner: into, .. }
        | Op::Copy { into, .. }
        | Op::DeepCopy { into, .. }
        | Op::CopyThrough { into, .. }
        | Op::CriticalCopyI64 { into, .. } => {
            if !copies.contains(&into) {
                live.retain(|&owner| owner != into);
                live.push(into);
            }
        }
        // The same acquisition under another name.
        Op::Move { from, into } | Op::Freeze { from, into, .. } => {
            if let Some(place) = live.iter().position(|&owner| owner == from) {
                live[place] = into;
            }
        }
        Op::Drop { owner }
        | Op::DropIfOwned { owner }
        | Op::TaskCaptureMove { owner }
        | Op::ActorSendMove { owner }
        | Op::PublishFrozen { owner, .. }
        | Op::PromoteGuarded { owner, .. } => live.retain(|&other| other != owner),
        Op::ActorSendCommit { .. } | Op::ActorSendCommitOwned { .. } => {
            live.retain(|&owner| Some(owner) != committed);
        }
        // An aborted send gives the owner back with its old place.
        Op::ActorSendPrepare { .. }
        | Op::ActorSendAbort { .. }
        | Op::ActorSendAbortOwned { .. }
        | Op::CreateWeak { .. }
        | Op::CriticalReadEnter { .. }
        | Op::CriticalWriteEnter { .. }
        | Op::CriticalReadAccess { .. }
        | Op::CriticalWriteAccess { .. }
        | Op::CriticalExit { .. }
        | Op::Read { .. }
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
}

/// Drops a backend must run when it leaves the function abnormally (panic,
/// checked-arithmetic trap, guest failure) at each `site`: every heap owner
/// MAY-owned there, in reverse acquisition order, flag-guarded when it is not
/// MUST-owned. Loans need no action: a panic exit ends them all.
///
/// The whole graph must be plannable (`plan` succeeds). Each site then fails
/// closed on its own: `E_PANIC_SITE` (no such block/operation, or the block is
/// unreachable), `E_DROP_ORDER_PATH_DEPENDENT` (paths reaching the site
/// acquired common owners in different orders) or `E_PANIC_PENDING_SEND` (a
/// mailbox escrow is in flight, so ownership is neither here nor delivered).
pub fn panic_drops(
    program: &Program,
    sites: &[PanicSite],
) -> Result<BTreeMap<PanicSite, Result<Vec<ExitDrop>, &'static str>>, &'static str> {
    plan(program)?;
    let index: BTreeMap<BlockId, usize> = program
        .blocks
        .iter()
        .enumerate()
        .map(|(i, b)| (b.id, i))
        .collect();
    let entry = index[&program.entry];
    let mut facts = Facts::default();
    let mut incoming: Vec<Option<OrderedState>> = vec![None; program.blocks.len()];
    incoming[entry] = Some(OrderedState::entry());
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
            work = work.saturating_add(state.size());
            if work > MAX_WORK {
                return Err("E_DROP_ORDER_BUDGET");
            }
            state.apply(op, &mut facts)?;
        }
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

    let mut out = BTreeMap::new();
    for &site in sites {
        let result = (|| {
            let &i = index.get(&site.block).ok_or("E_PANIC_SITE")?;
            let block = &program.blocks[i];
            if site.operation > block.operations.len() {
                return Err("E_PANIC_SITE");
            }
            let mut state = incoming[i].clone().ok_or("E_PANIC_SITE")?;
            let mut scratch = Facts {
                copy: facts.copy.clone(),
                ..Facts::default()
            };
            for op in &block.operations[..site.operation] {
                state.apply(op, &mut scratch)?;
            }
            if !state.state.pending_may.is_empty() {
                return Err("E_PANIC_PENDING_SEND");
            }
            let order = static_exit_order(&state.orders)?;
            let expected = state.state.may.iter().filter(|o| !facts.copy.contains(o));
            if order.iter().collect::<BTreeSet<_>>() != expected.collect() {
                return Err("E_DROP_ORDER_STATE");
            }
            return Ok(order
                .into_iter()
                .map(|owner| ExitDrop {
                    owner,
                    flagged: !state.state.must.contains(&owner),
                })
                .collect());
        })();
        out.insert(site, result);
    }
    return Ok(out);
}

#[cfg(test)]
mod order_tests {
    use super::*;

    #[test]
    fn opposite_acquisition_orders_cannot_be_fixed_by_drop_flags() {
        let paths = BTreeSet::from([vec![1, 2], vec![2, 1]]);
        assert_eq!(
            static_exit_order(&paths),
            Err("E_DROP_ORDER_PATH_DEPENDENT")
        );
    }

    // Independent bounded oracle: enumerate all ordered subsets of three
    // owners and every possible global destruction order. No graph/topological
    // sorting is used in the oracle.
    #[test]
    fn static_order_agrees_with_exhaustive_three_owner_path_oracle() {
        let paths = [
            vec![],
            vec![1],
            vec![2],
            vec![3],
            vec![1, 2],
            vec![1, 3],
            vec![2, 1],
            vec![2, 3],
            vec![3, 1],
            vec![3, 2],
            vec![1, 2, 3],
            vec![1, 3, 2],
            vec![2, 1, 3],
            vec![2, 3, 1],
            vec![3, 1, 2],
            vec![3, 2, 1],
        ];
        let permutations = &paths[10..];
        let respects = |order: &[OwnerId], path: &[OwnerId]| {
            let filtered: Vec<_> = order
                .iter()
                .copied()
                .filter(|owner| path.contains(owner))
                .collect();
            filtered.iter().copied().eq(path.iter().rev().copied())
        };
        // Every set of up to three possible acquisition histories (including
        // empty histories), with repetitions collapsed by BTreeSet.
        for a in 0..paths.len() {
            for b in a..paths.len() {
                for c in b..paths.len() {
                    let histories =
                        BTreeSet::from([paths[a].clone(), paths[b].clone(), paths[c].clone()]);
                    let expected = permutations
                        .iter()
                        .any(|order| histories.iter().all(|path| respects(order, path)));
                    let actual = static_exit_order(&histories);
                    if expected {
                        let order = actual.unwrap();
                        let union: BTreeSet<_> = histories.iter().flatten().copied().collect();
                        assert_eq!(order.len(), union.len());
                        assert_eq!(order.iter().copied().collect::<BTreeSet<_>>(), union);
                        assert!(histories.iter().all(|path| respects(&order, path)));
                    } else {
                        assert_eq!(actual, Err("E_DROP_ORDER_PATH_DEPENDENT"));
                    }
                }
            }
        }
    }

    #[test]
    fn compatible_partial_orders_have_a_common_cleanup_order() {
        let paths = BTreeSet::from([vec![1, 2], vec![2, 3], vec![1, 3]]);
        assert_eq!(static_exit_order(&paths), Ok(vec![3, 2, 1]));
    }
}
