//! Shared ownership programs: one expected verdict per case, spelled for each
//! compiler, so that every `atto-source.*` borrow checker answers the same
//! questions.
//!
//! `conformance/ownership-programs-v1/programs.json` holds the cases. The body
//! of `main` is written once with placeholders such as `<<take c>>`; a dialect
//! says how one compiler spells each of them, and `null` where it has no
//! spelling. A case that names the operand `mail` is not about `main`: its body
//! is the `receive` of an actor, and `mail` is the object that it was sent. [`render`] writes the programs, the compiler exports an
//! `atto-borrow-backend-report-v1` report for them, and [`judge`] compares.
//!
//! The expected verdicts are written by hand. A compiler passes on its own
//! verdict; an exported graph is a second, separate check of the same case.

use std::collections::{BTreeMap, BTreeSet};

use crate::conformance_v1::{
    code_conforms, code_info, verdict_for_mir_with, BackendRecord, CodeClass, EngineMode,
};
use crate::random_ownership_v1::Skip;
use crate::verdict_cache_v1::sha256;
use crate::wire_v1::{Fields, Json, WireError};

pub const SCHEMA: &str = "atto-ownership-programs-v1";
/// As an operand, and alone: the object that an actor was sent.
const MAIL: &str = "mail";
/// Placeholders that a case may use, sorted, with their operand count.
const SPELLINGS: &[(&str, usize)] = &[
    ("bind", 2),
    ("lend", 1),
    ("lend_mut", 1),
    ("loan", 2),
    ("loan_mut", 2),
    ("mail", 0),
    ("send", 1),
    ("take", 1),
];

pub struct Case {
    pub id: String,
    pub title: String,
    /// `None` when the program is valid, else the canonical diagnostic.
    pub diagnostic: Option<String>,
    pub main: Vec<String>,
}

/// How one compiler writes the operations and the helper functions.
pub struct Dialect {
    pub status: String,
    spell: BTreeMap<String, Option<String>>,
    helpers: BTreeMap<String, Option<String>>,
    /// Set when an actor may not use a class of its own file.
    library: Option<Library>,
    /// Cases this compiler is known to get wrong, with the reason.
    pub known: BTreeMap<String, String>,
    /// Diagnostics of rules that only this compiler has, with the reason. It may
    /// refuse any program with one of them, so that is not a new failure.
    known_codes: BTreeMap<String, String>,
}

/// How a program with an actor imports its class and helpers from a second file.
struct Library {
    /// The line that imports the class; `$1` is the path of that file.
    class: String,
    /// The line that imports the helper `$1` from the file `$2`.
    helper: String,
    /// How the program then names the helper `$1`.
    call: String,
}

