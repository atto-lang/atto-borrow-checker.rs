use atto_borrow_checker::reference_capability_mir_v1::{
    self as cap, Block, Capability, Effect, Function, Instruction, Op, Producer,
};

fn make(ops: Vec<Op>) -> Function {
    let instructions: Vec<_> = ops
        .into_iter()
        .enumerate()
        .map(|(i, operation)| Instruction {
            instruction_id: i as u64 + 1,
            source_node_id: i as u64 + 100,
            effect: cap::expected_effect(&operation),
            operation,
        })
        .collect();
    let expected_instruction_ids = instructions.iter().map(|x| x.instruction_id).collect();
    Function {
        version: cap::CONTRACT_VERSION.to_owned(),
        producer: Producer {
            compiler_git_sha: "a".repeat(40),
            source_sha256: "b".repeat(64),
            source_unit_id: 1,
            function_id: 1,
        },
        entry: 0,
        expected_instruction_ids,
        blocks: vec![Block {
            id: 0,
            instructions,
            successors: vec![],
        }],
    }
}
fn code(ops: Vec<Op>) -> &'static str {
    cap::verify(&make(ops)).unwrap_err().code
}
fn init(value: u32, capability: Capability, actor: u32, domain: u32) -> Op {
    Op::Init {
        value,
        capability,
        actor,
        domain,
    }
}

#[test]
fn iso_moves_between_actors_and_sender_authority_is_consumed() {
    assert!(cap::verify(&make(vec![
        init(1, Capability::Iso, 10, 100),
        Op::TransferIso {
            from: 1,
            into: 2,
            to_actor: 20,
            to_domain: 200,
            actor: 10,
            domain: 100
        },
        Op::Write {
            value: 2,
            actor: 20,
            domain: 200
        },
        Op::Return,
    ]))
    .is_ok());
    assert_eq!(
        code(vec![
            init(1, Capability::Iso, 10, 100),
            Op::TransferIso {
                from: 1,
                into: 2,
                to_actor: 20,
                to_domain: 200,
                actor: 10,
                domain: 100
            },
            Op::Read {
                value: 1,
                actor: 10,
                domain: 100
            },
            Op::Return,
        ]),
        "E_CAP_UNKNOWN_HANDLE"
    );
}

#[test]
fn ref_is_actor_local_and_cannot_be_transferred_as_iso() {
    assert_eq!(
        code(vec![
            init(1, Capability::Ref, 10, 100),
            Op::Read {
                value: 1,
                actor: 20,
                domain: 200
            },
            Op::Return,
        ]),
        "E_CAP_ACTOR_DOMAIN"
    );
    assert_eq!(
        code(vec![
            init(1, Capability::Ref, 10, 100),
            Op::TransferIso {
                from: 1,
                into: 2,
                to_actor: 20,
                to_domain: 200,
                actor: 10,
                domain: 100
            },
            Op::Return,
        ]),
        "E_CAP_TRANSFER_REQUIRES_ISO"
    );
}

#[test]
fn trn_freezes_to_val_and_val_is_shared_without_mutation_authority() {
    assert!(cap::verify(&make(vec![
        init(1, Capability::Trn, 10, 100),
        Op::Freeze {
            from: 1,
            into: 2,
            actor: 10,
            domain: 100
        },
        Op::ShareVal {
            from: 2,
            into: 3,
            to_actor: 20,
            to_domain: 200,
            actor: 10,
            domain: 100
        },
        Op::Read {
            value: 3,
            actor: 20,
            domain: 200
        },
        Op::Return,
    ]))
    .is_ok());
    assert_eq!(
        code(vec![
            init(1, Capability::Trn, 10, 100),
            Op::Freeze {
                from: 1,
                into: 2,
                actor: 10,
                domain: 100
            },
            Op::Write {
                value: 2,
                actor: 10,
                domain: 100
            },
            Op::Return,
        ]),
        "E_CAP_WRITE_RIGHT_REQUIRED"
    );
}

