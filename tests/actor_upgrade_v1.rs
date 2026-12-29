//! Hot swap / hot upgrade: ownership contracts and the fenced handover model.

use std::collections::{BTreeMap, BTreeSet};

use atto_borrow_checker::actor_upgrade_v1::{
    check_compatible, check_handover, check_upgrade, Action, ActorContract, Bounds, Message, Mode,
    Payload, Protocol,
};

fn payload(mode: Mode, layout: u64) -> Payload {
    return Payload {
        mode,
        send: true,
        layout,
    };
}

/// A pricing actor: `quote(Order) -> Price` moves the order in, copies the price out.
fn pricing(order_mode: Mode, reads: &[u32], writes: u32) -> ActorContract {
    let mut messages = BTreeMap::new();
    messages.insert(
        1,
        Message {
            params: vec![payload(order_mode, 0xA)],
            reply: Some(payload(Mode::Copy, 0xB)),
        },
    );
    return ActorContract {
        messages,
        control_versions: BTreeSet::from([3]),
        state_writes: writes,
        state_reads: reads.iter().copied().collect(),
    };
}

fn codes(found: &[atto_borrow_checker::actor_upgrade_v1::Incompatibility]) -> Vec<&'static str> {
    return found.iter().map(|i| i.code).collect();
}

#[test]
fn compatible_upgrade_and_rollback_pass() {
    // New reads both schemas (expand), writes v1 until contract: rollback-safe.
    let old = pricing(Mode::Move, &[1], 1);
    let new = pricing(Mode::Move, &[1, 2], 1);
    assert!(check_upgrade(&old, &new).is_empty());
}

#[test]
fn ownership_mode_changes_are_leaks_or_double_frees() {
    let old = pricing(Mode::Move, &[1], 1);
    let new = pricing(Mode::Copy, &[1], 1);
    // Old callers move the order in; new version only copies it: the moved
    // value is never freed (leak). The reverse direction would double-free.
    assert_eq!(
        codes(&check_compatible(&old, &new)),
        ["E_UPGRADE_OWNERSHIP_MISMATCH"]
    );
    assert_eq!(
        codes(&check_compatible(&new, &old)),
        ["E_UPGRADE_OWNERSHIP_MISMATCH"]
    );
}

#[test]
fn borrows_never_cross_a_replaceable_seam_and_moves_need_send() {
    let borrowed = pricing(Mode::Borrow, &[1], 1);
    assert!(
        codes(&check_compatible(&borrowed, &borrowed)).contains(&"E_UPGRADE_BORROW_ACROSS_SEAM")
    );
    let mut not_send = pricing(Mode::Move, &[1], 1);
    not_send.messages.get_mut(&1).unwrap().params[0].send = false;
    assert!(codes(&check_compatible(&not_send, &not_send)).contains(&"E_UPGRADE_SEND_REQUIRED"));
}

#[test]
fn representation_reply_arity_and_missing_messages_are_detected() {
    let old = pricing(Mode::Move, &[1], 1);
    let mut relaid = pricing(Mode::Move, &[1], 1);
    relaid.messages.get_mut(&1).unwrap().params[0].layout = 0xFF;
    assert_eq!(
        codes(&check_compatible(&old, &relaid)),
        ["E_UPGRADE_LAYOUT_MISMATCH"]
    );

    let mut reply = pricing(Mode::Move, &[1], 1);
    reply.messages.get_mut(&1).unwrap().reply = Some(payload(Mode::Move, 0xB));
    assert_eq!(
        codes(&check_compatible(&old, &reply)),
        ["E_UPGRADE_REPLY_MISMATCH"]
    );

    let mut arity = pricing(Mode::Move, &[1], 1);
    arity
        .messages
        .get_mut(&1)
        .unwrap()
        .params
        .push(payload(Mode::Copy, 1));
    assert_eq!(codes(&check_compatible(&old, &arity)), ["E_UPGRADE_ARITY"]);

    let mut removed = pricing(Mode::Move, &[1], 1);
    removed.messages.clear();
    assert_eq!(
        codes(&check_compatible(&old, &removed)),
        ["E_UPGRADE_MESSAGE_MISSING"]
    );
    // Additive messages in the new version are fine for old callers, but a
    // rollback leaves new callers without them.
    let mut added = pricing(Mode::Move, &[1], 1);
    added.messages.insert(
        2,
        Message {
            params: vec![],
            reply: None,
        },
    );
    assert!(check_compatible(&old, &added).is_empty());
    assert_eq!(
        codes(&check_upgrade(&old, &added)),
        ["E_UPGRADE_ROLLBACK_MESSAGE_MISSING"]
    );
}

