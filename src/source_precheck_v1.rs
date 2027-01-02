//! Lexical source pre-checks for `.atto` files.
//!
//! This is the shallow, formatter-pass layer of the master borrow
//! checker: it runs in the same single pass that a formatter would,
//! without parsing or type checking. It catches obvious issues only:
//! unbalanced delimiters, unterminated strings/comments, unused local
//! bindings, and qualified references through a namespace alias that
//! was never imported. It also runs source ownership checks with optional
//! direct module contracts (`source_ownership_v1`). It is deliberately conservative and fail-closed
//! on constructs it cannot lex (backtick templates, for example, are
//! treated as opaque literals whose contents are never scanned).
//!
//! These findings are **not** borrow proofs. Deep ownership checking
//! remains the job of the CFG/MIR engines (`mir_v1`, `cyclic_v1`,
//! `conformance_v1`); `atto-borrow-check verify-mir` runs those.
//! Unused-binding and missing-import findings are warnings; syntax
//! findings are errors.

pub mod contracts;

use std::collections::{BTreeMap, BTreeSet};

/// Maximum source size admitted by [`check_source`].
pub const MAX_SOURCE_BYTES: usize = 1024 * 1024;

/// Severity of a pre-check finding.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    /// Syntax-level problem; fails the check by default.
    Error,
    /// Suspicious but not provably wrong; fails only with `--deny-warnings`.
    Warning,
}

impl Severity {
    /// Stable wire name used in JSON, JSONL and SARIF output.
    pub fn name(self) -> &'static str {
        match self {
            Severity::Error => "error",
            Severity::Warning => "warning",
        }
    }
}

/// One pre-check finding, located by 1-based line and column.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Finding {
    /// Stable diagnostic code, e.g. `E_UNBALANCED_DELIMITER`.
    pub code: String,
    pub severity: Severity,
    pub line: u32,
    pub column: u32,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum TokenKind {
    Word(String),
    /// String/char literal with quotes stripped.
    Literal(String),
    Number(String),
    Mark(char),
}

#[derive(Clone, Debug)]
pub(crate) struct Token {
    pub(crate) kind: TokenKind,
    pub(crate) line: u32,
    pub(crate) column: u32,
}

impl Token {
    pub(crate) fn word(&self) -> Option<&str> {
        match &self.kind {
            TokenKind::Word(word) => Some(word),
            _ => None,
        }
    }

    pub(crate) fn mark(&self, expected: char) -> bool {
        matches!(&self.kind, TokenKind::Mark(mark) if *mark == expected)
    }
}

/// Letters of the atto-spec grammar: ASCII, basic Greek and Han script.
fn is_letter(ch: char) -> bool {
    ch.is_ascii_alphabetic()
        || ch == '_'
        || matches!(ch, 'Α'..='Ω' | 'α'..='ω' | 'Ά'..='Ώ' | 'ά'..='ώ' | '一'..='鿿')
}