#[test]
fn box_is_a_scoped_readonly_view_and_blocks_owner_mutation() {
    assert_eq!(
        code(vec![
            init(1, Capability::Ref, 10, 100),
            Op::View {
                from: 1,
                into: 2,
                capability: Capability::Box,
                actor: 10,
                domain: 100,
                into_actor: 10,
                into_domain: 100
            },
            Op::Write {
                value: 1,
                actor: 10,
                domain: 100
            },
            Op::Return,
        ]),
        "E_CAP_BOX_VIEW_ACTIVE"
    );
    assert!(cap::verify(&make(vec![
        init(1, Capability::Ref, 10, 100),
        Op::View {
            from: 1,
            into: 2,
            capability: Capability::Box,
            actor: 10,
            domain: 100,
            into_actor: 10,
            into_domain: 100
        },
        Op::Read {
            value: 2,
            actor: 10,
            domain: 100
        },
        Op::EndView {
            value: 2,
            actor: 10,
            domain: 100
        },
        Op::Write {
            value: 1,
            actor: 10,
            domain: 100
        },
        Op::Return,
    ]))
    .is_ok());
}

#[test]
fn tag_allows_local_identity_only() {
    assert!(cap::verify(&make(vec![
        init(1, Capability::Ref, 10, 100),
        Op::View {
            from: 1,
            into: 2,
            capability: Capability::Tag,
            actor: 10,
            domain: 100,
            into_actor: 10,
            into_domain: 100
        },
        Op::Identity {
            left: 2,
            right: 2,
            actor: 10,
            domain: 100
        },
        Op::EndView {
            value: 2,
            actor: 10,
            domain: 100
        },
        Op::Return,
    ]))
    .is_ok());
    assert_eq!(
        code(vec![
            init(1, Capability::Ref, 10, 100),
            Op::View {
                from: 1,
                into: 2,
                capability: Capability::Tag,
                actor: 10,
                domain: 100,
                into_actor: 10,
                into_domain: 100
            },
            Op::Read {
                value: 2,
                actor: 10,
                domain: 100
            },
            Op::Return,
        ]),
        "E_CAP_TAG_DEREFERENCE"
    );
}

#[test]
fn box_view_blocks_freeze_and_cannot_itself_be_frozen() {
    assert_eq!(
        code(vec![
            init(1, Capability::Iso, 10, 100),
            Op::View {
                from: 1,
                into: 2,
                capability: Capability::Box,
                actor: 10,
                domain: 100,
                into_actor: 10,
                into_domain: 100
            },
            Op::Freeze {
                from: 1,
                into: 3,
                actor: 10,
                domain: 100
            },
            Op::Return,
        ]),
        "E_CAP_BOX_VIEW_ACTIVE"
    );
    assert_eq!(
        code(vec![
            init(1, Capability::Iso, 10, 100),
            Op::View {
                from: 1,
                into: 2,
                capability: Capability::Box,
                actor: 10,
                domain: 100,
                into_actor: 10,
                into_domain: 100
            },
            Op::Freeze {
                from: 2,
                into: 3,
                actor: 10,
                domain: 100
            },
            Op::Return,
        ]),
        "E_CAP_FREEZE_REQUIRES_ISO_OR_TRN"
    );
}

#[test]
fn handle_ids_are_linear_and_never_reused() {
    assert_eq!(
        code(vec![
            init(1, Capability::Iso, 10, 100),
            Op::Move {
                from: 1,
                into: 2,
                actor: 10,
                domain: 100
            },
            Op::Move {
                from: 2,
                into: 1,
                actor: 10,
                domain: 100
            },
            Op::Return,
        ]),
        "E_CAP_HANDLE_REUSED_OR_BUDGET"
    );
}

#[test]
fn frozen_val_may_be_shared_to_multiple_domains_but_not_mutated() {
    assert!(cap::verify(&make(vec![
        init(1, Capability::Iso, 10, 100),
        Op::Freeze {
            from: 1,
            into: 2,
            actor: 10,
            domain: 100
        },
        Op::ShareVal {
            from: 2,
            into: 3,
            to_actor: 20,
            to_domain: 200,
            actor: 10,
            domain: 100
        },
        Op::ShareVal {
            from: 3,
            into: 4,
            to_actor: 30,
            to_domain: 300,
            actor: 20,
            domain: 200
        },
        Op::Read {
            value: 4,
            actor: 30,
            domain: 300
        },
        Op::Return,
    ]))
    .is_ok());
    assert_eq!(
        code(vec![
            init(1, Capability::Iso, 10, 100),
            Op::Freeze {
                from: 1,
                into: 2,
                actor: 10,
                domain: 100
            },
            Op::ShareVal {
                from: 2,
                into: 3,
                to_actor: 20,
                to_domain: 200,
                actor: 10,
                domain: 100
            },
            Op::Write {
                value: 3,
                actor: 20,
                domain: 200
            },
            Op::Return,
        ]),
        "E_CAP_WRITE_RIGHT_REQUIRED"
    );
}