#[test]
fn control_plane_and_state_schema_gate_upgrade_and_rollback() {
    let old = pricing(Mode::Move, &[1], 1);
    let mut control = pricing(Mode::Move, &[1], 1);
    control.control_versions = BTreeSet::from([4]);
    assert!(codes(&check_compatible(&old, &control)).contains(&"E_UPGRADE_CONTROL_VERSION"));

    // New writes schema 2 that old cannot read: upgrade is fine, rollback is not.
    let contracting = pricing(Mode::Move, &[1, 2], 2);
    assert_eq!(
        codes(&check_upgrade(&old, &contracting)),
        ["E_UPGRADE_ROLLBACK_STATE_SCHEMA"]
    );
    // New cannot read the old state at all: the upgrade itself is unsafe.
    let unreadable = pricing(Mode::Move, &[2], 2);
    assert!(codes(&check_upgrade(&old, &unreadable)).contains(&"E_UPGRADE_STATE_SCHEMA"));
}

// ---------------------------------------------------------------------------
// Handover model checking
// ---------------------------------------------------------------------------

#[test]
fn fenced_protocol_satisfies_every_invariant_exhaustively() {
    let report = check_handover(Protocol::Fenced, &Bounds::default());
    assert_eq!(report.violation, None);
    // The exploration is real, not vacuous: canary, cutover, drain, revert
    // and retire interleavings across three generations.
    assert!(
        report.states > 1_000,
        "explored only {} states",
        report.states
    );
}

#[test]
fn every_broken_variant_has_a_concrete_counterexample() {
    for (protocol, invariant) in [
        (Protocol::NoWriteFence, "I1_SINGLE_WRITER_GENERATION"),
        (Protocol::RouteToUnready, "I2_ROUTE_TO_LIVE_GENERATION"),
        (
            Protocol::RetireWithoutDrain,
            "I3_NO_RECLAIM_WHILE_REFERENCED",
        ),
        (Protocol::RevertToRetired, "I4_ROLLBACK_TO_RETAINED"),
    ] {
        let report = check_handover(protocol, &Bounds::default());
        let violation = report
            .violation
            .unwrap_or_else(|| panic!("{protocol:?}: no counterexample found"));
        assert_eq!(
            violation.invariant, invariant,
            "{protocol:?}: {:?}",
            violation.trace
        );
        assert!(!violation.trace.is_empty());
    }
}

#[test]
fn unfenced_counterexample_is_the_classic_stale_writer() {
    // Shortest trace: an old-generation turn is in flight, the candidate is
    // staged and activated (new token), and the old turn still commits.
    let violation = check_handover(Protocol::NoWriteFence, &Bounds::default())
        .violation
        .unwrap();
    assert_eq!(
        violation.trace,
        [
            Action::Admit,
            Action::Stage(1),
            Action::Activate(1),
            Action::Commit(0)
        ]
    );
}

#[test]
fn a_single_generation_is_trivially_safe() {
    let bounds = Bounds {
        generations: 1,
        max_inflight: 2,
        max_tokens: 3,
    };
    assert_eq!(
        check_handover(Protocol::NoWriteFence, &bounds).violation,
        None
    );
}

// ---------------------------------------------------------------------------
// Field-level state migration (deploy descriptor canonical string)
// ---------------------------------------------------------------------------

use atto_borrow_checker::actor_upgrade_v1::{parse_state_schema, plan_state_migration, FieldStep};

const V1: &str = "atto.actor.state.v1|Pricing|0:count:i64:mut|1:cache:Map:mut|2:rate:i64:let";

#[test]
fn additive_upgrade_carries_fields_initializes_new_ones_and_rolls_back() {
    let v2 =
        "atto.actor.state.v1|Pricing|0:count:i64:mut|1:cache:Map:mut|2:rate:i64:let|3:hits:i64:mut";
    let plan = plan_state_migration(V1, v2).unwrap();
    assert!(plan.automatic && plan.rollback_automatic);
    assert!(plan.steps.contains(&FieldStep::Initialize {
        name: "hits".into(),
        to: 3
    }));
    assert_eq!(
        plan.steps
            .iter()
            .filter(|s| matches!(s, FieldStep::Carry { .. }))
            .count(),
        3
    );
}

