//! Versioned field-sensitive, cyclic ownership model reconciled from PR #2.
//!
//! This is a deliberately bounded model, not a complete AttoLang borrow
//! checker or proof of backend emission. Unknown constructs must be rejected
//! by adapters before constructing this IR.
//! Unlike crate::verify, this module does not propose destructor cleanup plans.
//! Projection disjointness must come from typed nominal layouts: dynamic array
//! indices, overlapping unions and unproven aliases cannot use sibling fields.

use crate::index_loan_ranges_v1::{ArrayLayout, IndexRange};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

const MAX_BLOCKS: usize = 1024;
const MAX_ROOTS: usize = 2048;
const MAX_OPS: usize = 100_000;
const MAX_LOANS: usize = 4096;
const MAX_PATH: usize = 16;
const MAX_ITERATIONS: usize = 100_000;
const MAX_EDGES: usize = 16_384;
const MAX_ANALYSIS_WORK: usize = 2_000_000;
const MAX_RETAINED_FACTS: usize = 131_072;

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct Place {
    pub root: u32,
    pub fields: Vec<u32>,
}

impl Place {
    pub fn root(root: u32) -> Self {
        Self {
            root,
            fields: Vec::new(),
        }
    }

    pub fn field(mut self, field: u32) -> Self {
        self.fields.push(field);
        self
    }

    fn is_prefix_of(&self, other: &Self) -> bool {
        self.root == other.root && other.fields.starts_with(&self.fields)
    }

    fn overlaps(&self, other: &Self) -> bool {
        self.is_prefix_of(other) || other.is_prefix_of(self)
    }
}

/// A single fixed projected field of a live, nonrelocating array allocation.
/// The producer must establish canonical root identity, layout, generation,
/// complete evaluated-index coverage for every operation and independent
/// loan release rights. Range labels are local proof IDs, NOT field IDs,
/// addresses, runtime tokens or raw guest/index metadata.
#[derive(Clone, Debug)]
pub struct IndexRootProof {
    pub root: u32,
    pub layout: ArrayLayout,
    pub ranges: Vec<(u32, IndexRange)>,
}
type RangeTable = BTreeMap<u32, (ArrayLayout, BTreeMap<u32, IndexRange>)>;

fn overlaps(a: &Place, b: &Place, ranges: &RangeTable) -> bool {
    if a.root != b.root {
        return false;
    }
    let Some((layout, slots)) = ranges.get(&a.root) else {
        return a.overlaps(b);
    };
    match (a.fields.as_slice(), b.fields.as_slice()) {
        ([x], [y]) => match (slots.get(x), slots.get(y)) {
            (Some(x), Some(y)) => !layout.ranges_disjoint(*x, *y).unwrap_or(false),
            _ => true,
        },
        _ => true, // Whole root or malformed projection always conflicts.
    }
}

