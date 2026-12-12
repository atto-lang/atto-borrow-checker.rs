//! Correct-by-construction actor protocols: session types with duality,
//! subtyping, guarded recursion and tree-shaped topologies.
//!
//! Inspired by Par (github.com/faiface/par-lang), which brings Wadler's
//! "Propositions as Sessions" (classical linear logic as session types) into
//! a language: linear types enforce the session discipline, and a tree-like
//! communication structure rules out deadlocks. AttoLang adapts the parts
//! that fit its actor/ownership model:
//!
//! - **Session types** describe an actor conversation from one endpoint:
//!   send or receive a payload, choose or offer a labelled branch, end, or
//!   recurse. A payload carries its ownership [`Mode`] (from
//!   `actor_upgrade_v1`), so linearity of messages is the same accounting as
//!   the zero-GC drop plan: a moved payload is consumed exactly once.
//! - **Duality**: client and actor speak dual types; [`compatible`] holds when
//!   the client's type is a subtype of the dual of the actor's.
//! - **Subtyping** (Gay & Hole, coinductive over recursion): an endpoint may
//!   be replaced by one that *offers more* branches and *chooses fewer*.
//!   This is the precise hot-upgrade rule ([`substitutable`]): a new actor
//!   version is safe for every client of the old one iff new <: old.
//!   Payload modes must match exactly (no ownership variance).
//! - **Guarded recursion** ([`well_formed`]): every recursion variable sits
//!   behind at least one communication, so a protocol cannot spin silently.
//! - **Tree-shaped topology** ([`acyclic_topology`]): the undirected graph of
//!   session links between actors must be a forest; a cycle is where
//!   circular waits (deadlocks) come from.
//!
//! These checks are static model checks over declared protocols. They do not
//! prove that a backend's mailbox implementation follows the declared type;
//! that is the compiler's L3 export obligation.

use std::collections::{BTreeMap, BTreeSet};

use crate::actor_upgrade_v1::{Mode, Payload};

