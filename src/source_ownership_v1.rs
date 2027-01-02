//! Source-level ownership rules for a file and its direct module contracts.
//!
//! The rules follow atto-spec: ownership operators are written at call sites
//! only (`decisions/2026-12-31-ownership-operators-call-site-only.md`) and
//! `language/implicit-argument-borrow-v1.md` gives the call contract.
//!
//! This is a lexical pass, not a proof. It reports a finding only when the
//! callee has one known declaration, the binding has exactly one
//! declaration in the callable, and control flow cannot change the answer.
//! Everything else is left to the compiler's own checker and to `verify-mir`,
//! so silence here never means that a program is safe.

use std::cell::Cell;
use std::collections::BTreeMap;

use crate::source_precheck_v1::{Finding, Severity, Token, TokenKind};

mod captures;
mod inputs;
mod loans;

/// An ownership operator appears in a declaration.
pub const OPERATOR_IN_SIGNATURE: &str = "E_OWNERSHIP_OPERATOR_IN_SIGNATURE";
/// `f(mut x)`: `mut` is not a call-site operator.
pub const CALLSITE_MUT: &str = "E_CALLSITE_MUT_REQUIRES_BORROW";
/// An owned value is passed bare to a `mut` parameter.
pub const BORROW_MUT_REQUIRED: &str = "E_BORROW_MUT_REQUIRED";
/// Loans in one call overlap, or `take!` targets a read-only parameter.
pub const BORROW: &str = "E_BORROW";
/// A binding is used after a transfer or independent task capture.
pub const MOVED: &str = "E_MOVED";
/// A parameter moved in the callee requires transfer at the call.
pub const OWNERSHIP: &str = "E_OWNERSHIP";

/// The file nests too deeply to finish these rules in bounded time.
pub const BUDGET: &str = "E_SOURCE_BUDGET";

/// Steps for one file. Ordinary code needs a few per token.
const MAX_STEPS: usize = 20_000_000;
/// How far to look for the end of one type or declaration, in tokens.
const LOOKAHEAD: usize = 256;

/// Counts work, so that hostile nesting cannot make the rules quadratic.
struct Work(Cell<usize>);

impl Work {
    /// Take `steps`; false once the file has used up its share.
    fn spend(&self, steps: usize) -> bool {
        self.0.set(self.0.get().saturating_sub(steps + 1));
        self.0.get() > 0
    }
}

const OPERATORS: &[&str] = &["borrow", "take", "share", "copy", "move"];
const CONTROL: &[&str] = &[
    "if", "elif", "while", "for", "loop", "match", "switch", "select", "catch", "guard", "unless",
    "return", "await", "with", "on", "case", "and", "or", "not", "do", "then", "else",
];
/// Words that end a block or start an alternative path, so that a later use
/// may not follow the transfer.
const PATH_ENDS: &[&str] = &[
    "fi", "done", "end", "else", "elif", "elsif", "elseif", "case", "on", "default", "catch",
    "finally", "recover",
];

fn word(tokens: &[Token], at: usize) -> Option<&str> {
    tokens.get(at).and_then(Token::word)
}

fn mark(tokens: &[Token], at: usize, expected: char) -> bool {
    tokens.get(at).is_some_and(|token| token.mark(expected))
}

/// `borrow!`, `take!`, `share!`, `copy!` or `move!`, written without a gap.
fn operator(tokens: &[Token], at: usize) -> Option<&str> {
    let name = word(tokens, at).filter(|name| OPERATORS.contains(name))?;
    let (keyword, bang) = (&tokens[at], tokens.get(at + 1)?);
    (bang.mark('!')
        && keyword.line == bang.line
        && keyword.column + name.len() as u32 == bang.column)
        .then_some(name)
}

/// First token after an operator, skipping `!!` and a following `mut`.
fn operand(tokens: &[Token], at: usize) -> usize {
    let mut next = at + 2;
    if mark(tokens, next, '!') {
        next += 1;
    }
    if word(tokens, next) == Some("mut") {
        next += 1;
    }
    next
}

