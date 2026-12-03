//! Independent scan-based oracle for whole-owner reborrow transitions.
use atto_borrow_checker::lifetime_v1::{Error, Lifetimes};
use atto_borrow_checker::BorrowKind::{Mutable, Shared};

#[derive(Clone, Copy)]
struct Loan {
    parent: Option<usize>,
    mutable: bool,
}

#[test]
fn exhaustive_reborrow_forest_matches_scan_oracle() {
    const ACTIONS: usize = 11;
    const LENGTH: u32 = 4;
    let mut checked = 0;
    for root_mutable in [false, true] {
        for trace in 0..ACTIONS.pow(LENGTH) {
            let mut model = Lifetimes::new();
            model.own(1).unwrap();
            model
                .borrow_implicit(1, 1, if root_mutable { Mutable } else { Shared })
                .unwrap();
            let mut live = [
                Some(Loan {
                    parent: None,
                    mutable: root_mutable,
                }),
                None,
                None,
            ];
            let mut seen = [true, false, false];
            let mut encoding = trace;
            for step in 0..LENGTH {
                let action = encoding % ACTIONS;
                encoding /= ACTIONS;
                let (expected, actual) = if action < 8 {
                    let (parent, child) = [(0, 1), (0, 2), (1, 2), (2, 1)][action / 2];
                    let mutable = action % 2 == 1;
                    let expected = if let Some(source) = live[parent] {
                        if seen[child] {
                            Err(Error::DuplicateLoan)
                        } else if (mutable && !source.mutable)
                            || live.iter().flatten().any(|loan| {
                                loan.parent == Some(parent) && (mutable || loan.mutable)
                            })
                        {
                            Err(Error::Conflict)
                        } else {
                            live[child] = Some(Loan {
                                parent: Some(parent),
                                mutable,
                            });
                            seen[child] = true;
                            Ok(())
                        }
                    } else {
                        Err(Error::UnknownLoan)
                    };
                    let actual = model.reborrow(
                        (parent + 1) as u32,
                        (child + 1) as u32,
                        if mutable { Mutable } else { Shared },
                    );
                    (expected, actual)
                } else {
                    let id = action - 8;
                    let expected = if live[id].is_none() {
                        Err(Error::UnknownLoan)
                    } else if live.iter().flatten().any(|loan| loan.parent == Some(id)) {
                        Err(Error::Conflict)
                    } else {
                        live[id] = None;
                        Ok(())
                    };
                    (expected, model.end_borrow((id + 1) as u32))
                };
                assert_eq!(
                    actual, expected,
                    "root_mutable={root_mutable}, trace={trace}, step={step}"
                );
                for (id, slot) in live.iter().enumerate() {
                    for mutable in [false, true] {
                        let expected = if let Some(loan) = slot {
                            if (mutable && !loan.mutable)
                                || live.iter().flatten().any(|child| child.parent == Some(id))
                            {
                                Err(Error::Conflict)
                            } else {
                                Ok(())
                            }
                        } else {
                            Err(Error::UnknownLoan)
                        };
                        assert_eq!(
                            model.check_loan_access(
                                1,
                                (id + 1) as u32,
                                if mutable { Mutable } else { Shared },
                            ),
                            expected
                        );
                    }
                }
                assert_eq!(model.suspend().is_ok(), live.iter().all(Option::is_none));
                checked += 1;
            }
        }
    }
    assert_eq!(checked, 117_128);
}
