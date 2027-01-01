# Borrow-checker conformance plan

**Status: harness implemented (L1 canonical side + L3 tooling); no backend has
submitted results yet.** Every backend is `NOT_EXECUTED` until it runs the
steps below on an exact head.

## Model

Each `atto-lang/atto-source.*` compiler keeps its **own** borrow checker,
running in the same pass as its ordinary type/CFG construction (see
[hybrid integration](HYBRID_COMPILER_INTEGRATION.md)). This repository is
the **master** checker. It does not replace those in-pass checkers. It gives
them one shared definition of "correct" and independently re-verifies what
they decided.

```text
                    atto-spec (language rules)
                              │
   atto-platform-conformance  │   atto-borrow-checker.rs (this repo)
   .atto source corpus (BCV1) │   graph corpus · registry · wire · CLI
              │               │               │
              ▼               ▼               ▼
  ┌──────────────── each atto-source.<backend> ────────────────┐
  │ parse → types → in-pass ownership check → codegen           │
  │                     │                                       │
  │        L1 graph adapter     L3 export: local verdict + MIR  │
  └─────────────┬──────────────────────────┬────────────────────┘
                ▼                          ▼
     atto-borrow-conform graph-results   atto-borrow-conform cross-check
```

| Owns | Repository |
|---|---|
| Language rules | `atto-spec` (chapter 04, implicit-argument-borrow-v1, ownership-vocabulary-v1) |
| Source `.atto` fixtures + per-backend execution receipts (L2) | `atto-platform-conformance` (`contracts/borrow-checker-v1.tsv`, `fixtures/borrow-checker-v1/`) |
| Canonical semantics, graph corpus (L1), code registry, wire format, cross-check (L3) | **this repo** |
| In-pass checker, L1 adapter, L3 exporter | each `atto-source.*` |

Source fixtures stay in platform-conformance, because that repo already holds
the BCV1 matrix and its receipts. This repo consumes those fixtures by path.
It does not copy them.

## The three levels

### L1: graph conformance (engine vs. canonical, exact codes)

`conformance/graph-cases-v1.json` holds 59 source-free ownership graphs, each
with an expected verdict and an **exact** canonical code. The categories are
moves, copies, loans, suspension, actors (including the prepare/commit/abort
mail transaction), tasks, freeze, share, weak, pin, deep copy, joins, loops,
exits, identities and effects. The canonical checker must pass all of them
(`tests/conformance_v1.rs`).

A backend writes a small **graph adapter**: it feeds each case's ops directly
into its native ownership engine, bypassing the parser, and emits one
`atto-borrow-graph-results-v1` line per case. That tests the backend's real
lattice code, not a JS model of it. If the engine cannot represent an op, it
must answer `unsupported`. Guessing is not allowed.

```sh
atto-borrow-conform graph-results conformance/graph-cases-v1.json llvm-results.jsonl
```

This level suits engines with an explicit event API (LLVM `OwnershipCfg`,
Forge `ownership_v1.hpp`, Rust/Cranelift). AST-driven checkers such as Java's
`OwnershipChecker` may skip it and rely on L2 and L3.

### L2: source conformance (compiler vs. BCV1 oracle, family codes)

Each backend compiles the BCV1 `.atto` fixtures. A `PASS` row must compile and
return 42. A `REJECT` row must emit the intended ownership diagnostic and **no
artifact**. Platform-conformance's `bin/run_borrow_checker_matrix.rs` already
does this with exact-tree provenance. This plan adds one requirement: the
reject code must **conform** under the registry below, meaning it is either the
canonical code or one of its families. Free-text messages alone do not count.

### L3: cross-verification (master re-checks each backend's decision)

While compiling, each backend exports one `atto-borrow-backend-report-v1` line
per function. The line holds the backend's own verdict, plus either the
`atto-borrow-mir-v1` graph it derived or an honest `mirUnavailable` reason. The
master re-verifies the graph:

```sh
atto-borrow-conform cross-check java-report.jsonl
```

| Class | Meaning | Fails? |
|---|---|---|
| `AGREE` | same verdict; the reject code conforms | no |
| `BACKEND_PERMISSIVE` | backend accepted what canonical rejects: **unsound** | **always** |
| `CODE_MISMATCH` | both reject, but for unrelated reasons | yes |
| `ADAPTER_DEFECT` | exported graph is malformed (identity reuse, bad inventory) | yes |
| `BACKEND_STRICTER` | backend rejected what canonical accepts | yes, unless `--allow-stricter` |
| `OUT_OF_SCOPE` | canonical model limit or budget that the hybrid cannot decide (ops outside its subset, FFI, budgets) | no; not evidence |
| `NON_OWNERSHIP_REJECT` | backend rejected for syntax/type reasons | no; not evidence |
| `NOT_EXPORTED` | no MIR exported | no, unless `--require-mir` |

