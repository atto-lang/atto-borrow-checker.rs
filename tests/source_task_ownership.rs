use atto_borrow_checker::source_precheck_v1::{check_source, Severity};

fn errors(source: &str) -> Vec<String> {
    let source = format!("define class Ticket as pub let int number; end\n{source}");
    check_source(&source)
        .unwrap()
        .into_iter()
        .filter(|finding| finding.severity == Severity::Error)
        .map(|finding| finding.code)
        .collect()
}

fn local(body: &str) -> Vec<String> {
    errors(&format!(
        "pub susp fnc run():int {{ val ticket=new Ticket(42); {body} }}"
    ))
}

#[test]
fn move_occurs_at_submission_even_when_child_only_reads() {
    for task in ["task", "task<int>"] {
        let spawn = format!("val job={task} {{ return ticket.number; }};");
        assert!(local(&format!("{spawn} return await job;")).is_empty());
        assert_eq!(
            local(&format!("{spawn} return ticket.number;")),
            ["E_MOVED"]
        );
        assert_eq!(
            local(&format!(
                "{spawn} val next=task {{return ticket.number;}}; return await next;"
            )),
            ["E_MOVED"]
        );
    }
    assert_eq!(
        local("val job=task<int> { return use_it(take! ticket); }; return ticket.number;"),
        ["E_MOVED"]
    );
}

#[test]
fn both_typed_declaration_orders_create_a_single_owner() {
    for declaration in ["Ticket pass", "pass: Ticket"] {
        assert_eq!(
            errors(&format!(
                "susp fnc main():int {{ val {declaration}=new Ticket(1);
                val child=task<int> {{return pass.number;}}; return pass.number; }}"
            )),
            ["E_MOVED"]
        );
    }
}

#[test]
fn an_unrelated_child_does_not_end_a_live_parent_loan() {
    let body = "val view=borrow! ticket; val one=task {return 0;};
        val two=task {return ticket.number;};";
    assert_eq!(local(&format!("{body} return view.number;")), ["E_BORROW"]);
    assert!(local(&format!("{body} return await two;")).is_empty());
}

#[test]
fn only_live_aliases_conflict() {
    let before = "val view=borrow! ticket;";
    let spawn = "val job=task { return ticket.number; };";
    assert_eq!(
        local(&format!("{before} {spawn} return view.number;")),
        ["E_BORROW"]
    );
    assert!(local(&format!(
        "{before} print(view.number); {spawn} return await job;"
    ))
    .is_empty());
    assert_eq!(
        local(&format!(
            "{before} return await task {{return view.number;}};"
        )),
        ["E_BORROW"]
    );
}

#[test]
fn member_names_inline_tasks_shadowing_and_scalars_do_not_transfer_the_outer_owner() {
    for body in [
        "val n=sync task<int> {return ticket.number;}; return n + ticket.number;",
        "val job=task {return record.ticket;}; return ticket.number;",
        "val job=task {val ticket=new Ticket(9); return ticket.number;}; return ticket.number;",
        "val job=task {return 42;}; return ticket.number;",
        "val n=4; val job=task {return n;}; return n;",
        "val job=task {return ticket.number;}; return other.ticket;",
    ] {
        assert!(local(body).is_empty(), "{body}");
    }
}

#[test]
fn task_capture_cannot_upgrade_a_loan() {
    assert_eq!(
        errors("fnc hold(Ticket t):Future<int> { return task<int>{return t.number;}; }"),
        ["E_BORROW"]
    );
    let call = |arg: &str| {
        errors(&format!(
            "fnc hold(rebind Ticket t):Future<int> {{ return task<int>{{return t.number;}}; }}
         fnc run():Future<int>{{val x=new Ticket(8); return hold({arg});}}"
        ))
    };
    for arg in ["x", "borrow! x"] {
        assert_eq!(call(arg), ["E_OWNERSHIP"]);
    }
    assert!(call("take! x").is_empty());
}

