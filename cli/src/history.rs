//! Recorded runs: one `atto-borrow-run-v1` JSON object per run, appended to a
//! JSON Lines log or stored in SQLite.
//!
//! A record holds paths, codes, positions and messages. It never holds source
//! text, so a log can be kept as a CI artifact.

use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use atto_borrow_checker::source_precheck_v1::{Finding, Severity};
use atto_borrow_checker::verdict_cache_v1::{hex, sha256};
use atto_borrow_checker::wire_v1::{parse_json, write_json, Fields, Json, WireError};

use crate::render::{finding_json, n, obj, s, Report, VERSION};

pub const RUN_SCHEMA: &str = "atto-borrow-run-v1";
/// Findings kept per run. Totals and per-code counts always cover all of them.
const MAX_STORED: usize = 1_000;
/// How much of the end of a log is read.
const MAX_LOG_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq)]
pub struct Run {
    pub id: String,
    pub started_ms: u64,
    pub duration_ms: u64,
    pub command: String,
    pub checker_version: String,
    pub label: String,
    pub exit: u64,
    pub files: u64,
    pub errors: u64,
    pub warnings: u64,
    /// Findings that were counted but not stored.
    pub omitted: u64,
    pub codes: Vec<(String, u64)>,
    pub findings: Vec<(String, Finding)>,
}

impl Run {
    pub fn new(
        command: &str,
        label: String,
        started: SystemTime,
        took: Duration,
        exit: u8,
        report: &Report,
    ) -> Self {
        let mut codes: Vec<(String, u64)> = Vec::new();
        let mut findings = Vec::new();
        let mut total = 0usize;
        for (path, finding) in report.findings() {
            total += 1;
            match codes.iter_mut().find(|(code, _)| *code == finding.code) {
                Some((_, count)) => *count += 1,
                None => codes.push((finding.code.clone(), 1)),
            }
            if findings.len() < MAX_STORED {
                findings.push((path.to_string(), finding.clone()));
            }
        }
        codes.sort();
        let since = started.duration_since(UNIX_EPOCH).unwrap_or_default();
        let mut run = Run {
            id: String::new(),
            started_ms: since.as_millis() as u64,
            duration_ms: took.as_millis() as u64,
            command: command.to_string(),
            checker_version: VERSION.to_string(),
            label,
            exit: u64::from(exit),
            files: report.files.len() as u64,
            errors: report.count(Severity::Error) as u64,
            warnings: report.count(Severity::Warning) as u64,
            omitted: (total - findings.len()) as u64,
            codes,
            findings,
        };
        let seed = format!(
            "{}|{}|{}",
            since.as_nanos(),
            std::process::id(),
            write_json(&run.json(true))
        );
        run.id = hex(&sha256(seed.as_bytes()))[..16].to_string();
        run
    }

    pub fn json(&self, with_findings: bool) -> Json {
        let mut fields = vec![
            ("schema", s(RUN_SCHEMA)),
            ("id", s(&self.id)),
            ("startedAt", s(timestamp(self.started_ms))),
            ("startedAtMs", Json::Int(self.started_ms)),
            ("durationMs", Json::Int(self.duration_ms)),
            ("command", s(&self.command)),
            ("checkerVersion", s(&self.checker_version)),
            ("label", s(&self.label)),
            ("exit", Json::Int(self.exit)),
            ("files", Json::Int(self.files)),
            ("errors", Json::Int(self.errors)),
            ("warnings", Json::Int(self.warnings)),
            ("omittedFindings", Json::Int(self.omitted)),
            ("codes", self.codes_json()),
        ];
        if with_findings {
            let list = self.findings.iter().map(|(path, f)| finding_json(path, f));
            fields.push(("findings", Json::Arr(list.collect())));
        }
        obj(fields)
    }

    pub fn codes_json(&self) -> Json {
        Json::Obj(
            self.codes
                .iter()
                .map(|(code, count)| (code.clone(), Json::Int(*count)))
                .collect(),
        )
    }

    fn decode(value: &Json) -> Result<Self, WireError> {
        let mut fields = Fields::of(value, "")?;
        if fields.str("schema")? != RUN_SCHEMA {
            return Err(WireError {
                message: format!("not an {RUN_SCHEMA} record"),
                at: "schema".to_string(),
            });
        }
        let _ = fields.opt("startedAt");
        let run = Run {
            id: fields.str("id")?.to_string(),
            started_ms: fields.u64("startedAtMs")?,
            duration_ms: fields.u64("durationMs")?,
            command: fields.str("command")?.to_string(),
            checker_version: fields.str("checkerVersion")?.to_string(),
            label: fields.str("label")?.to_string(),
            exit: fields.u64("exit")?,
            files: fields.u64("files")?,
            errors: fields.u64("errors")?,
            warnings: fields.u64("warnings")?,
            omitted: fields.u64("omittedFindings")?,
            codes: decode_codes(fields.req("codes")?)?,
            findings: fields
                .arr("findings")?
                .iter()
                .map(decode_finding)
                .collect::<Result<_, _>>()?,
        };
        fields.finish()?;
        Ok(run)
    }
}

pub fn decode_codes(value: &Json) -> Result<Vec<(String, u64)>, WireError> {
    let Json::Obj(entries) = value else {
        return Err(WireError {
            message: "expected an object".to_string(),
            at: "codes".to_string(),
        });
    };
    entries
        .iter()
        .map(|(code, count)| match count {
            Json::Int(count) => Ok((code.clone(), *count)),
            _ => Err(WireError {
                message: "expected a count".to_string(),
                at: format!("codes.{code}"),
            }),
        })
        .collect()
}

