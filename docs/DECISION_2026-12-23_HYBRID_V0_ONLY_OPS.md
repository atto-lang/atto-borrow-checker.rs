# Decision 2026-12-23: hybrid_v1 lowers 15 of 38 ops; the other 23 stay fail-closed

## Context

Phase 2 item 12 audited `hybrid_v1`/`cyclic_v1` coverage against the LLVM
L1 adapter's known differences (`atto-source.llvm`
`contracts/borrow-conformance/*.llvm-known.tsv`, vendored at
`atto-borrow-checker.rs` `fe62fd88`).

## Findings

- The LLVM L1 adapter's 8 known differs (v1: C16, C18, C19; hybrid: H04,
  H05, H06, H13, H15) are all `OwnershipCfg.hpp` model limits, not
  hybrid/cyclic bugs: no MAY-loan state at joins (H04–H06, H13), per-path
  rather than global owner-definition uniqueness (C16), and SSA-like
  initialize-once places (H15, stricter than canonical). The hybrid
  already decides every one of these canonically (H01/H10 agree with the
  powerset/fixed-point verdicts). Fixing them in LLVM would require
  reimplementing canonical rules inside the L1 adapter, which L1 forbids.
  **Decision: record as unfixable model limits; no hybrid change.**
- `hybrid_v1` lowers exactly 15 of the 38 `Op` variants. The other 23
  (`CopyThrough`, `DeepCopy`, `Freeze`, `PinStorage`, `RelocateStorage`,
  `CreateWeak`, `ProbeWeak`, `TaskCaptureCopy`, `ActorHopBorrow`,
  `ActorSendPrepare`/`Commit`/`Abort`/`CommitOwned`/`AbortOwned`,
  `ActorSendCopy`, `PublishFrozen`, `PromoteGuarded`, and the six
  `Critical*` ops) have no `cyclic_v1` counterpart. Extending
  `cyclic_v1` to them would require new proof-carrying state (graph
  completeness, generation fences, ticket settlement, critical-section
  scopes) that the MAY/MUST place model does not represent.

## Decision

- Keep `hybrid_v1::check` returning `None` for all 23 unlowered ops, in
  straight-line and divergent-join shapes alike. The caller keeps V0's
  model-limit verdict (`OUT_OF_SCOPE`); no guessed verdict is ever
  produced. Pinned by `tests/hybrid_v1.rs`
  (`v0_only_ops_are_not_lowered_fail_closed`,
  `v0_only_ops_fail_closed_in_divergent_joins_too`), with an exhaustiveness
  count guard (23) so a new `Op` variant cannot slip through unpinned.
- Do not extend `cyclic_v1` for these ops in this phase. Any future
  lowering must first add a `cyclic_v1` counterpart with its own
  differential corpus, then remove the op from the pin list.
- The LLVM L1 known-differences TSVs remain the authoritative record of
  the 8 engine limits; this decision does not promote or demote any
  corpus case.