The table describes the default diagnostic comparison. A release check over a
declared ownership profile uses `cross-check --source-inventory inventory.json`
to require `AGREE` for every function and bind the report to an independently
defined set of source and function identities. This detects missing reports and
stale linked source digests even when the entry file stays unchanged. Release CI
also authenticates the compiler build, the complete build inputs, and the MIR
lowering. See the [L3 wire format](WIRE_FORMAT_V1.md#source-and-function-inventory).

## Diagnostic registry

`conformance_v1::REGISTRY` (print it with `atto-borrow-conform registry`)
classifies every canonical code:

- `SEMANTIC`: a real user ownership error. Each such code lists the
  source-level **families** it may be spelled as, e.g.
  `E_USE_AFTER_MOVE_OR_DROP` → `E_MOVED`, `E_DROPPED`, and
  `E_BORROW_CONFLICT` → `E_BORROW`, `E_SHARE_ALIAS`.
- `MODEL_LIMIT`: a conservative reject of the restricted model, not a
  language rule.
- `ADAPTER`: a malformed graph. A correct frontend can never produce one.
- `BUDGET`: an analysis bound was hit. Fail closed; not evidence.

A test fails if the checker gains a code without a registry row. Backends
must attach a registry code (canonical or family) to every ownership
diagnostic. Today Java emits free text only, and LLVM throws
`"ownership violation: ..."` strings.

## Evidence labels

These match the existing contract vocabulary: `NOT_EXECUTED`,
`SOURCE_AUTHORED`, `HOST_ONLY`, `COMPILER_NEGATIVE_EXECUTED`,
`COMPILED_GUEST_EXECUTED`, `CERTIFIED`.

- An L1 pass is `HOST_ONLY`.
- An L3 `AGREE` over real compiler exports, at an exact compiler head, is
  compiler evidence for that function's **exported graph**. It does not prove
  that the graph is complete or that codegen honors it.
- Only L2 with executed guests can reach `COMPILED_GUEST_EXECUTED`.
- Zero-step CI runs are `NOT_EXECUTED`.

## Per-backend state and first steps (survey of `origin/main`, 2026-11-21)

| Backend | Ownership engine today | Diagnostics | First step |
|---|---|---|---|
| **rs** (`atto-source.rs`) | lexical checker in `src/check.rs`. **L3 exporter `src/borrow_export.rs` (straight-line-v1) built; see M1 results below** | already `E_MOVED` / `E_BORROW` | widen the profile: method-call receiver summaries, then branches once M3 lands |
| **java** | `OwnershipChecker.java` (≈6.7k lines, AST-driven); `BorrowMirAuditV1` observer covers only straight-line Copy-parameter functions | free text | tag diagnostics with registry codes; extend the observer to emit `atto-borrow-backend-report-v1`; L2+L3 |
| **llvm** | `OwnershipCfg.hpp` powerset lattice (joins and loops); `OwnershipChecker.cpp` | `runtime_error` strings | L1 adapter over `OwnershipCfg::Graph`; map `DropIfOwned` → `UnknownEffect` |
| **net** | no standalone ownership module found outside tests | — | locate the checker; L2 first |
| **forge** | `include/atto/ownership_v1.hpp` (host runtime handles only; no CFG engine — see survey below) | — | L2 rejects-only; L1 inapplicable until a CFG ownership engine exists |
| **cranelift** | `src/frontend.rs` rejects ownership/lifetime syntax at stage 0 (`tests/borrow_mir_negative_admission.rs` `include_str!`s the vendored corpus) | — | its own checker in the frontend, compared through the L1 corpus; repoint that test at the pinned corpus |
| **wasm** | contract doc only | — | L2 via the shared Rust frontend; worker-transfer fences later |
| **js**, **hdl** | none | — | L2 rejects-only until an engine exists |

### Forge L1 survey (2026-12-23, `atto-source.forge` `9117f966`)

`include/atto/ownership_v1.hpp` is a host-reference runtime, not an
ownership engine: `UniqueGraph`, `FrozenOwner`/`FrozenShared`/`FrozenWeak`,
`Pinned` and `OwnedResource` are handle types over validated node graphs
(`checked_graph`), with domain/generation permits. It has no CFG, no
entry state, no borrow/loan/move/drop operations and no verdicts, so a
graph adapter cannot feed it the canonical corpus — any adapter would
have to reimplement the canonical rules itself, which L1 forbids
("not a JS model of it"). The compiler likewise rejects ownership
syntax as backend-unsupported (`WITH_BACKEND_UNSUPPORTED`,
`OWNERSHIP_BANG_BACKEND_UNSUPPORTED` in `compiler/frontend.cpp`).
Forge therefore has no L1 path until a CFG ownership engine is built;
its first conformance step is L2 rejects-only, like `js`/`hdl`. The
2026-11-21 survey row above ("L1 adapter") was wrong on this point.

### Remove vendored drift

Java, LLVM, .NET, Rust, Cranelift and Forge each carry
`contracts/borrow-mir-v1/semantic-cases.json`. Their case bodies are
identical, but the headers already differ: Java lists 6 backends, the others
list 9. Each repo also checks the file with a source-free Node model, never
against this checker. Replace each copy with a **pinned reference**: this
repo's commit, plus the git blob SHA of `conformance/graph-cases-v1.json`.
The backend's CI verifies the blob and runs its L1 adapter against it. The
old Node tests then become redundant.

## Milestones

1. **M0 (done, #49)**: corpus moved here and expanded to 59 cases; registry;
   strict dependency-free wire format; `atto-borrow-conform` CLI; tests.
2. **M1 – first real cross-check**: `atto-source.rs` exports L3 reports for
   the BCV1 fixtures, and Java tags codes and exports for its straight-line
   profile. The goal is the first `AGREE` and `BACKEND_*` counts from real
   compiler output.
3. **M2 – L1 adapters**: LLVM and Forge graph adapters; replace the vendored
   copies with pinned references in all six repos.
4. **M3 – canonical coverage (canonical side done; see "Hybrid canonical verdict" below)**:
   V0 rejects loops and divergent joins. The hybrid verdict re-decides exactly
   those graphs with `cyclic_v1`. Remaining: backend exporters must emit real
   CFG blocks for branches and loops (atto-source.rs first).

5. **M4 – strict mode**: compilers gain `--borrow-strict`, which runs the
   canonical checker in process (Rust/Cranelift link it; others use a
   persistent worker) and blocks codegen on any failing class. CI matrix: every
   backend × L1/L2/L3 on exact heads, via the authorized mirror carrier while
   hosted Actions are billing-blocked.

## M1 adapter notes: `atto-source.rs` (survey of `src/check.rs` at `7f893323`)

The checker is lexical and AST-driven. Its `FnCx` keeps
`moved: BTreeSet<slot>` and `loans: BTreeMap<loan_slot, ScopedLoan{owner, mutable}>`.
Branch arms union `moved`, and `pop_scope` silently removes loans and moves when
a scope ends. To export MIR faithfully:

- **Owner ids** are `slot + 1`; canonical ids must be nonzero. **Loan ids**
  are the borrowing binder's slot + 1. **Move destinations** come from the
  destination local's slot, or a fresh id above `MAX_LOCALS` for temporaries.
- **Record before check.** The checker returns its first error, so emit each
  event *before* the corresponding check. A rejected function then exports the
  event prefix up to and including the failing op, and canonical has to find
  the same failing op independently. Mark the record
  `note: "prefix-at-local-error"`.
- **Close loans at exit.** `return` exits the lexical scopes that hold live
  loans, so emit `EndBorrow` for every live loan before `Return`. Otherwise
  each function that holds a loan reports a false `E_LOAN_ESCAPE`.
- **Hook sites:**
  - `Var` reads → `Read`;
  - field assignment → `Write`;
  - `consume()` (binding initializer, assignment, argument and return of a
    class local) and `take!` → `Move`;
  - `borrow_binding` → `Borrow`;
  - `pop_scope` loan removal → `EndBorrow`;
  - standalone `drop!` → `Drop`;
  - `new C()` binding → `Init{copy:false, send:false}`;
  - scalar locals → `Init{copy:true}`.
- **Fail closed** with `mirUnavailable` for if/match/loops, calls with
  non-scalar arguments (until the implicit-borrow effect summary is exported),
  closures, actors, `isolated` cleanup bodies and generators. Branches can
  become real CFG blocks once M3 gives canonical joins.
- **Diagnostics** already use `E_MOVED` / `E_BORROW`, so no retagging is
  needed. Expect `BACKEND_STRICTER` for its conservative rejects, e.g.
  `E_BORROW` on "reborrowing a borrowed handle", which the canonical model has
  no op for. Track those as known strictness rather than failures.

## M1 results: first real L3 cross-check (`atto-source.rs`, 2026-11-21)

The exporter in `atto-source.rs` (atto-source.rs #513, merged; `src/borrow_export.rs`, flag
`attoc --borrow-report`) was run over that repo's `tests/fixtures/{pass,fail}`:
847 function records from 515 programs.

| Class | Count |
|---|---|
| AGREE | 235 |
| BACKEND_PERMISSIVE | **0**: no unsound accept found |
| CODE_MISMATCH | 0 |
| BACKEND_STRICTER | 2 |
| NON_OWNERSHIP_REJECT | 273 |
| NOT_EXPORTED | 337 |

- **BACKEND_STRICTER:** both are real compiler limits that the canonical model
  allows: mutable scalar loans (`fail/168`) and borrowing a temporary
  (`fail/170`).
- **NOT_EXPORTED:** branches (159), class/actor bodies (60), loops (45) and
  method calls (27) dominate. This is the coverage case for M3.
- **The first run found five adapter defects**, not compiler bugs. Moving a
  loan binder was exported as a `Move` of a nonexistent owner, and
  expression-level `borrow!` omitted its `Borrow`. All five are fixed and have
  golden tests. A wrong mapping showing up as `CODE_MISMATCH` instead of being
  silently trusted is the L3 design working as intended.
- **BCV1** gives 10 AGREE, 31 non-ownership rejects and 1 not-exported record.
  Only about 9 of the 40 fixtures reach the ownership checker on main.

**Finding for L2, not L3:** atto-source.rs main moves class arguments on an
ordinary call (`args()` → `consume()`). BCV1-003 therefore rejects with
`E_MOVED`, contrary to implicit-argument-borrow-v1. The published BCV1
receipts were produced by draft PR #347's borrow-default profile, which is
not on main. L3 agrees, correctly, because it checks that the export matches
what this compiler actually decided, not the spec.

Also note that `cargo test` on atto-source.rs main does not compile: several
`tests/*.rs` still `use oreslang_source_rs`. Per-target runs are needed
until that is fixed.

### M1 re-run (2026-12-23, `atto-source.rs` `3b3ab70a8`)

Re-ran the exporter over all 694 `tests/fixtures/{pass,fail}` programs
(1,109 function records) and cross-checked with `atto-borrow-conform`
at this repo's `65b48a5`. `origin/main` (`ab476295e`) does not build
(missing modules), so the last buildable exporter commit was used.

| Class | Count |
|---|---|
| AGREE | 441 |
| BACKEND_PERMISSIVE | **0**: no unsound accept found |
| CODE_MISMATCH | 0 |
| BACKEND_STRICTER | 2 |
| NON_OWNERSHIP_REJECT | 349 |
| NOT_EXPORTED | 317 |

The 2 `BACKEND_STRICTER` cases are the same known compiler limits as the
original run: mutable scalar loans (`fail/168`) and borrowing a temporary
(`fail/170`). No new adapter defects surfaced. This is L3 evidence only:
it says the export matches what the compiler decided, not that codegen
is safe, and it does not promote any BCV1/L2 row.

## M5: zero-GC memory plans

For every accepted function, the checker emits a drop plan (`src/drop_plan_v1.rs`)
that backends use to free memory without a tracing GC, in fully AOT-compiled
code. See [`ZERO_GC_AOT_PLAN.md`](ZERO_GC_AOT_PLAN.md). On atto-source.rs main,
all 397 canonically accepted fixture functions are `STATIC`.

## Hybrid canonical verdict (M3, `src/hybrid_v1.rs`)

V0 rejects every divergent join (`E_CFG_JOIN_UNPROVEN`) and every cycle
(`E_CFG_CYCLE_UNPROVEN`). These are model limits, not AttoLang rules, and
under strict V0 they would leave every branched or looping function
`OUT_OF_SCOPE`. `cross-check` therefore uses a **hybrid** verdict by default:

1. V0 decides first. Its verdict stands unless it is one of those two CFG
   limits. The MIR envelope (inventory, effects, provenance) is always V0's.
2. Otherwise the graph is lowered onto `cyclic_v1`, the independent MAY/MUST
   fixed-point model. Its result maps back to the exact canonical code at the
   original block and op.
3. If any op has no exact `cyclic_v1` counterpart, the V0 limit stands and the
   record stays `OUT_OF_SCOPE`. The hybrid never guesses.

| V0 op | `cyclic_v1` lowering |
|---|---|
| every introduced owner | `Move(root)` in a synthetic entry block (uninitialized) |
| `Init` | `Reinitialize` (requires definitely-moved on all incoming paths) |
| `Move{from,into}` / `Copy{from,into}` | `Move`/`Copy(from)`, then `Reinitialize(into)` |
| `Read`, `Write`, `Drop`, `Suspend` | same |
| `Borrow`, `WriteThrough`, `EndBorrow` | `Borrow`, `WriteThrough`, `EndLoan` |
| `TaskCaptureMove`, `ActorSendMove` | `Transfer` (requires Send) |
| `Return` | `Nop` (exit = no successors; exit shape checked first) |
| anything else | not lowered: V0 limit stands |

The `cyclic_v1` failures map to canonical codes as follows:

| `cyclic_v1` failure | Canonical code |
|---|---|
| UseAfterMove | `E_USE_AFTER_MOVE_OR_DROP` |
| LoanConflict | `E_BORROW_CONFLICT`, or `E_MUT_LOAN_REQUIRED` on `WriteThrough` |
| LoanEscape | `E_LOAN_ESCAPE` |
| UnsupportedSuspension | `E_SUSPEND_WITH_LIVE_LOAN` |
| NotCopy | `E_COPY_PROOF_REQUIRED` |
| NotTransferable | `E_TASK_CAPTURE_PROOF` / `E_ACTOR_SEND_PROOF_REQUIRED` |
| LoanNotLive | `E_UNKNOWN_LOAN` (adapter) |
| ReinitializeNotProven | `E_OWNER_DEF_REUSED` (adapter) |

**Exporter obligations for branches and loops:**

- An owner introduced inside a loop body must be released (`Drop`/`Move`)
  before the back-edge; otherwise the graph is reported as `E_OWNER_DEF_REUSED`.
- `set a <- new C();` may define the same owner again, after `DropIfOwned` or
  `Move` on every path. The owner must already have begun on every path there:
  the same id in two alternative arms is `E_OWNER_DEF_REUSED`. A loan has one
  definition.
- A loan must be live on every path that ends it.

**Boundary.** A hybrid accept has **no V0 cleanup plan**. It is a
conformance verdict on the submitted graph, never authorization to emit code
for a program V0 rejects. Every canonical verdict in `cross-check` output
names its `engine` (`v0` or `cyclic_v1`), and the summary counts
`decidedByCyclicV1`. Use `--engine v0` for strict-V0 classification.

The corpus is `conformance/graph-cases-hybrid-v1.json` (header `"engine":
"hybrid"`, 32 cases). `tests/hybrid_v1.rs` checks three properties:

- every case conforms;
- V0 cannot decide the case, or already agrees on it;
- over the whole 59-case L1 corpus, the hybrid never changes a verdict that
  V0 decided.

## M2 results: LLVM L1 (atto-source.llvm #1131, 2026-11-28)

`tests/borrow_conformance_l1.sh` in atto-source.llvm feeds both corpora
(vendored byte-exact, pinned by commit + blob SHA) into `OwnershipCfg.hpp`.
Every non-conforming verdict must be a listed known difference with a reason.

| Corpus | Conform | Known differences | Unsupported |
|---|---|---|---|
| V0 (59) | 14 | 3 | 42 |
| hybrid (18) | 7 | 5 | 6 |

There are 0 unexplained results. The known differences are all genuine engine
differences, none of them adapter bugs:

- **Beyond V0's limits (C18, C19).** The engine decides these, and the hybrid
  agrees. `graph-results` now classes them as `BEYOND_MODEL`, which is not a
  failure.
- **Per-path owner-definition uniqueness (C16).** The engine checks
  uniqueness per path, not globally.
- **A conservative loan join (H04, H05, H06, H13).** A join with differing live
  loans is reported as `E_CFG_JOIN_UNPROVEN`. That's the same verdict with a
  coarser code.
- **SSA-like places (H15).** The engine cannot re-initialize a place after
  `Drop`, so it is stricter than canonical for loop-local owners.

The unsupported cases are ops `OwnershipCfg` has no counterpart for (`Write`,
`WriteThrough`, `Copy`, freeze, pin, weak, task and actor ops). Adding
`Write`/`WriteThrough`/`Copy` there would close most of them.
