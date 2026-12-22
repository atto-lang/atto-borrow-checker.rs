//! `atto-borrow-check`: the master borrow checker as a CLI tool.
//!
//! Two modes:
//!
//! - `check <file.atto>...` runs the lexical source pre-checks
//!   (`source_precheck_v1`): unbalanced delimiters, unterminated
//!   strings/comments, unused bindings, and qualified references
//!   through unimported namespace aliases. These are shallow,
//!   formatter-pass checks — not borrow proofs.
//! - `verify-mir <mir.json|->` runs the deep canonical verification
//!   (`conformance_v1::verdict_for_mir`) over one
//!   `atto-borrow-mir-v1` function.
//!
//! Output formats: `text` (default), `json` (single document),
//! `jsonl` (one object per finding plus a summary line), and
//! `sarif` (SARIF 2.1.0, for GitHub Actions annotations and other
//! workflow hooks). Exit status: 0 clean, 1 findings (errors, or
//! warnings with `--deny-warnings`), 2 usage or input error.

use std::io::Read;
use std::process::ExitCode;

use atto_borrow_checker::conformance_v1::verdict_for_mir;
use atto_borrow_checker::source_precheck_v1::{check_source, Finding, Severity, MAX_SOURCE_BYTES};
use atto_borrow_checker::wire_v1::{decode_mir, parse_json, write_json, Json, MAX_DOCUMENT_BYTES};

const USAGE: &str = "usage:
  atto-borrow-check check <file.atto>... [--format text|json|jsonl|sarif] [--deny-warnings]
  atto-borrow-check verify-mir <mir.json|-> [--format text|json|jsonl|sarif] [--deny-warnings]
  atto-borrow-check --help

Exit status: 0 clean, 1 findings, 2 usage or input error.";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Format {
    Text,
    Json,
    Jsonl,
    Sarif,
}

impl Format {
    fn parse(value: &str) -> Option<Self> {
        match value {
            "text" => Some(Self::Text),
            "json" => Some(Self::Json),
            "jsonl" => Some(Self::Jsonl),
            "sarif" => Some(Self::Sarif),
            _ => None,
        }
    }
}

struct Options {
    format: Format,
    deny_warnings: bool,
}

fn parse_options(args: &[String]) -> Result<(Vec<String>, Options), String> {
    let mut positional = Vec::new();
    let mut format = Format::Text;
    let mut deny_warnings = false;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--format" => {
                let Some(value) = args.get(index + 1) else {
                    return Err("--format requires a value".to_string());
                };
                format = Format::parse(value)
                    .ok_or_else(|| format!("unknown --format value: {value}"))?;
                index += 2;
            }
            "--deny-warnings" => {
                deny_warnings = true;
                index += 1;
            }
            arg if arg.starts_with("--") => {
                return Err(format!("unknown option: {arg}"));
            }
            arg => {
                positional.push(arg.to_string());
                index += 1;
            }
        }
    }
    Ok((
        positional,
        Options {
            format,
            deny_warnings,
        },
    ))
}

fn read_bounded(path: &str, limit: usize, what: &str) -> Result<String, String> {
    let mut text = String::new();
    if path == "-" {
        std::io::stdin()
            .take(limit as u64 + 1)
            .read_to_string(&mut text)
            .map_err(|error| format!("stdin: {error}"))?;
    } else {
        text = std::fs::read_to_string(path).map_err(|error| format!("{path}: {error}"))?;
    }
    if text.len() > limit {
        return Err(format!("{what} exceeds {limit} byte limit"));
    }
    Ok(text)
}

fn finding_json(path: &str, finding: &Finding) -> Json {
    Json::Obj(vec![
        ("path".into(), Json::Str(path.to_string())),
        ("code".into(), Json::Str(finding.code.to_string())),
        (
            "severity".into(),
            Json::Str(finding.severity.name().to_string()),
        ),
        ("line".into(), Json::Int(u64::from(finding.line))),
        ("column".into(), Json::Int(u64::from(finding.column))),
        ("message".into(), Json::Str(finding.message.clone())),
    ])
}

fn summary_json(errors: usize, warnings: usize, files: usize) -> Json {
    Json::Obj(vec![
        ("schema".into(), Json::Str("atto-borrow-check-v1".into())),
        ("errors".into(), Json::Int(errors as u64)),
        ("warnings".into(), Json::Int(warnings as u64)),
        ("files".into(), Json::Int(files as u64)),
    ])
}

