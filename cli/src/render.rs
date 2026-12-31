//! Output formats. Every format carries the same findings in the same order.

use atto_borrow_checker::source_precheck_v1::{Finding, Severity};
use atto_borrow_checker::wire_v1::{write_json, Json};

use crate::args::Format;
use crate::catalog;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const RESULT_SCHEMA: &str = "atto-borrow-check-v1";

pub fn s(text: impl Into<String>) -> Json {
    Json::Str(text.into())
}

pub fn n(value: usize) -> Json {
    Json::Int(value as u64)
}

pub fn obj(fields: Vec<(&str, Json)>) -> Json {
    Json::Obj(
        fields
            .into_iter()
            .map(|(name, value)| (name.to_string(), value))
            .collect(),
    )
}

/// How much a clean result means. Tools must not present the first as proof.
#[derive(Clone, Copy)]
pub enum Assurance {
    /// Rules decidable from one source file. Clean does not mean safe.
    SourceRules,
    /// The canonical verifier accepted or rejected one exported function.
    CanonicalMir,
}

impl Assurance {
    fn name(self) -> &'static str {
        match self {
            Assurance::SourceRules => "source-rules",
            Assurance::CanonicalMir => "canonical-mir",
        }
    }
}

pub struct Report {
    pub assurance: Assurance,
    pub files: Vec<(String, Vec<Finding>)>,
}

impl Report {
    pub fn findings(&self) -> impl Iterator<Item = (&str, &Finding)> {
        self.files
            .iter()
            .flat_map(|(path, findings)| findings.iter().map(move |f| (path.as_str(), f)))
    }

    pub fn count(&self, severity: Severity) -> usize {
        self.findings()
            .filter(|(_, f)| f.severity == severity)
            .count()
    }

    pub fn fails(&self, deny_warnings: bool) -> bool {
        self.count(Severity::Error) > 0 || deny_warnings && self.count(Severity::Warning) > 0
    }

    pub fn render(&self, format: Format) -> String {
        match format {
            Format::Text => self.text(),
            Format::Json => write_json(&self.json()) + "\n",
            Format::Jsonl => self.jsonl(),
            Format::Sarif => write_json(&self.sarif()) + "\n",
        }
    }

    fn text(&self) -> String {
        self.findings()
            .map(|(path, finding)| {
                format!(
                    "{path}:{}:{}: {}[{}] {}\n",
                    finding.line,
                    finding.column,
                    finding.severity.name(),
                    finding.code,
                    finding.message
                )
            })
            .collect()
    }

    fn summary(&self) -> Json {
        obj(vec![
            ("schema", s(RESULT_SCHEMA)),
            ("assurance", s(self.assurance.name())),
            ("errors", n(self.count(Severity::Error))),
            ("warnings", n(self.count(Severity::Warning))),
            ("files", n(self.files.len())),
        ])
    }

    fn json(&self) -> Json {
        let files = self
            .files
            .iter()
            .map(|(path, findings)| {
                obj(vec![
                    ("path", s(path)),
                    (
                        "findings",
                        Json::Arr(findings.iter().map(|f| finding_json(path, f)).collect()),
                    ),
                ])
            })
            .collect();
        obj(vec![
            ("schema", s(RESULT_SCHEMA)),
            ("files", Json::Arr(files)),
            ("summary", self.summary()),
        ])
    }

    fn jsonl(&self) -> String {
        let mut out: String = self
            .findings()
            .map(|(path, finding)| write_json(&finding_json(path, finding)) + "\n")
            .collect();
        out.push_str(&write_json(&self.summary()));
        out.push('\n');
        out
    }

    fn sarif(&self) -> Json {
        let mut codes: Vec<&str> = self.findings().map(|(_, f)| f.code.as_str()).collect();
        codes.sort_unstable();
        codes.dedup();
        let rules = codes
            .iter()
            .map(|code| {
                let level = self
                    .findings()
                    .find(|(_, f)| f.code == *code)
                    .map_or("warning", |(_, f)| f.severity.name());
                obj(vec![
                    ("id", s(*code)),
                    ("name", s(code.trim_start_matches(['E', 'W', '_']))),
                    (
                        "shortDescription",
                        obj(vec![("text", s(catalog::title(code)))]),
                    ),
                    ("helpUri", s(catalog::HELP_URL)),
                    ("defaultConfiguration", obj(vec![("level", s(level))])),
                ])
            })
            .collect();
        let results = self
            .findings()
            .map(|(path, finding)| {
                obj(vec![
                    ("ruleId", s(&finding.code)),
                    ("level", s(finding.severity.name())),
                    ("message", obj(vec![("text", s(&finding.message))])),
                    (
                        "locations",
                        Json::Arr(vec![obj(vec![(
                            "physicalLocation",
                            obj(vec![
                                ("artifactLocation", obj(vec![("uri", s(uri(path)))])),
                                (
                                    "region",
                                    // SARIF counts from 1. A finding about a
                                    // whole document points at its start.
                                    obj(vec![
                                        ("startLine", n(finding.line.max(1) as usize)),
                                        ("startColumn", n(finding.column.max(1) as usize)),
                                    ]),
                                ),
                            ]),
                        )])]),
                    ),
                ])
            })
            .collect();
        obj(vec![
            (
                "$schema",
                s("https://json.schemastore.org/sarif-2.1.0.json"),
            ),
            ("version", s("2.1.0")),
            (
                "runs",
                Json::Arr(vec![obj(vec![
                    (
                        "tool",
                        obj(vec![(
                            "driver",
                            obj(vec![
                                ("name", s("atto-borrow-check")),
                                ("version", s(VERSION)),
                                ("informationUri", s(catalog::HOME_URL)),
                                ("rules", Json::Arr(rules)),
                            ]),
                        )]),
                    ),
                    // Columns count characters, not UTF-16 units.
                    ("columnKind", s("unicodeCodePoints")),
                    ("results", Json::Arr(results)),
                ])]),
            ),
        ])
    }
}

pub fn finding_json(path: &str, finding: &Finding) -> Json {
    obj(vec![
        ("path", s(path)),
        ("code", s(&finding.code)),
        ("severity", s(finding.severity.name())),
        ("line", n(finding.line as usize)),
        ("column", n(finding.column as usize)),
        ("message", s(&finding.message)),
    ])
}

/// A path as a URI reference. Spaces, quotes and non-ASCII are escaped.
fn uri(path: &str) -> String {
    let mut out = String::new();
    if path.starts_with('/') {
        out.push_str("file://");
    }
    for byte in path
        .replace('\\', if cfg!(windows) { "/" } else { "\\" })
        .bytes()
    {
        if byte.is_ascii_alphanumeric() || b"-._~/".contains(&byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}
