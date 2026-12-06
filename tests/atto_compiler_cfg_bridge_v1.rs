//! These tests use a closed wire fixture whose point topology matches a
//! compiler-lowered scalar borrow. Live end-to-end compiler fixtures are run
//! in a separate SHA-bound CI composition, not invented by this unit test.
use atto_borrow_checker::atto_compiler_cfg_bridge_v1::{analyze_manifest, BridgeError, CONTRACT};

fn basic() -> String {
    format!(
        "{CONTRACT}\n\
F|main|7|7\n\
P|1|R|0|0|0|0|-|-|0|0|0\n\
P|2|S|0|0|0|0|1|-|-|0|0\n\
P|3|E|1|0|0|0|2|-|-|0|0\n\
P|4|S|0|1|0|0|3|1:0|-|0|0\n\
P|5|M|1|0|0|0|4|-|-|0|0\n\
P|6|I|1|0|0|0|5|-|-|0|0\n\
P|7|S|0|0|0|0|6|-|-|0|0\n\
END\n"
    )
}
fn replace_once(before: &str, after: &str) -> String {
    let source = basic();
    assert_eq!(source.matches(before).count(), 1);
    source.replace(before, after)
}
fn invalid(result: Result<impl std::fmt::Debug, BridgeError>) {
    assert!(
        result.is_err(),
        "malformed or unsafe compiler evidence must reject"
    );
}
#[test]
fn independent_ssa_check_accepts_closed_compiler_shaped_scalar_borrow() {
    let report = analyze_manifest(&basic()).unwrap();
    assert_eq!(report.contract, CONTRACT);
    assert_eq!(report.functions.len(), 1);
    let main = &report.functions[0];
    assert_eq!(main.name, "main");
    assert_eq!(main.node_count, 7);
    assert_eq!(main.loan_count, 1);
    assert!(main.ssa.inference_steps > 0);
    assert!(main.ssa.loan_report.live_loans_on_entry[&4].contains(&1));
    assert!(!main.ssa.loan_report.live_loans_on_entry[&2].contains(&1));
}
#[test]
fn early_loan_end_before_real_guest_use_fails_independent_liveness() {
    // Exact same issue, read, and end but rewire to execute End before
    // the typed LoanRead: issuance -> marker -> end -> use -> owner store.
    let mut source = basic();
    source = source.replace("P|5|M|1|0|0|0|4|-|-|0|0", "P|5|M|1|0|0|0|3|-|-|0|0");
    source = source.replace("P|3|E|1|0|0|0|2|-|-|0|0", "P|3|E|1|0|0|0|4|-|-|0|0");
    source = source.replace("P|4|S|0|1|0|0|3|1:0|-|0|0", "P|4|S|0|1|0|0|2|1:0|-|0|0");
    invalid(analyze_manifest(&source));
}
#[test]
fn missing_borrowed_load_origin_is_not_implicitly_inferred() {
    let s = replace_once("P|4|S|0|1|0|0|3|1:0|-|0|0", "P|4|S|0|1|0|0|3|9:0|-|0|0");
    invalid(analyze_manifest(&s));
}
#[test]
fn wrong_borrowed_owner_is_rejected() {
    let s = replace_once("P|4|S|0|1|0|0|3|1:0|-|0|0", "P|4|S|0|1|0|0|3|1:999|-|0|0");
    invalid(analyze_manifest(&s));
}
#[test]
fn unknown_cfg_edge_fails_closed() {
    let s = replace_once("P|6|I|1|0|0|0|5|-|-|0|0", "P|6|I|1|0|0|0|999|-|-|0|0");
    invalid(analyze_manifest(&s));
}
#[test]
fn duplicate_instruction_id_and_truncated_census_fail_closed() {
    let s = replace_once("P|7|S|0|0|0|0|6|-|-|0|0", "P|6|S|0|0|0|0|6|-|-|0|0");
    invalid(analyze_manifest(&s));
    let s = basic().replace("P|3|E|1|0|0|0|2|-|-|0|0\n", "");
    invalid(analyze_manifest(&s));
}
#[test]
fn unknown_kind_wrong_version_and_surplus_rows_reject() {
    let s = replace_once("P|5|M|1|0|0|0|4|-|-|0|0", "P|5|X|1|0|0|0|4|-|-|0|0");
    invalid(analyze_manifest(&s));
    invalid(analyze_manifest(&basic().replacen(
        CONTRACT,
        "ATTO_LOAN_CFG_V0",
        1,
    )));
    invalid(analyze_manifest(&(basic() + "P|8|R|0|0|0|0|-|-|-|0|0\n")));
}
#[test]
fn byte_budget_rejects_before_parser_work() {
    let huge = "x".repeat(1_048_577);
    invalid(analyze_manifest(&huge));
}
#[test]
fn write_before_last_borrow_use_is_detected() {
    // Move owner store to before the actual typed loan use; leave the
    // original End downstream, so independent SSA liveness must see the
    // offending active loan when invalidating that owner.
    let mut source = basic();
    source = source.replace("P|5|M|1|0|0|0|4|-|-|0|0", "P|5|M|1|0|0|0|2|-|-|0|0");
    source = source.replace("P|2|S|0|0|0|0|1|-|-|0|0", "P|2|S|0|0|0|0|4|-|-|0|0");
    source = source.replace("P|3|E|1|0|0|0|2|-|-|0|0", "P|3|E|1|0|0|0|1|-|-|0|0");
    invalid(analyze_manifest(&source));
}

