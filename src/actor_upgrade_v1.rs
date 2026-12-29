//! Hot swap / hot upgrade / hot loading of actors: the master checker's two
//! obligations from "Rapid Deployment Through Hot-Swappable Actors"
//! (atto-lang.github.io whitepaper 69, §4 and §7/§10).
//!
//! 1. **Ownership contract compatibility** ([`check_compatible`]). A hot-loaded
//!    actor version shares an address space with callers built from other
//!    revisions. Every message crossing the replaceable seam has an ownership
//!    signature; old and new versions must agree on who owns and frees each
//!    payload, or a version mix leaks (a `Move` treated as `Copy`) or
//!    double-frees (a `Copy` treated as `Move`) — exactly the failure a
//!    zero-GC runtime cannot paper over. Borrows never cross the seam.
//!    Compatibility is directional: check old caller -> new actor for the
//!    upgrade and new caller -> old actor for rollback.
//!
//! 2. **Generation-fenced handover** ([`check_handover`]). An exhaustive model
//!    checker over the rollout transition system (Stage, Activate, Route,
//!    Admit, Complete, Commit, Quiesce, Revert, Retire) for a bounded number
//!    of generations and in-flight messages. It proves the paper's safety
//!    invariants for the fenced protocol and returns a concrete counterexample
//!    trace for each deliberately broken variant ([`Protocol`]).
//!
//! These are host models with explicit bounds, not proof that any backend's
//! loader, router or storage fence implements the protocol.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};

// ---------------------------------------------------------------------------
// 1. Ownership contracts across a replaceable actor seam
// ---------------------------------------------------------------------------

