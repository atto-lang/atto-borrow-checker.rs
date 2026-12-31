//! Runs all four command-line programs as a build or CI job would, and checks that they agree:
//! across output formats, with the case files in `conformance/`, and with and without a cache.
//! Damaged input must be refused with a plain error, never accepted and never a crash.

use atto_borrow_checker::wire_v1::{parse_json, Json};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const CHECK: &str = env!("CARGO_BIN_EXE_atto-borrow-check");
const CONFORM: &str = env!("CARGO_BIN_EXE_atto-borrow-conform");
const LOAN_CFG: &str = env!("CARGO_BIN_EXE_atto-cfg-ssa-check");
const ACTOR_STATE: &str = env!("CARGO_BIN_EXE_verify_actor_state_mir");
const ROOT: &str = env!("CARGO_MANIFEST_DIR");

/// A folder that is removed when the test ends, also when it fails.
struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let path =
            std::env::temp_dir().join(format!("atto-borrow-e2e-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Folder(path)
    }
    fn file(&self, name: &str, text: impl AsRef<[u8]>) -> String {
        let path = self.0.join(name);
        fs::write(&path, text).unwrap();
        path.to_str().unwrap().to_owned()
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn run(program: &str, args: &[&str]) -> Output {
    Command::new(program)
        .args(args)
        .current_dir(ROOT)
        .output()
        .unwrap()
}

fn out(output: &Output) -> String {
    String::from_utf8(output.stdout.clone()).expect("output is UTF-8")
}

fn code(output: &Output) -> i32 {
    output
        .status
        .code()
        .expect("the program must exit, not be killed by a signal")
}

fn get<'a>(value: &'a Json, key: &str) -> &'a Json {
    match value {
        Json::Obj(fields) => {
            &fields
                .iter()
                .find(|(name, _)| name == key)
                .unwrap_or_else(|| panic!("no {key:?} in {value:?}"))
                .1
        }
        other => panic!("not an object: {other:?}"),
    }
}

fn list(value: &Json) -> &[Json] {
    match value {
        Json::Arr(items) => items,
        other => panic!("not an array: {other:?}"),
    }
}

fn string(value: &Json) -> &str {
    match value {
        Json::Str(text) => text,
        other => panic!("not a string: {other:?}"),
    }
}

fn number(value: &Json) -> u64 {
    match value {
        Json::Int(number) => *number,
        other => panic!("not a number: {other:?}"),
    }
}

/// What a finding says, whatever format it was printed in.
type Finding = (String, u64, u64, String, String);

fn text_findings(text: &str) -> Vec<Finding> {
    text.lines()
        .filter(|line| {
            line.contains("]") && (line.contains(": warning[") || line.contains(": error["))
        })
        .map(|line| {
            let (place, rest) = line
                .split_once(if line.contains(": error[") {
                    ": error["
                } else {
                    ": warning["
                })
                .unwrap();
            let (code, message) = rest.split_once("] ").unwrap();
            let mut parts = place.rsplitn(3, ':');
            let column = parts.next().unwrap().parse().unwrap();
            let row = parts.next().unwrap().parse().unwrap();
            (
                parts.next().unwrap().to_owned(),
                row,
                column,
                code.to_owned(),
                message.to_owned(),
            )
        })
        .collect()
}

fn sarif_findings(text: &str) -> Vec<Finding> {
    let document = parse_json(text).unwrap();
    let run = &list(get(&document, "runs"))[0];
    let rules: Vec<&str> = list(get(get(get(run, "tool"), "driver"), "rules"))
        .iter()
        .map(|rule| string(get(rule, "id")))
        .collect();
    list(get(run, "results"))
        .iter()
        .map(|result| {
            let rule = string(get(result, "ruleId"));
            assert!(rules.contains(&rule), "{rule} is used but not described");
            let place = get(&list(get(result, "locations"))[0], "physicalLocation");
            (
                string(get(get(place, "artifactLocation"), "uri")).to_owned(),
                number(get(get(place, "region"), "startLine")),
                number(get(get(place, "region"), "startColumn")),
                rule.to_owned(),
                string(get(get(result, "message"), "text")).to_owned(),
            )
        })
        .collect()
}

