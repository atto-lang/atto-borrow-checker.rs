//! The shared ownership programs: corpus shape, rendering, and every outcome
//! of the comparison. These are host tests; they run no compiler.

use std::collections::BTreeMap;

use atto_borrow_checker::conformance_v1::{
    code_conforms, is_ownership_code, BackendRecord, EngineMode, LocalVerdict, BACKENDS,
};
use atto_borrow_checker::mir_v1::Producer;
use atto_borrow_checker::ownership_programs_v1::{
    decode, judge, render, Outcome, Programs, Rendered,
};
use atto_borrow_checker::random_ownership_v1;
use atto_borrow_checker::source_ownership_v1::{BORROW, BORROW_MUT_REQUIRED, MOVED};
use atto_borrow_checker::source_precheck_v1::{check_source, Severity};
use atto_borrow_checker::verdict_cache_v1::sha256;
use atto_borrow_checker::wire_v1::{decode_mir, encode_mir, mir_from_program, parse_json, WireMir};
use atto_borrow_checker::{Block, Op, Program, Traits};

const CORPUS: &str = include_str!("../conformance/ownership-programs-v1/programs.json");
const MODE: EngineMode = EngineMode::Hybrid;

fn corpus() -> Programs {
    return decode(&parse_json(CORPUS).unwrap()).unwrap();
}

fn source(programs: &Programs, dialect: &str, id: &str) -> String {
    let case = programs.cases.iter().find(|case| case.id == id).unwrap();
    match render(programs, dialect, case).unwrap() {
        Rendered::Source(source) | Rendered::Linked { source, .. } => return source,
        Rendered::Gap(missing) => panic!("{dialect} cannot write {id}: {missing}"),
    }
}

