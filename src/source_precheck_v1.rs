//! Lexical source pre-checks for `.atto` files.
//!
//! This is the shallow, formatter-pass layer of the master borrow
//! checker: it runs in the same single pass that a formatter would,
//! without parsing or type checking. It catches obvious issues only:
//! unbalanced delimiters, unterminated strings/comments, unused local
//! bindings, and qualified references through a namespace alias that
//! was never imported. It is deliberately conservative and fail-closed
//! on constructs it cannot lex (backtick templates, for example, are
//! treated as opaque literals whose contents are never scanned).
//!
//! These findings are **not** borrow proofs. Deep ownership checking
//! remains the job of the CFG/MIR engines (`mir_v1`, `cyclic_v1`,
//! `conformance_v1`); `atto-borrow-check verify-mir` runs those.
//! Unused-binding and missing-import findings are warnings; syntax
//! findings are errors.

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
enum TokenKind {
    Word(String),
    /// String/char literal (inner text, quotes stripped) or a number
    /// (empty inner text).
    Literal(String),
    Mark(char),
}

#[derive(Clone, Debug)]
struct Token {
    kind: TokenKind,
    line: u32,
    column: u32,
}

impl Token {
    fn word(&self) -> Option<&str> {
        match &self.kind {
            TokenKind::Word(word) => Some(word),
            _ => None,
        }
    }

    fn mark(&self, expected: char) -> bool {
        matches!(&self.kind, TokenKind::Mark(mark) if *mark == expected)
    }
}

