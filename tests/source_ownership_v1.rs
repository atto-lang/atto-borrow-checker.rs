//! Source ownership rules. Cases follow atto-spec #1220 and the fixtures in
//! atto-platform-conformance `implicit-borrow` and `borrow-checker-v1`.
//! The second half matters as much as the first: where one file cannot decide,
//! the checker must say nothing.

use atto_borrow_checker::source_precheck_v1::{
    check_source, check_source_with, Severity, SourceOptions,
};

const TYPES: &str = "define class Box as pub let int value = 1; end\n";

/// `(code, line)` of every finding, without the unused-binding warnings.
fn found(source: &str) -> Vec<(String, u32)> {
    check_source(&format!("{TYPES}{source}"))
        .unwrap()
        .into_iter()
        .filter(|finding| finding.severity == Severity::Error)
        .map(|finding| (finding.code, finding.line - 1))
        .collect()
}

fn one(source: &str, code: &str, line: u32) {
    assert_eq!(found(source), [(code.to_string(), line)], "{source}");
}

fn silent(source: &str) {
    assert_eq!(found(source), [], "{source}");
}

fn main_with(body: &str) -> String {
    format!(
        "fnc read(Box b): int {{ return b.value; }}\n\
         fnc bump(mut Box b): void {{ set b.value <- 2; return; }}\n\
         fnc eat(rebind Box b): int {{ return b.value; }}\n\
         fnc both(Box a, rebind Box b): int {{ return a.value; }}\n\
         fnc write_read(mut Box a, Box b): int {{ return b.value; }}\n\
         pub fnc main(): int {{\n{body}\n}}"
    )
}

#[test]
fn actor_receives_check_local_calls_and_move_use_without_module_resolution() {
    let turn = |body: &str| {
        format!("define actor Worker as receive(ActorMail<int> message): void {{ val x = load(message.value); {body} }} end")
    };
    one(
        &turn("consume(mut x);"),
        "E_CALLSITE_MUT_REQUIRES_BORROW",
        1,
    );
    one(&turn("consume(take! x); x.close();"), "E_MOVED", 1);
    silent(&turn("read(x); read(borrow! x); consume(take! x);"));
    silent("fnc body(): void { process.receive(mut self); }");
}

#[test]
fn only_moving_the_incoming_whole_value_requires_transfer() {
    let caller = |body: &str| {
        format!("fnc forward(rebind Box b): void {{ {body} }}\nfnc caller(Box x): void {{ forward(borrow! x); }}")
    };
    one(&caller("send(take! b);"), "E_OWNERSHIP", 2);
    silent(&caller("read(b);"));
    silent(&caller("send(take! b.child);"));
    silent(&caller("set b <- new Box(); send(take! b);"));
}

#[test]
fn ownership_operators_are_rejected_in_every_kind_of_signature() {
    for (declaration, advice) in [
        ("fnc f(borrow! Box b): int { return 1; }", "`T x`"),
        ("fnc f(borrow! mut Box b): int { return 1; }", "`mut T x`"),
        (
            "fnc f(int n, take! Box b) -> int { return 1; }",
            "`rebind T x`",
        ),
        ("fnc f(move! Box b): int { return 1; }", "`rebind T x`"),
        ("fnc f(share! Box b): int { return 1; }", "`Shared<T> x`"),
        ("fnc f(copy!! Box b): int { return 1; }", "`T x`"),
        ("fnc f(b: take! Box): int { return 1; }", "`rebind T x`"),
        ("fnc f(Box b): borrow! Box { return b; }", "`T x`"),
        (
            "susp fnc f<T>(take! Array<Pair<T, int>> b): int { return 1; }",
            "`rebind T x`",
        ),
        (
            "mtd (Box self) f(take! Box b): int { return 1; }",
            "`rebind T x`",
        ),
        (
            "define class C as f(mut self)(borrow! Box b): int { return 1; } end",
            "`T x`",
        ),
        (
            "define class C as pub f(borrow! Shared<Box> b): int { return 1; } end",
            "`T x`",
        ),
        (
            "define class C as pub constructor(take! Box b) { } end",
            "`rebind T x`",
        ),
    ] {
        let findings = check_source(declaration).unwrap();
        assert_eq!(findings.len(), 1, "{declaration}: {findings:?}");
        assert_eq!(findings[0].code, "E_OWNERSHIP_OPERATOR_IN_SIGNATURE");
        assert!(findings[0].message.contains(advice), "{:?}", findings[0]);
    }
    silent(
        "fnc f(Box a, mut Box b, rebind Box c, rebind mut Box d, byval Box e): int { return 1; }",
    );
    // Operators in a default value and in calls are expressions.
    silent("fnc f(Box a = copy! shared): int { return g(take! a, borrow! a.b, borrow! mut c); }");
}

