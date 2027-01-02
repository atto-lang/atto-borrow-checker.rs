# `atto-borrow-check` CLI (v1)

The AttoLang reference borrow checker as a command-line tool. People, CI jobs and tools run it when they want an independent answer: to debug a rejection, compare a compiler with the reference, or give an editor or agent a second opinion.

It is not part of compilation. **Every `atto-source.*` compiler does its own complete borrow checking in its own passes** and must not call, link or embed this program.

## Install

```sh
cargo install --locked --git https://github.com/atto-lang/atto-borrow-checker.rs atto-borrow-check
```

From a checkout, `cargo build --release` writes `target/release/atto-borrow-check`. Add `--no-default-features` to leave SQLite out.

## Commands

```sh
atto-borrow-check check <file.atto|directory|->...   # source rules
atto-borrow-check verify-mir <mir.json|->            # one exported function
atto-borrow-check explain [CODE]                     # what a diagnostic means
atto-borrow-check history  (--log FILE|--db FILE)    # recorded runs
atto-borrow-check prune    --db FILE --keep N        # drop old runs
atto-borrow-check serve    (--log FILE|--db FILE)    # local dashboard
atto-borrow-check capabilities                       # features, for tools
```

### What each check means

| Command | What it decides | What a clean result means |
| --- | --- | --- |
| `check` | Source rules, including direct module contracts where available | No violation of the checked rules was found. A clean report alone cannot establish safety. |
| `verify-mir` | The canonical ownership and loan rules over one `atto-borrow-mir-v1` function | The reference checker accepts that function as exported. It does not show that the export matches the source. |

JSON output says which one ran in `summary.assurance`: `source-rules` or `canonical-mir`.

`check` covers actor receive bodies as well as functions. For an explicit relative `import module` ending in `.atto`, the CLI can read a unique public function in a single module of the same package. A direct `take!` of a whole incoming parameter requires a transfer at the call. Read-only parameters still accept ordinary implicit loans.

For simple class parameters, a read loan cannot be forwarded as an owner and `rebind` alone does not permit a field write. The checker tracks an explicit local loan until its last use on a straight-line path. It also diagnoses a writable loan from a fresh local owner when the callee uses that parameter after an `await`.

For a fresh owner of a locally declared class, the checker follows a transfer at independent task submission into the parent’s remaining statements. It checks subsequent parent reads, second captures and loans still used after submission. A returned owner or a returned lambda that keeps a parameter can also require transfer from the caller. Inline `sync task` has no child transfer. Ambiguous bindings, control-flow joins and the transitive proof of sendability still need typed analysis.

A call through a declared interface uses its signature. A `rebind` parameter requires a transfer even if one implementation only reads the value. Conversely, an implementation cannot keep a `mut` parameter that the interface lets callers lend. These checks require locally visible, unambiguous declarations and simple parameter types.

The source pass considers at most 32 direct imports per file. It skips links, other packages and unresolved or ambiguous calls. It does not recurse through dependencies or add imported files to the report. Stdin has no package context. Use typed MIR to check control flow, pinning, projections and ownership facts beyond this lexical analysis.

A directory is searched for `.atto` files in a stable order. Hidden folders, `target` and `node_modules` are skipped and links are not followed. A directory without `.atto` files is an error, so a wrong path cannot look like a clean project.

### Options

| Option | Commands | Meaning |
| --- | --- | --- |
| `--format text\|json\|jsonl\|sarif` | `check`, `verify-mir`, `history` (`text`, `json`) | Output format |
| `--deny-warnings` | `check`, `verify-mir` | Exit 1 on warnings too |
| `--allow-legacy-syntax` | `check` | Report the older ownership spellings as warnings |
| `--stdin-name PATH` | `check` | Path to report for `-` |
| `--log FILE` | `check`, `verify-mir`, `history`, `serve` | JSON Lines log. Environment: `ATTO_BORROW_LOG` |
| `--db FILE` | the same, and `prune` | SQLite database. Environment: `ATTO_BORROW_DB` |
| `--label TEXT` | `check`, `verify-mir` | Name of the recorded run; the default is the current folder's name. Environment: `ATTO_BORROW_LABEL` |
| `--limit N` | `history` | Newest N runs, 1 to 500 |
| `--keep N` | `prune` | Newest N runs to keep |
| `--listen ADDRESS:PORT` | `serve` | Default `127.0.0.1:4177`; port 0 picks a free one |
| `--allow-remote` | `serve` | Permit an address that other machines can reach |