/// How one payload crosses the actor boundary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Each side keeps and frees its own independent value.
    Copy,
    /// Ownership transfers; the receiver frees it. Requires Send.
    Move,
    /// Deeply frozen shared region; the runtime region reclaims it.
    Share,
    /// A caller-local loan. Never valid across a replaceable seam.
    Borrow,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Payload {
    pub mode: Mode,
    /// Compiler-attested transitive Send of the payload type.
    pub send: bool,
    /// Layout/type fingerprint; equal fingerprints mean the same representation.
    pub layout: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Message {
    pub params: Vec<Payload>,
    pub reply: Option<Payload>,
}

/// The ownership-relevant part of an actor version's contract.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActorContract {
    /// Message id -> signature.
    pub messages: BTreeMap<u32, Message>,
    /// Supervisor control-plane versions this artifact supports.
    pub control_versions: BTreeSet<u32>,
    /// State schema this version writes, and schemas it can read.
    pub state_writes: u32,
    pub state_reads: BTreeSet<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Incompatibility {
    pub code: &'static str,
    pub message: Option<u32>,
    pub param: Option<usize>,
}

fn incompat(code: &'static str, message: Option<u32>, param: Option<usize>) -> Incompatibility {
    return Incompatibility {
        code,
        message,
        param,
    };
}

/// Payload validity on its own: borrows never cross; moves need Send.
fn check_payload(p: &Payload, id: u32, param: Option<usize>, out: &mut Vec<Incompatibility>) {
    if p.mode == Mode::Borrow {
        out.push(incompat("E_UPGRADE_BORROW_ACROSS_SEAM", Some(id), param));
    }
    if p.mode == Mode::Move && !p.send {
        out.push(incompat("E_UPGRADE_SEND_REQUIRED", Some(id), param));
    }
}

/// Sender and receiver must agree on mode (who frees) and representation.
fn check_pair(
    sent: &Payload,
    received: &Payload,
    code: &'static str,
    id: u32,
    param: Option<usize>,
    out: &mut Vec<Incompatibility>,
) {
    if sent.mode != received.mode {
        // Move->Copy leaks the sender's transfer; Copy->Move double-frees;
        // Share<->anything confuses region vs. owner reclamation.
        out.push(incompat(code, Some(id), param));
    } else if sent.layout != received.layout {
        out.push(incompat("E_UPGRADE_LAYOUT_MISMATCH", Some(id), param));
    }
}

/// Directional compatibility: can `caller` (built against its view of the
/// actor) talk to `callee` (the version actually running) and hand over its
/// state? For an upgrade pass (old, new); for rollback pass (new, old).
pub fn check_compatible(caller: &ActorContract, callee: &ActorContract) -> Vec<Incompatibility> {
    let mut out = Vec::new();
    for (&id, sent) in &caller.messages {
        let Some(received) = callee.messages.get(&id) else {
            out.push(incompat("E_UPGRADE_MESSAGE_MISSING", Some(id), None));
            continue;
        };
        if sent.params.len() != received.params.len() {
            out.push(incompat("E_UPGRADE_ARITY", Some(id), None));
            continue;
        }
        for (i, (s, r)) in sent.params.iter().zip(&received.params).enumerate() {
            check_payload(s, id, Some(i), &mut out);
            check_payload(r, id, Some(i), &mut out);
            check_pair(s, r, "E_UPGRADE_OWNERSHIP_MISMATCH", id, Some(i), &mut out);
        }
        // Replies flow callee -> caller.
        match (&received.reply, &sent.reply) {
            (None, None) => {}
            (Some(produced), Some(expected)) => {
                check_payload(produced, id, None, &mut out);
                check_pair(
                    produced,
                    expected,
                    "E_UPGRADE_REPLY_MISMATCH",
                    id,
                    None,
                    &mut out,
                );
            }
            _ => out.push(incompat("E_UPGRADE_REPLY_MISMATCH", Some(id), None)),
        }
    }
    if caller
        .control_versions
        .is_disjoint(&callee.control_versions)
    {
        out.push(incompat("E_UPGRADE_CONTROL_VERSION", None, None));
    }
    // The running version must read the state the previous version wrote.
    if !callee.state_reads.contains(&caller.state_writes) {
        out.push(incompat("E_UPGRADE_STATE_SCHEMA", None, None));
    }
    return out;
}

/// Upgrade old -> new is admissible only if both directions hold while the two
/// versions coexist (canary) and rollback remains possible.
pub fn check_upgrade(old: &ActorContract, new: &ActorContract) -> Vec<Incompatibility> {
    let mut out = check_compatible(old, new);
    for mut i in check_compatible(new, old) {
        i.code = match i.code {
            "E_UPGRADE_STATE_SCHEMA" => "E_UPGRADE_ROLLBACK_STATE_SCHEMA",
            "E_UPGRADE_MESSAGE_MISSING" => "E_UPGRADE_ROLLBACK_MESSAGE_MISSING",
            other => other,
        };
        if !out.contains(&i) {
            out.push(i);
        }
    }
    return out;
}

// ---------------------------------------------------------------------------
// 2. Generation-fenced handover model checker
// ---------------------------------------------------------------------------

/// The handover protocol and deliberately broken variants.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Protocol {
    /// Fresh fencing token per activation; stale commits fail; retire only
    /// when drained and unrouted; route only to an active generation;
    /// revert only to a retained generation.
    Fenced,
    /// Commits are not fenced: an old generation can still write.
    NoWriteFence,
    /// Retire does not wait for in-flight work to drain.
    RetireWithoutDrain,
    /// Routing may publish a generation that is not yet active.
    RouteToUnready,
    /// Revert may target a retired (unloaded) artifact.
    RevertToRetired,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GenStatus {
    Absent,
    Staged,
    Active,
    Draining,
    Retired,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Gen {
    pub status: GenStatus,
    pub inflight: u8,
    pub token: u8,
    /// The artifact's code was unloaded (set on Retire, never cleared).
    pub reclaimed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct World {
    pub gens: Vec<Gen>,
    pub route: Option<usize>,
    pub epoch: u8,
    /// Current storage fencing token (0 = none issued yet).
    pub fence: u8,
    /// Set when a write committed with a stale token (I1 violation).
    pub stale_commit: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Stage(usize),
    Activate(usize),
    Route(usize),
    Admit,
    Complete(usize),
    Commit(usize),
    Quiesce(usize),
    Revert(usize),
    Retire(usize),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bounds {
    pub generations: usize,
    pub max_inflight: u8,
    pub max_tokens: u8,
}

impl Default for Bounds {
    fn default() -> Self {
        return Bounds {
            generations: 3,
            max_inflight: 2,
            max_tokens: 4,
        };
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Violation {
    pub invariant: &'static str,
    /// Shortest action sequence from the initial world to the violation.
    pub trace: Vec<Action>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HandoverReport {
    pub states: usize,
    pub violation: Option<Violation>,
}

/// Initial world: generation 0 is the stable version, active and routed.
fn initial(bounds: &Bounds) -> World {
    let mut gens = vec![
        Gen {
            status: GenStatus::Absent,
            inflight: 0,
            token: 0,
            reclaimed: false,
        };
        bounds.generations
    ];
    gens[0] = Gen {
        status: GenStatus::Active,
        inflight: 0,
        token: 1,
        reclaimed: false,
    };
    return World {
        gens,
        route: Some(0),
        epoch: 1,
        fence: 1,
        stale_commit: false,
    };
}

fn step(w: &World, a: Action, p: Protocol, b: &Bounds) -> Option<World> {
    let mut n = w.clone();
    match a {
        Action::Stage(g) => {
            if w.gens[g].status != GenStatus::Absent {
                return None;
            }
            n.gens[g].status = GenStatus::Staged;
        }
        Action::Activate(g) => {
            if w.gens[g].status != GenStatus::Staged || w.fence >= b.max_tokens {
                return None;
            }
            // A fresh fencing token makes every older generation's writes stale.
            n.fence = w.fence + 1;
            n.gens[g].status = GenStatus::Active;
            n.gens[g].token = n.fence;
        }
        Action::Route(g) => {
            let ok = match p {
                Protocol::RouteToUnready => {
                    matches!(w.gens[g].status, GenStatus::Staged | GenStatus::Active)
                }
                _ => w.gens[g].status == GenStatus::Active,
            };
            if !ok || w.route == Some(g) || w.epoch == u8::MAX {
                return None;
            }
            n.route = Some(g);
            n.epoch = w.epoch + 1;
        }
        Action::Admit => {
            let g = w.route?;
            if w.gens[g].inflight >= b.max_inflight {
                return None;
            }
            n.gens[g].inflight += 1;
        }
        Action::Complete(g) => {
            if w.gens[g].inflight == 0 {
                return None;
            }
            n.gens[g].inflight -= 1;
        }
        Action::Commit(g) => {
            // A turn in progress attempts a durable write.
            if w.gens[g].inflight == 0 {
                return None;
            }
            let fresh = w.gens[g].token == w.fence;
            if !fresh {
                if p == Protocol::NoWriteFence {
                    n.stale_commit = true;
                } else {
                    return None; // fenced: the storage rejects the stale write
                }
            }
        }
        Action::Quiesce(g) => {
            if w.gens[g].status != GenStatus::Active || w.route == Some(g) {
                return None;
            }
            n.gens[g].status = GenStatus::Draining;
        }
        Action::Revert(g) => {
            let ok = match p {
                Protocol::RevertToRetired => {
                    matches!(w.gens[g].status, GenStatus::Draining | GenStatus::Retired)
                }
                _ => w.gens[g].status == GenStatus::Draining,
            };
            if !ok || w.fence >= b.max_tokens {
                return None;
            }
            // Rollback is a new activation with a fresh token, never time travel.
            n.fence = w.fence + 1;
            n.gens[g].status = GenStatus::Active;
            n.gens[g].token = n.fence;
            n.route = Some(g);
            n.epoch = w.epoch.checked_add(1)?;
        }
        Action::Retire(g) => {
            if w.gens[g].status != GenStatus::Draining || w.route == Some(g) {
                return None;
            }
            if p != Protocol::RetireWithoutDrain && w.gens[g].inflight > 0 {
                return None;
            }
            n.gens[g].status = GenStatus::Retired;
            n.gens[g].reclaimed = true;
        }
    }
    return Some(n);
}

/// The whitepaper's safety invariants, checked in every reachable world.
fn violated(w: &World) -> Option<&'static str> {
    if w.stale_commit {
        return Some("I1_SINGLE_WRITER_GENERATION");
    }
    if let Some(g) = w.route {
        if w.gens[g].status != GenStatus::Active {
            return Some("I2_ROUTE_TO_LIVE_GENERATION");
        }
    }
    for gen in &w.gens {
        if gen.reclaimed && matches!(gen.status, GenStatus::Active | GenStatus::Draining) {
            return Some("I4_ROLLBACK_TO_RETAINED");
        }
    }
    for gen in &w.gens {
        if gen.inflight > 0 && !matches!(gen.status, GenStatus::Active | GenStatus::Draining) {
            return Some("I3_NO_RECLAIM_WHILE_REFERENCED");
        }
    }
    return None;
}

fn actions(bounds: &Bounds) -> Vec<Action> {
    let mut all = vec![Action::Admit];
    for g in 0..bounds.generations {
        all.extend([
            Action::Stage(g),
            Action::Activate(g),
            Action::Route(g),
            Action::Complete(g),
            Action::Commit(g),
            Action::Quiesce(g),
            Action::Revert(g),
            Action::Retire(g),
        ]);
    }
    return all;
}

/// Exhaustive breadth-first exploration: every reachable world within
/// `bounds`. Returns the shortest counterexample if any invariant fails.
pub fn check_handover(protocol: Protocol, bounds: &Bounds) -> HandoverReport {
    let start = initial(bounds);
    let all = actions(bounds);
    let mut parent: HashMap<World, Option<(World, Action)>> = HashMap::new();
    parent.insert(start.clone(), None);
    let mut queue = VecDeque::from([start]);
    while let Some(w) = queue.pop_front() {
        if let Some(invariant) = violated(&w) {
            let mut trace = Vec::new();
            let mut cur = w.clone();
            while let Some(Some((prev, action))) = parent.get(&cur).cloned() {
                trace.push(action);
                cur = prev;
            }
            trace.reverse();
            return HandoverReport {
                states: parent.len(),
                violation: Some(Violation { invariant, trace }),
            };
        }
        for &a in &all {
            if let Some(next) = step(&w, a, protocol, bounds) {
                if !parent.contains_key(&next) {
                    parent.insert(next.clone(), Some((w.clone(), a)));
                    queue.push_back(next);
                }
            }
        }
    }
    return HandoverReport {
        states: parent.len(),
        violation: None,
    };
}

// ---------------------------------------------------------------------------
// 3. Field-level state migration (hot upgrade with state)
// ---------------------------------------------------------------------------
//
// Keyed on the deploy descriptor's canonical state string, the input that
// `state_schema_id` hashes (FNV-1a), as emitted by the compilers (llvm #2145):
//
//   atto.actor.state.v1|<Type>|<idx>:<name>:<type>:<mut|let>|...
//
// Rules agreed with the native heap migrator (llvm #2146,
// `atto_actor_heap_migrate_v1`):
// - same name and type: carried over;
// - new name: initialized from the new version's field initializer;
// - removed name: dropped, and an owned (non-scalar) value must run its drop
//   (zero-GC: the migrator calls the drop plan before releasing the old heap);
// - same name, different type: needs an explicit migration handler.
// The runtime does not keep the old heap after migrating, so rollback is
// automatic only if nothing the old version wrote was dropped or retyped.

/// One field of an actor's sealed state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StateField {
    pub index: u32,
    pub name: String,
    pub ty: String,
    pub mutable: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StateSchema {
    pub actor_type: String,
    pub fields: Vec<StateField>,
}

/// Parse `atto.actor.state.v1|<Type>|<idx>:<name>:<type>:<mut|let>|...`.
pub fn parse_state_schema(text: &str) -> Result<StateSchema, &'static str> {
    let mut parts = text.split('|');
    if parts.next() != Some("atto.actor.state.v1") {
        return Err("E_STATE_SCHEMA_VERSION");
    }
    let actor_type = parts
        .next()
        .filter(|t| !t.is_empty())
        .ok_or("E_STATE_SCHEMA_TYPE")?;
    let mut fields: Vec<StateField> = Vec::new();
    for part in parts {
        if part.is_empty() {
            continue; // tolerate a trailing separator
        }
        let cols: Vec<&str> = part.split(':').collect();
        let [idx, name, ty, binding] = cols[..] else {
            return Err("E_STATE_SCHEMA_FIELD");
        };
        let index: u32 = idx.parse().map_err(|_| "E_STATE_SCHEMA_FIELD")?;
        let mutable = match binding {
            "mut" => true,
            "let" => false,
            _ => return Err("E_STATE_SCHEMA_FIELD"),
        };
        if name.is_empty() || ty.is_empty() {
            return Err("E_STATE_SCHEMA_FIELD");
        }
        if fields.iter().any(|f| f.name == name || f.index == index) {
            return Err("E_STATE_SCHEMA_DUPLICATE");
        }
        fields.push(StateField {
            index,
            name: name.to_string(),
            ty: ty.to_string(),
            mutable,
        });
    }
    return Ok(StateSchema {
        actor_type: actor_type.to_string(),
        fields,
    });
}

/// Scalars hold no heap storage; everything else is an owner to drop.
pub fn is_scalar_type(ty: &str) -> bool {
    return matches!(
        ty,
        "i8" | "i16"
            | "i32"
            | "i64"
            | "u8"
            | "u16"
            | "u32"
            | "u64"
            | "int"
            | "uint"
            | "bool"
            | "f32"
            | "f64"
            | "float"
            | "char"
    );
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FieldStep {
    Carry {
        name: String,
        from: u32,
        to: u32,
    },
    Initialize {
        name: String,
        to: u32,
    },
    /// `owned`: the drop plan must release it before the old heap goes.
    Drop {
        name: String,
        from: u32,
        owned: bool,
    },
    /// Same name, different type: an explicit handler must convert it.
    NeedsHandler {
        name: String,
        from_ty: String,
        to_ty: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MigrationPlan {
    pub steps: Vec<FieldStep>,
    /// True when every step is automatic (no explicit handler needed).
    pub automatic: bool,
    /// Rollback after migrating: the old version can be restored from the new
    /// state without a reverse handler (nothing it wrote was lost).
    pub rollback_automatic: bool,
}

impl MigrationPlan {
    /// The subset a native runtime may derive by itself, without an explicit
    /// migrator. This mirrors `derive_plan` in AttoActorDeployV1.c, which
    /// atto-common-source #378 (std/deployment.atto) makes normative: carry
    /// same name and type, initialize new fields, and refuse remove, rename
    /// or retype. A rename shows up here as a Drop plus an Initialize.
    ///
    /// The canonical state string carries no initializers. So a `true` here
    /// still needs the runtime to check that each Initialize has a constant
    /// initializer. `false` is final: the runtime must refuse, or run an
    /// explicit migrator.
    pub fn native_derivable(&self) -> bool {
        self.steps
            .iter()
            .all(|s| matches!(s, FieldStep::Carry { .. } | FieldStep::Initialize { .. }))
    }
}

/// Derive the field-level migration from the old to the new state schema.
pub fn plan_state_migration(old: &str, new: &str) -> Result<MigrationPlan, &'static str> {
    let old = parse_state_schema(old)?;
    let new = parse_state_schema(new)?;
    if old.actor_type != new.actor_type {
        return Err("E_UPGRADE_STATE_ACTOR_TYPE");
    }
    let mut steps = Vec::new();
    for f in &old.fields {
        match new.fields.iter().find(|n| n.name == f.name) {
            Some(n) if n.ty == f.ty => steps.push(FieldStep::Carry {
                name: f.name.clone(),
                from: f.index,
                to: n.index,
            }),
            Some(n) => steps.push(FieldStep::NeedsHandler {
                name: f.name.clone(),
                from_ty: f.ty.clone(),
                to_ty: n.ty.clone(),
            }),
            None => steps.push(FieldStep::Drop {
                name: f.name.clone(),
                from: f.index,
                owned: !is_scalar_type(&f.ty),
            }),
        }
    }
    for n in &new.fields {
        if !old.fields.iter().any(|f| f.name == n.name) {
            steps.push(FieldStep::Initialize {
                name: n.name.clone(),
                to: n.index,
            });
        }
    }
    let automatic = !steps
        .iter()
        .any(|s| matches!(s, FieldStep::NeedsHandler { .. }));
    let rollback_automatic =
        automatic && !steps.iter().any(|s| matches!(s, FieldStep::Drop { .. }));
    return Ok(MigrationPlan {
        steps,
        automatic,
        rollback_automatic,
    });
}
