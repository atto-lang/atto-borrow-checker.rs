use atto_borrow_checker::channel_send_v1::{SnapshotEscrow, SnapshotKind, TakeEscrow};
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

fn snapshot(kind: SnapshotKind) -> SnapshotEscrow {
    SnapshotEscrow::new(1, 2, 3, kind).unwrap()
}

#[test]
fn default_copy_send_keeps_source_live_during_and_after_admission() {
    let plan = snapshot(SnapshotKind::ValueCopy);
    let mut ops = vec![init(true, true)];
    ops.extend(plan.prepare());
    ops.extend([
        Op::Read { owner: 1 },
        Op::Suspend,
        plan.commit(),
        Op::Read { owner: 1 },
        Op::Return,
    ]);
    assert_eq!(check(ops).unwrap().cleanup_by_exit[&0], vec![1]);
}

#[test]
fn default_copy_requires_copy_and_send_witnesses() {
    for (copy, send, expected) in [
        (false, true, "E_COPY_PROOF_REQUIRED"),
        (true, false, "E_ACTOR_SEND_PROOF_REQUIRED"),
    ] {
        let mut ops = vec![init(copy, send)];
        ops.extend(snapshot(SnapshotKind::ValueCopy).prepare());
        ops.push(Op::Return);
        assert_eq!(check(ops).unwrap_err().code, expected);
    }
}

#[test]
fn snapshot_recovery_preserves_both_source_and_returned_copy() {
    let plan = snapshot(SnapshotKind::ValueCopy);
    let mut ops = vec![init(true, true)];
    ops.extend(plan.prepare());
    ops.extend(plan.recover(4).unwrap());
    ops.extend([Op::Read { owner: 1 }, Op::Read { owner: 4 }, Op::Return]);
    assert_eq!(check(ops).unwrap().cleanup_by_exit[&0], vec![4, 1]);
}

#[test]
fn failed_snapshot_discard_does_not_drop_source() {
    let plan = snapshot(SnapshotKind::ValueCopy);
    let mut ops = vec![init(true, true)];
    ops.extend(plan.prepare());
    ops.extend(plan.discard());
    ops.extend([Op::Read { owner: 1 }, Op::Return]);
    assert_eq!(check(ops).unwrap().cleanup_by_exit[&0], vec![1]);
}

#[test]
fn deep_copy_requires_proof_and_retains_noncopy_source() {
    assert_eq!(
        SnapshotEscrow::new(
            1,
            2,
            3,
            SnapshotKind::DeepCopy {
                graph_proven: false
            }
        ),
        Err("E_DEEP_COPY_PROOF_REQUIRED")
    );
    let plan = snapshot(SnapshotKind::DeepCopy { graph_proven: true });
    let mut ops = vec![init(false, true)];
    ops.extend(plan.prepare());
    ops.extend([plan.commit(), Op::Read { owner: 1 }, Op::Return]);
    assert_eq!(check(ops).unwrap().cleanup_by_exit[&0], vec![1]);
}

#[test]
fn snapshot_does_not_bypass_exclusive_loan() {
    for kind in [
        SnapshotKind::ValueCopy,
        SnapshotKind::DeepCopy { graph_proven: true },
    ] {
        let mut ops = vec![
            init(true, true),
            Op::Borrow {
                owner: 1,
                loan: 9,
                kind: BorrowKind::Mutable,
            },
        ];
        ops.extend(snapshot(kind).prepare());
        ops.push(Op::Return);
        assert_eq!(check(ops).unwrap_err().code, "E_BORROW_CONFLICT");
    }
}

#[test]
fn snapshot_cannot_be_released_after_commit_or_twice() {
    let plan = snapshot(SnapshotKind::ValueCopy);
    for first in [vec![plan.commit()], plan.discard().to_vec()] {
        let mut ops = vec![init(true, true)];
        ops.extend(plan.prepare());
        ops.extend(first);
        ops.extend(plan.discard());
        ops.push(Op::Return);
        assert_eq!(check(ops).unwrap_err().code, "E_UNKNOWN_ACTOR_SEND_TICKET");
    }
}

#[test]
fn forward_take_prepares_before_endpoint_failure_without_registering() {
    let plan = plan();
    let ops = vec![
        init(false, true),
        plan.prepare_payload(),
        plan.discard_unregistered(),
        Op::Return,
    ];
    assert!(check(ops.clone()).unwrap().cleanup_by_exit[&0].is_empty());
    let mut invalid = ops;
    invalid.pop();
    invalid.extend([Op::Read { owner: 1 }, Op::Return]);
    assert_eq!(check(invalid).unwrap_err().code, "E_USE_AFTER_MOVE_OR_DROP");
}

#[test]
fn forward_copy_endpoint_failure_releases_only_snapshot() {
    let plan = snapshot(SnapshotKind::ValueCopy);
    let ops = vec![
        init(true, true),
        plan.prepare_payload(),
        plan.discard_unregistered(),
        Op::Read { owner: 1 },
        Op::Return,
    ];
    assert_eq!(check(ops).unwrap().cleanup_by_exit[&0], vec![1]);
}

#[test]
fn register_before_preparation_is_rejected() {
    let plan = plan();
    let ops = vec![init(false, true), plan.register(), Op::Return];
    assert_eq!(check(ops).unwrap_err().code, "E_USE_AFTER_MOVE_OR_DROP");
}