#[test]
fn every_format_reports_the_same_findings_and_exit_code() {
    let folder = Folder::new("formats");
    let files = [
        folder.file("clean.atto", "fnc main(): int {\n  return 42;\n}\n"),
        folder.file(
            "unused.atto",
            "fnc main(): int {\n  let int a = 0;\n  let int b = 1;\n  return 42;\n}\n",
        ),
        folder.file("broken.atto", "fnc main(): int {\n  return 42;\n"),
        folder.file(
            "a \"quoted\" \\ é漢🙂 name.atto",
            "fnc main(): int {\n  let int c = 0;\n  return 1;\n}\n",
        ),
    ];
    let paths: Vec<&str> = files.iter().map(String::as_str).collect();
    // All four, only warnings, and nothing to report.
    for (chosen, expected, codes) in [
        (&paths[..], 4, [1, 1]),
        (&paths[1..2], 2, [0, 1]),
        (&paths[..1], 0, [0, 0]),
    ] {
        for (deny, exit) in [(false, codes[0]), (true, codes[1])] {
            let report = |format: &str| {
                let mut args = vec!["check", "--format", format];
                if deny {
                    args.push("--deny-warnings");
                }
                args.extend(chosen);
                let output = run(CHECK, &args);
                assert_eq!(code(&output), exit, "{format} deny={deny} {chosen:?}");
                out(&output)
            };
            let text = text_findings(&report("text"));
            assert_eq!(text.len(), expected, "{text:?}");
            assert_eq!(sarif_findings(&report("sarif")), text);
            parse_json(&report("json")).expect("json output parses");
            let lines = report("jsonl");
            let codes: Vec<String> = lines.lines().map(|line| parse_json(line).expect("each line parses"))
                .filter(|line| matches!(line, Json::Obj(fields) if fields.iter().any(|(name, _)| name == "code")))
                .map(|line| string(get(&line, "code")).to_owned()).collect();
            assert_eq!(
                codes,
                text.iter()
                    .map(|finding| finding.3.clone())
                    .collect::<Vec<_>>()
            );
        }
    }
}

#[test]
#[ignore = "known bug: in any file with an import, method calls on parameters and most locals are reported as W_MISSING_IMPORT"]
fn values_declared_in_the_file_need_no_import() {
    let folder = Folder::new("locals");
    let file = folder.file(
        "locals.atto",
        "import * as math from \"./math\";\n\
         fnc total(Item item): int {\n\
         \x20 let List<int> values = new List<int>();\n\
         \x20 val scale = math.scale();\n\
         \x20 return item.count + values.size() + scale.factor;\n\
         }\n",
    );
    assert_eq!(out(&run(CHECK, &["check", &file])), "");
}

/// SARIF counts lines from 1, and GitHub refuses a report with a line 0.
#[test]
#[ignore = "known bug: a finding about a whole MIR document gets SARIF line 0 and column 0"]
fn sarif_never_points_at_line_zero() {
    let folder = Folder::new("sarif");
    let mir = fs::read_to_string(format!("{ROOT}/tests/fixtures/accept-mir.json")).unwrap();
    let broken = mir.replacen(
        "\"expectedInstructionIds\":[1,",
        "\"expectedInstructionIds\":[9,",
        1,
    );
    assert_ne!(mir, broken);
    let output = run(
        CHECK,
        &[
            "verify-mir",
            "--format",
            "sarif",
            &folder.file("mir.json", broken),
        ],
    );
    assert_eq!(code(&output), 1, "{output:?}");
    for (_, line, column, rule, _) in sarif_findings(&out(&output)) {
        assert!(line >= 1 && column >= 1, "{rule} is at {line}:{column}");
    }
}

#[test]
fn both_case_files_pass_and_a_changed_expectation_fails() {
    let folder = Folder::new("cases");
    for name in ["graph-cases-v1.json", "graph-cases-hybrid-v1.json"] {
        let path = format!("{ROOT}/conformance/{name}");
        let output = run(CONFORM, &["graph-cases", &path]);
        assert_eq!(code(&output), 0, "{}", out(&output));
        assert!(out(&output)
            .lines()
            .all(|line| !line.contains("\"conforms\":false")));

        let corpus = fs::read_to_string(&path).unwrap();
        let wrong = corpus.replacen("\"E_USE_AFTER_MOVE_OR_DROP\"", "\"E_BORROW_CONFLICT\"", 1);
        assert_ne!(corpus, wrong, "{name} has a use-after-move case");
        let output = run(CONFORM, &["graph-cases", &folder.file(name, wrong)]);
        assert_eq!(code(&output), 1);
        assert_eq!(out(&output).matches("\"conforms\":false").count(), 1);
    }
}

