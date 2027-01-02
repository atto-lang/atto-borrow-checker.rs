//! Turn command-line paths into a deterministic list of source files.

use std::fs::{self, File};
use std::io::Read;
use std::path::Path;

/// Enough for any checkout; a larger count means the wrong folder was given.
const MAX_FILES: usize = 200_000;

/// Read at most `limit` bytes of UTF-8 from a file, or from stdin for `-`.
pub fn read_bounded(path: &str, limit: usize, what: &str) -> Result<String, String> {
    let name = if path == "-" { "stdin" } else { path };
    let mut bytes = Vec::new();
    let reader: Box<dyn Read> = if path == "-" {
        Box::new(std::io::stdin())
    } else {
        Box::new(File::open(path).map_err(|error| format!("{name}: {error}"))?)
    };
    reader
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("{name}: {error}"))?;
    if bytes.len() > limit {
        return Err(format!("{name}: {what} exceeds {limit} byte limit"));
    }
    String::from_utf8(bytes).map_err(|_| format!("{name}: {what} is not UTF-8"))
}

/// Read one direct, explicit relative source import from the same package.
/// Never resolve an import against stdin, a symlink or a nested package.
pub fn relative_module(input: &str, relative: &str, limit: usize) -> Option<String> {
    if input == "-"
        || !(relative.starts_with("./") || relative.starts_with("../"))
        || !relative.ends_with(".atto")
        || relative.len() > 4096
    {
        return None;
    }
    let input = Path::new(input);
    if !input.symlink_metadata().ok()?.is_file() {
        return None;
    }
    let mut root = input.canonicalize().ok()?.parent()?.to_owned();
    let package = root
        .ancestors()
        .find(|dir| {
            dir.join(".atto.pkg.toml")
                .symlink_metadata()
                .is_ok_and(|m| m.is_file())
        })?
        .to_owned();
    for part in Path::new(relative).components() {
        match part {
            std::path::Component::CurDir => continue,
            std::path::Component::ParentDir if root != package => {
                root.pop();
            }
            std::path::Component::Normal(name) => {
                root.push(name);
                let item = root.symlink_metadata().ok()?;
                if item.is_symlink() || (item.is_dir() && root.join(".atto.pkg.toml").exists()) {
                    return None;
                }
            }
            _ => return None,
        }
    }
    if !root.is_file() {
        return None;
    }
    read_bounded(root.to_str()?, limit, "module").ok()
}

/// Expand directories to the `.atto` files below them, sorted by path.
///
/// Hidden folders, `target` and `node_modules` are skipped, and links are not
/// followed. A folder without any `.atto` file is an error, so a wrong path in
/// a CI job cannot look like a clean result.
pub fn expand(inputs: &[String]) -> Result<Vec<String>, String> {
    let mut out: Vec<String> = Vec::new();
    for input in inputs {
        if input == "-" || !Path::new(input).is_dir() {
            out.push(input.clone());
            continue;
        }
        let before = out.len();
        walk(Path::new(input), &mut out)?;
        if out.len() == before {
            return Err(format!("{input}: no .atto files in this directory"));
        }
        out[before..].sort();
    }
    let mut seen = std::collections::BTreeSet::new();
    out.retain(|path| seen.insert(path.clone()));
    Ok(out)
}

fn walk(folder: &Path, out: &mut Vec<String>) -> Result<(), String> {
    let mut pending = vec![folder.to_path_buf()];
    while let Some(folder) = pending.pop() {
        let entries =
            fs::read_dir(&folder).map_err(|error| format!("{}: {error}", folder.display()))?;
        for entry in entries {
            let entry = entry.map_err(|error| format!("{}: {error}", folder.display()))?;
            let kind = entry
                .file_type()
                .map_err(|error| format!("{}: {error}", entry.path().display()))?;
            let name = entry.file_name();
            let hidden = name.to_string_lossy().starts_with('.');
            if kind.is_dir() && !hidden && name != "target" && name != "node_modules" {
                pending.push(entry.path());
            } else if kind.is_file() && !hidden && name.to_string_lossy().ends_with(".atto") {
                let path = entry.path();
                let text = path
                    .to_str()
                    .ok_or_else(|| format!("{}: file name is not UTF-8", path.display()))?;
                out.push(text.strip_prefix("./").unwrap_or(text).to_string());
                if out.len() > MAX_FILES {
                    return Err(format!("more than {MAX_FILES} source files"));
                }
            }
        }
    }
    Ok(())
}
