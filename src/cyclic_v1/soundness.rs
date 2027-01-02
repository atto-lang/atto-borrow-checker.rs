//! Soundness of the loop engine, including suspension inside a loop.
//!
//! The engine keeps what MAY and what MUST be true at a point of the program.
//! [`describes`] says which executions such a state stands for. The proof has
//! the three parts of an abstract interpretation:
//! - each operation that the real [`super::apply`] accepts is safe in every
//!   execution that the state stands for, and the results match again;
//! - a join stands for every execution of both sides;
//! - `check` accepts only when no block can change the state at its entry, so
//!   by induction the entry state stands for every execution that reaches the
//!   block, after any number of rounds.
//!
//! The states are all combinations over one root with two fields and two
//! loans, whether or not a program can reach them. The engine compares places
//! only by overlap, and these three places have every kind of overlap.

use super::*;

const ROOT: u32 = 1;
const LOANS: [u32; 2] = [1, 2];

fn places() -> [Place; 3] {
    return [
        Place::root(ROOT),
        Place::root(ROOT).field(1),
        Place::root(ROOT).field(2),
    ];
}

/// The fields that a place covers, as bits.
fn cover(place: &Place) -> u8 {
    return match place.fields.as_slice() {
        [] => 0b11,
        [field] => 1 << (field - 1),
        _ => unreachable!("the model has one level of fields"),
    };
}

/// One execution: which fields are gone and which references exist.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Execution {
    moved: u8,
    references: BTreeMap<u32, (u8, LoanKind)>,
}

impl Execution {
    fn usable(&self, fields: u8) -> bool {
        return self.moved & fields == 0;
    }

    fn lent(&self, fields: u8, exclusive_only: bool) -> bool {
        return self.references.values().any(|&(covered, kind)| {
            covered & fields != 0 && (kind == LoanKind::Exclusive || !exclusive_only)
        });
    }

    /// References point to owned fields, and an exclusive one is alone.
    fn possible(&self) -> bool {
        return self.references.iter().all(|(id, &(fields, kind))| {
            self.usable(fields)
                && self.references.iter().all(|(other, &(others, its_kind))| {
                    id == other
                        || fields & others == 0
                        || (kind == LoanKind::Shared && its_kind == LoanKind::Shared)
                })
        });
    }

    /// `None` when the operation would do harm.
    fn step(&self, op: &Op, root: &Root) -> Option<Execution> {
        let mut next = self.clone();
        let safe = match op {
            Op::Nop => true,
            Op::Read(p) => self.usable(cover(p)) && !self.lent(cover(p), true),
            Op::Copy(p) => root.is_copy && self.usable(cover(p)) && !self.lent(cover(p), true),
            Op::Write(p) => self.usable(cover(p)) && !self.lent(cover(p), false),
            Op::Move(p) | Op::Drop(p) => {
                next.moved |= cover(p);
                self.usable(cover(p)) && !self.lent(cover(p), false)
            }
            Op::Transfer(p) => {
                next.moved |= cover(p);
                root.is_transferable
                    && cover(p) == 0b11
                    && self.usable(cover(p))
                    && !self.lent(cover(p), false)
            }
            // The root has one flag, so it must be whole or gone.
            Op::DropIfOwned(p) => {
                next.moved |= cover(p);
                cover(p) == 0b11
                    && (self.moved == 0 || self.moved == 0b11)
                    && !self.lent(cover(p), false)
            }
            // A new value over an owned field would leak it.
            Op::Reinitialize(p) => {
                next.moved &= !cover(p);
                self.moved & cover(p) == cover(p)
            }
            Op::Borrow { loan, place, kind } => {
                let exclusive_only = *kind == LoanKind::Shared;
                next.references.insert(*loan, (cover(place), *kind));
                self.usable(cover(place))
                    && !self.lent(cover(place), exclusive_only)
                    && !self.references.contains_key(loan)
            }
            Op::UseLoan(loan) | Op::ReadThrough(loan) => self.references.contains_key(loan),
            Op::WriteThrough(loan) => {
                matches!(self.references.get(loan), Some((_, LoanKind::Exclusive)))
            }
            Op::EndLoan(loan) => next.references.remove(loan).is_some(),
            // The frame may move, and the references would point to the old one.
            Op::Suspend => self.references.is_empty(),
        };
        return safe.then_some(next);
    }
}

/// Does the state stand for this execution?
///
/// A partial move is recorded under the field's own name. So the moved fields
/// are exactly those of some of the places that may be moved, with all the
/// places that are surely moved among them.
fn describes(state: &State, run: &Execution) -> bool {
    let fields = |places: &BTreeSet<Place>| places.iter().fold(0, |all, p| all | cover(p));
    let perhaps: Vec<u8> = state
        .maybe_moved
        .difference(&state.definitely_moved)
        .map(cover)
        .collect();
    let mut moves = BTreeSet::from([fields(&state.definitely_moved)]);
    for place in perhaps {
        for moved in moves.clone() {
            moves.insert(moved | place);
        }
    }
    return run.possible()
        && moves.contains(&run.moved)
        && run.references.iter().all(|(id, &(fields, kind))| {
            state
                .maybe_loans
                .get(id)
                .is_some_and(|(place, known)| cover(place) == fields && *known == kind)
        })
        && state
            .definitely_loans
            .iter()
            .all(|id| run.references.contains_key(id));
}

/// Each place: not moved, perhaps moved, surely moved.
fn moved_states() -> Vec<State> {
    let mut all = vec![State::default()];
    for place in places() {
        let mut next = Vec::new();
        for state in all {
            let mut maybe = state.clone();
            maybe.maybe_moved.insert(place.clone());
            let mut surely = maybe.clone();
            surely.definitely_moved.insert(place.clone());
            next.extend([state, maybe, surely]);
        }
        all = next;
    }
    return all;
}