/// The checker's own verdicts, handed back as if a compiler had produced them.
#[test]
fn a_compiler_that_agrees_passes_and_one_wrong_answer_fails() {
    let folder = Folder::new("results");
    let corpus = format!("{ROOT}/conformance/graph-cases-v1.json");
    let mut results: Vec<(String, Option<String>)> = Vec::new();
    for line in out(&run(CONFORM, &["graph-cases", &corpus])).lines() {
        let line = parse_json(line).unwrap();
        if matches!(&line, Json::Obj(fields) if fields[0].0 == "summary") {
            continue;
        }
        let verdict = match get(get(&line, "canonical"), "code") {
            Json::Null => None,
            code => Some(string(code).to_owned()),
        };
        results.push((string(get(&line, "case")).to_owned(), verdict));
    }
    let compare = |results: &[(String, Option<String>)]| {
        let lines: String = results.iter().map(|(case, code)| {
            let (verdict, code) = match code {
                None => ("accept", "null".to_owned()),
                Some(code) => ("reject", format!("\"{code}\"")),
            };
            format!("{{\"schema\":\"atto-borrow-graph-results-v1\",\"backend\":\"llvm\",\"case\":\"{case}\",\"verdict\":\"{verdict}\",\"code\":{code}}}\n")
        }).collect();
        code(&run(
            CONFORM,
            &[
                "graph-results",
                &corpus,
                &folder.file("results.jsonl", lines),
                "--require-full",
            ],
        ))
    };
    assert_eq!(compare(&results), 0);
    assert_eq!(
        compare(&results[1..]),
        1,
        "a missing case must fail with --require-full"
    );

    let rejected = results.iter().position(|(_, code)| code.is_some()).unwrap();
    let accepted = results.iter().position(|(_, code)| code.is_none()).unwrap();
    let mut permissive = results.clone();
    permissive[rejected].1 = None;
    assert_eq!(compare(&permissive), 1, "accepting unsafe code must fail");
    let mut strict = results.clone();
    strict[accepted].1 = Some("E_BORROW_CONFLICT".into());
    assert_eq!(compare(&strict), 1, "refusing safe code must fail");
}

#[test]
fn a_damaged_cache_never_changes_a_verdict() {
    let folder = Folder::new("cache");
    let cache = folder.0.join("cache");
    let report = "conformance/examples/backend-report.example.jsonl";
    let verdicts = |args: &[&str]| {
        let output = run(CONFORM, &[&["cross-check", report], args].concat());
        let lines: Vec<String> = out(&output)
            .lines()
            .filter(|line| line.starts_with("{\"line\""))
            .map(str::to_owned)
            .collect();
        (code(&output), lines)
    };
    let fresh = verdicts(&[]);
    assert_eq!(
        fresh.0, 1,
        "the example has one unsafe function that a compiler accepted"
    );
    let cached = ["--cache-dir", cache.to_str().unwrap()];
    assert_eq!(verdicts(&cached), fresh);
    assert_eq!(verdicts(&cached), fresh);

    fn entries(folder: &Path, found: &mut Vec<PathBuf>) {
        for entry in fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                entries(&path, found)
            } else {
                found.push(path)
            }
        }
    }
    let mut files = Vec::new();
    entries(&cache, &mut files);
    assert!(!files.is_empty());
    let first = fs::read(&files[0]).unwrap();
    type Damage<'a> = &'a dyn Fn(&[u8]) -> Vec<u8>;
    let damages: [(&str, Damage); 4] = [
        ("emptied", &|_| Vec::new()),
        ("cut short", &|bytes| bytes[..bytes.len() / 2].to_vec()),
        ("not text", &|_| vec![0xff; 64]),
        ("another entry's content", &|_| first.clone()),
    ];
    for (name, damage) in damages {
        for file in &files {
            let bytes = fs::read(file).unwrap();
            fs::write(file, damage(&bytes)).unwrap();
        }
        assert_eq!(verdicts(&cached), fresh, "cache entries {name}");
    }
}

fn loan_cfg() -> String {
    "ATTO_LOAN_CFG_V1\nF|main|7|7\nP|1|R|0|0|0|0|-|-|0|0|0\nP|2|S|0|0|0|0|1|-|-|0|0\nP|3|E|1|0|0|0|2|-|-|0|0\n\
     P|4|S|0|1|0|0|3|1:0|-|0|0\nP|5|M|1|0|0|0|4|-|-|0|0\nP|6|I|1|0|0|0|5|-|-|0|0\nP|7|S|0|0|0|0|6|-|-|0|0\nEND\n".into()
}

