# `atto-borrow-check` CLI (v1)

The master borrow checker as a command-line tool. CLI only: no
server, no daemon, no editor integration. Compiler-local checkers in
each `atto-source.*` backend remain the fast in-pass path; this tool
is the deep, independent oracle for CI/CD pipelines and workflow
hooks.

## Modes

```sh
atto-borrow-check check <file.atto>... [--format text|json|jsonl|sarif] [--deny-warnings]
atto-borrow-check verify-mir <mir.json|-> [--format text|json|jsonl|sarif] [--deny-warnings]
```

- `check` runs the lexical source pre-checks in
  `src/source_precheck_v1.rs` — the same shallow pass a formatter
  makes: unbalanced delimiters, unterminated strings/comments,
  unused local bindings, and qualified references through namespace
  aliases that were never imported. Import forms understood:
  `import * as <alias>`, `import pkg '<id>' [as <name>]`, from-imports
  with kind-qualified singles, undelimited homogeneous lists
  (`import fnc sleep, now`), kind-first and kind-inside groups
  (`class (C, D)`, `(class C, D)`, `class [C as Data]`), outer mixed
  lists with nesting (`(class C, fnc f, (module x, y, z))`), and
  direct qualified paths with brace trees
  (`std.{collections.{HashMap, HashSet}}`), following
  `atto-spec/language/static-imports-v2.md`. Kinds include
  `namespace`/`ns`, `enum`, `trait`, `interface`, `struct`,
  `contract`, and `types`; aliases inside groups bind the alias.
  An empty `module()` group binds the last segment of the import
  path. These findings are **not** borrow proofs.
- `verify-mir` runs the deep canonical verification
  (`conformance_v1::verdict_for_mir`) over one `atto-borrow-mir-v1`
  function. This is the deepest check available in this crate.

## Output formats

- `text` (default): `path:line:column: severity[CODE] message`.
- `json`: one document, schema `atto-borrow-check-v1`, with per-file
  findings and a summary.
- `jsonl`: one JSON object per finding, then a summary line (same
  shape as `atto-borrow-conform`).
- `sarif`: SARIF 2.1.0 with rules and physical locations, suitable
  for GitHub Actions annotations (`actions/upload-sarif`) and other
  workflow hooks.

## Exit status

- `0` — clean (warnings allowed unless `--deny-warnings`).
- `1` — findings: any error, or any warning with `--deny-warnings`.
- `2` — usage or input error (unknown option, missing file, oversized
  input, malformed MIR).

## Limits

- Source input is bounded to 1 MiB; MIR documents to 16 MiB.
- `check` does not parse, type-check, or prove ownership. It is a
  pre-check only; `attoc` and the MIR engines remain authoritative.
- No external dependencies: the crate stays dependency-free.
