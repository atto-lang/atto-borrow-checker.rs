//! Canonical AttoLang borrow checker, **restricted V0**.
//!
//! This module checks a typed ownership-event CFG. It does not parse AttoLang,
//! infer traits from syntax, verify FFI witnesses, or authorize a backend's codegen.
//! The frontend MUST derive owner identities and Copy/Send witnesses independently.
//! This V0 API rejects loops, pin-across-suspension, exceptional exits and
//! divergent cleanup joins. `cyclic_v1` is a separate projection/loop model;
//! it does not silently broaden this API's cleanup or MIR proof contract.
use std::collections::{BTreeMap, BTreeSet};

pub mod actor_arena_ref32_v1;
pub mod actor_critical_guarded_model_v1;
pub mod actor_critical_ref32_v1;
/// Bounded source-derived actor-protocol affine handle and stream-lease CFG oracle.
/// Independent model: no guest runtime or authenticated EOF capability.
pub mod actor_protocol_v1;
pub mod actor_ref32_guarded_v1;
pub mod actor_ref32_v1;
/// Independent bounded source-derived diamond CFG verifier.
pub mod actor_source_cfg_v1;
/// Strict standalone verifier of restricted source-bound actor guard event reports.
pub mod actor_source_mir_v0;
pub mod actor_stack_arena_v1;
pub mod actor_state_guard_v1;
pub mod actor_state_runtime_v1;
pub mod atto_compiler_cfg_bridge_v1;
pub mod checked_handle_cfg;
pub mod checked_handle_v1;
/// Checked layout geometry only; does not authorize dynamic index loans.
pub mod index_loan_ranges_v1;
/// Named lt! a binders and inferred lexical argument-borrow region checks.
/// Separate V1 type model; not a replacement for full MIR lifetime lowering.
pub mod lifetime_v1;
/// Compiler-bound actor transfer proof and shared Mailman admission gate (#35).
pub mod mailman_compiler_bound_v1;
/// Mailman graph-unique transfers and scoped lease admission (#34).
pub mod mailman_delivery_v1;
/// Mailman runtime allocation authority, linear transfer permits and
/// actor-bound receiver sessions (#38, #39). Reference runtime adapter: no
/// production compiler/actor caller yet, hence the narrow dead-code allowance.
#[allow(dead_code)]
pub mod mailman_runtime_authority_v1;
pub mod mir_lifetime_census_v1;
/// Independent typed-MIR loan census (from #40/#41; checks MIR loan facts against the SSA consumer).
pub mod mir_loan_census_v1;
pub mod polonius_facts_v1;
pub mod polonius_ssa_v1;
/// Pony-inspired reference-capability typed-MIR model; host verifier only.
pub mod reference_capability_mir_v1;
/// Real host-side Arc/Weak, immutable graph, and Pin<Box<T>> safety model.
/// Native guest admission still requires independently verified compiler IR.
pub mod runtime_capabilities_v1;
/// Ownership rules that one source file is enough to decide.
pub mod source_ownership_v1;
/// Lexical source pre-checks (unused bindings, missing imports,
/// unbalanced delimiters) for the `atto-borrow-check` CLI.
pub mod source_precheck_v1;
/// Source-only path verifier for checked cancellation/lease cleanup and
/// physical descendant retirement; not a guest scheduler/runtime proof.
pub mod task_cancel_unwind_v1;
/// Finite resource typestate CFG oracle; model-only, not guest certification.
pub mod typestate_v1;

pub type OwnerId = u32;
pub type LoanId = u32;
pub type BlockId = u32;
pub type SharedRegionId = u32;
/// Compiler-local weak-handle identity, never a guest or host pointer.
pub type WeakId = u32;
/// Compiler-local identity of one in-flight mailbox handoff, not a runtime grant.
pub type SendTicketId = u32;
/// Compiler-derived sealed actor-state identity; not a runtime access capability.
pub type ActorStateId = u32;
/// Lexical critical callback identity, unique per typed function.
pub type CriticalScopeId = u32;

