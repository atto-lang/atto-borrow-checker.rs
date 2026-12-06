//! Diagnostic-only closed DAG composition of the existing lexical loan oracle.
//! All owners are independently established, whole, distinct live roots.
//! All normal/exception edges and operations must be represented by a trusted
//! typed producer. No loop, phi, partial projection, asynchronous or codegen authority.
use super::*;

const BLOCK_CAP: usize = 256;
const OP_CAP: usize = 4096;
const EDGE_CAP: usize = 4096;
const WORK_CAP: usize = 2_000_000;

#[derive(Clone, Debug)]
pub enum Event {
    Borrow(OwnerId, LoanId, BorrowKind),
    Reborrow(LoanId, LoanId, BorrowKind),
    Access(OwnerId, LoanId, BorrowKind),
    OwnerAccess(OwnerId, BorrowKind),
    End(LoanId),
    Drop(OwnerId),
    Suspend,
}
#[derive(Clone, Debug)]
pub struct Block {
    pub id: u32,
    pub events: Vec<Event>,
    pub successors: Vec<u32>,
}
#[derive(Debug, PartialEq, Eq)]
pub enum CfgError {
    InvalidGraph,
    Budget,
    DivergentJoin(u32),
    Loan {
        block: u32,
        event: usize,
        error: Error,
    },
    LiveExit(u32),
}
#[derive(Debug, PartialEq, Eq)]
pub struct Report {
    pub blocks: usize,
    pub events: usize,
}

fn snapshot(s: &Lifetimes) -> Lifetimes {
    Lifetimes {
        scopes: s.scopes.clone(),
        binders: s.binders.clone(),
        owners: s.owners.clone(),
        loans: s.loans.clone(),
        seen_owners: s.seen_owners.clone(),
        seen_loans: s.seen_loans.clone(),
    }
}
fn join(a: &mut Lifetimes, b: &Lifetimes, block: u32) -> Result<(), CfgError> {
    // Only historical loan IDs may differ. Live roots, parent/child links,
    // counts, lexical state and owner history still require exact equality.
    if a.scopes != b.scopes
        || a.binders != b.binders
        || a.owners != b.owners
        || a.loans != b.loans
        || a.seen_owners != b.seen_owners
    {
        return Err(CfgError::DivergentJoin(block));
    }
    // Global unique definitions bound this union even when paths are disjoint.
    // Keep every retired identity so neither branch can resurrect a loan.
    a.seen_loans.extend(b.seen_loans.iter().copied());
    if a.seen_loans.len() > MAX_LOANS {
        return Err(CfgError::Budget);
    }
    Ok(())
}
fn charge(work: &mut usize, cost: usize) -> Result<(), CfgError> {
    *work = work.checked_sub(cost).ok_or(CfgError::Budget)?;
    Ok(())
}
fn facts(s: &Lifetimes) -> usize {
    1 + s.owners.len() + s.loans.len() + s.seen_owners.len() + s.seen_loans.len()
}
fn apply(s: &mut Lifetimes, event: &Event) -> Result<(), Error> {
    match *event {
        Event::Borrow(owner, loan, kind) => s.borrow_implicit(owner, loan, kind),
        Event::Reborrow(parent, child, kind) => s.reborrow(parent, child, kind),
        Event::Access(owner, loan, kind) => s.check_loan_access(owner, loan, kind),
        Event::OwnerAccess(owner, kind) => {
            let o = s.owners.get(&owner).ok_or(Error::UnknownOwner)?;
            if o.exclusive || (kind == BorrowKind::Mutable && o.shared != 0) {
                Err(Error::Conflict)
            } else {
                Ok(())
            }
        }
        Event::End(id) => s.end_borrow(id),
        Event::Drop(id) => s.drop_owner(id),
        Event::Suspend => s.suspend(),
    }
}

