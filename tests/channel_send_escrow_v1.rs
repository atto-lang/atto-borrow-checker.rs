use atto_borrow_checker::channel_send_v1::TakeEscrow;
use atto_borrow_checker::{verify, Block, BorrowKind, Diagnostic, Op, Program, Proof, Traits};

fn init(copy: bool, send: bool) -> Op {
    Op::Init {
        owner: 1,
        traits: Traits {
            is_copy: copy,
            is_send: send,
        },
    }
}

fn check(operations: Vec<Op>) -> Result<Proof, Diagnostic> {
    verify(&Program {
        entry: 0,
        blocks: vec![Block {
            id: 0,
            operations,
            successors: vec![],
        }],
    })
}

fn plan() -> TakeEscrow {
    TakeEscrow::new(1, 2, 3).unwrap()
}

#[test]
fn commit_consumes_source_and_escrow() {
    let mut ops = vec![init(false, true)];
    ops.extend(plan().prepare());
    ops.extend([Op::Suspend, plan().commit(), Op::Return]);
    assert!(check(ops).unwrap().cleanup_by_exit[&0].is_empty());
}

#[test]
fn failure_recovers_into_new_binding_only() {
    let mut ops = vec![init(false, true)];
    ops.extend(plan().prepare());
    ops.extend(plan().recover(4).unwrap());
    let mut valid = ops.clone();
    valid.extend([Op::Read { owner: 4 }, Op::Return]);
    assert_eq!(check(valid).unwrap().cleanup_by_exit[&0], vec![4]);
    ops.extend([Op::Read { owner: 1 }, Op::Return]);
    assert_eq!(check(ops).unwrap_err().code, "E_USE_AFTER_MOVE_OR_DROP");
}

#[test]
fn pending_escrow_cannot_be_accessed_or_abandoned() {
    let mut ops = vec![init(false, true)];
    ops.extend(plan().prepare());
    let mut use_pending = ops.clone();
    use_pending.extend([Op::Read { owner: 2 }, Op::Return]);
    assert_eq!(check(use_pending).unwrap_err().code, "E_ACTOR_SEND_PENDING");
    ops.push(Op::Return);
    assert_eq!(check(ops).unwrap_err().code, "E_ACTOR_SEND_UNRESOLVED");
}

#[test]
fn borrowed_and_non_send_payloads_fail_closed() {
    let mut borrowed = vec![
        init(false, true),
        Op::Borrow {
            owner: 1,
            loan: 9,
            kind: BorrowKind::Shared,
        },
    ];
    borrowed.extend(plan().prepare());
    borrowed.push(Op::Return);
    assert_eq!(check(borrowed).unwrap_err().code, "E_BORROW_CONFLICT");
    let mut non_send = vec![init(false, false)];
    non_send.extend(plan().prepare());
    non_send.push(Op::Return);
    assert_eq!(
        check(non_send).unwrap_err().code,
        "E_ACTOR_SEND_PROOF_REQUIRED"
    );
}

#[test]
fn cannot_commit_twice_or_recover_after_commit() {
    let mut ops = vec![init(false, true)];
    ops.extend(plan().prepare());
    ops.push(plan().commit());
    let mut duplicate = ops.clone();
    duplicate.extend([plan().commit(), Op::Return]);
    assert_eq!(
        check(duplicate).unwrap_err().code,
        "E_UNKNOWN_ACTOR_SEND_TICKET"
    );
    ops.extend(plan().recover(4).unwrap());
    ops.push(Op::Return);
    assert_eq!(check(ops).unwrap_err().code, "E_UNKNOWN_ACTOR_SEND_TICKET");
}

#[test]
fn invalid_identity_rejected() {
    assert!(TakeEscrow::new(1, 1, 3).is_err());
    assert!(TakeEscrow::new(0, 2, 3).is_err());
    assert!(TakeEscrow::new(1, 2, 0).is_err());
    for id in [0, 1, 2] {
        assert!(plan().recover(id).is_err());
    }
}

#[test]
fn commit_and_recovery_are_distinct_cfg_exits() {
    let mut entry = vec![init(false, true)];
    entry.extend(plan().prepare());
    let mut recovery = plan().recover(4).unwrap().to_vec();
    recovery.push(Op::Return);
    let proof = verify(&Program {
        entry: 0,
        blocks: vec![
            Block {
                id: 0,
                operations: entry,
                successors: vec![1, 2],
            },
            Block {
                id: 1,
                operations: vec![plan().commit(), Op::Return],
                successors: vec![],
            },
            Block {
                id: 2,
                operations: recovery,
                successors: vec![],
            },
        ],
    })
    .unwrap();
    assert!(proof.cleanup_by_exit[&1].is_empty());
    assert_eq!(proof.cleanup_by_exit[&2], vec![4]);
}
