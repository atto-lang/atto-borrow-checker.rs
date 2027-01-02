//! Independently varied controls for the source-level call contracts.
use atto_borrow_checker::source_precheck_v1::{check_source, Severity};

fn errors(source: &str) -> Vec<String> {
    let program = format!("define class Parcel as pub let int id; end\n{source}");
    check_source(&program)
        .unwrap()
        .into_iter()
        .filter(|finding| finding.severity == Severity::Error)
        .map(|finding| finding.code)
        .collect()
}

#[test]
fn a_read_parameter_cannot_be_forwarded_as_an_owner() {
    let body =
        |param: &str, argument: &str| format!("fnc deliver({param}): void {{ post({argument}); }}");
    assert_eq!(errors(&body("Parcel p", "take! p")), ["E_BORROW"]);
    assert_eq!(errors(&body("p: Parcel", "take! p")), ["E_BORROW"]);
    for formal in ["mut Parcel p", "rebind Parcel p", "rebind mut Parcel p"] {
        assert!(errors(&body(formal, "take! p")).is_empty());
    }
    for argument in ["p", "borrow! p", "take! other", "copy! p"] {
        assert!(errors(&body("Parcel p", argument)).is_empty());
    }
}

#[test]
fn replacement_permission_is_independent_of_permission_to_write_fields() {
    for mode in ["", "rebind "] {
        assert_eq!(
            errors(&format!(
                "fnc update({mode}Parcel row): void {{ set row.id <- 4; }}"
            )),
            ["E_MUTABILITY"]
        );
    }
    for mode in ["mut ", "rebind mut "] {
        assert!(errors(&format!(
            "fnc update({mode}Parcel row): void {{ set row.id <- 4; }}"
        ))
        .is_empty());
    }
    assert!(errors("fnc update(rebind Parcel row): void { set row <- new Parcel(4); }").is_empty());
    assert!(errors("fnc same(rebind Parcel row): bool { return row.id == 4; }").is_empty());
    assert!(errors("fnc below(rebind Parcel row): bool { return row.id < -1; }").is_empty());
}

#[test]
fn the_last_use_of_the_loan_decides_when_a_transfer_is_possible() {
    let program = |body: &str| {
        format!(
            "fnc run(): void {{
        val origin = new Parcel(2);
        val other = new Parcel(7);
        const view = borrow! origin;
        {body}
    }}"
        )
    };
    assert_eq!(
        errors(&program("queue(take! origin); print(view.id);")),
        ["E_BORROW"]
    );
    for body in [
        "print(view.id); queue(take! origin);",
        "queue(take! other); print(view.id);",
        "queue(take! origin); print(other.view);",
        "if active do queue(take! origin); else print(view.id); fi",
    ] {
        assert!(errors(&program(body)).is_empty(), "{body}");
    }
}

#[test]
fn exclusive_loan_must_be_live_on_both_sides_of_a_suspension() {
    let caller = |body: &str, mode: &str, arg: &str| {
        format!(
            "susp fnc inspect({mode}Parcel p): void {{ {body} }}
         pub susp fnc main(): void {{ val p = new Parcel(7); await inspect({arg}); }}"
        )
    };
    let after = "await wait(); print(p.id);";
    assert_eq!(
        errors(&caller(after, "mut ", "borrow! p")),
        ["E_SUSPEND_WITH_LIVE_LOAN"]
    );
    assert!(errors(&caller("print(p.id); await wait();", "mut ", "borrow! p")).is_empty());
    assert!(errors(&caller(after, "mut ", "take! p")).is_empty());
    assert!(errors(&caller(after, "", "p")).is_empty());
}

#[test]
fn bodyless_interface_parameters_use_the_declared_contract() {
    let program = |mode: &str, receiver: &str, arg: &str| {
        format!(
            "define interface Handler as
            inspect({mode}Parcel item): int;
         end
         define class Reader implements Handler as
            pub inspect({mode}Parcel item): int {{ return item.id; }}
         end
         fnc call({receiver} target, rebind Parcel input): int {{
             return target.inspect({arg});
         }}"
        )
    };
    for mode in ["rebind ", "rebind mut "] {
        for arg in ["input", "borrow! input"] {
            assert_eq!(errors(&program(mode, "Handler", arg)), ["E_OWNERSHIP"]);
        }
        assert!(errors(&program(mode, "Handler", "take! input")).is_empty());
    }
    assert!(errors(&program("rebind ", "Reader", "input")).is_empty());
    assert!(errors(&program("mut ", "Handler", "borrow! input")).is_empty());
}

#[test]
fn a_mutable_interface_loan_cannot_be_kept_even_without_a_caller() {
    let implementation = |mode: &str, body: &str| {
        format!(
            "define interface Handler as submit({mode}Parcel item): void; end
         define class Buffer implements Handler as
            pub submit({mode}Parcel packet): void {{ {body} }}
         end"
        )
    };
    assert_eq!(
        errors(&implementation("mut ", "post(take! packet);")),
        ["E_OWNERSHIP"]
    );
    assert!(errors(&implementation("mut ", "set packet.id <- 3;")).is_empty());
    assert!(errors(&implementation("rebind mut ", "post(take! packet);")).is_empty());
}