fn guard_report() -> String {
    format!("ATTO_ACTOR_STATE_MIR_V0\t{}\nROOT\t1\t2\nLOAN\t1\tEXCLUSIVE\nREAD\t0\t1\t1\nWRITE\t0\t2\t1\nREAD\t1\t3\t1\nEND\t1\nDONE\n", "a".repeat(64))
}

fn diamond_report() -> String {
    format!("ATTO_ACTOR_STATE_CFG_V1\t{}\nROOT\t1\t2\nLOAN\t1\tEXCLUSIVE\nBLOCK\t0\nBORROW\t1\nBRANCH\tTRUE\t1\t2\nBLOCK\t1\nWRITE\t0\t8\t1\n\
             END\t1\nGOTO\t3\nBLOCK\t2\nREAD\t1\t10\t2\nEND\t1\nGOTO\t3\nBLOCK\t3\nRETURN\nDONE\n", "a".repeat(64))
}

/// Remove, repeat or swap each line of a good compiler report: the program must refuse it.
#[test]
fn compiler_reports_with_a_line_missing_repeated_or_swapped_are_refused() {
    let folder = Folder::new("reports");
    for (program, flags, good, passed) in [
        (LOAN_CFG, vec![], loan_cfg(), "SSA_DIAGNOSTIC_OK main 7 "),
        (
            ACTOR_STATE,
            vec![],
            guard_report(),
            "CANONICAL_ACTOR_GUARD_V0_PASS",
        ),
        (
            ACTOR_STATE,
            vec!["--cfg-v1"],
            diamond_report(),
            "CANONICAL_ACTOR_DIAMOND_V1_PASS",
        ),
    ] {
        let check = |text: &[u8]| {
            let file = folder.file("report", text);
            run(program, &[&flags[..], &[file.as_str()]].concat())
        };
        let output = check(good.as_bytes());
        assert_eq!(code(&output), 0, "{output:?}");
        assert!(out(&output).starts_with(passed), "{output:?}");

        let lines: Vec<&str> = good.lines().collect();
        let mut damaged = vec![
            String::new(),
            good.repeat(2),
            good[..good.len() / 2].to_owned(),
        ];
        for at in 0..lines.len() {
            let mut cut = lines.clone();
            // Leaving out one read or write still describes a valid, shorter guard.
            if !(cut[at].starts_with("READ") || cut[at].starts_with("WRITE")) {
                cut.remove(at);
                damaged.push(cut.join("\n") + "\n");
            }
            if !(lines[at].starts_with("READ") || lines[at].starts_with("WRITE")) {
                let mut twice = lines.clone();
                twice.insert(at, lines[at]);
                damaged.push(twice.join("\n") + "\n");
            }
        }
        for text in damaged {
            let output = check(text.as_bytes());
            assert!(
                matches!(code(&output), 1 | 2),
                "{program} accepted or crashed on:\n{text}\n{output:?}"
            );
            assert!(
                output.stdout.is_empty() && !output.stderr.is_empty(),
                "{output:?}"
            );
        }
        assert!(matches!(code(&check(&[0xff, 0xfe, 0])), 1 | 2));
    }
}

/// Change one byte at a time. Some changes are harmless, but none may crash a program.
#[test]
fn no_single_changed_byte_crashes_a_program() {
    let folder = Folder::new("bytes");
    let mir = fs::read_to_string(format!("{ROOT}/tests/fixtures/accept-mir.json")).unwrap();
    let mut random = 0x9E37_79B9_7F4A_7C15_u64;
    for (program, flags, good) in [
        (LOAN_CFG, vec![], loan_cfg()),
        (ACTOR_STATE, vec!["--cfg-v1"], diamond_report()),
        (CHECK, vec!["verify-mir"], mir),
        (CHECK, vec!["check"], "import * as m from \"./m\";\nfnc main(): int {\n  let int a = m.f(1, \"x\");\n  return a;\n}\n".into()),
    ] {
        for round in 0..40 {
            random ^= random << 13;
            random ^= random >> 7;
            random ^= random << 17;
            let mut bytes = good.clone().into_bytes();
            let at = random as usize % bytes.len();
            bytes[at] = b"\0\n\t|\"\\{9-\xff"[(random >> 32) as usize % 10];
            let file = folder.file("input", &bytes);
            let output = run(program, &[&flags[..], &[file.as_str()]].concat());
            assert!(matches!(code(&output), 0..=2), "round {round}, byte {at}: {output:?}");
            assert!(!String::from_utf8_lossy(&output.stderr).contains("panicked"), "{output:?}");
        }
    }
}
