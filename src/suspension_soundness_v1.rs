//! Soundness of the checker across suspension, cancellation and re-entry.
//!
//! Claim: when the checker accepts an operation, executing it is safe, in
//! programs of any length and next to any number of other receives and tasks.
//!
//! [`Machine`] is a separate description of what the operations do to memory.
//! It knows nothing about the checker's rules. It fails only when something
//! real goes wrong: a use of a cell that another party holds, a dangling
//! reference, a second release, an unguarded access to actor state, and so on.
//!
//! The proof is an induction over the operations of one invocation.
//! - [`related`] says which machines a checker state describes.
//! - The empty checker state describes the empty machine.
//! - From *every* well-formed checker state, not only a reachable one, each
//!   operation that the real [`crate::apply`] accepts is safe in every machine
//!   that the state describes, and the two results are well-formed and related
//!   again. So the length of a program does not matter.
//! - Other invocations run between any two operations. All they can do is
//!   described by [`Machine::interfere`], which keeps the relation. That is the
//!   rely condition, so their number does not matter.
//!
//! The states enumerate two owners and two loans. An operation names at most
//! that many, and [`unrelated_entries_do_not_change_a_verdict`] checks that
//! further owners, loans and tickets only ever make the checker stricter.
//!
//! Assumptions, which a compiler and its runtime have to provide:
//! - the submitted graph has every operation of the source, in order, with a
//!   `Suspend` at each point that may suspend, also inside callees;
//! - the Copy, Send and `*_proven` facts are true;
//! - the runtime's guard is a correct reader/writer lock for one invocation;
//! - a cell that the frame owns may move when the frame suspends.
//!
//! Not claimed: progress, fairness, or that a value read in one critical scope
//! is still current in the next one (`a_stale_read_is_race_free_but_not_atomic`).

use super::*;

