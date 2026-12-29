//! Additional CFG verifier tests over the restricted V0 API: linear
//! init/read/drop programs, shared-borrow conflicts, and use-after-move.
use atto_borrow_checker::{verify, Block, BorrowKind, Op, Program, Traits};

fn init(owner: u32, send: bool) -> Op {
    Op::Init {
        owner,
        traits: Traits {
            is_copy: false,
            is_send: send,
        },
    }
}
fn linear(ops: Vec<Op>) -> Program {
    Program {
        entry: 0,
        blocks: vec![Block {
            id: 0,
            operations: ops,
            successors: vec![],
        }],
    }
}

#[test]
fn init_read_drop_is_accepted_and_cleans_up() {
    let proof = verify(&linear(vec![
        init(1, false),
        Op::Read { owner: 1 },
        Op::Drop { owner: 1 },
        Op::Return,
    ]))
    .expect("init/read/drop must verify");
    assert!(proof.cleanup_by_exit.contains_key(&0));
}

#[test]
fn shared_borrow_then_read_through_is_accepted() {
    let proof = verify(&linear(vec![
        init(1, false),
        Op::Borrow {
            owner: 1,
            loan: 10,
            kind: BorrowKind::Shared,
        },
        Op::ReadThrough { owner: 1, loan: 10 },
        Op::EndBorrow { loan: 10 },
        Op::Drop { owner: 1 },
        Op::Return,
    ]))
    .expect("shared borrow with read-through must verify");
    assert!(proof.cleanup_by_exit.contains_key(&0));
}

#[test]
fn mutable_borrow_conflicts_with_shared_borrow() {
    let err = verify(&linear(vec![
        init(1, false),
        Op::Borrow {
            owner: 1,
            loan: 10,
            kind: BorrowKind::Shared,
        },
        Op::Borrow {
            owner: 1,
            loan: 11,
            kind: BorrowKind::Mutable,
        },
        Op::Return,
    ]))
    .expect_err("mutable borrow while a shared loan is live must be rejected");
    assert!(!err.code.is_empty());
    assert_eq!(err.block, 0);
}

#[test]
fn use_after_move_is_rejected() {
    assert!(
        verify(&linear(vec![
            init(1, false),
            Op::Move { from: 1, into: 2 },
            Op::Read { owner: 1 },
            Op::Return,
        ]))
        .is_err(),
        "reading a moved-from owner must be rejected"
    );
}

#[test]
fn empty_program_and_unknown_entry_are_rejected() {
    assert!(verify(&Program {
        entry: 0,
        blocks: vec![]
    })
    .is_err());
    assert!(verify(&Program {
        entry: 7,
        blocks: vec![Block {
            id: 0,
            operations: vec![Op::Return],
            successors: vec![]
        }],
    })
    .is_err());
}

#[test]
fn read_of_uninitialised_owner_is_rejected() {
    assert!(verify(&linear(vec![Op::Read { owner: 9 }, Op::Return])).is_err());
}
