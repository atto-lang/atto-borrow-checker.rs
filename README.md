> **AI agent instructions (organization-wide):** Before working on code, issues, or pull requests, read and follow the [organization `AGENTS.md`](https://github.com/atto-lang/.github/blob/main/AGENTS.md), including its **merge-first stealth-development policy**. Honor any repository-local `AGENTS.md`, explicit holds, and GitHub-enforced rules.

# AttoLang canonical borrow checker (Rust)

This repository hosts the **shared ownership verification core** for AttoLang. The language contract is canonical, but the fast compiler implementation remains local to each backend: Java/GraalVM, .NET/C#, LLVM/C++, Wasm, and Cranelift/Rust. Forge and other `atto-source.*` backends are additional conformance targets.

## Canonical naming and specification

[atto-borrow-checker.rs](https://github.com/atto-lang/atto-borrow-checker.rs) is the maintained AttoLang repository. Use `.atto` source, `atto-*` repository names, and [atto-spec](https://github.com/atto-lang/atto-spec) for current language rules (ownership, borrowing, effects, actors, and syntax). Distinguish proposed and parser-only features from independently executed compiler support in [atto-platform-conformance](https://github.com/atto-lang/atto-platform-conformance). Naming migration does not by itself rename implementation artifacts, guarantee backend compatibility or certify guest execution.

## Hybrid compiler architecture

Compiler-local type inference, ownership state changes and CFG construction can happen **in the same pass**. Repeated serialization, re-parsing and an external Rust process per function are not required. The shared Rust checker is used for independent proof, complex or unknown flows, and differential conformance; only equivalence-proven local fast paths may bypass its per-function invocation. When a local and canonical result disagree, fail closed.

See [hybrid integration design](docs/HYBRID_COMPILER_INTEGRATION.md).

## Ownership-bang master verification (draft V1)

The new `ownership_bang_v1` source-census-to-MIR bridge checks typed `copy!`, `take!`, `borrow!`, `borrow! mut`, and immutable/frozen `share!` operations against the same canonical V0 ownership transitions. It includes loan-bound reads and detached Copy-through semantics, and rejects borrowed/actor-state Share authority laundering. **Compilers keep their native same-pass checkers.** The Rust oracle is a differential/strict verifier, not an obligatory per-expression process. See [ownership-bang master contract](docs/OWNERSHIP_BANG_MASTER_V1.md). No backend guest parity is claimed.

## Pony-inspired reference capability MIR (experimental)

`src/reference_capability_mir_v1.rs` adds a separate bounded typed-MIR authority model for `iso`, `val`, `ref`, `box`, `trn`, and `tag`. It checks actor/domain-bound access, consuming Iso transfer, Trn/Iso freeze into Val, immutable Val sharing, identity-only Tag views, linear handle IDs, instruction/effect inventory, acyclic CFGs and exact capability-state joins.

**HOST MODEL ONLY / NOT GUEST OR BACKEND CERTIFICATION.** Box is deliberately modeled as a scoped read loan that blocks mutation while live; this is a conservative Atto subset, not exact Pony viewpoint adaptation. The verifier does not authenticate source-derived MIR, transitive object-graph immutability, closure captures, FFI or runtime leases. It does not implement READ_LEASE/WRITE_LEASE, cancellation/quiescence or remote capabilities. See [reference capability MIR v1](docs/REFERENCE_CAPABILITY_MIR_V1.md). The new Rust regression target is `tests/reference_capability_mir_v1.rs`.
The Rust V0 checker also has a **proposed** lexical `critical-read`/`critical-write` typed-MIR static gate. It rejects wrong-mode state writes, scope escape, nested access, suspension and actor/task boundary effects, but does not prove any compiler lowering or physical reader/writer lock. See [critical-state MIR V0](docs/CRITICAL_STATE_MIR_V0.md).

## Current implementation

`actor_arena_ref32_v1` models nonzero 32-bit arena-relative offsets, per-actor/arena/generation identity, allocation extents and alignment, overflow-denial, and stale-retirement rejection. Its independent Rust tests are **model-only**: there is no actual native heap, pointer, physical shared-memory guard, compiler lowering, or quiescence proof in this module. Backend integrations must retain arena/domain/generation metadata outside the 32-bit guest offset, verify each access, and separately enforce loan and physical-retirement rules.


`src/lib.rs` implements a deterministic, bounded **V0 CFG ownership oracle** with move/copy/drop, shared/exclusive loans, task capture Copy and Send distinctions, conservative suspension and actor-hop fences, branch joins, and exit cleanup-order proposals. It is intentionally not a complete compiler or actor lifetime checker.

`cyclic_v1` reconciles the field-sensitive loop analysis from PR #2 without
replacing V0 or its typed-MIR/shadow contracts. It supports nominal field
projections, MAY/MUST joins, checked move/reinitialization loops, compatible
readers and exclusive writes through live loans. Preflight graph limits,
deduplicated work queues, charged analysis work and retained-state limits bound
the checker. This model has **no destructor cleanup plan or complete MIR
inventory wrapper** yet; a successful report cannot authorize lowering a V0
program that V0 rejects. See [cyclic model boundaries](docs/ARCHITECTURE.md).

```sh
cargo fmt --all -- --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --all-targets --locked
cargo test --all-targets --locked --release
```

No external Rust dependencies are required. The reconciled baseline has executed local Rust tests; see [integration evidence and remaining work](docs/INTEGRATION_BASELINE.md). These are library/model tests, **not guest compiler certification**. The crate does not parse .atto, verify type trait/layout provenance, prove pinned continuations, or integrate into production backend code generation. V0/MIR V1 still reject cyclic CFGs. Do not promote host-only assertions to guest compiler certification.

V0 preflights a cumulative 100,000-operation limit as well as per-block and
edge limits, before semantic scanning or shadow publication. MIR uses the same
cumulative limit. Boundary tests admit exactly 100,000 operations and reject
100,001. An independent straight-line specification checks both solvers against
all 66,430 sequences of zero through five operations over nine read/write,
loan, drop and suspension operations. This exhausts that finite subset only;
it does not certify arbitrary loops, projections, compiler adapters or guests.

V0 now also distinguishes actor-owned mailbox moves and Copy+Send snapshots from explicit immutable publication and runtime-owned guarded promotion. A three-phase actor-mail transaction (`ActorSendPrepare`, `ActorSendCommit`, `ActorSendAbort`) models exclusive pending-owner escrow and sender rollback across CFG paths; it does **not** implement actual mailbox admission or runtime cancellation fencing. These are **static ownership handoff preflights**, not shared memory access grants or proof of actual per-actor heap placement. See [actor/shared ownership boundaries](docs/ACTOR_SHARED_OWNERSHIP_BOUNDARIES_V1.md) and [the dedicated negative tests](tests/actor_shared_boundaries_v1.rs).

`mir_v1::verify_mir_with_shadow_v0` validates the full operation inventory and input budgets before canonical verification, and publishes observations only after the entire CFG succeeds. Native compiler adapters remain responsible for independently deriving the complete typed inventory.

## Backend conformance

Each `atto-source.*` compiler keeps its own in-pass borrow checker; this crate is the master oracle that cross-verifies them. [`docs/CONFORMANCE_PLAN.md`](docs/CONFORMANCE_PLAN.md) defines three levels: L1 graph corpus with exact codes, L2 `.atto` source fixtures with family codes, and L3 re-verification of each backend's exported MIR. The `atto-borrow-conform` binary runs L1 and L3 over the formats in [`docs/WIRE_FORMAT_V1.md`](docs/WIRE_FORMAT_V1.md). The library still has no external dependencies.

Related work: [AttoLang platform conformance](https://github.com/atto-lang/atto-platform-conformance) and [Rust static analysis](https://github.com/atto-lang/atto-static-analysis.rs).

## Checked-handle syntax/oracle candidate (draft)

`checked_handle_v1` adds an **independent Rust state-machine model**, not a compiler parser or runtime heap. It classifies the syntax pairs `ref!` / `rt ref`, `deref!` / `rt deref`, and `unref!` / `rt unref` as identical operations. The model mints opaque owner/handle/view tokens with actor, model, allocation and generation provenance; unique ownership is consumed by `ref_owned`, multiple immutable views block `unref`, and `unref` consumes the handle and returns the owner. Stale generations, double consumption/release, foreign models and unauthorized identity fail closed. The model now caps outstanding allocations at 4,096 and simultaneous read-view leases at 16,384, with quota failures checked before modifying model state. Five additional tests cover multiple views exiting a lexical Atto `block`, atomic allocation-budget denial, atomic view-budget denial, readonly argument validation without ownership transfer, and rejection of stale/foreign views; the module has eight unit tests total.

**Limitations:** no `.atto` parser, no compiler-MIR operation integration, no physical guest memory, runtime FFI, shared mutable actor transport, pinning or quiescence. This standalone model must not be used to assert backend safety or five-backend parity. The intended compiler-backed first slice is [atto-source.rs PR #264](https://github.com/atto-lang/atto-source.rs/pull/264); broader conformance is tracked by [atto-platform-conformance issue #63](https://github.com/atto-lang/atto-platform-conformance/issues/63). These tests are host-model regressions; compiler and runtime evidence remains separate.

## Path-sensitive checked-handle CFG proof candidate (draft)

The new `checked_handle_cfg` module provides a **separate, bounded all-path lifetime oracle**. Its nodes are explicit `Ref`, `Deref`, `EndView`, `Unref`, `Exit`, `Nop`, `CallUnknown` and `Suspend` operations, connected by CFG successors. Unlike a simple lexical scan, it retains distinct facts at branch joins: an `unref!` in one arm cannot hide a missing `unref!` in the other. It rejects use-after-release, unref with live views, unreleased handles at normal/exceptional exits, unknown call effects, suspension with live handles, and cycles that retain checked handles without a separate progress/cancellation proof.

This is a conservative **Polonius-inspired foundation**, not Polonius itself: no production typed-MIR emitter or source-to-CFG attribution is connected, no field-sensitive projection or NLL region solver is implemented, and no relaxation of the frontend's safe straight-line restriction is justified yet. The oracle limits input to **4,096 CFG nodes and 16,384 distinct states**. Its 8 new Rust unit tests are authored but not yet executed. Callers must authenticate allocation generation/actor domains separately in `checked_handle_v1` or the eventual runtime; the CFG facts do not authorize a raw pointer.

The release gate remains actual `cargo test --locked`, compiler integration, native-Wasm executable parity, and proof that abrupt exits/calls cannot bypass cleanup. The source GitHub Actions jobs are still failing before allocating runners; nothing here is claimed as a compiled Rust or guest pass.

## Experimental Polonius-inspired oracle

The standalone `polonius_facts_v1` module adds bounded, point-sensitive loan fact propagation and branch-local liveness, inspired by Rust's Polonius Alpha. Its experimental `analyze_with_inferred_liveness` API derives branch-local lifetime facts backwards from typed-MIR use records, including a positive `Some(return)` / `None(insert, retry)` regression; it still cannot authenticate those source facts. The optional `mir_lifetime_census_v1` bridge compares independent expected/observed typed-MIR event manifests, reconstructs CFG/loan facts, and restricts SSA phi transfers to edge-split points. This checks submitted inventories only; it is **not** source or emitted-code authentication, complete SSA definition checking, or production codegen authority. It does **not** implement full Polonius Alpha, authenticate typed-MIR facts, or permit production V0/cyclic validation to be skipped. See [design and safety limits](docs/POLONIUS_LOAN_FACTS_V1.md).

## CLI contract

Intended command: `atto borrow-check`; v1 records built-in orchestration owned by the launcher with this Rust component as the canonical independent verifier. The launcher documents the draft form `atto borrow-check program.atto`; qualification requires the actual compiler CFG export and independent verifier. The standalone verifier does not imply an installed launcher component or portable full-program ownership proof.

### Standalone `atto-borrow-check` CLI (implemented)

This repository ships a standalone, CLI-only binary, `atto-borrow-check`
(`src/bin/atto-borrow-check.rs`), for use in prod CI/CD pipelines and
workflow hooks. Each `atto-source.*` compiler keeps its own fast
in-pass borrow checking; this tool is the deep, independent oracle.
See [docs/CLI_V1.md](docs/CLI_V1.md).

```sh
atto-borrow-check check <file.atto>... [--format text|json|jsonl|sarif] [--deny-warnings]
atto-borrow-check verify-mir <mir.json|-> [--format text|json|jsonl|sarif] [--deny-warnings]
```

- `check` runs lexical source pre-checks (`src/source_precheck_v1.rs`),
  the same shallow pass a formatter makes: unbalanced delimiters,
  unterminated strings/comments, unused local bindings, and qualified
  references through namespace aliases that were never imported
  (including grouped `import class (a, b), type (d, e), module() from
  [pkg] './xyz';` forms with `()` or `[]` groups, kind-inside groups,
  aliases, `namespace`/`ns`, `import pkg`, and direct brace trees,
  following `atto-spec/language/static-imports-v2.md`). These are
  pre-checks, **not** borrow proofs.
- `verify-mir` runs the deep canonical verification
  (`conformance_v1::verdict_for_mir`) over one `atto-borrow-mir-v1`
  function.
- Output formats: `text` (default), `json`, `jsonl`, and `sarif`
  (SARIF 2.1.0 for GitHub Actions annotations). Exit status: `0`
  clean, `1` findings, `2` usage or input error. Input is bounded
  (1 MiB source, 16 MiB MIR) and the crate stays dependency-free.
- A ready-to-use workflow hook lives in
  `.github/workflows/borrow-check.yml`; example inputs are in
  `examples/clean.atto` and `examples/warnings.atto`.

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
