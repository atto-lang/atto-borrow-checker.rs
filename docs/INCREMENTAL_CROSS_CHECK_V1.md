# Incremental L3 cross-check (verdict_cache_v1)

Design goal: compiling Atto should be faster than compiling Rust, which means
a one-function edit must not re-verify a whole namespace or package. The
master checker supports that with a content-addressed, per-function verdict
cache:

```
atto-borrow-conform cross-check report.jsonl --cache-dir .atto-cache/borrow
```

## Key

`sha256(domain ‖ checker identity ‖ engine mode ‖ canonical MIR ‖ unsupported tags)`

* **Checker identity** is the SHA-256 of the running `atto-borrow-conform`
  binary, so any change to the checker or its engines invalidates every entry.
  You don't need to bump a version, and there is no chance of a stale verdict
  from an old checker.
* **Canonical MIR**: provenance values (`compilerGitSha`, `sourceSha256`,
  `sourceUnitId`, `functionId`) are normalized to placeholders. `verify_mir`
  checks only their *shape*, so the verdict does not depend on their values.
  When another function in the same file changes, `sourceSha256` changes but
  this function's key does not. Records with malformed provenance are never
  cached, so an envelope rejection can't be masked.
* MIR V1 is intraprocedural. The producer lowers each call against the
  callee's **signature**. A signature change therefore changes the caller's
  MIR and key, while a callee **body** change does not. That gives the
  namespace/package early cutoff.

## Soundness

A hit returns exactly the outcome (verdict code, deciding engine, canonical
JSON, zero-GC memory plan) that a fresh run computes for byte-identical key
material. Each entry is self-describing (schema plus key). Anything
undecodable or mismatched counts as a miss and gets rewritten. Writes go
through a temp file and a rename. There are no mtime heuristics.
`tests/verdict_cache_v1.rs` pins these properties, including that cached and
uncached CLI runs print identical record lines.

The summary line gains
`"cache":{"hits","misses","uncacheable","sources","sourcesReverified"}`.

## Measured (2026-12-25)

Java exporter corpus (933 `.atto` files, 1,535 records, 541 exported):
uncached ≈ 0.07 s and warm ≈ 0.07 s, with 541/541 hits and identical records.
Today's exported functions are small, so verifying one costs about as much
as reading its entry. The cache pays off on large CFGs (cyclic_v1 fixpoints)
and very large reports.

The bigger incremental win is in the **producers**. A backend should skip
re-lowering and re-exporting unchanged functions. It can do that by keying its
own per-function export on (function body hash, callee signature hashes,
exporter version) and feeding the cached MIR back through this cache.
rs `src/incremental.rs` currently keys whole link sets, so a per-declaration
cutoff there is the next step.
