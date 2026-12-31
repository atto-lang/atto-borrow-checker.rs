//! Helpers shared by the tests that run the `atto-borrow-check` program.
#![allow(dead_code)]

use atto_borrow_checker::wire_v1::Json;
use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};

pub const CHECK: &str = env!("CARGO_BIN_EXE_atto-borrow-check");
pub const ROOT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/..");

/// A folder that is removed when the test ends, also when it fails.
pub struct Folder(pub PathBuf);

impl Folder {
    pub fn new(name: &str) -> Self {
        let path =
            std::env::temp_dir().join(format!("atto-borrow-e2e-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Folder(path)
    }
    pub fn file(&self, name: &str, text: impl AsRef<[u8]>) -> String {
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

/// A command that ignores recording variables set on the developer's machine.
pub fn command(program: &str) -> Command {
    let mut command = Command::new(program);
    for name in ["ATTO_BORROW_LOG", "ATTO_BORROW_DB", "ATTO_BORROW_LABEL"] {
        command.env_remove(name);
    }
    command
}

pub fn run(program: &str, args: &[&str]) -> Output {
    command(program)
        .args(args)
        .current_dir(ROOT)
        .output()
        .unwrap()
}

pub fn out(output: &Output) -> String {
    String::from_utf8(output.stdout.clone()).expect("output is UTF-8")
}

pub fn code(output: &Output) -> i32 {
    output
        .status
        .code()
        .expect("the program must exit, not be killed by a signal")
}

pub fn get<'a>(value: &'a Json, key: &str) -> &'a Json {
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

pub fn list(value: &Json) -> &[Json] {
    match value {
        Json::Arr(items) => items,
        other => panic!("not an array: {other:?}"),
    }
}

pub fn string(value: &Json) -> &str {
    match value {
        Json::Str(text) => text,
        other => panic!("not a string: {other:?}"),
    }
}

pub fn number(value: &Json) -> u64 {
    match value {
        Json::Int(number) => *number,
        other => panic!("not a number: {other:?}"),
    }
}