const MAX_OWNERS: usize = 64;
const MAX_LOANS: usize = 1024;
const MAX_BLOCKS: usize = 4096;
const MAX_EDGES: usize = 16384;
const MAX_OPERATIONS_PER_BLOCK: usize = 1024;
const MAX_OPERATIONS: usize = 100_000;
// An opt-in verifier trace must be bounded independently of the CFG budgets.
const MAX_SHADOW_EVENTS_V0: usize = 65_536;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Traits {
    /// Must be established by the frontend's nominal/structural type rules.
    pub is_copy: bool,
    /// Moving into a Task requires a separate transitive Send proof.
    pub is_send: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BorrowKind {
    Shared,
    Mutable,
}

/// All OwnerId operands denote canonical alias roots, not arbitrary field IDs.
/// A field projection must be resolved to a root unless disjointness is proven.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Op {
    Init {
        owner: OwnerId,
        traits: Traits,
    },
    Read {
        owner: OwnerId,
    },
    Write {
        owner: OwnerId,
    },
    Borrow {
        owner: OwnerId,
        loan: LoanId,
        kind: BorrowKind,
    },
    /// Access only through a live loan, not through an outstanding owner alias.
    ReadThrough {
        owner: OwnerId,
        loan: LoanId,
    },
    WriteThrough {
        owner: OwnerId,
        loan: LoanId,
    },
    /// Detached Copy snapshot through an existing shared or mutable loan.
    /// It grants no Share/Take authority over the borrowed root.
    CopyThrough {
        owner: OwnerId,
        loan: LoanId,
        into: OwnerId,
        /// An independently derived proof that this copy is a detached value,
        /// not a copy of an address/borrowed capability into a new owner.
        detached_proven: bool,
    },
    EndBorrow {
        loan: LoanId,
    },
    Move {
        from: OwnerId,
        into: OwnerId,
    },
    Copy {
        from: OwnerId,
        into: OwnerId,
    },
    /// Independent deep object-graph clone: unlike Copy, this does not
    /// require the type to be trivially Copy, but requires a separate graph
    /// completeness, alias and allocator witness from trusted lowering.
    DeepCopy {
        from: OwnerId,
        into: OwnerId,
        graph_proven: bool,
    },
    Drop {
        owner: OwnerId,
    },
    /// Drop-if-owned: release the owner on paths where it is still owned and
    /// do nothing where it was already consumed. A backend lowers it to a
    /// one-bit runtime drop flag (STATIC_WITH_FLAGS, still zero-GC). Afterwards
    /// the owner is definitely not owned. The owner must have been introduced.
    DropIfOwned {
        owner: OwnerId,
    },
    /// Consume an exclusive owner into a deeply immutable, distinct owner.
    /// The compiler must independently validate the entire reachable graph.
    Freeze {
        from: OwnerId,
        into: OwnerId,
        deep_proven: bool,
    },
    /// Pin pointee storage, NOT the owner handle or its CPU thread.
    PinStorage {
        owner: OwnerId,
        stable_address_proven: bool,
    },
    /// Relocation is distinct from moving a pointer-like owning handle.
    RelocateStorage {
        owner: OwnerId,
    },
    /// Make a non-owning generation-fenced handle to an already frozen region.
    CreateWeak {
        region: SharedRegionId,
        weak: WeakId,
        generation_fenced: bool,
    },
    /// Nullable observation only: does not manufacture a strong owner.
    ProbeWeak {
        weak: WeakId,
        generation_fenced: bool,
    },
    TaskCaptureCopy {
        owner: OwnerId,
    },
    TaskCaptureMove {
        owner: OwnerId,
    },
    Suspend,
    ActorHopBorrow {
        owner: OwnerId,
    },
    /// Reserve an owned Send payload while a mailbox waits for admission.
    /// Sender access is blocked until the ticket commits or aborts.
    ActorSendPrepare {
        owner: OwnerId,
        ticket: SendTicketId,
    },
    /// Committed mailbox admission consumes the previously prepared sender owner.
    ActorSendCommit {
        ticket: SendTicketId,
    },
    /// Failed/aborted admission returns the prepared owner to the sender.
    ActorSendAbort {
        ticket: SendTicketId,
    },
    /// Checked compiler adapter settlement. Both identities must match the
    /// pending association; neither field is a runtime capability.
    ActorSendCommitOwned {
        owner: OwnerId,
        ticket: SendTicketId,
    },
    ActorSendAbortOwned {
        owner: OwnerId,
        ticket: SendTicketId,
    },
    /// Successful mailbox admission transfers this owned Send value.
    /// The runtime must commit or atomically roll back a failed send.
    ActorSendMove {
        owner: OwnerId,
    },
    /// Copy + Send only: the sender retains its own independent value.
    ActorSendCopy {
        owner: OwnerId,
    },
    /// Consume the mutable owner before publishing a deeply frozen Sync value.
    /// The compiler must independently prove transitive Sync and freezing.
    PublishFrozen {
        owner: OwnerId,
        region: SharedRegionId,
        sync_proven: bool,
    },
    /// Consume the unique owner into a runtime-controlled guarded region.
    /// This never grants actors raw shared-memory write authority.
    PromoteGuarded {
        owner: OwnerId,
        region: SharedRegionId,
    },
    /// Static lexical events, never physical reader/writer lock grants.
    CriticalReadEnter {
        state: ActorStateId,
        scope: CriticalScopeId,
    },
    CriticalWriteEnter {
        state: ActorStateId,
        scope: CriticalScopeId,
    },
    CriticalReadAccess {
        state: ActorStateId,
        scope: CriticalScopeId,
    },
    CriticalWriteAccess {
        state: ActorStateId,
        scope: CriticalScopeId,
    },
    /// A compiler-proven i64 copied into a fresh local SSA owner while guarded.
    /// Mailbox delivery of the detached copy must occur after CriticalExit.
    CriticalCopyI64 {
        state: ActorStateId,
        scope: CriticalScopeId,
        into: OwnerId,
    },
    CriticalExit {
        scope: CriticalScopeId,
    },
    Return,
}

#[derive(Debug, Clone)]
pub struct Block {
    pub id: BlockId,
    pub operations: Vec<Op>,
    pub successors: Vec<BlockId>,
}

#[derive(Debug, Clone)]
pub struct Program {
    pub entry: BlockId,
    pub blocks: Vec<Block>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub code: &'static str,
    pub block: BlockId,
    pub operation: usize,
}

impl Diagnostic {
    fn at(code: &'static str, block: BlockId, operation: usize) -> Self {
        Self {
            code,
            block,
            operation,
        }
    }
}

/// Exit owners appear in deterministic reverse acquisition order.
/// This is a *proposed* plan; the compiler must independently prove all
/// destruction, unwinding and runtime callback paths before emitting code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShadowEventV0 {
    pub block: BlockId,
    pub operation: usize,
    pub kind: &'static str,
    pub owner: Option<OwnerId>,
}