pub fn severity(name: &str) -> Severity {
    if name == "error" {
        Severity::Error
    } else {
        Severity::Warning
    }
}

fn decode_finding(value: &Json) -> Result<(String, Finding), WireError> {
    let mut fields = Fields::of(value, "findings")?;
    let path = fields.str("path")?.to_string();
    let finding = Finding {
        code: fields.str("code")?.to_string(),
        severity: severity(fields.str("severity")?),
        line: fields.u32("line")?,
        column: fields.u32("column")?,
        message: fields.str("message")?.to_string(),
    };
    fields.finish()?;
    Ok((path, finding))
}

/// `2026-12-31T18:04:05.123Z`, from days-to-civil arithmetic.
pub fn timestamp(ms: u64) -> String {
    let days = (ms / 86_400_000) as i64 + 719_468;
    let era = days / 146_097;
    let doe = days - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    let day = doy - (153 * mp + 2) / 5 + 1;
    let rest = ms % 86_400_000;
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        rest / 3_600_000,
        rest / 60_000 % 60,
        rest / 1_000 % 60,
        rest % 1_000
    )
}

/// Where runs are read from.
pub enum Store {
    Log(PathBuf),
    Db(PathBuf),
}

/// What reading a store produced.
pub struct Page {
    /// Newest first.
    pub runs: Vec<Run>,
    /// Log lines that were not valid records, for example after a full disk.
    pub damaged: usize,
}

impl Store {
    pub fn recent(&self, limit: usize) -> Result<Page, String> {
        match self {
            Store::Log(path) => {
                let (mut runs, damaged) = read_log(path)?;
                runs.reverse();
                runs.truncate(limit);
                Ok(Page { runs, damaged })
            }
            Store::Db(path) => Ok(Page {
                runs: crate::sqlite::recent(path, limit)?,
                damaged: 0,
            }),
        }
    }

    pub fn find(&self, id: &str) -> Result<Option<Run>, String> {
        match self {
            Store::Log(path) => Ok(read_log(path)?.0.into_iter().rev().find(|run| run.id == id)),
            Store::Db(path) => crate::sqlite::find(path, id),
        }
    }
}

/// Append one record. Parallel writers take turns through a file lock, and a
/// line that an interrupted writer left unfinished is closed first, so it can
/// damage only itself.
pub fn append(path: &Path, run: &Run) -> Result<(), String> {
    let fail = |error: std::io::Error| format!("{}: {error}", path.display());
    let mut options = OpenOptions::new();
    options.read(true).append(true).create(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(path).map_err(fail)?;
    if !file.metadata().map_err(fail)?.is_file() {
        return Err(format!("{}: not a regular file", path.display()));
    }
    file.lock().map_err(fail)?;
    let mut line = String::new();
    if file.metadata().map_err(fail)?.len() > 0 {
        let mut last = [0u8];
        file.seek(SeekFrom::End(-1)).map_err(fail)?;
        file.read_exact(&mut last).map_err(fail)?;
        if last != *b"\n" {
            line.push('\n');
        }
    }
    line.push_str(&write_json(&run.json(true)));
    line.push('\n');
    file.write_all(line.as_bytes()).map_err(fail)?;
    file.sync_data().map_err(fail)
}

fn read_log(path: &Path) -> Result<(Vec<Run>, usize), String> {
    let fail = |error: std::io::Error| format!("{}: {error}", path.display());
    let mut file = File::open(path).map_err(fail)?;
    let length = file.metadata().map_err(fail)?.len();
    let skip = length.saturating_sub(MAX_LOG_BYTES);
    file.seek(SeekFrom::Start(skip)).map_err(fail)?;
    let mut bytes = Vec::new();
    file.take(MAX_LOG_BYTES)
        .read_to_end(&mut bytes)
        .map_err(fail)?;
    let mut lines: Vec<&[u8]> = bytes.split(|byte| *byte == b'\n').collect();
    // The piece after the last newline is empty, or a write in progress.
    lines.pop();
    if skip > 0 && !lines.is_empty() {
        lines.remove(0);
    }
    let mut damaged = 0;
    let mut runs = Vec::new();
    for line in lines.into_iter().filter(|line| !line.is_empty()) {
        let run = std::str::from_utf8(line)
            .ok()
            .and_then(|text| parse_json(text).ok())
            .and_then(|value| Run::decode(&value).ok());
        match run {
            Some(run) => runs.push(run),
            None => damaged += 1,
        }
    }
    Ok((runs, damaged))
}

pub fn page_json(page: &Page) -> Json {
    obj(vec![
        ("schema", s("atto-borrow-history-v1")),
        ("damagedLines", n(page.damaged)),
        (
            "runs",
            Json::Arr(page.runs.iter().map(|run| run.json(false)).collect()),
        ),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamps_are_calendar_dates() {
        assert_eq!(timestamp(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(timestamp(951_782_400_000), "2000-02-29T00:00:00.000Z");
        assert_eq!(timestamp(1_798_761_599_999), "2026-12-31T23:59:59.999Z");
        assert_eq!(timestamp(1_798_761_600_000), "2027-01-01T00:00:00.000Z");
    }
}
