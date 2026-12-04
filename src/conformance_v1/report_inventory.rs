use std::collections::{BTreeMap, BTreeSet};

use crate::mir_v1::is_hex;
use crate::wire_v1::{Fields, Json, WireError};

use super::{BackendRecord, BACKENDS};

const SCHEMA: &str = "atto-borrow-report-inventory-v1";

#[derive(Debug)]
struct SourceUnit<'a> {
    path: &'a str,
    sha256: &'a str,
    remaining: BTreeMap<u64, &'a str>,
}

/// Independently supplied source and function identities for one backend report.
#[derive(Debug)]
pub struct ReportInventory<'a> {
    backend: &'a str,
    compiler_git_sha: &'a str,
    units: BTreeMap<u64, SourceUnit<'a>>,
}

fn invalid(at: String, message: impl Into<String>) -> WireError {
    return WireError {
        at,
        message: message.into(),
    };
}

impl<'a> ReportInventory<'a> {
    pub fn decode(value: &'a Json) -> Result<Self, WireError> {
        let mut fields = Fields::of(value, "")?;
        if fields.str("schema")? != SCHEMA {
            return Err(invalid(
                fields.path("schema"),
                format!("expected schema {SCHEMA}"),
            ));
        }
        let backend = fields.str("backend")?;
        if !BACKENDS.contains(&backend) {
            return Err(invalid(
                fields.path("backend"),
                format!("unknown backend {backend:?}"),
            ));
        }
        let compiler_git_sha = fields.str("compilerGitSha")?;
        if !is_hex(compiler_git_sha, 40) {
            return Err(invalid(
                fields.path("compilerGitSha"),
                "expected a 40-digit hexadecimal Git commit SHA",
            ));
        }
        let mut units = BTreeMap::new();
        let mut paths = BTreeSet::new();
        let mut has_functions = false;
        for (index, value) in fields.arr("sources")?.iter().enumerate() {
            let mut source = Fields::of(value, &format!("sources[{index}]"))?;
            let id = source.u64("sourceUnitId")?;
            if id == 0 || units.contains_key(&id) {
                return Err(invalid(
                    source.path("sourceUnitId"),
                    "expected a unique nonzero source unit ID",
                ));
            }
            let path = source.str("sourcePath")?;
            if path.trim().is_empty() || !paths.insert(path) {
                return Err(invalid(
                    source.path("sourcePath"),
                    "expected a unique non-empty source path",
                ));
            }
            let sha256 = source.str("sourceSha256")?;
            if !is_hex(sha256, 64) {
                return Err(invalid(
                    source.path("sourceSha256"),
                    "expected a 64-digit hexadecimal SHA-256 digest",
                ));
            }
            let mut remaining = BTreeMap::new();
            for (index, value) in source.arr("functions")?.iter().enumerate() {
                let mut function =
                    Fields::of(value, &format!("{}[{index}]", source.path("functions")))?;
                let function_id = function.u64("functionId")?;
                let name = function.str("function")?;
                if function_id == 0 || remaining.insert(function_id, name).is_some() {
                    return Err(invalid(
                        function.path("functionId"),
                        "expected a unique nonzero function ID within the source unit",
                    ));
                }
                if name.trim().is_empty() {
                    return Err(invalid(
                        function.path("function"),
                        "expected a non-empty function name",
                    ));
                }
                function.finish()?;
            }
            has_functions |= !remaining.is_empty();
            source.finish()?;
            units.insert(
                id,
                SourceUnit {
                    path,
                    sha256,
                    remaining,
                },
            );
        }
        if !has_functions {
            return Err(invalid(
                fields.path("sources"),
                "inventory contains no functions",
            ));
        }
        fields.finish()?;
        return Ok(Self {
            backend,
            compiler_git_sha,
            units,
        });
    }

    /// Check one row and consume its expected identity. A duplicate is an error
    /// even if both rows agree with the canonical checker.
    pub fn observe(&mut self, record: &BackendRecord) -> Result<(), String> {
        if record.backend != self.backend {
            return Err(format!(
                "backend {:?} differs from inventory {:?}",
                record.backend, self.backend
            ));
        }
        if !self
            .compiler_git_sha
            .eq_ignore_ascii_case(&record.compiler_git_sha)
        {
            return Err("compilerGitSha differs from source inventory".into());
        }
        let mir = record
            .mir
            .as_ref()
            .map_err(|_| "source inventory requires MIR for each report record")?;
        let producer = &mir.function.producer;
        let unit = self
            .units
            .get_mut(&producer.source_unit_id)
            .ok_or_else(|| {
                format!(
                    "unknown sourceUnitId {} for {:?}",
                    producer.source_unit_id, record.source_path
                )
            })?;
        if record.source_path != unit.path {
            return Err(format!(
                "sourcePath {:?} differs from inventory {:?} for sourceUnitId {}",
                record.source_path, unit.path, producer.source_unit_id
            ));
        }
        if !unit.sha256.eq_ignore_ascii_case(&producer.source_sha256) {
            return Err(format!(
                "sourceSha256 differs from inventory for {:?}",
                unit.path
            ));
        }
        let expected = unit.remaining.get(&producer.function_id).ok_or_else(|| {
            format!(
                "unexpected or duplicate functionId {} in {:?}",
                producer.function_id, unit.path
            )
        })?;
        if record.function != *expected {
            return Err(format!(
                "function {:?} differs from inventory {expected:?} for functionId {} in {:?}",
                record.function, producer.function_id, unit.path
            ));
        }
        unit.remaining.remove(&producer.function_id);
        return Ok(());
    }

    pub fn finish(self) -> Result<(), String> {
        for unit in self.units.values() {
            if let Some((id, name)) = unit.remaining.first_key_value() {
                return Err(format!(
                    "missing function {name:?} (functionId {id}) in {:?}",
                    unit.path
                ));
            }
        }
        return Ok(());
    }
}