fn shadow_kind(op: &Op) -> (&'static str, Option<OwnerId>) {
    match *op {
        Op::Init { owner, .. } => ("INIT", Some(owner)),
        Op::Read { owner } => ("READ", Some(owner)),
        Op::Write { owner } => ("WRITE", Some(owner)),
        Op::Borrow {
            owner,
            kind: BorrowKind::Shared,
            ..
        } => ("BORROW_SHARED", Some(owner)),
        Op::Borrow {
            owner,
            kind: BorrowKind::Mutable,
            ..
        } => ("BORROW_MUT", Some(owner)),
        Op::ReadThrough { owner, .. } => ("READ_VIA_LOAN", Some(owner)),
        Op::WriteThrough { owner, .. } => ("WRITE_VIA_MUT", Some(owner)),
        Op::CopyThrough { owner, .. } => ("COPY_VIA_LOAN", Some(owner)),
        Op::EndBorrow { .. } => ("END_BORROW", None),
        Op::Move { from, .. } => ("MOVE", Some(from)),
        Op::Copy { from, .. } => ("COPY", Some(from)),
        Op::DeepCopy { from, .. } => ("DEEP_COPY", Some(from)),
        Op::Drop { owner } => ("DROP", Some(owner)),
        Op::DropIfOwned { owner } => ("DROP_IF_OWNED", Some(owner)),
        Op::Freeze { from, .. } => ("FREEZE", Some(from)),
        Op::PinStorage { owner, .. } => ("PIN_STORAGE", Some(owner)),
        Op::RelocateStorage { owner } => ("RELOCATE_STORAGE", Some(owner)),
        Op::CreateWeak { .. } => ("CREATE_WEAK", None),
        Op::ProbeWeak { .. } => ("PROBE_WEAK", None),
        Op::TaskCaptureCopy { owner } => ("TASK_COPY", Some(owner)),
        Op::TaskCaptureMove { owner } => ("TASK_MOVE", Some(owner)),
        Op::Suspend => ("SUSPEND_SAFE", None),
        Op::ActorHopBorrow { owner } => ("ACTOR_HOP_BORROW", Some(owner)),
        Op::ActorSendPrepare { owner, .. } => ("ACTOR_SEND_PREPARE", Some(owner)),
        Op::ActorSendCommit { .. } => ("ACTOR_SEND_COMMIT", None),
        Op::ActorSendAbort { .. } => ("ACTOR_SEND_ABORT", None),
        Op::ActorSendCommitOwned { owner, .. } => ("ACTOR_SEND_COMMIT_OWNED", Some(owner)),
        Op::ActorSendAbortOwned { owner, .. } => ("ACTOR_SEND_ABORT_OWNED", Some(owner)),
        Op::ActorSendMove { owner } => ("ACTOR_SEND_MOVE", Some(owner)),
        Op::ActorSendCopy { owner } => ("ACTOR_SEND_COPY", Some(owner)),
        Op::PublishFrozen { owner, .. } => ("PUBLISH_FROZEN", Some(owner)),
        Op::PromoteGuarded { owner, .. } => ("PROMOTE_GUARDED", Some(owner)),
        Op::CriticalReadEnter { .. } => ("CRITICAL_READ_ENTER", None),
        Op::CriticalWriteEnter { .. } => ("CRITICAL_WRITE_ENTER", None),
        Op::CriticalReadAccess { .. } => ("CRITICAL_READ_ACCESS", None),
        Op::CriticalWriteAccess { .. } => ("CRITICAL_WRITE_ACCESS", None),
        Op::CriticalCopyI64 { into, .. } => ("CRITICAL_COPY_I64", Some(into)),
        Op::CriticalExit { .. } => ("CRITICAL_EXIT", None),
        Op::Return => ("RETURN", None),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Proof {
    pub cleanup_by_exit: BTreeMap<BlockId, Vec<OwnerId>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Owner {
    traits: Traits,
    acquisition: u64,
    /// Unlike a read-only loan, this excludes ALL reachable mutation.
    frozen: bool,
    /// Address stability applies to pointee storage, not the handle.
    pinned: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Loan {
    owner: OwnerId,
    kind: BorrowKind,
}

// Conservative single-scope V0: the actual multi-reader arbitration and
// physical quiescence must be implemented in the trusted actor runtime.
#[derive(Debug, Clone, PartialEq, Eq)]
struct CriticalScope {
    state: ActorStateId,
    id: CriticalScopeId,
    kind: BorrowKind,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct State {
    live: BTreeMap<OwnerId, Owner>,
    ever_owned: BTreeSet<OwnerId>,
    loans: BTreeMap<LoanId, Loan>,
    /// An in-flight send reserves its original semantic owner; no use until settled.
    pending_sends: BTreeMap<SendTicketId, OwnerId>,
    /// Published shared regions belong to the runtime, not to local owners.
    published_frozen: BTreeSet<SharedRegionId>,
    /// Weak handles do NOT extend the region's lifetime.
    weak_regions: BTreeMap<WeakId, SharedRegionId>,
    ever_weak: BTreeSet<WeakId>,
    critical_scope: Option<CriticalScope>,
    ever_loaned: BTreeSet<LoanId>,
    next_acquisition: u64,
}

fn is_live(s: &State, owner: OwnerId) -> bool {
    s.live.contains_key(&owner)
}

fn has_any_loan(s: &State, owner: OwnerId) -> bool {
    s.loans.values().any(|loan| loan.owner == owner)
}

fn has_mut_loan(s: &State, owner: OwnerId) -> bool {
    s.loans
        .values()
        .any(|loan| loan.owner == owner && loan.kind == BorrowKind::Mutable)
}

fn fresh_destination(s: &State, owner: OwnerId) -> bool {
    !s.ever_owned.contains(&owner) && s.ever_owned.len() < MAX_OWNERS
}

fn next_acquisition(s: &mut State) -> u64 {
    let result = s.next_acquisition;
    s.next_acquisition += 1; // bounded by MAX_OWNERS
    result
}

fn apply(state: &mut State, op: &Op, block: BlockId, index: usize) -> Result<(), Diagnostic> {
    let bad = |code| Diagnostic::at(code, block, index);
    // A pending admission has exclusive escrow of the payload. Every local
    // operation that could read, write, alias, move or re-send it fails closed.
    let accessed_owner = match *op {
        Op::Read { owner }
        | Op::Write { owner }
        | Op::Borrow { owner, .. }
        | Op::ReadThrough { owner, .. }
        | Op::WriteThrough { owner, .. }
        | Op::CopyThrough { owner, .. }
        | Op::Drop { owner }
        | Op::DropIfOwned { owner }
        | Op::PinStorage { owner, .. }
        | Op::RelocateStorage { owner }
        | Op::TaskCaptureCopy { owner }
        | Op::TaskCaptureMove { owner }
        | Op::ActorHopBorrow { owner }
        | Op::ActorSendPrepare { owner, .. }
        | Op::ActorSendMove { owner }
        | Op::ActorSendCopy { owner }
        | Op::PublishFrozen { owner, .. }
        | Op::PromoteGuarded { owner, .. } => Some(owner),
        Op::Move { from, .. }
        | Op::Copy { from, .. }
        | Op::DeepCopy { from, .. }
        | Op::Freeze { from, .. } => Some(from),
        _ => None,
    };
    if let Some(owner) = accessed_owner {
        if state.pending_sends.values().any(|&held| held == owner) {
            return Err(bad("E_ACTOR_SEND_PENDING"));
        }
    }
    // Any potential suspension, cross-actor boundary or task capture inside
    // a critical callback is unproved. An adapter must also reject unknown
    // call, FFI and I/O effects; this CFG cannot attest their absence.
    if state.critical_scope.is_some()
        && matches!(
            op,
            Op::Suspend
                | Op::Borrow { .. }
                | Op::ActorHopBorrow { .. }
                | Op::ActorSendPrepare { .. }
                | Op::ActorSendCommit { .. }
                | Op::ActorSendAbort { .. }
                | Op::ActorSendMove { .. }
                | Op::ActorSendCopy { .. }
                | Op::TaskCaptureCopy { .. }
                | Op::TaskCaptureMove { .. }
                | Op::PublishFrozen { .. }
                | Op::PromoteGuarded { .. }
        )
    {
        return Err(bad("E_CRITICAL_EFFECT_UNPROVEN"));
    }
    match *op {
        Op::CriticalReadEnter { state: id, scope }
        | Op::CriticalWriteEnter { state: id, scope } => {
            if state.critical_scope.is_some() {
                return Err(bad("E_CRITICAL_REENTRANT"));
            }
            // V0 cannot prove whether an ordinary loan aliases this sealed
            // state. Require those loans to end before a critical callback
            // until the trusted compiler provides authenticated disjointness.
            if !state.loans.is_empty() {
                return Err(bad("E_CRITICAL_PREEXISTING_LOAN"));
            }
            // A pending mailbox handoff has unresolved ownership authority.
            // Critical admission must not overlap its commit/abort boundary.
            if !state.pending_sends.is_empty() {
                return Err(bad("E_CRITICAL_PENDING_SEND"));
            }
            let kind = if matches!(op, Op::CriticalWriteEnter { .. }) {
                BorrowKind::Mutable
            } else {
                BorrowKind::Shared
            };
            state.critical_scope = Some(CriticalScope {
                state: id,
                id: scope,
                kind,
            });
        }
        Op::CriticalReadAccess { state: id, scope } => {
            if !matches!(&state.critical_scope, Some(active) if active.state == id && active.id == scope)
            {
                return Err(bad("E_CRITICAL_SCOPE_REQUIRED"));
            }
        }
        Op::CriticalWriteAccess { state: id, scope } => {
            if !matches!(&state.critical_scope, Some(active) if active.state == id && active.id == scope)
            {
                return Err(bad("E_CRITICAL_SCOPE_REQUIRED"));
            }
            if !matches!(&state.critical_scope, Some(active) if active.kind == BorrowKind::Mutable)
            {
                return Err(bad("E_CRITICAL_WRITE_REQUIRED"));
            }
        }
        Op::CriticalCopyI64 {
            state: id,
            scope,
            into,
        } => {
            if !matches!(&state.critical_scope, Some(active) if active.state == id && active.id == scope)
            {
                return Err(bad("E_CRITICAL_SCOPE_REQUIRED"));
            }
            if !fresh_destination(state, into) {
                return Err(bad("E_OWNER_ID_REUSED_OR_BUDGET"));
            }
            // A detached i64, never a pointer, reference or capability.
            let acquisition = next_acquisition(state);
            state.ever_owned.insert(into);
            state.live.insert(
                into,
                Owner {
                    traits: Traits {
                        is_copy: true,
                        is_send: true,
                    },
                    acquisition,
                    // A fresh detached scalar: never frozen, never pinned.
                    frozen: false,
                    pinned: false,
                },
            );
        }
        Op::CriticalExit { scope } => {
            if !matches!(&state.critical_scope, Some(active) if active.id == scope) {
                return Err(bad("E_CRITICAL_SCOPE_REQUIRED"));
            }
            state.critical_scope = None;
        }
        Op::Init { owner, traits } => {
            if !fresh_destination(state, owner) {
                return Err(bad("E_OWNER_ID_REUSED_OR_BUDGET"));
            }
            let acquisition = next_acquisition(state);
            state.ever_owned.insert(owner);
            state.live.insert(
                owner,
                Owner {
                    traits,
                    acquisition,
                    frozen: false,
                    pinned: false,
                },
            );
        }
        Op::Read { owner } => {
            if !is_live(state, owner) {
                return Err(bad("E_USE_AFTER_MOVE_OR_DROP"));
            }
            if has_mut_loan(state, owner) {
                return Err(bad("E_BORROW_CONFLICT"));
            }
        }
        Op::Write { owner } => {
            let Some(value) = state.live.get(&owner) else {
                return Err(bad("E_USE_AFTER_MOVE_OR_DROP"));
            };
            if value.frozen {
                return Err(bad("E_FROZEN_WRITE"));
            }
            if has_any_loan(state, owner) {
                return Err(bad("E_BORROW_CONFLICT"));
            }
        }
        Op::Borrow { owner, loan, kind } => {
            if !is_live(state, owner) {
                return Err(bad("E_USE_AFTER_MOVE_OR_DROP"));
            }
            if kind == BorrowKind::Mutable && state.live[&owner].frozen {
                return Err(bad("E_FROZEN_BORROW_MUT"));
            }
            if state.ever_loaned.contains(&loan) {
                return Err(bad("E_LOAN_ID_REUSED"));
            }
            if state.ever_loaned.len() >= MAX_LOANS {
                return Err(bad("E_LOAN_BUDGET"));
            }
            if has_mut_loan(state, owner)
                || (kind == BorrowKind::Mutable && has_any_loan(state, owner))
            {
                return Err(bad("E_BORROW_CONFLICT"));
            }
            state.ever_loaned.insert(loan);
            state.loans.insert(loan, Loan { owner, kind });
        }
        Op::ReadThrough { owner, loan } => {
            if !is_live(state, owner) {
                return Err(bad("E_USE_AFTER_MOVE_OR_DROP"));
            }
            if !matches!(state.loans.get(&loan), Some(Loan { owner: o, .. }) if *o == owner) {
                return Err(bad("E_LOAN_NOT_ACTIVE_OR_WRONG_OWNER"));
            }
        }
        Op::CopyThrough {
            owner,
            loan,
            into,
            detached_proven,
        } => {
            let source = state
                .live
                .get(&owner)
                .ok_or_else(|| bad("E_USE_AFTER_MOVE_OR_DROP"))?;
            if !matches!(state.loans.get(&loan), Some(Loan { owner: o, .. }) if *o == owner) {
                return Err(bad("E_LOAN_NOT_ACTIVE_OR_WRONG_OWNER"));
            }
            if !source.traits.is_copy {
                return Err(bad("E_COPY_PROOF_REQUIRED"));
            }
            if !detached_proven {
                return Err(bad("E_DETACHED_COPY_PROOF_REQUIRED"));
            }
            if !fresh_destination(state, into) {
                return Err(bad("E_OWNER_ID_REUSED_OR_BUDGET"));
            }
            let traits = source.traits;
            // Same as Copy: a detached snapshot keeps deep immutability and is never pinned.
            let frozen = source.frozen;
            let acquisition = next_acquisition(state);
            state.ever_owned.insert(into);
            state.live.insert(
                into,
                Owner {
                    traits,
                    acquisition,
                    frozen,
                    pinned: false,
                },
            );
        }
        Op::WriteThrough { owner, loan } => {
            if !is_live(state, owner) {
                return Err(bad("E_USE_AFTER_MOVE_OR_DROP"));
            }
            if state.live[&owner].frozen {
                return Err(bad("E_FROZEN_WRITE"));
            }
            if !matches!(state.loans.get(&loan), Some(Loan { owner: o, kind: BorrowKind::Mutable }) if *o == owner)
            {
                return Err(bad("E_MUT_LOAN_REQUIRED"));
            }
        }
        Op::EndBorrow { loan } => {
            if state.loans.remove(&loan).is_none() {
                return Err(bad("E_UNKNOWN_LOAN"));
            }
        }
        Op::Move { from, into } => {
            if !is_live(state, from) {
                return Err(bad("E_USE_AFTER_MOVE_OR_DROP"));
            }
            if has_any_loan(state, from) {
                return Err(bad("E_BORROW_CONFLICT"));
            }
            if !fresh_destination(state, into) {
                return Err(bad("E_OWNER_ID_REUSED_OR_BUDGET"));
            }
            let moved = state.live.remove(&from).expect("checked live");
            state.ever_owned.insert(into);
            state.live.insert(into, moved); // preserve original acquisition order
        }
        Op::Copy { from, into } => {
            let source = state
                .live
                .get(&from)
                .ok_or_else(|| bad("E_USE_AFTER_MOVE_OR_DROP"))?;
            if !source.traits.is_copy {
                return Err(bad("E_COPY_PROOF_REQUIRED"));
            }
            if has_mut_loan(state, from) {
                return Err(bad("E_BORROW_CONFLICT"));
            }
            if !fresh_destination(state, into) {
                return Err(bad("E_OWNER_ID_REUSED_OR_BUDGET"));
            }
            let traits = source.traits;
            let frozen = source.frozen;
            let acquisition = next_acquisition(state);
            state.ever_owned.insert(into);
            state.live.insert(
                into,
                Owner {
                    traits,
                    acquisition,
                    frozen,
                    // A copied allocation has a distinct address and is not pinned.
                    pinned: false,
                },
            );
        }
        Op::DeepCopy {
            from,
            into,
            graph_proven,
        } => {
            let source = state
                .live
                .get(&from)
                .ok_or_else(|| bad("E_USE_AFTER_MOVE_OR_DROP"))?;
            if !graph_proven {
                return Err(bad("E_DEEP_COPY_PROOF_REQUIRED"));
            }
            if has_mut_loan(state, from) {
                return Err(bad("E_BORROW_CONFLICT"));
            }
            if !fresh_destination(state, into) {
                return Err(bad("E_OWNER_ID_REUSED_OR_BUDGET"));
            }
            // The source's logical identity and lifetime are unchanged.
            // Every reached mutable allocation must be cloned independently
            // by the backend; this model does not perform that allocation.
            let traits = source.traits;
            let frozen = source.frozen;
            let acquisition = next_acquisition(state);
            state.ever_owned.insert(into);
            state.live.insert(
                into,
                Owner {
                    traits,
                    acquisition,
                    frozen,
                    pinned: false,
                },
            );
        }
        Op::Drop { owner } => {
            if !is_live(state, owner) {
                return Err(bad("E_USE_AFTER_MOVE_OR_DROP"));
            }
            if has_any_loan(state, owner) {
                return Err(bad("E_BORROW_CONFLICT"));
            }
            state.live.remove(&owner);
        }
        Op::DropIfOwned { owner } => {
            if !state.ever_owned.contains(&owner) {
                return Err(bad("E_USE_AFTER_MOVE_OR_DROP"));
            }
            if is_live(state, owner) {
                if has_any_loan(state, owner) {
                    return Err(bad("E_BORROW_CONFLICT"));
                }
                state.live.remove(&owner);
            }
        }
        Op::Freeze {
            from,
            into,
            deep_proven,
        } => {
            if !is_live(state, from) {
                return Err(bad("E_USE_AFTER_MOVE_OR_DROP"));
            }
            if !deep_proven {
                return Err(bad("E_DEEP_FREEZE_PROOF_REQUIRED"));
            }
            if has_any_loan(state, from) {
                return Err(bad("E_BORROW_CONFLICT"));
            }
            if state.live[&from].pinned {
                // V0 cannot certify an in-place layout-preserving freeze.
                return Err(bad("E_PIN_STORAGE_TRANSFER"));
            }
            if !fresh_destination(state, into) {
                return Err(bad("E_OWNER_ID_REUSED_OR_BUDGET"));
            }
            let mut frozen = state.live.remove(&from).expect("checked live");
            frozen.frozen = true;
            state.ever_owned.insert(into);
            state.live.insert(into, frozen);
        }
        Op::PinStorage {
            owner,
            stable_address_proven,
        } => {
            let Some(value) = state.live.get(&owner) else {
                return Err(bad("E_USE_AFTER_MOVE_OR_DROP"));
            };
            if !stable_address_proven {
                return Err(bad("E_PIN_ADDRESS_PROOF_REQUIRED"));
            }
            if has_any_loan(state, owner) {
                return Err(bad("E_BORROW_CONFLICT"));
            }
            if value.pinned {
                return Err(bad("E_ALREADY_PINNED"));
            }
            state.live.get_mut(&owner).expect("checked live").pinned = true;
        }
        Op::RelocateStorage { owner } => {
            let Some(value) = state.live.get(&owner) else {
                return Err(bad("E_USE_AFTER_MOVE_OR_DROP"));
            };
            if value.pinned {
                return Err(bad("E_PIN_RELOCATION"));
            }
            if has_any_loan(state, owner) {
                return Err(bad("E_BORROW_CONFLICT"));
            }
        }
        Op::CreateWeak {
            region,
            weak,
            generation_fenced,
        } => {
            if !generation_fenced {
                return Err(bad("E_WEAK_GENERATION_PROOF_REQUIRED"));
            }
            if !state.published_frozen.contains(&region) {
                return Err(bad("E_WEAK_SHARED_REGION_REQUIRED"));
            }
            if state.ever_weak.contains(&weak) || state.ever_weak.len() >= MAX_LOANS {
                return Err(bad("E_WEAK_ID_REUSED_OR_BUDGET"));
            }
            state.ever_weak.insert(weak);
            state.weak_regions.insert(weak, region);
        }
        Op::ProbeWeak {
            weak,
            generation_fenced,
        } => {
            if !generation_fenced {
                return Err(bad("E_WEAK_GENERATION_PROOF_REQUIRED"));
            }
            if !state.weak_regions.contains_key(&weak) {
                return Err(bad("E_UNKNOWN_WEAK"));
            }
            // A weak observation is never equivalent to an owning upgrade.
            // The runtime may return None after reclamation; no owner is added.
        }
        Op::TaskCaptureCopy { owner } => {
            let source = state
                .live
                .get(&owner)
                .ok_or_else(|| bad("E_USE_AFTER_MOVE_OR_DROP"))?;
            if !source.traits.is_copy || !source.traits.is_send {
                return Err(bad("E_TASK_CAPTURE_PROOF"));
            }
            if has_mut_loan(state, owner) {
                return Err(bad("E_BORROW_CONFLICT"));
            }
        }
        Op::TaskCaptureMove { owner } => {
            let source = state
                .live
                .get(&owner)
                .ok_or_else(|| bad("E_USE_AFTER_MOVE_OR_DROP"))?;
            if source.pinned {
                // A task frame may be relocated on cancellation/reschedule.
                // Pinning a pointee is not a proof that this backend retains
                // its allocation address across the task boundary.
                return Err(bad("E_PIN_BOUNDARY_TRANSFER"));
            }
            if !source.traits.is_send {
                return Err(bad("E_TASK_CAPTURE_PROOF"));
            }
            if has_any_loan(state, owner) {
                return Err(bad("E_BORROW_CONFLICT"));
            }
            state.live.remove(&owner);
        }
        Op::Suspend => {
            // Pinned continuation ownership is a future separate proof profile.
            if !state.loans.is_empty() {
                return Err(bad("E_SUSPEND_WITH_LIVE_LOAN"));
            }
        }
        Op::ActorHopBorrow { owner } => {
            if !is_live(state, owner) {
                return Err(bad("E_USE_AFTER_MOVE_OR_DROP"));
            }
            return Err(bad("E_ACTOR_BORROW_ESCAPE"));
        }
        Op::ActorSendPrepare { owner, ticket } => {
            let source = state
                .live
                .get(&owner)
                .ok_or_else(|| bad("E_USE_AFTER_MOVE_OR_DROP"))?;
            if source.pinned {
                // Mailbox admission may serialize or copy into a recipient
                // arena. Without pinned-region handoff proof it MUST reject.
                return Err(bad("E_PIN_BOUNDARY_TRANSFER"));
            }
            if !source.traits.is_send {
                return Err(bad("E_ACTOR_SEND_PROOF_REQUIRED"));
            }
            if has_any_loan(state, owner) {
                return Err(bad("E_BORROW_CONFLICT"));
            }
            if state.pending_sends.insert(ticket, owner).is_some() {
                return Err(bad("E_SEND_TICKET_REUSED"));
            }
        }
        Op::ActorSendCommit { ticket } => {
            let owner = state
                .pending_sends
                .remove(&ticket)
                .ok_or_else(|| bad("E_UNKNOWN_ACTOR_SEND_TICKET"))?;
            // Runtime commit must atomically pair this IR effect with one
            // recipient owner; a model proof alone cannot perform admission.
            if state.live.remove(&owner).is_none() {
                return Err(bad("E_USE_AFTER_MOVE_OR_DROP"));
            }
        }
        Op::ActorSendAbort { ticket } => {
            state
                .pending_sends
                .remove(&ticket)
                .ok_or_else(|| bad("E_UNKNOWN_ACTOR_SEND_TICKET"))?;
            // The untouched sender owner is usable again only on this path.
        }
        Op::ActorSendCommitOwned { owner, ticket } | Op::ActorSendAbortOwned { owner, ticket } => {
            // Check the association before mutating either owner or ticket.
            // Settlement deliberately bypasses the normal pending-owner
            // access prohibition, but may not address a different owner.
            let held = state
                .pending_sends
                .get(&ticket)
                .ok_or_else(|| bad("E_UNKNOWN_ACTOR_SEND_TICKET"))?;
            if *held != owner {
                return Err(bad("E_CHANNEL_SEND_OWNER_MISMATCH"));
            }
            if !state.live.contains_key(&owner) {
                return Err(bad("E_USE_AFTER_MOVE_OR_DROP"));
            }
            state.pending_sends.remove(&ticket);
            if matches!(op, Op::ActorSendCommitOwned { .. }) {
                state.live.remove(&owner);
            }
        }
        Op::ActorSendMove { owner } | Op::PromoteGuarded { owner, .. } => {
            let source = state
                .live
                .get(&owner)
                .ok_or_else(|| bad("E_USE_AFTER_MOVE_OR_DROP"))?;
            if source.pinned {
                // Moving an owner HANDLE within one address-stable arena is
                // permitted; transferring its storage to a different arena
                // is not. No backend handoff witness exists in this profile.
                return Err(bad("E_PIN_BOUNDARY_TRANSFER"));
            }
            if !source.traits.is_send {
                return Err(bad("E_ACTOR_SEND_PROOF_REQUIRED"));
            }
            if has_any_loan(state, owner) {
                return Err(bad("E_BORROW_CONFLICT"));
            }
            // Exactly one semantic owner remains: the receiver/runtime.
            // A source adapter must ensure this runs only after committed
            // admission, with atomic rollback if an external send fails.
            state.live.remove(&owner);
        }
        Op::ActorSendCopy { owner } => {
            let source = state
                .live
                .get(&owner)
                .ok_or_else(|| bad("E_USE_AFTER_MOVE_OR_DROP"))?;
            if !source.traits.is_send || !source.traits.is_copy {
                return Err(bad("E_ACTOR_COPY_SEND_PROOF_REQUIRED"));
            }
            if has_mut_loan(state, owner) {
                return Err(bad("E_BORROW_CONFLICT"));
            }
        }
        Op::PublishFrozen {
            owner, sync_proven, ..
        } => {
            let source = state
                .live
                .get(&owner)
                .ok_or_else(|| bad("E_USE_AFTER_MOVE_OR_DROP"))?;
            if source.pinned {
                // Publishing a region may change allocator/arena ownership.
                // A typed stable-address transfer effect is future work.
                return Err(bad("E_PIN_BOUNDARY_TRANSFER"));
            }
            if !source.traits.is_send || !sync_proven {
                return Err(bad("E_SHARED_FROZEN_PROOF_REQUIRED"));
            }
            if has_any_loan(state, owner) {
                return Err(bad("E_BORROW_CONFLICT"));
            }
            // Publication consumes the local owner. The runtime must create
            // independently generation-fenced read-only shared capabilities.
            state.live.remove(&owner);
            if let Op::PublishFrozen { region, .. } = *op {
                state.published_frozen.insert(region);
            }
        }
        Op::Return => {
            if state.critical_scope.is_some() {
                return Err(bad("E_CRITICAL_SCOPE_ESCAPE"));
            }
            if !state.pending_sends.is_empty() {
                return Err(bad("E_ACTOR_SEND_UNRESOLVED"));
            }
            if !state.loans.is_empty() {
                return Err(bad("E_LOAN_ESCAPE"));
            }
        }
    }
    Ok(())
}

/// Acyclic conservative V0 fixed-provenance CFG verification.
///
/// An independently validated, immutable typed compiler IR is required before
/// invoking this API. Unproven syntax or effects must fail closed in the frontend.
pub fn verify(program: &Program) -> Result<Proof, Diagnostic> {
    verify_internal(program, None, Profile::Local)
}

/// Strict paired-settlement profile for channel/actor send adapters.
/// Legacy direct-send and ticket-only settlement events are not admitted.
/// This verifies ownership events, not source completeness or runtime ABI.
pub fn verify_paired_sends_v1(program: &Program) -> Result<Proof, Diagnostic> {
    verify_internal(program, None, Profile::Paired)
}

/// An opt-in observation hook integrated into the canonical verification loop.
/// Observations are buffered during the same CFG traversal and emitted only
/// after the complete function has passed verification. This prevents a later
/// rejected block from leaking earlier tentative events. The buffer has an
/// explicit cap, and overflow fails closed in shadow mode only. If a consumer
/// returns an error, no Proof is returned; consumer side effects cannot be
/// rolled back. This is not independent source/AST provenance proof.
pub fn verify_with_shadow_v0(
    program: &Program,
    sink: &mut dyn FnMut(ShadowEventV0) -> Result<(), Diagnostic>,
) -> Result<Proof, Diagnostic> {
    verify_internal(program, Some(sink), Profile::Local)
}

#[derive(Clone, Copy, PartialEq)]
enum Profile {
    Local,
    Paired,
    MobileTask,
}

/// Why a frame that is suspended in this state may not resume on another carrier.
fn mobile_resume_violation(state: &State) -> Option<&'static str> {
    // Even an owner only needed for cancellation cleanup travels
    // with the frame. The actor and its heap identity stay fixed.
    if state.live.values().any(|owner| !owner.traits.is_send) {
        return Some("E_TASK_RESUME_SEND");
    }
    // A pin alone supplies no continuation address guarantee.
    if state.live.values().any(|owner| owner.pinned) {
        return Some("E_TASK_RESUME_PIN");
    }
    return None;
}

fn verify_internal(
    program: &Program,
    sink: Option<&mut dyn FnMut(ShadowEventV0) -> Result<(), Diagnostic>>,
    profile: Profile,
) -> Result<Proof, Diagnostic> {
    let structural = |code| Diagnostic::at(code, program.entry, 0);
    if program.blocks.is_empty() || program.blocks.len() > MAX_BLOCKS {
        return Err(structural("E_CFG_BUDGET"));
    }
    // Check caller-owned vector lengths before scanning operations, owner
    // definitions or edges. An oversized block of repeated reads must not
    // consume unbounded work before reaching its eventual budget rejection.
    let mut preflight_edges = 0usize;
    let mut preflight_operations = 0usize;
    for block in &program.blocks {
        preflight_edges = preflight_edges
            .checked_add(block.successors.len())
            .ok_or_else(|| structural("E_CFG_BUDGET"))?;
        preflight_operations = preflight_operations
            .checked_add(block.operations.len())
            .ok_or_else(|| structural("E_CFG_BUDGET"))?;
        if block.operations.len() > MAX_OPERATIONS_PER_BLOCK
            || preflight_edges > MAX_EDGES
            || preflight_operations > MAX_OPERATIONS
        {
            return Err(structural("E_CFG_BUDGET"));
        }
    }
    let mut blocks = BTreeMap::new();
    for block in &program.blocks {
        if blocks.insert(block.id, block).is_some() {
            return Err(structural("E_CFG_DUPLICATE_BLOCK"));
        }
    }
    if !blocks.contains_key(&program.entry) {
        return Err(structural("E_CFG_ENTRY"));
    }
    // Owner/Loan definitions must be unique across the entire function CFG,
    // not merely unique in each path's local State. In particular, two
    // alternative branches cannot mint the same numeric identity and then
    // accidentally merge into identical state snapshots.
    //
    // Real SSA phi nodes will need separately minted values and a verified
    // merge mapping. This restricted V0 conservatively rejects any ID reuse.
    let mut owner_definitions = BTreeSet::new();
    let mut loan_definitions = BTreeSet::new();
    let mut shared_region_definitions = BTreeSet::new();
    let mut send_ticket_definitions = BTreeSet::new();
    let mut weak_definitions = BTreeSet::new();
    let mut critical_scope_definitions = BTreeSet::new();
    for block in blocks.values() {
        for (index, op) in block.operations.iter().enumerate() {
            // Check the complete bounded inventory, not just the executed path.
            if profile != Profile::Local
                && matches!(
                    op,
                    Op::ActorSendCommit { .. }
                        | Op::ActorSendAbort { .. }
                        | Op::ActorSendMove { .. }
                        | Op::ActorSendCopy { .. }
                )
            {
                return Err(Diagnostic::at(
                    "E_CHANNEL_SEND_PAIRED_REQUIRED",
                    block.id,
                    index,
                ));
            }
            let owner = match op {
                Op::Init { owner, .. } => Some(*owner),
                Op::Move { into, .. }
                | Op::Copy { into, .. }
                | Op::DeepCopy { into, .. }
                | Op::CopyThrough { into, .. }
                | Op::Freeze { into, .. }
                | Op::CriticalCopyI64 { into, .. } => Some(*into),
                _ => None,
            };
            if let Some(id) = owner {
                if id == 0 {
                    return Err(Diagnostic::at("E_OWNER_ID_ZERO", block.id, index));
                }
                if !owner_definitions.insert(id) {
                    return Err(Diagnostic::at("E_OWNER_DEF_REUSED", block.id, index));
                }
                if owner_definitions.len() > MAX_OWNERS {
                    return Err(Diagnostic::at("E_OWNER_ID_BUDGET", block.id, index));
                }
            }
            if let Op::Borrow { loan, .. } = op {
                if *loan == 0 {
                    return Err(Diagnostic::at("E_LOAN_ID_ZERO", block.id, index));
                }
                if !loan_definitions.insert(*loan) {
                    return Err(Diagnostic::at("E_LOAN_DEF_REUSED", block.id, index));
                }
                if loan_definitions.len() > MAX_LOANS {
                    return Err(Diagnostic::at("E_LOAN_BUDGET", block.id, index));
                }
            }
            if let Op::CreateWeak { weak, .. } = op {
                if *weak == 0 {
                    return Err(Diagnostic::at("E_WEAK_ID_ZERO", block.id, index));
                }
                if !weak_definitions.insert(*weak) {
                    return Err(Diagnostic::at("E_WEAK_DEF_REUSED", block.id, index));
                }
                if weak_definitions.len() > MAX_LOANS {
                    return Err(Diagnostic::at("E_WEAK_BUDGET", block.id, index));
                }
            }
            if let Op::ActorSendPrepare { ticket, .. } = op {
                if *ticket == 0 {
                    return Err(Diagnostic::at("E_SEND_TICKET_ID_ZERO", block.id, index));
                }
                if !send_ticket_definitions.insert(*ticket) {
                    return Err(Diagnostic::at("E_SEND_TICKET_DEF_REUSED", block.id, index));
                }
                if send_ticket_definitions.len() > MAX_OWNERS {
                    return Err(Diagnostic::at("E_SEND_TICKET_BUDGET", block.id, index));
                }
            }
            if let Op::CriticalReadEnter { state, scope }
            | Op::CriticalWriteEnter { state, scope } = op
            {
                if *state == 0 {
                    return Err(Diagnostic::at("E_CRITICAL_STATE_ID_ZERO", block.id, index));
                }
                if *scope == 0 {
                    return Err(Diagnostic::at("E_CRITICAL_SCOPE_ID_ZERO", block.id, index));
                }
                if !critical_scope_definitions.insert(*scope) {
                    return Err(Diagnostic::at(
                        "E_CRITICAL_SCOPE_DEF_REUSED",
                        block.id,
                        index,
                    ));
                }
                if critical_scope_definitions.len() > MAX_LOANS {
                    return Err(Diagnostic::at("E_CRITICAL_SCOPE_BUDGET", block.id, index));
                }
            }
            let region = match op {
                Op::PublishFrozen { region, .. } | Op::PromoteGuarded { region, .. } => {
                    Some(*region)
                }
                _ => None,
            };
            if let Some(region) = region {
                // Region numbers are SSA provenance identities, never runtime
                // authorization tokens. Reject reuse even on divergent paths.
                if region == 0 {
                    return Err(Diagnostic::at("E_REGION_ID_ZERO", block.id, index));
                }
                if !shared_region_definitions.insert(region) {
                    return Err(Diagnostic::at("E_REGION_DEF_REUSED", block.id, index));
                }
                if shared_region_definitions.len() > MAX_OWNERS {
                    return Err(Diagnostic::at("E_REGION_BUDGET", block.id, index));
                }
            }
        }
    }
    let mut indegrees = BTreeMap::new();
    for &id in blocks.keys() {
        indegrees.insert(id, 0usize);
    }
    let mut edges = 0usize;
    for block in blocks.values() {
        if block.operations.len() > MAX_OPERATIONS_PER_BLOCK {
            return Err(structural("E_CFG_BUDGET"));
        }
        let mut seen = BTreeSet::new();
        for &next in &block.successors {
            if !blocks.contains_key(&next) || !seen.insert(next) {
                return Err(structural("E_CFG_EDGE"));
            }
            edges += 1;
            if edges > MAX_EDGES {
                return Err(structural("E_CFG_BUDGET"));
            }
            *indegrees.get_mut(&next).expect("validated successor") += 1;
        }
        let mut return_positions = block
            .operations
            .iter()
            .enumerate()
            .filter_map(|(index, op)| matches!(op, Op::Return).then_some(index));
        let returns = return_positions.next();
        if block.successors.is_empty() {
            if returns != Some(block.operations.len().saturating_sub(1))
                || return_positions.next().is_some()
            {
                return Err(Diagnostic::at(
                    "E_IMPLICIT_EXIT",
                    block.id,
                    block.operations.len(),
                ));
            }
        } else if returns.is_some() {
            return Err(Diagnostic::at(
                "E_RETURN_WITH_SUCCESSOR",
                block.id,
                returns.unwrap_or(0),
            ));
        }
    }
    let mut ready: BTreeSet<BlockId> = indegrees
        .iter()
        .filter_map(|(&id, &count)| if count == 0 { Some(id) } else { None })
        .collect();
    let mut ordering = Vec::new();
    while let Some(&id) = ready.iter().next() {
        ready.remove(&id);
        ordering.push(id);
        for next in &blocks[&id].successors {
            let degree = indegrees.get_mut(next).expect("validated successor");
            *degree -= 1;
            if *degree == 0 {
                ready.insert(*next);
            }
        }
    }
    if ordering.len() != blocks.len() {
        return Err(structural("E_CFG_CYCLE_UNPROVEN"));
    }
    let mut incoming = BTreeMap::<BlockId, Vec<State>>::new();
    incoming.insert(program.entry, vec![State::default()]);
    // None on the ordinary fast path: no trace allocation or second traversal.
    let mut staged_events = sink.as_ref().map(|_| Vec::<ShadowEventV0>::new());
    let mut cleanup_by_exit = BTreeMap::new();
    for id in ordering {
        let paths = incoming
            .remove(&id)
            .ok_or_else(|| Diagnostic::at("E_CFG_UNREACHABLE", id, 0))?;
        let first = paths.first().expect("nonempty incoming");
        if paths.iter().any(|p| p != first) {
            return Err(Diagnostic::at("E_CFG_JOIN_UNPROVEN", id, 0));
        }
        let mut state = first.clone();
        let block = blocks[&id];
        for (index, op) in block.operations.iter().enumerate() {
            apply(&mut state, op, id, index)?;
            if profile == Profile::MobileTask && matches!(op, Op::Suspend) {
                if let Some(code) = mobile_resume_violation(&state) {
                    return Err(Diagnostic::at(code, id, index));
                }
            }
            if let Some(events) = staged_events.as_mut() {
                if events.len() >= MAX_SHADOW_EVENTS_V0 {
                    return Err(Diagnostic::at("E_SHADOW_EVENT_BUDGET", id, index));
                }
                let (kind, owner) = shadow_kind(op);
                events.push(ShadowEventV0 {
                    block: id,
                    operation: index,
                    kind,
                    owner,
                });
            }
        }
        if block.successors.is_empty() {
            let mut live: Vec<_> = state
                .live
                .iter()
                .map(|(&owner, value)| (value.acquisition, owner))
                .collect();
            live.sort_by(|a, b| b.cmp(a));
            cleanup_by_exit.insert(id, live.into_iter().map(|(_, owner)| owner).collect());
        }
        for &next in &block.successors {
            incoming.entry(next).or_default().push(state.clone());
        }
    }
    let proof = Proof { cleanup_by_exit };
    // Publish only a complete, successfully checked function's event stream.
    // A failing consumer prevents returning Proof; observer side effects are
    // not a substitute for the independently verified proof object.
    if let Some(observer) = sink {
        if let Some(events) = staged_events {
            for event in events {
                observer(event)?;
            }
        }
    }
    Ok(proof)
}

/// Versioned typed-MIR producer envelope for differential compiler adapters.
pub mod mir_v1;

/// Model-only static field/witness admission for copy! and copy!!.
/// Per-backend codegen, Sendable authentication, real graph cloning and AOT
/// runtime remain separate and must be independently verified.
pub mod copy_graph_v1;

/// Model-only bounded graph copy context with per-invocation identity memo,
/// base/private field traversal and transactional failed-copy cleanup.
/// Not linked to production guest-Wasm or actor mailboxes.
pub mod graph_copy_runtime_v1;

/// Typed ownership-bang source-to-MIR inventory and stricter authority gate.
pub mod ownership_bang_v1;

/// Explicit field-projection/loop model; not an implicit V0 or MIR upgrade.
pub mod cyclic_v1;

/// JSON interchange (`atto-borrow-wire-v1`) between backend compilers and the
/// canonical checker. Dependency-free, strict, bounded.
pub mod wire_v1;

/// Proof that accepted programs stay safe across suspension and re-entry.
#[cfg(test)]
mod suspension_soundness_v1;

/// Backend conformance: graph corpus (L1) and backend report
/// cross-verification (L3). See `docs/CONFORMANCE_PLAN.md`.
pub mod conformance_v1;

/// Hybrid conformance verdict: V0, then cyclic_v1 past V0 join/cycle limits.
pub mod hybrid_v1;
/// One set of ownership programs for every compiler, with expected verdicts.
pub mod ownership_programs_v1;
/// Random ownership programs whose verdict comes from a separate flow analysis.
pub mod random_ownership_v1;

pub mod cleanup_inventory_v1;
/// Drop elaboration and memory strategy (zero-GC bridge for AOT backends).
pub mod drop_plan_v1;
pub mod dynamic_cleanup_v1;

/// Restricted explicit channel move escrow lowering for independently checked CFGs.
pub mod channel_send_v1;

/// Strict source/type witness attestation layered over canonical MIR V0 (#31).
pub mod master_evidence_v1;

/// Conservative dual-check for the V0/cyclic semantically identical subset (#31).
pub mod master_dual_v1;

/// Hot swap / hot upgrade / hot loading: ownership-contract compatibility across
/// replaceable actor seams and an exhaustive generation-fenced handover model
/// (whitepaper 69).
pub mod actor_upgrade_v1;

/// Correct-by-construction actor protocols (inspired by Par / Wadler's
/// "Propositions as Sessions"): session types, duality, Gay-Hole subtyping
/// for hot swap, guarded recursion, tree-shaped topologies.
pub mod session_v1;

/// Incremental L3 cross-check: content-addressed per-function verdict cache.
pub mod verdict_cache_v1;

/// Zero-overhead static debug sidecar emitter (`atto.debug.metadata.v1`).
pub mod debug_metadata_v1;
