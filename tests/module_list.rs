//! docs/MODELS.md names every public module of the library, and no others.
use std::collections::BTreeSet;
use std::path::Path;

fn read(path: &str) -> String {
    return std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join(path)).unwrap();
}

#[test]
fn the_module_page_is_complete() {
    let source = read("src/lib.rs");
    let modules: BTreeSet<&str> = source
        .lines()
        .filter_map(|line| line.strip_prefix("pub mod ")?.strip_suffix(';'))
        .collect();
    assert!(modules.len() > 40, "no longer finds the modules");
    let page = read("docs/MODELS.md");
    let listed: BTreeSet<&str> = page
        .lines()
        .filter(|line| line.starts_with("| `"))
        .filter_map(|line| line.split('|').nth(1))
        .flat_map(|cell| cell.split('`').skip(1).step_by(2))
        .filter(|name| *name != "lib.rs")
        .collect();
    assert_eq!(modules, listed);
}

#[test]
fn its_links_and_those_of_the_readme_lead_somewhere() {
    for (file, folder) in [("docs/MODELS.md", "docs"), ("README.md", ".")] {
        let text = read(file);
        for target in text
            .split("](")
            .skip(1)
            .filter_map(|rest| rest.split(')').next())
        {
            if target.starts_with("http") || target.starts_with('#') {
                continue;
            }
            let target = target.split('#').next().unwrap();
            let path = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join(folder)
                .join(target);
            assert!(path.exists(), "{file}: {target}");
        }
    }
}
