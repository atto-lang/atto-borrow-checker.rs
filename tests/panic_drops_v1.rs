//! Panic-site drops: what a backend must release when a function leaves
//! abnormally (panic, checked-arithmetic trap) at a given instruction, so
//! panic containment needs no tracing GC and leaks nothing.

use atto_borrow_checker::drop_plan_v1::{panic_drops, ExitDrop, PanicSite};
use atto_borrow_checker::{Block, BorrowKind, Op, Program, Traits};

fn init(owner: u32) -> Op {
    return init_with(owner, false);
}

fn init_with(owner: u32, is_copy: bool) -> Op {
    return Op::Init {
        owner,
        traits: Traits {
            is_copy,
            is_send: false,
        },
    };
}

fn block(id: u32, operations: Vec<Op>, successors: Vec<u32>) -> Block {
    return Block {
        id,
        operations,
        successors,
    };
}

fn at(block: u32, operation: usize) -> PanicSite {
    return PanicSite { block, operation };
}

fn owned(owner: u32) -> ExitDrop {
    return ExitDrop {
        owner,
        flagged: false,
    };
}

fn flagged(owner: u32) -> ExitDrop {
    return ExitDrop {
        owner,
        flagged: true,
    };
}

fn drops_at(program: &Program, site: PanicSite) -> Result<Vec<ExitDrop>, &'static str> {
    return panic_drops(program, &[site]).unwrap()[&site].clone();
}

#[test]
fn straight_line_sites_release_live_owners_in_lifo_order() {
    let program = Program {
        entry: 0,
        blocks: vec![block(
            0,
            vec![
                init(1),
                init(2),
                Op::Borrow {
                    owner: 1,
                    loan: 7,
                    kind: BorrowKind::Shared,
                },
                Op::EndBorrow { loan: 7 },
                Op::Drop { owner: 2 },
                Op::Drop { owner: 1 },
                Op::Return,
            ],
            vec![],
        )],
    };
    assert_eq!(drops_at(&program, at(0, 0)), Ok(vec![]));
    assert_eq!(drops_at(&program, at(0, 1)), Ok(vec![owned(1)]));
    // A live loan needs no action: the panic exit ends it.
    assert_eq!(drops_at(&program, at(0, 3)), Ok(vec![owned(2), owned(1)]));
    assert_eq!(drops_at(&program, at(0, 5)), Ok(vec![owned(1)]));
    assert_eq!(drops_at(&program, at(0, 7)), Ok(vec![]));
}

#[test]
fn moved_and_copy_owners_are_not_dropped() {
    let program = Program {
        entry: 0,
        blocks: vec![block(
            0,
            vec![
                init(1),
                init_with(3, true),
                Op::Move { from: 1, into: 2 },
                Op::Read { owner: 2 },
                Op::Drop { owner: 2 },
                Op::Return,
            ],
            vec![],
        )],
    };
    assert_eq!(drops_at(&program, at(0, 2)), Ok(vec![owned(1)]));
    assert_eq!(drops_at(&program, at(0, 3)), Ok(vec![owned(2)]));
}

#[test]
fn conditionally_consumed_owner_is_flag_guarded_after_the_join() {
    let program = Program {
        entry: 0,
        blocks: vec![
            block(0, vec![init(1)], vec![1, 2]),
            block(1, vec![Op::Drop { owner: 1 }], vec![3]),
            block(2, vec![Op::Read { owner: 1 }], vec![3]),
            block(
                3,
                vec![
                    init(4),
                    Op::DropIfOwned { owner: 1 },
                    Op::Drop { owner: 4 },
                    Op::Return,
                ],
                vec![],
            ),
        ],
    };
    assert_eq!(drops_at(&program, at(2, 0)), Ok(vec![owned(1)]));
    assert_eq!(drops_at(&program, at(1, 1)), Ok(vec![]));
    assert_eq!(drops_at(&program, at(3, 0)), Ok(vec![flagged(1)]));
    assert_eq!(drops_at(&program, at(3, 1)), Ok(vec![owned(4), flagged(1)]));
    assert_eq!(drops_at(&program, at(3, 2)), Ok(vec![owned(4)]));
}

#[test]
fn loop_body_sites_see_the_loop_fixpoint() {
    // let a = new(); while c { let x = new(); <site>; drop(x) }; drop(a)
    let program = Program {
        entry: 0,
        blocks: vec![
            block(0, vec![init(1)], vec![1]),
            block(1, vec![], vec![2, 3]),
            block(
                2,
                vec![init(10), Op::Read { owner: 10 }, Op::Drop { owner: 10 }],
                vec![1],
            ),
            block(3, vec![Op::Drop { owner: 1 }, Op::Return], vec![]),
        ],
    };
    assert_eq!(drops_at(&program, at(2, 1)), Ok(vec![owned(10), owned(1)]));
    assert_eq!(drops_at(&program, at(1, 0)), Ok(vec![owned(1)]));
}

#[test]
fn unknown_sites_fail_closed() {
    let program = Program {
        entry: 0,
        blocks: vec![block(
            0,
            vec![init(1), Op::Drop { owner: 1 }, Op::Return],
            vec![],
        )],
    };
    let sites = [at(0, 4), at(5, 0)];
    let result = panic_drops(&program, &sites).unwrap();
    for site in sites {
        assert_eq!(result[&site], Err("E_PANIC_SITE"), "{site:?}");
    }
}

#[test]
fn unsafe_graphs_get_no_panic_plan() {
    let program = Program {
        entry: 0,
        blocks: vec![block(
            0,
            vec![
                init(1),
                Op::Drop { owner: 1 },
                Op::Drop { owner: 1 },
                Op::Return,
            ],
            vec![],
        )],
    };
    assert!(panic_drops(&program, &[at(0, 1)]).is_err());
}

#[test]
fn path_dependent_acquisition_order_fails_closed() {
    let program = Program {
        entry: 0,
        blocks: vec![
            block(0, vec![], vec![1, 2]),
            block(1, vec![init(1), init(2)], vec![3]),
            block(2, vec![init(2), init(1)], vec![3]),
            block(
                3,
                vec![Op::Drop { owner: 1 }, Op::Drop { owner: 2 }, Op::Return],
                vec![],
            ),
        ],
    };
    let result = panic_drops(&program, &[at(3, 0), at(1, 2)]);
    match result {
        // Either the whole plan refuses, or the joined site does.
        Err(_) => {}
        Ok(map) => {
            assert_eq!(map[&at(3, 0)], Err("E_DROP_ORDER_PATH_DEPENDENT"));
            assert_eq!(map[&at(1, 2)], Ok(vec![owned(2), owned(1)]));
        }
    }
}