#[test]
fn older_spellings_can_be_downgraded_but_real_errors_cannot() {
    let source = "fnc f(take! Box b): int { return 1; }\n\
                  fnc main(): int { val a = new Box(); f(mut a); val b = take! a; return a.value; }";
    let options = SourceOptions {
        allow_legacy_syntax: true,
    };
    let levels: Vec<_> = check_source_with(source, options)
        .unwrap()
        .into_iter()
        .map(|finding| (finding.code, finding.severity))
        .collect();
    assert_eq!(
        levels,
        [
            (
                "E_OWNERSHIP_OPERATOR_IN_SIGNATURE".into(),
                Severity::Warning
            ),
            ("E_CALLSITE_MUT_REQUIRES_BORROW".into(), Severity::Warning),
            ("E_MOVED".into(), Severity::Error),
        ]
    );
}

#[test]
fn calls_follow_the_declared_parameter() {
    let new = "val x = new Box();\n";
    one(
        &main_with(&format!("{new}bump(mut x); return 0;")),
        "E_CALLSITE_MUT_REQUIRES_BORROW",
        8,
    );
    one(
        &main_with(&format!("{new}bump(mut! x); return 0;")),
        "E_CALLSITE_MUT_REQUIRES_BORROW",
        8,
    );
    one(
        &main_with(&format!("{new}bump(x); return 0;")),
        "E_BORROW_MUT_REQUIRED",
        8,
    );
    one(
        &main_with(&format!("{new}return read(take! x);")),
        "E_BORROW",
        8,
    );
    one(
        &main_with(&format!("{new}return both(x, take! x);")),
        "E_BORROW",
        8,
    );
    one(
        &main_with(&format!("{new}return write_read(borrow! x, x);")),
        "E_BORROW",
        8,
    );
    one(
        &main_with(&format!("{new}return both(b: take! x, a: x);")),
        "E_MOVED",
        8,
    );
    silent(&main_with(&format!(
        "{new}bump(borrow! x); read(x); read(borrow! x); return eat(take! x);"
    )));
    silent(&main_with(&format!(
        "{new}return both(x, new Box()) + write_read(borrow! x, y);"
    )));
}

#[test]
fn a_moved_binding_cannot_be_used_again() {
    let new = "val x = new Box();\n";
    one(
        &main_with(&format!("{new}val y = take! x;\nreturn x.value;")),
        "E_MOVED",
        9,
    );
    one(
        &main_with(&format!(
            "{new}eat(take! x);\nif y do\nread(x);\nfi return 0;"
        )),
        "E_MOVED",
        10,
    );
    one(
        "fnc f(rebind Box b): int { val c = take! b;\nreturn b.value; }",
        "E_MOVED",
        2,
    );
}

#[test]
fn control_flow_that_one_pass_cannot_follow_is_left_alone() {
    for body in [
        // The transfer and the use are on different paths.
        "if c do eat(take! x); return 1; fi return x.value;",
        "if c { return eat(take! x); } return x.value;",
        "if c do eat(take! x); else read(x); fi return 0;",
        "if c return eat(take! x); return x.value;",
        "return c ? eat(take! x) : read(x);",
        "val n = c && eat(take! x) > 0; return x.value;",
        "match c do on A -> eat(take! x); on B -> read(x); end return 0;",
        "defer eat(take! x); return x.value;",
        "val later = || eat(take! x); return x.value;",
        // The name means something else afterwards.
        "eat(take! x); set x <- new Box(); return x.value;",
        "eat(take! x); x = new Box(); return x.value;",
        "eat(take! x); return other.x;",
        "eat(take! x); return pair(x: 1);",
        "eat(take! x); { val x = new Box(); return x.value; }",
    ] {
        silent(&main_with(&format!("val x = new Box();\n{body}")));
    }
}