/// A session type, from one endpoint's point of view.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Session {
    /// Send a payload, then continue.
    Send(Payload, Box<Session>),
    /// Receive a payload, then continue.
    Recv(Payload, Box<Session>),
    /// Internal choice: this endpoint picks one label.
    Choose(BTreeMap<String, Session>),
    /// External choice: this endpoint accepts any of these labels.
    Offer(BTreeMap<String, Session>),
    End,
    /// `Rec(x, body)` binds `x` in `body`; `Var(x)` loops back.
    Rec(String, Box<Session>),
    Var(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionError {
    pub code: &'static str,
    /// Path of labels / steps from the root to the problem.
    pub at: String,
}

fn err(code: &'static str, at: &str) -> SessionError {
    return SessionError {
        code,
        at: at.to_string(),
    };
}

/// The other endpoint's view of the same conversation.
pub fn dual(s: &Session) -> Session {
    return match s {
        Session::Send(p, k) => Session::Recv(p.clone(), Box::new(dual(k))),
        Session::Recv(p, k) => Session::Send(p.clone(), Box::new(dual(k))),
        Session::Choose(m) => Session::Offer(m.iter().map(|(l, k)| (l.clone(), dual(k))).collect()),
        Session::Offer(m) => Session::Choose(m.iter().map(|(l, k)| (l.clone(), dual(k))).collect()),
        Session::End => Session::End,
        Session::Rec(x, b) => Session::Rec(x.clone(), Box::new(dual(b))),
        Session::Var(x) => Session::Var(x.clone()),
    };
}

/// Well-formedness: closed (no free variables), guarded recursion, valid
/// payloads (no borrows crossing an actor boundary; moves require Send),
/// non-empty choices.
pub fn well_formed(s: &Session) -> Result<(), SessionError> {
    fn go(s: &Session, bound: &mut Vec<(String, bool)>, at: &str) -> Result<(), SessionError> {
        match s {
            Session::Send(p, k) | Session::Recv(p, k) => {
                if p.mode == Mode::Borrow {
                    return Err(err("E_SESSION_BORROW_PAYLOAD", at));
                }
                if p.mode == Mode::Move && !p.send {
                    return Err(err("E_SESSION_SEND_REQUIRED", at));
                }
                // Communication guards every enclosing recursion variable.
                let mut guarded: Vec<(String, bool)> =
                    bound.iter().map(|(x, _)| (x.clone(), true)).collect();
                return go(k, &mut guarded, &format!("{at}."));
            }
            Session::Choose(m) | Session::Offer(m) => {
                if m.is_empty() {
                    return Err(err("E_SESSION_EMPTY_CHOICE", at));
                }
                for (label, k) in m {
                    // A branch selection is itself a communication: it guards.
                    let mut guarded: Vec<(String, bool)> =
                        bound.iter().map(|(x, _)| (x.clone(), true)).collect();
                    go(k, &mut guarded, &format!("{at}{label}/"))?;
                }
                return Ok(());
            }
            Session::End => return Ok(()),
            Session::Rec(x, b) => {
                bound.push((x.clone(), false));
                let r = go(b, bound, at);
                bound.pop();
                return r;
            }
            Session::Var(x) => {
                return match bound.iter().rev().find(|(y, _)| y == x) {
                    None => Err(err("E_SESSION_FREE_VARIABLE", at)),
                    Some((_, false)) => Err(err("E_SESSION_UNGUARDED_RECURSION", at)),
                    Some((_, true)) => Ok(()),
                };
            }
        }
    }
    return go(s, &mut Vec::new(), "");
}

/// Substitute one level of recursion: `Rec(x, b)` -> `b[x := Rec(x, b)]`.
fn unfold(s: &Session) -> Session {
    fn subst(s: &Session, x: &str, with: &Session) -> Session {
        return match s {
            Session::Var(y) if y == x => with.clone(),
            Session::Var(_) | Session::End => s.clone(),
            Session::Rec(y, _) if y == x => s.clone(), // shadowed
            Session::Rec(y, b) => Session::Rec(y.clone(), Box::new(subst(b, x, with))),
            Session::Send(p, k) => Session::Send(p.clone(), Box::new(subst(k, x, with))),
            Session::Recv(p, k) => Session::Recv(p.clone(), Box::new(subst(k, x, with))),
            Session::Choose(m) => Session::Choose(
                m.iter()
                    .map(|(l, k)| (l.clone(), subst(k, x, with)))
                    .collect(),
            ),
            Session::Offer(m) => Session::Offer(
                m.iter()
                    .map(|(l, k)| (l.clone(), subst(k, x, with)))
                    .collect(),
            ),
        };
    }
    let mut cur = s.clone();
    // Well-formed types have guarded recursion, so this terminates.
    while let Session::Rec(x, b) = &cur {
        cur = subst(b, x, &cur);
    }
    return cur;
}

/// Gay & Hole subtyping `a <: b`: `a` can be used wherever `b` is expected.
/// Offer is covariant in labels (may offer more), Choose contravariant (may
/// choose fewer). Payloads must match exactly: ownership is invariant.
pub fn subtype(a: &Session, b: &Session) -> Result<(), SessionError> {
    fn go(
        a: &Session,
        b: &Session,
        assumed: &mut BTreeSet<(String, String)>,
        at: &str,
        fuel: &mut usize,
    ) -> Result<(), SessionError> {
        *fuel = fuel
            .checked_sub(1)
            .ok_or_else(|| err("E_SESSION_BUDGET", at))?;
        // Coinduction: a pair seen before (under recursion) is assumed related.
        if matches!(a, Session::Rec(..)) || matches!(b, Session::Rec(..)) {
            let key = (format!("{a:?}"), format!("{b:?}"));
            if !assumed.insert(key) {
                return Ok(());
            }
            return go(&unfold(a), &unfold(b), assumed, at, fuel);
        }
        match (a, b) {
            (Session::End, Session::End) => Ok(()),
            (Session::Send(pa, ka), Session::Send(pb, kb))
            | (Session::Recv(pa, ka), Session::Recv(pb, kb)) => {
                if pa != pb {
                    return Err(err("E_SESSION_PAYLOAD_MISMATCH", at));
                }
                go(ka, kb, assumed, &format!("{at}."), fuel)
            }
            (Session::Offer(ma), Session::Offer(mb)) => {
                // `a` must offer at least everything `b` offers.
                for (label, kb) in mb {
                    let Some(ka) = ma.get(label) else {
                        return Err(err("E_SESSION_MISSING_OFFER", &format!("{at}{label}")));
                    };
                    go(ka, kb, assumed, &format!("{at}{label}/"), fuel)?;
                }
                Ok(())
            }
            (Session::Choose(ma), Session::Choose(mb)) => {
                // `a` may only choose labels `b` could choose.
                for (label, ka) in ma {
                    let Some(kb) = mb.get(label) else {
                        return Err(err("E_SESSION_UNEXPECTED_CHOICE", &format!("{at}{label}")));
                    };
                    go(ka, kb, assumed, &format!("{at}{label}/"), fuel)?;
                }
                Ok(())
            }
            _ => Err(err("E_SESSION_SHAPE_MISMATCH", at)),
        }
    }
    well_formed(a)?;
    well_formed(b)?;
    return go(a, b, &mut BTreeSet::new(), "", &mut 100_000);
}

/// A client and an actor can talk without getting stuck: the client's type
/// is a subtype of the dual of the actor's type.
pub fn compatible(client: &Session, actor: &Session) -> Result<(), SessionError> {
    return subtype(client, &dual(actor));
}

/// Hot swap: the new actor version can replace the old one for every client
/// written against the old protocol, by construction.
pub fn substitutable(new_actor: &Session, old_actor: &Session) -> Result<(), SessionError> {
    return subtype(new_actor, old_actor);
}

/// Session links between actors must form a forest (tree-shaped
/// communication). A cycle is the precondition for a circular wait.
/// Returns the first link that closes a cycle.
pub fn acyclic_topology(actors: usize, links: &[(usize, usize)]) -> Result<(), (usize, usize)> {
    let mut parent: Vec<usize> = (0..actors).collect();
    fn find(parent: &mut [usize], mut x: usize) -> usize {
        while parent[x] != x {
            parent[x] = parent[parent[x]];
            x = parent[x];
        }
        return x;
    }
    for &(a, b) in links {
        if a >= actors || b >= actors || a == b {
            return Err((a, b));
        }
        let (ra, rb) = (find(&mut parent, a), find(&mut parent, b));
        if ra == rb {
            return Err((a, b));
        }
        parent[ra] = rb;
    }
    return Ok(());
}