#[test]
fn unregistered_cleanup_cannot_dispose_pending_snapshot() {
    let plan = snapshot(SnapshotKind::ValueCopy);
    let ops = vec![
        init(true, true),
        plan.prepare_payload(),
        plan.register(),
        plan.discard_unregistered(),
        Op::Return,
    ];
    assert_eq!(check(ops).unwrap_err().code, "E_ACTOR_SEND_PENDING");
}

#[test]
fn split_snapshot_preparation_and_registration_preserve_source() {
    let plan = snapshot(SnapshotKind::ValueCopy);
    let ops = vec![
        init(true, true),
        plan.prepare_payload(),
        Op::Read { owner: 1 },
        plan.register(),
        Op::Suspend,
        plan.commit(),
        Op::Read { owner: 1 },
        Op::Return,
    ];
    assert_eq!(check(ops).unwrap().cleanup_by_exit[&0], vec![1]);
}

#[test]
fn take_discard_settles_without_resurrecting_source() {
    let plan = plan();
    let mut ops = vec![init(false, true)];
    ops.extend(plan.prepare());
    ops.extend(plan.discard());
    let mut valid = ops.clone();
    valid.push(Op::Return);
    assert!(check(valid).unwrap().cleanup_by_exit[&0].is_empty());
    ops.extend([Op::Read { owner: 1 }, Op::Return]);
    assert_eq!(check(ops).unwrap_err().code, "E_USE_AFTER_MOVE_OR_DROP");
}

#[test]
fn checked_settlement_rejects_swapped_pending_owner_and_ticket() {
    let first = plan();
    let second = TakeEscrow::new(4, 5, 6).unwrap();
    let mut entry = vec![
        init(false, true),
        Op::Init {
            owner: 4,
            traits: Traits {
                is_copy: false,
                is_send: true,
            },
        },
    ];
    entry.extend(first.prepare());
    entry.extend(second.prepare());
    for operation in [
        Op::ActorSendCommitOwned {
            owner: 2,
            ticket: 6,
        },
        Op::ActorSendAbortOwned {
            owner: 5,
            ticket: 3,
        },
        Op::ActorSendCommitOwned {
            owner: 1,
            ticket: 3,
        },
        Op::ActorSendAbortOwned {
            owner: 0,
            ticket: 6,
        },
    ] {
        let mut ops = entry.clone();
        ops.extend([operation, Op::Return]);
        assert_eq!(
            check(ops).unwrap_err().code,
            "E_CHANNEL_SEND_OWNER_MISMATCH"
        );
    }
    entry.push(first.commit());
    entry.extend(second.recover(7).unwrap());
    entry.extend([Op::Read { owner: 7 }, Op::Return]);
    assert_eq!(check(entry).unwrap().cleanup_by_exit[&0], vec![7]);
}

#[test]
fn checked_settlement_never_uses_an_unregistered_ticket() {
    let plan = plan();
    for operation in [plan.commit(), plan.discard()[0].clone()] {
        let ops = vec![
            init(false, true),
            plan.prepare_payload(),
            operation,
            Op::Return,
        ];
        assert_eq!(check(ops).unwrap_err().code, "E_UNKNOWN_ACTOR_SEND_TICKET");
    }
}

#[test]
fn strict_profile_rejects_legacy_settlement_and_direct_send() {
    use atto_borrow_checker::verify_paired_sends_v1;
    for op in [
        Op::ActorSendCommit { ticket: 3 },
        Op::ActorSendAbort { ticket: 3 },
        Op::ActorSendMove { owner: 2 },
        Op::ActorSendCopy { owner: 2 },
    ] {
        let mut operations = vec![init(true, true)];
        operations.extend(plan().prepare());
        operations.extend([op, Op::Return]);
        let program = Program {
            entry: 0,
            blocks: vec![Block {
                id: 0,
                operations,
                successors: vec![],
            }],
        };
        assert_eq!(
            verify_paired_sends_v1(&program).unwrap_err().code,
            "E_CHANNEL_SEND_PAIRED_REQUIRED"
        );
    }
}

#[test]
fn strict_profile_accepts_checked_commit_and_recovery_cfg() {
    use atto_borrow_checker::verify_paired_sends_v1;
    let mut entry = vec![init(false, true)];
    entry.extend(plan().prepare());
    let mut recovery = plan().recover(4).unwrap().to_vec();
    recovery.push(Op::Return);
    let program = Program {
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
    };
    let proof = verify_paired_sends_v1(&program).unwrap();
    assert!(proof.cleanup_by_exit[&1].is_empty());
    assert_eq!(proof.cleanup_by_exit[&2], vec![4]);
    assert_eq!(proof, verify(&program).unwrap());
}

#[test]
fn legacy_ticket_only_profile_remains_compatible() {
    use atto_borrow_checker::verify_paired_sends_v1;
    let mut operations = vec![init(false, true)];
    operations.extend(plan().prepare());
    operations.extend([Op::ActorSendCommit { ticket: 3 }, Op::Return]);
    let program = Program {
        entry: 0,
        blocks: vec![Block {
            id: 0,
            operations,
            successors: vec![],
        }],
    };
    assert!(verify(&program).is_ok());
    assert_eq!(
        verify_paired_sends_v1(&program).unwrap_err().code,
        "E_CHANNEL_SEND_PAIRED_REQUIRED"
    );
}