#[test]
fn unknown_callees_and_bindings_are_left_alone() {
    // Two declarations of one name: an overload, or a function and a method.
    silent(
        "fnc f(Box b): int { return 1; }\nfnc f(mut Box b, int n): int { return 1; }\n\
         fnc main(): int { val x = new Box(); f(x); return f(take! x); }",
    );
    silent("fnc bump(mut Box b): int { return 1; }\nfnc main(): int { val x = new Box(); return x.bump(x); }");
    // An existing loan, a parameter and a scalar need no `borrow!`.
    silent(&main_with("val w = borrow! mut y; bump(w); return 0;"));
    silent("fnc g(mut Box b): int { return 1; }\nfnc f(mut Box b): int { return g(b); }");
    silent("fnc g(mut int n): int { return n; }\nfnc main(): int { val n = 1; return g(n); }");
    // `mut` in patterns and receivers is a declaration.
    silent("define class C as pub let int n = 0; bump(mut self): void { return; } add(mut this)(int n): void { return; } end");
    silent("fnc main(): int { if let Some(mut item) = next() do return item; fi return 0; }");
    // Text and comments are not code.
    silent("fnc main(): string { /* f(mut x) */ return \"take! x; f(mut x)\"; }");
}

#[test]
fn lexical_rules_of_the_spec_grammar() {
    // A template fence may span lines and contain quotes and brackets.
    let source = "fnc main(): int {\n  val q = sql|'SELECT \"a\nFROM (t'|;\n  let int β1 = 0;\n  return 0;\n}";
    let findings = check_source(source).unwrap();
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert_eq!(
        (
            findings[0].code.as_str(),
            findings[0].line,
            findings[0].column
        ),
        ("W_UNUSED_BINDING", 4, 11)
    );
    // Interpolation uses a binding; class fields are not local bindings.
    assert!(
        check_source("fnc main(): string { let int n = 1; return \"n is ${n}\"; }")
            .unwrap()
            .is_empty()
    );
    assert!(
        check_source("define class C as let int n = 1; pub let int m = 2; end")
            .unwrap()
            .is_empty()
    );
    assert!(check_source("a || 'x' || b;").unwrap().is_empty());
}

/// Text from an editor or an MCP client can be anything up to the size limit.
#[test]
fn hostile_nesting_ends_quickly_and_is_reported() {
    let repeat = |before: &str, open: &str, middle: &str, close: &str, after: &str| {
        let room = 1 << 20;
        let count = (room - before.len() - middle.len() - after.len()) / (open.len() + close.len());
        let source = [
            before,
            &open.repeat(count),
            middle,
            &close.repeat(count),
            after,
        ]
        .concat();
        let start = std::time::Instant::now();
        let findings = check_source(&source).unwrap();
        // Generous: an unoptimized build on a busy machine is slow. The
        // rescans that this guards against took minutes.
        assert!(start.elapsed().as_secs() < 60, "{open}");
        findings
            .iter()
            .any(|finding| finding.code == "E_SOURCE_BUDGET")
    };
    assert!(repeat("", "fnc g(Item a): void { ", "", "}", ""));
    let take = "fnc f(rebind Item x): void { f(";
    assert!(repeat(take, "take! x,", "x", "", "); }"));
    // Wide code is not deep code.
    assert!(!repeat(
        "",
        "fnc f(Item x): void { g(take! x); }\n",
        "",
        "",
        ""
    ));
    assert!(!repeat("", "|'a", "", "", ""));
    assert!(!repeat("", "fnc a<", "", "", ""));
}