fn via_store() -> String {
    format!(
        "{CONTRACT}\n\
F|main|1|4\n\
P|1|I|1|0|1|0|2|-|-|0|0\n\
P|2|S|0|0|0|1|3|-|-|0|0\n\
P|3|E|1|0|1|0|4|-|-|0|0\n\
P|4|R|0|0|0|0|-|-|-|0|0\n\
END\n"
    )
}

#[test]
fn mutable_store_without_rhs_loan_read_is_a_live_use() {
    let report = analyze_manifest(&via_store()).unwrap();
    assert!(report.functions[0].ssa.loan_report.live_loans_on_entry[&2].contains(&1));
}

#[test]
fn mutable_store_after_end_is_rejected_even_without_rhs_loan_read() {
    let source = via_store()
        .replace("P|1|I|1|0|1|0|2|", "P|1|I|1|0|1|0|3|")
        .replace("P|3|E|1|0|1|0|4|", "P|3|E|1|0|1|0|2|")
        .replace("P|2|S|0|0|0|1|3|", "P|2|S|0|0|0|1|4|");
    invalid(analyze_manifest(&source));
}

#[test]
fn mutable_store_before_issuer_is_rejected() {
    let source = via_store()
        .replace("F|main|1|4", "F|main|2|4")
        .replace("P|2|S|0|0|0|1|3|", "P|2|S|0|0|0|1|1|")
        .replace("P|1|I|1|0|1|0|2|", "P|1|I|1|0|1|0|3|");
    invalid(analyze_manifest(&source));
}

fn overlapping_issuance(first: u32, second: u32, second_owner: u32) -> String {
    format!(
        "{CONTRACT}\n\
F|main|1|6\n\
P|1|I|1|0|{first}|0|2|-|-|0|0\n\
P|2|I|2|{second_owner}|{second}|0|3|-|-|0|0\n\
P|3|V|0|0|0|0|4|1:0,2:{second_owner}|-|0|0\n\
P|4|E|2|{second_owner}|{second}|0|5|-|-|0|0\n\
P|5|E|1|0|{first}|0|6|-|-|0|0\n\
P|6|R|0|0|0|0|-|-|-|0|0\n\
END\n"
    )
}

#[test]
fn live_overlapping_issuances_require_both_loans_shared() {
    for (first, second) in [(0, 1), (1, 0), (1, 1)] {
        invalid(analyze_manifest(&overlapping_issuance(first, second, 0)));
    }
    assert!(analyze_manifest(&overlapping_issuance(0, 0, 0)).is_ok());
    assert!(analyze_manifest(&overlapping_issuance(1, 1, 1)).is_ok());
}

#[test]
fn nonreturn_sink_rejects_before_ssa() {
    let source = format!("{CONTRACT}\nF|main|1|1\nP|1|V|0|0|0|0|-|-|-|0|0\nEND\n");
    assert_eq!(
        analyze_manifest(&source).unwrap_err(),
        BridgeError::Invalid("E_WIRE_NONRETURN_SINK")
    );
}

#[test]
fn reachable_cycle_with_return_exit_is_outside_v1() {
    let source = format!(
        "{CONTRACT}\nF|main|1|4\n\
P|1|V|0|0|0|0|2|-|-|0|0\n\
P|2|C|0|0|0|0|3,4|-|-|0|0\n\
P|3|V|0|0|0|0|2|-|-|0|0\n\
P|4|R|0|0|0|0|-|-|-|0|0\nEND\n"
    );
    assert_eq!(
        analyze_manifest(&source).unwrap_err(),
        BridgeError::Invalid("E_WIRE_CFG_NOT_CLOSED_DAG")
    );
}