#[test]
fn unsupported_effects_and_bad_instruction_inventories_fail_closed() {
    let mut f = make(vec![init(1, Capability::Iso, 10, 100), Op::Return]);
    f.blocks[0].instructions[0].effect = Effect::Unsupported;
    assert_eq!(cap::verify(&f).unwrap_err().code, "E_CAP_MIR_EFFECT");
    let mut f = make(vec![init(1, Capability::Iso, 10, 100), Op::Return]);
    f.expected_instruction_ids.push(99);
    assert_eq!(cap::verify(&f).unwrap_err().code, "E_CAP_MIR_INVENTORY");
}

#[test]
fn divergent_capability_state_at_cfg_join_is_rejected() {
    let inst = |id, effect, operation| Instruction {
        instruction_id: id,
        source_node_id: id + 100,
        effect,
        operation,
    };
    let f = Function {
        version: cap::CONTRACT_VERSION.to_owned(),
        producer: Producer {
            compiler_git_sha: "a".repeat(40),
            source_sha256: "b".repeat(64),
            source_unit_id: 1,
            function_id: 1,
        },
        entry: 0,
        expected_instruction_ids: vec![1, 2, 3],
        blocks: vec![
            Block {
                id: 0,
                instructions: vec![inst(
                    1,
                    Effect::Ownership,
                    init(1, Capability::Iso, 10, 100),
                )],
                successors: vec![1, 2],
            },
            Block {
                id: 1,
                instructions: vec![inst(
                    2,
                    Effect::Ownership,
                    Op::View {
                        from: 1,
                        into: 2,
                        capability: Capability::Box,
                        actor: 10,
                        domain: 100,
                        into_actor: 10,
                        into_domain: 100,
                    },
                )],
                successors: vec![3],
            },
            Block {
                id: 2,
                instructions: vec![],
                successors: vec![3],
            },
            Block {
                id: 3,
                instructions: vec![inst(3, Effect::Control, Op::Return)],
                successors: vec![],
            },
        ],
    };
    assert_eq!(cap::verify(&f).unwrap_err().code, "E_CAP_MIR_JOIN_UNPROVEN");
}

#[test]
fn share_and_view_transitions_require_authorized_source_context() {
    assert_eq!(
        code(vec![
            init(1, Capability::Iso, 10, 100),
            Op::Freeze {
                from: 1,
                into: 2,
                actor: 20,
                domain: 100
            },
            Op::Return,
        ]),
        "E_CAP_ACTOR_DOMAIN"
    );

    assert_eq!(
        code(vec![
            init(1, Capability::Ref, 10, 100),
            Op::View {
                from: 1,
                into: 2,
                capability: Capability::Tag,
                actor: 20,
                domain: 200,
                into_actor: 30,
                into_domain: 300
            },
            Op::Return,
        ]),
        "E_CAP_ACTOR_DOMAIN"
    );
}

#[test]
fn immutable_box_view_must_be_created_locally() {
    let f = make(vec![
        init(1, Capability::Iso, 10, 100),
        Op::Freeze {
            from: 1,
            into: 2,
            actor: 10,
            domain: 100,
        },
        Op::View {
            from: 2,
            into: 3,
            capability: Capability::Box,
            actor: 10,
            domain: 100,
            into_actor: 20,
            into_domain: 200,
        },
        Op::Read {
            value: 3,
            actor: 20,
            domain: 200,
        },
        Op::EndView {
            value: 3,
            actor: 20,
            domain: 200,
        },
        Op::Return,
    ]);
    assert_eq!(
        cap::verify(&f).unwrap_err().code,
        "E_CAP_LOCAL_VIEW_REQUIRED"
    );
}

#[test]
fn duplicate_cfg_successors_are_rejected() {
    let first = Instruction {
        instruction_id: 1,
        source_node_id: 101,
        effect: Effect::Ownership,
        operation: init(1, Capability::Iso, 10, 100),
    };
    let ret = Instruction {
        instruction_id: 2,
        source_node_id: 102,
        effect: Effect::Control,
        operation: Op::Return,
    };
    let f = Function {
        version: cap::CONTRACT_VERSION.to_owned(),
        producer: Producer {
            compiler_git_sha: "a".repeat(40),
            source_sha256: "b".repeat(64),
            source_unit_id: 1,
            function_id: 1,
        },
        entry: 0,
        expected_instruction_ids: vec![1, 2],
        blocks: vec![
            Block {
                id: 0,
                instructions: vec![first],
                successors: vec![1, 1],
            },
            Block {
                id: 1,
                instructions: vec![ret],
                successors: vec![],
            },
        ],
    };
    assert_eq!(
        cap::verify(&f).unwrap_err().code,
        "E_CAP_MIR_DUPLICATE_SUCCESSOR"
    );
}

