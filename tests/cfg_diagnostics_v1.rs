//! Structural CFG validation and diagnostic positions for multi-block
//! programs: entry/duplicate/edge/cycle/join/exit shape checks, the CFG
//! budget, and the block+operation position reported on every diagnostic.

use atto_borrow_checker::{verify, verify_with_shadow_v0, Block, Op, Program, Traits};

fn traits() -> Traits {
    Traits {
        is_copy: false,
        is_send: false,
    }
}

fn own(owner: u32) -> Op {
    Op::Init {
        owner,
        traits: traits(),
    }
}

fn read(owner: u32) -> Op {
    Op::Read { owner }
}

fn block(id: u32, operations: Vec<Op>, successors: Vec<u32>) -> Block {
    Block {
        id,
        operations,
        successors,
    }
}

fn run(program: &Program) -> Result<atto_borrow_checker::Proof, atto_borrow_checker::Diagnostic> {
    verify(program)
}

fn code(program: &Program) -> &'static str {
    run(program).unwrap_err().code
}

#[test]
fn empty_block_list_is_a_cfg_budget_rejection() {
    let program = Program {
        entry: 0,
        blocks: vec![],
    };
    assert_eq!(code(&program), "E_CFG_BUDGET");
}

#[test]
fn over_budget_block_count_is_rejected() {
    let blocks = (0..4097u32).map(|id| block(id, vec![], vec![])).collect();
    let program = Program { entry: 0, blocks };
    assert_eq!(code(&program), "E_CFG_BUDGET");
}

#[test]
fn missing_entry_block_is_rejected() {
    let program = Program {
        entry: 0,
        blocks: vec![block(1, vec![own(1), read(1), Op::Return], vec![])],
    };
    assert_eq!(code(&program), "E_CFG_ENTRY");
}

#[test]
fn duplicate_block_ids_are_rejected() {
    let program = Program {
        entry: 0,
        blocks: vec![
            block(0, vec![own(1), Op::Return], vec![]),
            block(0, vec![Op::Return], vec![]),
        ],
    };
    assert_eq!(code(&program), "E_CFG_DUPLICATE_BLOCK");
}

#[test]
fn unknown_successor_is_rejected() {
    let program = Program {
        entry: 0,
        blocks: vec![block(0, vec![Op::Return], vec![7])],
    };
    assert_eq!(code(&program), "E_CFG_EDGE");
}

#[test]
fn repeated_successor_is_rejected() {
    let program = Program {
        entry: 0,
        blocks: vec![
            block(0, vec![Op::Return], vec![1, 1]),
            block(1, vec![Op::Return], vec![]),
        ],
    };
    assert_eq!(code(&program), "E_CFG_EDGE");
}

#[test]
fn cycle_without_an_entry_freeze_point_is_unproven() {
    let program = Program {
        entry: 0,
        blocks: vec![block(0, vec![], vec![1]), block(1, vec![], vec![0])],
    };
    assert_eq!(code(&program), "E_CFG_CYCLE_UNPROVEN");
}

#[test]
fn terminal_block_without_return_is_an_implicit_exit() {
    let program = Program {
        entry: 0,
        blocks: vec![block(0, vec![own(1), read(1)], vec![])],
    };
    assert_eq!(code(&program), "E_IMPLICIT_EXIT");
}

#[test]
fn return_inside_a_block_with_successors_is_rejected() {
    let program = Program {
        entry: 0,
        blocks: vec![
            block(0, vec![Op::Return], vec![1]),
            block(1, vec![Op::Return], vec![]),
        ],
    };
    assert_eq!(code(&program), "E_RETURN_WITH_SUCCESSOR");
}

