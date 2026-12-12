# Hot swap, hot upgrade and hot loading of actors (`actor_upgrade_v1`)

The master checker's two obligations from
[whitepaper 69, "Rapid Deployment Through Hot-Swappable Actors"](https://atto-lang.github.io/whitepapers/69-rapid-actor-deployment.html):
the ownership seam (§4) and the generation-fenced handover (§7, §10).

The model applies to all three terms:

- **Hot loading:** staging a new artifact next to the running one.
- **Hot swap:** routing traffic to it, as a canary or a full cutover.
- **Hot upgrade:** a swap that also hands over durable state.

These are host models with explicit bounds. They do not prove that a
backend's loader, router or storage fence implements the protocol.

## 1. Ownership contracts across a replaceable seam

A hot-loaded actor version shares an address space with callers built from
other source revisions. Each message type gets an ownership signature
([`ActorContract`]): every payload has a mode and a layout fingerprint, and
the reply is described the same way.

| Mode | Who frees it |
|---|---|
| `Copy` | each side frees its own independent value |
| `Move` | the receiver; requires `Send` |
| `Share` | the runtime's frozen region |
| `Borrow` | never valid across a replaceable seam |

`check_compatible(caller, callee)` is directional. `check_upgrade(old, new)`
requires both directions, because during a canary old and new coexist, and
rollback must stay possible.

| Code | Meaning |
|---|---|
| `E_UPGRADE_OWNERSHIP_MISMATCH` | Mode differs. Move→Copy leaks the transfer; Copy→Move double-frees. In a zero-GC runtime nothing reclaims either. |
| `E_UPGRADE_LAYOUT_MISMATCH` | Same mode, different representation. Serialize or adapt instead. |
| `E_UPGRADE_BORROW_ACROSS_SEAM` | A caller-local loan crossing a replaceable boundary. |
| `E_UPGRADE_SEND_REQUIRED` | A moved payload without transitive `Send`. |
| `E_UPGRADE_REPLY_MISMATCH` | The reply's ownership or presence differs. |
| `E_UPGRADE_ARITY` / `E_UPGRADE_MESSAGE_MISSING` | Protocol shape. Additive messages are fine for old callers. |
| `E_UPGRADE_ROLLBACK_MESSAGE_MISSING` | An additive message breaks rollback while new callers exist. |
| `E_UPGRADE_CONTROL_VERSION` | No common supervisor control-plane version. |
| `E_UPGRADE_STATE_SCHEMA` / `E_UPGRADE_ROLLBACK_STATE_SCHEMA` | The new version can't read the old state, or (for rollback) the old version can't read the new state. Use expand/contract migrations. |

Structural agreement is necessary but not sufficient, as §4 of the paper
says: units, rounding and behavioural fixtures remain separate obligations.

## 2. Generation-fenced handover model

`check_handover(protocol, bounds)` does an exhaustive breadth-first
exploration of every reachable world. The defaults are 3 generations, at
most 2 in-flight messages per generation, and up to 4 fencing tokens, which
covers canary, cutover, revert and re-cutover.

The actions are:

- `Stage`;
- `Activate`, which issues a fresh fencing token;
- `Route`, which advances the routing epoch;
- `Admit` and `Complete`;
- `Commit`, a durable write by an in-flight turn;
- `Quiesce`;
- `Revert`, a new activation with a fresh token, never time travel;
- `Retire`, which reclaims the artifact.

These are the whitepaper's safety invariants, checked in every world:

| Invariant | Statement |
|---|---|
| `I1_SINGLE_WRITER_GENERATION` | no write commits with a stale generation's token |
| `I2_ROUTE_TO_LIVE_GENERATION` | routing only ever targets an active generation |
| `I3_NO_RECLAIM_WHILE_REFERENCED` | no in-flight work on a retired (reclaimed) generation |
| `I4_ROLLBACK_TO_RETAINED` | no live generation runs reclaimed code |

`Protocol::Fenced` satisfies all four over the whole bounded state space;
the test asserts more than 1,000 states are explored. Each deliberately
broken variant yields a shortest counterexample:

| Variant | Violates | Shortest trace |
|---|---|---|
| `NoWriteFence` | I1 | `Admit, Stage(1), Activate(1), Commit(0)`, the classic stale writer |
| `RouteToUnready` | I2 | routing to a merely staged generation |
| `RetireWithoutDrain` | I3 | retiring while a turn is still in flight |
| `RevertToRetired` | I4 | reactivating an unloaded artifact |

## How this connects to zero-GC

The drop plan (`drop_plan_v1`, [ZERO_GC_AOT_PLAN.md](ZERO_GC_AOT_PLAN.md))
proves who frees what *inside* one version. The ownership contract here proves
that the same accounting still holds *across* a version boundary. Together
they let a runtime hot-swap AOT-compiled actors without a tracing GC to
absorb mismatched ownership. I3 and I4 are the code-reclamation half: an
artifact's memory is freed only when nothing can still execute it.

## Next steps

- Compilers emit `ActorContract` per actor artifact. It derives from each
  message's parameter ownership, which the L3 exporters already compute.
- The deployment registry runs `check_upgrade` as an admission gate.
- Runtimes implement the fenced protocol with real storage tokens and
  generation-bound references, with executable refinement tests against this
  model.

## 3. Field-level state migration (`plan_state_migration`)

The input is the deploy descriptor's canonical state string, the one
`state_schema_id` hashes. Compilers emit it (llvm #2145):

```
atto.actor.state.v1|<Type>|<idx>:<name>:<type>:<mut|let>|...
```

| Change | Step | Note |
|---|---|---|
| same name, same type | `Carry` (by name; the index may move) | automatic |
| new name | `Initialize` from the new field initializer | automatic |
| removed name | `Drop`; `owned: true` for non-scalars | The migrator runs the drop plan before releasing the old heap (zero-GC). |
| same name, new type | `NeedsHandler` | an explicit handler is required |

**Rollback.** `rollback_automatic` is true only when nothing the old version
wrote was dropped or retyped. After a migration the runtime keeps no copy of
the old heap, so in every other case rollback needs a reverse handler; the
runtime reports this as `RollbackUnavailable`. These rules were agreed with
the native heap migrator (llvm #2146, `atto_actor_heap_migrate_v1`), which
also refuses to migrate while any loan or temporary is live. That refusal is
the runtime counterpart of I3 and of "no borrows across the seam".

## 4. Correct-by-construction protocols (`session_v1`)

This section is inspired by [Par](https://github.com/faiface/par-lang) and
Wadler's *Propositions as Sessions*. In Par, linear types enforce session
types, and a tree-shaped communication structure rules out deadlocks.
AttoLang adapts that to actors:

- **Session types.** A conversation is a sequence of `Send`, `Recv`,
  `Choose`, `Offer`, `End` and `Rec`/`Var` steps. Payloads carry their
  ownership `Mode`, so message linearity is the same accounting as the
  zero-GC drop plan.
- **Duality and compatibility.** A client and an actor can talk without
  getting stuck when `client <: dual(actor)`.
- **Hot swap by construction.** `substitutable(new, old)` is Gay–Hole session
  subtyping. The new version may **offer more** branches and **choose fewer**,
  but payload ownership must match exactly. Adding a branch is a safe upgrade;
  rolling back past it is rejected (`E_SESSION_MISSING_OFFER`).
- **Guarded recursion.** Every loop of a long-lived actor protocol must pass
  through a communication step (`E_SESSION_UNGUARDED_RECURSION`).
- **Tree-shaped topology.** `acyclic_topology` rejects cyclic session links
  between actors, because a cycle is the precondition for a circular wait.

Session subtyping is the finer-grained successor to the message-set check in
section 1, for actors whose protocol is declared as a session type.