fn render_text(results: &[(String, Vec<Finding>)], deny_warnings: bool) -> (String, bool) {
    let mut out = String::new();
    let mut failing = false;
    for (path, findings) in results {
        for finding in findings {
            out.push_str(&format!(
                "{path}:{}:{}: {}[{}] {}\n",
                finding.line,
                finding.column,
                finding.severity.name(),
                finding.code,
                finding.message
            ));
            if finding.severity == Severity::Error || deny_warnings {
                failing = true;
            }
        }
    }
    (out, failing)
}

fn render_json(results: &[(String, Vec<Finding>)], deny_warnings: bool) -> (String, bool) {
    let mut errors = 0;
    let mut warnings = 0;
    let mut failing = false;
    let mut files = Vec::new();
    for (path, findings) in results {
        for finding in findings {
            match finding.severity {
                Severity::Error => {
                    errors += 1;
                    failing = true;
                }
                Severity::Warning => {
                    warnings += 1;
                    if deny_warnings {
                        failing = true;
                    }
                }
            }
        }
        files.push(Json::Obj(vec![
            ("path".into(), Json::Str(path.clone())),
            (
                "findings".into(),
                Json::Arr(
                    findings
                        .iter()
                        .map(|finding| finding_json(path, finding))
                        .collect(),
                ),
            ),
        ]));
    }
    let document = Json::Obj(vec![
        ("schema".into(), Json::Str("atto-borrow-check-v1".into())),
        ("files".into(), Json::Arr(files)),
        (
            "summary".into(),
            summary_json(errors, warnings, results.len()),
        ),
    ]);
    (write_json(&document), failing)
}

fn render_jsonl(results: &[(String, Vec<Finding>)], deny_warnings: bool) -> (String, bool) {
    let mut out = String::new();
    let mut errors = 0;
    let mut warnings = 0;
    let mut failing = false;
    for (path, findings) in results {
        for finding in findings {
            match finding.severity {
                Severity::Error => {
                    errors += 1;
                    failing = true;
                }
                Severity::Warning => {
                    warnings += 1;
                    if deny_warnings {
                        failing = true;
                    }
                }
            }
            out.push_str(&write_json(&finding_json(path, finding)));
            out.push('\n');
        }
    }
    out.push_str(&write_json(&summary_json(errors, warnings, results.len())));
    out.push('\n');
    (out, failing)
}

fn render_sarif(results: &[(String, Vec<Finding>)], deny_warnings: bool) -> (String, bool) {
    let mut failing = false;
    let mut rules: Vec<Json> = Vec::new();
    let mut seen_rules: Vec<String> = Vec::new();
    let mut sarif_results: Vec<Json> = Vec::new();
    for (path, findings) in results {
        for finding in findings {
            if finding.severity == Severity::Error || deny_warnings {
                failing = true;
            }
            if !seen_rules.contains(&finding.code) {
                seen_rules.push(finding.code.clone());
                rules.push(Json::Obj(vec![
                    ("id".into(), Json::Str(finding.code.to_string())),
                    (
                        "name".into(),
                        Json::Str(finding.code.trim_start_matches(['E', 'W', '_']).to_string()),
                    ),
                    (
                        "shortDescription".into(),
                        Json::Obj(vec![("text".into(), Json::Str(finding.message.clone()))]),
                    ),
                    (
                        "defaultConfiguration".into(),
                        Json::Obj(vec![(
                            "level".into(),
                            Json::Str(
                                if finding.severity == Severity::Error {
                                    "error"
                                } else {
                                    "warning"
                                }
                                .into(),
                            ),
                        )]),
                    ),
                ]));
            }
            sarif_results.push(Json::Obj(vec![
                ("ruleId".into(), Json::Str(finding.code.to_string())),
                (
                    "level".into(),
                    Json::Str(
                        if finding.severity == Severity::Error {
                            "error"
                        } else {
                            "warning"
                        }
                        .into(),
                    ),
                ),
                (
                    "message".into(),
                    Json::Obj(vec![("text".into(), Json::Str(finding.message.clone()))]),
                ),
                (
                    "locations".into(),
                    Json::Arr(vec![Json::Obj(vec![(
                        "physicalLocation".into(),
                        Json::Obj(vec![
                            (
                                "artifactLocation".into(),
                                Json::Obj(vec![("uri".into(), Json::Str(path.clone()))]),
                            ),
                            (
                                "region".into(),
                                Json::Obj(vec![
                                    ("startLine".into(), Json::Int(u64::from(finding.line))),
                                    ("startColumn".into(), Json::Int(u64::from(finding.column))),
                                ]),
                            ),
                        ]),
                    )])]),
                ),
            ]));
        }
    }
    let document = Json::Obj(vec![
        (
            "$schema".into(),
            Json::Str("https://json.schemastore.org/sarif-2.1.0.json".into()),
        ),
        ("version".into(), Json::Str("2.1.0".into())),
        (
            "runs".into(),
            Json::Arr(vec![Json::Obj(vec![
                (
                    "tool".into(),
                    Json::Obj(vec![(
                        "driver".into(),
                        Json::Obj(vec![
                            ("name".into(), Json::Str("atto-borrow-check".into())),
                            ("version".into(), Json::Str("0.1.0".into())),
                            (
                                "informationUri".into(),
                                Json::Str(
                                    "https://github.com/atto-lang/atto-borrow-checker.rs".into(),
                                ),
                            ),
                            ("rules".into(), Json::Arr(rules)),
                        ]),
                    )]),
                ),
                ("results".into(), Json::Arr(sarif_results)),
            ])]),
        ),
    ]);
    (write_json(&document), failing)
}

