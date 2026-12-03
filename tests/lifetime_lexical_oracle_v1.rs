//! Bounded differential test for lexical owner/loan state transitions.
//! The oracle scans two explicit loan slots; it does not use production
//! counters, maps, or scope bookkeeping.
use atto_borrow_checker::lifetime_v1::{Error, Lifetimes};
use atto_borrow_checker::BorrowKind::{Mutable, Shared};

#[derive(Clone, Copy)]
struct Loan {
    owner: usize,
    mutable: bool,
    inner: bool,
}

#[test]
fn bounded_traces_agree_with_independent_lexical_oracle() {
    const ACTIONS: usize = 14;
    const LENGTH: u32 = 4;
    for trace in 0..ACTIONS.pow(LENGTH) {
        let mut model = Lifetimes::new();
        model.own(1).unwrap();
        model.enter_scope().unwrap();
        model.own(2).unwrap();

        let mut owners = [true, true];
        let mut active: [Option<Loan>; 2] = [None, None];
        let mut seen = [false, false];
        let mut inner = true;
        let mut encoding = trace;
        for step in 0..LENGTH {
            let action = encoding % ACTIONS;
            encoding /= ACTIONS;
            let (expected, actual) = match action {
                0..=7 => {
                    let owner = action / 4;
                    let id = (action / 2) % 2;
                    let mutable = action % 2 == 1;
                    let expected = if !owners[owner] {
                        Err(Error::UnknownOwner)
                    } else if seen[id] {
                        Err(Error::DuplicateLoan)
                    } else if active
                        .iter()
                        .flatten()
                        .any(|loan| loan.owner == owner && (loan.mutable || mutable))
                    {
                        Err(Error::Conflict)
                    } else {
                        seen[id] = true;
                        active[id] = Some(Loan {
                            owner,
                            mutable,
                            inner,
                        });
                        Ok(())
                    };
                    let actual = model.borrow_implicit(
                        (owner + 1) as u32,
                        (id + 1) as u32,
                        if mutable { Mutable } else { Shared },
                    );
                    (expected, actual)
                }
                8..=9 => {
                    let id = action - 8;
                    let expected = if active[id].take().is_some() {
                        Ok(())
                    } else {
                        Err(Error::UnknownLoan)
                    };
                    (expected, model.end_borrow((id + 1) as u32))
                }
                10..=11 => {
                    let owner = action - 10;
                    let expected = if !owners[owner] {
                        Err(Error::UnknownOwner)
                    } else if active.iter().flatten().any(|loan| loan.owner == owner) {
                        Err(Error::CannotDropBorrowedOwner)
                    } else {
                        owners[owner] = false;
                        Ok(())
                    };
                    (expected, model.drop_owner((owner + 1) as u32))
                }
                12 => {
                    let expected = if !inner {
                        Err(Error::RootScopeExit)
                    } else if active.iter().flatten().any(|loan| loan.inner) {
                        Err(Error::LiveLoanAtExit)
                    } else {
                        inner = false;
                        owners[1] = false;
                        Ok(())
                    };
                    (expected, model.leave_scope())
                }
                13 => {
                    let expected = if active.iter().any(Option::is_some) {
                        Err(Error::SuspendWithLiveLoan)
                    } else {
                        Ok(())
                    };
                    (expected, model.suspend())
                }
                _ => unreachable!(),
            };
            assert_eq!(
                actual, expected,
                "trace {trace}, step {step}, action {action}"
            );
            assert_eq!(
                model.suspend().is_ok(),
                active.iter().all(Option::is_none),
                "trace {trace}, step {step}: suspension disagreed"
            );
            for (id, loan) in active.iter().enumerate() {
                let expected = if loan.is_some() {
                    Err(Error::LoanEscape)
                } else {
                    Err(Error::UnknownLoan)
                };
                assert_eq!(model.return_loan((id + 1) as u32), expected);
            }
        }
    }
    assert_eq!(ACTIONS.pow(LENGTH), 38_416);
}
