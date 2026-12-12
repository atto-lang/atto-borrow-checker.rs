//! Session types for actor protocols: duality, subtyping (hot swap),
//! guarded recursion, topology. Host model tests.

use std::collections::BTreeMap;

use atto_borrow_checker::actor_upgrade_v1::{Mode, Payload};
use atto_borrow_checker::session_v1::{
    acyclic_topology, compatible, dual, substitutable, subtype, well_formed, Session,
};

fn p(mode: Mode, layout: u64) -> Payload {
    return Payload {
        mode,
        send: true,
        layout,
    };
}

fn send(pl: Payload, k: Session) -> Session {
    return Session::Send(pl, Box::new(k));
}
fn recv(pl: Payload, k: Session) -> Session {
    return Session::Recv(pl, Box::new(k));
}
fn offer(branches: &[(&str, Session)]) -> Session {
    return Session::Offer(
        branches
            .iter()
            .map(|(l, s)| (l.to_string(), s.clone()))
            .collect(),
    );
}
fn choose(branches: &[(&str, Session)]) -> Session {
    return Session::Choose(
        branches
            .iter()
            .map(|(l, s)| (l.to_string(), s.clone()))
            .collect(),
    );
}
fn rec(x: &str, body: Session) -> Session {
    return Session::Rec(x.to_string(), Box::new(body));
}
fn var(x: &str) -> Session {
    return Session::Var(x.to_string());
}

const ORDER: u64 = 0xA;
const PRICE: u64 = 0xB;

/// A long-lived pricing actor: repeatedly offers `quote` (receive a moved
/// order, send a copied price) or `stop`.
fn pricing_v1() -> Session {
    return rec(
        "loop",
        offer(&[
            (
                "quote",
                recv(
                    p(Mode::Move, ORDER),
                    send(p(Mode::Copy, PRICE), var("loop")),
                ),
            ),
            ("stop", Session::End),
        ]),
    );
}

/// v2 adds a `bulk_quote` branch; existing branches are unchanged.
fn pricing_v2() -> Session {
    return rec(
        "loop",
        offer(&[
            (
                "quote",
                recv(
                    p(Mode::Move, ORDER),
                    send(p(Mode::Copy, PRICE), var("loop")),
                ),
            ),
            (
                "bulk_quote",
                recv(p(Mode::Move, 0xC), send(p(Mode::Copy, PRICE), var("loop"))),
            ),
            ("stop", Session::End),
        ]),
    );
}

/// A client: quote once, then stop.
fn client() -> Session {
    return choose(&[(
        "quote",
        send(
            p(Mode::Move, ORDER),
            recv(p(Mode::Copy, PRICE), choose(&[("stop", Session::End)])),
        ),
    )]);
}

#[test]
fn duality_is_an_involution() {
    for s in [pricing_v1(), pricing_v2(), client()] {
        assert_eq!(dual(&dual(&s)), s);
    }
}

#[test]
fn a_client_and_its_actor_are_compatible_by_construction() {
    assert_eq!(compatible(&client(), &pricing_v1()), Ok(()));
    assert_eq!(compatible(&client(), &pricing_v2()), Ok(()));
}

#[test]
fn hot_swap_rule_new_may_offer_more_never_less() {
    // Offering an extra branch is a safe upgrade for every old client.
    assert_eq!(substitutable(&pricing_v2(), &pricing_v1()), Ok(()));
    // Rolling back to v1 would strand clients that use bulk_quote.
    assert_eq!(
        substitutable(&pricing_v1(), &pricing_v2())
            .unwrap_err()
            .code,
        "E_SESSION_MISSING_OFFER"
    );
}

#[test]
fn changing_payload_ownership_is_never_a_subtype() {
    // Moved order becomes copied: leak / double free across the swap.
    let copied = rec(
        "loop",
        offer(&[
            (
                "quote",
                recv(
                    p(Mode::Copy, ORDER),
                    send(p(Mode::Copy, PRICE), var("loop")),
                ),
            ),
            ("stop", Session::End),
        ]),
    );
    assert_eq!(
        substitutable(&copied, &pricing_v1()).unwrap_err().code,
        "E_SESSION_PAYLOAD_MISMATCH"
    );
}

#[test]
fn a_client_choosing_a_branch_the_actor_lacks_is_rejected() {
    let bulk_client = choose(&[("bulk_quote", send(p(Mode::Move, 0xC), Session::End))]);
    assert_eq!(
        compatible(&bulk_client, &pricing_v1()).unwrap_err().code,
        "E_SESSION_UNEXPECTED_CHOICE"
    );
}

#[test]
fn protocol_shape_mismatch_is_rejected() {
    // Actor expects to receive first; this client also waits to receive.
    let waiting = recv(p(Mode::Copy, PRICE), Session::End);
    let actor = recv(p(Mode::Move, ORDER), Session::End);
    assert_eq!(
        compatible(&waiting, &actor).unwrap_err().code,
        "E_SESSION_SHAPE_MISMATCH"
    );
}

#[test]
fn well_formedness_guards_recursion_and_payloads() {
    assert_eq!(well_formed(&pricing_v1()), Ok(()));
    assert_eq!(
        well_formed(&rec("x", var("x"))).unwrap_err().code,
        "E_SESSION_UNGUARDED_RECURSION"
    );
    assert_eq!(
        well_formed(&var("x")).unwrap_err().code,
        "E_SESSION_FREE_VARIABLE"
    );
    assert_eq!(
        well_formed(&send(p(Mode::Borrow, 1), Session::End))
            .unwrap_err()
            .code,
        "E_SESSION_BORROW_PAYLOAD"
    );
    let not_send = Payload {
        mode: Mode::Move,
        send: false,
        layout: 1,
    };
    assert_eq!(
        well_formed(&send(not_send, Session::End)).unwrap_err().code,
        "E_SESSION_SEND_REQUIRED"
    );
    assert_eq!(
        well_formed(&Session::Offer(BTreeMap::new()))
            .unwrap_err()
            .code,
        "E_SESSION_EMPTY_CHOICE"
    );
}

#[test]
fn recursive_subtyping_is_coinductive_and_terminates() {
    // Equal infinite protocols relate; differently unrolled ones too.
    assert_eq!(subtype(&pricing_v1(), &pricing_v1()), Ok(()));
    let unrolled_once = offer(&[
        (
            "quote",
            recv(
                p(Mode::Move, ORDER),
                send(p(Mode::Copy, PRICE), pricing_v1()),
            ),
        ),
        ("stop", Session::End),
    ]);
    assert_eq!(subtype(&unrolled_once, &pricing_v1()), Ok(()));
    assert_eq!(subtype(&pricing_v1(), &unrolled_once), Ok(()));
}

#[test]
fn tree_shaped_topologies_pass_and_cycles_are_reported() {
    // ingress - pricing, ingress - inventory, inventory - payment: a tree.
    assert_eq!(acyclic_topology(4, &[(0, 1), (0, 2), (2, 3)]), Ok(()));
    // payment links back to ingress: a cycle, the shape of a circular wait.
    assert_eq!(
        acyclic_topology(4, &[(0, 1), (0, 2), (2, 3), (3, 0)]),
        Err((3, 0))
    );
    assert_eq!(acyclic_topology(2, &[(0, 0)]), Err((0, 0)));
    assert_eq!(acyclic_topology(2, &[(0, 5)]), Err((0, 5)));
}