/// Lex `source` into tokens, recording syntax findings for unbalanced
/// delimiters and unterminated strings/comments. Returns `None` when
/// the source exceeds [`MAX_SOURCE_BYTES`].
pub(crate) fn tokenize(source: &str) -> Option<(Vec<Token>, Vec<Finding>)> {
    if source.len() > MAX_SOURCE_BYTES {
        return None;
    }
    let mut tokens = Vec::new();
    let mut findings = Vec::new();
    let mut chars = source.char_indices().peekable();
    let mut line: u32 = 1;
    let mut column: u32 = 1;
    let mut stack: Vec<(char, u32, u32)> = Vec::new();
    let last_fence_end = source.rfind("'|");
    while let Some((start, ch)) = chars.next() {
        match ch {
            '\n' => {
                line += 1;
                column = 1;
            }
            _ if ch.is_whitespace() => {
                column += 1;
            }
            '/' if chars.peek().is_some_and(|(_, next)| *next == '/') => {
                // Line comment: skip to end of line.
                while let Some((_, next)) = chars.peek() {
                    if *next == '\n' {
                        break;
                    }
                    chars.next();
                    column += 1;
                }
            }
            '/' if chars.peek().is_some_and(|(_, next)| *next == '*') => {
                // Nested block comment.
                let (comment_line, comment_column) = (line, column);
                chars.next();
                column += 2;
                let mut depth: u32 = 1;
                let mut closed = false;
                while let Some((_, next)) = chars.next() {
                    match next {
                        '\n' => {
                            line += 1;
                            column = 1;
                        }
                        '*' if chars.peek().is_some_and(|(_, after)| *after == '/') => {
                            chars.next();
                            column += 2;
                            depth -= 1;
                            if depth == 0 {
                                closed = true;
                                break;
                            }
                        }
                        '/' if chars.peek().is_some_and(|(_, after)| *after == '*') => {
                            chars.next();
                            column += 2;
                            depth += 1;
                        }
                        _ => {
                            column += 1;
                        }
                    }
                }
                if !closed {
                    findings.push(Finding {
                        code: "E_UNTERMINATED_COMMENT".to_string(),
                        severity: Severity::Error,
                        line: comment_line,
                        column: comment_column,
                        message: "unterminated block comment".to_string(),
                    });
                }
            }
            // Template fence `|'...'|`: opaque, and may span lines.
            '|' if source[start + 1..].starts_with('\'')
                && !source[..start].ends_with('|')
                && last_fence_end.is_some_and(|end| end >= start + 2) =>
            {
                let (start_line, start_column) = (line, column);
                let length = source[start + 2..].find("'|").unwrap();
                let inner = &source[start + 2..start + 2 + length];
                column += 1;
                for _ in 0..inner.chars().count() + 3 {
                    if let Some((_, '\n')) = chars.next() {
                        line += 1;
                        column = 1;
                    } else {
                        column += 1;
                    }
                }
                tokens.push(Token {
                    kind: TokenKind::Literal(inner.to_string()),
                    line: start_line,
                    column: start_column,
                });
            }
            '"' | '\'' | '`' => {
                let quote = ch;
                let (start_line, start_column) = (line, column);
                column += 1;
                let mut inner = String::new();
                let mut closed = false;
                while let Some((_, next)) = chars.next() {
                    match next {
                        '\\' if quote != '`' => {
                            // Escape: consume the next character verbatim.
                            if let Some((_, escaped)) = chars.next() {
                                inner.push(escaped);
                                if escaped == '\n' {
                                    line += 1;
                                    column = 1;
                                } else {
                                    column += 1;
                                }
                            }
                        }
                        '\n' if quote != '`' => {
                            // Unterminated string/char literal.
                            line += 1;
                            column = 1;
                            break;
                        }
                        _ if next == quote => {
                            column += 1;
                            closed = true;
                            break;
                        }
                        '\n' => {
                            line += 1;
                            column = 1;
                        }
                        _ => {
                            inner.push(next);
                            column += 1;
                        }
                    }
                }
                if !closed && quote != '`' {
                    findings.push(Finding {
                        code: "E_UNTERMINATED_STRING".to_string(),
                        severity: Severity::Error,
                        line: start_line,
                        column: start_column,
                        message: "unterminated string literal".to_string(),
                    });
                }
                tokens.push(Token {
                    kind: TokenKind::Literal(inner),
                    line: start_line,
                    column: start_column,
                });
            }
            _ if is_letter(ch) => {
                let mut word = String::from(ch);
                let word_column = column;
                column += 1;
                while let Some((_, next)) = chars.peek() {
                    if is_letter(*next) || next.is_ascii_digit() {
                        word.push(*next);
                        chars.next();
                        column += 1;
                    } else {
                        break;
                    }
                }
                tokens.push(Token {
                    kind: TokenKind::Word(word),
                    line,
                    column: word_column,
                });
            }
            _ if ch.is_ascii_digit() => {
                column += 1;
                while let Some((_, next)) = chars.peek() {
                    if next.is_ascii_alphanumeric() || *next == '_' || *next == '.' {
                        chars.next();
                        column += 1;
                    } else {
                        break;
                    }
                }
                let end = chars.peek().map_or(source.len(), |(i, _)| *i);
                tokens.push(Token {
                    kind: TokenKind::Number(source[start..end].to_owned()),
                    line,
                    column: column - (end - start) as u32,
                });
            }
            '(' | '[' | '{' => {
                stack.push((ch, line, column));
                tokens.push(Token {
                    kind: TokenKind::Mark(ch),
                    line,
                    column,
                });
                column += 1;
            }
            ')' | ']' | '}' => {
                let expected = match ch {
                    ')' => '(',
                    ']' => '[',
                    _ => '{',
                };
                match stack.pop() {
                    Some((open, _, _)) if open == expected => {}
                    Some((open, open_line, open_column)) => {
                        findings.push(Finding {
                            code: "E_UNBALANCED_DELIMITER".to_string(),
                            severity: Severity::Error,
                            line,
                            column,
                            message: format!(
                                "closing '{ch}' does not match '{open}' opened at {open_line}:{open_column}"
                            ),
                        });
                    }
                    None => {
                        findings.push(Finding {
                            code: "E_UNBALANCED_DELIMITER".to_string(),
                            severity: Severity::Error,
                            line,
                            column,
                            message: format!("unmatched closing '{ch}'"),
                        });
                    }
                }
                tokens.push(Token {
                    kind: TokenKind::Mark(ch),
                    line,
                    column,
                });
                column += 1;
            }
            _ => {
                tokens.push(Token {
                    kind: TokenKind::Mark(ch),
                    line,
                    column,
                });
                column += 1;
            }
        }
    }
    for (open, open_line, open_column) in stack {
        findings.push(Finding {
            code: "E_UNBALANCED_DELIMITER".to_string(),
            severity: Severity::Error,
            line: open_line,
            column: open_column,
            message: format!("unclosed '{open}'"),
        });
    }
    Some((tokens, findings))
}

/// Kind keywords that may precede an imported name or group
/// (static-imports-v2 §2.1).
const IMPORT_KINDS: &[&str] = &[
    "fnc",
    "module",
    "const",
    "class",
    "actor",
    "enum",
    "type",
    "trait",
    "interface",
    "struct",
    "contract",
    "types",
];

/// Namespace kind keywords; `ns` is an exact synonym for `namespace`.
const NAMESPACE_KINDS: &[&str] = &["namespace", "ns"];

