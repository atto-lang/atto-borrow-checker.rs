//! Boundary and denial-atomicity tests for the lexical lifetime model.
use atto_borrow_checker::lifetime_v1::{Error, Lifetimes};
use atto_borrow_checker::BorrowKind::{Mutable, Shared};

#[test]
fn scope_depth_limit_preserves_the_last_valid_scope() {
    let mut c = Lifetimes::new();
    c.own(1).unwrap();
    for _ in 1..128 {
        c.enter_scope().unwrap();
    }
    c.bind("deepest").unwrap();
    c.own(2).unwrap();
    assert_eq!(c.enter_scope(), Err(Error::ScopeBudget));
    c.borrow_named(2, 1, Mutable, "deepest").unwrap();
    assert_eq!(c.leave_scope(), Err(Error::LiveLoanAtExit));
    c.end_borrow(1).unwrap();
    c.leave_scope().unwrap();
    assert_eq!(c.drop_owner(2), Err(Error::UnknownOwner));
    assert_eq!(
        c.borrow_named(1, 2, Shared, "deepest"),
        Err(Error::UnknownBinder)
    );
    for _ in 1..127 {
        c.leave_scope().unwrap();
    }
    assert_eq!(c.leave_scope(), Err(Error::RootScopeExit));
    c.drop_owner(1).unwrap();
}

#[test]
fn binder_capacity_recovers_after_scope_exit_without_reviving_old_loans() {
    let mut c = Lifetimes::new();
    c.own(1).unwrap();
    c.bind("outer").unwrap();
    c.enter_scope().unwrap();
    for i in 0..1023 {
        c.bind(&format!("inner_{i}")).unwrap();
    }
    assert_eq!(c.bind("overflow"), Err(Error::ScopeBudget));
    c.borrow_named(1, 1, Shared, "inner_1022").unwrap();
    c.end_borrow(1).unwrap();
    c.leave_scope().unwrap();
    c.enter_scope().unwrap();
    c.bind("overflow").unwrap();
    c.bind("inner_1022").unwrap();
    assert_eq!(
        c.borrow_named(1, 1, Shared, "inner_1022"),
        Err(Error::DuplicateLoan)
    );
    c.borrow_named(1, 2, Mutable, "overflow").unwrap();
    c.end_borrow(2).unwrap();
    c.leave_scope().unwrap();
    c.borrow_named(1, 3, Shared, "outer").unwrap();
    c.end_borrow(3).unwrap();
    c.drop_owner(1).unwrap();
}

#[test]
fn nested_scope_exit_cannot_retire_an_outer_reborrow_chain() {
    let mut c = Lifetimes::new();
    c.own(1).unwrap();
    c.borrow_implicit(1, 1, Mutable).unwrap();
    c.enter_scope().unwrap();
    c.reborrow(1, 2, Shared).unwrap();
    c.enter_scope().unwrap();
    c.own(2).unwrap();
    c.borrow_implicit(2, 3, Mutable).unwrap();
    assert_eq!(c.leave_scope(), Err(Error::LiveLoanAtExit));
    c.end_borrow(3).unwrap();
    c.leave_scope().unwrap();
    assert_eq!(c.drop_owner(2), Err(Error::UnknownOwner));
    assert_eq!(c.check_loan_access(1, 1, Mutable), Err(Error::Conflict));
    c.check_loan_access(1, 2, Shared).unwrap();
    assert_eq!(c.leave_scope(), Err(Error::LiveLoanAtExit));
    c.end_borrow(2).unwrap();
    c.leave_scope().unwrap();
    c.check_loan_access(1, 1, Mutable).unwrap();
    assert_eq!(c.end_borrow(2), Err(Error::UnknownLoan));
    c.end_borrow(1).unwrap();
    c.drop_owner(1).unwrap();
    c.suspend().unwrap();
}
