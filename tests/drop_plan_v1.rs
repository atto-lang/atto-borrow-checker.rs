//! Drop elaboration and memory strategy (zero-GC plan). Host model tests.

use atto_borrow_checker::conformance_v1::{
    decode_graph_corpus, memory_plan, verdict_for_graph_with, EngineMode, Verdict,
};
use atto_borrow_checker::drop_plan_v1::{plan, ExitDrop, MemoryStrategy};
use atto_borrow_checker::wire_v1::parse_json;
use atto_borrow_checker::{verify, Block, Op, Program, Traits};

fn init(owner: u32, copy: bool, send: bool) -> Op {
    return Op::Init {
        owner,
        traits: Traits {
            is_copy: copy,
            is_send: send,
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

fn straight(ops: Vec<Op>) -> Program {
    return Program {
        entry: 0,
        blocks: vec![block(0, ops, vec![])],
    };
}

fn drops(owners: &[(u32, bool)]) -> Vec<ExitDrop> {
    return owners
        .iter()
        .map(|&(owner, flagged)| ExitDrop { owner, flagged })
        .collect();
}

#[test]
fn straight_line_owners_drop_statically_in_reverse_order_and_copies_never() {
    let p = plan(&straight(vec![
        init(1, false, false),
        init(2, true, false),
        init(3, false, false),
        Op::Return,
    ]))
    .unwrap();
    assert_eq!(p.strategy, MemoryStrategy::Static);
    assert_eq!(p.exit_drops[&0], drops(&[(3, false), (1, false)]));
}

#[test]
fn a_moved_owner_is_dropped_by_its_destination_only() {
    let p = plan(&straight(vec![
        init(1, false, false),
        Op::Move { from: 1, into: 2 },
        Op::Return,
    ]))
    .unwrap();
    assert_eq!(p.exit_drops[&0], drops(&[(2, false)]));
}

#[test]
fn conditional_moves_need_drop_flags() {
    // Arm 1 moves 1 into 2; arm 2 keeps 1. At the join both are MAY-owned.
    let program = Program {
        entry: 0,
        blocks: vec![
            block(0, vec![init(1, false, false)], vec![1, 2]),
            block(1, vec![Op::Move { from: 1, into: 2 }], vec![3]),
            block(2, vec![Op::Read { owner: 1 }], vec![3]),
            block(3, vec![Op::Return], vec![]),
        ],
    };
    let p = plan(&program).unwrap();
    assert_eq!(p.strategy, MemoryStrategy::StaticWithFlags);
    assert_eq!(p.exit_drops[&3], drops(&[(2, true), (1, true)]));
    assert_eq!(p.flagged_owners.iter().copied().collect::<Vec<_>>(), [1, 2]);
}

#[test]
fn returning_arms_get_their_own_exact_static_drops() {
    let program = Program {
        entry: 0,
        blocks: vec![
            block(0, vec![init(1, false, false)], vec![1, 2]),
            block(1, vec![Op::Move { from: 1, into: 2 }, Op::Return], vec![]),
            block(2, vec![Op::Return], vec![]),
        ],
    };
    let p = plan(&program).unwrap();
    assert_eq!(p.strategy, MemoryStrategy::Static);
    assert_eq!(p.exit_drops[&1], drops(&[(2, false)]));
    assert_eq!(p.exit_drops[&2], drops(&[(1, false)]));
}

#[test]
fn loop_local_owners_released_per_iteration_leave_only_outer_drops() {
    let program = Program {
        entry: 0,
        blocks: vec![
            block(0, vec![init(1, false, false)], vec![1]),
            block(
                1,
                vec![
                    init(2, false, false),
                    Op::Read { owner: 2 },
                    Op::Drop { owner: 2 },
                ],
                vec![1, 2],
            ),
            block(2, vec![Op::Return], vec![]),
        ],
    };
    let p = plan(&program).unwrap();
    assert_eq!(p.strategy, MemoryStrategy::Static);
    assert_eq!(p.exit_drops[&2], drops(&[(1, false)]));
}

#[test]
fn actor_and_task_transfers_are_released_by_the_receiver() {
    let p = plan(&straight(vec![
        init(1, false, true),
        init(2, false, true),
        Op::ActorSendMove { owner: 1 },
        Op::TaskCaptureMove { owner: 2 },
        Op::Return,
    ]))
    .unwrap();
    assert!(p.exit_drops[&0].is_empty());
    assert_eq!(p.transferred.iter().copied().collect::<Vec<_>>(), [1, 2]);
    assert_eq!(p.strategy, MemoryStrategy::Static);
}

#[test]
fn mailbox_escrow_returns_on_abort_and_transfers_on_commit() {
    let aborted = plan(&straight(vec![
        init(1, false, true),
        Op::ActorSendPrepare {
            owner: 1,
            ticket: 7,
        },
        Op::ActorSendAbort { ticket: 7 },
        Op::Return,
    ]))
    .unwrap();
    assert_eq!(aborted.exit_drops[&0], drops(&[(1, false)]));
    let committed = plan(&straight(vec![
        init(1, false, true),
        Op::ActorSendPrepare {
            owner: 1,
            ticket: 7,
        },
        Op::ActorSendCommit { ticket: 7 },
        Op::Return,
    ]))
    .unwrap();
    assert!(committed.exit_drops[&0].is_empty());
    assert!(committed.transferred.contains(&1));
}

#[test]
fn shared_regions_are_region_managed_not_garbage_collected() {
    let p = plan(&straight(vec![
        init(1, false, true),
        Op::PublishFrozen {
            owner: 1,
            region: 3,
            sync_proven: true,
        },
        Op::Return,
    ]))
    .unwrap();
    assert_eq!(p.strategy, MemoryStrategy::RegionManaged);
    assert!(p.shared_regions.contains(&3));
    assert!(p.exit_drops[&0].is_empty());
}

#[test]
fn malformed_graphs_fail_closed() {
    let bad = Program {
        entry: 9,
        blocks: vec![block(0, vec![Op::Return], vec![])],
    };
    assert_eq!(plan(&bad), Err("E_CFG_ENTRY"));
    let edge = Program {
        entry: 0,
        blocks: vec![block(0, vec![], vec![5])],
    };
    assert_eq!(plan(&edge), Err("E_CFG_EDGE"));
}

const V0_CORPUS: &str = include_str!("../conformance/graph-cases-v1.json");
const HYBRID_CORPUS: &str = include_str!("../conformance/graph-cases-hybrid-v1.json");

#[test]
fn plan_matches_v0_cleanup_proposal_on_every_v0_accepted_graph() {
    // Two independent implementations: V0's straight-line cleanup_by_exit and
    // this MAY/MUST elaboration. On graphs V0 accepts they must agree exactly
    // (after removing Copy owners, which hold no heap storage), unflagged.
    let corpus = decode_graph_corpus(&parse_json(V0_CORPUS).unwrap()).unwrap();
    let mut compared = 0;
    for case in &corpus.cases {
        let Ok(program) = case.graph.to_program() else {
            continue;
        };
        let Ok(proof) = verify(&program) else {
            continue;
        };
        let p = plan(&program).unwrap_or_else(|e| panic!("{}: plan failed {e}", case.id));
        // Compute the verified trait closure independently of traversal order.
        let mut copies = std::collections::BTreeSet::new();
        loop {
            let before = copies.len();
            for op in program.blocks.iter().flat_map(|b| b.operations.iter()) {
                match op {
                    Op::Init { owner, traits } if traits.is_copy => {
                        copies.insert(*owner);
                    }
                    Op::Move { from, into }
                    | Op::Copy { from, into }
                    | Op::DeepCopy { from, into, .. }
                    | Op::Freeze { from, into, .. }
                    | Op::CopyThrough {
                        owner: from, into, ..
                    } if copies.contains(from) => {
                        copies.insert(*into);
                    }
                    _ => {}
                }
            }
            if copies.len() == before {
                break;
            }
        }
        for (exit, owners) in &proof.cleanup_by_exit {
            let expected: Vec<ExitDrop> = owners
                .iter()
                .filter(|o| !copies.contains(o))
                .map(|&owner| ExitDrop {
                    owner,
                    flagged: false,
                })
                .collect();
            assert_eq!(
                p.exit_drops.get(exit),
                Some(&expected),
                "{} exit {exit}",
                case.id
            );
        }
        compared += 1;
    }
    assert!(
        compared >= 15,
        "too few V0-accepted cases compared: {compared}"
    );
}

#[test]
fn every_hybrid_accepted_case_has_a_memory_plan() {
    for text in [V0_CORPUS, HYBRID_CORPUS] {
        let corpus = decode_graph_corpus(&parse_json(text).unwrap()).unwrap();
        for case in &corpus.cases {
            let (verdict, _) = verdict_for_graph_with(&case.graph, EngineMode::Hybrid);
            if let (Verdict::Accept(_), Ok(program)) = (&verdict, case.graph.to_program()) {
                assert!(
                    memory_plan(&verdict, &program).is_some(),
                    "{}: accepted but no memory plan",
                    case.id
                );
            } else if let Ok(program) = case.graph.to_program() {
                assert!(memory_plan(&verdict, &program).is_none(), "{}", case.id);
            }
        }
    }
}

#[test]
fn detached_copy_through_a_loan_inherits_copy_traits() {
    let program = straight(vec![
        init(1, true, true),
        Op::Borrow {
            owner: 1,
            loan: 1,
            kind: atto_borrow_checker::BorrowKind::Shared,
        },
        Op::CopyThrough {
            owner: 1,
            loan: 1,
            into: 2,
            detached_proven: true,
        },
        Op::EndBorrow { loan: 1 },
        Op::Move { from: 2, into: 3 },
        Op::Return,
    ]);
    verify(&program).unwrap();
    let p = plan(&program).unwrap();
    assert_eq!(p.strategy, MemoryStrategy::Static);
    assert!(p.exit_drops[&0].is_empty());
}

#[test]
fn deep_copy_retains_source_traits_and_noncopy_cleanup() {
    let program = straight(vec![
        init(1, true, true),
        init(2, false, false),
        Op::DeepCopy {
            from: 1,
            into: 3,
            graph_proven: true,
        },
        Op::DeepCopy {
            from: 2,
            into: 4,
            graph_proven: true,
        },
        Op::Move { from: 3, into: 5 },
        Op::Return,
    ]);
    verify(&program).unwrap();
    let p = plan(&program).unwrap();
    assert_eq!(p.exit_drops[&0], drops(&[(4, false), (2, false)]));
}

#[test]
fn move_preserves_original_resource_acquisition_order() {
    let program = straight(vec![
        init(1, false, false),
        init(2, false, false),
        Op::Move { from: 1, into: 3 },
        Op::Return,
    ]);
    assert_eq!(verify(&program).unwrap().cleanup_by_exit[&0], [2, 3]);
    assert_eq!(
        plan(&program).unwrap().exit_drops[&0],
        drops(&[(2, false), (3, false)])
    );
}

#[test]
fn uneven_branch_lengths_do_not_reverse_acquisition_precedence() {
    let mut program = Program {
        entry: 0,
        blocks: vec![
            block(0, vec![], vec![1, 2]),
            block(1, vec![], vec![4]),
            block(2, vec![], vec![3]),
            block(3, vec![init(1, false, false)], vec![4]),
            block(4, vec![init(2, false, false)], vec![5]),
            block(5, vec![Op::Return], vec![]),
        ],
    };
    assert!(matches!(
        atto_borrow_checker::hybrid_v1::check(&program),
        Some(Ok(()))
    ));
    let expected = plan(&program).unwrap();
    assert_eq!(expected.exit_drops[&5], drops(&[(2, false), (1, true)]));
    program.blocks.reverse();
    for b in &mut program.blocks {
        b.successors.reverse();
    }
    assert_eq!(plan(&program).unwrap(), expected);
}

#[test]
fn loop_reacquisition_has_correct_order_after_move() {
    let program = Program {
        entry: 0,
        blocks: vec![
            block(0, vec![init(1, false, false)], vec![1]),
            block(
                1,
                vec![init(2, false, false), Op::Drop { owner: 2 }],
                vec![1, 2],
            ),
            block(
                2,
                vec![
                    init(3, false, false),
                    Op::Move { from: 1, into: 4 },
                    Op::Return,
                ],
                vec![],
            ),
        ],
    };
    assert!(matches!(
        atto_borrow_checker::hybrid_v1::check(&program),
        Some(Ok(()))
    ));
    assert_eq!(
        plan(&program).unwrap().exit_drops[&2],
        drops(&[(3, false), (4, false)])
    );
}

#[test]
fn escrow_abort_preserves_original_acquisition_order() {
    let program = straight(vec![
        init(1, false, true),
        Op::ActorSendPrepare {
            owner: 1,
            ticket: 7,
        },
        init(2, false, false),
        Op::ActorSendAbort { ticket: 7 },
        Op::Return,
    ]);
    assert_eq!(verify(&program).unwrap().cleanup_by_exit[&0], [2, 1]);
    assert_eq!(
        plan(&program).unwrap().exit_drops[&0],
        drops(&[(2, false), (1, false)])
    );
}

#[test]
fn detached_copy_destinations_are_unique_across_disjoint_exit_paths() {
    let copy = Op::CopyThrough {
        owner: 1,
        loan: 1,
        into: 2,
        detached_proven: true,
    };
    let graph = |right: Op| Program {
        entry: 0,
        blocks: vec![
            block(
                0,
                vec![
                    init(1, true, true),
                    Op::Borrow {
                        owner: 1,
                        loan: 1,
                        kind: atto_borrow_checker::BorrowKind::Shared,
                    },
                ],
                vec![1, 2],
            ),
            block(
                1,
                vec![copy.clone(), Op::EndBorrow { loan: 1 }, Op::Return],
                vec![],
            ),
            block(
                2,
                vec![right, Op::EndBorrow { loan: 1 }, Op::Return],
                vec![],
            ),
        ],
    };
    // The two alternatives never execute together, but the canonical MIR
    // contract requires unique lexical destination definitions, not merely
    // path-local freshness. Cross-operation reuse is forbidden as well.
    for right in [copy.clone(), init(2, false, false)] {
        let error = verify(&graph(right)).unwrap_err();
        assert_eq!(error.code, "E_OWNER_DEF_REUSED");
    }
    let positive = graph(Op::CopyThrough {
        owner: 1,
        loan: 1,
        into: 3,
        detached_proven: true,
    });
    verify(&positive).unwrap();
}

#[test]
fn detached_copy_cannot_mint_zero_owner_identity() {
    let program = straight(vec![
        init(1, true, true),
        Op::Borrow {
            owner: 1,
            loan: 1,
            kind: atto_borrow_checker::BorrowKind::Shared,
        },
        Op::CopyThrough {
            owner: 1,
            loan: 1,
            into: 0,
            detached_proven: true,
        },
        Op::EndBorrow { loan: 1 },
        Op::Return,
    ]);
    assert_eq!(verify(&program).unwrap_err().code, "E_OWNER_ID_ZERO");
}
