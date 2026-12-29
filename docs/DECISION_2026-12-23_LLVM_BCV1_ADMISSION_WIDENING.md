# Decision 2026-12-23: LLVM BCV1 admission widening — bounded first slice

## Baseline (re-verified 2026-12-23 against `atto-source.llvm` `3c40602b`,
prebuilt `oreslang-llvmc` from `c8340e6f`)

Compile-only survey of all 40 BCV1 rows (`atto-platform-conformance`
`contracts/borrow-checker-v1.tsv`): 1/20 PASS rows compile (BCV1-001),
19/20 PASS rows rejected by subset/parse diagnostics, 0/20 REJECT rows
carry a registry-conforming code, 1 REJECT row wrongly accepted
(BCV1-020 `mut-binding`). Unchanged since the 2026-12-23 survey in
`docs/L2_LLVM_BCV1_SURVEY_2026-12-23.md`. No row is promoted.

## Root cause

The LLVM frontend parses `define class`, `new X()`, `borrow!`, `take!`
and `share!`, but its scalar type pass
(`src/main/cpp/oreslang/frontend/Parser.cpp`, `check_inferred_scalar_shape`,
~line 12962) refuses any inferred nominal/aggregate/borrow handle:
"native inferred scalar cannot reinterpret a nominal/aggregate/borrow
handle". The BCV1 fixtures bind nominals without a type annotation
(`val m = new Meter()`), so they never reach `OwnershipChecker`. An
explicit annotation (`val Meter m = new Meter()`) compiles today —
the gate is inference, not nominal lowering itself.

## Decision: bounded first slice (not a full nominal-class feature)

1. Infer `class_name` from a `new X()` initializer on unannotated
   bindings (Parser.cpp inferred-binding path, ~line 6825), instead of
   leaving the binding scalar-inferred.
2. Allow `Borrow`/`BorrowMut` and class-local `Variable` references in
   the scalar pass when the target local's `class_name` is known.
3. Only then wire `OwnershipChecker` diagnostics through the
   registry-family mapping (`E_BORROW`, `E_MOVED`, `E_SHARED_MUTATION`,
   `E_DROPPED`, `E_LOAN_SUSPEND`, `E_ACTOR_LOAN_ESCAPE`, …) so REJECT
   rows can carry conforming codes.
4. Promotion still requires the exact-source runner
   `atto-platform-conformance/bin/run_borrow_checker_matrix.rs` with
   guest execution (`RETURNS_42`), not compile-only evidence.

Out of scope for the first slice: `freeze!`/`weak!`/`pin!`/`drop!`
macro expansion, actor fixtures, and the four non-ownership oracles
(`E_BINDING`, `E_HANDLE`, `E_POINTER_SYNTAX`, `E_CRITICAL_READ_WRITE`)
which belong to a separate type/syntax track (see
`docs/L2_LLVM_BCV1_SURVEY_2026-12-23.md` tagging scope).

## Guard

`tests/conformance_v1.rs` pins that every ownership-only BCV1 REJECT
oracle maps to at least one canonical registry code via
`code_conforms`, so once the LLVM gate widens, promotion is
mechanically checkable rather than ad hoc. No BCV1 row is promoted by
this decision.