/// Lex `source` into tokens, recording syntax findings for unbalanced
/// delimiters and unterminated strings/comments. Returns `None` when
/// the source exceeds [`MAX_SOURCE_BYTES`].
fn tokenize(source: &str) -> Option<(Vec<Token>, Vec<Finding>)> {
    if source.len() > MAX_SOURCE_BYTES {
        return None;
    }
    let mut tokens = Vec::new();
    let mut findings = Vec::new();
    let mut chars = source.char_indices().peekable();
    let mut line: u32 = 1;
    let mut column: u32 = 1;
    let mut stack: Vec<(char, u32, u32)> = Vec::new();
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
                let _ = start;
            }
            _ if ch.is_ascii_alphabetic() || ch == '_' => {
                let mut word = String::from(ch);
                column += 1;
                while let Some((_, next)) = chars.peek() {
                    if next.is_ascii_alphanumeric() || *next == '_' {
                        word.push(*next);
                        chars.next();
                        column += 1;
                    } else {
                        break;
                    }
                }
                let word_column = column - word.len() as u32;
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
                tokens.push(Token {
                    kind: TokenKind::Literal(String::new()),
                    line,
                    column,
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

/// Kind keywords that may precede an imported name or group.
const IMPORT_KINDS: &[&str] = &["class", "type", "module", "fnc", "actor", "const"];

/// Last path segment of a quoted import path, with a trailing
/// `.atto` extension stripped: `./xyz.atto` -> `xyz`,
/// `atto.alloc/aligned` -> `aligned`.
fn path_segment(literal: &str) -> Option<String> {
    let trimmed = literal.trim_matches(|ch| ch == '"' || ch == '\'' || ch == '`');
    let segment = trimmed.rsplit('/').next().unwrap_or(trimmed);
    let segment = segment.strip_suffix(".atto").unwrap_or(segment);
    if segment.is_empty() {
        None
    } else {
        Some(segment.to_string())
    }
}

/// Collect names bound by `import` statements. Supported forms:
///
/// - `import * as <alias> from ...` / `import * as <alias> from pkg ...`
/// - `import <name> from ...` and `import <kind> <name> from ...`
///   where `<kind>` is `class`, `type`, `module`, `fnc`, `actor` or
///   `const` (e.g. `import class Deadline from '../stdlib/std/time'`).
/// - Grouped: `import class (a, b, c), type (d, e), module() from
///   './xyz';` — every word inside a `()` or `[]` group is bound.
///   An empty `module()` group binds the last segment of the import
///   path, matching `import module aligned from "atto.alloc/aligned"`.
fn imported_aliases(tokens: &[Token]) -> BTreeSet<String> {
    let mut aliases = BTreeSet::new();
    let mut index = 0;
    while index < tokens.len() {
        if tokens[index].word() != Some("import") {
            index += 1;
            continue;
        }
        let mut cursor = index + 1;
        // Skip kind keywords: `import class ...`, `import fnc ...`.
        while tokens
            .get(cursor)
            .and_then(Token::word)
            .is_some_and(|word| IMPORT_KINDS.contains(&word))
        {
            cursor += 1;
        }
        let mut empty_module_group = false;
        match tokens.get(cursor) {
            Some(token) if token.mark('*') => {
                // `import * as <alias> from ...`
                if tokens.get(cursor + 1).and_then(Token::word) == Some("as") {
                    if let Some(alias) = tokens.get(cursor + 2).and_then(Token::word) {
                        aliases.insert(alias.to_string());
                    }
                }
            }
            Some(token) if token.mark('(') || token.mark('[') => {
                // Grouped import: collect every word inside the
                // balanced bracket group, then continue past it so
                // further groups in the same statement are seen.
                let open = if token.mark('(') { '(' } else { '[' };
                let close = if open == '(' { ')' } else { ']' };
                let mut depth: i32 = 0;
                let mut saw_word = false;
                let mut next = cursor;
                while let Some(group_token) = tokens.get(next) {
                    if group_token.mark(open) {
                        depth += 1;
                    } else if group_token.mark(close) {
                        depth -= 1;
                        next += 1;
                        if depth == 0 {
                            break;
                        }
                        continue;
                    } else if let Some(word) = group_token.word() {
                        aliases.insert(word.to_string());
                        saw_word = true;
                    }
                    next += 1;
                }
                if !saw_word {
                    empty_module_group = true;
                }
                cursor = next;
            }
            Some(token) => {
                if let Some(name) = token.word() {
                    aliases.insert(name.to_string());
                }
                cursor += 1;
            }
            None => break,
        }
        // Scan the remainder of the statement for further groups
        // (`class (...), type (...)`) and, for an empty `module()`
        // group, bind the last segment of the import path.
        while let Some(token) = tokens.get(cursor) {
            if token.mark(';') {
                break;
            }
            if token.mark('(') || token.mark('[') {
                let open = if token.mark('(') { '(' } else { '[' };
                let close = if open == '(' { ')' } else { ']' };
                let mut depth: i32 = 0;
                let mut saw_word = false;
                while let Some(group_token) = tokens.get(cursor) {
                    if group_token.mark(open) {
                        depth += 1;
                    } else if group_token.mark(close) {
                        depth -= 1;
                        cursor += 1;
                        if depth == 0 {
                            break;
                        }
                        continue;
                    } else if let Some(word) = group_token.word() {
                        aliases.insert(word.to_string());
                        saw_word = true;
                    }
                    cursor += 1;
                }
                if !saw_word {
                    empty_module_group = true;
                }
                continue;
            }
            if empty_module_group {
                if let TokenKind::Literal(inner) = &token.kind {
                    // The first literal after the group is the path
                    // (`from './xyz'` or `from pkg './xyz'`).
                    if let Some(segment) = path_segment(inner) {
                        aliases.insert(segment);
                    }
                    empty_module_group = false;
                }
            }
            cursor += 1;
        }
        index = cursor.max(index + 1);
    }
    aliases
}

/// Collect local bindings from `let`/`var` declarations. Handles both
/// type-first (`let int count = 0;`) and plain (`let count = 0;`)
/// forms. Returns `(name, line, column)` for each binding.
fn local_bindings(tokens: &[Token]) -> Vec<(String, u32, u32)> {
    let mut bindings = Vec::new();
    let mut index = 0;
    while index < tokens.len() {
        if matches!(tokens[index].word(), Some("let") | Some("var")) {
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
        index += 1;
    }
    bindings
}

/// Run the lexical pre-checks over `source`. Returns `None` when the
/// source exceeds [`MAX_SOURCE_BYTES`].
pub fn check_source(source: &str) -> Option<Vec<Finding>> {
    let (tokens, mut findings) = tokenize(source)?;
    let aliases = imported_aliases(&tokens);
    let bindings = local_bindings(&tokens);

    // Unused bindings: a name that appears exactly once as a word
    // token (its own binding) is never referenced.
    let mut word_counts: BTreeMap<&str, usize> = BTreeMap::new();
    for token in &tokens {
        if let Some(word) = token.word() {
            *word_counts.entry(word).or_insert(0) += 1;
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

    // Missing imports: `ident.` where `ident` is not an imported
    // alias, not a local binding, and not `self`. Only reported when
    // the file imports at least one namespace, so files that use
    // built-in namespaces without imports are not flagged wholesale.
    if !aliases.is_empty() {
        let bound: BTreeSet<&str> = bindings.iter().map(|(name, _, _)| name.as_str()).collect();
        for window in tokens.windows(2) {
            if let (Some(qualifier), dot) = (window[0].word(), &window[1]) {
                if dot.mark('.')
                    && qualifier != "self"
                    && !aliases.contains(qualifier)
                    && !bound.contains(qualifier)
                {
                    findings.push(Finding {
                        code: "W_MISSING_IMPORT".to_string(),
                        severity: Severity::Warning,
                        line: window[0].line,
                        column: window[0].column,
                        message: format!(
                            "qualified reference '{qualifier}.' has no matching import"
                        ),
                    });
                }
            }
        }
    }

    findings.sort_by_key(|finding| (finding.line, finding.column, finding.code.clone()));
    Some(findings)
}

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
    fn oversized_source_is_rejected() {
        let source = " ".repeat(MAX_SOURCE_BYTES + 1);
        assert!(check_source(&source).is_none());
    }
}