/// For every opening bracket, the index of its partner.
fn partners(tokens: &[Token]) -> Vec<Option<usize>> {
    let mut result = vec![None; tokens.len()];
    let mut stack: Vec<(usize, char)> = Vec::new();
    for (at, token) in tokens.iter().enumerate() {
        let TokenKind::Mark(ch) = token.kind else {
            continue;
        };
        match ch {
            '(' => stack.push((at, ')')),
            '[' => stack.push((at, ']')),
            '{' => stack.push((at, '}')),
            // Delimiter errors are reported by the lexer; skip bad pairs.
            _ => {
                if let Some((open, _)) = stack.pop_if(|(_, close)| *close == ch) {
                    result[open] = Some(at);
                    result[at] = Some(open);
                }
            }
        }
    }
    result
}

/// Split `open..close` at top-level commas. `<...>` counts as a bracket only
/// in declarations, where it cannot be a comparison.
fn items(tokens: &[Token], open: usize, close: usize, generics: bool) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut start = open + 1;
    for at in open + 1..close {
        let TokenKind::Mark(ch) = tokens[at].kind else {
            continue;
        };
        match ch {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth -= 1,
            '<' if generics => depth += 1,
            '>' if generics && !mark(tokens, at - 1, '-') && !mark(tokens, at - 1, '=') => {
                depth -= 1;
            }
            ',' if depth == 0 => {
                out.push((start, at));
                start = at + 1;
            }
            _ => {}
        }
    }
    if start < close {
        out.push((start, close));
    }
    out
}

#[derive(Clone, Debug)]
struct Formal {
    /// The body transfers the whole incoming binding.
    kept: bool,
    /// A writable parameter is used after a suspension in this body.
    across_await: bool,
    rebind: bool,
    writable: bool,
    /// Accepts `take!`: marked `mut` or `rebind`, or written in the old form.
    consumes: bool,
    /// The formal has no ownership to check (`int`, `bool`, ...).
    scalar: bool,
}

struct Callable {
    name: Option<String>,
    /// Index of the parameter list's `(` and `)`.
    params: (usize, usize),
    /// Body braces, when the body is written with braces.
    body: Option<(usize, usize)>,
    formals: Vec<Formal>,
}

const SCALARS: &[&str] = &[
    "int", "uint", "bool", "float", "double", "char", "byte", "i8", "i16", "i32", "i64", "u8",
    "u16", "u32", "u64", "usize", "isize", "f32", "f64", "void", "unit",
];

fn formal(tokens: &[Token], (from, to): (usize, usize)) -> Formal {
    let words = || (from..to).filter_map(|at| word(tokens, at));
    let old = (from..to).any(|at| matches!(operator(tokens, at), Some("take" | "move")));
    let writable = words().any(|name| name == "mut");
    let rebind = words().any(|name| name == "rebind");
    Formal {
        kept: false,
        across_await: false,
        rebind,
        writable,
        consumes: writable || rebind || old,
        scalar: words().any(|name| SCALARS.contains(&name)),
    }
}

/// Functions, methods, constructors and actor receive turns.
fn callables(tokens: &[Token], pair: &[Option<usize>], work: &Work) -> Vec<Callable> {
    let mut out: Vec<Callable> = Vec::new();
    for at in 0..tokens.len() {
        let Some(kind) = word(tokens, at)
            .filter(|name| matches!(*name, "fnc" | "mtd" | "routine" | "constructor" | "receive"))
        else {
            continue;
        };
        // `x.fnc` and `import fnc x` are not declarations.
        if at > 0 && (mark(tokens, at - 1, '.') || word(tokens, at - 1) == Some("import")) {
            continue;
        }
        // A call to a function named receive does not introduce a new scope.
        if kind == "receive"
            && !(mark(tokens, at + 1, '(')
                && (word(tokens, at + 2) == Some("ActorMail")
                    || (mark(tokens, at + 3, ':') && word(tokens, at + 4) == Some("ActorMail"))))
        {
            continue;
        }
        // The parameter list is the last `(...)` before the result or body.
        let mut cursor = at + 1;
        let mut name = None;
        let mut params = None;
        while cursor < tokens.len() && cursor < at + 64 {
            if mark(tokens, cursor, '(') {
                let Some(close) = pair[cursor] else { break };
                params = Some((cursor, close));
                cursor = close + 1;
                // `mtd (Type self) name(...)` and `name(mut this)(...)`.
                let receiver = kind == "mtd" && name.is_none() && word(tokens, cursor).is_some();
                if receiver || mark(tokens, cursor, '(') {
                    continue;
                }
                break;
            }
            match &tokens[cursor].kind {
                TokenKind::Word(text) => name = Some(text.clone()),
                TokenKind::Mark('<') => {
                    let mut depth = 0i32;
                    while cursor < tokens.len().min(at + LOOKAHEAD) {
                        if mark(tokens, cursor, '<') {
                            depth += 1;
                        } else if mark(tokens, cursor, '>') {
                            depth -= 1;
                        }
                        if depth == 0 || mark(tokens, cursor, ';') || mark(tokens, cursor, '{') {
                            break;
                        }
                        cursor += 1;
                    }
                }
                TokenKind::Mark(';' | '{' | '}' | '=' | ')' | ',') => break,
                _ => {}
            }
            cursor += 1;
        }
        let Some(params) = params else { continue };
        if !work.spend(params.1 - params.0) {
            break;
        }
        let body = (params.1 + 1..tokens.len().min(params.1 + 96))
            .find(|next| ['{', ';', '}'].iter().any(|ch| mark(tokens, *next, *ch)))
            .filter(|next| mark(tokens, *next, '{'))
            .and_then(|open| Some((open, pair[open]?)));
        let mut callable = Callable {
            name: name.filter(|_| kind != "constructor"),
            params,
            body,
            formals: items(tokens, params.0, params.1, true)
                .into_iter()
                .map(|range| formal(tokens, range))
                .collect(),
        };
        mark_transfers(tokens, pair, &mut callable, work);
        out.push(callable);
    }
    // In source order, so that nested callables follow their parent.
    out.sort_by_key(|callable| callable.params);
    out.dedup_by_key(|callable| callable.params);
    out
}