#[test]
fn removed_owned_fields_must_be_dropped_and_block_automatic_rollback() {
    let v2 = "atto.actor.state.v1|Pricing|0:count:i64:mut|1:rate:i64:let";
    let plan = plan_state_migration(V1, v2).unwrap();
    assert!(plan.automatic);
    assert!(!plan.rollback_automatic, "old data is destroyed by migrate");
    assert!(plan.steps.contains(&FieldStep::Drop {
        name: "cache".into(),
        from: 1,
        owned: true
    }));
    // A moved index is still a carry (by name), not a drop.
    assert!(plan.steps.contains(&FieldStep::Carry {
        name: "rate".into(),
        from: 2,
        to: 1
    }));
}

#[test]
fn retyping_requires_an_explicit_handler() {
    let v2 = "atto.actor.state.v1|Pricing|0:count:f64:mut|1:cache:Map:mut|2:rate:i64:let";
    let plan = plan_state_migration(V1, v2).unwrap();
    assert!(!plan.automatic && !plan.rollback_automatic);
    assert!(plan.steps.contains(&FieldStep::NeedsHandler {
        name: "count".into(),
        from_ty: "i64".into(),
        to_ty: "f64".into(),
    }));
}

#[test]
fn mutability_flip_is_a_carry_matching_the_native_heap() {
    // Golden case agreed with the native heap migrators (llvm #2146, rs #1922):
    // let<->mut with an unchanged type is a Carry; the new mutability comes
    // from the new descriptor, and rollback stays automatic.
    let v2 = "atto.actor.state.v1|Pricing|0:count:i64:let|1:cache:Map:mut|2:rate:i64:mut";
    let plan = plan_state_migration(V1, v2).unwrap();
    assert!(plan.automatic && plan.rollback_automatic);
    assert!(plan
        .steps
        .iter()
        .all(|s| matches!(s, FieldStep::Carry { .. })));
    assert_eq!(plan.steps.len(), 3);
}

#[test]
fn malformed_or_mismatched_descriptors_fail_closed() {
    assert_eq!(
        parse_state_schema("atto.actor.state.v2|P|0:a:i64:mut"),
        Err("E_STATE_SCHEMA_VERSION")
    );
    assert_eq!(
        parse_state_schema("atto.actor.state.v1|P|0:a:i64"),
        Err("E_STATE_SCHEMA_FIELD")
    );
    assert_eq!(
        parse_state_schema("atto.actor.state.v1|P|0:a:i64:var"),
        Err("E_STATE_SCHEMA_FIELD")
    );
    assert_eq!(
        parse_state_schema("atto.actor.state.v1|P|0:a:i64:mut|0:b:i64:mut"),
        Err("E_STATE_SCHEMA_DUPLICATE")
    );
    assert_eq!(
        plan_state_migration(V1, "atto.actor.state.v1|Inventory|0:count:i64:mut"),
        Err("E_UPGRADE_STATE_ACTOR_TYPE")
    );
}

#[test]
fn native_derivable_matches_the_runtime_derive_plan_rules() {
    // Rules of derive_plan (AttoActorDeployV1.c, common-source #378):
    // carry same name+type, initialize new, refuse remove/rename/retype.
    let cases = [
        // additive: carry all, initialize one
        ("atto.actor.state.v1|Pricing|0:count:i64:mut|1:cache:Map:mut|2:rate:i64:let|3:hits:i64:mut", true),
        // reorder only (carry by name)
        ("atto.actor.state.v1|Pricing|0:rate:i64:let|1:count:i64:mut|2:cache:Map:mut", true),
        // mutability flip is still a carry
        ("atto.actor.state.v1|Pricing|0:count:i64:let|1:cache:Map:mut|2:rate:i64:mut", true),
        // remove: the plan can drop it, but a native runtime must refuse
        ("atto.actor.state.v1|Pricing|0:count:i64:mut|1:rate:i64:let", false),
        // rename = drop + initialize: refused
        ("atto.actor.state.v1|Pricing|0:total:i64:mut|1:cache:Map:mut|2:rate:i64:let", false),
        // retype: refused
        ("atto.actor.state.v1|Pricing|0:count:f64:mut|1:cache:Map:mut|2:rate:i64:let", false),
    ];
    for (new, derivable) in cases {
        let plan = plan_state_migration(V1, new).unwrap();
        assert_eq!(plan.native_derivable(), derivable, "{new}");
        if derivable {
            assert!(plan.automatic && plan.rollback_automatic, "{new}");
        }
    }
}
