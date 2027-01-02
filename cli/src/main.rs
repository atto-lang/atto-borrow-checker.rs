//! `atto-borrow-check`: the AttoLang reference borrow checker as a command.
//!
//! Every `atto-source.*` compiler checks borrows in its own passes and must
//! not call this program. It exists for people, CI jobs and tools that want an
//! independent answer.
//!
//! - `check` runs the rules that one source file is enough to decide. A clean
//!   result is not a proof.
//! - `verify-mir` runs the canonical verifier over one exported function.
//! - `--log` and `--db` record runs; `history` and `serve` read them.
//!
//! See `docs/CLI_V1.md`.

mod args;
mod catalog;
mod collect;
mod history;
mod render;
mod serve;
mod sqlite;

use std::io::Write;
use std::process::ExitCode;
use std::time::{Instant, SystemTime};

use atto_borrow_checker::conformance_v1::{verdict_for_mir, Verdict};
use atto_borrow_checker::source_precheck_v1::{
    check_source_with_modules, Finding, Severity, SourceOptions, MAX_SOURCE_BYTES,
};
use atto_borrow_checker::wire_v1::{decode_mir, parse_json, write_json, Json, MAX_DOCUMENT_BYTES};

use args::{Command, Format, Invocation, COMMANDS, USAGE};
use history::{Run, Store};
use render::{n, obj, s, Assurance, Report, VERSION};

/// Print to stdout. A reader that stops early, such as `head`, is not an error.
fn print(text: &str) -> Result<(), String> {
    let mut out = std::io::stdout().lock();
    match out.write_all(text.as_bytes()).and_then(|()| out.flush()) {
        Err(error) if error.kind() != std::io::ErrorKind::BrokenPipe => {
            Err(format!("stdout: {error}"))
        }
        _ => Ok(()),
    }
}

fn check(run: &Invocation) -> Result<Report, String> {
    let options = SourceOptions {
        allow_legacy_syntax: run.allow_legacy_syntax,
    };
    let mut files = Vec::new();
    for path in collect::expand(&run.inputs)? {
        let source = collect::read_bounded(&path, MAX_SOURCE_BYTES, "source")?;
        let findings = check_source_with_modules(&source, options, |relative| {
            collect::relative_module(&path, relative, MAX_SOURCE_BYTES)
        })
        .ok_or_else(|| format!("{path}: source exceeds {MAX_SOURCE_BYTES} byte limit"))?;
        let name = if path == "-" {
            run.stdin_name.clone()
        } else {
            path
        };
        files.push((name, findings));
    }
    Ok(Report {
        assurance: Assurance::SourceRules,
        files,
    })
}

fn verify_mir(run: &Invocation) -> Result<Report, String> {
    let path = &run.inputs[0];
    let text = collect::read_bounded(path, MAX_DOCUMENT_BYTES, "MIR document")?;
    let mir = parse_json(&text)
        .and_then(|document| decode_mir(&document, "$"))
        .map_err(|error| format!("{path}: {error}"))?;
    let findings = match verdict_for_mir(&mir) {
        Verdict::Accept(_) => Vec::new(),
        Verdict::Reject {
            code,
            block,
            operation,
        } => {
            let place = match (block, operation) {
                (Some(block), Some(operation)) => {
                    format!(" at block {block}, operation {operation}")
                }
                (Some(block), None) => format!(" in block {block}"),
                _ => String::new(),
            };
            vec![Finding {
                message: format!("canonical MIR verification rejected: {code}{place}"),
                code,
                severity: Severity::Error,
                line: block.map_or(0, |value| value + 1),
                column: operation.map_or(0, |value| value as u32 + 1),
            }]
        }
    };
    Ok(Report {
        assurance: Assurance::CanonicalMir,
        files: vec![(path.clone(), findings)],
    })
}

/// The name shown for a run when `--label` is absent: the current folder.
fn default_label() -> String {
    std::env::current_dir()
        .ok()
        .and_then(|path| Some(path.file_name()?.to_string_lossy().into_owned()))
        .unwrap_or_default()
}

fn report(name: &str, run: &Invocation) -> Result<u8, String> {
    let started = SystemTime::now();
    let clock = Instant::now();
    let report = match run.command {
        Command::Check => check(run)?,
        _ => verify_mir(run)?,
    };
    let exit = u8::from(report.fails(run.deny_warnings));
    let took = clock.elapsed();
    // Findings are printed first, so a full disk cannot hide them.
    print(&report.render(run.format))?;
    if run.log.is_some() || run.db.is_some() {
        let label = run.label.clone().unwrap_or_else(default_label);
        let record = Run::new(name, label, started, took, exit, &report);
        let log = run.log.as_ref().map(|path| history::append(path, &record));
        let db = run.db.as_ref().map(|path| sqlite::insert(path, &record));
        for result in [log, db].into_iter().flatten() {
            result.map_err(|error| format!("cannot record this run: {error}"))?;
        }
    }
    Ok(exit)
}

