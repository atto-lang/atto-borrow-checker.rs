# AttoSanitizer and resource analyzer (draft proposal)

Status: **design note; no AttoSanitizer component exists yet.** The sanitizer
name appears in this org only as vendor references (UBSan in
atto-profiler `ABI_LOCAL_VERIFICATION.md`). This note scopes the component and
draws its boundary against the borrow checker, which already owns resource
lifecycle analysis.

## Scope

Four checks, per the roadmap item:

| Check | Source of truth | Today |
| --- | --- | --- |
| Unsafe memory operations | guest unsafe regions, once modeled | nothing sanitizer-shaped exists |
| Leaks | allocation vs release on recorded paths | borrow-checker cleanup ledgers (open PRs #113-#117) model closure statically |
| Resource consumption | runtime accounting | profiler allocation hooks (P0 roadmap) |
| Lifecycle violations | admission/receive/retire events | debugger actor-trace v2 checker in atto-debugger.rs |

## Boundary with atto-borrow-checker.rs

The borrow checker is the **static authority**: it discharges cleanup and loan
obligations against typed MIR (open PRs #111-#117: cleanup lowering
obligations, resource generation identity, differential cleanup-ledger replay
to finite closure). AttoSanitizer is the **dynamic and cross-check authority**:

1. It consumes borrow-checker obligations as expectations, not re-derives them.
2. It runs against executions: a leak is an obligation with no observed
   discharge in a trace, not a failed static proof.
3. Where static and dynamic disagree, the disagreement is the report — the
   sanitizer never overrides the checker silently, and the checker never
   claims what a run observed.

## Boundary with the debugger and profiler

- Event vocabulary (actor lifecycle, CONTROL fencing) comes from the
  actor-trace v2 contract, the same vocabulary the debugger and the proposed
  AttoTracer use; the sanitizer is a third consumer, not a new format.
- Consumption accounting reuses profiler allocation hooks rather than defining
  a second recorder.

## Placement

Candidate home: this repository (resource lifecycle analysis is already its
domain) or a sibling crate. Decision deferred until the first check exists;
what matters now is the consumer contract above.

## Evidence and next steps

First step: a leak check over one fixture — replay a recorded trace, compare
allocation and release events against the static cleanup ledger for the same
exact build, and report unmatched obligations. No "sanitizer-clean" wording
until every check has an executed fixture and an explicit unsupported list.