#[test]
fn divergent_paths_merging_with_different_state_are_join_unproven() {
    // Block 1 moves owner 1 into owner 2; block 2 leaves owner 1 live.
    // The merge into block 3 sees two different incoming states.
    let program = Program {
        entry: 0,
        blocks: vec![
            block(0, vec![own(1)], vec![1, 2]),
            block(1, vec![Op::Move { from: 1, into: 2 }], vec![3]),
            block(2, vec![read(1)], vec![3]),
            block(3, vec![Op::Return], vec![]),
        ],
    };
    assert_eq!(code(&program), "E_CFG_JOIN_UNPROVEN");
}

#[test]
fn diamond_with_identical_paths_passes_and_reports_exit_cleanup() {
    let program = Program {
        entry: 0,
        blocks: vec![
            block(0, vec![own(1)], vec![1, 2]),
            block(1, vec![read(1)], vec![3]),
            block(2, vec![read(1)], vec![3]),
            block(3, vec![Op::Return], vec![]),
        ],
    };
    let proof = run(&program).unwrap();
    // Only terminal blocks appear in the cleanup plan, in reverse
    // acquisition order.
    assert_eq!(
        proof.cleanup_by_exit.get(&3).map(Vec::as_slice),
        Some(&[1u32][..])
    );
    assert!(!proof.cleanup_by_exit.contains_key(&0));
}

#[test]
fn diagnostics_carry_the_failing_block_and_operation_position() {
    // Use-after-move fires in block 2, at its second operation.
    let program = Program {
        entry: 0,
        blocks: vec![
            block(0, vec![own(1)], vec![1]),
            block(1, vec![Op::Move { from: 1, into: 2 }, read(2)], vec![2]),
            block(2, vec![read(1), Op::Return], vec![]),
        ],
    };
    let diagnostic = run(&program).unwrap_err();
    assert_eq!(diagnostic.code, "E_USE_AFTER_MOVE_OR_DROP");
    assert_eq!(diagnostic.block, 2);
    assert_eq!(diagnostic.operation, 0);
}

#[test]
fn structural_diagnostics_point_at_the_entry_block() {
    // E_CFG_EDGE is structural and reported at (entry, 0), not inside the
    // offending block's operation stream.
    let program = Program {
        entry: 0,
        blocks: vec![block(0, vec![own(1), read(1)], vec![7])],
    };
    let diagnostic = run(&program).unwrap_err();
    assert_eq!(diagnostic.code, "E_CFG_EDGE");
    assert_eq!(diagnostic.block, 0);
    assert_eq!(diagnostic.operation, 0);
}

#[test]
fn shadow_events_carry_block_and_operation_positions() {
    let program = Program {
        entry: 0,
        blocks: vec![
            block(0, vec![own(1)], vec![1]),
            block(1, vec![read(1), Op::Return], vec![]),
        ],
    };
    let mut events = Vec::new();
    let proof = verify_with_shadow_v0(&program, &mut |event| {
        events.push(event);
        Ok(())
    })
    .unwrap();
    assert!(proof.cleanup_by_exit.contains_key(&1));
    assert_eq!(
        events,
        vec![
            atto_borrow_checker::ShadowEventV0 {
                block: 0,
                operation: 0,
                kind: "INIT",
                owner: Some(1),
            },
            atto_borrow_checker::ShadowEventV0 {
                block: 1,
                operation: 0,
                kind: "READ",
                owner: Some(1),
            },
            atto_borrow_checker::ShadowEventV0 {
                block: 1,
                operation: 1,
                kind: "RETURN",
                owner: None,
            },
        ]
    );
}

#[test]
fn failing_shadow_consumer_rejects_otherwise_proven_program() {
    let program = Program {
        entry: 0,
        blocks: vec![block(0, vec![own(1), read(1), Op::Return], vec![])],
    };
    let result = verify_with_shadow_v0(&program, &mut |_event| {
        Err(atto_borrow_checker::Diagnostic {
            code: "E_OBSERVER_REJECTED",
            block: 0,
            operation: 0,
        })
    });
    assert_eq!(result.unwrap_err().code, "E_OBSERVER_REJECTED");
}
