//! Every output format of `atto-borrow-check` must report the same thing.

mod common;

use atto_borrow_checker::wire_v1::{parse_json, Json};
use common::*;
use std::fs;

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

/// SARIF paths are URIs, so undo the escaping before comparing.
fn decode_uri(uri: &str) -> String {
    let text = uri.strip_prefix("file://").unwrap_or(uri).as_bytes();
    let mut bytes = Vec::new();
    let mut at = 0;
    while at < text.len() {
        if text[at] == b'%' {
            let digits = std::str::from_utf8(&text[at + 1..at + 3]).unwrap();
            bytes.push(u8::from_str_radix(digits, 16).unwrap());
            at += 3;
        } else {
            assert!(text[at].is_ascii_graphic(), "{uri} is not a URI");
            bytes.push(text[at]);
            at += 1;
        }
    }
    String::from_utf8(bytes).unwrap()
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
                decode_uri(string(get(get(place, "artifactLocation"), "uri"))),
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

/// Change one byte at a time. Some changes are harmless, but none may crash the program.
#[test]
fn no_single_changed_byte_crashes_the_program() {
    let folder = Folder::new("check-bytes");
    let mir = fs::read_to_string(format!("{ROOT}/tests/fixtures/accept-mir.json")).unwrap();
    let source = "import * as m from \"./m\";\nfnc eat(rebind Box b): int { return 1; }\n\
        fnc main(): int {\n  val x = new Box();\n  let int a = eat(take! x) + m.f(1, \"x\");\n  return a;\n}\n";
    let mut random = 0x9E37_79B9_7F4A_7C15_u64;
    for (command, good) in [("verify-mir", mir.as_str()), ("check", source)] {
        for round in 0..60 {
            random ^= random << 13;
            random ^= random >> 7;
            random ^= random << 17;
            let mut bytes = good.as_bytes().to_vec();
            let at = random as usize % bytes.len();
            bytes[at] = b"\0\n\t|\"\\{<(!\xff"[(random >> 32) as usize % 11];
            let output = run(CHECK, &[command, &folder.file("input", &bytes)]);
            assert!(
                matches!(code(&output), 0..=2),
                "round {round}, byte {at}: {output:?}"
            );
            assert!(
                !String::from_utf8_lossy(&output.stderr).contains("panicked"),
                "{output:?}"
            );
        }
    }
}
