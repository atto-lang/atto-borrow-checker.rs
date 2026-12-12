//! DropIfOwned: the canonical conditional release a backend lowers to a
//! one-bit runtime drop flag (STATIC_WITH_FLAGS: deterministic, zero-GC).
//! Motivating case: atto-source.rs releasing a loop-local owner that the
//! body consumed on only some paths (`needs drop-if-owned` before this op).

use atto_borrow_checker::drop_plan_v1::{plan, MemoryStrategy};
use atto_borrow_checker::wire_v1::{decode_op, encode_op, WireOp};
use atto_borrow_checker::{hybrid_v1, verify, Block, BorrowKind, Op, Program, Traits};

fn init(owner: u32) -> Op {
    Op::Init {
        owner,
        traits: Traits {
            is_copy: false,
            is_send: false,
        },
    }
}

fn block(id: u32, operations: Vec<Op>, successors: Vec<u32>) -> Block {
    Block {
        id,
        operations,
        successors,
    }
}

/// `while c { let x = new(); if c2 { consume(x) } else { read(x) } }`
/// with `release` as the loop-body scope-end operation on owner 10.
fn loop_with_conditional_consume(release: Vec<Op>) -> Program {
    Program {
        entry: 0,
        blocks: vec![
            block(0, vec![], vec![1]),
            block(1, vec![], vec![2, 5]),
            block(2, vec![init(10)], vec![3, 4]),
            block(3, vec![Op::Drop { owner: 10 }], vec![6]),
            block(4, vec![Op::Read { owner: 10 }], vec![6]),
            block(6, release, vec![1]),
            block(5, vec![Op::Return], vec![]),
        ],
    }
}

#[test]
fn loop_local_conditionally_consumed_is_released_by_a_drop_flag() {
    let program = loop_with_conditional_consume(vec![Op::DropIfOwned { owner: 10 }]);
    assert_eq!(hybrid_v1::check(&program), Some(Ok(())));
    let p = plan(&program).unwrap();
    assert_eq!(p.strategy, MemoryStrategy::StaticWithFlags);
    assert_eq!(p.flagged_owners.iter().copied().collect::<Vec<_>>(), [10]);
    assert!(p.exit_drops[&5].is_empty(), "nothing leaks out of the loop");
}

#[test]
fn without_drop_if_owned_the_next_iteration_cannot_reinitialize() {
    // Neither an unconditional Drop (use after move on arm 3) nor nothing
    // (MAY-owned at the back edge) is provable: this is the gap the op closes.
    let unconditional = loop_with_conditional_consume(vec![Op::Drop { owner: 10 }]);
    assert!(matches!(hybrid_v1::check(&unconditional), Some(Err(_))));
    let nothing = loop_with_conditional_consume(vec![]);
    assert!(matches!(hybrid_v1::check(&nothing), Some(Err(_))));
}

#[test]
fn straight_line_drop_if_owned_is_exact_and_static() {
    for ops in [
        vec![init(1), Op::DropIfOwned { owner: 1 }, Op::Return],
        vec![
            init(1),
            Op::Drop { owner: 1 },
            Op::DropIfOwned { owner: 1 },
            Op::Return,
        ],
    ] {
        let program = Program {
            entry: 0,
            blocks: vec![block(0, ops, vec![])],
        };
        verify(&program).unwrap();
        let p = plan(&program).unwrap();
        assert_eq!(p.strategy, MemoryStrategy::Static);
        assert!(p.exit_drops[&0].is_empty());
    }
}

#[test]
fn drop_if_owned_fails_closed() {
    let unknown = Program {
        entry: 0,
        blocks: vec![block(
            0,
            vec![Op::DropIfOwned { owner: 7 }, Op::Return],
            vec![],
        )],
    };
    assert_eq!(
        verify(&unknown).unwrap_err().code,
        "E_USE_AFTER_MOVE_OR_DROP"
    );
    let borrowed = Program {
        entry: 0,
        blocks: vec![block(
            0,
            vec![
                init(1),
                Op::Borrow {
                    owner: 1,
                    loan: 1,
                    kind: BorrowKind::Shared,
                },
                Op::DropIfOwned { owner: 1 },
                Op::Return,
            ],
            vec![],
        )],
    };
    assert_eq!(verify(&borrowed).unwrap_err().code, "E_BORROW_CONFLICT");
    // Use after a drop-if-owned is a use after drop on every path.
    let after = Program {
        entry: 0,
        blocks: vec![block(
            0,
            vec![
                init(1),
                Op::DropIfOwned { owner: 1 },
                Op::Read { owner: 1 },
                Op::Return,
            ],
            vec![],
        )],
    };
    assert_eq!(verify(&after).unwrap_err().code, "E_USE_AFTER_MOVE_OR_DROP");
}

#[test]
fn wire_round_trip() {
    let op = Op::DropIfOwned { owner: 42 };
    match decode_op(&encode_op(&op), "$").unwrap() {
        WireOp::Op(decoded) => assert_eq!(decoded, op),
        other => panic!("unexpected {other:?}"),
    }
}
