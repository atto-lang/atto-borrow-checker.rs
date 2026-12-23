# L2 survey: atto-source.llvm vs. BCV1 (2026-12-23)

Compile-only survey of all 40 BCV1 rows against the prebuilt
`oreslang-llvmc` at `atto-source.llvm` `c8340e6f4077995cf0a7e1933d84518c77d48c81`
(fixtures from `atto-platform-conformance` `contracts/borrow-checker-v1.tsv`).
No guest was linked or executed, so a PASS row that compiles is **not**
`RETURNS_42` evidence and no row is promoted. A REJECT row counts as
conforming only if its diagnostic carries the expected oracle code, or a
canonical registry code whose family list includes it
(`src/conformance_v1.rs` `REGISTRY`).

## Result

| Class | Count | Rows |
|---|---|---|
| PASS row compiles (guest not executed) | 1 | BCV1-001 |
| PASS row rejected (subset/parse diagnostic) | 19 | BCV1-003, 005, 007, 009, 011, 013, 015, 017, 019, 021, 023, 025, 027, 029, 031, 033, 035, 037, 039 |
| REJECT row rejected, conforming code | 0 | — |
| REJECT row rejected, non-conforming diagnostic | 19 | BCV1-002 (`E_IMMUTABLE_REBIND`, expected `E_BINDING`), 004, 006, 008, 010, 012, 014, 016, 018, 022, 024, 026, 028, 030, 032, 034, 036, 038, 040 |
| REJECT row wrongly accepted | 1 | BCV1-020 (`mut-binding` fail fixture compiles) |

Representative non-conforming rejections: parse errors
(`expected non-keyword identifier at byte 240`), subset diagnostics
(`native inferred scalar cannot reinterpret a nominal/aggregate/borrow
handle`, `E_MACRO_EXPANDER_REQUIRED` for `freeze!`/`weak!`/`pin!`/`drop!`
macros, `actor requires at least one scalar field`, `native actor
receive/private abstract slots unsupported`). None is an ownership
diagnostic from `OwnershipCfg`.

## Conclusion

LLVM has no L2-promotable BCV1 row today: 19/20 PASS rows are outside
its admitted subset, and 0/20 REJECT rows carry a registry-conforming
code. The exact-source runner
`atto-platform-conformance/bin/run_borrow_checker_matrix.rs` remains
the promotion gate; this survey is compile-only evidence only.

## Tagging scope (checked 2026-12-23)

Diagnostic tagging is limited to ownership diagnostics. The registry
is ownership-only by design: `tests/conformance_v1.rs`
(`bcv1_source_oracle_families_are_all_registered`) documents that
`E_BINDING`, `E_HANDLE`, `E_POINTER_SYNTAX` and
`E_CRITICAL_READ_WRITE` are checked outside this model (types,
syntax, actor-state guards). BCV1-002's rejection
(`E_IMMUTABLE_REBIND` from `Parser.cpp`, not the ownership checker)
therefore cannot be made registry-conforming by tagging, and adding
it to the registry would contradict that design. Those four rows
need a separate type/syntax conformance track, not L2. The
ownership checker already emits registry-family codes (`E_BORROW`,
`E_MOVED`); the remaining L2 work is widening the admitted subset
so ownership checks are reached at all.