fn is_kind(word: &str) -> bool {
    IMPORT_KINDS.contains(&word) || NAMESPACE_KINDS.contains(&word)
}

fn is_namespace_kind(word: &str) -> bool {
    NAMESPACE_KINDS.contains(&word)
}

/// Last path segment of a quoted import path, with a trailing
/// `.atto` extension stripped: `./xyz.atto` -> `xyz`,
/// `atto.alloc/aligned` -> `aligned`, `std.assert` -> `assert`.
fn path_segment(literal: &str) -> Option<String> {
    let trimmed = literal.trim_matches(|ch| ch == '"' || ch == '\'' || ch == '`');
    let segment = trimmed.rsplit(['/', '.']).next().unwrap_or(trimmed);
    let segment = segment.strip_suffix(".atto").unwrap_or(segment);
    if segment.is_empty() {
        None
    } else {
        Some(segment.to_string())
    }
}

fn peek_word(tokens: &[Token], cursor: usize) -> Option<&str> {
    tokens.get(cursor).and_then(Token::word)
}

fn peek_mark(tokens: &[Token], cursor: usize, mark: char) -> bool {
    tokens.get(cursor).is_some_and(|token| token.mark(mark))
}

fn take_word(tokens: &[Token], cursor: &mut usize) -> Option<String> {
    let word = tokens.get(*cursor).and_then(Token::word)?.to_string();
    *cursor += 1;
    Some(word)
}

/// Parse a dotted qualified name (`std.collections.HashMap`).
fn parse_qualified_name(tokens: &[Token], cursor: &mut usize) -> Option<Vec<String>> {
    let mut parts = vec![take_word(tokens, cursor)?];
    while peek_mark(tokens, *cursor, '.') {
        *cursor += 1;
        parts.push(take_word(tokens, cursor)?);
    }
    Some(parts)
}

/// Bind one selector (`export_spec` / `namespace_spec`): a qualified
/// name with an optional `as` alias. With an alias, bind the alias's
/// final component; without one, namespace kinds bind the first
/// component (the qualified binding root) and other kinds bind the
/// final component.
fn bind_selector(
    tokens: &[Token],
    cursor: &mut usize,
    namespace: bool,
    out: &mut BTreeSet<String>,
) -> bool {
    let Some(parts) = parse_qualified_name(tokens, cursor) else {
        return false;
    };
    if peek_word(tokens, *cursor) == Some("as") {
        *cursor += 1;
        return match parse_qualified_name(tokens, cursor) {
            Some(alias) => {
                out.insert(alias.last().cloned().unwrap_or_default());
                true
            }
            None => false,
        };
    }
    if namespace {
        out.insert(parts.first().cloned().unwrap_or_default());
    } else {
        out.insert(parts.last().cloned().unwrap_or_default());
    }
    true
}

/// Parse one selector item: a kind-qualified single selector, a
/// kind-first group (`class (C, D)`), or a bare selector inheriting
/// `inherited_kind` (the preceding item's kind, or `None` for the
/// v2 default namespace kind). Returns the kind this item used, for
/// inheritance by the next item in the same list.
fn parse_item(
    tokens: &[Token],
    cursor: &mut usize,
    inherited_kind: Option<&'static str>,
    out: &mut BTreeSet<String>,
) -> Option<Option<&'static str>> {
    let mut kind = inherited_kind;
    if let Some(word) = peek_word(tokens, *cursor) {
        let static_kind: Option<&'static str> = match word {
            "fnc" => Some("fnc"),
            "module" => Some("module"),
            "const" => Some("const"),
            "class" => Some("class"),
            "actor" => Some("actor"),
            "enum" => Some("enum"),
            "type" => Some("type"),
            "trait" => Some("trait"),
            "interface" => Some("interface"),
            "struct" => Some("struct"),
            "contract" => Some("contract"),
            "types" => Some("types"),
            "namespace" | "ns" => Some("namespace"),
            _ => None,
        };
        if let Some(static_kind) = static_kind {
            kind = Some(static_kind);
            *cursor += 1;
        }
    }
    if peek_mark(tokens, *cursor, '(') || peek_mark(tokens, *cursor, '[') {
        parse_group(tokens, cursor, kind, out)?;
        return Some(kind);
    }
    let namespace = kind.is_none_or(is_namespace_kind);
    bind_selector(tokens, cursor, namespace, out).then_some(kind)
}

/// Parse a delimited group: `(` ... `)` or `[` ... `]`, whose items
/// are comma-separated selectors or nested groups. Unkinded items
/// inherit the group's kind (kind-inside spelling) or the preceding
/// item's kind (outer mixed list).
fn parse_group(
    tokens: &[Token],
    cursor: &mut usize,
    inherited_kind: Option<&'static str>,
    out: &mut BTreeSet<String>,
) -> Option<()> {
    let open = if peek_mark(tokens, *cursor, '(') {
        '('
    } else if peek_mark(tokens, *cursor, '[') {
        '['
    } else {
        return None;
    };
    let close = if open == '(' { ')' } else { ']' };
    *cursor += 1;
    let mut kind = inherited_kind;
    loop {
        while peek_mark(tokens, *cursor, ',') {
            *cursor += 1;
        }
        if peek_mark(tokens, *cursor, close) {
            *cursor += 1;
            return Some(());
        }
        tokens.get(*cursor)?;
        kind = parse_item(tokens, cursor, kind, out)?;
    }
}