fn finding(token: &Token, code: &str, message: String) -> Finding {
    Finding {
        code: code.to_string(),
        severity: Severity::Error,
        line: token.line,
        column: token.column,
        message,
    }
}

fn replacement(name: &str) -> &'static str {
    match name {
        "borrow" => "write `T x` for a read loan or `mut T x` for a writable one",
        "take" | "move" => "write `rebind T x`, or `mut T x` if the body writes through it; the caller writes `take!`",
        "share" => "write `Shared<T> x`",
        _ => "write `T x`; the caller writes the copy",
    }
}

fn signature_operators(tokens: &[Token], found: &[Callable], out: &mut Vec<Finding>) {
    let mut report = |at: usize, name: &str| {
        out.push(finding(
            &tokens[at],
            OPERATOR_IN_SIGNATURE,
            format!(
                "`{name}!` is a call-site operator and cannot appear in a signature; {}",
                replacement(name)
            ),
        ));
    };
    for callable in found {
        for (from, to) in items(tokens, callable.params.0, callable.params.1, true) {
            for at in from..to {
                // A default value is an expression, where operators are legal.
                if mark(tokens, at, '=') && word(tokens, at - 1) != Some("lt") {
                    break;
                }
                if let Some(name) = operator(tokens, at) {
                    report(at, name);
                    break;
                }
            }
        }
        // `): borrow! T {` in a result type.
        let result = callable.params.1 + 1;
        if mark(tokens, result, ':') {
            if let Some(name) = operator(tokens, result + 1) {
                report(result + 1, name);
            }
        }
    }
    // Methods written without a keyword: an operator followed by a type *and*
    // a name can only be a parameter, since a call has one operand.
    let mut edges = vec![0i32; tokens.len() + 1];
    for callable in found {
        edges[callable.params.0 + 1] += 1;
        edges[callable.params.1] -= 1;
    }
    let mut inside = 0;
    for (at, edge) in edges.iter().enumerate().take(tokens.len()).skip(1) {
        inside += edge;
        let Some(name) = operator(tokens, at) else {
            continue;
        };
        // Keyword-free methods, interface members and closures can have
        // either or both parameter permissions before the offending word.
        let mut start = at;
        while start > 0 && matches!(word(tokens, start - 1), Some("mut" | "rebind")) {
            start -= 1;
        }
        if inside > 0
            || start == 0
            || !(mark(tokens, start - 1, '(')
                || mark(tokens, start - 1, ',')
                || mark(tokens, start - 1, '|'))
        {
            continue;
        }
        let mut next = operand(tokens, at);
        if word(tokens, next).is_none() {
            continue;
        }
        next += 1;
        if mark(tokens, next, '<') {
            let mut depth = 0i32;
            while next < tokens.len().min(at + LOOKAHEAD) && !mark(tokens, next, ';') {
                if mark(tokens, next, '<') {
                    depth += 1;
                } else if mark(tokens, next, '>') {
                    depth -= 1;
                }
                next += 1;
                if depth == 0 {
                    break;
                }
            }
        }
        let named = word(tokens, next).is_some_and(|name| !matches!(name, "as" | "in" | "is"));
        let lambda_end = mark(tokens, next + 1, '|')
            && mark(tokens, next + 2, '-')
            && mark(tokens, next + 3, '>');
        if named && (mark(tokens, next + 1, ',') || mark(tokens, next + 1, ')') || lambda_end) {
            report(at, name);
        }
    }
}

