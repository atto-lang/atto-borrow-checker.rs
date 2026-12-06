//! Conservative lexical reborrow model; no guest codegen authorization.
use atto_borrow_checker::lifetime_v1::{Error, Lifetimes};
use atto_borrow_checker::BorrowKind::{Mutable, Shared};

#[test]
fn exclusive_parent_is_restored_only_after_child_release() {
    let mut c = Lifetimes::new();
    c.own(1).unwrap();
    c.borrow_implicit(1, 1, Mutable).unwrap();
    c.enter_scope().unwrap();
    c.reborrow(1, 2, Shared).unwrap();
    assert_eq!(c.check_loan_access(1, 1, Shared), Err(Error::Conflict));
    assert_eq!(c.check_loan_access(1, 1, Mutable), Err(Error::Conflict));
    assert_eq!(c.check_loan_access(1, 2, Mutable), Err(Error::Conflict));
    assert_eq!(c.end_borrow(1), Err(Error::Conflict));
    assert_eq!(c.reborrow(1, 3, Mutable), Err(Error::Conflict));
    assert_eq!(c.drop_owner(1), Err(Error::CannotDropBorrowedOwner));
    assert_eq!(c.leave_scope(), Err(Error::LiveLoanAtExit));
    assert_eq!(c.suspend(), Err(Error::SuspendWithLiveLoan));
    c.check_loan_access(1, 2, Shared).unwrap();
    c.end_borrow(2).unwrap();
    c.leave_scope().unwrap();
    c.check_loan_access(1, 1, Mutable).unwrap();
    c.reborrow(1, 3, Mutable).unwrap();
    c.check_loan_access(1, 3, Mutable).unwrap();
    c.end_borrow(3).unwrap();
    c.end_borrow(1).unwrap();
    c.drop_owner(1).unwrap();
    c.suspend().unwrap();
}

#[test]
fn shared_parent_cannot_escalate_and_denial_does_not_consume_id() {
    let mut c = Lifetimes::new();
    c.own(1).unwrap();
    c.own(2).unwrap();
    c.borrow_implicit(1, 1, Shared).unwrap();
    c.borrow_implicit(1, 2, Shared).unwrap();
    assert_eq!(c.reborrow(1, 3, Mutable), Err(Error::Conflict));
    c.check_loan_access(1, 1, Shared).unwrap();
    c.reborrow(1, 3, Shared).unwrap();
    c.check_loan_access(1, 2, Shared).unwrap();
    assert_eq!(c.check_loan_access(2, 3, Shared), Err(Error::UnknownLoan));
    c.end_borrow(3).unwrap();
    assert_eq!(c.reborrow(1, 3, Shared), Err(Error::DuplicateLoan));
    assert_eq!(c.reborrow(3, 4, Shared), Err(Error::UnknownLoan));
    c.end_borrow(1).unwrap();
    assert_eq!(c.drop_owner(1), Err(Error::CannotDropBorrowedOwner));
    c.end_borrow(2).unwrap();
    c.drop_owner(1).unwrap();
    c.drop_owner(2).unwrap();
}

#[test]
fn three_generation_chain_must_unwind_leaf_first() {
    let mut c = Lifetimes::new();
    c.own(1).unwrap();
    c.borrow_implicit(1, 1, Mutable).unwrap();
    c.enter_scope().unwrap();
    c.reborrow(1, 2, Mutable).unwrap();
    c.enter_scope().unwrap();
    c.reborrow(2, 3, Mutable).unwrap();
    for id in [1, 2] {
        assert_eq!(c.check_loan_access(1, id, Mutable), Err(Error::Conflict));
        assert_eq!(c.end_borrow(id), Err(Error::Conflict));
    }
    c.check_loan_access(1, 3, Mutable).unwrap();
    assert_eq!(c.return_loan(3), Err(Error::LoanEscape));
    c.end_borrow(3).unwrap();
    c.leave_scope().unwrap();
    c.check_loan_access(1, 2, Mutable).unwrap();
    assert_eq!(c.check_loan_access(1, 1, Mutable), Err(Error::Conflict));
    c.end_borrow(2).unwrap();
    c.leave_scope().unwrap();
    c.check_loan_access(1, 1, Mutable).unwrap();
    c.end_borrow(1).unwrap();
    c.drop_owner(1).unwrap();
}

#[test]
fn reborrows_share_historical_loan_budget_and_release_without_recursion() {
    let mut c = Lifetimes::new();
    c.own(1).unwrap();
    c.borrow_implicit(1, 1, Mutable).unwrap();
    for id in 2..=1024 {
        c.reborrow(id - 1, id, Mutable).unwrap();
    }
    assert_eq!(c.reborrow(1024, 1025, Mutable), Err(Error::ScopeBudget));
    c.check_loan_access(1, 1024, Mutable).unwrap();
    for id in (1..=1024).rev() {
        c.check_loan_access(1, id, Mutable).unwrap();
        c.end_borrow(id).unwrap();
    }
    c.drop_owner(1).unwrap();
    c.suspend().unwrap();
}

#[test]
fn shared_siblings_keep_exclusive_parent_suspended_until_last_release() {
    for order in [[2, 3], [3, 2]] {
        let mut c = Lifetimes::new();
        c.own(1).unwrap();
        c.borrow_implicit(1, 1, Mutable).unwrap();
        c.reborrow(1, 2, Shared).unwrap();
        c.reborrow(1, 3, Shared).unwrap();
        assert_eq!(c.reborrow(1, 4, Mutable), Err(Error::Conflict));
        for id in order {
            c.check_loan_access(1, id, Shared).unwrap();
            assert_eq!(c.check_loan_access(1, 1, Mutable), Err(Error::Conflict));
            assert_eq!(c.end_borrow(1), Err(Error::Conflict));
            c.end_borrow(id).unwrap();
        }
        c.check_loan_access(1, 1, Mutable).unwrap();
        c.reborrow(1, 4, Mutable).unwrap();
        assert_eq!(c.reborrow(1, 5, Shared), Err(Error::Conflict));
        c.end_borrow(4).unwrap();
        c.reborrow(1, 5, Shared).unwrap();
        c.end_borrow(5).unwrap();
        c.end_borrow(1).unwrap();
        c.drop_owner(1).unwrap();
    }
}

#[test]
fn nested_shared_subtree_and_sibling_scope_exit_are_independent() {
    let mut c = Lifetimes::new();
    c.own(1).unwrap();
    c.borrow_implicit(1, 1, Mutable).unwrap();
    c.reborrow(1, 2, Shared).unwrap();
    c.enter_scope().unwrap();
    c.reborrow(1, 3, Shared).unwrap();
    c.reborrow(2, 4, Shared).unwrap();
    c.reborrow(2, 5, Shared).unwrap();
    assert_eq!(c.end_borrow(2), Err(Error::Conflict));
    assert_eq!(c.leave_scope(), Err(Error::LiveLoanAtExit));
    c.end_borrow(3).unwrap();
    c.end_borrow(4).unwrap();
    assert_eq!(c.check_loan_access(1, 2, Shared), Err(Error::Conflict));
    assert_eq!(c.check_loan_access(1, 1, Mutable), Err(Error::Conflict));
    c.end_borrow(5).unwrap();
    c.leave_scope().unwrap();
    c.check_loan_access(1, 2, Shared).unwrap();
    assert_eq!(c.end_borrow(1), Err(Error::Conflict));
    c.end_borrow(2).unwrap();
    c.check_loan_access(1, 1, Mutable).unwrap();
    c.end_borrow(1).unwrap();
    c.drop_owner(1).unwrap();
}
