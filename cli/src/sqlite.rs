//! The optional SQLite store. Schema version 1, kept in `user_version`.

#[cfg(feature = "sqlite")]
mod store {
    use std::path::Path;
    use std::time::Duration;

    use atto_borrow_checker::source_precheck_v1::Finding;
    use atto_borrow_checker::wire_v1::{parse_json, write_json};
    use rusqlite::{params, Connection, OpenFlags, Row, TransactionBehavior};

    use crate::history::{decode_codes, severity, Run};

    /// `atBC`, so another program's database is recognised and left alone.
    const APPLICATION_ID: i64 = 0x6174_4243;
    const VERSION: i64 = 1;
    const SCHEMA: &str = "
        CREATE TABLE runs (
            seq INTEGER PRIMARY KEY AUTOINCREMENT,
            id TEXT NOT NULL UNIQUE,
            started_ms INTEGER NOT NULL,
            duration_ms INTEGER NOT NULL,
            command TEXT NOT NULL,
            checker_version TEXT NOT NULL,
            label TEXT NOT NULL,
            exit INTEGER NOT NULL,
            files INTEGER NOT NULL,
            errors INTEGER NOT NULL,
            warnings INTEGER NOT NULL,
            omitted INTEGER NOT NULL,
            codes TEXT NOT NULL
        ) STRICT;
        CREATE TABLE findings (
            run INTEGER NOT NULL REFERENCES runs(seq) ON DELETE CASCADE,
            position INTEGER NOT NULL,
            path TEXT NOT NULL,
            code TEXT NOT NULL,
            severity TEXT NOT NULL,
            line INTEGER NOT NULL,
            col INTEGER NOT NULL,
            message TEXT NOT NULL,
            PRIMARY KEY (run, position)
        ) STRICT, WITHOUT ROWID;
        CREATE INDEX findings_by_code ON findings(code, run);
        PRAGMA application_id = 0x61744243;
        PRAGMA user_version = 1;";
    const COLUMNS: &str = "seq, id, started_ms, duration_ms, command, checker_version, label, \
                           exit, files, errors, warnings, omitted, codes";

    fn open(path: &Path, write: bool) -> Result<Connection, String> {
        let fail = |error: rusqlite::Error| format!("{}: {error}", path.display());
        if write && !path.exists() {
            // Create the file ourselves so it is private from the start.
            let mut options = std::fs::OpenOptions::new();
            options.write(true).create(true).truncate(false);
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
            options
                .open(path)
                .map_err(|error| format!("{}: {error}", path.display()))?;
        }
        let flags = if write {
            OpenFlags::SQLITE_OPEN_READ_WRITE
        } else {
            OpenFlags::SQLITE_OPEN_READ_ONLY
        };
        let mut db = Connection::open_with_flags(path, flags | OpenFlags::SQLITE_OPEN_NO_MUTEX)
            .map_err(fail)?;
        db.busy_timeout(Duration::from_secs(10)).map_err(fail)?;
        db.execute_batch("PRAGMA foreign_keys = ON;")
            .map_err(fail)?;
        let read = |db: &Connection| -> rusqlite::Result<(i64, i64, i64)> {
            Ok((
                db.query_row("PRAGMA application_id", [], |row| row.get(0))?,
                db.query_row("PRAGMA user_version", [], |row| row.get(0))?,
                db.query_row("SELECT count(*) FROM sqlite_schema", [], |row| row.get(0))?,
            ))
        };
        if write && read(&db).map_err(fail)? == (0, 0, 0) {
            // Another writer may be creating the tables at the same time, so
            // look again once the write lock is held.
            let change = db
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(fail)?;
            if read(&change).map_err(fail)? == (0, 0, 0) {
                change.execute_batch(SCHEMA).map_err(fail)?;
            }
            change.commit().map_err(fail)?;
        }
        match read(&db).map_err(fail)? {
            (APPLICATION_ID, VERSION, _) => Ok(db),
            (APPLICATION_ID, version, _) => Err(format!(
                "{}: history version {version} is not supported by this program (it knows version {VERSION})",
                path.display()
            )),
            _ => Err(format!(
                "{}: this is not an atto-borrow-check database",
                path.display()
            )),
        }
    }