/// How one argument uses a whole local binding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Use {
    Bare,
    Borrow,
    Take,
}

struct Argument {
    at: usize,
    name: String,
    usage: Use,
    named: bool,
}

fn argument(tokens: &[Token], (from, to): (usize, usize)) -> Option<Argument> {
    let mut at = from;
    let mut named = false;
    if word(tokens, at).is_some() && (mark(tokens, at + 1, ':') || mark(tokens, at + 1, '=')) {
        at += 2;
        named = true;
    }
    let (usage, place) = match operator(tokens, at) {
        Some("take" | "move") => (Use::Take, operand(tokens, at)),
        Some("borrow") => (Use::Borrow, operand(tokens, at)),
        Some(_) => return None,
        None => (Use::Bare, at),
    };
    let name = word(tokens, place)?.to_string();
    (place + 1 == to).then_some(Argument {
        at,
        name,
        usage,
        named,
    })
}

/// Bindings of one callable: how often a name is declared, and whether the
/// declaration creates a fresh owner with `new`.
fn bindings(tokens: &[Token], callable: &Callable) -> BTreeMap<String, (u32, bool)> {
    let mut out: BTreeMap<String, (u32, bool)> = BTreeMap::new();
    let mut add = |name: &str, fresh: bool| {
        let entry = out.entry(name.to_string()).or_insert((0, fresh));
        entry.0 += 1;
        entry.1 = fresh;
    };
    for (from, to) in items(tokens, callable.params.0, callable.params.1, true) {
        // Type-first `T x` ends in the name; name-first `x: T` starts with it.
        let colon = (from..to).find(|at| mark(tokens, *at, ':'));
        let name = match colon {
            Some(colon) => word(tokens, colon - 1),
            None => (from..to).rev().find_map(|at| word(tokens, at)),
        };
        if let Some(name) = name {
            add(name, false);
        }
    }
    let Some((open, close)) = callable.body else {
        return out;
    };
    for at in open..close {
        if !matches!(
            word(tokens, at),
            Some("val" | "let" | "var" | "const" | "for")
        ) {
            continue;
        }
        for next in at + 1..close.min(at + 24) {
            if mark(tokens, next, '=')
                || mark(tokens, next, ':')
                || word(tokens, next) == Some("in")
            {
                if let Some(name) = word(tokens, next - 1) {
                    // `val x: T = new T()` keeps its initializer after the type.
                    let init = (next..close.min(next + LOOKAHEAD))
                        .find(|at| mark(tokens, *at, '=') || mark(tokens, *at, ';'))
                        .filter(|at| mark(tokens, *at, '='));
                    add(
                        name,
                        init.is_some_and(|at| word(tokens, at + 1) == Some("new")),
                    );
                }
                break;
            }
            if mark(tokens, next, ';') {
                break;
            }
        }
    }
    out
}

