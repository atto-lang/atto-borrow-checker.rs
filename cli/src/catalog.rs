//! What each diagnostic means and how to fix it, for `explain`, SARIF rules,
//! the dashboard and the MCP server.

use atto_borrow_checker::conformance_v1::{code_info, REGISTRY};
use atto_borrow_checker::wire_v1::Json;

use crate::render::{obj, s};

pub const HOME_URL: &str = "https://github.com/atto-lang/atto-borrow-checker.rs";
pub const HELP_URL: &str =
    "https://github.com/atto-lang/atto-borrow-checker.rs/blob/main/docs/CLI_V1.md#diagnostics";

pub struct Entry {
    pub code: &'static str,
    pub title: &'static str,
    pub detail: &'static str,
    pub wrong: &'static str,
    pub right: &'static str,
    /// Path in atto-lang/atto-spec, or empty.
    pub spec: &'static str,
}

const CALLS: &str = "language/implicit-argument-borrow-v1.md";
const SIGNATURES: &str = "decisions/2026-12-31-ownership-operators-call-site-only.md";

/// Diagnostics of `check`.
pub const SOURCE: &[Entry] = &[
    Entry {
        code: "E_BORROW",
        title: "Loans overlap or a read-only loan is transferred",
        detail: "A loan made for a call lasts until the call returns, and arguments run in source order. An owner that is already lent to an earlier argument cannot be moved or lent for writing by a later one. `take!` also needs a parameter marked `mut` or `rebind`; a plain `T x` is a read loan.",
        wrong: "fnc read(Item x): int { return x.id; }\nread(take! item);",
        right: "read(item);",
        spec: CALLS,
    },
    Entry {
        code: "E_BORROW_MUT_REQUIRED",
        title: "A writable parameter needs `borrow!` at the call",
        detail: "Passing an owned value to a `mut` parameter lends it for writing, and the call must say so.",
        wrong: "fnc bump(mut Box b): void { ... }\nbump(box);",
        right: "bump(borrow! box);",
        spec: CALLS,
    },
    Entry {
        code: "E_CALLSITE_MUT_REQUIRES_BORROW",
        title: "`mut` is not a call-site operator",
        detail: "`mut` belongs in the declaration. The caller writes `borrow!` to lend a value for writing.",
        wrong: "bump(mut box);",
        right: "bump(borrow! box);",
        spec: CALLS,
    },
    Entry {
        code: "E_MOVED",
        title: "A value is used after a transfer",
        detail: "`take!` transfers ownership at a call. An independent task captures a non-copyable owner at submission. Either transfer ends the original binding.",
        wrong: "val second = take! first;\nreturn first.value;",
        right: "val second = take! first;\nreturn second.value;",
        spec: "spec/04-ownership-and-memory.md",
    },
    Entry {
        code: "E_IMMUTABLE_REBIND",
        title: "Replacing a parameter needs `rebind`",
        detail: "`mut` permits writing fields. To replace the whole binding with `set`, declare it with `rebind`.",
        wrong: "fnc replace(mut Box p): void { set p <- new Box(); }",
        right: "fnc replace(rebind Box p): void { set p <- new Box(); }",
        spec: "decisions/2026-12-31-ownership-operators-call-site-only.md",
    },
    Entry {
        code: "E_OWNERSHIP",
        title: "A call or implementation violates a parameter transfer contract",
        detail: "A function that moves an incoming value cannot be called with a loan. Transfer the value and stop using the original binding.",
        wrong: "fnc relay(mut Item x): void { send(take! x); }\nrelay(borrow! item);",
        right: "relay(take! item);",
        spec: CALLS,
    },
    Entry {
        code: "E_MUTABILITY",
        title: "Writing through a parameter needs mut",
        detail: "A plain parameter lends read access. rebind allows local replacement of a parameter. Only mut or rebind mut allows writing a field of the object.",
        wrong: "fnc update(rebind Item x): void { set x.id <- 4; }",
        right: "fnc update(mut Item x): void { set x.id <- 4; }",
        spec: CALLS,
    },
    Entry {
        code: "E_OWNERSHIP_OPERATOR_IN_SIGNATURE",
        title: "Ownership operators are written at call sites only",
        detail: "`borrow!`, `take!`, `share!`, `copy!` and `move!` cannot appear in a parameter or result type. Use `mut`, `rebind` or `byval`. Pass --allow-legacy-syntax while the code is pinned to a compiler that needs the older form.",
        wrong: "fnc consume(take! Item x): void { ... }",
        right: "fnc consume(rebind Item x): void { ... }",
        spec: SIGNATURES,
    },
    Entry {
        code: "E_SOURCE_BUDGET",
        title: "The file nests too deeply to check",
        detail: "The ownership rules stop after a fixed amount of work, so that no input can keep the checker busy. Ordinary code does not come close. Split the file, or flatten the nesting.",
        wrong: "f(f(f(... thousands of levels ...)));",
        right: "val inner = f(item);\nf(inner);",
        spec: "",
    },
    Entry {
        code: "E_UNBALANCED_DELIMITER",
        title: "A bracket has no matching partner",
        detail: "Every `(`, `[` and `{` needs its closing bracket in the right order.",
        wrong: "fnc main(): int { return 0;",
        right: "fnc main(): int { return 0; }",
        spec: "spec/16-lexical-and-grammar-reference.md",
    },
    Entry {
        code: "E_UNTERMINATED_COMMENT",
        title: "A block comment is never closed",
        detail: "Block comments nest, so every `/*` needs its own `*/`.",
        wrong: "/* outer /* inner */",
        right: "/* outer /* inner */ */",
        spec: "spec/16-lexical-and-grammar-reference.md",
    },
    Entry {
        code: "E_UNTERMINATED_STRING",
        title: "A string is not closed on its line",
        detail: "Quoted strings cannot contain a line break. Use a template fence `|'...'|` for text that spans lines.",
        wrong: "val text = \"first",
        right: "val text = \"first\";",
        spec: "spec/16-lexical-and-grammar-reference.md",
    },
    Entry {
        code: "W_MISSING_IMPORT",
        title: "A qualified name has no import",
        detail: "Nothing in the file declares or imports the name before the dot. Only reported in files that have at least one import.",
        wrong: "import * as math from \"./math\";\nreturn tax.rate();",
        right: "import * as tax from \"./tax\";\nreturn tax.rate();",
        spec: "language/static-imports-v2.md",
    },
    Entry {
        code: "W_UNUSED_BINDING",
        title: "A local binding is never used",
        detail: "Remove the binding, or start its name with `_` to keep it on purpose.",
        wrong: "let int count = 0;\nreturn 42;",
        right: "return 42;",
        spec: "",
    },
];