Options also accept `--name=value`. Everything after `--` is a file name.

### Exit status

- `0`: clean. Warnings are allowed unless `--deny-warnings` is given.
- `1`: findings.
- `2`: a usage or input error, or a run that could not be recorded.

## Output formats

- `text`: `path:line:column: severity[CODE] message`.
- `json`: one document, schema `atto-borrow-check-v1`.
- `jsonl`: one object per finding, then a summary line.
- `sarif`: SARIF 2.1.0, for code scanning. Paths are escaped as URIs.

For `verify-mir`, line and column are the block and operation, counted from 1. Both are 0 when the finding concerns the whole function; SARIF then points at 1:1.

## Diagnostics

`atto-borrow-check explain CODE` shows the reason, a wrong and a right example, and the governing atto-spec document.

| Code | Reported when |
| --- | --- |
| `E_OWNERSHIP_OPERATOR_IN_SIGNATURE` | `borrow!`, `take!`, `share!`, `copy!` or `move!` is in a parameter or result type |
| `E_CALLSITE_MUT_REQUIRES_BORROW` | A call passes `mut x` instead of `borrow! x` |
| `E_BORROW_MUT_REQUIRED` | A new owner is passed bare to a `mut` parameter |
| `E_BORROW` | `take! x` targets a read-only parameter, or loans in one call overlap |
| `E_MUTABILITY` | a write through a plain or `rebind` parameter requires `mut` |
| `E_MOVED` | A binding is used after `take!` or an independent task capture on the same path |
| `E_IMMUTABLE_REBIND` | A parameter is replaced without `rebind` |
| `E_OWNERSHIP` | The call lends where transfer is required, or an implementation keeps a parameter that may be lent |
| `E_SUSPEND_WITH_LIVE_LOAN` | A writable call loan is still live after a suspension |
| `E_SOURCE_BUDGET` | The file nests too deeply to finish the ownership rules |
| `E_UNBALANCED_DELIMITER`, `E_UNTERMINATED_STRING`, `E_UNTERMINATED_COMMENT` | The file cannot be read as tokens |
| `W_UNUSED_BINDING` | A local `let` or `var` is never used |
| `W_MISSING_IMPORT` | Nothing in the file declares or imports the name before a dot |

The ownership rules follow [atto-spec #1220](https://github.com/atto-lang/atto-spec/pull/1220). Some compilers still require the older declarations. Use `--allow-legacy-syntax` for source pinned to one of them; it affects the first two codes only.

## Recording runs

`--log` and `--db` can be used together. The findings are printed first, so a full disk cannot hide them.

A record holds the time, label, totals, counts per code, and the path, position and message of up to 1,000 findings. Totals always cover every finding. **Source text is never recorded.** New files are readable by their owner only.

- **Log:** one `atto-borrow-run-v1` object per line. Parallel jobs may share a log. A line cut short by a crash is skipped and reported, and does not affect others. Reading covers the last 64 MiB. Rotate it like any other log.
- **Database:** parallel jobs may share it. The program refuses a database that it did not create. Use `prune` to limit its size.

```sh
export ATTO_BORROW_LOG="$RUNNER_TEMP/borrow.jsonl"
atto-borrow-check check src --label "$GITHUB_REF_NAME" --format sarif > borrow.sarif
```

## Dashboard

```sh
atto-borrow-check serve --db runs.db
```

It shows the latest result, findings per run, findings by code, and the findings of any run. It is read-only, loads nothing from the network, and accepts only requests addressed to a loopback name. There is no login, so an address that other machines can reach needs `--allow-remote`. Put a proxy with authentication in front of it in that case.

The same data is available as JSON: `/api/v1/runs?limit=N`, `/api/v1/runs/ID`, `/api/v1/codes` and `/healthz`.

## MCP

[atto-tooling-mcp](https://github.com/atto-lang/atto-tooling-mcp.rs) offers this program to agents. See [mcp/README.md](../mcp/README.md).

## Limits

- Source files: 1 MiB. MIR documents: 16 MiB.
- The checker library has no dependencies. This program adds only SQLite, and only for `--db`.
