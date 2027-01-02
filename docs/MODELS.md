# Modules of the library

Every module of `src/lib.rs`, in two groups. `tests/module_list.rs` fails when one is missing here.

## Used by the tools

`atto-borrow-check` and `atto-borrow-conform` run these. Their verdicts are the ones that compilers are compared with.

| Module | What it does | More |
| --- | --- | --- |
| `lib.rs` itself | The main engine: moves, loans, suspension, actor sends and cleanup order in a graph without loops | [boundaries for actors](ACTOR_SHARED_OWNERSHIP_BOUNDARIES_V1.md) |
| `cyclic_v1` | The engine for loops and single fields. It has no cleanup plan | [ARCHITECTURE.md](ARCHITECTURE.md) |
| `index_loan_ranges_v1` | Arithmetic on array ranges, for `cyclic_v1` | |
| `hybrid_v1` | Asks the main engine first, and `cyclic_v1` where that one stops at its limits | [CONFORMANCE_PLAN.md](CONFORMANCE_PLAN.md) |
| `mir_v1` | Checks that a graph lists every operation before an engine sees it | [BORROW_MIR_V1.md](BORROW_MIR_V1.md) |
| `wire_v1` | The JSON format in which compilers export graphs | [WIRE_FORMAT_V1.md](WIRE_FORMAT_V1.md) |
| `conformance_v1` | Compares a compiler's verdicts with the reference; the list of diagnostics | [CONFORMANCE_PLAN.md](CONFORMANCE_PLAN.md) |
| `drop_plan_v1` | Where each object is released | [CONFORMANCE_PLAN.md](CONFORMANCE_PLAN.md) |
| `verdict_cache_v1` | Skips functions that did not change since the last comparison | [INCREMENTAL_CROSS_CHECK_V1.md](INCREMENTAL_CROSS_CHECK_V1.md) |
| `source_precheck_v1` | Reads one `.atto` file: delimiters, unused bindings, missing imports | [CLI_V1.md](CLI_V1.md) |
| `source_ownership_v1` | The ownership rules that one file is enough to decide | [CLI_V1.md](CLI_V1.md) |
| `ownership_programs_v1` | The shared programs, spelled for each compiler | [README](../conformance/ownership-programs-v1/README.md) |
| `random_ownership_v1` | Random programs with a known verdict | [README](../conformance/ownership-programs-v1/README.md) |
| `actor_source_cfg_v1`, `actor_source_mir_v0` | Read by the small program `verify_actor_state_mir` | |
| `atto_compiler_cfg_bridge_v1`, `polonius_facts_v1`, `polonius_ssa_v1` | Read by the small program `atto-cfg-ssa-check`. Experimental: they explain loans, and never decide a verdict | [bridge](ATTO_COMPILER_CFG_SSA_BRIDGE_V1.md), [loan facts](POLONIUS_LOAN_FACTS_V1.md) |

## Models only

These have tests, and no tool or compiler uses them. Each is a small executable description of a rule. A passing model says nothing about a compiler or a running program.

| Module | What it describes | More |
| --- | --- | --- |
| `ownership_bang_v1` | `copy!`, `take!`, `borrow!` and `share!` as steps of the main engine | [OWNERSHIP_BANG_MASTER_V1.md](OWNERSHIP_BANG_MASTER_V1.md) |
| `reference_capability_mir_v1` | The Pony capabilities `iso`, `val`, `ref`, `box`, `trn` and `tag` | [REFERENCE_CAPABILITY_MIR_V1.md](REFERENCE_CAPABILITY_MIR_V1.md) |
| `runtime_capabilities_v1` | Frozen graphs, weak references and pinned buffers | [CAPABILITY_OPERATIONS_V1.md](CAPABILITY_OPERATIONS_V1.md) |
| `lifetime_v1` | Named lifetimes | |
| `checked_handle_v1`, `checked_handle_cfg` | `ref!`, `deref!` and `unref!`, step by step and over all paths | |
| `copy_graph_v1`, `graph_copy_runtime_v1` | `copy!` of a graph of objects | [COPY_GRAPH_AOT_V1.md](COPY_GRAPH_AOT_V1.md) |
| `typestate_v1`, `actor_protocol_v1`, `session_v1` | Protocols: what an object or an actor may do next | |
| `channel_send_v1` | Who owns an object while it is being sent through a channel | |
| `mailman_delivery_v1`, `mailman_compiler_bound_v1`, `mailman_runtime_authority_v1` | The same for delivery to an actor | |
| `actor_upgrade_v1` | What a hot upgrade of an actor must prove | [ACTOR_HOT_UPGRADE_V1.md](ACTOR_HOT_UPGRADE_V1.md) |
| `actor_ref32_v1`, `actor_arena_ref32_v1`, `actor_ref32_guarded_v1`, `actor_stack_arena_v1` | 32-bit references inside the memory of one actor | [composition](ACTOR_REF32_GUARDED_COMPOSITION_V1.md) |
| `actor_state_guard_v1`, `actor_state_runtime_v1`, `actor_critical_ref32_v1`, `actor_critical_guarded_model_v1` | Reading and writing the state of an actor | [guard](ACTOR_STATE_GUARD_V1.md), [runtime](ACTOR_STATE_RUNTIME_V1.md) |
| `dynamic_cleanup_v1`, `cleanup_inventory_v1`, `task_cancel_unwind_v1` | Cleanup in an order known only at run time, and when a task is cancelled | |
| `mir_lifetime_census_v1`, `mir_loan_census_v1` | Comparing two lists of the same events | |
| `master_dual_v1`, `master_evidence_v1` | Asking both engines, and trusting only evidence from outside the compiler | [ATTESTED_MASTER_DUAL_V1.md](ATTESTED_MASTER_DUAL_V1.md) |
| `debug_metadata_v1` | Facts about ownership for a debugger | |
