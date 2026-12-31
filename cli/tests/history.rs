//! Recording runs with `--log` and `--db`, and reading them back.

mod common;

use atto_borrow_checker::wire_v1::{parse_json, Json};
use common::*;
use std::fs;

const BAD: &str =
    "fnc main(): int {\n  val a = new Box();\n  val b = take! a;\n  return a.value;\n}\n";

fn runs(args: &[&str]) -> Vec<Json> {
    let output = run(CHECK, &[&["history", "--format", "json"], args].concat());
    assert_eq!(code(&output), 0, "{output:?}");
    list(get(&parse_json(&out(&output)).unwrap(), "runs")).to_vec()
}

#[test]
fn both_stores_return_the_same_runs_newest_first() {
    let folder = Folder::new("stores");
    let bad = folder.file("bad.atto", BAD);
    let good = folder.file("good.atto", "fnc main(): int { return 0; }\n");
    let log = folder.0.join("runs.jsonl");
    let db = folder.0.join("runs.db");
    let (log, db) = (log.to_str().unwrap(), db.to_str().unwrap());
    let both = ["--log", log, "--db", db];
    for (label, files, exit) in [
        ("one", vec![&*bad], 1),
        ("two", vec![&*good, &*bad], 1),
        ("three", vec![&*good], 0),
    ] {
        let args = [&["check", "--label", label][..], &both[..], &files[..]].concat();
        assert_eq!(code(&run(CHECK, &args)), exit);
    }
    let from_log = runs(&["--log", log]);
    assert_eq!(from_log, runs(&["--db", db]));
    let labels: Vec<&str> = from_log.iter().map(|r| string(get(r, "label"))).collect();
    assert_eq!(labels, ["three", "two", "one"]);
    let two = &from_log[1];
    assert_eq!(
        (
            number(get(two, "files")),
            number(get(two, "errors")),
            number(get(two, "exit"))
        ),
        (2, 1, 1)
    );
    assert_eq!(number(get(get(two, "codes"), "E_MOVED")), 1);
    assert_eq!(runs(&["--db", db, "--limit", "2"]).len(), 2);

    let output = run(CHECK, &["prune", "--db", db, "--keep", "1"]);
    assert_eq!(
        (code(&output), out(&output).as_str()),
        (0, "removed 2 run(s)\n")
    );
    assert_eq!(runs(&["--db", db]), from_log[..1]);
}

#[test]
fn source_text_is_never_recorded() {
    let folder = Folder::new("privacy");
    let source = format!("// SECRET-IN-COMMENT\n{BAD}");
    let file = folder.file("bad.atto", source);
    let log = folder.0.join("runs.jsonl");
    run(CHECK, &["check", &file, "--log", log.to_str().unwrap()]);
    let text = fs::read_to_string(&log).unwrap();
    assert!(
        text.contains("E_MOVED") && !text.contains("SECRET"),
        "{text}"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&log).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
}

#[test]
fn parallel_writers_lose_nothing() {
    let folder = Folder::new("parallel");
    let file = folder.file("bad.atto", BAD);
    let log = folder.0.join("runs.jsonl");
    let db = folder.0.join("runs.db");
    let args = [
        "check",
        &file,
        "--log",
        log.to_str().unwrap(),
        "--db",
        db.to_str().unwrap(),
    ];
    // The database does not exist yet, so the first writers race to create it.
    let children: Vec<_> = (0..12)
        .map(|_| {
            command(CHECK)
                .args(args)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .unwrap()
        })
        .collect();
    for child in children {
        let output = child.wait_with_output().unwrap();
        assert_eq!(code(&output), 1, "{output:?}");
    }
    assert_eq!(runs(&["--log", args[3]]).len(), 12);
    assert_eq!(runs(&["--db", args[5]]).len(), 12);
}

#[test]
fn a_damaged_line_costs_only_itself() {
    let folder = Folder::new("damaged");
    let file = folder.file("bad.atto", BAD);
    let log = folder.0.join("runs.jsonl");
    let args = ["check", &file, "--log", log.to_str().unwrap()];
    run(CHECK, &args);
    let line = fs::read(&log).unwrap();
    // A writer that stopped halfway leaves half a line without its newline.
    let mut bytes = line.clone();
    bytes.extend(&line[..line.len() / 2]);
    fs::write(&log, bytes).unwrap();
    run(CHECK, &args);
    let output = run(CHECK, &["history", "--log", args[3]]);
    assert_eq!(out(&output).lines().count(), 2, "{output:?}");
    assert!(String::from_utf8_lossy(&output.stderr).contains("skipped 1 damaged"));
}

#[test]
fn a_run_that_cannot_be_recorded_still_prints_and_exits_two() {
    let folder = Folder::new("unwritable");
    let file = folder.file("bad.atto", BAD);
    let foreign = folder.file("foreign.db", "not a database, and longer than one hundred bytes so that SQLite reads a complete header from this file\n");
    let before = fs::read(&foreign).unwrap();
    let missing = folder.0.join("no/such/folder/runs.jsonl");
    let folder_path = folder.0.to_str().unwrap();
    for store in [
        ["--log", missing.to_str().unwrap()],
        ["--log", folder_path],
        ["--db", &foreign],
    ] {
        let output = run(CHECK, &["check", &file, store[0], store[1]]);
        assert_eq!(code(&output), 2, "{store:?}");
        assert!(out(&output).contains("E_MOVED"), "{output:?}");
        assert!(String::from_utf8_lossy(&output.stderr).contains("cannot record this run"));
    }
    assert_eq!(
        fs::read(&foreign).unwrap(),
        before,
        "another file was changed"
    );
}

#[test]
fn another_programs_database_is_left_alone() {
    let folder = Folder::new("foreign");
    let file = folder.file("bad.atto", BAD);
    let path = folder.0.join("other.db");
    let other = rusqlite::Connection::open(&path).unwrap();
    other
        .execute_batch("CREATE TABLE mine (x INTEGER);")
        .unwrap();
    drop(other);
    let before = fs::read(&path).unwrap();
    let output = run(CHECK, &["check", &file, "--db", path.to_str().unwrap()]);
    assert_eq!(code(&output), 2);
    assert!(String::from_utf8_lossy(&output.stderr).contains("not an atto-borrow-check database"));
    assert_eq!(fs::read(&path).unwrap(), before);
}

#[test]
fn large_results_are_counted_in_full_and_stored_in_part() {
    let folder = Folder::new("large");
    let mut source = String::from("fnc main(): int {\n");
    for index in 0..1500 {
        source.push_str(&format!("  let int a{index} = 0;\n"));
    }
    source.push_str("  return 0;\n}\n");
    let file = folder.file("many.atto", source);
    let log = folder.0.join("runs.jsonl");
    run(CHECK, &["check", &file, "--log", log.to_str().unwrap()]);
    let run = &runs(&["--log", log.to_str().unwrap()])[0];
    assert_eq!(number(get(run, "warnings")), 1500);
    assert_eq!(number(get(run, "omittedFindings")), 500);
    assert_eq!(number(get(get(run, "codes"), "W_UNUSED_BINDING")), 1500);
}