/// Trusted type/effect facts must come from independently checked typed IR.
/// The oracle cannot authenticate a frontend that lies about these facts.
#[derive(Clone, Debug)]
pub struct Root {
    pub id: u32,
    pub is_copy: bool,
    pub is_transferable: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LoanKind {
    Shared,
    Exclusive,
}

#[derive(Clone, Debug)]
pub enum Op {
    Read(Place),
    Write(Place),
    Move(Place),
    Copy(Place),
    Drop(Place),
    /// Whole-root drop-if-owned: releases a MAY-owned root (runtime drop
    /// flag). Afterwards the root is definitely moved.
    DropIfOwned(Place),
    Reinitialize(Place),
    Borrow {
        loan: u32,
        place: Place,
        kind: LoanKind,
    },
    UseLoan(u32),
    /// Read the place named by a definitely live shared or exclusive loan.
    ReadThrough(u32),
    /// Mutate only through a definitely live exclusive loan.
    WriteThrough(u32),
    EndLoan(u32),
    /// Whole-root handoff. This invalidates the sender's root.
    Transfer(Place),
    /// Await, select or any other suspension boundary.
    Suspend,
    Nop,
}

#[derive(Clone, Debug)]
pub struct Block {
    pub id: u32,
    pub ops: Vec<Op>,
    pub successors: Vec<u32>,
}

#[derive(Clone, Debug)]
pub struct Program {
    pub roots: Vec<Root>,
    pub blocks: Vec<Block>,
    pub entry: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Code {
    InvalidIr,
    ResourceLimit,
    UseAfterMove,
    LoanConflict,
    LoanNotLive,
    LoanEscape,
    NotCopy,
    NotTransferable,
    ReinitializeNotProven,
    UnsupportedSuspension,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CheckError {
    pub code: Code,
    pub block: u32,
    pub operation: usize,
    pub message: &'static str,
}

fn failure(code: Code, block: u32, operation: usize, message: &'static str) -> CheckError {
    CheckError {
        code,
        block,
        operation,
        message,
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
struct State {
    // MAY sets are unions at joins; MUST sets are intersections.
    maybe_moved: BTreeSet<Place>,
    definitely_moved: BTreeSet<Place>,
    maybe_loans: BTreeMap<u32, (Place, LoanKind)>,
    definitely_loans: BTreeSet<u32>,
}

impl State {
    fn facts(&self) -> usize {
        self.maybe_moved.len()
            + self.definitely_moved.len()
            + self.maybe_loans.len()
            + self.definitely_loans.len()
    }

    fn moved_overlap(&self, place: &Place, ranges: &RangeTable) -> bool {
        self.maybe_moved.iter().any(|p| overlaps(p, place, ranges))
    }

    fn loan_overlap(&self, place: &Place, ranges: &RangeTable) -> bool {
        self.maybe_loans
            .values()
            .any(|(p, _)| overlaps(p, place, ranges))
    }

    fn exclusive_overlap(&self, place: &Place, ranges: &RangeTable) -> bool {
        self.maybe_loans
            .values()
            .any(|(p, kind)| *kind == LoanKind::Exclusive && overlaps(p, place, ranges))
    }

    fn mark_moved(&mut self, place: Place) {
        self.maybe_moved.insert(place.clone());
        self.definitely_moved.insert(place);
    }

    fn join(&mut self, other: &Self) -> bool {
        let before = self.clone();
        self.maybe_moved.extend(other.maybe_moved.iter().cloned());
        self.definitely_moved
            .retain(|p| other.definitely_moved.contains(p));
        for (id, loan) in &other.maybe_loans {
            // Global LoanId uniqueness is checked before dataflow.
            self.maybe_loans.entry(*id).or_insert_with(|| loan.clone());
        }
        self.definitely_loans
            .retain(|id| other.definitely_loans.contains(id));
        *self != before
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Report {
    pub reachable_blocks: usize,
    pub validated_operations: usize,
    pub dataflow_iterations: usize,
}

fn place_of(op: &Op) -> Option<&Place> {
    match op {
        Op::Read(p)
        | Op::Write(p)
        | Op::Move(p)
        | Op::Copy(p)
        | Op::Drop(p)
        | Op::DropIfOwned(p)
        | Op::Reinitialize(p)
        | Op::Transfer(p)
        | Op::Borrow { place: p, .. } => Some(p),
        _ => None,
    }
}

struct Validated<'a> {
    roots: BTreeMap<u32, &'a Root>,
    blocks: BTreeMap<u32, &'a Block>,
    operations: usize,
}

fn validate<'a>(program: &'a Program, ranges: &RangeTable) -> Result<Validated<'a>, CheckError> {
    if program.blocks.is_empty()
        || program.blocks.len() > MAX_BLOCKS
        || program.roots.len() > MAX_ROOTS
    {
        return Err(failure(
            Code::ResourceLimit,
            program.entry,
            0,
            "invalid block/root count",
        ));
    }
    // All caller-owned vector lengths are checked before scanning IR contents.
    let mut operations = 0usize;
    let mut edges = 0usize;
    for block in &program.blocks {
        operations = operations.saturating_add(block.ops.len());
        edges = edges.saturating_add(block.successors.len());
        if operations > MAX_OPS || edges > MAX_EDGES {
            return Err(failure(
                Code::ResourceLimit,
                program.entry,
                0,
                "operation/edge budget exceeded",
            ));
        }
    }
    let mut roots = BTreeMap::new();
    for root in &program.roots {
        if root.id == 0 || roots.insert(root.id, root).is_some() {
            return Err(failure(
                Code::InvalidIr,
                program.entry,
                0,
                "duplicate root id",
            ));
        }
    }
    let mut blocks = BTreeMap::new();
    for block in &program.blocks {
        if blocks.insert(block.id, block).is_some() {
            return Err(failure(Code::InvalidIr, block.id, 0, "duplicate block id"));
        }
    }
    if !blocks.contains_key(&program.entry) {
        return Err(failure(
            Code::InvalidIr,
            program.entry,
            0,
            "missing entry block",
        ));
    }
    let mut loans = BTreeSet::new();
    for block in &program.blocks {
        let mut successors = BTreeSet::new();
        for &successor in &block.successors {
            if !blocks.contains_key(&successor) || !successors.insert(successor) {
                return Err(failure(
                    Code::InvalidIr,
                    block.id,
                    0,
                    "missing successor block",
                ));
            }
        }
        for (index, op) in block.ops.iter().enumerate() {
            if let Some(place) = place_of(op) {
                if !roots.contains_key(&place.root) || place.fields.len() > MAX_PATH {
                    return Err(failure(
                        Code::InvalidIr,
                        block.id,
                        index,
                        "unknown root or excessive projection",
                    ));
                }
            }
            if let Some(place) = place_of(op) {
                if let Some((_, slots)) = ranges.get(&place.root) {
                    // No allocation replacement, partial moves, ownership
                    // transfer or shape-changing whole-root writes in v1.
                    let valid = match op {
                        Op::Read(_) => {
                            place.fields.is_empty()
                                || matches!(place.fields.as_slice(), [id] if slots.contains_key(id))
                        }
                        Op::Write(_) | Op::Borrow { .. } => {
                            matches!(place.fields.as_slice(), [id] if slots.contains_key(id))
                        }
                        _ => false,
                    };
                    if !valid {
                        return Err(failure(
                            Code::InvalidIr,
                            block.id,
                            index,
                            "unproven or unsupported indexed operation",
                        ));
                    }
                }
            }
            if !ranges.is_empty() && matches!(op, Op::Suspend) {
                return Err(failure(
                    Code::UnsupportedSuspension,
                    block.id,
                    index,
                    "indexed certificates do not cross suspension",
                ));
            }
            if let Op::Borrow { loan, .. } = op {
                if *loan == 0 || !loans.insert(*loan) {
                    return Err(failure(
                        Code::InvalidIr,
                        block.id,
                        index,
                        "duplicate LoanId definition",
                    ));
                }
                if loans.len() > MAX_LOANS {
                    return Err(failure(
                        Code::ResourceLimit,
                        block.id,
                        index,
                        "too many loans",
                    ));
                }
            }
        }
    }
    // No unvalidated orphan blocks or unknown edges are allowed in v0.
    let mut reached = BTreeSet::from([program.entry]);
    let mut queue = VecDeque::from([program.entry]);
    while let Some(id) = queue.pop_front() {
        for &next in &blocks[&id].successors {
            if reached.insert(next) {
                queue.push_back(next);
            }
        }
    }
    if reached.len() != blocks.len() {
        return Err(failure(
            Code::InvalidIr,
            program.entry,
            0,
            "unreachable block in submitted IR",
        ));
    }
    Ok(Validated {
        roots,
        blocks,
        operations,
    })
}

fn apply(
    op: &Op,
    state: &mut State,
    roots: &BTreeMap<u32, &Root>,
    ranges: &RangeTable,
    block: u32,
    index: usize,
) -> Result<(), CheckError> {
    let error = |code, message| failure(code, block, index, message);
    match op {
        Op::Nop => {}
        Op::Read(p) => {
            if state.moved_overlap(p, ranges) {
                return Err(error(Code::UseAfterMove, "read of possibly moved place"));
            }
            if state.exclusive_overlap(p, ranges) {
                return Err(error(
                    Code::LoanConflict,
                    "owner read overlaps exclusive loan",
                ));
            }
        }
        Op::Copy(p) => {
            if !roots[&p.root].is_copy {
                return Err(error(Code::NotCopy, "type lacks verified Copy property"));
            }
            if state.moved_overlap(p, ranges) {
                return Err(error(Code::UseAfterMove, "copy of possibly moved place"));
            }
            if state.exclusive_overlap(p, ranges) {
                return Err(error(Code::LoanConflict, "copy overlaps exclusive loan"));
            }
        }
        Op::Write(p) => {
            if state.moved_overlap(p, ranges) {
                return Err(error(
                    Code::UseAfterMove,
                    "write requires owned initialized place; use checked reinitialization",
                ));
            }
            if state.loan_overlap(p, ranges) {
                return Err(error(Code::LoanConflict, "write overlaps an active loan"));
            }
        }
        Op::Reinitialize(p) => {
            if !state.definitely_moved.contains(p)
                || state
                    .maybe_moved
                    .iter()
                    .any(|m| m != p && m.is_prefix_of(p))
            {
                return Err(error(
                    Code::ReinitializeNotProven,
                    "exact place not definitely moved on all incoming paths",
                ));
            }
            if state.loan_overlap(p, ranges) {
                return Err(error(
                    Code::LoanConflict,
                    "reinitialization overlaps a loan",
                ));
            }
            state.maybe_moved.retain(|m| !overlaps(p, m, ranges));
            state.definitely_moved.retain(|m| !overlaps(p, m, ranges));
        }
        Op::DropIfOwned(p) => {
            if !p.fields.is_empty() {
                return Err(error(
                    Code::InvalidIr,
                    "drop-if-owned needs a whole root (one flag per root)",
                ));
            }
            if state
                .maybe_moved
                .iter()
                .any(|m| m != p && p.is_prefix_of(m))
            {
                return Err(error(
                    Code::UseAfterMove,
                    "drop-if-owned of a possibly partially moved root",
                ));
            }
            if state.loan_overlap(p, ranges) {
                return Err(error(
                    Code::LoanConflict,
                    "drop-if-owned overlaps an active loan",
                ));
            }
            state.mark_moved(p.clone());
        }
        Op::Move(p) | Op::Drop(p) | Op::Transfer(p) => {
            if let Op::Transfer(_) = op {
                if !p.fields.is_empty() || !roots[&p.root].is_transferable {
                    return Err(error(
                        Code::NotTransferable,
                        "transfer needs a verified transferable whole root",
                    ));
                }
            }
            if state.moved_overlap(p, ranges) {
                return Err(error(Code::UseAfterMove, "consume of possibly moved place"));
            }
            if state.loan_overlap(p, ranges) {
                return Err(error(Code::LoanConflict, "consume overlaps an active loan"));
            }
            state.mark_moved(p.clone());
        }
        Op::Borrow { loan, place, kind } => {
            if state.moved_overlap(place, ranges) {
                return Err(error(Code::UseAfterMove, "borrow of possibly moved place"));
            }
            if state.maybe_loans.contains_key(loan) {
                return Err(error(Code::LoanConflict, "LoanId already active"));
            }
            let conflicts = match kind {
                LoanKind::Exclusive => state.loan_overlap(place, ranges),
                LoanKind::Shared => state.exclusive_overlap(place, ranges),
            };
            if conflicts {
                return Err(error(
                    Code::LoanConflict,
                    "incompatible overlapping borrows",
                ));
            }
            state.maybe_loans.insert(*loan, (place.clone(), *kind));
            state.definitely_loans.insert(*loan);
        }
        Op::UseLoan(loan) | Op::ReadThrough(loan) | Op::WriteThrough(loan) | Op::EndLoan(loan) => {
            if !state.definitely_loans.contains(loan) {
                return Err(error(
                    Code::LoanNotLive,
                    "loan not live on every incoming path",
                ));
            }
            if matches!(op, Op::WriteThrough(_))
                && !matches!(state.maybe_loans.get(loan), Some((_, LoanKind::Exclusive)))
            {
                return Err(error(
                    Code::LoanConflict,
                    "writing through a loan requires exclusive access",
                ));
            }
            if let Op::EndLoan(_) = op {
                state.definitely_loans.remove(loan);
                state.maybe_loans.remove(loan);
            }
        }
        Op::Suspend => {
            // Future refinement: authenticated pinned-frame loans with explicit
            // suspension-safe lifetime/effect proof.
            if !state.maybe_loans.is_empty() {
                return Err(error(
                    Code::UnsupportedSuspension,
                    "loan crosses suspension without pinned-frame proof",
                ));
            }
        }
    }
    Ok(())
}

/// Returns success only for this deliberately restricted IR subset.
/// Backends must map all emitted ownership-relevant effects into the IR.
pub fn check(program: &Program) -> Result<Report, CheckError> {
    check_with_work_budget(program, MAX_ANALYSIS_WORK)
}

/// Check the restricted cyclic IR with trusted, complete same-field range
/// facts. Does NOT authenticate the producer or widen ordinary check().
/// Every root must have an indexed proof in one common arena, with disjoint
/// full allocation spans. No nominal fallback, suspension, allocation
/// replacement or ownership-moving operations. Actual generation/liveness
/// and arena identity remain trusted producer obligations.
pub fn check_certified_index_ranges(
    program: &Program,
    proofs: &[IndexRootProof],
) -> Result<Report, CheckError> {
    let err = |code, msg| failure(code, program.entry, 0, msg);
    if proofs.is_empty() || proofs.len() > 64 || program.roots.len() > MAX_ROOTS {
        return Err(err(Code::ResourceLimit, "indexed proof root budget"));
    }
    if proofs.len() != program.roots.len() {
        return Err(err(Code::InvalidIr, "incomplete indexed root coverage"));
    }
    let mut total = 0usize;
    let mut table = RangeTable::new();
    let mut spans = Vec::with_capacity(proofs.len());
    for proof in proofs {
        total = total.saturating_add(proof.ranges.len());
        if proof.ranges.is_empty() || total > MAX_LOANS {
            return Err(err(Code::ResourceLimit, "indexed proof range budget"));
        }
        if !program.roots.iter().any(|root| root.id == proof.root)
            || table.contains_key(&proof.root)
        {
            return Err(err(Code::InvalidIr, "unknown or duplicate indexed root"));
        }
        let mut slots = BTreeMap::new();
        for &(id, range) in &proof.ranges {
            if id == 0
                || proof.layout.ranges_disjoint(range, range).is_err()
                || slots.insert(id, range).is_some()
            {
                return Err(err(
                    Code::InvalidIr,
                    "invalid or duplicate index certificate",
                ));
            }
        }
        spans.push(proof.layout.allocation_span());
        table.insert(proof.root, (proof.layout, slots));
    }
    spans.sort_unstable();
    if spans.windows(2).any(|pair| pair[0].1 > pair[1].0) {
        return Err(err(Code::InvalidIr, "overlapping indexed allocation spans"));
    }
    check_with_ranges(program, MAX_ANALYSIS_WORK, &table)
}

/// Bind every indexed root to an opaque reference in one live actor arena.
/// The arena borrow prevents mutation of this metadata model during checking.
/// The returned Report is diagnostic evidence, NOT a reusable memory permit.
/// The typed producer still proves nominal layout, evaluated-index coverage,
/// complete effects and physical lifetime. No runtime pin or guest authority.
pub fn check_arena_bound_index_ranges(
    program: &Program,
    arena: &crate::actor_arena_ref32_v1::ActorArenaRef32,
    actor: u64,
    generation: u64,
    proofs: &[IndexRootProof],
    bindings: &[(u32, crate::actor_arena_ref32_v1::Ref32)],
) -> Result<Report, CheckError> {
    let err = |msg| failure(Code::InvalidIr, program.entry, 0, msg);
    if proofs.is_empty()
        || proofs.len() > 64
        || bindings.len() != proofs.len()
        || program.roots.len() != proofs.len()
    {
        return Err(err("incomplete arena-bound root coverage"));
    }
    let mut refs = BTreeMap::new();
    for &(root, reference) in bindings {
        if root == 0 || refs.insert(root, reference).is_some() {
            return Err(err("invalid or duplicate arena binding"));
        }
    }
    for proof in proofs {
        let reference = refs
            .remove(&proof.root)
            .ok_or_else(|| err("missing arena binding"))?;
        let span = arena
            .checked_allocation_span(reference, actor, generation)
            .map_err(|_| err("invalid or stale arena allocation"))?;
        if span != proof.layout.allocation_span() {
            return Err(err("layout does not match exact allocation extent"));
        }
    }
    if !refs.is_empty() {
        return Err(err("unused arena binding"));
    }
    check_certified_index_ranges(program, proofs)
}

fn charge(work: &mut usize, cost: usize, block: u32, operation: usize) -> Result<(), CheckError> {
    *work = work.checked_sub(cost).ok_or_else(|| {
        failure(
            Code::ResourceLimit,
            block,
            operation,
            "analysis work budget exceeded",
        )
    })?;
    Ok(())
}

fn check_with_work_budget(program: &Program, work: usize) -> Result<Report, CheckError> {
    check_with_ranges(program, work, &RangeTable::new())
}

fn check_with_ranges(
    program: &Program,
    mut work: usize,
    ranges: &RangeTable,
) -> Result<Report, CheckError> {
    let Validated {
        roots,
        blocks,
        operations,
    } = validate(program, ranges)?;
    let mut entry_states = BTreeMap::new();
    entry_states.insert(program.entry, State::default());
    let mut queue = VecDeque::from([program.entry]);
    let mut queued = BTreeSet::from([program.entry]);
    let mut retained_facts = 0usize;
    let mut iterations = 0usize;
    while let Some(block_id) = queue.pop_front() {
        queued.remove(&block_id);
        iterations += 1;
        if iterations > MAX_ITERATIONS {
            return Err(failure(
                Code::ResourceLimit,
                block_id,
                0,
                "dataflow did not converge within budget",
            ));
        }
        let block = blocks[&block_id];
        charge(&mut work, 1 + entry_states[&block_id].facts(), block_id, 0)?;
        let mut state = entry_states[&block_id].clone();
        for (index, op) in block.ops.iter().enumerate() {
            // Charge for the potentially scanned loan/place sets as well as
            // the instruction. An iteration cap alone permits huge inner work.
            charge(&mut work, 1 + state.facts(), block_id, index)?;
            apply(op, &mut state, &roots, ranges, block_id, index)?;
        }
        if block.successors.is_empty() && !state.maybe_loans.is_empty() {
            return Err(failure(
                Code::LoanEscape,
                block_id,
                block.ops.len(),
                "live loan reaches function exit",
            ));
        }
        for &successor in &block.successors {
            let old_facts = entry_states.get(&successor).map_or(0, State::facts);
            charge(
                &mut work,
                1 + old_facts + state.facts(),
                block_id,
                block.ops.len(),
            )?;
            // Bound the transient join clone before allocating it. Conservative
            // admission can reject a large join even if some facts intersect.
            if retained_facts
                .saturating_add(old_facts)
                .saturating_add(state.facts())
                > MAX_RETAINED_FACTS
            {
                return Err(failure(
                    Code::ResourceLimit,
                    block_id,
                    block.ops.len(),
                    "retained state budget exceeded",
                ));
            }
            match entry_states.get_mut(&successor) {
                Some(existing) => {
                    if existing.join(&state) {
                        retained_facts = retained_facts - old_facts + existing.facts();
                        if queued.insert(successor) {
                            queue.push_back(successor);
                        }
                    }
                }
                None => {
                    entry_states.insert(successor, state.clone());
                    retained_facts += state.facts();
                    queued.insert(successor);
                    queue.push_back(successor);
                }
            }
        }
    }
    Ok(Report {
        reachable_blocks: blocks.len(),
        validated_operations: operations,
        dataflow_iterations: iterations,
    })
}

#[cfg(test)]
mod soundness;

#[cfg(test)]
mod tests {
    use super::*;

    fn p() -> Place {
        Place::root(1)
    }
    fn q() -> Place {
        Place::root(2)
    }
    fn borrow(id: u32, place: Place, kind: LoanKind) -> Op {
        Op::Borrow {
            loan: id,
            place,
            kind,
        }
    }
    fn program(ops: Vec<Op>) -> Program {
        Program {
            roots: vec![
                Root {
                    id: 1,
                    is_copy: true,
                    is_transferable: true,
                },
                Root {
                    id: 2,
                    is_copy: false,
                    is_transferable: false,
                },
            ],
            entry: 0,
            blocks: vec![Block {
                id: 0,
                ops,
                successors: vec![],
            }],
        }
    }
    fn rejects(program: Program, code: Code) {
        assert_eq!(check(&program).unwrap_err().code, code);
    }

    #[test]
    fn shared_readers_are_compatible() {
        check(&program(vec![
            borrow(10, p(), LoanKind::Shared),
            borrow(11, p(), LoanKind::Shared),
            Op::Read(p()),
            Op::EndLoan(11),
            Op::EndLoan(10),
            Op::Write(p()),
        ]))
        .unwrap();
    }
    #[test]
    fn write_during_read_loan_rejects() {
        rejects(
            program(vec![borrow(10, p(), LoanKind::Shared), Op::Write(p())]),
            Code::LoanConflict,
        );
    }
    #[test]
    fn exclusive_conflicts_with_shared() {
        rejects(
            program(vec![
                borrow(10, p(), LoanKind::Exclusive),
                borrow(11, p(), LoanKind::Shared),
            ]),
            Code::LoanConflict,
        );
    }
    #[test]
    fn exclusive_owner_read_rejects() {
        rejects(
            program(vec![borrow(10, p(), LoanKind::Exclusive), Op::Read(p())]),
            Code::LoanConflict,
        );
    }
    #[test]
    fn reborrow_after_release() {
        check(&program(vec![
            borrow(10, p(), LoanKind::Exclusive),
            Op::UseLoan(10),
            Op::EndLoan(10),
            borrow(11, p(), LoanKind::Shared),
            Op::EndLoan(11),
        ]))
        .unwrap();
    }
    #[test]
    fn duplicate_id_rejects_structurally() {
        rejects(
            program(vec![
                borrow(10, p(), LoanKind::Shared),
                Op::EndLoan(10),
                borrow(10, p(), LoanKind::Shared),
            ]),
            Code::InvalidIr,
        );
    }
    #[test]
    fn use_after_move_rejects() {
        rejects(
            program(vec![Op::Move(p()), Op::Read(p())]),
            Code::UseAfterMove,
        );
    }
    #[test]
    fn moved_field_does_not_block_sibling() {
        check(&program(vec![
            Op::Move(p().field(1)),
            Op::Read(p().field(2)),
        ]))
        .unwrap();
        rejects(
            program(vec![Op::Move(p().field(1)), Op::Read(p())]),
            Code::UseAfterMove,
        );
    }
    #[test]
    fn copy_requires_trait_evidence() {
        check(&program(vec![Op::Copy(p())])).unwrap();
        rejects(program(vec![Op::Copy(q())]), Code::NotCopy);
    }
    #[test]
    fn transfer_requires_no_loans() {
        rejects(
            program(vec![borrow(10, p(), LoanKind::Shared), Op::Transfer(p())]),
            Code::LoanConflict,
        );
    }
    #[test]
    fn transfer_requires_verified_whole_root() {
        rejects(program(vec![Op::Transfer(q())]), Code::NotTransferable);
        rejects(
            program(vec![Op::Transfer(p().field(1))]),
            Code::NotTransferable,
        );
    }
    #[test]
    fn reinitialization_requires_definite_move() {
        check(&program(vec![
            Op::Move(p()),
            Op::Reinitialize(p()),
            Op::Read(p()),
        ]))
        .unwrap();
        rejects(
            program(vec![Op::Reinitialize(p())]),
            Code::ReinitializeNotProven,
        );
    }
    #[test]
    fn suspension_with_loan_rejects() {
        rejects(
            program(vec![borrow(10, p(), LoanKind::Shared), Op::Suspend]),
            Code::UnsupportedSuspension,
        );
        check(&program(vec![
            borrow(10, p(), LoanKind::Shared),
            Op::EndLoan(10),
            Op::Suspend,
        ]))
        .unwrap();
    }
    #[test]
    fn unclosed_loan_at_exit_rejects() {
        rejects(
            program(vec![borrow(10, p(), LoanKind::Shared)]),
            Code::LoanEscape,
        );
    }
    #[test]
    fn ended_loan_is_not_usable() {
        rejects(
            program(vec![
                borrow(10, p(), LoanKind::Shared),
                Op::EndLoan(10),
                Op::UseLoan(10),
            ]),
            Code::LoanNotLive,
        );
    }
    #[test]
    fn maybe_moved_on_one_branch_blocks_join_read() {
        let mut ir = program(vec![]);
        ir.blocks = vec![
            Block {
                id: 0,
                ops: vec![],
                successors: vec![1, 2],
            },
            Block {
                id: 1,
                ops: vec![Op::Move(p())],
                successors: vec![3],
            },
            Block {
                id: 2,
                ops: vec![],
                successors: vec![3],
            },
            Block {
                id: 3,
                ops: vec![Op::Read(p())],
                successors: vec![],
            },
        ];
        rejects(ir, Code::UseAfterMove);
    }
    #[test]
    fn reinit_after_branch_move_is_not_proven() {
        let mut ir = program(vec![]);
        ir.blocks = vec![
            Block {
                id: 0,
                ops: vec![],
                successors: vec![1, 2],
            },
            Block {
                id: 1,
                ops: vec![Op::Move(p())],
                successors: vec![3],
            },
            Block {
                id: 2,
                ops: vec![],
                successors: vec![3],
            },
            Block {
                id: 3,
                ops: vec![Op::Reinitialize(p())],
                successors: vec![],
            },
        ];
        rejects(ir, Code::ReinitializeNotProven);
    }
    #[test]
    fn joining_live_loan_from_one_branch_cannot_end_unconditionally() {
        let mut ir = program(vec![]);
        ir.blocks = vec![
            Block {
                id: 0,
                ops: vec![],
                successors: vec![1, 2],
            },
            Block {
                id: 1,
                ops: vec![borrow(10, p(), LoanKind::Shared)],
                successors: vec![3],
            },
            Block {
                id: 2,
                ops: vec![],
                successors: vec![3],
            },
            Block {
                id: 3,
                ops: vec![Op::EndLoan(10)],
                successors: vec![],
            },
        ];
        rejects(ir, Code::LoanNotLive);
    }
    #[test]
    fn closed_loan_loop_reaches_fixed_point() {
        let mut ir = program(vec![]);
        ir.blocks = vec![
            Block {
                id: 0,
                ops: vec![],
                successors: vec![1],
            },
            Block {
                id: 1,
                ops: vec![
                    borrow(10, p(), LoanKind::Shared),
                    Op::UseLoan(10),
                    Op::EndLoan(10),
                ],
                successors: vec![1, 2],
            },
            Block {
                id: 2,
                ops: vec![Op::Read(p())],
                successors: vec![],
            },
        ];
        check(&ir).unwrap();
    }
    #[test]
    fn missing_edge_rejects() {
        let mut ir = program(vec![]);
        ir.blocks[0].successors.push(99);
        rejects(ir, Code::InvalidIr);
    }
    #[test]
    fn unreachable_block_rejects() {
        let mut ir = program(vec![]);
        ir.blocks.push(Block {
            id: 8,
            ops: vec![Op::Read(p())],
            successors: vec![],
        });
        rejects(ir, Code::InvalidIr);
    }

    #[test]
    fn cumulative_operation_budget_precedes_invalid_content() {
        let mut ir = program(vec![Op::Read(Place::root(99))]);
        ir.blocks.push(Block {
            id: 1,
            ops: vec![Op::Nop; MAX_OPS],
            successors: vec![],
        });
        rejects(ir, Code::ResourceLimit);
    }

    #[test]
    fn edge_budget_precedes_duplicate_edge_scanning() {
        let mut ir = program(vec![]);
        ir.blocks[0].successors = vec![0; MAX_EDGES + 1];
        rejects(ir, Code::ResourceLimit);
    }

    #[test]
    fn duplicate_edges_and_zero_authority_ids_are_invalid() {
        let mut ir = program(vec![]);
        ir.blocks[0].successors = vec![0, 0];
        rejects(ir, Code::InvalidIr);
        let mut ir = program(vec![]);
        ir.roots[0].id = 0;
        rejects(ir, Code::InvalidIr);
        rejects(
            program(vec![borrow(0, p(), LoanKind::Shared)]),
            Code::InvalidIr,
        );
    }

    #[test]
    fn inner_work_exhaustion_never_returns_a_report() {
        let ir = program(vec![borrow(10, p(), LoanKind::Shared), Op::EndLoan(10)]);
        assert_eq!(
            check_with_work_budget(&ir, 3).unwrap_err().code,
            Code::ResourceLimit
        );
        assert!(check(&ir).is_ok());
    }

    #[test]
    fn retained_states_are_bounded_independently_of_work() {
        let mut ir = program(
            (1..=80)
                .map(|id| borrow(id, p(), LoanKind::Shared))
                .collect(),
        );
        ir.blocks[0].successors = vec![1];
        for id in 1..1024 {
            ir.blocks.push(Block {
                id,
                ops: if id == 1023 {
                    (1..=80).map(Op::EndLoan).collect()
                } else {
                    vec![]
                },
                successors: if id == 1023 { vec![] } else { vec![id + 1] },
            });
        }
        let error = check(&ir).unwrap_err();
        assert_eq!(error.code, Code::ResourceLimit);
        assert_eq!(error.message, "retained state budget exceeded");
    }
}

#[cfg(test)]
mod certified_range_tests {
    use super::*;
    fn slot(i: u32) -> Place {
        Place::root(1).field(i)
    }
    fn program(ops: Vec<Op>) -> Program {
        Program {
            roots: vec![Root {
                id: 1,
                is_copy: false,
                is_transferable: false,
            }],
            blocks: vec![Block {
                id: 0,
                ops,
                successors: vec![],
            }],
            entry: 0,
        }
    }
    fn loan(id: u32, i: u32, kind: LoanKind) -> Op {
        Op::Borrow {
            loan: id,
            place: slot(i),
            kind,
        }
    }
    fn proof() -> IndexRootProof {
        IndexRootProof {
            root: 1,
            layout: ArrayLayout::new(3, 8, 5, 1, 3).unwrap(),
            ranges: vec![
                (1, IndexRange { lo: 0, hi: 3 }),
                (2, IndexRange { lo: 3, hi: 6 }),
                (3, IndexRange { lo: 2, hi: 4 }),
                (4, IndexRange { lo: 0, hi: 3 }),
            ],
        }
    }
    #[test]
    fn range_conflicts_not_label_equality() {
        use LoanKind::*;
        let p = proof();
        let ok = program(vec![
            loan(10, 1, Exclusive),
            loan(11, 2, Exclusive),
            Op::WriteThrough(10),
            Op::WriteThrough(11),
            Op::EndLoan(11),
            Op::EndLoan(10),
        ]);
        check_certified_index_ranges(&ok, std::slice::from_ref(&p)).unwrap();
        for i in [3, 4] {
            let ir = program(vec![
                loan(10, 1, Exclusive),
                loan(11, i, Shared),
                Op::EndLoan(11),
                Op::EndLoan(10),
            ]);
            assert!(check(&ir).is_ok()); // Labels alone are not a valid range representation.
            assert_eq!(
                check_certified_index_ranges(&ir, std::slice::from_ref(&p))
                    .unwrap_err()
                    .code,
                Code::LoanConflict
            );
        }
        let ir = program(vec![
            loan(10, 1, Shared),
            loan(11, 3, Shared),
            Op::EndLoan(11),
            Op::EndLoan(10),
        ]);
        check_certified_index_ranges(&ir, &[p]).unwrap();
    }
    #[test]
    fn writes_reads_and_lifetime_fences() {
        use LoanKind::*;
        let p = proof();
        for op in [
            Op::Read(slot(3)),
            Op::Write(slot(3)),
            Op::Read(Place::root(1)),
        ] {
            let ir = program(vec![loan(10, 1, Exclusive), op, Op::EndLoan(10)]);
            assert_eq!(
                check_certified_index_ranges(&ir, std::slice::from_ref(&p))
                    .unwrap_err()
                    .code,
                Code::LoanConflict
            );
        }
        for op in [
            Op::Write(Place::root(1)),
            Op::Move(slot(2)),
            Op::Drop(Place::root(1)),
            Op::Read(slot(99)),
            Op::Read(slot(1).field(2)),
            Op::Reinitialize(Place::root(1)),
        ] {
            assert_eq!(
                check_certified_index_ranges(&program(vec![op]), std::slice::from_ref(&p))
                    .unwrap_err()
                    .code,
                Code::InvalidIr
            );
        }
        assert_eq!(
            check_certified_index_ranges(&program(vec![Op::Suspend]), std::slice::from_ref(&p))
                .unwrap_err()
                .code,
            Code::UnsupportedSuspension
        );
        let ir = program(vec![
            loan(10, 1, Exclusive),
            Op::Write(slot(2)),
            Op::EndLoan(10),
            Op::Write(slot(3)),
        ]);
        check_certified_index_ranges(&ir, &[p]).unwrap();
    }
    #[test]
    fn malformed_proofs_reject_even_when_unused() {
        let ir = program(vec![Op::Nop]);
        for ranges in [
            vec![(0, IndexRange { lo: 0, hi: 1 })],
            vec![(1, IndexRange { lo: 0, hi: 0 })],
            vec![(1, IndexRange { lo: 0, hi: 9 })],
            vec![(1, IndexRange { lo: 0, hi: 1 }); 2],
        ] {
            let mut p = proof();
            p.ranges = ranges;
            assert_eq!(
                check_certified_index_ranges(&ir, &[p]).unwrap_err().code,
                Code::InvalidIr
            );
        }
        assert_eq!(
            check_certified_index_ranges(&ir, &[proof(), proof()])
                .unwrap_err()
                .code,
            Code::InvalidIr
        );
    }
    #[test]
    fn cfg_join_and_backedge_keep_range_conflicts() {
        use LoanKind::*;
        let p = proof();
        let mut ir = program(vec![]);
        ir.blocks = vec![
            Block {
                id: 0,
                ops: vec![loan(10, 1, Exclusive)],
                successors: vec![1, 2],
            },
            Block {
                id: 1,
                ops: vec![Op::Write(slot(2))],
                successors: vec![3],
            },
            Block {
                id: 2,
                ops: vec![Op::ReadThrough(10)],
                successors: vec![3],
            },
            Block {
                id: 3,
                ops: vec![Op::EndLoan(10)],
                successors: vec![],
            },
        ];
        check_certified_index_ranges(&ir, std::slice::from_ref(&p)).unwrap();
        ir.blocks[1].ops = vec![Op::Write(slot(3))];
        assert_eq!(
            check_certified_index_ranges(&ir, std::slice::from_ref(&p))
                .unwrap_err()
                .code,
            Code::LoanConflict
        );
        ir.blocks = vec![
            Block {
                id: 0,
                ops: vec![],
                successors: vec![1],
            },
            Block {
                id: 1,
                ops: vec![loan(10, 1, Exclusive), Op::Write(slot(2)), Op::EndLoan(10)],
                successors: vec![1, 2],
            },
            Block {
                id: 2,
                ops: vec![Op::Read(slot(3))],
                successors: vec![],
            },
        ];
        check_certified_index_ranges(&ir, std::slice::from_ref(&p)).unwrap();
        ir.blocks[1].ops.remove(2);
        assert!(check_certified_index_ranges(&ir, &[p]).is_err());
    }
    #[test]
    fn incomplete_roots_and_cross_root_aliases_reject() {
        use LoanKind::*;
        let mut ir = program(vec![
            loan(10, 1, Exclusive),
            Op::Borrow {
                loan: 11,
                place: Place::root(2).field(1),
                kind: Exclusive,
            },
            Op::EndLoan(11),
            Op::EndLoan(10),
        ]);
        ir.roots.push(Root {
            id: 2,
            is_copy: false,
            is_transferable: false,
        });
        let a = proof();
        let mut b = proof();
        b.root = 2;
        assert_eq!(
            check_certified_index_ranges(&ir, std::slice::from_ref(&a))
                .unwrap_err()
                .code,
            Code::InvalidIr
        );
        assert_eq!(
            check_certified_index_ranges(&ir, &[a.clone(), b.clone()])
                .unwrap_err()
                .code,
            Code::InvalidIr
        );
        // Even disjoint projected fields cannot disguise overlapping allocations.
        b.layout = ArrayLayout::new(42, 8, 5, 4, 1).unwrap();
        assert_eq!(
            check_certified_index_ranges(&ir, &[a.clone(), b.clone()])
                .unwrap_err()
                .code,
            Code::InvalidIr
        );
        b.layout = ArrayLayout::new(43, 8, 5, 1, 3).unwrap();
        check_certified_index_ranges(&ir, &[a.clone(), b.clone()]).unwrap();
        // Reverse proof ordering cannot alter the result.
        check_certified_index_ranges(&ir, &[b.clone(), a.clone()]).unwrap();
        b.layout = ArrayLayout::new((1u64 << 32) - 40, 8, 5, 1, 3).unwrap();
        assert_eq!(b.layout.allocation_span().1, 1u64 << 32);
        check_certified_index_ranges(&ir, &[a, b]).unwrap();
    }

    #[test]
    fn exhaustive_range_pair_admission() {
        use LoanKind::*;
        let mut cases = 0;
        let mut admitted = 0;
        for lo in 0..8 {
            for hi in lo + 1..=8 {
                for l in 0..8 {
                    for h in l + 1..=8 {
                        for a in [Shared, Exclusive] {
                            for b in [Shared, Exclusive] {
                                let mut p = proof();
                                p.ranges = vec![
                                    (1, IndexRange { lo, hi }),
                                    (2, IndexRange { lo: l, hi: h }),
                                ];
                                let ir = program(vec![
                                    loan(10, 1, a),
                                    loan(11, 2, b),
                                    Op::EndLoan(11),
                                    Op::EndLoan(10),
                                ]);
                                let concrete_overlap = (lo..hi).any(|i| (l..h).any(|j| i == j));
                                let expected = (!concrete_overlap) || (a == Shared && b == Shared);
                                assert_eq!(
                                    check_certified_index_ranges(&ir, &[p]).is_ok(),
                                    expected
                                );
                                cases += 1;
                                admitted += usize::from(expected);
                            }
                        }
                    }
                }
            }
        }
        assert_eq!(cases, 5184);
        println!("CERTIFIED_RANGE_ADMISSION cases={cases} admitted={admitted}");
    }
}

#[cfg(test)]
mod arena_bound_index_tests {
    use super::*;
    use crate::actor_arena_ref32_v1::ActorArenaRef32;
    fn fixture() -> Program {
        Program {
            roots: vec![
                Root {
                    id: 1,
                    is_copy: false,
                    is_transferable: false,
                },
                Root {
                    id: 2,
                    is_copy: false,
                    is_transferable: false,
                },
            ],
            blocks: vec![Block {
                id: 0,
                successors: vec![],
                ops: vec![
                    Op::Borrow {
                        loan: 1,
                        place: Place::root(1).field(1),
                        kind: LoanKind::Exclusive,
                    },
                    Op::Borrow {
                        loan: 2,
                        place: Place::root(2).field(1),
                        kind: LoanKind::Exclusive,
                    },
                    Op::WriteThrough(1),
                    Op::WriteThrough(2),
                    Op::EndLoan(2),
                    Op::EndLoan(1),
                ],
            }],
            entry: 0,
        }
    }
    fn proof(root: u32, base: u64, count: u64) -> IndexRootProof {
        IndexRootProof {
            root,
            layout: ArrayLayout::new(base, count, 4, 0, 4).unwrap(),
            ranges: vec![(1, IndexRange { lo: 0, hi: count })],
        }
    }
    #[test]
    fn arena_identity_extent_and_retirement() {
        let ir = fixture();
        let mut arena = ActorArenaRef32::new(7, 9, 1024).unwrap();
        let a = arena.allocate(16, 4).unwrap();
        let b = arena.allocate(16, 4).unwrap();
        let pa = proof(1, u64::from(a.offset()), 4);
        let pb = proof(2, u64::from(b.offset()), 4);
        let bindings = [(1, a), (2, b)];
        check_arena_bound_index_ranges(&ir, &arena, 7, 9, &[pa.clone(), pb.clone()], &bindings)
            .unwrap();
        for (actor, generation) in [(8, 9), (7, 8), (0, 9), (7, 0)] {
            assert!(check_arena_bound_index_ranges(
                &ir,
                &arena,
                actor,
                generation,
                &[pa.clone(), pb.clone()],
                &bindings
            )
            .is_err());
        }
        let mut other = ActorArenaRef32::new(7, 9, 1024).unwrap();
        let foreign = other.allocate(16, 4).unwrap();
        assert_eq!(a.offset(), foreign.offset());
        assert!(check_arena_bound_index_ranges(
            &ir,
            &arena,
            7,
            9,
            &[pa.clone(), pb.clone()],
            &[(1, foreign), (2, b)]
        )
        .is_err());
        for invalid in [
            proof(1, u64::from(a.offset()), 3),
            proof(1, u64::from(a.offset()), 5),
            proof(1, u64::from(a.offset()) + 4, 3),
        ] {
            assert!(check_arena_bound_index_ranges(
                &ir,
                &arena,
                7,
                9,
                &[invalid, pb.clone()],
                &bindings
            )
            .is_err());
        }
        for invalid in [
            [(1, b), (2, a)],
            [(1, a), (2, a)],
            [(1, a), (1, b)],
            [(1, a), (3, b)],
        ] {
            assert!(check_arena_bound_index_ranges(
                &ir,
                &arena,
                7,
                9,
                &[pa.clone(), pb.clone()],
                &invalid
            )
            .is_err());
        }
        assert!(check_arena_bound_index_ranges(
            &ir,
            &arena,
            7,
            9,
            &[pa.clone(), pb.clone()],
            &bindings[..1]
        )
        .is_err());
        check_arena_bound_index_ranges(
            &ir,
            &arena,
            7,
            9,
            &[pb.clone(), pa.clone()],
            &[(2, b), (1, a)],
        )
        .unwrap();
        arena.retire(10).unwrap();
        for generation in [9, 10] {
            assert!(check_arena_bound_index_ranges(
                &ir,
                &arena,
                7,
                generation,
                &[pa.clone(), pb.clone()],
                &bindings
            )
            .is_err());
        }
    }
    #[test]
    fn full_width_extent_end() {
        let mut arena = ActorArenaRef32::new(7, 1, u64::from(u32::MAX)).unwrap();
        let r = arena.allocate(u32::MAX, 1).unwrap();
        assert_eq!(
            arena.checked_allocation_span(r, 7, 1).unwrap(),
            (1, 1u64 << 32)
        );
        let mut ir = fixture();
        ir.roots.truncate(1);
        ir.blocks[0].ops = vec![
            Op::Borrow {
                loan: 1,
                place: Place::root(1).field(1),
                kind: LoanKind::Exclusive,
            },
            Op::EndLoan(1),
        ];
        let p = IndexRootProof {
            root: 1,
            layout: ArrayLayout::new(1, u64::from(u32::MAX), 1, 0, 1).unwrap(),
            ranges: vec![(
                1,
                IndexRange {
                    lo: u64::from(u32::MAX) - 1,
                    hi: u64::from(u32::MAX),
                },
            )],
        };
        check_arena_bound_index_ranges(&ir, &arena, 7, 1, &[p], &[(1, r)]).unwrap();
    }
    #[test]
    fn exhaustive_arena_binding_matrix() {
        let ir = fixture();
        let mut arena = ActorArenaRef32::new(7, 9, 1024).unwrap();
        let a = arena.allocate(16, 4).unwrap();
        let b = arena.allocate(16, 4).unwrap();
        let mut other = ActorArenaRef32::new(7, 9, 1024).unwrap();
        let c = other.allocate(16, 4).unwrap();
        let d = other.allocate(16, 4).unwrap();
        let tokens = [a, b, c, d];
        let mut cases = 0;
        let mut accepted = 0;
        for retired in [false, true] {
            if retired {
                arena.retire(10).unwrap();
            }
            for actor in [7, 8] {
                for generation in [8, 9, 10] {
                    for x in 0..4 {
                        for y in 0..4 {
                            for base in [u64::from(a.offset()), u64::from(b.offset())] {
                                for count in [3, 4, 5] {
                                    let ps =
                                        [proof(1, base, count), proof(2, u64::from(b.offset()), 4)];
                                    let expected = !retired
                                        && actor == 7
                                        && generation == 9
                                        && x == 0
                                        && y == 1
                                        && base == u64::from(a.offset())
                                        && count == 4;
                                    let result = check_arena_bound_index_ranges(
                                        &ir,
                                        &arena,
                                        actor,
                                        generation,
                                        &ps,
                                        &[(1, tokens[x]), (2, tokens[y])],
                                    );
                                    assert_eq!(result.is_ok(), expected);
                                    cases += 1;
                                    accepted += usize::from(expected);
                                }
                            }
                        }
                    }
                }
            }
        }
        assert_eq!((cases, accepted), (1152, 1));
        println!("ARENA_BOUND_INDEX_PASS cases={cases} admitted={accepted}");
    }
}