/// `new`, then an optional move, then an optional use of the moved owner.
fn graph(source: &str, moved: bool, used: bool) -> WireMir {
    let traits = Traits {
        is_copy: false,
        is_send: false,
    };
    let mut operations = vec![Op::Init { owner: 1, traits }];
    if moved {
        operations.push(Op::Move { from: 1, into: 2 });
    }
    if used {
        operations.push(Op::Read { owner: 1 });
    }
    operations.push(Op::Return);
    let program = Program {
        entry: 0,
        blocks: vec![Block {
            id: 0,
            operations,
            successors: vec![],
        }],
    };
    let digest: String = sha256(source.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let producer = Producer {
        compiler_git_sha: "a".repeat(40),
        source_sha256: digest,
        source_unit_id: 1,
        function_id: 1,
    };
    return decode_mir(&encode_mir(&mir_from_program(&program, producer)), "").unwrap();
}

fn record(id: &str, function: &str, code: Option<&str>, mir: Option<WireMir>) -> BackendRecord {
    return BackendRecord {
        backend: "java".into(),
        compiler_git_sha: "a".repeat(40),
        source_path: format!("out/java/{id}.atto"),
        case: None,
        function: function.into(),
        local: LocalVerdict {
            accept: code.is_none(),
            code: code.map(str::to_string),
        },
        mir: mir.ok_or_else(|| "not exported".to_string()),
    };
}

fn outcomes(programs: &Programs, records: &[BackendRecord]) -> BTreeMap<String, Outcome> {
    return judge(programs, "java", "java", records, MODE)
        .unwrap()
        .into_iter()
        .map(|finding| (finding.case, finding.outcome))
        .collect();
}

#[test]
fn the_corpus_is_balanced_and_names_real_compilers() {
    let programs = corpus();
    assert!(programs.cases.len() >= 90, "corpus shrank");
    let rejects = programs
        .cases
        .iter()
        .filter(|case| case.diagnostic.is_some())
        .count();
    assert!(rejects >= 21 && programs.cases.len() - rejects >= 20);
    for case in &programs.cases {
        let prefix = if case.diagnostic.is_some() {
            "reject-"
        } else {
            "ok-"
        };
        assert!(case.id.starts_with(prefix), "{}", case.id);
    }
    for dialect in programs.dialects.keys() {
        assert!(dialect == "spec" || BACKENDS.contains(&dialect.as_str()));
    }
    // Dropping coverage must be a visible edit here, not a side effect.
    let gaps = |dialect: &str| {
        programs
            .cases
            .iter()
            .filter(|case| matches!(render(&programs, dialect, case), Ok(Rendered::Gap(_))))
            .count()
    };
    // The cases in which an actor is sent an object. The C++ compiler also refuses every
    // `susp` declaration (8 cases), and has no `<-` (1 case).
    for (dialect, count) in [
        ("java", 0),
        ("llvm", 28),
        ("rs", 19),
        ("cranelift", 0),
        ("net", 0),
    ] {
        assert_eq!(gaps(dialect), count, "{dialect}");
    }
}

#[test]
fn rendering_spells_operations_and_includes_only_the_helpers_in_use() {
    let programs = corpus();
    let llvm = source(&programs, "llvm", "reject-shared-then-exclusive");
    assert!(llvm.contains("return mixed_rev(rt borrow c, rt mut borrow c);"));
    assert!(llvm.contains("fnc mixed_rev("));
    assert!(!llvm.contains("fnc mixed(") && !llvm.contains("fnc look("));
    let rs = source(&programs, "rs", "ok-named-write-loan");
    assert!(rs.contains("val w = borrow! mut c;"));
    for dialect in programs.dialects.keys() {
        for case in &programs.cases {
            let texts = match render(&programs, dialect, case).unwrap() {
                Rendered::Source(text) => vec![text],
                Rendered::Linked { source, library } => vec![source, library],
                Rendered::Gap(_) => vec![],
            };
            for text in texts {
                assert!(!text.contains("<<") && !text.contains('$'), "{text}");
            }
        }
    }
}

/// The source rules see one file and stay silent when unsure, so silence on a
/// rejected program is fine. A finding must agree with the expected answer.
#[test]
fn the_source_rules_never_contradict_the_expected_verdicts() {
    let programs = corpus();
    let mut confirmed = 0;
    for case in &programs.cases {
        let Rendered::Source(text) = render(&programs, "spec", case).unwrap() else {
            continue;
        };
        for finding in check_source(&text).unwrap() {
            if finding.severity != Severity::Error {
                continue;
            }
            let expected = case.diagnostic.as_deref().unwrap_or_else(|| {
                panic!("{}: {} on a valid program", case.id, finding.code);
            });
            assert!(code_conforms(&finding.code, expected), "{}", case.id);
            confirmed += 1;
        }
    }
    assert!(confirmed >= 5, "only {confirmed} findings");
}

/// A compiler that uses the source rules' code for a missing `borrow!` must be
/// compared, not filed as an error that has nothing to do with ownership.
#[test]
fn the_registry_knows_the_ownership_codes_of_the_source_rules() {
    for code in [BORROW, BORROW_MUT_REQUIRED, MOVED] {
        assert!(is_ownership_code(code), "{code}");
    }
    assert!(code_conforms(BORROW_MUT_REQUIRED, "E_MUT_LOAN_REQUIRED"));
    assert!(!code_conforms(BORROW_MUT_REQUIRED, "E_BORROW_CONFLICT"));
}

#[test]
fn verdicts_codes_and_graphs_are_compared_separately() {
    let programs = corpus();
    let moved = "reject-read-after-move";
    let text = source(&programs, "java", moved);
    let bad = || Some(graph(&text, true, true));
    let good = || Some(graph(&text, true, false));
    for (code, mir, expected) in [
        (Some("E_MOVED"), bad(), Outcome::Pass),
        (Some("E_MOVED"), None, Outcome::PassWithoutGraph),
        (Some("E_MOVED"), good(), Outcome::GraphDisagrees),
        (Some("E_BORROW"), bad(), Outcome::WrongCode),
        (None, bad(), Outcome::WrongVerdict),
    ] {
        let found = outcomes(&programs, &[record(moved, "main", code, mir)]);
        assert_eq!(found[moved], expected, "{code:?}");
        assert_eq!(found["ok-move"], Outcome::Missing);
    }
    let ok = "ok-move";
    let found = outcomes(&programs, &[record(ok, "main", Some("E_MOVED"), None)]);
    assert_eq!(found[ok], Outcome::WrongVerdict);
}

#[test]
fn a_program_that_was_not_analysed_is_a_failure() {
    let programs = corpus();
    let id = "reject-loan-after-move";
    let early = [record(id, "<module>", Some("E_SYNTAX"), None)];
    assert_eq!(outcomes(&programs, &early)[id], Outcome::NotAnalysed);
    // A rejected helper must not pass for the expected rejection of `main`.
    let helper = [
        record(id, "look", Some("E_MOVED"), None),
        record(id, "main", Some("E_MOVED"), None),
    ];
    assert_eq!(outcomes(&programs, &helper)[id], Outcome::NotAnalysed);
    let without_main = [record(id, "look", None, None)];
    assert_eq!(outcomes(&programs, &without_main)[id], Outcome::Missing);
}

#[test]
fn a_known_failure_must_be_removed_once_it_is_fixed() {
    let id = "ok-move";
    let with_known = CORPUS.replacen(
        "\"dialects\": {\n",
        &format!("\"dialects\": {{\n    \"js\": {{\"status\": \"test\", \"known\": {{\"{id}\": \"why\"}},"),
        1,
    );
    // The rest of the new dialect is a copy of the first one.
    let start = CORPUS.find("\"spell\"").unwrap();
    let end = CORPUS[start..].find("\n    },").unwrap() + start;
    let head = with_known.find("\"why\"},").unwrap() + "\"why\"},".len();
    let text = format!(
        "{}{}\n    }},\n{}",
        &with_known[..head],
        &CORPUS[start..end],
        &with_known[head..]
    );
    let programs = decode(&parse_json(&text).unwrap()).unwrap();
    let outcome = |code: Option<&str>| {
        let mut record = record(id, "main", code, None);
        record.backend = "js".into();
        let findings = judge(&programs, "js", "js", &[record], MODE).unwrap();
        return findings.iter().find(|f| f.case == id).unwrap().outcome;
    };
    assert_eq!(outcome(Some("E_MOVED")), Outcome::KnownFailure);
    assert_eq!(outcome(None), Outcome::KnownFailureFixed);
    assert!(!Outcome::KnownFailure.fails(true));
    assert!(Outcome::KnownFailureFixed.fails(false));
}

#[test]
fn a_report_that_is_not_about_this_corpus_is_refused() {
    let programs = corpus();
    let refused = |records: &[BackendRecord]| {
        return judge(&programs, "java", "java", records, MODE)
            .err()
            .expect("must be refused")
            .message;
    };
    let ok = record("ok-move", "main", None, None);
    assert!(refused(&[ok.clone(), ok.clone()]).contains("repeated"));
    assert!(refused(&[record("ok-other", "main", None, None)]).contains("not a program"));
    let mut other = ok.clone();
    other.backend = "llvm".into();
    assert!(refused(std::slice::from_ref(&other)).contains("expected \"java\""));
    // Unless that compiler is the one that was asked, with this dialect.
    assert!(judge(&programs, "java", "llvm", &[other], MODE).is_ok());
    assert!(judge(&programs, "java", "llvm", std::slice::from_ref(&ok), MODE).is_err());
    let mut commit = record("ok-move-chain", "main", None, None);
    commit.compiler_git_sha = "b".repeat(40);
    assert!(refused(&[ok, commit]).contains("mixes"));
    let stale = Some(graph("other bytes", true, false));
    assert!(refused(&[record("ok-move", "main", None, stale)]).contains("other source bytes"));
}

#[test]
fn a_corpus_with_a_silent_omission_is_refused() {
    for (from, to) in [
        ("\"lend\": \"rt borrow $1\",", ""),
        (
            "\"diagnostic\": \"E_BORROW_CONFLICT\"",
            "\"diagnostic\": \"E_TYPE\"",
        ),
        ("<<take c>>", "<<steal c>>"),
        ("\"id\": \"ok-move\"", "\"id\": \"../ok-move\""),
        ("\"id\": \"ok-move\"", "\"id\": \"ok-move-chain\""),
    ] {
        let text = CORPUS.replacen(from, to, 1);
        assert_ne!(text, CORPUS, "{from}");
        assert!(decode(&parse_json(&text).unwrap()).is_err(), "{from}");
    }
}

#[test]
fn random_programs_use_the_same_format_and_repeat_for_a_seed() {
    let document = parse_json(CORPUS).unwrap();
    let random = |dialect: &str, seed: u64, count: usize| {
        random_ownership_v1::corpus(&document, dialect, seed, count)
    };
    for dialect in ["rs", "llvm", "java", "cranelift"] {
        let json = random(dialect, 1, 400).unwrap();
        assert_eq!(json, random(dialect, 1, 400).unwrap());
        assert_ne!(json, random(dialect, 2, 400).unwrap());
        let programs = decode(&json).unwrap();
        assert!(programs.dialects.values().all(|d| d.known.is_empty()));
        let count = |fits: &dyn Fn(Option<&str>) -> bool| {
            programs
                .cases
                .iter()
                .filter(|case| fits(case.diagnostic.as_deref()))
                .count()
        };
        assert_eq!(count(&|code| code.is_none()), 200);
        assert!(count(&|code| code == Some(random_ownership_v1::MOVED)) >= 50);
        assert!(count(&|code| code == Some(random_ownership_v1::CONFLICT)) >= 20);
        let uses = |text: &str| {
            programs
                .cases
                .iter()
                .any(|case| case.main.iter().any(|line| line.trim().starts_with(text)))
        };
        // What `random_skip` lists for the dialect, and nothing else, is absent.
        assert!(uses("break;") && uses("continue;") && uses("for (let int n"));
        let arrows = dialect != "llvm";
        assert_eq!(uses("set c") && uses("<<bind "), arrows);
        let sends = ["java", "cranelift"].contains(&dialect);
        assert_eq!(uses("<<send "), sends);
        assert_eq!(uses("<<send mail>>"), sends);
        assert_eq!(uses("let mut C c0 = <<take mail>>;"), sends);
        for text in ["throw ", "try {", "} finally {"] {
            assert_eq!(uses(text), dialect != "llvm", "{text}");
        }
        assert_eq!(uses("<<loan ") && uses("<<loan_mut "), dialect != "java");
        assert_eq!(uses("set c0 <- new C();"), dialect != "llvm");
        assert_eq!(uses("do match k over"), dialect != "llvm");
        let values = ["java", "cranelift"].contains(&dialect);
        assert_eq!(
            uses("set k <- if k >") && uses("set k <- match k over"),
            values
        );
        for text in ["beside(<<lend ", "beside_mut(<<lend_mut "] {
            assert_eq!(uses(&format!("set k <- k + {text}")), values, "{text}");
        }
        for line in programs.cases.iter().flat_map(|case| &case.main) {
            // atto-spec chapter 27: an arm of a value `if` is pure.
            let arms = line.split_once("if k > ").map_or("", |(_, rest)| rest);
            let value = arms.contains(" then ");
            assert!(!value || !arms.contains("lend_mut"), "{line}");
        }
        for case in &programs.cases {
            let text = render(&programs, dialect, case).unwrap();
            assert!(!matches!(text, Rendered::Gap(_)), "{}", case.id);
        }
    }
    assert!(random("rs", 1, 0).is_err());
    assert!(random("rs", 1, random_ownership_v1::MAX_CASES + 1).is_err());
    assert!(random("cobol", 1, 1).is_err());
}

#[test]
fn a_program_contains_only_the_methods_it_calls() {
    let value = CORPUS.replacen("return both(<<lend c>>, <<lend c>>);", "return c.sum();", 1);
    let programs = decode(&parse_json(&value).unwrap()).unwrap();
    let text = |index: usize| match render(&programs, "rs", &programs.cases[index]).unwrap() {
        Rendered::Source(text) => text,
        other => panic!("{other:?}"),
    };
    assert!(text(0).contains("  pub fnc sum(): int { return self.x + self.y; }\nend\n"));
    assert!(!text(0).contains("grow"));
    assert!(!text(1).contains("sum"));
}

#[test]
fn random_skip_names_known_parts_and_gives_a_reason() {
    let with = |value: &str| {
        let part = format!("\"random_skip\": {{\n        \"match\": {value}");
        let changed = CORPUS.replacen(
            "\"random_skip\": {\n        \"match\": \"the C++ compiler has no match statement\"",
            &part,
            1,
        );
        assert_ne!(changed, CORPUS);
        return decode(&parse_json(&changed).unwrap()).is_ok();
    };
    assert!(with("\"why\""));
    assert!(!with("null"));
    assert!(!with("\"why\", \"lend\": \"why\""));
}

/// Java and Graal do not let an actor use a class of its own file.
#[test]
fn a_java_program_with_an_actor_has_its_class_in_a_second_file() {
    let programs = corpus();
    let case = |id: &str| programs.cases.iter().find(|case| case.id == id).unwrap();
    let id = "reject-mail-taken-twice";
    let Rendered::Linked { source, library } = render(&programs, "java", case(id)).unwrap() else {
        panic!("one file");
    };
    assert!(source.starts_with(&format!("import class C from \"./library/{id}.atto\";\n")));
    assert!(
        source.contains("import fnc eat from ")
            && source.contains("imports::eat(take! mail.value)")
    );
    assert!(source.contains("define actor Worker as") && !source.contains("define class"));
    assert!(library.starts_with("pub define class C as\n") && library.contains("\npub fnc eat("));
    assert!(!library.contains("actor") && !library.contains("main"));
    // The same case is one file elsewhere, and so is a Java program without an actor.
    for (dialect, id) in [("cranelift", id), ("java", "reject-read-after-move")] {
        let text = render(&programs, dialect, case(id)).unwrap();
        assert!(matches!(text, Rendered::Source(_)), "{dialect} {id}");
    }
}

/// A rule that only one compiler has may refuse a program, but never excuses
/// an accepted one or another diagnostic.
#[test]
fn a_known_code_excuses_only_a_refusal_with_that_code() {
    let programs = corpus();
    let outcome = |id: &str, code: Option<&str>| {
        return outcomes(&programs, &[record(id, "main", code, None)])[id];
    };
    let (ok, reject) = ("ok-shared-twice", "reject-read-after-move");
    assert_eq!(outcome(ok, Some("E_LOAN_SUSPEND")), Outcome::KnownFailure);
    assert_eq!(
        outcome(reject, Some("E_LOAN_SUSPEND")),
        Outcome::KnownFailure
    );
    assert_eq!(outcome(ok, Some("E_MOVED")), Outcome::WrongVerdict);
    assert_eq!(outcome(reject, None), Outcome::WrongVerdict);
    assert_eq!(outcome(ok, None), Outcome::PassWithoutGraph);
}
