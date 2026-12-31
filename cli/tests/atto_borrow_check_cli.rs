//! End-to-end tests for the `atto-borrow-check` CLI binary.

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Output};

fn bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_atto-borrow-check"))
}

fn write_fixture(name: &str, contents: &str) -> PathBuf {
    let path =
        std::env::temp_dir().join(format!("atto-borrow-check-{name}-{}", std::process::id()));
    std::fs::write(&path, contents).unwrap();
    path
}

fn run(args: &[&str]) -> Output {
    Command::new(bin()).args(args).output().unwrap()
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[test]
fn check_clean_source_exits_zero_in_text_format() {
    let file = write_fixture("clean.atto", "fnc main(): int {\n  return 42;\n}\n");
    let output = run(&["check", file.to_str().unwrap()]);
    assert_eq!(output.status.code(), Some(0), "{}", stdout(&output));
    assert!(stdout(&output).is_empty());
    let _ = std::fs::remove_file(file);
}

#[test]
fn check_unused_binding_warns_but_exits_zero() {
    let file = write_fixture(
        "unused.atto",
        "fnc main(): int {\n  let int count = 0;\n  return 42;\n}\n",
    );
    let output = run(&["check", file.to_str().unwrap()]);
    assert_eq!(output.status.code(), Some(0));
    assert!(
        stdout(&output).contains("warning[W_UNUSED_BINDING]"),
        "{}",
        stdout(&output)
    );
    // --deny-warnings turns the warning into a failure.
    let output = run(&["check", "--deny-warnings", file.to_str().unwrap()]);
    assert_eq!(output.status.code(), Some(1));
    let _ = std::fs::remove_file(file);
}

#[test]
fn check_unbalanced_delimiter_exits_one() {
    let file = write_fixture("broken.atto", "fnc main(): int {\n  return 42;\n");
    let output = run(&["check", file.to_str().unwrap()]);
    assert_eq!(output.status.code(), Some(1));
    assert!(
        stdout(&output).contains("error[E_UNBALANCED_DELIMITER]"),
        "{}",
        stdout(&output)
    );
    let _ = std::fs::remove_file(file);
}

#[test]
fn check_json_and_jsonl_carry_schema_and_summary() {
    let file = write_fixture(
        "json.atto",
        "import class (a, b), type (d, e), module() from './xyz';\nfnc main(): int {\n  return z.value;\n}\n",
    );
    let output = run(&["check", "--format", "json", file.to_str().unwrap()]);
    assert_eq!(output.status.code(), Some(0));
    let text = stdout(&output);
    assert!(
        text.contains("\"schema\":\"atto-borrow-check-v1\""),
        "{text}"
    );
    assert!(text.contains("\"code\":\"W_MISSING_IMPORT\""), "{text}");
    assert!(text.contains("\"warnings\":1"), "{text}");

    let output = run(&["check", "--format", "jsonl", file.to_str().unwrap()]);
    assert_eq!(output.status.code(), Some(0));
    let text = stdout(&output);
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 2, "one finding plus summary: {lines:?}");
    assert!(lines[0].contains("W_MISSING_IMPORT"));
    assert!(lines[1].contains("\"schema\":\"atto-borrow-check-v1\""));
    let _ = std::fs::remove_file(file);
}

#[test]
fn check_sarif_is_valid_shape_with_rule_and_location() {
    let file = write_fixture("sarif.atto", "fnc main(): int {\n  return 42;\n");
    let output = run(&["check", "--format", "sarif", file.to_str().unwrap()]);
    assert_eq!(output.status.code(), Some(1));
    let text = stdout(&output);
    assert!(text.contains("\"version\":\"2.1.0\""), "{text}");
    assert!(text.contains("\"name\":\"atto-borrow-check\""), "{text}");
    assert!(
        text.contains("\"ruleId\":\"E_UNBALANCED_DELIMITER\""),
        "{text}"
    );
    assert!(text.contains("\"startLine\":1"), "{text}");
    assert!(text.contains("\"level\":\"error\""), "{text}");
    let _ = std::fs::remove_file(file);
}

#[test]
fn usage_errors_exit_two() {
    assert_eq!(run(&[]).status.code(), Some(2));
    assert_eq!(run(&["check"]).status.code(), Some(2));
    assert_eq!(run(&["bogus"]).status.code(), Some(2));
    assert_eq!(
        run(&["check", "--format", "yaml", "x.atto"]).status.code(),
        Some(2)
    );
    assert_eq!(
        run(&["check", "/nonexistent/definitely-missing.atto"])
            .status
            .code(),
        Some(2)
    );
}

#[test]
fn verify_mir_rejects_malformed_document_with_exit_two() {
    let file = write_fixture("bad-mir.json", "{not json");
    assert_eq!(
        run(&["verify-mir", file.to_str().unwrap()]).status.code(),
        Some(2)
    );
    let _ = std::fs::remove_file(file);
}

#[test]
fn verify_mir_accepts_conformant_fixture() {
    let fixture = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../tests/fixtures/accept-mir.json"
    );
    let output = run(&["verify-mir", fixture]);
    assert_eq!(output.status.code(), Some(0), "{}", stdout(&output));
    assert!(stdout(&output).is_empty());
}

#[test]
fn verify_mir_rejects_loan_escape_with_exit_one() {
    let fixture = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../tests/fixtures/reject-mir.json"
    );
    let output = run(&["verify-mir", fixture]);
    assert_eq!(output.status.code(), Some(1), "{}", stdout(&output));
    assert!(
        stdout(&output).contains("error[E_LOAN_ESCAPE]"),
        "{}",
        stdout(&output)
    );
    // JSON format carries the same code.
    let output = run(&["verify-mir", "--format", "json", fixture]);
    assert_eq!(output.status.code(), Some(1));
    assert!(
        stdout(&output).contains("\"code\":\"E_LOAN_ESCAPE\""),
        "{}",
        stdout(&output)
    );
}

#[test]
fn verify_mir_reads_stdin() {
    let mut child = Command::new(bin())
        .args(["verify-mir", "-"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(b"{not json")
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(2));
}