#[test]
fn a_returned_owner_or_closure_requires_transfer_only_if_it_keeps_the_argument() {
    let call = |result: &str, expression: &str| {
        errors(&format!(
            "fnc save(rebind Ticket p):{result} {{return {expression};}}
         fnc run():void{{val x=new Ticket(3); save(borrow! x);}}"
        ))
    };
    assert_eq!(call("Ticket", "p"), ["E_OWNERSHIP"]);
    assert_eq!(
        call("(fnc(int) => int)", "|int n| -> p.number + n"),
        ["E_OWNERSHIP"]
    );
    assert!(call("int", "p.number").is_empty());
    assert!(call("(fnc(int) => int)", "|int p| -> p").is_empty());
}

#[test]
fn every_branch_must_replace_the_incoming_owner_before_a_loan_can_be_returned() {
    for (body, all) in [
        ("set p <- new Ticket(42);", true),
        ("if b do set p <- new Ticket(42); fi", false),
        (
            "if b do set p <- new Ticket(42); else set p <- new Ticket(43); fi",
            true,
        ),
        (
            "if b do set p <- new Ticket(42); else if c do set p <- new Ticket(43); fi fi",
            false,
        ),
        ("if (b) { set p <- new Ticket(42); }", false),
        ("if (b) { set p <- new Ticket(42); } else if (c) { set p <- new Ticket(4); }", false),
        ("if (b) { set p <- new Ticket(42); } else if (c) { set p <- new Ticket(4); } else { set p <- new Ticket(5); }", true),
        ("set p <- renew(take! p);",false),
        (
            "if (b) { set p <- new Ticket(42); } else { set p <- new Ticket(43); }",
            true,
        ),
    ] {
        for transfer in ["return take! p;", "return p;"] {
            let source=format!("fnc choose(rebind Ticket p, bool b, bool c):Ticket {{ {body} {transfer} }}
                fnc main():int {{val owner=new Ticket(4); val r=choose(owner,true,false); return r.number;}}");
            let found = errors(&source);
            if all {
                assert!(found.is_empty(), "{source}: {found:?}");
            } else {
                assert_eq!(found, ["E_OWNERSHIP"], "{source}");
            }
        }
    }
}

#[test]
fn a_replacement_only_becomes_available_after_its_initializer() {
    let run = |rhs: &str| {
        errors(&format!(
            "fnc change(rebind Ticket p):int {{ set p <- {rhs}; return p.number; }}"
        ))
    };
    assert!(run("renew(take! p)").is_empty());
    assert_eq!(run("renew(take! p, p.number)"), ["E_MOVED"]);
}

#[test]
fn replacement_and_field_write_permissions_are_independent() {
    for mode in ["", "mut "] {
        assert_eq!(
            errors(&format!(
                "fnc change({mode}Ticket p):void{{set p <- new Ticket(2);}}"
            )),
            ["E_IMMUTABLE_REBIND"]
        );
    }
    assert!(errors("fnc change(rebind Ticket p):void{set p <- new Ticket(2);}").is_empty());
    assert!(errors("fnc change(mut Ticket p):void{set p.number <- 2;}").is_empty());
}

#[test]
fn parameter_permissions_do_not_mask_operators_in_keyword_free_signatures() {
    for permission in ["mut", "rebind", "rebind mut"] {
        for op in ["borrow", "copy", "take", "share"] {
            for member in [
                "define interface Reader as read(P): int; end",
                "define class Reader as pub read(P): int { return 1; } end",
                "fnc run(): void { val callback=|P| -> 1; }",
            ] {
                let source = member.replace('P', &format!("{permission} {op}! Ticket t"));
                assert_eq!(
                    errors(&source),
                    ["E_OWNERSHIP_OPERATOR_IN_SIGNATURE"],
                    "{source}"
                );
            }
        }
    }
}

#[test]
fn lambda_parameter_operators_are_distinct_from_body_arguments() {
    for op in ["take", "borrow", "copy", "share"] {
        assert_eq!(
            local(&format!("val f=|{op}! Ticket x| -> x.number; return 0;")),
            ["E_OWNERSHIP_OPERATOR_IN_SIGNATURE"]
        );
    }
    assert!(local("val f=|Ticket x| -> inspect(borrow! x); return 0;").is_empty());
}