pub fn title(code: &str) -> String {
    if let Some(entry) = SOURCE.iter().find(|entry| entry.code == code) {
        return entry.title.to_string();
    }
    // `E_USE_AFTER_MOVE_OR_DROP` -> `Use after move or drop`.
    let words = code
        .trim_start_matches("E_")
        .trim_start_matches("W_")
        .replace('_', " ")
        .to_lowercase();
    let mut letters = words.chars();
    letters.next().map_or(String::new(), |first| {
        first.to_uppercase().chain(letters).collect()
    })
}

/// Every known diagnostic as JSON, or `None` for an unknown code.
pub fn json(code: &str) -> Option<Json> {
    if let Some(entry) = SOURCE.iter().find(|entry| entry.code == code) {
        return Some(obj(vec![
            ("code", s(entry.code)),
            ("reportedBy", s("check")),
            ("title", s(entry.title)),
            ("detail", s(entry.detail)),
            ("wrong", s(entry.wrong)),
            ("right", s(entry.right)),
            ("spec", s(entry.spec)),
        ]));
    }
    let info = code_info(code)?;
    Some(obj(vec![
        ("code", s(info.code)),
        ("reportedBy", s("verify-mir")),
        ("title", s(title(code))),
        ("class", s(info.class.name())),
        (
            "families",
            Json::Arr(info.families.iter().map(|family| s(*family)).collect()),
        ),
    ]))
}

pub fn text(code: &str) -> Option<String> {
    if let Some(entry) = SOURCE.iter().find(|entry| entry.code == code) {
        let indent = |text: &str| text.replace('\n', "\n    ");
        let mut out = format!(
            "{}: {}\n\n{}\n\n  wrong:\n    {}\n\n  right:\n    {}\n",
            entry.code,
            entry.title,
            entry.detail,
            indent(entry.wrong),
            indent(entry.right)
        );
        if !entry.spec.is_empty() {
            out.push_str(&format!(
                "\n  atto-spec: https://github.com/atto-lang/atto-spec/blob/main/{}\n",
                entry.spec
            ));
        }
        return Some(out);
    }
    let info = code_info(code)?;
    let families = if info.families.is_empty() {
        "none".to_string()
    } else {
        info.families.join(", ")
    };
    Some(format!(
        "{}: {}\n\nReported by verify-mir. Class: {}. Conformance families: {families}.\n",
        info.code,
        title(code),
        info.class.name()
    ))
}

/// All codes in reporting order: source diagnostics, then the MIR registry.
pub fn codes() -> impl Iterator<Item = &'static str> {
    SOURCE
        .iter()
        .map(|entry| entry.code)
        .chain(REGISTRY.iter().map(|info| info.code))
}