/// Parse a from-import selector list up to `from` or the end of the
/// statement. Returns `false` when the list does not parse, so the
/// caller can fall back to binding every identifier conservatively.
fn parse_selector_list(tokens: &[Token], cursor: &mut usize, out: &mut BTreeSet<String>) -> bool {
    if peek_mark(tokens, *cursor, '(') || peek_mark(tokens, *cursor, '[') {
        return parse_group(tokens, cursor, None, out).is_some();
    }
    let mut kind: Option<&'static str> = None;
    loop {
        while peek_mark(tokens, *cursor, ',') {
            *cursor += 1;
        }
        if peek_word(tokens, *cursor) == Some("from") || tokens.get(*cursor).is_none() {
            return true;
        }
        match parse_item(tokens, cursor, kind, out) {
            Some(next) => kind = next,
            None => return false,
        }
    }
}

/// Parse a direct (no-`from`) import: a dotted path, optionally with
/// brace trees after a dotted prefix (`std.{collections.{HashMap}}`).
/// Binds leaf names and aliases; `self` binds the current prefix's
/// final component.
fn parse_direct(tokens: &[Token], cursor: &mut usize, out: &mut BTreeSet<String>) -> bool {
    let mut namespace = false;
    if let Some(word) = peek_word(tokens, *cursor) {
        if is_kind(word) {
            namespace = is_namespace_kind(word);
            *cursor += 1;
        }
    }
    let mut prefix: Vec<String> = Vec::new();
    loop {
        match take_word(tokens, cursor) {
            Some(word) => prefix.push(word),
            None => return false,
        }
        if peek_mark(tokens, *cursor, '.') && peek_mark(tokens, *cursor + 1, '{') {
            *cursor += 2;
            if !parse_brace_tree(tokens, cursor, &prefix, out) {
                return false;
            }
            return true;
        }
        if peek_mark(tokens, *cursor, '.') {
            *cursor += 1;
            continue;
        }
        break;
    }
    if peek_word(tokens, *cursor) == Some("as") {
        *cursor += 1;
        return match parse_qualified_name(tokens, cursor) {
            Some(alias) => {
                out.insert(alias.last().cloned().unwrap_or_default());
                true
            }
            None => false,
        };
    }
    if namespace && prefix.len() > 1 {
        out.insert(prefix.first().cloned().unwrap_or_default());
    }
    out.insert(prefix.last().cloned().unwrap_or_default());
    true
}

/// Parse a `{ ... }` import tree. Each leaf is an optional kind, a
/// name or `self`, an optional `as` alias, or a nested brace group
/// after a dotted leaf.
fn parse_brace_tree(
    tokens: &[Token],
    cursor: &mut usize,
    prefix: &[String],
    out: &mut BTreeSet<String>,
) -> bool {
    loop {
        while peek_mark(tokens, *cursor, ',') {
            *cursor += 1;
        }
        if peek_mark(tokens, *cursor, '}') {
            *cursor += 1;
            return true;
        }
        if tokens.get(*cursor).is_none() {
            return false;
        }
        if let Some(word) = peek_word(tokens, *cursor) {
            if is_kind(word) {
                *cursor += 1;
            }
        }
        let Some(leaf) = take_word(tokens, cursor) else {
            return false;
        };
        if peek_mark(tokens, *cursor, '.') && peek_mark(tokens, *cursor + 1, '{') {
            *cursor += 2;
            let mut nested = prefix.to_vec();
            nested.push(leaf);
            if !parse_brace_tree(tokens, cursor, &nested, out) {
                return false;
            }
            continue;
        }
        if peek_word(tokens, *cursor) == Some("as") {
            *cursor += 1;
            match parse_qualified_name(tokens, cursor) {
                Some(alias) => {
                    out.insert(alias.last().cloned().unwrap_or_default());
                }
                None => return false,
            }
        } else if leaf == "self" {
            out.insert(prefix.last().cloned().unwrap_or_default());
        } else {
            out.insert(leaf);
        }
    }
}

/// Conservative fallback for import shapes the parser does not
/// recognize: bind every identifier except keywords, so exotic but
/// valid syntax never produces false missing-import warnings.
fn bind_all_words(tokens: &[Token], out: &mut BTreeSet<String>) {
    for token in tokens {
        if let Some(word) = token.word() {
            if !is_kind(word) && !matches!(word, "import" | "from" | "as" | "pkg" | "self") {
                out.insert(word.to_string());
            }
        }
    }
}