/// Only a transfer of the incoming value proves that the caller must give it
/// up. Do not infer this from a field move, a rebound name or an inner scope.
fn mark_transfers(tokens: &[Token], pair: &[Option<usize>], callable: &mut Callable, work: &Work) {
    let Some((open, close)) = callable.body else {
        return;
    };
    if !callable.formals.iter().any(|part| part.consumes)
        || !work.spend(close - open + callable.params.1 - callable.params.0)
    {
        return;
    }
    let scope = bindings(tokens, callable);
    let mut formals = BTreeMap::new();
    for ((from, to), formal) in items(tokens, callable.params.0, callable.params.1, true)
        .into_iter()
        .zip(&mut callable.formals)
    {
        if !formal.consumes || (from..to).any(|i| mark(tokens, i, '=')) {
            continue;
        }
        let end = (from..to).find(|&i| mark(tokens, i, ':')).unwrap_or(to);
        if let Some(name) = (from..end).rev().find_map(|i| word(tokens, i)) {
            if scope.get(name).is_some_and(|entry| entry.0 == 1) {
                formals.insert(name, formal);
            }
        }
    }
    let mut awaiting = false;
    let mut crossed = false;
    let mut straight = true;
    let mut inputs = inputs::Inputs::default();
    for at in open + 1..close {
        if !inputs.advance(tokens, pair, at, work) {
            return;
        }
        if let Some((start, end)) = captures::task(tokens, pair, at, close) {
            for name in captures::uses(tokens, start, end, work).keys() {
                if let Some(mode) = formals.get_mut(name).filter(|_| inputs.original(name)) {
                    mode.kept = !mode.scalar;
                }
            }
        }
        if word(tokens, at) == Some("return") || mark(tokens, at, '^') {
            if mark(tokens, at + 1, '|') {
                for name in captures::returned_lambda(tokens, at + 1, close, work) {
                    if let Some(mode) = formals.get_mut(name).filter(|_| inputs.original(name)) {
                        mode.kept = !mode.scalar;
                    }
                }
            } else if mark(tokens, at + 2, ';') {
                if let Some(mode) = word(tokens, at + 1)
                    .filter(|name| inputs.original(name))
                    .and_then(|name| formals.get_mut(name))
                {
                    mode.kept = !mode.scalar;
                }
            }
        }
        // A nested declaration or closure introduces new bindings which this
        // lexical pass cannot distinguish from the incoming ones.
        if mark(tokens, at, '|')
            || matches!(word(tokens, at), Some("fnc" | "mtd" | "routine" | "define"))
        {
            break;
        }
        if awaiting && mark(tokens, at, ';') {
            crossed = true;
        }
        if loans::boundary(tokens, at) {
            straight = false;
        }
        let Some(name) = word(tokens, at) else {
            continue;
        };
        if mark(tokens, at - 1, '.') {
            continue;
        }
        awaiting |= name == "await";
        if mark(tokens, at + 1, '=') && !mark(tokens, at + 2, '=')
            || mark(tokens, at + 1, '<') && mark(tokens, at + 2, '-')
        {
            if formals.contains_key(name) {
                inputs.replace(name, tokens, pair, at, work);
            }
        } else if at >= 2
            && inputs.original(name)
            && operator(tokens, at - 2) == Some("take")
            && matches!(tokens[at + 1].kind, TokenKind::Mark(')' | ',' | ';'))
        {
            if let Some(formal) = formals.get_mut(name) {
                formal.kept = true;
            }
        } else if crossed && straight && !label(tokens, at + 1) {
            if let Some(formal) = formals.get_mut(name) {
                formal.across_await = formal.writable;
            }
        }
    }
}

type Exports = BTreeMap<String, Option<Callable>>;
struct Targets<'a> {
    local: BTreeMap<&'a str, Option<&'a Callable>>,
    modules: BTreeMap<String, Exports>,
}

/// Only direct public functions of one module count. In particular, a class
/// method of the same name is not a contract for a module-qualified call.
fn exports(tokens: &[Token], work: &Work) -> Option<Exports> {
    let pair = partners(tokens);
    let mut found = callables(tokens, &pair, work).into_iter().peekable();
    let mut exported = Exports::new();
    let mut depth = 0usize;
    let mut module = false;
    let mut at = 0;
    while at < tokens.len() {
        if mark(tokens, at, '{') {
            at = pair[at]? + 1;
            continue;
        }
        match word(tokens, at) {
            Some("define") => {
                if depth == 0 {
                    if module
                        || !(word(tokens, at + 1) == Some("pub")
                            && word(tokens, at + 2) == Some("module")
                            || at > 0
                                && word(tokens, at - 1) == Some("pub")
                                && word(tokens, at + 1) == Some("module"))
                    {
                        return None;
                    }
                    module = true;
                }
                depth += 1;
            }
            Some("end") if at == 0 || !mark(tokens, at - 1, '.') => depth = depth.checked_sub(1)?,
            Some("fnc") if depth == 1 && at > 0 && word(tokens, at - 1) == Some("pub") => {
                let params = at + 2;
                while found.next_if(|f| f.params.0 < params).is_some() {}
                if let Some(function) = found.next_if(|f| f.params.0 == params) {
                    let name = function.name.clone()?;
                    exported
                        .entry(name)
                        .and_modify(|entry| *entry = None)
                        .or_insert(Some(function));
                }
            }
            _ => {}
        }
        at += 1;
    }
    (module && depth == 0).then_some(exported)
}

