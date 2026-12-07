# Reference capability typed-MIR verifier v1

**Status: experimental host Rust model / NOT compiler authority.** This is an additive first implementation slice for the reference-capability proposal. It does not modify or widen canonical V0 ownership semantics.

## Implemented slice

The reference capability MIR module defines six typed-MIR states:

- Iso: unique mutable owner; transferable only by consuming TransferIso.
- Val: created by consuming Iso or Trn through Freeze; immutable handles can be shared across actors/domains.
- Ref: mutable only in its owner actor and memory domain.
- Box: scoped read-only view, local unless its source is already Val; an active Box view conservatively blocks mutation, movement and freezing.
- Trn: unique mutable transition owner; can freeze to Val.
- Tag: identity-only view; may cross actor/domain boundaries but cannot dereference.

The checker validates instruction inventory, effect categories, unique handle identities, actor/domain checks, acyclic CFG structure and exact state equality at joins. Local views are ownership effects; views crossing an actor or memory-domain boundary are actor-boundary effects.

After every MIR operation it independently recomputes internal state invariants: each allocation has exactly one owning handle, mutable/frozen capability shapes agree with the allocation state, all handles refer to live allocations, and the counted Box views equal the actual Box-handle census. The recomputation is bounded by a cumulative 2,000,000 state-fact work budget. CFG fan-out state cloning/comparison is separately bounded at 1,000,000 state-fact units. Both ceilings fail closed. It rejects cycles and divergent capability joins rather than guessing.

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
- Extend cyclic_v1 or a separate fixed-point model to prove capability preservation across loops and divergent joins.
- Add graph-completeness witnesses tied to source places, closure captures, type layouts and FFI boundaries.
- Implement runtime leases, cancellation-safe quiescence and generation fencing separately.
- Add compiled .atto positive/negative fixtures; Rust unit tests are not guest evidence.
- Reconcile with the canonical capability spec and the active strict/dual MIR verifier work before release integration.

Run fmt, Clippy, locked debug tests and locked release tests on the exact source head. A zero-step/no-runner job is NOT_EXECUTED.
