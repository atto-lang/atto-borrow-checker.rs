//! The published descriptions of this program must match the program.

mod common;

use atto_borrow_checker::wire_v1::parse_json;
use common::*;
use std::collections::BTreeSet;
use std::fs;

fn read(name: &str) -> String {
    fs::read_to_string(format!("{ROOT}/{name}")).unwrap()
}

#[test]
fn flag_file_usage_and_documentation_list_the_same_options() {
    let flags = read(".cli-flags.toml");
    let documented: BTreeSet<String> = flags
        .lines()
        .filter_map(|line| line.strip_prefix("[flags.")?.strip_suffix(']'))
        .map(|name| name.replace('_', "-"))
        .collect();
    let usage = out(&run(CHECK, &["--help"]));
    let used: BTreeSet<String> = usage
        .split(|ch: char| ch.is_whitespace() || "()|".contains(ch))
        .filter_map(|word| word.strip_prefix("--"))
        .map(str::to_owned)
        .collect();
    assert_eq!(documented, used);
    let manual = read("docs/CLI_V1.md");
    for name in &used {
        assert!(
            manual.contains(&format!("--{name}")),
            "--{name} is not in docs/CLI_V1.md"
        );
        // The parser knows it: an unknown option has its own message.
        let output = run(CHECK, &["capabilities", &format!("--{name}")]);
        let error = String::from_utf8_lossy(&output.stderr).into_owned();
        assert!(
            error.contains("does not apply to capabilities"),
            "{name}: {error}"
        );
    }
    for name in flags
        .lines()
        .filter_map(|line| line.strip_prefix("env = \""))
    {
        assert!(usage.contains(name.trim_end_matches('"')), "{name}");
    }
}

#[test]
fn package_descriptors_name_this_program_and_version() {
    let version = env!("CARGO_PKG_VERSION");
    let cli = read(".atto.cli.toml");
    assert!(cli.contains("name = \"atto-borrow-check\""));
    assert!(cli.contains(&format!("version = \"{version}\"")), "{cli}");
    let shown = out(&run(CHECK, &["--version"]));
    assert_eq!(shown, format!("atto-borrow-check {version}\n"));
}

#[test]
fn every_diagnostic_is_explained() {
    let output = run(CHECK, &["capabilities"]);
    let capabilities = parse_json(&out(&output)).unwrap();
    assert_eq!(string(get(&capabilities, "role")), "reference-checker");
    let codes: BTreeSet<String> = list(get(&capabilities, "diagnostics"))
        .iter()
        .map(|entry| string(get(entry, "code")).to_owned())
        .collect();
    for source in ["src/source_precheck_v1.rs", "src/source_ownership_v1.rs"] {
        for word in read(source)
            .split(|ch: char| !(ch.is_ascii_uppercase() || ch.is_ascii_digit() || ch == '_'))
        {
            if (word.starts_with("E_") || word.starts_with("W_")) && word.len() > 4 {
                assert!(codes.contains(word), "{word} from {source} has no entry");
            }
        }
    }
    let manual = read("docs/CLI_V1.md");
    for code in [
        "E_BORROW",
        "E_BORROW_MUT_REQUIRED",
        "E_CALLSITE_MUT_REQUIRES_BORROW",
        "E_MOVED",
        "E_OWNERSHIP_OPERATOR_IN_SIGNATURE",
        "E_LOAN_ESCAPE",
    ] {
        let output = run(CHECK, &["explain", code]);
        assert!(common::code(&output) == 0 && out(&output).starts_with(code));
        assert!(code == "E_LOAN_ESCAPE" || manual.contains(code), "{code}");
    }
    assert_eq!(common::code(&run(CHECK, &["explain", "E_NOPE"])), 2);
}

#[test]
fn folders_are_searched_in_a_stable_order() {
    let folder = Folder::new("folders");
    for name in ["src/b", "src/a", "target", ".git", "node_modules", "empty"] {
        fs::create_dir_all(folder.0.join(name)).unwrap();
    }
    for name in [
        "src/b/z.atto",
        "src/a/y.atto",
        "src/x.atto",
        "target/no.atto",
        ".git/no.atto",
        "node_modules/no.atto",
        "src/no.txt",
    ] {
        folder.file(name, "fnc main(): int { let int a = 1; return 0; }\n");
    }
    let root = folder.0.to_str().unwrap();
    let text = out(&run(CHECK, &["check", root]));
    let paths: Vec<&str> = text
        .lines()
        .map(|line| line[root.len() + 1..].split(':').next().unwrap())
        .collect();
    assert_eq!(paths, ["src/a/y.atto", "src/b/z.atto", "src/x.atto"]);
    // A wrong path must not look like a clean project.
    let output = run(CHECK, &["check", &format!("{root}/empty")]);
    assert_eq!(common::code(&output), 2);
    assert!(String::from_utf8_lossy(&output.stderr).contains("no .atto files"));
}

#[test]
fn stdin_is_reported_under_the_given_name() {
    use std::io::Write;
    let mut child = command(CHECK)
        .args(["check", "-", "--stdin-name", "editor/buffer.atto"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"fnc main(): int {")
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(out(&output).starts_with("editor/buffer.atto:1:17: error[E_UNBALANCED_DELIMITER]"));
}