#[test]
fn closed_diamond_with_join_is_admitted() {
    let source = format!(
        "{CONTRACT}\nF|main|1|4\n\
P|1|C|0|0|0|0|2,3|-|-|0|0\n\
P|2|V|0|0|0|0|4|-|-|0|0\n\
P|3|V|0|0|0|0|4|-|-|0|0\n\
P|4|R|0|0|0|0|-|-|-|0|0\nEND\n"
    );
    assert!(analyze_manifest(&source).is_ok());
}

#[test]
fn disconnected_cycle_is_outside_v1() {
    let source = format!(
        "{CONTRACT}\nF|main|1|3\n\
P|1|R|0|0|0|0|-|-|-|0|0\n\
P|2|V|0|0|0|0|3|-|-|0|0\n\
P|3|V|0|0|0|0|2|-|-|0|0\nEND\n"
    );
    assert_eq!(
        analyze_manifest(&source).unwrap_err(),
        BridgeError::Invalid("E_WIRE_CFG_NOT_CLOSED_DAG")
    );
}

fn joined_loan(end_left: bool, write: bool) -> String {
    let left = if end_left {
        "P|3|E|1|0|0|0|5|-|-|0|0"
    } else {
        "P|3|V|0|0|0|0|5|-|-|0|0"
    };
    let join = if write {
        "P|5|S|0|0|0|1|6|-|-|0|0"
    } else {
        "P|5|V|0|0|0|0|6|1:0|-|0|0"
    };
    let exclusive = u8::from(write);
    format!("{CONTRACT}\nF|main|1|7\nP|1|I|1|0|{exclusive}|0|2|-|-|0|0\nP|2|C|0|0|0|0|3,4|-|-|0|0\n{left}\nP|4|V|0|0|0|0|5|-|-|0|0\n{join}\nP|6|E|1|0|0|0|7|-|-|0|0\nP|7|R|0|0|0|0|-|-|-|0|0\nEND\n")
}

#[test]
fn join_requires_loan_active_on_every_incoming_path() {
    for write in [false, true] {
        assert!(analyze_manifest(&joined_loan(false, write)).is_ok());
        let killed = joined_loan(true, write);
        assert_eq!(
            analyze_manifest(&killed).unwrap_err(),
            BridgeError::Invalid("E_WIRE_BORROWED_LOAD_HAS_NO_LIVE_LOAN")
        );
        // Reverse predecessor enumeration: intersection is order-independent.
        assert_eq!(
            analyze_manifest(&killed.replace("|3,4|", "|4,3|")).unwrap_err(),
            BridgeError::Invalid("E_WIRE_BORROWED_LOAD_HAS_NO_LIVE_LOAN")
        );
    }
}

fn lifecycle_manifest(rows: &[&str]) -> String {
    format!(
        "{CONTRACT}\nF|main|1|{}\n{}\nEND\n",
        rows.len(),
        rows.join("\n")
    )
}

#[test]
fn marker_before_issuer_is_not_authority() {
    let wire = lifecycle_manifest(&[
        "P|1|M|1|0|0|0|2|-|-|0|0",
        "P|2|I|1|0|0|0|3|-|-|0|0",
        "P|3|E|1|0|0|0|4|-|-|0|0",
        "P|4|R|0|0|0|0|-|-|-|0|0",
    ]);
    assert_eq!(
        analyze_manifest(&wire).unwrap_err(),
        BridgeError::Invalid("E_WIRE_MARKER_HAS_NO_LIVE_LOAN")
    );
}

#[test]
fn end_before_issuer_and_duplicate_end_reject() {
    for rows in [
        [
            "P|1|E|1|0|0|0|2|-|-|0|0",
            "P|2|I|1|0|0|0|3|-|-|0|0",
            "P|3|E|1|0|0|0|4|-|-|0|0",
            "P|4|R|0|0|0|0|-|-|-|0|0",
        ],
        [
            "P|1|I|1|0|0|0|2|-|-|0|0",
            "P|2|E|1|0|0|0|3|-|-|0|0",
            "P|3|E|1|0|0|0|4|-|-|0|0",
            "P|4|R|0|0|0|0|-|-|-|0|0",
        ],
    ] {
        assert_eq!(
            analyze_manifest(&lifecycle_manifest(&rows)).unwrap_err(),
            BridgeError::Invalid("E_WIRE_END_HAS_NO_LIVE_LOAN")
        );
    }
}

#[test]
fn return_rejects_even_unused_unclosed_loan() {
    let wire = lifecycle_manifest(&["P|1|I|1|0|0|0|2|-|-|0|0", "P|2|R|0|0|0|0|-|-|-|0|0"]);
    assert_eq!(
        analyze_manifest(&wire).unwrap_err(),
        BridgeError::Invalid("E_WIRE_RETURN_WITH_UNCLOSED_LOAN")
    );
}