/// Each loan: not live, perhaps live, surely live, for every place and kind.
fn loan_states() -> Vec<State> {
    let mut all = vec![State::default()];
    for loan in LOANS {
        let mut next = all.clone();
        for state in &all {
            for place in places() {
                for kind in [LoanKind::Shared, LoanKind::Exclusive] {
                    let mut maybe = state.clone();
                    maybe.maybe_loans.insert(loan, (place.clone(), kind));
                    let mut surely = maybe.clone();
                    surely.definitely_loans.insert(loan);
                    next.extend([maybe, surely]);
                }
            }
        }
        all = next;
    }
    return all;
}

/// All executions that have only the references that the state may have.
fn executions(state: &State) -> Vec<Execution> {
    let mut runs: Vec<Execution> = (0..4)
        .map(|moved| Execution {
            moved,
            references: BTreeMap::new(),
        })
        .collect();
    for (&loan, (place, kind)) in &state.maybe_loans {
        for run in runs.clone() {
            let mut with = run;
            with.references.insert(loan, (cover(place), *kind));
            runs.push(with);
        }
    }
    runs.retain(|run| describes(state, run));
    return runs;
}

fn operations() -> Vec<Op> {
    let mut ops = vec![Op::Nop, Op::Suspend];
    for place in places() {
        ops.extend([
            Op::Read(place.clone()),
            Op::Write(place.clone()),
            Op::Move(place.clone()),
            Op::Copy(place.clone()),
            Op::Drop(place.clone()),
            Op::DropIfOwned(place.clone()),
            Op::Reinitialize(place.clone()),
            Op::Transfer(place.clone()),
        ]);
        for loan in LOANS {
            for kind in [LoanKind::Shared, LoanKind::Exclusive] {
                let place = place.clone();
                ops.push(Op::Borrow { loan, place, kind });
            }
        }
    }
    for loan in LOANS {
        ops.extend([
            Op::UseLoan(loan),
            Op::ReadThrough(loan),
            Op::WriteThrough(loan),
            Op::EndLoan(loan),
        ]);
    }
    return ops;
}

#[test]
fn every_accepted_operation_is_safe_in_every_described_execution() {
    let ops = operations();
    let (mut states, mut steps, mut suspensions) = (0u32, 0u32, 0u32);
    let mut needed: BTreeMap<String, u32> = BTreeMap::new();
    for moved in moved_states() {
        for lent in loan_states() {
            let mut state = moved.clone();
            state.maybe_loans = lent.maybe_loans;
            state.definitely_loans = lent.definitely_loans;
            let runs = executions(&state);
            if runs.is_empty() {
                continue; // stands for nothing, so it can claim nothing
            }
            states += 1;
            for fact in [false, true] {
                let root = Root {
                    id: ROOT,
                    is_copy: fact,
                    is_transferable: fact,
                };
                let roots = BTreeMap::from([(ROOT, &root)]);
                for op in &ops {
                    let mut after = state.clone();
                    match apply(op, &mut after, &roots, &RangeTable::new(), 0, 0) {
                        Err(error) => {
                            if runs.iter().any(|run| run.step(op, &root).is_none()) {
                                *needed.entry(format!("{:?}", error.code)).or_default() += 1;
                            }
                        }
                        Ok(()) => {
                            suspensions += u32::from(matches!(op, Op::Suspend));
                            for run in &runs {
                                steps += 1;
                                let next = run.step(op, &root).unwrap_or_else(|| {
                                    panic!("accepted but unsafe: {op:?}\n{state:?}\n{run:?}")
                                });
                                assert!(
                                    describes(&after, &next),
                                    "{op:?}\n{state:?}\n{run:?}\nto {after:?}\n{next:?}"
                                );
                            }
                        }
                    }
                }
            }
        }
    }
    println!("{states} states, {steps} accepted steps, {suspensions} suspensions, {needed:?}");
    assert!(suspensions > 0);
    // Every rule stops something unsafe, so the proof is not empty.
    for code in [
        Code::UseAfterMove,
        Code::LoanConflict,
        Code::LoanNotLive,
        Code::NotCopy,
        Code::NotTransferable,
        Code::ReinitializeNotProven,
        Code::UnsupportedSuspension,
    ] {
        assert!(needed.contains_key(&format!("{code:?}")), "{code:?}");
    }
}

/// `join` treats moves and loans apart, so the two halves are checked apart.
#[test]
fn a_join_describes_every_execution_of_both_sides() {
    let same_definitions = |a: &State, b: &State| {
        a.maybe_loans
            .iter()
            .all(|(id, loan)| b.maybe_loans.get(id).is_none_or(|other| other == loan))
    };
    let mut joins = 0u32;
    for half in [moved_states(), loan_states()] {
        let runs: Vec<_> = half.iter().map(executions).collect();
        for (a, runs_of_a) in half.iter().zip(&runs) {
            for (b, runs_of_b) in half.iter().zip(&runs) {
                // A loan identity has one definition in the whole function.
                if !same_definitions(a, b) {
                    continue;
                }
                let mut joined = a.clone();
                let changed = joined.join(b);
                joins += 1;
                assert_eq!(
                    changed,
                    joined != *a,
                    "a missed change would end the loop early"
                );
                for run in runs_of_a.iter().chain(runs_of_b) {
                    assert!(describes(&joined, run), "{a:?}\n{b:?}\n{run:?}");
                }
                let again = joined.clone();
                assert!(!joined.join(b) && joined == again, "a join must settle");
            }
        }
    }
    assert!(joins > 0);
}
