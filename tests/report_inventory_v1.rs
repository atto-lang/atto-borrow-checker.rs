use std::io::Write;
use std::process::{Command, Output, Stdio};

use atto_borrow_checker::conformance_v1::ReportInventory;
use atto_borrow_checker::wire_v1::parse_json;

const EXAMPLE_REPORT: &str = include_str!("../conformance/examples/backend-report.example.jsonl");
const ENTRY: &str = "fixtures/borrow-checker-v1/pass/take.atto";
const PROVIDER: &str = "fixtures/borrow-checker-v1/fail/take.atto";
const COMPILER: &str = "0000000000000000000000000000000000000000";
const ENTRY_HASH: &str = "1111111111111111111111111111111111111111111111111111111111111111";
const PROVIDER_HASH: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

fn source(unit: u64, path: &str, sha: &str, functions: &str) -> String {
    format!(
        r#"{{"sourceUnitId":{unit},"sourcePath":"{path}","sourceSha256":"{sha}","functions":[{functions}]}}"#
    )
}

fn inventory(sources: &[&str]) -> String {
    format!(
        r#"{{"schema":"atto-borrow-report-inventory-v1","backend":"java","compilerGitSha":"{COMPILER}","sources":[{}]}}"#,
        sources.join(",")
    )
}

const MAIN: &str = r#"{"functionId":1,"function":"main"}"#;

#[test]
fn inventory_requires_unambiguous_expected_records() {
    let entry = source(1, ENTRY, ENTRY_HASH, MAIN);
    let no_functions = source(1, ENTRY, ENTRY_HASH, "");
    for (doc, field) in [
        (inventory(&[]), "sources"),
        (inventory(&[&no_functions]), "sources"),
        (inventory(&[&entry, &entry]), "sources[1].sourceUnitId"),
        (
            inventory(&[&entry, &source(2, ENTRY, ENTRY_HASH, MAIN)]),
            "sources[1].sourcePath",
        ),
        (
            inventory(&[&source(1, ENTRY, ENTRY_HASH, &format!("{MAIN},{MAIN}"))]),
            "sources[0].functions[1].functionId",
        ),
        (
            inventory(&[&source(1, ENTRY, "abc", MAIN)]),
            "sources[0].sourceSha256",
        ),
        (
            inventory(&[&entry]).replace("\"schema\":", "\"extra\":0,\"schema\":"),
            "extra",
        ),
    ] {
        let doc = parse_json(&doc).unwrap();
        assert_eq!(ReportInventory::decode(&doc).unwrap_err().at, field);
    }
}

fn cross_check(report: &str, flags: &[&str]) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_atto-borrow-conform"))
        .args(["cross-check", "-"])
        .args(flags)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(report.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

#[test]
fn release_cross_check_binds_provider_bytes_and_function_coverage() {
    let dir =
        std::env::temp_dir().join(format!("atto-borrow-inventory-{}.json", std::process::id()));
    let path = dir.to_str().unwrap();
    let mut examples = EXAMPLE_REPORT.lines();
    let provider = examples
        .next()
        .unwrap()
        .replace(ENTRY_HASH, PROVIDER_HASH)
        .replace("\"sourceUnitId\":1", "\"sourceUnitId\":2");
    let entry = examples.next().unwrap();
    let entry_unit = source(1, ENTRY, ENTRY_HASH, MAIN);
    let provider_unit = source(2, PROVIDER, &PROVIDER_HASH.to_uppercase(), MAIN);
    let constants_unit = source(3, "constants.atto", ENTRY_HASH, "");
    let doc = inventory(&[&entry_unit, &provider_unit, &constants_unit]);
    let mut file = std::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&dir)
        .unwrap();
    file.write_all(doc.as_bytes()).unwrap();
    drop(file);

    let flags = ["--source-inventory", path];
    let complete = format!("{provider}\n{entry}");
    let output = cross_check(&complete, &flags);
    assert!(output.status.success(), "{output:?}");
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("\"sourceInventoryChecked\":true"));
    assert!(stdout.contains("\"requireAgreement\":true"));

    let stale = complete.replace(PROVIDER_HASH, ENTRY_HASH);
    assert!(cross_check(&stale, &["--require-agreement"])
        .status
        .success());
    let no_mir = provider.split_once(",\"mir\":").unwrap().0.to_string()
        + r#", "mirUnavailable":"unlowered"}"#;
    for (report, error) in [
        (stale, "sourceSha256 differs from inventory"),
        (entry.to_string(), "missing function"),
        (format!("{complete}\n{provider}"), "duplicate functionId"),
        (
            complete.replace("\"functionId\":1", "\"functionId\":9"),
            "unexpected or duplicate functionId",
        ),
        (
            complete.replace("\"sourceUnitId\":2", "\"sourceUnitId\":9"),
            "unknown sourceUnitId",
        ),
        (
            complete.replace(PROVIDER, "vendor/wrong.atto"),
            "sourcePath",
        ),
        (
            complete.replace("\"function\":\"main\"", "\"function\":\"other\""),
            "differs from inventory",
        ),
        (
            complete.replace(COMPILER, &"a".repeat(40)),
            "compilerGitSha differs from source inventory",
        ),
        (
            complete.replace("\"backend\":\"java\"", "\"backend\":\"rs\""),
            "backend",
        ),
        (
            format!("{no_mir}\n{entry}"),
            "requires MIR for each report record",
        ),
    ] {
        let output = cross_check(&report, &flags);
        assert_eq!(output.status.code(), Some(2), "{error}: {output:?}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains(error),
            "{error}: {output:?}"
        );
        assert!(!String::from_utf8_lossy(&output.stdout).contains("\"summary\""));
    }

    let wrong_verdict = complete.replace(
        "\"verdict\":\"reject\",\"code\":\"E_MOVED\"",
        "\"verdict\":\"accept\",\"code\":null",
    );
    let output = cross_check(&wrong_verdict, &flags);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stdout).contains("BACKEND_PERMISSIVE"));
    // Conflicting flags are rejected before reading stdin. Sending a report
    // here races the child closing its pipe; the report is irrelevant.
    let output = cross_check("", &["--source-inventory", path, "--allow-stricter"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("conflicts with --allow-stricter"));
    assert!(output.stdout.is_empty());
    std::fs::remove_file(dir).unwrap();
}