fn explain(run: &Invocation) -> Result<u8, String> {
    let Some(code) = run.inputs.first() else {
        let list = catalog::codes().map(|code| format!("{code:<36} {}\n", catalog::title(code)));
        return print(&list.collect::<String>()).map(|()| 0);
    };
    let text = catalog::text(code).ok_or_else(|| format!("unknown code: {code}"))?;
    print(&text).map(|()| 0)
}

fn show_history(run: &Invocation, store: &Store) -> Result<u8, String> {
    let page = store.recent(run.limit)?;
    if run.format == Format::Json {
        return print(&(write_json(&history::page_json(&page)) + "\n")).map(|()| 0);
    }
    let mut out = String::new();
    for run in &page.runs {
        out.push_str(&format!(
            "{}  {}  {:<10}  {:>5} files  {:>4} errors  {:>4} warnings  {}\n",
            run.id,
            history::timestamp(run.started_ms),
            run.command,
            run.files,
            run.errors,
            run.warnings,
            run.label.escape_debug()
        ));
    }
    if page.damaged > 0 {
        eprintln!(
            "atto-borrow-check: skipped {} damaged log line(s)",
            page.damaged
        );
    }
    print(&out).map(|()| 0)
}

fn capabilities() -> Json {
    let list = |names: &[&str]| Json::Arr(names.iter().map(|name| s(*name)).collect());
    obj(vec![
        ("schema", s("atto-borrow-capabilities-v1")),
        ("name", s("atto-borrow-check")),
        ("version", s(VERSION)),
        ("role", s("reference-checker")),
        (
            "commands",
            Json::Arr(COMMANDS.iter().map(|(name, _)| s(*name)).collect()),
        ),
        ("formats", list(&["text", "json", "jsonl", "sarif"])),
        ("resultSchema", s(render::RESULT_SCHEMA)),
        ("runSchema", s(history::RUN_SCHEMA)),
        ("mirSchema", s("atto-borrow-mir-v1")),
        ("sqlite", Json::Bool(cfg!(feature = "sqlite"))),
        ("maxSourceBytes", n(MAX_SOURCE_BYTES)),
        ("maxMirBytes", n(MAX_DOCUMENT_BYTES)),
        (
            "diagnostics",
            Json::Arr(catalog::codes().filter_map(catalog::json).collect()),
        ),
    ])
}

fn execute(name: &str, run: &Invocation) -> Result<u8, String> {
    let store = || match (&run.log, &run.db) {
        (Some(path), _) => Store::Log(path.clone()),
        (None, path) => Store::Db(path.clone().unwrap_or_default()),
    };
    match run.command {
        Command::Check | Command::VerifyMir => report(name, run),
        Command::Explain => explain(run),
        Command::History => show_history(run, &store()),
        Command::Serve => serve::run(store(), &run.listen, run.allow_remote).map(|()| 0),
        Command::Prune => {
            let path = run.db.clone().unwrap_or_default();
            let removed = sqlite::prune(&path, run.keep.unwrap_or(u64::MAX))?;
            print(&format!("removed {removed} run(s)\n")).map(|()| 0)
        }
        Command::Capabilities => print(&(write_json(&capabilities()) + "\n")).map(|()| 0),
    }
}

fn main() -> ExitCode {
    let mut args = Vec::new();
    for arg in std::env::args_os().skip(1) {
        match arg.into_string() {
            Ok(arg) => args.push(arg),
            Err(arg) => {
                eprintln!("atto-borrow-check: argument is not UTF-8: {arg:?}");
                return ExitCode::from(2);
            }
        }
    }
    // Only before `--`, so a file may have any name.
    let asked = |names: &[&str]| {
        args.iter()
            .take_while(|arg| *arg != "--")
            .any(|arg| names.contains(&arg.as_str()))
    };
    if asked(&["--help", "-h"]) || args.first().is_some_and(|arg| arg == "help") {
        return exit(print(&format!("{USAGE}\n")).map(|()| 0));
    }
    if args.len() == 1 && asked(&["--version", "-V"]) {
        return exit(print(&format!("atto-borrow-check {VERSION}\n")).map(|()| 0));
    }
    match args::parse(&args, |name| std::env::var(name).ok()) {
        Ok(run) => exit(execute(&args[0], &run)),
        Err(error) => {
            eprintln!("atto-borrow-check: {error}\n\n{USAGE}");
            ExitCode::from(2)
        }
    }
}

fn exit(result: Result<u8, String>) -> ExitCode {
    match result {
        Ok(code) => ExitCode::from(code),
        Err(error) => {
            eprintln!("atto-borrow-check: {error}");
            ExitCode::from(2)
        }
    }
}