fn direct_modules(
    tokens: &[Token],
    mut load: impl FnMut(&str) -> Option<String>,
    work: &Work,
) -> BTreeMap<String, Exports> {
    let mut result = BTreeMap::new();
    // Bound the extra work per input. No recursion into transitive imports.
    let mut remaining = 32;
    for line in tokens.windows(6) {
        if word(line, 0) != Some("import")
            || word(line, 1) != Some("module")
            || word(line, 3) != Some("from")
            || !mark(line, 5, ';')
        {
            continue;
        }
        let (Some(alias), TokenKind::Literal(path)) = (word(line, 2), &line[4].kind) else {
            continue;
        };
        if let Some(previous) = result.get_mut(alias) {
            *previous = Exports::new();
            continue;
        }
        if remaining == 0 {
            break;
        }
        remaining -= 1;
        let Some(source) = load(path) else {
            continue;
        };
        let Some((imported, errors)) = crate::source_precheck_v1::tokenize(&source) else {
            continue;
        };
        if errors.is_empty() && work.spend(imported.len()) {
            if let Some(public) = exports(&imported, work) {
                result.insert(alias.to_owned(), public);
            }
        }
    }
    result
}

/// Index of the first token of the statement that contains `at`.
fn statement_start(tokens: &[Token], at: usize, floor: usize, work: &Work) -> usize {
    (floor..at)
        .rev()
        .find(|index| {
            !work.spend(1)
                || matches!(tokens[*index].kind, TokenKind::Mark(';' | '{' | '}'))
                || matches!(
                    word(tokens, *index),
                    Some("do" | "then" | "else" | "fi" | "done" | "end")
                )
        })
        .map_or(floor, |index| index + 1)
}

/// The first use of `name` that must run after the transfer at `at`.
fn use_after_transfer(
    tokens: &[Token],
    (open, close): (usize, usize),
    at: usize,
    after: usize,
    name: &str,
    work: &Work,
) -> Option<usize> {
    let start = statement_start(tokens, at, open + 1, work);
    if !work.spend(at - start) {
        return None;
    }
    // `mark` covers `?:`, `&&`, `||` and arrows, whose operands may not run.
    let conditional = (start..at).any(|index| {
        matches!(tokens[index].kind, TokenKind::Mark('?' | '&' | '|'))
            || (mark(tokens, index, '>')
                && (mark(tokens, index - 1, '-') || mark(tokens, index - 1, '=')))
            || matches!(
                word(tokens, index),
                Some(
                    "if" | "elif"
                        | "while"
                        | "match"
                        | "switch"
                        | "select"
                        | "on"
                        | "case"
                        | "defer"
                        | "and"
                        | "or"
                        | "unless"
                        | "guard"
                        | "for"
                        | "fnc"
                        | "in"
                )
            )
    });
    if conditional {
        return None;
    }
    let leaves = matches!(
        word(tokens, start),
        Some("return" | "throw" | "raise" | "panic" | "break" | "continue")
    ) || mark(tokens, start, '^');
    // Moving the old value in `set x <- renew(take! x);` does not
    // consume the value installed after the initializer finishes.
    let refills = word(tokens, start) == Some("set")
        && word(tokens, start + 1) == Some(name)
        && mark(tokens, start + 2, '<')
        && mark(tokens, start + 3, '-');
    let mut depth = 0i32;
    let mut index = after;
    while index < close && work.spend(1) {
        match &tokens[index].kind {
            TokenKind::Mark('{') => depth += 1,
            TokenKind::Mark('}') => {
                depth -= 1;
                if depth < 0 {
                    return None;
                }
            }
            TokenKind::Mark(';') if leaves || (refills && depth == 0) => return None,
            TokenKind::Mark('?') if leaves => return None,
            TokenKind::Mark(':') if leaves && !label(tokens, index) => return None,
            TokenKind::Word(text) if PATH_ENDS.contains(&text.as_str()) => return None,
            TokenKind::Word(text) if text == name => {
                if mark(tokens, index - 1, '.') || label(tokens, index + 1) {
                    index += 1;
                    continue;
                }
                let assigned = mark(tokens, index + 1, '=') && !mark(tokens, index + 2, '=')
                    || mark(tokens, index + 1, '<') && mark(tokens, index + 2, '-')
                    || matches!(
                        word(tokens, index - 1),
                        Some("val" | "let" | "var" | "const" | "mut" | "for" | "new" | "is")
                    );
                return (!assigned).then_some(index);
            }
            _ => {}
        }
        index += 1;
    }
    None
}

