//! The source checker reads direct contracts without expanding the input set.
mod common;
use common::{code, out, run, Folder, CHECK};
use std::fs;

const STORE: &str = r#"
namespace archive;
define pub module archive as
  pub fnc inspect(Item item): int { return item.value; }
  pub fnc edit(mut Item item): void { set item.value <- 2; }
  pub fnc submit(mut Item item, int slot): void { queue(take! item, slot); }
end
"#;

fn review(folder: &Folder, body: &str, expected: Option<&str>) {
    let source = format!(
        r#"use file namespace;
import module archive from "../lib/archive.atto";
define isolated actor Receiver as
  susp receive(ActorMail<String> letter): void {{
    val item = open(letter.value);
    {body}
    return;
  }}
end
"#
    );
    let entry = folder.file("program/entry.atto", source);
    let result = run(CHECK, &["check", "--format", "json", &entry]);
    let report = out(&result);
    assert_eq!(code(&result), i32::from(expected.is_some()), "{report}");
    assert!(report.contains("\"files\":1"), "{report}");
    if let Some(expected) = expected {
        if expected == "E_CALLSITE_MUT_REQUIRES_BORROW" {
            assert!(report.contains("take! item"), "{report}");
        }
        assert!(
            report.contains(&format!("\"code\":\"{expected}\"")),
            "{report}"
        );
        assert!(report.contains("\"errors\":1"), "{report}");
    }
}

fn package(name: &str) -> Folder {
    let folder = Folder::new(name);
    folder.file(
        ".atto.pkg.toml",
        "[package]\nname = \"example\"\nversion = \"1.0.0\"\n",
    );
    for dir in ["program", "lib"] {
        fs::create_dir(folder.0.join(dir)).unwrap();
    }
    folder
}

#[test]
fn receive_turns_observe_independent_public_function_contracts() {
    let folder = package("receive-transfer");
    folder.file("lib/archive.atto", STORE);
    review(
        &folder,
        "archive.inspect(item); archive.edit(borrow! item); archive.submit(take! item, 1);",
        None,
    );
    review(
        &folder,
        "archive.submit(mut item, 1);",
        Some("E_CALLSITE_MUT_REQUIRES_BORROW"),
    );
    review(
        &folder,
        "archive.submit(borrow! item, 1);",
        Some("E_OWNERSHIP"),
    );
    review(&folder, "archive.submit(item, 1);", Some("E_OWNERSHIP"));
    review(
        &folder,
        "archive.submit(take! item, 1); item.close();",
        Some("E_MOVED"),
    );
}

#[test]
fn unresolved_or_shadowed_module_cannot_supply_a_contract() {
    let folder = package("module-bounds");
    let loan = "archive.submit(borrow! item, 1);";
    folder.file("lib/archive.atto", STORE);
    review(&folder, &format!("val archive = local(); {loan}"), None);
    folder.file(
        "lib/archive.atto",
        STORE.replace("end\n", "pub fnc submit(Item x): void {}\nend\n"),
    );
    review(&folder, loan, None);
    folder.file("lib/archive.atto", STORE);
    folder.file("lib/.atto.pkg.toml", "[package]\nname = \"nested\"\n");
    review(&folder, loan, None);
    fs::remove_file(folder.0.join("lib/.atto.pkg.toml")).unwrap();
    folder.file("program/.atto.pkg.toml", "[package]\nname = \"outer\"\n");
    review(&folder, loan, None);
}

#[cfg(unix)]
#[test]
fn symlink_does_not_supply_a_module_contract() {
    let folder = package("module-link");
    let original = folder.file("other.atto", STORE);
    std::os::unix::fs::symlink(original, folder.0.join("lib/archive.atto")).unwrap();
    review(&folder, "archive.submit(borrow! item, 1);", None);
}
