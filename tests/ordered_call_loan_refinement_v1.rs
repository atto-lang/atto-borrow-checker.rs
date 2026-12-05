//! Concrete V0 borrow-CFG refinement for the aliasing subset of the ordered
//! call-loan model. No source-level effect inference or exception lowering.
use atto_borrow_checker::{verify, Block, BorrowKind, Op, Program, Traits};

fn program(first: BorrowKind, second: BorrowKind, probe: Option<Op>) -> Program {
    let mut operations = vec![
        Op::Init {
            owner: 1,
            traits: Traits {
                is_copy: false,
                is_send: true,
            },
        },
        Op::Borrow {
            owner: 1,
            loan: 10,
            kind: first,
        },
        Op::Borrow {
            owner: 1,
            loan: 20,
            kind: second,
        },
        Op::ReadThrough { owner: 1, loan: 10 },
        Op::ReadThrough { owner: 1, loan: 20 },
    ];
    if let Some(probe) = probe {
        operations.push(probe);
    }
    operations.extend([
        Op::EndBorrow { loan: 20 },
        Op::EndBorrow { loan: 10 },
        Op::Write { owner: 1 },
        Op::Drop { owner: 1 },
        Op::Return,
    ]);
    Program {
        entry: 0,
        blocks: vec![Block {
            id: 0,
            operations,
            successors: vec![],
        }],
    }
}

#[test]
fn ordered_aliasing_admission_refines_exclusive_loan_rule() {
    for first in [BorrowKind::Shared, BorrowKind::Mutable] {
        for second in [BorrowKind::Shared, BorrowKind::Mutable] {
            let admitted = first == BorrowKind::Shared && second == BorrowKind::Shared;
            assert_eq!(verify(&program(first, second, None)).is_ok(), admitted);
        }
    }
}

#[test]
fn retained_shared_loans_block_external_mutation_and_transfer() {
    for probe in [
        Op::Write { owner: 1 },
        Op::Move { from: 1, into: 2 },
        Op::ActorSendMove { owner: 1 },
        Op::Drop { owner: 1 },
        Op::WriteThrough { owner: 1, loan: 10 },
        Op::Suspend,
    ] {
        let program = program(BorrowKind::Shared, BorrowKind::Shared, Some(probe));
        assert!(verify(&program).is_err());
    }
    // Read-only aliasing is permitted; the unmutated sequence proves nonvacuity.
    assert!(verify(&program(
        BorrowKind::Shared,
        BorrowKind::Shared,
        Some(Op::Read { owner: 1 })
    ))
    .is_ok());
}

#[test]
fn exclusive_loan_can_write_through_but_not_use_owner_alias() {
    let build = |probe| Program {
        entry: 0,
        blocks: vec![Block {
            id: 0,
            operations: vec![
                Op::Init {
                    owner: 1,
                    traits: Traits {
                        is_copy: false,
                        is_send: true,
                    },
                },
                Op::Borrow {
                    owner: 1,
                    loan: 10,
                    kind: BorrowKind::Mutable,
                },
                probe,
                Op::EndBorrow { loan: 10 },
                Op::Write { owner: 1 },
                Op::Drop { owner: 1 },
                Op::Return,
            ],
            successors: vec![],
        }],
    };
    assert!(verify(&build(Op::WriteThrough { owner: 1, loan: 10 })).is_ok());
    assert!(verify(&build(Op::Read { owner: 1 })).is_err());
    assert!(verify(&build(Op::Write { owner: 1 })).is_err());
}