/// Collect names bound by `import` statements, following
/// static-imports-v2: `import * as <alias>`, `import pkg '<id>'`
/// (with optional `as`), from-imports with kind-qualified singles,
/// undelimited homogeneous lists (`import fnc sleep, now`), kind-first
/// and kind-inside groups (`class (C, D)`, `(class C, D)`,
/// `class [C as Data]`), outer mixed lists with nesting
/// (`(class C, fnc f, (module x, y, z))`), and direct qualified paths
/// with brace trees (`std.{collections.{HashMap, HashSet}}`).
/// An empty group (`module()`) binds the last segment of the import
/// path, matching `import module aligned from "atto.alloc/aligned"`.
fn imported_aliases(tokens: &[Token]) -> BTreeSet<String> {
    let mut aliases = BTreeSet::new();
    let mut index = 0;
    while index < tokens.len() {
        if tokens[index].word() != Some("import") {
            index += 1;
            continue;
        }
        // Statement runs to the next `;` (or end of input).
        let mut end = index + 1;
        while end < tokens.len() && !tokens[end].mark(';') {
            end += 1;
        }
        let statement = &tokens[index + 1..end];
        let mut cursor = 0usize;
        if peek_mark(statement, cursor, '*') {
            if peek_word(statement, cursor + 1) == Some("as") {
                if let Some(alias) = statement.get(cursor + 2).and_then(Token::word) {
                    aliases.insert(alias.to_string());
                }
            }
        } else if peek_word(statement, cursor) == Some("pkg") {
            // `import pkg '<id>' [as <name>]`
            cursor += 1;
            if let Some(TokenKind::Literal(inner)) = statement.get(cursor).map(|t| &t.kind) {
                cursor += 1;
                if peek_word(statement, cursor) == Some("as") {
                    cursor += 1;
                    if let Some(alias) = statement.get(cursor).and_then(Token::word) {
                        aliases.insert(alias.to_string());
                    }
                } else if let Some(segment) = path_segment(inner) {
                    aliases.insert(segment);
                }
            }
        } else {
            // Locate a top-level `from` to split selectors from source.
            let mut from_at = None;
            let mut depth: i32 = 0;
            for (offset, token) in statement.iter().enumerate() {
                if token.mark('(') || token.mark('[') || token.mark('{') {
                    depth += 1;
                } else if token.mark(')') || token.mark(']') || token.mark('}') {
                    depth -= 1;
                } else if depth == 0 && token.word() == Some("from") {
                    from_at = Some(offset);
                    break;
                }
            }
            let parsed = match from_at {
                Some(at) => {
                    let selectors = &statement[..at];
                    let mut sel_cursor = 0usize;
                    let ok = parse_selector_list(selectors, &mut sel_cursor, &mut aliases);
                    if ok {
                        // Empty group (`module()`): bind the source
                        // path's last segment.
                        let empty_group = selectors
                            .windows(2)
                            .any(|pair| pair[0].mark('(') && pair[1].mark(')'))
                            || selectors
                                .windows(2)
                                .any(|pair| pair[0].mark('[') && pair[1].mark(']'));
                        if empty_group {
                            for token in &statement[at..] {
                                if let TokenKind::Literal(inner) = &token.kind {
                                    if let Some(segment) = path_segment(inner) {
                                        aliases.insert(segment);
                                    }
                                    break;
                                }
                            }
                        }
                    }
                    ok
                }
                None => parse_direct(statement, &mut cursor, &mut aliases),
            };
            if !parsed {
                bind_all_words(statement, &mut aliases);
            }
        }
        index = end + 1;
    }
    aliases
}

/// What a brace-delimited region of a file is.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Region {
    Callable,
    Type,
    Other,
}

/// Classify the region that `tokens[open]` (a `{`) starts, from the header
/// written since the previous statement or block.
fn region(tokens: &[Token], open: usize) -> Region {
    let start = (0..open)
        .rev()
        .find(|at| tokens[*at].mark(';') || tokens[*at].mark('{') || tokens[*at].mark('}'))
        .map_or(0, |at| at + 1);
    let header = &tokens[start..open];
    let mut kind = Region::Other;
    for token in header {
        match token.word() {
            Some("class" | "actor" | "struct" | "enum" | "trait" | "interface" | "contract") => {
                kind = Region::Type;
            }
            Some("fnc" | "mtd" | "routine" | "constructor" | "receive") => {
                kind = Region::Callable;
            }
            Some(
                "if" | "elif" | "else" | "while" | "for" | "loop" | "match" | "switch" | "select"
                | "try" | "catch" | "finally" | "do" | "block" | "defer",
            ) => kind = Region::Other,
            // `name(...): T {` is a method written without a keyword.
            _ if token.mark('(') && kind == Region::Type => kind = Region::Callable,
            _ => {}
        }
    }
    if kind == Region::Other
        && header.first().and_then(Token::word).is_some()
        && header.get(1).is_some_and(|token| token.mark('('))
        && header
            .iter()
            .any(|token| token.mark(':') || token.mark('>'))
    {
        kind = Region::Callable;
    }
    kind
}

