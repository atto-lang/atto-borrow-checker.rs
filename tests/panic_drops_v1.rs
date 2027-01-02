//! Panic-site drops: what a backend must release when a function leaves
//! abnormally (panic, checked-arithmetic trap) at a given instruction, so
//! panic containment needs no tracing GC and leaks nothing.

use atto_borrow_checker::drop_plan_v1::{panic_drops, plan, ExitDrop, PanicSite};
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

/// A move does not change when the value was acquired.
#[test]
fn a_moved_owner_keeps_its_place_in_the_order() {
    let program = Program {
        entry: 0,
        blocks: vec![block(
            0,
            vec![init(1), init(2), Op::Move { from: 1, into: 3 }, Op::Return],
            vec![],
        )],
    };
    let expected = vec![owned(2), owned(3)];
    assert_eq!(plan(&program).unwrap().exit_drops[&0], expected);
    assert_eq!(drops_at(&program, at(0, 4)), Ok(expected));
}

/// The graph of issue 74: one way to block 4 acquires owner 1 first, and the other, shorter way is visited first.
#[test]
fn a_shorter_path_does_not_change_the_order_after_a_join() {
    for successors in [vec![1, 2], vec![2, 1]] {
        let program = Program {
            entry: 0,
            blocks: vec![
                block(0, vec![], successors),
                block(1, vec![], vec![4]),
                block(2, vec![], vec![3]),
                block(3, vec![init(1)], vec![4]),
                block(4, vec![init(2)], vec![5]),
                block(5, vec![Op::Return], vec![]),
            ],
        };
        let expected = vec![owned(2), flagged(1)];
        assert_eq!(plan(&program).unwrap().exit_drops[&5], expected);
        assert_eq!(drops_at(&program, at(5, 0)), Ok(expected));
    }
}

struct Random(u64);

impl Random {
    fn below(&mut self, limit: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        return (self.0 % limit as u64) as usize;
    }
}

/// A graph whose edges only go forward. Most are not ownership-safe and are left out.
fn random_program(random: &mut Random) -> Program {
    let count = 4 + random.below(4);
    let mut names = 0;
    let blocks = (0..count)
        .map(|id| {
            let mut operations = Vec::new();
            for _ in 0..random.below(4) {
                let known = 1 + random.below(names + 1) as u32;
                let fresh = names as u32 + 1;
                operations.push(match random.below(6) {
                    0..=2 => init(fresh),
                    3 => Op::Move {
                        from: known,
                        into: fresh,
                    },
                    4 => Op::Drop { owner: known },
                    _ => Op::DropIfOwned { owner: known },
                });
                names += usize::from(matches!(
                    operations.last(),
                    Some(Op::Init { .. } | Op::Move { .. })
                ));
            }
            let mut successors: Vec<u32> = Vec::new();
            if id + 1 == count {
                operations.push(Op::Return);
            } else {
                successors.push((id + 1 + random.below(count - id - 1)) as u32);
                let other = (id + 1 + random.below(count - id - 1)) as u32;
                if !successors.contains(&other) {
                    successors.push(other);
                }
            }
            block(id as u32, operations, successors)
        })
        .collect();
    return Program { entry: 0, blocks };
}

/// Every way from the entry to `site`, as the owners that are live there, oldest first.
fn histories(program: &Program, site: PanicSite) -> Vec<Vec<u32>> {
    let mut found = Vec::new();
    let mut open = vec![(0usize, Vec::<(usize, u32)>::new(), 0usize)];
    while let Some((at, mut live, mut clock)) = open.pop() {
        let block = &program.blocks[at];
        let here = block.id == site.block;
        let end = if here {
            site.operation
        } else {
            block.operations.len()
        };
        for op in &block.operations[..end] {
            clock += 1;
            match *op {
                Op::Init { owner, .. } => live.push((clock, owner)),
                Op::Move { from, into } => {
                    live.iter_mut()
                        .filter(|(_, o)| *o == from)
                        .for_each(|(_, o)| *o = into);
                }
                Op::Drop { owner } | Op::DropIfOwned { owner } => live.retain(|(_, o)| *o != owner),
                _ => {}
            }
        }
        if here {
            live.sort_unstable();
            found.push(live.into_iter().map(|(_, owner)| owner).collect());
        } else {
            open.extend(
                block
                    .successors
                    .iter()
                    .map(|&s| (s as usize, live.clone(), clock)),
            );
        }
    }
    return found;
}

fn fits(order: &[u32], histories: &[Vec<u32>]) -> bool {
    return histories.iter().all(|live| {
        let here = order.iter().filter(|owner| live.contains(owner));
        here.eq(live.iter().rev())
    });
}

/// Each owner is acquired in one place and no edge goes back, so one order always fits all paths.
#[test]
fn random_graphs_release_newest_first_on_every_path() {
    let mut random = Random(0x9E37_79B9_7F4A_7C15);
    let (mut planned, mut differ) = (0, 0);
    for _ in 0..20_000 {
        let program = random_program(&mut random);
        let sites: Vec<PanicSite> = program
            .blocks
            .iter()
            .flat_map(|block| (0..=block.operations.len()).map(|operation| at(block.id, operation)))
            .collect();
        let Ok(results) = panic_drops(&program, &sites) else {
            continue;
        };
        for (site, result) in results {
            let histories = histories(&program, site);
            if histories.is_empty() {
                assert_eq!(result, Err("E_PANIC_SITE"), "{program:?} {site:?}");
                continue;
            }
            let drops = result.unwrap_or_else(|code| panic!("{code}: {program:?} {site:?}"));
            let order: Vec<u32> = drops.iter().map(|drop| drop.owner).collect();
            assert!(fits(&order, &histories), "{program:?} {site:?} {drops:?}");
            for drop in &drops {
                let paths = histories.iter().filter(|live| live.contains(&drop.owner));
                let paths = paths.count();
                assert!(paths > 0, "{program:?} {site:?} {drops:?}");
                assert_eq!(
                    drop.flagged,
                    paths < histories.len(),
                    "{program:?} {site:?}"
                );
            }
            planned += 1;
            differ += usize::from(drops.len() > 1 && histories.iter().any(|h| *h != histories[0]));
        }
    }
    assert!(planned > 5_000 && differ > 1_000, "{planned} {differ}");
}