#[test]
fn branch_join_return_rejects_may_active_loan_independent_of_edge_order() {
    for edges in ["2,3", "3,2"] {
        let condition = format!("P|1|C|0|0|0|0|{edges}|-|-|0|0");
        let wire = lifecycle_manifest(&[
            &condition,
            "P|2|I|1|0|0|0|4|-|-|0|0",
            "P|3|V|0|0|0|0|4|-|-|0|0",
            "P|4|R|0|0|0|0|-|-|-|0|0",
        ]);
        assert_eq!(
            analyze_manifest(&wire).unwrap_err(),
            BridgeError::Invalid("E_WIRE_RETURN_WITH_UNCLOSED_LOAN")
        );
    }
}

#[test]
fn branch_local_loan_closed_before_join_is_valid() {
    let wire = lifecycle_manifest(&[
        "P|1|C|0|0|0|0|2,3|-|-|0|0",
        "P|2|I|1|0|0|0|4|-|-|0|0",
        "P|3|V|0|0|0|0|5|-|-|0|0",
        "P|4|E|1|0|0|0|5|-|-|0|0",
        "P|5|R|0|0|0|0|-|-|-|0|0",
    ]);
    assert!(analyze_manifest(&wire).is_ok());
}

#[test]
fn unused_explicit_exclusive_loan_still_conflicts() {
    let wire = lifecycle_manifest(&[
        "P|1|I|1|0|1|0|2|-|-|0|0",
        "P|2|I|2|0|0|0|3|-|-|0|0",
        "P|3|E|2|0|0|0|4|-|-|0|0",
        "P|4|E|1|0|0|0|5|-|-|0|0",
        "P|5|R|0|0|0|0|-|-|-|0|0",
    ]);
    assert_eq!(
        analyze_manifest(&wire).unwrap_err(),
        BridgeError::Invalid("E_WIRE_EXPLICIT_LOAN_CONFLICT")
    );
    assert!(analyze_manifest(&wire.replace("P|1|I|1|0|1|", "P|1|I|1|0|0|")).is_ok());
}

#[test]
fn explicit_loan_protects_owner_even_without_future_value_use() {
    for (operation, expected) in [
        ("P|2|V|0|0|0|0|3|-|0|0|0", "E_WIRE_EXPLICIT_LOAN_OWNER_READ"),
        (
            "P|2|S|0|0|0|0|3|-|-|0|0",
            "E_WIRE_EXPLICIT_LOAN_OWNER_WRITE",
        ),
        (
            "P|2|V|0|0|0|0|3|-|-|1|0",
            "E_WIRE_UNPROVEN_EXCEPTION_OR_CONDITIONAL",
        ),
        (
            "P|2|V|0|0|0|0|3|-|-|0|1",
            "E_WIRE_UNPROVEN_EXCEPTION_OR_CONDITIONAL",
        ),
    ] {
        let wire = lifecycle_manifest(&[
            "P|1|I|1|0|1|0|2|-|-|0|0",
            operation,
            "P|3|E|1|0|0|0|4|-|-|0|0",
            "P|4|R|0|0|0|0|-|-|-|0|0",
        ]);
        assert_eq!(
            analyze_manifest(&wire).unwrap_err(),
            BridgeError::Invalid(expected)
        );
    }
}

#[test]
fn possible_loan_on_one_branch_blocks_conflicting_join_operation() {
    for edges in ["2,3", "3,2"] {
        let condition = format!("P|1|C|0|0|0|0|{edges}|-|-|0|0");
        let wire = lifecycle_manifest(&[
            &condition,
            "P|2|I|1|0|1|0|4|-|-|0|0",
            "P|3|V|0|0|0|0|4|-|-|0|0",
            "P|4|V|0|0|0|0|5|-|0|0|0",
            "P|5|R|0|0|0|0|-|-|-|0|0",
        ]);
        assert_eq!(
            analyze_manifest(&wire).unwrap_err(),
            BridgeError::Invalid("E_WIRE_EXPLICIT_LOAN_OWNER_READ")
        );
    }
}

#[test]
fn explicit_end_restores_owner_access_before_trap() {
    let wire = lifecycle_manifest(&[
        "P|1|I|1|0|1|0|2|-|-|0|0",
        "P|2|E|1|0|0|0|3|-|-|0|0",
        "P|3|S|0|0|0|0|4|-|0|1|0",
        "P|4|R|0|0|0|0|-|-|-|0|0",
    ]);
    assert!(analyze_manifest(&wire).is_ok());
}