/// Collect local bindings from `let`/`var` declarations. Handles both
/// type-first (`let int count = 0;`) and plain (`let count = 0;`)
/// forms. Fields of a class, actor or struct are part of its interface
/// and are not locals. Returns `(name, line, column)` for each binding.
fn local_bindings(tokens: &[Token]) -> Vec<(String, u32, u32)> {
    let mut bindings = Vec::new();
    let mut regions = Vec::new();
    for (index, token) in tokens.iter().enumerate() {
        if token.mark('{') {
            // A plain block belongs to whatever contains it.
            let kind = match region(tokens, index) {
                Region::Other => regions.last().copied().unwrap_or(Region::Other),
                kind => kind,
            };
            regions.push(kind);
        } else if token.mark('}') {
            regions.pop();
        }
        if !matches!(token.word(), Some("let") | Some("var")) {
            continue;
        }
        if regions.last() != Some(&Region::Callable) {
            continue;
        }
        // Candidate name is the word before the first `=` that
        // follows, provided it is within two words of the keyword.
        for offset in [1usize, 2] {
            if let Some(name_token) = tokens.get(index + offset) {
                if name_token.word().is_some_and(|word| !word.starts_with('_'))
                    && tokens
                        .get(index + offset + 1)
                        .is_some_and(|token| token.mark('='))
                {
                    bindings.push((
                        name_token.word().unwrap().to_string(),
                        name_token.line,
                        name_token.column,
                    ));
                    break;
                }
            }
        }
    }
    bindings
}

/// Choices that change what [`check_source_with`] reports.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SourceOptions {
    /// Report ownership operators in signatures and `f(mut x)` arguments as
    /// warnings. For source that is still pinned to a compiler that requires
    /// the older spellings.
    pub allow_legacy_syntax: bool,
}

/// Run every source check over `source` with the default options. Returns
/// `None` when the source exceeds [`MAX_SOURCE_BYTES`].
pub fn check_source(source: &str) -> Option<Vec<Finding>> {
    check_source_with(source, SourceOptions::default())
}

/// Run the lexical pre-checks and the source ownership rules over `source`.
/// Returns `None` when the source exceeds [`MAX_SOURCE_BYTES`].
pub fn check_source_with(source: &str, options: SourceOptions) -> Option<Vec<Finding>> {
    check_source_with_modules(source, options, |_| None)
}

/// Also use direct, unambiguous local module declarations provided by the caller.
/// This function never reads the filesystem. The resolver must enforce package
/// boundaries, returning None for imports that it cannot resolve safely.
pub fn check_source_with_modules(
    source: &str,
    options: SourceOptions,
    load: impl FnMut(&str) -> Option<String>,
) -> Option<Vec<Finding>> {
    let (tokens, mut findings) = tokenize(source)?;
    let aliases = imported_aliases(&tokens);
    let bindings = local_bindings(&tokens);

    // Unused bindings: a name that appears exactly once as a word
    // token (its own binding) is never referenced. Text inside a literal
    // counts as a use, because it may interpolate the binding.
    let mut word_counts: BTreeMap<&str, usize> = BTreeMap::new();
    for token in &tokens {
        match &token.kind {
            TokenKind::Word(word) => *word_counts.entry(word).or_insert(0) += 1,
            TokenKind::Literal(text) => {
                for word in text.split(|ch: char| !is_letter(ch) && !ch.is_ascii_digit()) {
                    *word_counts.entry(word).or_insert(0) += 1;
                }
            }
            _ => {}
        }
    }
    for (name, line, column) in &bindings {
        if word_counts.get(name.as_str()).copied().unwrap_or(0) <= 1 {
            findings.push(Finding {
                code: "W_UNUSED_BINDING".to_string(),
                severity: Severity::Warning,
                line: *line,
                column: *column,
                message: format!("local binding '{name}' is never used"),
            });
        }
    }

    // Missing imports: `ident.` where nothing in the file could declare
    // `ident`. Only reported when the file imports something, so files that
    // rely on built-in namespaces are not flagged wholesale. A name that also
    // appears on its own (a parameter, a local, a field, a type) is a value
    // or a declaration of this file, not a namespace.
    if !aliases.is_empty() {
        // Dotted paths inside import statements (`std.time`) are import
        // syntax; skip tokens from `import` through `;`.
        let mut in_import = false;
        let body: Vec<usize> = (0..tokens.len())
            .filter(|index| {
                let start = tokens[*index].word() == Some("import")
                    && (*index == 0 || !tokens[*index - 1].mark('.'));
                in_import |= start;
                let inside = in_import;
                if tokens[*index].mark(';') {
                    in_import = false;
                }
                !inside
            })
            .collect();
        let dotted = |index: usize| tokens.get(index + 1).is_some_and(|next| next.mark('.'));
        let member = |index: usize| {
            index > 0
                && (tokens[index - 1].mark('.')
                    || index > 1 && tokens[index - 1].mark(':') && tokens[index - 2].mark(':'))
        };
        let declared: BTreeSet<&str> = body
            .iter()
            .filter(|index| !dotted(**index) && !member(**index))
            .filter_map(|index| tokens[*index].word())
            .collect();
        for index in body {
            let Some(qualifier) = tokens[index].word() else {
                continue;
            };
            if dotted(index)
                && !member(index)
                && !PRELUDE.contains(&qualifier)
                && !aliases.contains(qualifier)
                && !declared.contains(qualifier)
            {
                findings.push(Finding {
                    code: "W_MISSING_IMPORT".to_string(),
                    severity: Severity::Warning,
                    line: tokens[index].line,
                    column: tokens[index].column,
                    message: format!("qualified reference '{qualifier}.' has no matching import"),
                });
            }
        }
    }

    for mut finding in crate::source_ownership_v1::check(&tokens, load) {
        if options.allow_legacy_syntax
            && matches!(
                finding.code.as_str(),
                crate::source_ownership_v1::OPERATOR_IN_SIGNATURE
                    | crate::source_ownership_v1::CALLSITE_MUT
            )
        {
            finding.severity = Severity::Warning;
        }
        findings.push(finding);
    }

    findings.sort_by_key(|finding| (finding.line, finding.column, finding.code.clone()));
    Some(findings)
}

