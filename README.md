> **AI agent instructions (organization-wide):** Before working on code, issues, or pull requests, read and follow the [organization `AGENTS.md`](https://github.com/atto-lang/.github/blob/main/AGENTS.md), including its **merge-first stealth-development policy**. Honor any repository-local `AGENTS.md`, explicit holds, and GitHub-enforced rules.

# AttoLang reference borrow checker (Rust)

A standalone reference implementation of AttoLang's ownership and loan rules. Run it when you want an independent answer: to debug a rejection, compare a compiler with the reference, or give CI, an editor or an MCP agent a second opinion.

**It is not part of any compiler.** Every `atto-source.*` compiler does its own complete borrow checking in its own passes. A compiler must not call, link or embed this checker, or skip a check because this checker exists.

```sh
cargo install --locked --git https://github.com/atto-lang/atto-borrow-checker.rs atto-borrow-check
atto-borrow-check check src --db runs.db   # check source and record the run
atto-borrow-check explain E_MOVED          # what a diagnostic means
atto-borrow-check serve --db runs.db       # dashboard on 127.0.0.1:4177
```

See the [command-line guide](docs/CLI_V1.md) and [use with MCP](mcp/README.md).

## What it checks

| You have | Use | What a clean result means |
| --- | --- | --- |
| `.atto` source | `atto-borrow-check check` | No rule is broken that one file is enough to decide. It is **not** a proof that the program is safe. |
| A function's graph, exported by a compiler | `atto-borrow-check verify-mir` | The ownership and loan rules hold for that graph. It does not show that the graph matches the source. |
| A whole compiler | [Shared ownership programs](conformance/ownership-programs-v1/README.md) | The compiler gives the expected verdict for a fixed set of programs, and for random ones. |
| A compiler's own ownership engine | `atto-borrow-conform`, see the [conformance plan](docs/CONFORMANCE_PLAN.md) | It agrees with the reference on a set of graphs. |

None of these results proves that a compiler is free of ownership bugs.

## Commands

[docs/CLI_V1.md](docs/CLI_V1.md) is the full guide. The program lives in [`cli/`](cli/).

| Command | Purpose |
| --- | --- |
| `check` | Source rules over files, folders or standard input: ownership operators in signatures and calls, use after `take!`, conflicting loans in one call, unbalanced delimiters, unused bindings and missing imports. |
| `verify-mir` | The reference verdict for one exported `atto-borrow-mir-v1` function. |
| `explain` | Reason, example and spec link for a diagnostic. |
| `history`, `prune`, `serve` | List recorded runs, limit their number, or show them in a local dashboard. |
| `capabilities` | Machine-readable features, for tools such as the MCP server. |

Output is `text`, `json`, `jsonl` or `sarif`. Exit status is `0` clean, `1` findings, `2` usage, input or recording error. Runs are recorded only when `--log` or `--db` is given. [`borrow-check.yml`](.github/workflows/borrow-check.yml) shows a workflow that uploads SARIF.

## How compilers use it

They do not use it to compile. A compiler infers types, updates ownership state and builds its control-flow graph in the same passes, and its own checker decides whether the program compiles. This repository checks those decisions from outside. A disagreement is a bug in one of the two and fails the conformance run. It never makes a compiler accept a program that it rejected. See [compiler integration](docs/HYBRID_COMPILER_INTEGRATION.md).

The language rules come from [atto-spec](https://github.com/atto-lang/atto-spec). If this checker and the spec disagree, the spec is right.

## The library

`src/` is a Rust library without external dependencies. `cli/` adds only SQLite, for `--db`.

Two engines give the reference verdict for a graph. The main one, in `src/lib.rs`, handles graphs without loops and also plans cleanup. [`cyclic_v1`](docs/ARCHITECTURE.md) handles loops and single fields, and has no cleanup plan. Conformance runs use the main one first and the other where the main one stops at its limits. Both refuse a graph that is too large, rather than guess: the main one takes at most 100,000 operations.

[docs/MODELS.md](docs/MODELS.md) lists every module and says which ones are only models.

## Work on it

```sh
cargo fmt --all -- --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --all-targets --locked
cargo test --all-targets --locked --release
```

To add a language rule, add a program to `conformance/ownership-programs-v1`, so that every compiler is asked too.

## CLI contract

The intended command is `atto borrow-check`, run by the `atto` launcher. The program here is `atto-borrow-check`. It does not install a launcher component.

### Specification and qualification

Candidate v1 sources: [commands](https://github.com/atto-lang/atto-cli-spec.md/blob/35de2dfed406db2ad4b74a78ce99ae7b6ff81362/spec/commands-v1.md), [dispatch](https://github.com/atto-lang/atto-cli-spec.md/blob/35de2dfed406db2ad4b74a78ce99ae7b6ff81362/spec/dispatch-v1.md), [manifest/distribution](https://github.com/atto-lang/atto-cli-spec.md/blob/35de2dfed406db2ad4b74a78ce99ae7b6ff81362/spec/cli-manifest-v1.md), [Rust repository layout](https://github.com/atto-lang/atto-cli-spec.md/blob/35de2dfed406db2ad4b74a78ce99ae7b6ff81362/spec/repository-layout-v1.md), [conformance](https://github.com/atto-lang/atto-cli-spec.md/blob/35de2dfed406db2ad4b74a78ce99ae7b6ff81362/spec/conformance-v1.md). These are contract requirements, not release evidence. The component owns its parser; generic dispatch preserves native arguments and structured stdout. Managed installation requires a reviewed exact-version catalog, verified artifacts and qualified direct/launcher operation tests; layout/help alone is not qualification. Record unsupported and not-executed cases explicitly.

<!-- atto-cli-bootstrap:begin -->

## AttoLang CLI component

Canonical Rust AttoLang ownership verification tooling.

### Responsibilities

Verify typed control-flow graphs, ownership, loans and lifetime obligations.

### Command-line interface

Target launcher interface:

```bash
atto borrow-check --help
```

Command availability depends on implementation,
launcher registration and release qualification.

### Architecture requirements

- All user-facing executables must be written in Rust.
- Use flags-2-env for command-line argument parsing.
- Maintain a versioned .cli-flags.toml.
- Use atto-cli-core.rs for shared CLI infrastructure.
- Support independent installation and versioning.
- Support delegation from the canonical atto launcher.
- Preserve argument ordering, boundaries and exit codes.
- Do not require Python for CLI execution.
- Preserve explicit error handling.
- Reject unsupported operations instead of silently succeeding.

### Installation and distribution

Qualified components should support:

- Atto managed component catalogs.
- Versioned HTTPS release archives.
- Homebrew, where an approved package exists.
- Local Rust source builds.

Installation instructions must distinguish available
release channels from planned distribution methods.

### Testing and conformance

Maintain appropriate:

- Rust unit tests.
- Integration tests.
- CLI argument parsing tests.
- Positive and negative acceptance tests.
- Property-based tests.
- Direct executable conformance tests.
- Launcher-mediated conformance tests.
- Cross-backend equivalence tests.
- Formal models and verification where applicable.

Tests must distinguish:

- PASSED
- FAILED
- UNSUPPORTED
- NOT_EXECUTED
- INCONCLUSIVE

A source-only check, skipped test or zero-step CI
workflow does not establish executable conformance.

### Repository metadata

| Property | Desired value |
| --- | --- |
| Repository | atto-lang/atto-borrow-checker.rs |
| Language | Rust |
| Category | ownership |
| Homepage | https://atto-lang.github.io |
| Topics | atto-lang, rust, cli, developer-tools, ownership |

### Related repositories

- [AttoLang](https://github.com/atto-lang)
- [atto-cli](https://github.com/atto-lang/atto-cli)
- [atto-cli-core.rs](https://github.com/atto-lang/atto-cli-core.rs)
- [atto-spec](https://github.com/atto-lang/atto-spec)
- [atto-cli-spec.md](https://github.com/atto-lang/atto-cli-spec.md)
- [atto-cli-conformance](https://github.com/atto-lang/atto-cli-conformance)
- [atto-platform-conformance](https://github.com/atto-lang/atto-platform-conformance)
- [atto-tooling-conformance](https://github.com/atto-lang/atto-tooling-conformance)
- [atto-formal-verification](https://github.com/atto-lang/atto-formal-verification)
- [flags-2-env](https://github.com/flags-2-env/flags-2-env)

### Implementation status

Consult the repository implementation, exact-commit
test evidence and qualified release catalog.

This documentation does not independently establish
feature availability or backend parity.

<!-- atto-cli-bootstrap:end -->