/// Require identical live lexical state on every incoming edge, but union
/// historical loan IDs. Branch-local loans must be closed before a join.
/// Returns only diagnostic evidence; callers cannot reuse it as memory authority.
pub fn check(owners: &[OwnerId], entry: u32, blocks: &[Block]) -> Result<Report, CfgError> {
    if owners.len() > 64 || blocks.is_empty() || blocks.len() > BLOCK_CAP {
        return Err(CfgError::Budget);
    }
    let (mut ops, mut edges) = (0usize, 0usize);
    for b in blocks {
        ops = ops.saturating_add(b.events.len());
        edges = edges.saturating_add(b.successors.len());
        if ops > OP_CAP || edges > EDGE_CAP {
            return Err(CfgError::Budget);
        }
    }
    let mut index = BTreeMap::new();
    let mut indegree = BTreeMap::new();
    let mut definitions = BTreeSet::new();
    for b in blocks {
        if b.id == 0 || index.insert(b.id, b).is_some() {
            return Err(CfgError::InvalidGraph);
        }
        indegree.insert(b.id, 0usize);
        for e in &b.events {
            if let Event::Borrow(_, id, _) | Event::Reborrow(_, id, _) = *e {
                if id == 0 || !definitions.insert(id) {
                    return Err(CfgError::InvalidGraph);
                }
            }
        }
    }
    if definitions.len() > MAX_LOANS {
        return Err(CfgError::Budget);
    }
    for b in blocks {
        let mut unique = BTreeSet::new();
        for next in &b.successors {
            if !unique.insert(*next) {
                return Err(CfgError::InvalidGraph);
            }
            *indegree.get_mut(next).ok_or(CfgError::InvalidGraph)? += 1;
        }
    }
    if indegree.get(&entry) != Some(&0) {
        return Err(CfgError::InvalidGraph);
    }
    // Validate the entire entry-rooted DAG before any loan transfer.
    let mut ready = std::collections::VecDeque::from([entry]);
    let mut order = Vec::new();
    while let Some(id) = ready.pop_front() {
        order.push(id);
        for next in &index[&id].successors {
            let n = indegree.get_mut(next).expect("validated edge");
            *n -= 1;
            if *n == 0 {
                ready.push_back(*next)
            }
        }
    }
    if order.len() != blocks.len() {
        return Err(CfgError::InvalidGraph);
    }
    let mut initial = Lifetimes::new();
    for &owner in owners {
        initial.own(owner).map_err(|_| CfgError::InvalidGraph)?;
    }
    let mut incoming = BTreeMap::from([(entry, initial)]);
    let mut work = WORK_CAP;
    for id in order {
        let b = index[&id];
        let mut state = incoming.remove(&id).ok_or(CfgError::InvalidGraph)?;
        for (i, e) in b.events.iter().enumerate() {
            charge(&mut work, facts(&state))?;
            apply(&mut state, e).map_err(|error| CfgError::Loan {
                block: id,
                event: i,
                error,
            })?;
        }
        if b.successors.is_empty() && !state.loans.is_empty() {
            return Err(CfgError::LiveExit(id));
        }
        for next in &b.successors {
            charge(&mut work, facts(&state))?;
            if let Some(old) = incoming.get_mut(next) {
                charge(&mut work, facts(old))?;
                charge(&mut work, state.seen_loans.len())?;
                join(old, &state, *next)?;
            } else {
                incoming.insert(*next, snapshot(&state));
            }
        }
    }
    Ok(Report {
        blocks: blocks.len(),
        events: ops,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use BorrowKind::{Mutable, Shared};
    use Event::*;
    fn b(id: u32, events: Vec<Event>, successors: Vec<u32>) -> Block {
        Block {
            id,
            events,
            successors,
        }
    }
    #[test]
    fn frozen_parent_at_diamond_and_restored_after_child() {
        let good = vec![
            b(
                1,
                vec![Borrow(1, 1, Mutable), Reborrow(1, 2, Mutable)],
                vec![2, 3],
            ),
            b(2, vec![Access(1, 2, Mutable)], vec![4]),
            b(3, vec![Access(1, 2, Shared)], vec![4]),
            b(
                4,
                vec![
                    End(2),
                    Access(1, 1, Mutable),
                    End(1),
                    OwnerAccess(1, Mutable),
                ],
                vec![],
            ),
        ];
        assert_eq!(
            check(&[1], 1, &good),
            Ok(Report {
                blocks: 4,
                events: 8
            })
        );
        for e in [
            Access(1, 1, Shared),
            End(1),
            Drop(1),
            OwnerAccess(1, Shared),
            Suspend,
        ] {
            let mut bad = good.clone();
            bad[1].events = vec![e];
            assert!(matches!(
                check(&[1], 1, &bad),
                Err(CfgError::Loan { block: 2, .. })
            ));
        }
        let mut bad = good.clone();
        bad[1].events.push(End(2));
        assert_eq!(check(&[1], 1, &bad), Err(CfgError::DivergentJoin(4)));
        bad[0].successors.reverse();
        assert_eq!(check(&[1], 1, &bad), Err(CfgError::DivergentJoin(4)));
    }
    #[test]
    fn exceptional_sink_requires_full_cleanup() {
        let good = vec![
            b(
                1,
                vec![Borrow(1, 1, Mutable), Reborrow(1, 2, Shared)],
                vec![2, 3],
            ),
            b(2, vec![End(2), End(1)], vec![]),
            b(3, vec![End(2), End(1)], vec![]),
        ];
        assert!(check(&[1], 1, &good).is_ok());
        let mut bad = good.clone();
        bad[2].events.pop();
        assert_eq!(check(&[1], 1, &bad), Err(CfgError::LiveExit(3)));
        bad[2].events = vec![End(1), End(2)];
        assert!(matches!(
            check(&[1], 1, &bad),
            Err(CfgError::Loan { block: 3, .. })
        ));
    }
    #[test]
    fn reject_malformed_graph_and_global_id_reuse() {
        for blocks in [
            vec![b(1, vec![], vec![1])],
            vec![b(1, vec![], vec![]), b(2, vec![], vec![])],
            vec![b(1, vec![], vec![2, 2]), b(2, vec![], vec![])],
            vec![
                b(1, vec![], vec![2, 3]),
                b(2, vec![Borrow(1, 1, Shared)], vec![]),
                b(3, vec![Borrow(1, 1, Shared)], vec![]),
            ],
        ] {
            assert_eq!(check(&[1], 1, &blocks), Err(CfgError::InvalidGraph));
        }
    }
    #[test]
    fn closed_branch_local_children_restore_parent_without_forgetting_ids() {
        let mut ir = vec![
            b(1, vec![Borrow(1, 1, Mutable)], vec![2, 3, 5]),
            b(2, vec![Reborrow(1, 2, Shared), End(2)], vec![4]),
            b(3, vec![Reborrow(1, 3, Mutable), End(3)], vec![4]),
            b(
                4,
                vec![Access(1, 1, Mutable), End(1), OwnerAccess(1, Mutable)],
                vec![],
            ),
            b(5, vec![], vec![4]),
        ];
        assert!(check(&[1], 1, &ir).is_ok());
        ir[0].successors.reverse();
        assert!(check(&[1], 1, &ir).is_ok());

        let mut stale = ir.clone();
        stale[3].events.insert(0, Access(1, 2, Shared));
        assert!(matches!(
            check(&[1], 1, &stale),
            Err(CfgError::Loan {
                block: 4,
                error: Error::UnknownLoan,
                ..
            })
        ));

        let mut duplicate = ir.clone();
        duplicate[3].events.insert(0, Reborrow(1, 2, Shared));
        assert_eq!(check(&[1], 1, &duplicate), Err(CfgError::InvalidGraph));

        ir[1].events.pop();
        assert_eq!(check(&[1], 1, &ir), Err(CfgError::DivergentJoin(4)));
    }

    #[test]
    fn joined_history_is_union_and_never_grants_a_retired_loan() {
        let mut base = Lifetimes::new();
        base.own(1).unwrap();
        base.borrow_implicit(1, 1, Mutable).unwrap();
        let mut left = snapshot(&base);
        let mut right = snapshot(&base);
        left.reborrow(1, 2, Shared).unwrap();
        left.end_borrow(2).unwrap();
        right.reborrow(1, 3, Mutable).unwrap();
        right.end_borrow(3).unwrap();
        let mut reversed = snapshot(&right);
        join(&mut reversed, &left, 4).unwrap();
        join(&mut left, &right, 4).unwrap();
        assert_eq!(left.seen_loans, BTreeSet::from([1, 2, 3]));
        assert_eq!(left.seen_loans, reversed.seen_loans);
        assert_eq!(left.loans, reversed.loans);
        assert!(left.check_loan_access(1, 1, Mutable).is_ok());
        for id in [2, 3] {
            assert_eq!(
                left.check_loan_access(1, id, Shared),
                Err(Error::UnknownLoan)
            );
            assert_eq!(left.reborrow(1, id, Shared), Err(Error::DuplicateLoan));
        }
        left.reborrow(1, 4, Mutable).unwrap();
        assert_eq!(
            join(&mut reversed, &left, 4),
            Err(CfgError::DivergentJoin(4))
        );
        assert!(reversed.check_loan_access(1, 1, Mutable).is_ok());
    }

    #[test]
    fn branch_access_matrix() {
        let mut cases = 0;
        let mut accepted = 0;
        // Independent oracle: leaf child access is allowed only with matching
        // owner and no escalation; parent always frozen until child ends.
        for parent in [Shared, Mutable] {
            for child in [Shared, Mutable] {
                for left in 0..6 {
                    for right in 0..6 {
                        let event = |n| match n {
                            0 => Access(1, 1, Shared),
                            1 => Access(1, 1, Mutable),
                            2 => Access(1, 2, Shared),
                            3 => Access(1, 2, Mutable),
                            4 => Access(2, 2, Shared),
                            _ => OwnerAccess(2, Mutable),
                        };
                        let ok = |n| n == 2 || (n == 3 && child == Mutable) || n == 5;
                        let expected =
                            (parent == Mutable || child == Shared) && ok(left) && ok(right);
                        let ir = vec![
                            b(
                                1,
                                vec![Borrow(1, 1, parent), Reborrow(1, 2, child)],
                                vec![2, 3],
                            ),
                            b(2, vec![event(left)], vec![4]),
                            b(3, vec![event(right)], vec![4]),
                            b(4, vec![End(2), End(1)], vec![]),
                        ];
                        assert_eq!(check(&[1, 2], 1, &ir).is_ok(), expected);
                        cases += 1;
                        accepted += usize::from(expected);
                    }
                }
            }
        }
        assert_eq!((cases, accepted), (144, 17));
        println!("REBORROW_CFG_PASS cases={cases} admitted={accepted}");
    }
}