/// Names that are visible without an import: `self`, the automatic prelude
/// (`atto-spec/language/automatic-prelude-v1.md`) and the hosted `stdio`.
const PRELUDE: &[&str] = &[
    "self", "stdio", "Option", "Result", "Error", "Array", "Slice", "Pair", "Range", "Iterator",
    "List", "Vec", "Map", "Set", "Box", "String", "string", "int", "Integer", "Math", "Future",
];

#[cfg(test)]
mod tests {
    use super::*;

    fn codes(source: &str) -> Vec<(String, Severity, u32, u32)> {
        check_source(source)
            .unwrap()
            .iter()
            .map(|finding| {
                (
                    finding.code.clone(),
                    finding.severity,
                    finding.line,
                    finding.column,
                )
            })
            .collect()
    }

    #[test]
    fn clean_source_has_no_findings() {
        assert!(check_source("fnc main(): int {\n  return 42;\n}\n")
            .unwrap()
            .is_empty());
    }

    #[test]
    fn unbalanced_delimiters_are_errors() {
        assert_eq!(
            codes("fnc main(): int {\n  return 42;\n"),
            vec![("E_UNBALANCED_DELIMITER".to_string(), Severity::Error, 1, 17)]
        );
        assert_eq!(
            codes("fnc main(): int { return 42; } }"),
            vec![("E_UNBALANCED_DELIMITER".to_string(), Severity::Error, 1, 32)]
        );
    }