pub struct Programs {
    /// Ends with the `end` of the class.
    prelude: Vec<String>,
    /// Methods of that class. A program gets only those that it calls.
    methods: BTreeMap<String, Option<String>>,
    /// The actor that receives what `<<send c>>` sends, and the statement that
    /// starts it. Only a program that sends gets them.
    actor: Vec<String>,
    start: String,
    /// The first lines of the actor whose `receive` is the body of a case about
    /// received mail.
    receive: Vec<String>,
    pub dialects: BTreeMap<String, Dialect>,
    pub cases: Vec<Case>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Rendered {
    Source(String),
    /// A program in two files. The second one goes to [`library_path`].
    Linked {
        source: String,
        library: String,
    },
    /// The dialect cannot write this case; the text names what is missing.
    Gap(String),
}

/// Where a program in two files keeps the second one, relative to the first.
pub fn library_path(id: &str) -> String {
    return format!("library/{id}.atto");
}

fn wire(at: &str, message: impl Into<String>) -> WireError {
    return WireError {
        message: message.into(),
        at: at.to_string(),
    };
}

fn strings(values: &[Json], at: &str) -> Result<Vec<String>, WireError> {
    return values
        .iter()
        .map(|value| match value {
            Json::Str(text) => Ok(text.clone()),
            _ => Err(wire(at, "expected strings")),
        })
        .collect();
}

fn table(value: &Json, at: &str) -> Result<BTreeMap<String, Option<String>>, WireError> {
    let Json::Obj(entries) = value else {
        return Err(wire(at, "expected an object"));
    };
    return entries
        .iter()
        .map(|(key, value)| match value {
            Json::Null => Ok((key.clone(), None)),
            Json::Str(text) => Ok((key.clone(), Some(text.clone()))),
            _ => Err(wire(at, format!("{key}: expected a string or null"))),
        })
        .collect();
}

/// A file name on every host: lowercase letters, digits and hyphens.
fn plain_id(id: &str) -> bool {
    return !id.is_empty()
        && id.len() <= 64
        && !id.starts_with('-')
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
}

/// Decode and validate the corpus. Every dialect must name every spelling and
/// every helper, so that a gap is always a decision and never an omission.
pub fn decode(value: &Json) -> Result<Programs, WireError> {
    let mut f = Fields::of(value, "")?;
    if f.str("schema")? != SCHEMA {
        return Err(wire("schema", format!("expected schema {SCHEMA}")));
    }
    let prelude = strings(f.arr("prelude")?, "prelude")?;
    if prelude.last().map(String::as_str) != Some("end") {
        return Err(wire("prelude", "the last line must end the class"));
    }
    let methods = table(f.req("methods")?, "methods")?;
    if methods.values().any(Option::is_none) {
        return Err(wire("methods", "a method needs a source text"));
    }
    let mut a = Fields::of(f.req("actor")?, "actor")?;
    let actor = strings(a.arr("source")?, "actor")?;
    let start = a.str("start")?.to_string();
    let receive = strings(a.arr("receive")?, "actor")?;
    a.finish()?;
    let mut cases = Vec::new();
    let mut ids = BTreeSet::new();
    for (index, value) in f.arr("cases")?.iter().enumerate() {
        let at = format!("cases[{index}]");
        let mut c = Fields::of(value, &at)?;
        let id = c.str("id")?.to_string();
        if !plain_id(&id) || !ids.insert(id.clone()) {
            return Err(wire(&at, format!("bad or repeated case id {id:?}")));
        }
        let title = c.str("title")?.to_string();
        let expected = c.str("expected")?;
        let diagnostic = c.opt_str("diagnostic")?.map(str::to_string);
        let semantic = diagnostic
            .as_deref()
            .is_some_and(|code| code_info(code).is_some_and(|i| i.class == CodeClass::Semantic));
        if !matches!(
            (expected, diagnostic.is_some(), semantic),
            ("accept", false, _) | ("reject", true, true)
        ) {
            return Err(wire(
                &at,
                "accept carries no diagnostic; reject needs a canonical ownership code",
            ));
        }
        let main = strings(c.arr("main")?, &at)?;
        c.finish()?;
        cases.push(Case {
            id,
            title,
            diagnostic,
            main,
        });
    }
    let Json::Obj(entries) = f.req("dialects")? else {
        return Err(wire("dialects", "expected an object"));
    };
    let mut dialects = BTreeMap::new();
    for (name, value) in entries {
        let at = format!("dialects.{name}");
        let mut d = Fields::of(value, &at)?;
        let status = d.str("status")?.to_string();
        let spell = table(d.req("spell")?, &at)?;
        let helpers = table(d.req("helpers")?, &at)?;
        let mut library = None;
        if let Some(value) = d.opt("library") {
            let mut l = Fields::of(value, &at)?;
            library = Some(Library {
                class: l.str("class")?.to_string(),
                helper: l.str("helper")?.to_string(),
                call: l.str("call")?.to_string(),
            });
            l.finish()?;
        }
        let mut known = BTreeMap::new();
        if let Some(value) = d.opt("known") {
            for (id, reason) in table(value, &at)? {
                let reason = reason.ok_or_else(|| wire(&at, "a known failure needs a reason"))?;
                if !ids.contains(&id) {
                    return Err(wire(&at, format!("known failure of unknown case {id:?}")));
                }
                known.insert(id, reason);
            }
        }
        let mut known_codes = BTreeMap::new();
        if let Some(value) = d.opt("known_codes") {
            for (code, reason) in table(value, &at)? {
                let reason = reason.ok_or_else(|| wire(&at, "a known code needs a reason"))?;
                known_codes.insert(code, reason);
            }
        }
        // Parts that random programs leave out, each with a reason.
        if let Some(value) = d.opt("random_skip") {
            let parts = table(value, &at)?;
            if parts.values().any(Option::is_none) {
                return Err(wire(&at, "random_skip needs a reason"));
            }
            Skip::of(parts.keys().map(String::as_str)).map_err(|e| wire(&at, e))?;
        }
        d.finish()?;
        if !spell
            .keys()
            .map(String::as_str)
            .eq(SPELLINGS.iter().map(|(name, _)| *name))
        {
            return Err(wire(&at, "spell must list exactly the known operations"));
        }
        let dialect = Dialect {
            status,
            spell,
            helpers,
            library,
            known,
            known_codes,
        };
        dialects.insert(name.clone(), dialect);
    }
    f.finish()?;
    let mut helper_sets = dialects.values().map(|d| d.helpers.keys());
    if let Some(first) = helper_sets.next() {
        let first: Vec<&String> = first.collect();
        if helper_sets.any(|other| !other.eq(first.iter().copied())) {
            return Err(wire("dialects", "every dialect must list the same helpers"));
        }
    }
    let programs = Programs {
        prelude,
        methods,
        actor,
        start,
        receive,
        dialects,
        cases,
    };
    for name in programs.dialects.keys() {
        for case in &programs.cases {
            render(&programs, name, case)?;
        }
    }
    return Ok(programs);
}

/// `helper(` as a whole word.
fn calls(text: &str, helper: &str) -> bool {
    return text.match_indices(helper).any(|(at, _)| {
        let before = text[..at].bytes().next_back();
        let word = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
        !before.is_some_and(word) && text[at + helper.len()..].starts_with('(')
    });
}

/// `text` with every call of `helper` written as `call`.
fn rename_calls(text: &str, helper: &str, call: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find(helper) {
        let end = at + helper.len();
        let before = rest[..at].bytes().next_back();
        let word = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
        out.push_str(&rest[..at]);
        let whole = !before.is_some_and(word) && rest[end..].starts_with('(');
        out.push_str(if whole { call } else { helper });
        rest = &rest[end..];
    }
    out.push_str(rest);
    return out;
}

/// Is the body of this case the `receive` of an actor? It then names the mail.
fn receives(case: &Case) -> bool {
    return case
        .main
        .iter()
        .flat_map(|line| line.split("<<").skip(1))
        .filter_map(|rest| rest.split(">>").next())
        .any(|placeholder| placeholder.split(' ').any(|word| word == MAIL));
}

/// Write one case for one dialect.
pub fn render(programs: &Programs, dialect: &str, case: &Case) -> Result<Rendered, WireError> {
    let d = programs
        .dialects
        .get(dialect)
        .ok_or_else(|| wire("dialects", format!("unknown dialect {dialect:?}")))?;
    let mut missing = BTreeSet::new();
    let mut body = String::new();
    for line in &case.main {
        let mut rest = line.as_str();
        body.push_str("  ");
        while let Some(start) = rest.find("<<") {
            let end = rest[start..]
                .find(">>")
                .ok_or_else(|| wire(&case.id, "placeholder is not closed"))?;
            body.push_str(&rest[..start]);
            let mut words = rest[start + 2..start + end].split(' ');
            let operation = words.next().unwrap_or_default();
            let operands: Vec<&str> = words.collect();
            if !SPELLINGS.contains(&(operation, operands.len())) {
                return Err(wire(&case.id, format!("bad placeholder {operation:?}")));
            }
            if operands.contains(&MAIL) && d.spell[MAIL].is_none() {
                missing.insert(MAIL.to_string());
            }
            match &d.spell[operation] {
                None => {
                    missing.insert(operation.to_string());
                }
                Some(text) => {
                    let mut text = text.clone();
                    for (index, operand) in operands.iter().enumerate() {
                        let mail = d.spell[MAIL].as_deref().filter(|_| *operand == MAIL);
                        let operand = mail.unwrap_or(operand);
                        text = text.replace(&format!("${}", index + 1), operand);
                    }
                    body.push_str(&text);
                }
            }
            rest = &rest[start + end + 2..];
        }
        body.push_str(rest);
        body.push('\n');
    }
    let source = case.main.join("\n");
    let sends = source.contains("<<send ");
    let receives = receives(case);
    let library = d.library.as_ref().filter(|_| sends || receives);
    let class_end = programs.prelude.len() - 1;
    let mut out = programs.prelude[..class_end].join("\n") + "\n";
    for (name, text) in &programs.methods {
        if calls(&source, name) {
            out.push_str(text.as_deref().unwrap_or_default());
            out.push('\n');
        }
    }
    out.push_str(&programs.prelude[class_end]);
    out.push('\n');
    let file = format!("./{}", library_path(&case.id));
    let mut imports = String::new();
    if let Some(library) = library {
        imports = library.class.replace("$1", &file) + "\n";
        out = format!("pub {out}");
    }
    for (name, text) in &d.helpers {
        if calls(&source, name) {
            if let Some(library) = library {
                let line = library.helper.replace("$1", name).replace("$2", &file);
                imports.push_str(&format!("{line}\n"));
                body = rename_calls(&body, name, &library.call.replace("$1", name));
                out.push_str("pub ");
            }
            match text {
                None => {
                    missing.insert(format!("{name}()"));
                }
                Some(text) => {
                    out.push_str(text);
                    out.push('\n');
                }
            }
        }
    }
    let second = library.map(|_| std::mem::replace(&mut out, imports));
    if sends {
        out.push_str(&programs.actor.join("\n"));
        out.push('\n');
    }
    if !missing.is_empty() {
        let missing: Vec<String> = missing.into_iter().collect();
        return Ok(Rendered::Gap(missing.join(", ")));
    }
    if receives {
        out.push_str(&programs.receive.join("\n"));
        out.push('\n');
    } else if sends || source.contains("await ") {
        // A program that waits needs a caller that may wait.
        out.push_str("pub susp fnc main(): int {\n");
    } else {
        out.push_str("pub fnc main(): int {\n");
    }
    if sends {
        out.push_str(&format!("  {}\n", programs.start));
    }
    out.push_str(&body);
    if receives {
        out.push_str("  }\nend\npub fnc main(): int { return 0; }\n");
    } else {
        out.push_str("}\n");
    }
    return Ok(match second {
        None => Rendered::Source(out),
        Some(library) => Rendered::Linked {
            source: out,
            library,
        },
    });
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Outcome {
    /// Right verdict and code; the exported graph gives the same answer.
    Pass,
    /// Right verdict and code, but no graph was exported to confirm it.
    PassWithoutGraph,
    /// The dialect has no spelling for an operation in this case.
    Gap,
    /// Listed under `known` and still wrong.
    KnownFailure,
    /// Listed under `known` but now right: remove the entry.
    KnownFailureFixed,
    WrongVerdict,
    WrongCode,
    /// The compiler is right but its exported graph says otherwise.
    GraphDisagrees,
    /// Rejected before ownership analysis, or a helper was rejected.
    NotAnalysed,
    /// The report has no record of `main` for this case.
    Missing,
}

impl Outcome {
    pub fn name(self) -> &'static str {
        return match self {
            Outcome::Pass => "PASS",
            Outcome::PassWithoutGraph => "PASS_WITHOUT_GRAPH",
            Outcome::Gap => "GAP",
            Outcome::KnownFailure => "KNOWN_FAILURE",
            Outcome::KnownFailureFixed => "KNOWN_FAILURE_FIXED",
            Outcome::WrongVerdict => "WRONG_VERDICT",
            Outcome::WrongCode => "WRONG_CODE",
            Outcome::GraphDisagrees => "GRAPH_DISAGREES",
            Outcome::NotAnalysed => "NOT_ANALYSED",
            Outcome::Missing => "MISSING",
        };
    }

    pub fn fails(self, require_graphs: bool) -> bool {
        return match self {
            Outcome::Pass | Outcome::Gap | Outcome::KnownFailure => false,
            Outcome::PassWithoutGraph => require_graphs,
            _ => true,
        };
    }
}

pub struct Finding {
    pub case: String,
    pub outcome: Outcome,
    pub detail: String,
}

/// The case a report line belongs to: the file name without its extension.
fn case_of(source_path: &str) -> &str {
    let file = source_path.rsplit(['/', '\\']).next().unwrap_or_default();
    return file.strip_suffix(".atto").unwrap_or(file);
}

/// Compare the report of `backend` with the expected verdicts. The backend has
/// the name of its dialect, unless it compiles the programs of another one.
///
/// `Err` means the report is not evidence for this corpus: another compiler,
/// an unknown or repeated record, or a graph of other source bytes.
pub fn judge(
    programs: &Programs,
    dialect: &str,
    backend: &str,
    records: &[BackendRecord],
    mode: EngineMode,
) -> Result<Vec<Finding>, WireError> {
    let mut sources = BTreeMap::new();
    for case in &programs.cases {
        sources.insert(case.id.as_str(), render(programs, dialect, case)?);
    }
    let mut by_case: BTreeMap<&str, BTreeMap<&str, &BackendRecord>> = BTreeMap::new();
    let mut commit: Option<&str> = None;
    for record in records {
        let id = case_of(&record.source_path);
        if record.backend != backend {
            let message = format!("report of {:?}, expected {backend:?}", record.backend);
            return Err(wire(id, message));
        }
        if *commit.get_or_insert(&record.compiler_git_sha) != record.compiler_git_sha {
            return Err(wire(id, "report mixes compiler commits"));
        }
        let Some(Rendered::Source(source) | Rendered::Linked { source, .. }) = sources.get(id)
        else {
            return Err(wire(id, "not a program of this dialect"));
        };
        if let Ok(mir) = &record.mir {
            let digest: String = sha256(source.as_bytes())
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect();
            if !mir
                .function
                .producer
                .source_sha256
                .eq_ignore_ascii_case(&digest)
            {
                return Err(wire(id, "the graph was exported from other source bytes"));
            }
        }
        if by_case
            .entry(id)
            .or_default()
            .insert(&record.function, record)
            .is_some()
        {
            return Err(wire(id, format!("repeated function {:?}", record.function)));
        }
    }
    let Dialect {
        known, known_codes, ..
    } = &programs.dialects[dialect];
    return Ok(programs
        .cases
        .iter()
        .map(|case| {
            let (mut outcome, mut detail) = match &sources[case.id.as_str()] {
                Rendered::Gap(missing) => (Outcome::Gap, format!("no spelling for {missing}")),
                Rendered::Source(_) | Rendered::Linked { .. } => {
                    let functions = by_case.get(case.id.as_str());
                    let (outcome, detail) = judge_case(programs, case, functions, mode);
                    let refusal = functions
                        .into_iter()
                        .flat_map(BTreeMap::values)
                        .find_map(|record| known_codes.get(record.local.code.as_deref()?));
                    match (outcome, refusal) {
                        (Outcome::WrongVerdict | Outcome::WrongCode, Some(reason)) => {
                            (Outcome::KnownFailure, format!("{reason} ({detail})"))
                        }
                        _ => (outcome, detail),
                    }
                }
            };
            if let Some(reason) = known.get(&case.id) {
                if matches!(outcome, Outcome::Pass | Outcome::PassWithoutGraph) {
                    outcome = Outcome::KnownFailureFixed;
                    detail = format!("remove the known failure: {reason}");
                } else if matches!(
                    outcome,
                    Outcome::WrongVerdict | Outcome::WrongCode | Outcome::NotAnalysed
                ) {
                    outcome = Outcome::KnownFailure;
                    detail = format!("{reason} ({detail})");
                }
            }
            Finding {
                case: case.id.clone(),
                outcome,
                detail,
            }
        })
        .collect());
}

fn judge_case(
    programs: &Programs,
    case: &Case,
    functions: Option<&BTreeMap<&str, &BackendRecord>>,
    mode: EngineMode,
) -> (Outcome, String) {
    let shown = |code: Option<&str>| code.unwrap_or("accept").to_string();
    let Some(functions) = functions else {
        return (Outcome::Missing, "no record".to_string());
    };
    // Each compiler has its own name for a `receive`. It is the one function
    // that the program does not name.
    let receives = receives(case);
    let helpers = programs.dialects.values().next().map(|d| &d.helpers);
    let asked = |name: &str| {
        if !receives {
            return name == "main";
        }
        return name != "main"
            && !programs.methods.contains_key(name)
            && !helpers.is_some_and(|helpers| helpers.contains_key(name));
    };
    for (name, record) in functions {
        if !asked(name) && !record.local.accept {
            let code = shown(record.local.code.as_deref());
            return (Outcome::NotAnalysed, format!("{name}: {code}"));
        }
    }
    let refused = functions
        .iter()
        .find(|(name, record)| asked(name) && !record.local.accept);
    let Some((judged, record)) = refused.or_else(|| functions.iter().find(|(name, _)| asked(name)))
    else {
        return (Outcome::Missing, "no record of the body".to_string());
    };
    let expected = case.diagnostic.as_deref();
    let local = record.local.code.as_deref();
    let detail = format!("expected {}, got {}", shown(expected), shown(local));
    match (local, expected) {
        (None, None) => {}
        (Some(local), Some(expected)) if code_conforms(local, expected) => {}
        (Some(_), Some(_)) => return (Outcome::WrongCode, detail),
        _ => return (Outcome::WrongVerdict, detail),
    }
    let mut unconfirmed = String::new();
    for (name, record) in functions {
        let expected = if name == judged { expected } else { None };
        match &record.mir {
            Err(reason) => unconfirmed = format!("{name}: {reason}"),
            Ok(mir) => {
                let (verdict, _) = verdict_for_mir_with(mir, mode);
                if verdict.code() != expected {
                    let detail = format!(
                        "{name}: expected {}, graph gives {}",
                        shown(expected),
                        shown(verdict.code())
                    );
                    return (Outcome::GraphDisagrees, detail);
                }
            }
        }
    }
    if !unconfirmed.is_empty() {
        return (Outcome::PassWithoutGraph, unconfirmed);
    }
    return (Outcome::Pass, String::new());
}
