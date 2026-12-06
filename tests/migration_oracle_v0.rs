//! Concrete canonical V0 API regression; finite straight-line CFG only.
//! These checks do not certify any compiler's lowering or executable guest.
use atto_borrow_checker::{verify, Block, BorrowKind, Op, Program, Traits};

fn check(mut operations: Vec<Op>) -> bool {
    operations.push(Op::Return);
    verify(&Program {
        entry: 0,
        blocks: vec![Block {
            id: 0,
            operations,
            successors: vec![],
        }],
    })
    .is_ok()
}

fn init() -> Op {
    Op::Init {
        owner: 1,
        traits: Traits {
            is_copy: false,
            is_send: true,
        },
    }
}

#[test]
fn move_then_read_rejects_but_new_owner_is_readable() {
    let prefix = vec![init(), Op::Move { from: 1, into: 2 }];
    let mut accepted = prefix.clone();
    accepted.push(Op::Read { owner: 2 });
    assert!(check(accepted));
    let mut rejected = prefix;
    rejected.push(Op::Read { owner: 1 });
    assert!(!check(rejected));
}

#[test]
fn bounded_two_loan_conflict_matrix() {
    for first in [BorrowKind::Shared, BorrowKind::Mutable] {
        for second in [BorrowKind::Shared, BorrowKind::Mutable] {
            let first_loan = Op::Borrow {
                owner: 1,
                loan: 1,
                kind: first,
            };
            let second_loan = Op::Borrow {
                owner: 1,
                loan: 2,
                kind: second,
            };
            let overlaps = check(vec![
                init(),
                first_loan.clone(),
                second_loan.clone(),
                Op::EndBorrow { loan: 2 },
                Op::EndBorrow { loan: 1 },
            ]);
            assert_eq!(
                overlaps,
                first == BorrowKind::Shared && second == BorrowKind::Shared
            );
            assert!(check(vec![
                init(),
                first_loan,
                Op::EndBorrow { loan: 1 },
                second_loan,
                Op::EndBorrow { loan: 2 },
            ]));
        }
    }
}
