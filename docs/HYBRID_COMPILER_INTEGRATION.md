# Compiler integration

**Rule: every compiler does its own complete borrow checking in its own passes.** The Rust checker in this repository is a reference that runs on its own, for debugging, conformance runs, CI and MCP tools. A compiler must not call, link or embed it, send functions to it, or skip a check because it exists.

An earlier draft of this document let a compiler hand complex functions to a shared verifier through FFI or a worker process. That design is withdrawn. A compiler that cannot decide a function rejects it with its own diagnostic.

## Where each checker lives

- Java/GraalVM: Java `OwnershipChecker` and typed IR construction.
- .NET NativeAOT: C# type, CFG and CIL passes.
- LLVM: C++ semantic resolution, CFG and IR generation.
- Wasm: its source frontend, not only the JavaScript actor-arena runtime.
- Cranelift: Rust typed frontend and CLIF pipeline. Sharing a language with this repository does not change the rule.
- Forge and other `atto-source.*` repositories follow the same rule.

## Inside a compiler

1. Resolve a typed owner or place ID and the Copy, Send and Share facts during ordinary type checking.
2. Update ownership and loan state while building the typed MIR and CFG in the same pass. Cache by function IR fingerprint, rule-set version and type-fact digest.
3. Decide every function locally. Reject what cannot be proved.

Avoid re-parsing, serializing syntax trees on the hot path, and repeating the analysis of unchanged functions.

## Comparing a compiler with the reference

This happens in conformance runs, outside compilation.

1. The compiler exports its typed MIR and its own verdicts, in the format of [WIRE_FORMAT_V1.md](WIRE_FORMAT_V1.md).
2. `atto-borrow-conform cross-check` verifies each function again and classifies every difference.
3. Diagnostic categories and cleanup plans must match before a backend claims parity for a feature. Running guest programs is separate evidence.

### When they disagree

Treat the program as unsafe until the difference is explained, keep the source and IR as fixtures, and fix whichever side breaks the spec. The reference is not automatically right: atto-spec decides. A difference never makes a compiler accept a program that it rejected. Check the source-to-MIR lowering and nominal traits separately, and never let user code construct trusted Copy or Send facts or ownership MIR.

## Required next MIR features

V0 is intentionally **acyclic, ownership-root based and conservative**. Extend to versioned MIR V1 with:
- SSA/block parameter edge-specific ownership transfers and sound fixed-point loops.
- Lexical/field-sensitive place projections and disjointness proofs.
- Early returns, raise/throw/panic, catch/finally/defer/recover, and exactly-once cleanup.
- Authenticated actor and tenant domain generations, recursive Task captures, cancellation and hot-load invalidation.
- Pinned continuation loans that can cross await/select only with proven lifetimes, actor authority, stable allocation and correct resurrection/teardown fences.
- Foreign-function and ABI effect summaries, mutable state critical-read/critical-write gates, and resource/analysis budgets.
- Distinguish Sendable (actor transport) from Serializable (network encoding). No automatic transitive Copy from Send.
- Stable diagnostics, source spans and ownership proof receipts.

The present V0 `Traits` values are supplied by trusted compiler adapters but **are not themselves cryptographically authenticated proofs**. Direct consumers of `verify()` must not treat untrusted trait flags as proof. The V0 verifier reports only bounded source-free CFG checks.

## Relation to existing work

Keep `oreslang-static-analysis.rs` as the broader effect, real-time and static analysis package; reuse verified CFG components where practical rather than maintaining two authoritative CFG semantics. Coordinate with Java #2687/#2689/#2691, LLVM #1598/#1610/#1615/#1627, .NET #418/#429, Wasm #444, Cranelift #97 and platform-conformance #646.

## Evidence and merge gates

`cargo test --all-targets`, `cargo clippy --all-targets`, and `cargo fmt --check` on an admitted exact-head runner; link SHA, step, artifact and logs. Run independent in-pass vs canonical semantic positives/negatives and executed .atto guest tests on every backend. This candidate is **NOT_EXECUTED / NOT_CERTIFIED** until those jobs execute. Source-authored tests and zero-step GitHub Actions do not count.