/// `name:` directly inside a call's parentheses is an argument label.
fn label(tokens: &[Token], colon: usize) -> bool {
    mark(tokens, colon, ':')
        && colon >= 2
        && word(tokens, colon - 1).is_some()
        && (mark(tokens, colon - 2, '(') || mark(tokens, colon - 2, ','))
}

/// Run the rules over a lexed file.
pub(crate) fn check(tokens: &[Token], load: impl FnMut(&str) -> Option<String>) -> Vec<Finding> {
    let work = Work(Cell::new(MAX_STEPS));
    let pair = partners(tokens);
    let found = callables(tokens, &pair, &work);
    let mut out = Vec::new();
    signature_operators(tokens, &found, &mut out);
    let declarations = loans::Declarations::collect(tokens, &pair, &work, &mut out);

    // A callee is known when the file declares its name exactly once, in any
    // role: overloads, methods and imports of the same name are left alone.
    let mut known = Targets {
        local: BTreeMap::new(),
        modules: direct_modules(tokens, load, &work),
    };
    for callable in &found {
        if let Some(name) = &callable.name {
            known
                .local
                .entry(name)
                .and_modify(|entry| *entry = None)
                .or_insert(Some(callable));
        }
    }

    // The innermost callable that contains a token decides its bindings.
    for (index, callable) in found.iter().enumerate() {
        let Some(body) = callable.body else { continue };
        if !work.spend(2 * (body.1 - callable.params.0)) {
            break;
        }
        let scope = bindings(tokens, callable);
        let receivers = declarations.check_body(tokens, callable, &scope, &pair, &work, &mut out);
        let mut nested = found[index + 1..]
            .iter()
            .take_while(|inner| inner.params.0 < body.1)
            .filter(|inner| body.0 < inner.params.0 && inner.params.1 < body.1)
            .map(|inner| (inner.params.0, inner.body.map_or(inner.params.1, |b| b.1)))
            .peekable();
        let once = |name: &str| scope.get(name).is_some_and(|(count, _)| *count == 1);
        let mut at = body.0 + 1;
        while at < body.1 && work.spend(0) {
            // Callables inside this one get their own turn.
            while nested.next_if(|(_, end)| *end < at).is_some() {}
            if let Some((_, end)) = nested.next_if(|(from, _)| *from <= at) {
                at = end + 1;
                continue;
            }
            // Use after a transfer, whatever the callee is.
            if let Some("take" | "move") = operator(tokens, at) {
                let place = operand(tokens, at);
                let whole = mark(tokens, place + 1, ')')
                    || mark(tokens, place + 1, ',')
                    || mark(tokens, place + 1, ';');
                if let Some(name) = word(tokens, place).filter(|name| whole && once(name)) {
                    if let Some(later) =
                        use_after_transfer(tokens, body, at, place + 1, name, &work)
                    {
                        out.push(finding(
                            &tokens[later],
                            MOVED,
                            format!(
                                "`{name}` was moved by `take!` at {}:{} and cannot be used here",
                                tokens[at].line, tokens[at].column
                            ),
                        ));
                    }
                }
            }
            if mark(tokens, at, '(') {
                if let Some(close) = pair[at].filter(|close| work.spend(close - at)) {
                    call(tokens, &known, at, close, &scope, &receivers, &mut out);
                }
            }
            at += 1;
        }
    }
    if work.0.get() == 0 {
        out.push(finding(
            &tokens[0],
            BUDGET,
            "this file nests too deeply to check its ownership rules; split it up".into(),
        ));
    }
    out.sort_by_key(|finding| (finding.line, finding.column, finding.code.clone()));
    out.dedup();
    out
}