#[test]
fn view_effect_tracks_real_actor_or_domain_crossing() {
    let local = Op::View {
        from: 1,
        into: 2,
        capability: Capability::Box,
        actor: 10,
        domain: 100,
        into_actor: 10,
        into_domain: 100,
    };
    let remote = Op::View {
        from: 1,
        into: 2,
        capability: Capability::Box,
        actor: 10,
        domain: 100,
        into_actor: 20,
        into_domain: 200,
    };
    assert_eq!(cap::expected_effect(&local), Effect::Ownership);
    assert_eq!(cap::expected_effect(&remote), Effect::ActorBoundary);
}

#[test]
fn multiple_box_views_keep_write_excluded_until_the_last_view_ends() {
    let blocked = vec![
        init(1, Capability::Ref, 10, 100),
        Op::View {
            from: 1,
            into: 2,
            capability: Capability::Box,
            actor: 10,
            domain: 100,
            into_actor: 10,
            into_domain: 100,
        },
        Op::View {
            from: 1,
            into: 3,
            capability: Capability::Box,
            actor: 10,
            domain: 100,
            into_actor: 10,
            into_domain: 100,
        },
        Op::EndView {
            value: 2,
            actor: 10,
            domain: 100,
        },
        Op::Write {
            value: 1,
            actor: 10,
            domain: 100,
        },
        Op::Return,
    ];
    assert_eq!(code(blocked), "E_CAP_BOX_VIEW_ACTIVE");

    let released = vec![
        init(1, Capability::Ref, 10, 100),
        Op::View {
            from: 1,
            into: 2,
            capability: Capability::Box,
            actor: 10,
            domain: 100,
            into_actor: 10,
            into_domain: 100,
        },
        Op::View {
            from: 1,
            into: 3,
            capability: Capability::Box,
            actor: 10,
            domain: 100,
            into_actor: 10,
            into_domain: 100,
        },
        Op::EndView {
            value: 2,
            actor: 10,
            domain: 100,
        },
        Op::EndView {
            value: 3,
            actor: 10,
            domain: 100,
        },
        Op::Write {
            value: 1,
            actor: 10,
            domain: 100,
        },
        Op::Return,
    ];
    assert!(cap::verify(&make(released)).is_ok());
}

#[test]
fn state_fanout_work_is_bounded_before_join_copies() {
    let mut blocks = Vec::new();
    let mut expected_instruction_ids = Vec::new();
    let mut next_instruction = 1u64;
    {
        let mut instructions = Vec::new();
        for value in 1..=1_000u32 {
            instructions.push(Instruction {
                instruction_id: next_instruction,
                source_node_id: next_instruction + 100_000,
                effect: Effect::Ownership,
                operation: init(value, Capability::Iso, 10, 100),
            });
            expected_instruction_ids.push(next_instruction);
            next_instruction += 1;
        }
        blocks.push(Block {
            id: 0,
            instructions,
            successors: vec![1],
        });
    }
    blocks.push(Block {
        id: 1,
        instructions: vec![],
        successors: (2..=401).collect(),
    });
    for id in 2..=401 {
        blocks.push(Block {
            id,
            instructions: vec![],
            successors: vec![402],
        });
    }
    blocks.push(Block {
        id: 402,
        instructions: vec![Instruction {
            instruction_id: next_instruction,
            source_node_id: next_instruction + 100_000,
            effect: Effect::Control,
            operation: Op::Return,
        }],
        successors: vec![],
    });
    expected_instruction_ids.push(next_instruction);
    let function = Function {
        version: cap::CONTRACT_VERSION.to_owned(),
        producer: Producer {
            compiler_git_sha: "a".repeat(40),
            source_sha256: "b".repeat(64),
            source_unit_id: 1,
            function_id: 1,
        },
        entry: 0,
        expected_instruction_ids,
        blocks,
    };
    assert_eq!(
        cap::verify(&function).unwrap_err().code,
        "E_CAP_MIR_STATE_WORK_BUDGET"
    );
}

