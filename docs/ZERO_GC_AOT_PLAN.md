# Zero-GC, fully AOT compilation from the master borrow checker

**Goal.** Every AttoLang backend compiles ahead of time, and frees memory at
statically known points, without a tracing garbage collector. The master
borrow checker supplies the proof. A function whose ownership graph is
canonically accepted gets a **drop plan**, which says exactly where each heap
owner is released. A backend that executes that plan needs no GC for that
function.

The plan is computed by `src/drop_plan_v1.rs` and reported by
`atto-borrow-conform` (`verify-mir`, and per record in `cross-check`).

## The plan

The plan is computed by a MAY/MUST ownership dataflow over the whole CFG,
including branches and loops. V0's older `cleanup_by_exit` proposal only
covers straight-line code. Release rules:

- At every exit, owners that are **MUST-owned** are dropped unconditionally,
  in reverse introduction order.
- Owners that are **MAY-owned but not MUST-owned** get a one-bit runtime drop
  flag and a guarded drop. This is exactly Rust's MIR drop elaboration, so no
  GC is involved.
- **Copy owners** hold no heap storage and are never dropped.
- Ownership **transferred** to a task, an actor mailbox (`ActorSendMove`, or
  a committed `ActorSendPrepare`) or a shared region is released by the
  receiver's own plan. An aborted send returns the owner to the sender's plan.
- **Loop-local owners** are released before each back-edge by the exporter.
  The hybrid verdict requires this, so loops add no flags.

Each function is classified as one of:

| `memory.strategy` | Meaning | Runtime support needed |
|---|---|---|
| `STATIC` | every drop at a fixed point | none |
| `STATIC_WITH_FLAGS` | as `STATIC`, plus guarded drops | one bit per flagged owner (stack/frame) |
| `REGION_MANAGED` | creates frozen (`PublishFrozen`), guarded (`PromoteGuarded`) or weak shared regions | deterministic region/refcount reclamation, not a tracing GC |
| no plan | canonically rejected, or not exported | the backend must fail closed (no codegen) or fall back explicitly |

Guarded drops also occur inside a function body. The canonical op
`DropIfOwned { owner }` releases an owner only on paths where it is still
owned, and leaves it definitely not owned. The typical case is a loop-local
that the body consumed on some paths only: the next iteration must
re-initialize it, so it has to be released exactly at the loop-scope end. When
the owner is only MAY-owned there, the plan adds it to `flaggedOwners`, so
the function is `STATIC_WITH_FLAGS` (one bit, still zero-GC). A partially
moved root, a live loan or a never-introduced owner fails closed.

**Trust boundary.** The plan is only as complete as the exported graph. A
backend can rely on it for zero-GC codegen only when its export is complete
for the function: no `mirUnavailable`, and an independent instruction census
(see `docs/BORROW_MIR_V1.md`). A hybrid-accepted graph's plan comes from this
module; V0's `Proof` has no cleanup plan for joins and loops.

`tests/drop_plan_v1.rs` cross-checks the two independent implementations. On
every V0-accepted graph in the L1 corpus, this plan's exit drops must equal
V0's own `cleanup_by_exit`, minus Copy owners, in the same order. Every
accepted case in both corpora must yield a plan.

## First measurement (atto-source.rs main, 2026-11-28)

The rs exporter (`attoc --borrow-report`) was run over all
`tests/fixtures/{pass,fail}`, then
`atto-borrow-conform cross-check --engine hybrid`:

- **397 of 397 canonically accepted functions are `STATIC`.** That's zero
  flags, zero regions and zero GC.
- The remaining work is coverage, not memory semantics. Of the not-exported
  functions, 309 are class/actor bodies, `match`, reassignment or method calls
  (see atto-source.rs `docs/BORROW_L3_EXPORT.md`).

## Backend roadmap

Every backend computes its drop plan in its own passes. `drop_plan_v1` is the reference that conformance runs compare it with; it is never linked into a compiler or used for code generation. "Plan" in this table means the backend's own.

These are the target behaviours. Each line is a separate, executed
deliverable before any backend is called zero-GC.

| Backend | AOT path | How the plan becomes zero-GC code | First step |
|---|---|---|---|
| **rs / Wasm** (atto-source.rs) | native or wasm32 compiler emitting Wasm guests | linear-memory allocator; emit `free` at plan drops, flag bytes in the frame | emit drops from the plan for exported functions; assert no guest allocation survives exit in tests |
| **Cranelift** | Rust frontend to CLIF | same plan, native frees | compute the drop plan in its own passes; compare it with `drop_plan_v1` in conformance runs |
| **LLVM** | native | `OwnershipCfg` + plan, giving `free` / arena-release calls; spec ch.04 already targets zero tracing GC on admitted paths | L3 export from the LLVM lowering; compare its `OwnershipDropPlan.hpp` with this plan (L1 adapter exists) |
| **.NET** | NativeAOT | arena / `NativeMemory` for plan-owned objects; managed GC only for values with no plan | L3 exporter; route `STATIC` functions to arena allocation |
| **Java** | GraalVM Native Image | off-heap arenas (per-actor 32-bit arenas exist) for plan-owned values; per spec ch.04, managed wrappers may remain | registry codes are done (java #1745); next the L3 exporter, then arena placement for `STATIC` functions |
| **Forge, JS, HDL** | — | same contract | L1 adapter / L3 export first |

Rules for every backend:

- **No silent fallback.** A function without a plan must not be quietly
  compiled onto a GC heap and reported as zero-GC. Report it, as the
  strategy table above requires.
- **`REGION_MANAGED` regions** use deterministic reclamation (region retire or
  refcount at generation fences). Actor retirement drops its arena once, after
  outstanding loans retire (spec ch.04 and ch.22).
- **A plan is evidence about the graph, not the binary.** Zero-GC claims need
  executed guests with allocator accounting (allocation equals free at exit),
  recorded per backend under the evidence labels in `CONFORMANCE_PLAN.md`.