fn call(
    tokens: &[Token],
    known: &Targets<'_>,
    open: usize,
    close: usize,
    scope: &BTreeMap<String, (u32, bool)>,
    receivers: &loans::Receivers<'_>,
    out: &mut Vec<Finding>,
) {
    let Some(callee) = open
        .checked_sub(1)
        .and_then(|at| word(tokens, at))
        .filter(|name| !CONTROL.contains(name))
    else {
        return;
    };
    let method = open >= 2 && mark(tokens, open - 2, '.');
    let parts = items(tokens, open, close, false);

    // `f(mut x)`. A declaration or a pattern is followed by something else.
    let declares = matches!(
        tokens.get(close + 1).map(|token| &token.kind),
        Some(TokenKind::Mark('(' | '{' | ':' | '-' | '=') | TokenKind::Word(_))
    );
    let target = if method {
        open.checked_sub(3)
            .filter(|&at| at == 0 || !mark(tokens, at - 1, '.'))
            .and_then(|at| word(tokens, at))
            .and_then(|alias| {
                if scope.contains_key(alias) {
                    receivers.get(alias).copied()
                } else {
                    known.modules.get(alias)
                }
            })
            .and_then(|module| module.get(callee))
            .and_then(Option::as_ref)
    } else {
        known.local.get(callee).copied().flatten()
    };
    if !declares || (target.is_some() && !method) {
        for (index, (from, to)) in parts.iter().enumerate() {
            if word(tokens, *from) != Some("mut") {
                continue;
            }
            let place = from + 1 + usize::from(mark(tokens, from + 1, '!'));
            if let Some(name) =
                word(tokens, place).filter(|name| place + 1 == *to && *name != "self")
            {
                let transfers = target.is_some_and(|function| {
                    function.formals.len() == parts.len() && function.formals[index].kept
                });
                let operator = if transfers { "take!" } else { "borrow!" };
                out.push(finding(
                    &tokens[*from],
                    CALLSITE_MUT,
                    format!(
                        "`mut` is not a call-site operator. Pass `{operator} {name}` to `{callee}`"
                    ),
                ));
            }
        }
    }

    let Some(target) = target else {
        return;
    };
    let fresh = |name: &str| scope.get(name) == Some(&(1, true));
    let arguments: Vec<Option<Argument>> =
        parts.iter().map(|range| argument(tokens, *range)).collect();
    let positional = arguments.len() == target.formals.len()
        && arguments.iter().flatten().all(|argument| !argument.named);
    if positional {
        for (argument, formal) in arguments.iter().zip(&target.formals) {
            let Some(argument) = argument else { continue };
            if argument.usage == Use::Take && !formal.consumes {
                out.push(finding(
                    &tokens[argument.at],
                    BORROW,
                    format!(
                        "`{callee}` takes this parameter as a read loan, so `take! {0}` cannot transfer it; pass `{0}`, or mark the parameter `mut` or `rebind`",
                        argument.name
                    ),
                ));
            }
            if formal.kept && argument.usage != Use::Take && !formal.scalar {
                out.push(finding(
                    &tokens[argument.at],
                    OWNERSHIP,
                    format!(
                        "`{callee}` requires ownership of this parameter. Pass `take! {}`",
                        argument.name
                    ),
                ));
            } else if formal.across_await
                && !formal.scalar
                && argument.usage == Use::Borrow
                && fresh(&argument.name)
            {
                out.push(finding(
                    &tokens[argument.at],
                    "E_SUSPEND_WITH_LIVE_LOAN",
                    format!(
                        "The writable loan of `{}` remains live across an await in `{callee}`",
                        argument.name
                    ),
                ));
            } else if argument.usage == Use::Bare
                && formal.writable
                && !formal.scalar
                && fresh(&argument.name)
            {
                out.push(finding(
                    &tokens[argument.at],
                    BORROW_MUT_REQUIRED,
                    format!(
                        "`{callee}` writes through this parameter; pass `borrow! {}`",
                        argument.name
                    ),
                ));
            }
        }
    }
    // Loans made for one call live until it returns. Arguments run in source
    // order, so a loan followed by a transfer or a writable loan overlaps.
    // For each lent owner: whether any earlier loan can write.
    let mut lent: BTreeMap<&str, bool> = BTreeMap::new();
    for (index, argument) in arguments.iter().enumerate() {
        let Some(argument) = argument.as_ref().filter(|it| fresh(&it.name)) else {
            continue;
        };
        let taken = argument.usage == Use::Take;
        let writes = positional
            && argument.usage == Use::Borrow
            && target.formals[index].writable
            && !target.formals[index].scalar;
        let earlier = lent.get(argument.name.as_str());
        if earlier.is_some_and(|wrote| *wrote || writes || taken) {
            out.push(finding(
                &tokens[argument.at],
                BORROW,
                format!(
                    "`{}` is already lent to an earlier argument of this call",
                    argument.name
                ),
            ));
        }
        if !taken {
            *lent.entry(&argument.name).or_default() |= writes;
        }
    }
}