    #[test]
    fn unterminated_string_and_comment_are_errors() {
        assert_eq!(
            codes("fnc main(): int { return \"oops; }"),
            vec![
                ("E_UNBALANCED_DELIMITER".to_string(), Severity::Error, 1, 17),
                ("E_UNTERMINATED_STRING".to_string(), Severity::Error, 1, 26),
            ]
        );
        assert_eq!(
            codes("/* never closed"),
            vec![("E_UNTERMINATED_COMMENT".to_string(), Severity::Error, 1, 1)]
        );
        // Nested block comments close correctly.
        assert!(
            check_source("/* outer /* inner */ still */ fnc main(): int { return 1; }")
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn unused_type_first_binding_is_a_warning() {
        assert_eq!(
            codes("fnc main(): int {\n  let int count = 0;\n  return 42;\n}"),
            vec![("W_UNUSED_BINDING".to_string(), Severity::Warning, 2, 11)]
        );
        // Used binding is not flagged.
        assert!(
            check_source("fnc main(): int {\n  let int count = 0;\n  return count;\n}")
                .unwrap()
                .is_empty()
        );
        // Underscore-prefixed bindings are exempt.
        assert!(
            check_source("fnc main(): int {\n  let int _tmp = 0;\n  return 42;\n}")
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn missing_import_is_a_warning() {
        let source =
            "import * as math from \"./math.atto\";\nfnc main(): int {\n  return tax.amount;\n}";
        assert_eq!(
            codes(source),
            vec![("W_MISSING_IMPORT".to_string(), Severity::Warning, 3, 10)]
        );
        // Imported alias is fine.
        assert!(check_source(
            "import * as math from \"./math.atto\";\nfnc main(): int {\n  return math.double(21);\n}"
        )
        .unwrap()
        .is_empty());
        // No imports at all: no wholesale flagging.
        assert!(
            check_source("fnc main(): int {\n  return stdio.println(1);\n}")
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn grouped_imports_bind_every_grouped_name() {
        // class (...), type (...), module() with parens.
        let source = "import class (a, b, c), type (d, e), module() from './xyz';\nfnc main(): int {\n  return a.value + d.value;\n}";
        assert!(check_source(source).unwrap().is_empty());
        // Bracket groups work too.
        let source = "import class [a, b], type [d] from './xyz';\nfnc main(): int {\n  return a.value + d.value;\n}";
        assert!(check_source(source).unwrap().is_empty());
        // `from pkg` variant binds the same names.
        let source = "import class (a, b), type (d, e), module() from pkg './xyz';\nfnc main(): int {\n  return a.value + e.value;\n}";
        assert!(check_source(source).unwrap().is_empty());
        // Empty module() binds the last path segment.
        let source =
            "import class (a), module() from './xyz';\nfnc main(): int {\n  return xyz.value;\n}";
        assert!(check_source(source).unwrap().is_empty());
        // A name outside every group is still flagged.
        let source = "import class (a, b), type (d, e), module() from './xyz';\nfnc main(): int {\n  return z.value;\n}";
        assert_eq!(
            codes(source),
            vec![("W_MISSING_IMPORT".to_string(), Severity::Warning, 3, 10)]
        );
    }

    #[test]
    fn kind_prefixed_single_imports_bind_the_name() {
        assert!(check_source(
            "import class Deadline from '../stdlib/std/time';\nfnc main(): int {\n  return Deadline.now();\n}"
        )
        .unwrap()
        .is_empty());
        assert!(check_source(
            "import fnc helper from \"./helper.atto\";\nfnc main(): int {\n  return helper(1);\n}"
        )
        .unwrap()
        .is_empty());
        assert!(check_source(
            "import module aligned from \"atto.alloc/aligned\";\nfnc main(): int {\n  return aligned.value;\n}"
        )
        .unwrap()
        .is_empty());
        assert!(check_source(
            "import module assert from pkg \"std.assert\";\nfnc main(): int {\n  return assert.value;\n}"
        )
        .unwrap()
        .is_empty());
    }

    #[test]
    fn kind_inside_groups_and_group_aliases_bind_correctly() {
        // Kind-inside spelling: `(class C, D)`.
        assert!(check_source(
            "import (class C, D) from './x';\nfnc main(): int {\n  return C.value + D.value;\n}"
        )
        .unwrap()
        .is_empty());
        // Aliases inside groups bind the alias, not the original.
        assert!(check_source(
            "import class [C as Data, D] from './x';\nfnc main(): int {\n  return Data.value + D.value;\n}"
        )
        .unwrap()
        .is_empty());
        assert_eq!(
            codes(
                "import class [C as Data, D] from './x';\nfnc main(): int {\n  return C.value;\n}"
            ),
            vec![("W_MISSING_IMPORT".to_string(), Severity::Warning, 3, 10)]
        );
        // Outer mixed list with a nested group.
        assert!(check_source(
            "import (class C, fnc f, (module x, y, z)) from pkg '@foo/bar/baz';\nfnc main(): int {\n  return C.value + x.value + z.value;\n}"
        )
        .unwrap()
        .is_empty());
        // `namespace` / `ns` kinds, including groups.
        assert!(check_source(
            "import namespace (z), ns [w] from './x';\nfnc main(): int {\n  return z.value + w.value;\n}"
        )
        .unwrap()
        .is_empty());
    }

    #[test]
    fn undelimited_lists_and_single_aliases_bind_every_name() {
        assert!(check_source(
            "import fnc sleep, now from std.time;\nfnc main(): int {\n  return sleep(1) + now();\n}"
        )
        .unwrap()
        .is_empty());
        assert!(check_source(
            "import class Long as JLong from \"java:java.lang.Long\";\nfnc main(): int {\n  return JLong.value;\n}"
        )
        .unwrap()
        .is_empty());
        assert!(check_source(
            "import fnc is_odd as odd from \"./parity\";\nfnc main(): int {\n  return odd(1);\n}"
        )
        .unwrap()
        .is_empty());
        assert!(check_source(
            "import sleep from pkg \"std.time\";\nfnc main(): int {\n  return sleep(1);\n}"
        )
        .unwrap()
        .is_empty());
    }

    #[test]
    fn package_imports_and_direct_paths_bind_final_components() {
        assert!(check_source(
            "import pkg '@org/project/package';\nfnc main(): int {\n  return package.value;\n}"
        )
        .unwrap()
        .is_empty());
        assert!(check_source(
            "import pkg '@org/project/package' as p;\nfnc main(): int {\n  return p.value;\n}"
        )
        .unwrap()
        .is_empty());
        assert!(check_source(
            "import std.collections.HashMap;\nfnc main(): int {\n  return HashMap.value;\n}"
        )
        .unwrap()
        .is_empty());
        assert!(check_source(
            "import std.collections as col;\nfnc main(): int {\n  return col.value;\n}"
        )
        .unwrap()
        .is_empty());
        assert!(check_source(
            "import namespace std.collections;\nfnc main(): int {\n  return std.collections.value;\n}"
        )
        .unwrap()
        .is_empty());
    }

    #[test]
    fn direct_brace_trees_bind_leaves_and_self() {
        assert!(check_source(
            "import std.{\n  collections.{HashMap, HashSet},\n  io.{Read, Write},\n};\nfnc main(): int {\n  return HashMap.value + Read.value;\n}"
        )
        .unwrap()
        .is_empty());
        assert!(check_source(
            "import std.{\n  collections.{class HashMap, class HashSet as Set},\n  io.{trait Read, trait Write},\n};\nfnc main(): int {\n  return HashMap.value + Set.value + Read.value;\n}"
        )
        .unwrap()
        .is_empty());
        assert!(check_source(
            "import std.collections.{self as col, HashMap, HashSet};\nfnc main(): int {\n  return col.value + HashMap.value;\n}"
        )
        .unwrap()
        .is_empty());
        // A leaf outside the tree is still flagged.
        assert_eq!(
            codes(
                "import std.{collections.{HashMap}};\nfnc main(): int {\n  return HashSet.value;\n}"
            ),
            vec![("W_MISSING_IMPORT".to_string(), Severity::Warning, 3, 10)]
        );
    }

    #[test]
    fn oversized_source_is_rejected() {
        let source = " ".repeat(MAX_SOURCE_BYTES + 1);
        assert!(check_source(&source).is_none());
    }
}