/// What goes wrong when an unsafe operation runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Fault {
    /// The cell was released or handed to another party.
    NotHeld,
    /// An access that another live reference excludes.
    Aliased,
    /// A reference to storage that has moved, or to no storage.
    Dangling,
    /// A shared reference or immutable cell is written.
    NotWritable,
    /// A second owner of storage that must have one owner.
    DuplicateOwner,
    /// A cell or a name is overwritten while it still owns storage.
    Leak,
    /// Storage with a promised address moves.
    PinBroken,
    /// Another thread gets, or resumes with, a value tied to this thread.
    ThreadBound,
    /// Actor state is accessed without the guard that the access needs.
    Race,
    /// A guard is requested or kept where that can block the actor forever.
    GuardHeld,
    /// A release, settlement or exit that matches nothing.
    Unmatched,
    /// Shared data without the evidence that it is immutable or still there.
    Unproven,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Holder {
    Me,
    /// In a mailbox reservation; neither side may touch it.
    Escrow(SendTicketId),
    /// Another actor, task or the runtime, which may write or release it now.
    Others,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Cell {
    holder: Holder,
    traits: Traits,
    immutable: bool,
    pinned: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Reference {
    cell: OwnerId,
    exclusive: bool,
    /// The storage has moved since the reference was made.
    stale: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Guard {
    state: ActorStateId,
    scope: CriticalScopeId,
    exclusive: bool,
}

/// Guards that other invocations hold on one actor state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Foreign {
    Readers,
    Writer,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Machine {
    cells: BTreeMap<OwnerId, Cell>,
    references: BTreeMap<LoanId, Reference>,
    guard: Option<Guard>,
    foreign: BTreeMap<ActorStateId, Foreign>,
    regions: BTreeSet<SharedRegionId>,
    weak: BTreeMap<WeakId, SharedRegionId>,
}

#[derive(Clone, Debug)]
enum Step {
    Done(Machine),
    /// The runtime parks the invocation until another one releases its guard.
    Waits,
}

impl Machine {
    fn held(&self, owner: OwnerId) -> Result<Cell, Fault> {
        return match self.cells.get(&owner) {
            Some(cell) if cell.holder == Holder::Me => Ok(*cell),
            _ => Err(Fault::NotHeld),
        };
    }

    /// Read by the owner's name.
    fn readable(&self, owner: OwnerId) -> Result<Cell, Fault> {
        let cell = self.held(owner)?;
        if self
            .references
            .values()
            .any(|r| r.cell == owner && r.exclusive)
        {
            return Err(Fault::Aliased);
        }
        return Ok(cell);
    }

    /// Full permission: no reference of any kind is left.
    fn exclusive(&self, owner: OwnerId) -> Result<Cell, Fault> {
        let cell = self.held(owner)?;
        if self.references.values().any(|r| r.cell == owner) {
            return Err(Fault::Aliased);
        }
        return Ok(cell);
    }

    fn through(&self, owner: OwnerId, loan: LoanId) -> Result<(Cell, Reference), Fault> {
        let reference = *self.references.get(&loan).ok_or(Fault::Dangling)?;
        if reference.cell != owner || reference.stale {
            return Err(Fault::Dangling);
        }
        return Ok((self.held(owner)?, reference));
    }

    fn define(&mut self, owner: OwnerId, cell: Cell) -> Result<(), Fault> {
        if self
            .cells
            .get(&owner)
            .is_some_and(|old| old.holder != Holder::Others)
        {
            return Err(Fault::Leak);
        }
        self.cells.insert(owner, cell);
        return Ok(());
    }

    /// Give the cell to a party that runs on another thread.
    fn hand_over(&mut self, owner: OwnerId, holder: Holder) -> Result<(), Fault> {
        let cell = self.exclusive(owner)?;
        if !cell.traits.is_send {
            return Err(Fault::ThreadBound);
        }
        if cell.pinned {
            return Err(Fault::PinBroken);
        }
        self.cells.insert(owner, Cell { holder, ..cell });
        return Ok(());
    }

    fn escrowed(&self, ticket: SendTicketId) -> Result<OwnerId, Fault> {
        return self
            .cells
            .iter()
            .find(|(_, cell)| cell.holder == Holder::Escrow(ticket))
            .map(|(&owner, _)| owner)
            .ok_or(Fault::Unmatched);
    }

    fn settle(&mut self, owner: OwnerId, holder: Holder) {
        let cell = self.cells.get_mut(&owner).expect("escrowed cell");
        cell.holder = holder;
    }

    fn guarded(&self, state: ActorStateId, write: bool) -> Result<(), Fault> {
        return match self.guard {
            Some(guard) if guard.state == state && (guard.exclusive || !write) => Ok(()),
            _ => Err(Fault::Race),
        };
    }

    fn step(&self, op: &Op) -> Result<Step, Fault> {
        let mut m = self.clone();
        match *op {
            Op::Init { owner, traits } => m.define(
                owner,
                Cell {
                    holder: Holder::Me,
                    traits,
                    immutable: false,
                    pinned: false,
                },
            )?,
            Op::Read { owner } => {
                m.readable(owner)?;
            }
            Op::Write { owner } => {
                if m.exclusive(owner)?.immutable {
                    return Err(Fault::NotWritable);
                }
            }
            Op::Borrow { owner, loan, kind } => {
                let exclusive = kind == BorrowKind::Mutable;
                let cell = if exclusive {
                    m.exclusive(owner)?
                } else {
                    m.readable(owner)?
                };
                if exclusive && cell.immutable {
                    return Err(Fault::NotWritable);
                }
                let reference = Reference {
                    cell: owner,
                    exclusive,
                    stale: false,
                };
                if m.references.insert(loan, reference).is_some() {
                    return Err(Fault::Unmatched);
                }
            }
            Op::ReadThrough { owner, loan } => {
                m.through(owner, loan)?;
            }
            Op::WriteThrough { owner, loan } => {
                let (cell, reference) = m.through(owner, loan)?;
                if !reference.exclusive || cell.immutable {
                    return Err(Fault::NotWritable);
                }
            }
            Op::CopyThrough {
                owner,
                loan,
                into,
                detached_proven,
            } => {
                let (cell, _) = m.through(owner, loan)?;
                if !cell.traits.is_copy || !detached_proven {
                    return Err(Fault::DuplicateOwner);
                }
                m.define(
                    into,
                    Cell {
                        pinned: false,
                        ..cell
                    },
                )?;
            }
            Op::EndBorrow { loan } => {
                m.references.remove(&loan).ok_or(Fault::Unmatched)?;
            }
            Op::Move { from, into } => {
                let cell = m.exclusive(from)?;
                m.cells.remove(&from);
                m.define(into, cell)?;
            }
            Op::Copy { from, into } => {
                let cell = m.readable(from)?;
                if !cell.traits.is_copy {
                    return Err(Fault::DuplicateOwner);
                }
                m.define(
                    into,
                    Cell {
                        pinned: false,
                        ..cell
                    },
                )?;
            }
            Op::DeepCopy {
                from,
                into,
                graph_proven,
            } => {
                let cell = m.readable(from)?;
                if !graph_proven {
                    return Err(Fault::DuplicateOwner);
                }
                m.define(
                    into,
                    Cell {
                        pinned: false,
                        ..cell
                    },
                )?;
            }
            Op::Drop { owner } => {
                m.exclusive(owner)?;
                m.cells.remove(&owner);
            }
            Op::DropIfOwned { owner } => match m.cells.get(&owner).map(|cell| cell.holder) {
                Some(Holder::Me) => {
                    m.exclusive(owner)?;
                    m.cells.remove(&owner);
                }
                Some(Holder::Escrow(_)) => return Err(Fault::NotHeld),
                Some(Holder::Others) | None => {}
            },
            Op::Freeze {
                from,
                into,
                deep_proven,
            } => {
                let cell = m.exclusive(from)?;
                if !deep_proven {
                    return Err(Fault::Unproven);
                }
                if cell.pinned {
                    return Err(Fault::PinBroken);
                }
                m.cells.remove(&from);
                m.define(
                    into,
                    Cell {
                        immutable: true,
                        ..cell
                    },
                )?;
            }
            Op::PinStorage {
                owner,
                stable_address_proven,
            } => {
                let cell = m.held(owner)?;
                if !stable_address_proven {
                    return Err(Fault::PinBroken);
                }
                m.cells.insert(
                    owner,
                    Cell {
                        pinned: true,
                        ..cell
                    },
                );
            }
            Op::RelocateStorage { owner } => {
                if m.held(owner)?.pinned {
                    return Err(Fault::PinBroken);
                }
                if m.references.values().any(|r| r.cell == owner) {
                    return Err(Fault::Dangling);
                }
            }
            Op::CreateWeak {
                region,
                weak,
                generation_fenced,
            } => {
                if !generation_fenced || !m.regions.contains(&region) {
                    return Err(Fault::Unproven);
                }
                m.weak.insert(weak, region);
            }
            Op::ProbeWeak {
                weak,
                generation_fenced,
            } => {
                if !generation_fenced || !m.weak.contains_key(&weak) {
                    return Err(Fault::Unproven);
                }
            }
            Op::TaskCaptureCopy { owner } | Op::ActorSendCopy { owner } => {
                let cell = m.readable(owner)?;
                if !cell.traits.is_copy {
                    return Err(Fault::DuplicateOwner);
                }
                if !cell.traits.is_send {
                    return Err(Fault::ThreadBound);
                }
            }
            Op::TaskCaptureMove { owner }
            | Op::ActorSendMove { owner }
            | Op::PromoteGuarded { owner, .. } => m.hand_over(owner, Holder::Others)?,
            Op::PublishFrozen {
                owner,
                region,
                sync_proven,
            } => {
                m.hand_over(owner, Holder::Others)?;
                if !sync_proven {
                    return Err(Fault::Unproven);
                }
                m.regions.insert(region);
            }
            // The receiver would use a reference while this side runs on.
            Op::ActorHopBorrow { .. } => return Err(Fault::Aliased),
            Op::ActorSendPrepare { owner, ticket } => {
                if m.escrowed(ticket).is_ok() {
                    return Err(Fault::Unmatched);
                }
                m.hand_over(owner, Holder::Escrow(ticket))?;
            }
            Op::ActorSendCommit { ticket } => {
                let owner = m.escrowed(ticket)?;
                m.settle(owner, Holder::Others);
            }
            Op::ActorSendAbort { ticket } => {
                let owner = m.escrowed(ticket)?;
                m.settle(owner, Holder::Me);
            }
            Op::ActorSendCommitOwned { owner, ticket }
            | Op::ActorSendAbortOwned { owner, ticket } => {
                if m.escrowed(ticket)? != owner {
                    return Err(Fault::Unmatched);
                }
                let commit = matches!(op, Op::ActorSendCommitOwned { .. });
                m.settle(owner, if commit { Holder::Others } else { Holder::Me });
            }
            Op::CriticalReadEnter { state, scope } | Op::CriticalWriteEnter { state, scope } => {
                // Waiting for a guard while holding one can wait for itself.
                if m.guard.is_some() {
                    return Err(Fault::GuardHeld);
                }
                let exclusive = matches!(op, Op::CriticalWriteEnter { .. });
                match m.foreign.get(&state) {
                    Some(Foreign::Writer) => return Ok(Step::Waits),
                    Some(Foreign::Readers) if exclusive => return Ok(Step::Waits),
                    _ => {}
                }
                m.guard = Some(Guard {
                    state,
                    scope,
                    exclusive,
                });
            }
            Op::CriticalReadAccess { state, .. } => m.guarded(state, false)?,
            Op::CriticalWriteAccess { state, .. } => m.guarded(state, true)?,
            Op::CriticalCopyI64 { state, into, .. } => {
                m.guarded(state, false)?;
                let traits = Traits {
                    is_copy: true,
                    is_send: true,
                };
                m.define(
                    into,
                    Cell {
                        holder: Holder::Me,
                        traits,
                        immutable: false,
                        pinned: false,
                    },
                )?;
            }
            Op::CriticalExit { scope } => {
                if m.guard.map(|guard| guard.scope) != Some(scope) {
                    return Err(Fault::Unmatched);
                }
                m.guard = None;
            }
            Op::Suspend => m.suspend()?,
            Op::Return => {
                if m.guard.is_some() {
                    return Err(Fault::GuardHeld);
                }
                if !m.references.is_empty() {
                    return Err(Fault::Dangling);
                }
                if m.cells
                    .values()
                    .any(|cell| matches!(cell.holder, Holder::Escrow(_)))
                {
                    return Err(Fault::Unmatched);
                }
            }
        }
        return Ok(Step::Done(m));
    }

    /// The frame is stored away, and its storage may move. Other invocations of
    /// the same actor run before it resumes, and need the actor's guards.
    fn suspend(&mut self) -> Result<(), Fault> {
        if self.guard.is_some() {
            return Err(Fault::GuardHeld);
        }
        for reference in self.references.values_mut() {
            if !self.cells.get(&reference.cell).is_some_and(|c| c.pinned) {
                reference.stale = true;
            }
        }
        if self.references.values().any(|r| r.stale) {
            return Err(Fault::Dangling);
        }
        return Ok(());
    }

    /// Resume on another thread.
    fn migrate(&self) -> Result<(), Fault> {
        let mine = |cell: &&Cell| cell.holder != Holder::Others;
        if self.cells.values().filter(mine).any(|c| !c.traits.is_send) {
            return Err(Fault::ThreadBound);
        }
        return Ok(());
    }

    /// End the invocation by releasing `plan`. Every cell must be released once.
    fn finish(&self, plan: &[OwnerId]) -> Result<(), Fault> {
        let mut m = self.clone();
        for &owner in plan {
            m.exclusive(owner)?;
            m.cells.remove(&owner);
        }
        if m.cells.values().any(|cell| cell.holder == Holder::Me) {
            return Err(Fault::Leak);
        }
        if !m.references.is_empty() {
            return Err(Fault::Dangling);
        }
        return match m.guard {
            Some(_) => Err(Fault::GuardHeld),
            None => Ok(()),
        };
    }

    /// Everything that other invocations can do in one step: take or release a
    /// guard as the lock allows, and release cells that they hold.
    fn interfere(&self) -> Vec<Machine> {
        let mut next = Vec::new();
        for state in STATES {
            let mine = self.guard.filter(|guard| guard.state == state);
            let mut with = |foreign: Option<Foreign>| {
                let mut m = self.clone();
                match foreign {
                    Some(foreign) => m.foreign.insert(state, foreign),
                    None => m.foreign.remove(&state),
                };
                next.push(m);
            };
            match self.foreign.get(&state) {
                Some(_) => with(None),
                None => {
                    if !mine.is_some_and(|guard| guard.exclusive) {
                        with(Some(Foreign::Readers));
                    }
                    if mine.is_none() {
                        with(Some(Foreign::Writer));
                    }
                }
            }
        }
        for (owner, cell) in &self.cells {
            if cell.holder == Holder::Others {
                let mut m = self.clone();
                m.cells.remove(owner);
                next.push(m);
            }
        }
        return next;
    }
}

const OWNERS: [OwnerId; 2] = [1, 2];
const LOANS: [LoanId; 2] = [1, 2];
const TICKETS: [SendTicketId; 2] = [1, 2];
const STATES: [ActorStateId; 2] = [1, 2];
const SCOPES: [CriticalScopeId; 2] = [1, 2];
const REGION: SharedRegionId = 1;
const BOTH: [bool; 2] = [false, true];

fn held_by(state: &State, owner: OwnerId) -> Holder {
    let ticket = state.pending_sends.iter().find(|(_, &held)| held == owner);
    return ticket.map_or(Holder::Me, |(&ticket, _)| Holder::Escrow(ticket));
}

/// The invariant of the checker's own state. The induction proves that it is
/// kept; it is not taken from the code.
fn well_formed(state: &State) -> bool {
    let loans_ok = state.loans.iter().all(|(id, loan)| {
        state.ever_loaned.contains(id)
            && held_by(state, loan.owner) == Holder::Me
            && state.live.get(&loan.owner).is_some_and(|owner| {
                let alone = state
                    .loans
                    .values()
                    .filter(|l| l.owner == loan.owner)
                    .count()
                    == 1;
                loan.kind == BorrowKind::Shared || (alone && !owner.frozen)
            })
    });
    let pending_ok = state.pending_sends.iter().all(|(ticket, owner)| {
        held_by(state, *owner) == Holder::Escrow(*ticket)
            && state
                .live
                .get(owner)
                .is_some_and(|owner| owner.traits.is_send && !owner.pinned)
    });
    let critical_ok = state.critical_scope.is_none()
        || (state.loans.is_empty() && state.pending_sends.is_empty());
    return loans_ok
        && pending_ok
        && critical_ok
        && state.live.keys().all(|o| state.ever_owned.contains(o))
        && state
            .weak_regions
            .values()
            .all(|r| state.published_frozen.contains(r));
}

/// Does the checker state describe this machine?
fn related(state: &State, m: &Machine) -> bool {
    let owners: BTreeSet<OwnerId> = state.live.keys().chain(m.cells.keys()).copied().collect();
    let cells = owners.iter().all(|owner| {
        let cell = m.cells.get(owner);
        match state.live.get(owner) {
            None => cell.is_none_or(|cell| cell.holder == Holder::Others),
            Some(known) => cell.is_some_and(|cell| {
                cell.holder == held_by(state, *owner)
                    && cell.traits == known.traits
                    && cell.immutable == known.frozen
                    && cell.pinned == known.pinned
            }),
        }
    });
    let loans = state.loans.len() == m.references.len()
        && state.loans.iter().all(|(id, loan)| {
            m.references.get(id)
                == Some(&Reference {
                    cell: loan.owner,
                    exclusive: loan.kind == BorrowKind::Mutable,
                    stale: false,
                })
        });
    let guard = state.critical_scope.as_ref().map(|scope| Guard {
        state: scope.state,
        scope: scope.id,
        exclusive: scope.kind == BorrowKind::Mutable,
    });
    let excluded = guard.is_none_or(|guard| match m.foreign.get(&guard.state) {
        None => true,
        Some(Foreign::Readers) => !guard.exclusive,
        Some(Foreign::Writer) => false,
    });
    return cells
        && loans
        && guard == m.guard
        && excluded
        && state.published_frozen == m.regions
        && state.weak_regions == m.weak;
}

/// The machine that a state describes, next to the given foreign guard.
fn machine_of(state: &State, foreign: Option<Foreign>) -> Machine {
    let cells = state.live.iter().map(|(&id, owner)| {
        let cell = Cell {
            holder: held_by(state, id),
            traits: owner.traits,
            immutable: owner.frozen,
            pinned: owner.pinned,
        };
        (id, cell)
    });
    let references = state.loans.iter().map(|(&id, loan)| {
        let reference = Reference {
            cell: loan.owner,
            exclusive: loan.kind == BorrowKind::Mutable,
            stale: false,
        };
        (id, reference)
    });
    return Machine {
        cells: cells.collect(),
        references: references.collect(),
        guard: state.critical_scope.as_ref().map(|scope| Guard {
            state: scope.state,
            scope: scope.id,
            exclusive: scope.kind == BorrowKind::Mutable,
        }),
        foreign: foreign.map(|f| (STATES[0], f)).into_iter().collect(),
        regions: state.published_frozen.clone(),
        weak: state.weak_regions.clone(),
    };
}

fn traits() -> impl Iterator<Item = Traits> {
    return BOTH.into_iter().flat_map(|is_copy| {
        BOTH.into_iter()
            .map(move |is_send| Traits { is_copy, is_send })
    });
}

/// Never owned, no longer owned, or owned with some facts.
fn owner_choices(full: bool) -> Vec<(bool, Option<Owner>)> {
    let mut all = vec![(false, None), (true, None)];
    for traits in traits() {
        for frozen in BOTH {
            for pinned in BOTH {
                if full || (traits.is_copy == traits.is_send && !frozen && !pinned) {
                    let owner = Owner {
                        traits,
                        acquisition: 0,
                        frozen,
                        pinned,
                    };
                    all.push((true, Some(owner)));
                }
            }
        }
    }
    return all;
}

/// Every well-formed checker state over two owners, two loans and two tickets.
/// The checker treats identities alike, so the first owner has all the facts
/// and the second one only the extremes.
fn all_states() -> Vec<State> {
    let mut loan_choices = vec![(false, None), (true, None)];
    for owner in OWNERS {
        for kind in [BorrowKind::Shared, BorrowKind::Mutable] {
            loan_choices.push((true, Some(Loan { owner, kind })));
        }
    }
    let mut scopes = vec![None];
    for state in STATES {
        for kind in [BorrowKind::Shared, BorrowKind::Mutable] {
            scopes.push(Some(CriticalScope {
                state,
                id: SCOPES[0],
                kind,
            }));
        }
    }
    let sends: [&[(SendTicketId, OwnerId)]; 5] = [
        &[],
        &[(1, 1)],
        &[(1, 2)],
        &[(1, 1), (2, 2)],
        &[(1, 2), (2, 1)],
    ];
    let mut states = Vec::new();
    for first in owner_choices(true) {
        for second in owner_choices(false) {
            let mut owned = State::default();
            for (id, (ever, live)) in OWNERS.into_iter().zip([&first, &second]) {
                if *ever {
                    owned.ever_owned.insert(id);
                }
                if let Some(owner) = live {
                    owned.live.insert(id, owner.clone());
                }
            }
            for a in &loan_choices {
                for b in &loan_choices {
                    let mut lent = owned.clone();
                    for (id, (ever, live)) in LOANS.into_iter().zip([a, b]) {
                        if *ever {
                            lent.ever_loaned.insert(id);
                        }
                        if let Some(loan) = live {
                            lent.loans.insert(id, loan.clone());
                        }
                    }
                    if !well_formed(&lent) {
                        continue;
                    }
                    for send in sends {
                        for scope in &scopes {
                            let mut state = lent.clone();
                            state.pending_sends = send.iter().copied().collect();
                            state.critical_scope = scope.clone();
                            if well_formed(&state) {
                                states.push(state);
                            }
                        }
                    }
                }
            }
            for weak in BOTH {
                let mut state = owned.clone();
                state.published_frozen.insert(REGION);
                if weak {
                    state.ever_weak.insert(1);
                    state.weak_regions.insert(1, REGION);
                }
                states.push(state);
            }
        }
    }
    return states;
}

fn all_operations() -> Vec<Op> {
    let mut ops = vec![Op::Suspend, Op::Return];
    for owner in OWNERS {
        for traits in traits() {
            ops.push(Op::Init { owner, traits });
        }
        ops.extend([
            Op::Read { owner },
            Op::Write { owner },
            Op::Drop { owner },
            Op::DropIfOwned { owner },
            Op::RelocateStorage { owner },
            Op::TaskCaptureCopy { owner },
            Op::TaskCaptureMove { owner },
            Op::ActorHopBorrow { owner },
            Op::ActorSendMove { owner },
            Op::ActorSendCopy { owner },
            Op::PromoteGuarded {
                owner,
                region: REGION,
            },
        ]);
        for loan in LOANS {
            for kind in [BorrowKind::Shared, BorrowKind::Mutable] {
                ops.push(Op::Borrow { owner, loan, kind });
            }
            ops.push(Op::ReadThrough { owner, loan });
            ops.push(Op::WriteThrough { owner, loan });
        }
        for ticket in TICKETS {
            ops.push(Op::ActorSendPrepare { owner, ticket });
            ops.push(Op::ActorSendCommitOwned { owner, ticket });
            ops.push(Op::ActorSendAbortOwned { owner, ticket });
        }
        for proven in BOTH {
            ops.push(Op::PinStorage {
                owner,
                stable_address_proven: proven,
            });
            ops.push(Op::PublishFrozen {
                owner,
                region: REGION,
                sync_proven: proven,
            });
        }
        for into in OWNERS {
            ops.push(Op::Move { from: owner, into });
            ops.push(Op::Copy { from: owner, into });
            for proven in BOTH {
                ops.push(Op::DeepCopy {
                    from: owner,
                    into,
                    graph_proven: proven,
                });
                ops.push(Op::Freeze {
                    from: owner,
                    into,
                    deep_proven: proven,
                });
                for loan in LOANS {
                    ops.push(Op::CopyThrough {
                        owner,
                        loan,
                        into,
                        detached_proven: proven,
                    });
                }
            }
        }
    }
    for loan in LOANS {
        ops.push(Op::EndBorrow { loan });
    }
    for ticket in TICKETS {
        ops.push(Op::ActorSendCommit { ticket });
        ops.push(Op::ActorSendAbort { ticket });
    }
    for generation_fenced in BOTH {
        ops.push(Op::ProbeWeak {
            weak: 1,
            generation_fenced,
        });
        ops.push(Op::CreateWeak {
            region: REGION,
            weak: 1,
            generation_fenced,
        });
    }
    for scope in SCOPES {
        ops.push(Op::CriticalExit { scope });
        for state in STATES {
            ops.push(Op::CriticalReadEnter { state, scope });
            ops.push(Op::CriticalWriteEnter { state, scope });
            ops.push(Op::CriticalReadAccess { state, scope });
            ops.push(Op::CriticalWriteAccess { state, scope });
            for into in OWNERS {
                ops.push(Op::CriticalCopyI64 { state, scope, into });
            }
        }
    }
    return ops;
}

/// Owners that the checker says to release when the frame ends here.
fn release_plan(state: &State) -> Vec<OwnerId> {
    return state
        .live
        .keys()
        .copied()
        .filter(|&owner| held_by(state, owner) == Holder::Me)
        .collect();
}

/// How often a rejection was needed, and how often it was only cautious.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Rejections {
    unsafe_steps: u64,
    safe_steps: u64,
}

#[derive(Debug, Default)]
struct Tally {
    accepted: u64,
    suspensions: u64,
    migrations: u64,
    rejected: BTreeMap<&'static str, Rejections>,
}

impl Tally {
    fn reject(&mut self, code: &'static str, outcome: bool) {
        let entry = self.rejected.entry(code).or_default();
        if outcome {
            entry.safe_steps += 1;
        } else {
            entry.unsafe_steps += 1;
        }
    }

    fn add(&mut self, other: Tally) {
        self.accepted += other.accepted;
        self.suspensions += other.suspensions;
        self.migrations += other.migrations;
        for (code, count) in other.rejected {
            let entry = self.rejected.entry(code).or_default();
            entry.unsafe_steps += count.unsafe_steps;
            entry.safe_steps += count.safe_steps;
        }
    }
}

/// The induction step for one state and one operation.
fn check_step(state: &State, op: &Op, foreign: Option<Foreign>, tally: &mut Tally) {
    let machine = machine_of(state, foreign);
    if !related(state, &machine) {
        return; // the foreign guard is excluded by this state's own guard
    }
    for changed in machine.interfere() {
        assert!(
            related(state, &changed),
            "interference breaks {state:?}\n{changed:?}"
        );
    }
    let mut after = state.clone();
    let verdict = apply(&mut after, op, 0, 0);
    let executed = machine.step(op);
    if let Err(diagnostic) = verdict {
        return tally.reject(diagnostic.code, executed.is_ok());
    }
    tally.accepted += 1;
    let context = || format!("{op:?}\nfrom {state:?}\nin {machine:?}");
    assert!(
        well_formed(&after),
        "invariant lost: {}\nto {after:?}",
        context()
    );
    let result = match executed {
        Err(fault) => panic!("accepted but unsafe ({fault:?}): {}", context()),
        Ok(Step::Waits) => return,
        Ok(Step::Done(result)) => result,
    };
    assert!(
        related(&after, &result),
        "states disagree: {}\nto {after:?}\nand {result:?}",
        context()
    );
    match op {
        Op::Suspend => {
            tally.suspensions += 1;
            // The task can be cancelled here. Its frame is then released by
            // plan, and its reserved messages are settled by the mailbox.
            let cancelled = result.finish(&release_plan(&after));
            assert_eq!(cancelled, Ok(()), "cancellation: {}", context());
            match mobile_resume_violation(&after) {
                Some(code) => tally.reject(code, result.migrate().is_ok()),
                None => {
                    tally.migrations += 1;
                    assert_eq!(result.migrate(), Ok(()), "migration: {}", context());
                }
            }
        }
        Op::Return => assert_eq!(
            result.finish(&release_plan(&after)),
            Ok(()),
            "exit: {}",
            context()
        ),
        _ => {}
    }
}

/// Split the states over the available cores.
fn for_all_states(check: impl Fn(&State, &mut Tally) + Sync) -> (usize, Tally) {
    let states = all_states();
    let check = &check;
    let workers = std::thread::available_parallelism().map_or(1, |n| n.get().min(8));
    let mut total = Tally::default();
    std::thread::scope(|scope| {
        let tasks: Vec<_> = states
            .chunks(states.len().div_ceil(workers))
            .map(|chunk| {
                scope.spawn(move || {
                    let mut tally = Tally::default();
                    for state in chunk {
                        check(state, &mut tally);
                    }
                    tally
                })
            })
            .collect();
        for task in tasks {
            match task.join() {
                Ok(tally) => total.add(tally),
                Err(panic) => std::panic::resume_unwind(panic),
            }
        }
    });
    return (states.len(), total);
}

fn foreign_choices(op: &Op) -> &'static [Option<Foreign>] {
    return match op {
        Op::CriticalReadEnter { .. }
        | Op::CriticalWriteEnter { .. }
        | Op::CriticalReadAccess { .. }
        | Op::CriticalWriteAccess { .. }
        | Op::CriticalCopyI64 { .. }
        | Op::CriticalExit { .. }
        | Op::Suspend => &[None, Some(Foreign::Readers), Some(Foreign::Writer)],
        _ => &[None],
    };
}

#[test]
fn the_empty_state_describes_the_empty_machine() {
    assert!(well_formed(&State::default()));
    assert!(related(&State::default(), &Machine::default()));
}

/// Rules that never stop an unsafe step in this machine. They keep identities
/// unique, or forbid something that would need a proof first.
const CAUTIOUS: &[&str] = &[
    "E_ALREADY_PINNED",
    "E_CRITICAL_PENDING_SEND",
    "E_CRITICAL_PREEXISTING_LOAN",
    "E_TASK_RESUME_PIN",
    "E_WEAK_ID_REUSED_OR_BUDGET",
];

#[test]
fn every_accepted_step_is_safe_from_every_state() {
    let ops = all_operations();
    let (states, tally) = for_all_states(|state, tally| {
        for op in &ops {
            for &foreign in foreign_choices(op) {
                check_step(state, op, foreign, tally);
            }
        }
    });
    println!("{states} states, {} operations, {tally:#?}", ops.len());
    assert!(tally.accepted > 0 && tally.suspensions > 0 && tally.migrations > 0);
    // The proof is not empty: each other rule stops at least one unsafe step.
    // Without that rule this test would fail.
    for (code, count) in &tally.rejected {
        assert_eq!(
            count.unsafe_steps == 0,
            CAUTIOUS.contains(code),
            "{code}: {count:?}"
        );
    }
}

/// An operation names at most two owners, one loan, one ticket and one scope.
/// Anything else in the state may only make the checker stricter, and the
/// operation leaves it alone. So a program with more owners, loans or tickets
/// has no accepted step that the smaller states above do not cover.
#[test]
fn unrelated_entries_do_not_change_a_verdict() {
    type Extend = fn(&mut State) -> bool;
    const OTHER: OwnerId = 50;
    const LOAN: LoanId = 60;
    const TICKET: SendTicketId = 70;
    fn other_owner(state: &mut State) -> bool {
        let traits = Traits {
            is_copy: false,
            is_send: true,
        };
        let owner = Owner {
            traits,
            acquisition: 0,
            frozen: false,
            pinned: false,
        };
        state.ever_owned.insert(OTHER);
        state.live.insert(OTHER, owner);
        return true;
    }
    fn lend(state: &mut State, owner: OwnerId, kind: BorrowKind) -> bool {
        state.ever_loaned.insert(LOAN);
        state.loans.insert(LOAN, Loan { owner, kind });
        return well_formed(state);
    }
    let extensions: [(&str, Extend); 5] = [
        ("owner", other_owner),
        ("read loan of another owner", |state| {
            other_owner(state) && lend(state, OTHER, BorrowKind::Shared)
        }),
        ("write loan of another owner", |state| {
            other_owner(state) && lend(state, OTHER, BorrowKind::Mutable)
        }),
        ("one more read loan of the same owner", |state| {
            state.live.contains_key(&1) && lend(state, 1, BorrowKind::Shared)
        }),
        ("message in flight", |state| {
            other_owner(state);
            state.pending_sends.insert(TICKET, OTHER);
            return well_formed(state);
        }),
    ];
    let restrict = |state: &State| {
        let mut state = state.clone();
        state.live.remove(&OTHER);
        state.ever_owned.remove(&OTHER);
        state.loans.remove(&LOAN);
        state.ever_loaned.remove(&LOAN);
        state.pending_sends.remove(&TICKET);
        // Only the order of release uses it, not any verdict.
        state.next_acquisition = 0;
        for owner in state.live.values_mut() {
            owner.acquisition = 0;
        }
        return state;
    };
    let ops = all_operations();
    let (_, tally) = for_all_states(|small, tally| {
        for (name, extend) in extensions {
            let mut large = small.clone();
            if !extend(&mut large) {
                continue;
            }
            for op in &ops {
                let mut large_after = large.clone();
                if apply(&mut large_after, op, 0, 0).is_err() {
                    continue;
                }
                tally.accepted += 1;
                let mut small_after = small.clone();
                let verdict = apply(&mut small_after, op, 0, 0);
                assert!(verdict.is_ok(), "{name} allows {op:?} in {small:?}");
                assert_eq!(
                    restrict(&large_after),
                    restrict(&small_after),
                    "{name}: {op:?}"
                );
                let kept = |state: &State| {
                    (
                        state.live.get(&OTHER).cloned(),
                        state.loans.get(&LOAN).cloned(),
                        state.pending_sends.get(&TICKET).copied(),
                    )
                };
                assert_eq!(kept(&large_after), kept(&large), "{name}: {op:?}");
            }
        }
    });
    assert!(tally.accepted > 0);
}

/// Run every path of a graph, with any number of loop rounds, and report the
/// first fault. The graph of (place in program, machine) is finite.
fn first_fault(program: &Program) -> Option<Fault> {
    let blocks: BTreeMap<BlockId, &Block> = program.blocks.iter().map(|b| (b.id, b)).collect();
    let mut seen: BTreeMap<(BlockId, usize), Vec<Machine>> = BTreeMap::new();
    let mut pending = vec![(program.entry, 0, Machine::default())];
    while let Some((id, index, machine)) = pending.pop() {
        let known = seen.entry((id, index)).or_default();
        if known.contains(&machine) {
            continue;
        }
        known.push(machine.clone());
        match blocks[&id].operations.get(index) {
            Some(op) => match machine.step(op) {
                Ok(Step::Done(next)) => pending.push((id, index + 1, next)),
                Ok(Step::Waits) => unreachable!("no foreign guards here"),
                Err(fault) => return Some(fault),
            },
            None => pending.extend(
                blocks[&id]
                    .successors
                    .iter()
                    .map(|&next| (next, 0, machine.clone())),
            ),
        }
    }
    return None;
}

fn sequences(alphabet: &[Op], longest: usize) -> Vec<Vec<Op>> {
    let mut all = vec![Vec::new()];
    let mut from = 0;
    for _ in 0..longest {
        let to = all.len();
        for index in from..to {
            for op in alphabet {
                let mut longer = all[index].clone();
                longer.push(op.clone());
                all.push(longer);
            }
        }
        from = to;
    }
    return all;
}

/// The joins and loops of both engines, checked from outside: every program of
/// these shapes that either engine accepts runs without a fault on every path.
#[test]
fn accepted_loops_and_branches_run_without_a_fault() {
    let traits = Traits {
        is_copy: false,
        is_send: true,
    };
    let borrow = |kind| Op::Borrow {
        owner: 1,
        loan: 1,
        kind,
    };
    let init = Op::Init { owner: 1, traits };
    let body = [
        init.clone(),
        Op::Read { owner: 1 },
        Op::Write { owner: 1 },
        borrow(BorrowKind::Shared),
        borrow(BorrowKind::Mutable),
        Op::WriteThrough { owner: 1, loan: 1 },
        Op::EndBorrow { loan: 1 },
        Op::Move { from: 1, into: 2 },
        Op::Drop { owner: 1 },
        Op::DropIfOwned { owner: 1 },
        Op::TaskCaptureMove { owner: 1 },
        Op::Suspend,
    ];
    let entries = [
        vec![init.clone()],
        vec![init.clone(), borrow(BorrowKind::Shared)],
        vec![init.clone(), borrow(BorrowKind::Mutable)],
    ];
    let exits = [
        vec![],
        vec![Op::Read { owner: 1 }],
        vec![
            Op::ReadThrough { owner: 1, loan: 1 },
            Op::EndBorrow { loan: 1 },
        ],
        vec![Op::EndBorrow { loan: 1 }],
    ];
    let block = |id, operations: &[Op], successors: &[BlockId]| Block {
        id,
        operations: operations.to_vec(),
        successors: successors.to_vec(),
    };
    let long = sequences(&body, 3);
    let short = sequences(&body, 1);
    let medium = sequences(&body, 2);
    let count = std::sync::Mutex::new([0u32; 4]);
    let examine = |program: Program, loops: bool| {
        let accepted = match crate::hybrid_v1::check(&program) {
            Some(verdict) => verdict.is_ok(),
            None => false,
        };
        let straight = verify(&program).is_ok();
        let fault = first_fault(&program);
        assert!(
            !(accepted || straight) || fault.is_none(),
            "accepted but {fault:?}: {program:?}"
        );
        let suspends = program
            .blocks
            .iter()
            .any(|b| b.operations.contains(&Op::Suspend));
        if suspends {
            let kind = usize::from(!loops) * 2 + usize::from(!(accepted || straight));
            count.lock().unwrap()[kind] += 1;
        }
    };
    let (block, examine) = (&block, &examine);
    std::thread::scope(|scope| {
        for entry in &entries {
            for exit in &exits {
                let (long, short, medium) = (&long, &short, &medium);
                scope.spawn(move || {
                    let mut last = exit.clone();
                    last.push(Op::Return);
                    for round in long {
                        let blocks = vec![
                            block(0, entry, &[1]),
                            block(1, round, &[1, 2]),
                            block(2, &last, &[]),
                        ];
                        examine(Program { entry: 0, blocks }, true);
                    }
                    for left in medium {
                        for right in short {
                            let blocks = vec![
                                block(0, entry, &[1, 2]),
                                block(1, left, &[3]),
                                block(2, right, &[3]),
                                block(3, &last, &[]),
                            ];
                            examine(Program { entry: 0, blocks }, false);
                        }
                    }
                });
            }
        }
    });
    let [loop_accepted, loop_rejected, branch_accepted, branch_rejected] = *count.lock().unwrap();
    println!(
        "with a suspension: loops {loop_accepted} accepted, {loop_rejected} rejected; \
         branches {branch_accepted} accepted, {branch_rejected} rejected"
    );
    assert!(loop_accepted > 0 && loop_rejected > 0);
    assert!(branch_accepted > 0 && branch_rejected > 0);
}

/// Two receives of one re-entrant actor that share the field `count`.
mod receives {
    use super::*;

    /// What the shared field and one receive's copy of it hold.
    type Values = (u8, [Option<u8>; 2]);

    #[derive(Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
    pub struct Outcomes {
        pub finals: BTreeSet<u8>,
        pub races: u32,
        pub stuck: u32,
    }

    /// Run two receives in every order, one operation at a time. A write
    /// stores the receive's own copy plus one.
    pub fn interleave(programs: [&[Op]; 2]) -> Outcomes {
        let mut outcomes = Outcomes::default();
        let mut seen = BTreeSet::new();
        let start: ([usize; 2], Values) = ([0, 0], (0, [None, None]));
        let mut pending = vec![start];
        while let Some((at, values)) = pending.pop() {
            if !seen.insert((at, values)) {
                continue;
            }
            let guard = |who: usize| {
                let mut held = None;
                for op in &programs[who][..at[who]] {
                    match *op {
                        Op::CriticalReadEnter { .. } => held = Some(false),
                        Op::CriticalWriteEnter { .. } => held = Some(true),
                        Op::CriticalExit { .. } => held = None,
                        _ => {}
                    }
                }
                held
            };
            let mut moved = false;
            for who in [0, 1] {
                let Some(op) = programs[who].get(at[who]) else {
                    continue;
                };
                let (mine, other) = (guard(who), guard(1 - who));
                let (mut count, mut copies) = values;
                let allowed = match op {
                    Op::CriticalReadEnter { .. } => other != Some(true),
                    Op::CriticalWriteEnter { .. } => other.is_none(),
                    Op::CriticalCopyI64 { .. } => {
                        outcomes.races += u32::from(mine.is_none() || other == Some(true));
                        copies[who] = Some(count);
                        true
                    }
                    Op::CriticalWriteAccess { .. } => {
                        outcomes.races += u32::from(mine != Some(true) || other.is_some());
                        count = copies[who].unwrap_or(0) + 1;
                        true
                    }
                    _ => true,
                };
                if allowed {
                    let mut next = at;
                    next[who] += 1;
                    pending.push((next, (count, copies)));
                    moved = true;
                }
            }
            if !moved {
                if at == [programs[0].len(), programs[1].len()] {
                    outcomes.finals.insert(values.0);
                } else {
                    outcomes.stuck += 1;
                }
            }
        }
        return outcomes;
    }

    pub fn accepted(body: &[Op]) -> bool {
        let mut operations = body.to_vec();
        operations.push(Op::Return);
        let block = Block {
            id: 0,
            operations,
            successors: vec![],
        };
        return verify(&Program {
            entry: 0,
            blocks: vec![block],
        })
        .is_ok();
    }
}

fn guard_operations() -> Vec<Op> {
    let (state, other) = (1, 2);
    return vec![
        Op::CriticalReadEnter { state, scope: 1 },
        Op::CriticalWriteEnter { state, scope: 2 },
        Op::CriticalExit { scope: 1 },
        Op::CriticalExit { scope: 2 },
        Op::CriticalCopyI64 {
            state,
            scope: 1,
            into: 1,
        },
        Op::CriticalCopyI64 {
            state,
            scope: 2,
            into: other,
        },
        Op::CriticalWriteAccess { state, scope: 2 },
        Op::Suspend,
    ];
}

/// The rely condition, tested against two explicit receives: no race and no
/// deadlock in any order of any two accepted bodies.
#[test]
fn two_accepted_receives_never_race_or_block_each_other() {
    let bodies = sequences(&guard_operations(), 5);
    let accepted: Vec<&Vec<Op>> = bodies.iter().filter(|b| receives::accepted(b)).collect();
    println!("{} of {} bodies accepted", accepted.len(), bodies.len());
    assert!(accepted
        .iter()
        .any(|b| b.contains(&Op::Suspend) && b.len() == 5));
    for a in &accepted {
        for b in &accepted {
            let outcomes = receives::interleave([a, b]);
            assert_eq!((outcomes.races, outcomes.stuck), (0, 0), "{a:?}\n{b:?}");
        }
    }
    // The same search finds the fault when the checker's rule is ignored.
    let unguarded = [Op::CriticalWriteAccess { state: 1, scope: 2 }];
    assert!(!receives::accepted(&unguarded));
    assert!(receives::interleave([&unguarded, &accepted_increment()]).races > 0);
}

fn accepted_increment() -> Vec<Op> {
    let (state, scope) = (1, 2);
    return vec![
        Op::CriticalWriteEnter { state, scope },
        Op::CriticalCopyI64 {
            state,
            scope,
            into: 1,
        },
        Op::CriticalWriteAccess { state, scope },
        Op::CriticalExit { scope },
    ];
}

/// The limit of the claim. Both bodies are accepted and free of races, but only
/// the one that reads and writes in one scope counts both receives.
#[test]
fn a_stale_read_is_race_free_but_not_atomic() {
    let state = 1;
    let split = [
        Op::CriticalReadEnter { state, scope: 1 },
        Op::CriticalCopyI64 {
            state,
            scope: 1,
            into: 1,
        },
        Op::CriticalExit { scope: 1 },
        Op::Suspend,
        Op::CriticalWriteEnter { state, scope: 2 },
        Op::CriticalWriteAccess { state, scope: 2 },
        Op::CriticalExit { scope: 2 },
    ];
    let whole = accepted_increment();
    assert!(receives::accepted(&split) && receives::accepted(&whole));
    let split = receives::interleave([&split, &split]);
    let whole = receives::interleave([&whole, &whole]);
    assert_eq!((split.races, split.finals), (0, BTreeSet::from([1, 2])));
    assert_eq!((whole.races, whole.finals), (0, BTreeSet::from([2])));
}
