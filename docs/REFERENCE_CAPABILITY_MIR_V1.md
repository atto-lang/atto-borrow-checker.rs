# Reference capability typed-MIR verifier v1

**Status: experimental host Rust model / NOT compiler authority.** This is an additive first implementation slice for the reference-capability proposal. It does not modify or widen canonical V0 ownership semantics.

## Implemented slice

The reference capability MIR module defines six typed-MIR states:

- Iso: unique mutable owner; transferable only by consuming TransferIso.
- Val: created by consuming Iso or Trn through Freeze; immutable handles can be shared across actors/domains.
- Ref: mutable only in its owner actor and memory domain.
- Box: scoped read-only view, always actor/domain-local; an active Box view conservatively blocks mutation, movement and freezing.
- Trn: unique mutable transition owner; can freeze to Val.
- Tag: actor/domain-local identity-only view; cannot dereference. Remote identity needs a separate protocol.

The checker validates instruction inventory, effect categories, unique handle identities, actor/domain checks, reachable CFG structure and exact state equality at joins and backedges. Cross-actor or cross-domain View is classified as an actor-boundary effect but rejected. Local views are ownership effects.

After every MIR operation it independently recomputes internal state invariants: each allocation has exactly one owning handle, mutable/frozen capability shapes agree with the allocation state, all handles refer to live allocations, and the counted Box views equal the actual Box-handle census. The recomputation is bounded by a cumulative 2,000,000 state-fact work budget. CFG fan-out state cloning/comparison is separately bounded at 1,000,000 state-fact units. Both ceilings fail closed. It admits only loops with exact invariant entry states, including the history of issued handles, rejects divergent joins/backedges, and requires a reachable return. Each reachable block executes abstractly once; comparing every incoming edge against its retained entry state establishes preservation by induction on finite path length. This does not prove termination, general cyclic ownership, or physical cleanup.

## Boundaries

1. Box is modeled as a scoped read loan that prevents writes while live. This is a safe conservative Atto subset, not exact Pony viewpoint-adaptation equivalence.
2. Tag grants identity comparison only. It grants no dereference or payload serialization authority.
3. Val is not initialized directly; it results from Freeze. This verifier does not prove reachable-graph completeness or transitive immutability. A compiler adapter must authenticate those facts independently.
4. TransferIso models a static authority transfer point. It does not implement mailbox admission, physical zero-copy transfer or rollback.
5. READ_LEASE / WRITE_LEASE, closure capture graph proof, FFI, exceptions, cancellation, pinned frames and remote leases are outside this first slice.
6. Producer metadata and the expected instruction-ID census are self-consistency checks, not source/compiler authentication.
7. Proof output reports live owning handles for backend cleanup; it does not certify a destructor/drop plan.

## Follow-up gates

- Add a source-to-typed-MIR capability census in the native Rust compiler.
- Compare every capability transition against independently enumerated typed MIR; reject missing, duplicate and extra events.
- Integrate exact-state loop checks with cyclic_v1; add a sound independently checked abstract domain for divergent joins and loop-local allocation/cleanup.
- Add graph-completeness witnesses tied to source places, closure captures, type layouts and FFI boundaries.
- Implement runtime leases, cancellation-safe quiescence and generation fencing separately.
- Add compiled .atto positive/negative fixtures; Rust unit tests are not guest evidence.
- Reconcile with the canonical capability spec and the active strict/dual MIR verifier work before release integration.

Run fmt, Clippy, locked debug tests and locked release tests on the exact source head. A zero-step/no-runner job is NOT_EXECUTED.

## Abstract preservation lemma

`formal/ReferenceCapabilityLoop.smt2` encodes a small abstract owner,
actor/domain, kind, Box count and issued-history summary. Equality of the
entire abstract state preserves validity and composes over two CFG edges.
Induction on finite path length extends the equality lemma to any number
of iterations, conditional on every real edge establishing the invariant.
The local-view predicate independently requires matching actor and domain.
The three SAT controls omit history, edge equality, or domain admission.

Local Z3 4.13.3.0 executed the five UNSAT checks and three SAT controls.
The exact model Git blob is 3a758d6ed83753d034ea1503b5e67a7ef5ddf09c.
This is an abstract lemma, not a machine-checked correspondence between
the Rust verifier, real typed MIR, graph extraction or generated guest code.

## Graph-model differential qualification

The existing runtime_capabilities_v1 module owns physical host graph freeze,
copy and weak/pin models. Its regression suite now includes a differential
check of every directed three-node topology (512), every subset of marked
unsafe nodes (8), and four unsafe-node classes (16,384 cases). A separate
Floyd-Warshall reachability oracle determines disconnected cases, and every
rejected freeze must return the original owner. These are authored Rust
tests, not executed receipts until the exact-head runner executes them.
The checker still cannot authenticate a compiler's omitted graph edges or
external aliases; production source extraction remains an independent gate.