#[test]
fn state_invariant_recomputation_has_a_cumulative_work_budget() {
    let mut operations = Vec::new();
    for value in 1..=1_000 {
        operations.push(init(value, Capability::Iso, 10, 100));
    }
    for _ in 0..1_500 {
        operations.push(Op::Read {
            value: 1,
            actor: 10,
            domain: 100,
        });
    }
    operations.push(Op::Return);
    // Split the fixture so the per-block instruction limit does not mask
    // the cumulative state-validation limit being tested.
    let mut function = make(operations);
    let mut tail = function.blocks[0].instructions.split_off(1_000);
    let last = tail.split_off(1_000);
    function.blocks[0].successors = vec![1];
    function.blocks.push(Block {
        id: 1,
        instructions: tail,
        successors: vec![2],
    });
    function.blocks.push(Block {
        id: 2,
        instructions: last,
        successors: vec![],
    });
    assert_eq!(
        cap::verify(&function).unwrap_err().code,
        "E_CAP_MIR_STATE_VALIDATION_WORK_BUDGET"
    );
}

#[test]
fn derived_box_keeps_owner_write_excluded_after_parent_view_ends() {
    let operations = vec![
        init(1, Capability::Ref, 10, 100),
        Op::View {
            from: 1,
            into: 2,
            capability: Capability::Box,
            actor: 10,
            domain: 100,
            into_actor: 10,
            into_domain: 100,
        },
        Op::View {
            from: 2,
            into: 3,
            capability: Capability::Box,
            actor: 10,
            domain: 100,
            into_actor: 10,
            into_domain: 100,
        },
        Op::EndView {
            value: 2,
            actor: 10,
            domain: 100,
        },
        Op::Write {
            value: 1,
            actor: 10,
            domain: 100,
        },
        Op::Return,
    ];
    assert_eq!(code(operations), "E_CAP_BOX_VIEW_ACTIVE");
}

#[test]
fn direct_remote_views_fail_closed_even_for_identity_only_tag() {
    for (actor, domain) in [(20, 100), (10, 200), (20, 200)] {
        assert_eq!(
            code(vec![
                init(1, Capability::Ref, 10, 100),
                Op::View {
                    from: 1,
                    into: 2,
                    capability: Capability::Tag,
                    actor: 10,
                    domain: 100,
                    into_actor: actor,
                    into_domain: domain,
                },
                Op::Return,
            ]),
            "E_CAP_LOCAL_VIEW_REQUIRED"
        );
    }
}

fn loop_fixture(body: Op) -> Function {
    let mut function = make(vec![init(1, Capability::Iso, 10, 100), body, Op::Return]);
    let mut rest = function.blocks[0].instructions.split_off(1);
    let exit = rest.split_off(1);
    function.blocks[0].successors = vec![1];
    function.blocks.push(Block {
        id: 1,
        instructions: rest,
        successors: vec![1, 2],
    });
    function.blocks.push(Block {
        id: 2,
        instructions: exit,
        successors: vec![],
    });
    function
}

#[test]
fn exact_state_loop_preserves_owner_at_every_iteration() {
    let f = loop_fixture(Op::Write {
        value: 1,
        actor: 10,
        domain: 100,
    });
    let proof = cap::verify(&f).unwrap();
    assert_eq!(proof.live_owners_by_exit.get(&2), Some(&vec![1]));
    assert_eq!(proof.checked_instructions, 3);
}

#[test]
fn loop_with_consumed_owner_cannot_reestablish_header_invariant() {
    let f = loop_fixture(Op::Move {
        from: 1,
        into: 2,
        actor: 10,
        domain: 100,
    });
    assert_eq!(cap::verify(&f).unwrap_err().code, "E_CAP_MIR_JOIN_UNPROVEN");
}

#[test]
fn unreachable_cycle_is_not_silently_ignored() {
    let mut f = loop_fixture(Op::Read {
        value: 1,
        actor: 10,
        domain: 100,
    });
    f.blocks.push(Block {
        id: 3,
        instructions: vec![],
        successors: vec![3],
    });
    assert_eq!(cap::verify(&f).unwrap_err().code, "E_CAP_MIR_UNREACHABLE");
}

#[test]
fn nonreturning_cfg_is_outside_this_proof_profile() {
    let mut f = loop_fixture(Op::Read {
        value: 1,
        actor: 10,
        domain: 100,
    });
    f.blocks[1].successors = vec![1];
    f.blocks.pop();
    f.expected_instruction_ids.pop();
    assert_eq!(cap::verify(&f).unwrap_err().code, "E_CAP_MIR_NO_RETURN");
}