fn render(results: &[(String, Vec<Finding>)], options: &Options) -> (String, bool) {
    match options.format {
        Format::Text => render_text(results, options.deny_warnings),
        Format::Json => render_json(results, options.deny_warnings),
        Format::Jsonl => render_jsonl(results, options.deny_warnings),
        Format::Sarif => render_sarif(results, options.deny_warnings),
    }
}

fn run_check(paths: &[String], options: &Options) -> ExitCode {
    if paths.is_empty() {
        eprintln!("atto-borrow-check check: no files given");
        return ExitCode::from(2);
    }
    let mut results = Vec::new();
    for path in paths {
        let source = match read_bounded(path, MAX_SOURCE_BYTES, "source") {
            Ok(source) => source,
            Err(error) => {
                eprintln!("atto-borrow-check: {error}");
                return ExitCode::from(2);
            }
        };
        match check_source(&source) {
            Some(findings) => results.push((path.clone(), findings)),
            None => {
                eprintln!(
                    "atto-borrow-check: {path}: source exceeds {MAX_SOURCE_BYTES} byte limit"
                );
                return ExitCode::from(2);
            }
        }
    }
    let (output, failing) = render(&results, options);
    print!("{output}");
    if failing {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}

fn run_verify_mir(paths: &[String], options: &Options) -> ExitCode {
    if paths.len() != 1 {
        eprintln!("atto-borrow-check verify-mir: exactly one MIR document required");
        return ExitCode::from(2);
    }
    let path = &paths[0];
    let text = match read_bounded(path, MAX_DOCUMENT_BYTES, "MIR document") {
        Ok(text) => text,
        Err(error) => {
            eprintln!("atto-borrow-check: {error}");
            return ExitCode::from(2);
        }
    };
    let document = match parse_json(&text) {
        Ok(document) => document,
        Err(error) => {
            eprintln!("atto-borrow-check: {path}: {error}");
            return ExitCode::from(2);
        }
    };
    let mir = match decode_mir(&document, "$") {
        Ok(mir) => mir,
        Err(error) => {
            eprintln!("atto-borrow-check: {path}: {error}");
            return ExitCode::from(2);
        }
    };
    let verdict = verdict_for_mir(&mir);
    let findings = match &verdict {
        atto_borrow_checker::conformance_v1::Verdict::Accept(_) => Vec::new(),
        atto_borrow_checker::conformance_v1::Verdict::Reject {
            code,
            block,
            operation,
        } => vec![Finding {
            code: code.clone(),
            severity: Severity::Error,
            line: block.map_or(0, |value| value + 1),
            column: operation.map_or(0, |value| value as u32 + 1),
            message: format!("canonical MIR verification rejected: {code}"),
        }],
    };
    let results = vec![(path.clone(), findings)];
    let (output, failing) = render(&results, options);
    print!("{output}");
    if failing {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() || args.iter().any(|arg| arg == "--help" || arg == "-h") {
        eprintln!("{USAGE}");
        return if args.is_empty() {
            ExitCode::from(2)
        } else {
            ExitCode::SUCCESS
        };
    }
    let (command, rest) = args.split_first().unwrap();
    let (positional, options) = match parse_options(rest) {
        Ok(parsed) => parsed,
        Err(error) => {
            eprintln!("atto-borrow-check: {error}");
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    match command.as_str() {
        "check" => run_check(&positional, &options),
        "verify-mir" => run_verify_mir(&positional, &options),
        other => {
            eprintln!("atto-borrow-check: unknown command: {other}");
            eprintln!("{USAGE}");
            ExitCode::from(2)
        }
    }
}