    pub fn insert(path: &Path, run: &Run) -> Result<(), String> {
        let fail = |error: rusqlite::Error| format!("{}: {error}", path.display());
        let mut db = open(path, true)?;
        let change = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(fail)?;
        change
            .execute(
                "INSERT INTO runs (id, started_ms, duration_ms, command, checker_version, label,
                 exit, files, errors, warnings, omitted, codes)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
                params![
                    run.id,
                    run.started_ms as i64,
                    run.duration_ms as i64,
                    run.command,
                    run.checker_version,
                    run.label,
                    run.exit as i64,
                    run.files as i64,
                    run.errors as i64,
                    run.warnings as i64,
                    run.omitted as i64,
                    write_json(&run.codes_json()),
                ],
            )
            .map_err(fail)?;
        let seq = change.last_insert_rowid();
        {
            let mut add = change
                .prepare("INSERT INTO findings VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)")
                .map_err(fail)?;
            for (position, (file, finding)) in run.findings.iter().enumerate() {
                add.execute(params![
                    seq,
                    position as i64,
                    file,
                    finding.code,
                    finding.severity.name(),
                    finding.line,
                    finding.column,
                    finding.message,
                ])
                .map_err(fail)?;
            }
        }
        change.commit().map_err(fail)
    }

    fn run(row: &Row) -> rusqlite::Result<(i64, Run)> {
        let number = |at: usize| row.get::<_, i64>(at).map(|value| value.max(0) as u64);
        let codes: String = row.get(12)?;
        let run = Run {
            id: row.get(1)?,
            started_ms: number(2)?,
            duration_ms: number(3)?,
            command: row.get(4)?,
            checker_version: row.get(5)?,
            label: row.get(6)?,
            exit: number(7)?,
            files: number(8)?,
            errors: number(9)?,
            warnings: number(10)?,
            omitted: number(11)?,
            codes: parse_json(&codes)
                .and_then(|value| decode_codes(&value))
                .unwrap_or_default(),
            findings: Vec::new(),
        };
        Ok((row.get(0)?, run))
    }

    /// Newest runs first, without their findings.
    pub fn recent(path: &Path, limit: usize) -> Result<Vec<Run>, String> {
        let fail = |error: rusqlite::Error| format!("{}: {error}", path.display());
        let db = open(path, false)?;
        let mut query = db
            .prepare(&format!(
                "SELECT {COLUMNS} FROM runs ORDER BY seq DESC LIMIT ?1"
            ))
            .map_err(fail)?;
        let rows = query.query_map([limit as i64], run).map_err(fail)?;
        rows.map(|row| row.map(|(_, run)| run).map_err(fail))
            .collect()
    }

    pub fn find(path: &Path, id: &str) -> Result<Option<Run>, String> {
        let fail = |error: rusqlite::Error| format!("{}: {error}", path.display());
        let db = open(path, false)?;
        let mut query = db
            .prepare(&format!("SELECT {COLUMNS} FROM runs WHERE id = ?1"))
            .map_err(fail)?;
        let mut rows = query.query_map([id], run).map_err(fail)?;
        let Some(found) = rows.next() else {
            return Ok(None);
        };
        let (seq, mut found) = found.map_err(fail)?;
        let mut query = db
            .prepare(
                "SELECT path, code, severity, line, col, message FROM findings
                 WHERE run = ?1 ORDER BY position",
            )
            .map_err(fail)?;
        found.findings = query
            .query_map([seq], |row| {
                Ok((
                    row.get(0)?,
                    Finding {
                        code: row.get(1)?,
                        severity: severity(&row.get::<_, String>(2)?),
                        line: row.get(3)?,
                        column: row.get(4)?,
                        message: row.get(5)?,
                    },
                ))
            })
            .and_then(Iterator::collect)
            .map_err(fail)?;
        Ok(Some(found))
    }

    /// Delete all but the newest `keep` runs. Returns how many were removed.
    pub fn prune(path: &Path, keep: u64) -> Result<usize, String> {
        if !path.exists() {
            return Err(format!("{}: no such file", path.display()));
        }
        open(path, true)?
            .execute(
                "DELETE FROM runs WHERE seq NOT IN (SELECT seq FROM runs ORDER BY seq DESC LIMIT ?1)",
                [keep as i64],
            )
            .map_err(|error| format!("{}: {error}", path.display()))
    }
}

#[cfg(not(feature = "sqlite"))]
mod store {
    use std::path::Path;

    use crate::history::Run;

    const MISSING: &str =
        "this build has no SQLite support; use --log, or build with `--features sqlite`";

    pub fn insert(_: &Path, _: &Run) -> Result<(), String> {
        Err(MISSING.to_string())
    }
    pub fn recent(_: &Path, _: usize) -> Result<Vec<Run>, String> {
        Err(MISSING.to_string())
    }
    pub fn find(_: &Path, _: &str) -> Result<Option<Run>, String> {
        Err(MISSING.to_string())
    }
    pub fn prune(_: &Path, _: u64) -> Result<usize, String> {
        Err(MISSING.to_string())
    }
}

pub use store::{find, insert, prune, recent};
