//! Bounded differential test of the actual canonical verifier, not a runtime proof.
use atto_borrow_checker::{
    verify_paired_sends_v1, Block, Op, OwnerId, Program, SendTicketId, Traits,
};

#[derive(Clone, Copy, Debug)]
enum Event {
    Commit(usize, usize),
    Abort(usize, usize),
    Read(usize),
    Drop(usize),
    Suspend,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Pending,
    Local,
    Gone,
}

const OWNERS: [OwnerId; 2] = [2, 5];
const TICKETS: [SendTicketId; 2] = [3, 6];

fn operation(event: Event) -> Op {
    match event {
        Event::Commit(o, t) => Op::ActorSendCommitOwned {
            owner: OWNERS[o],
            ticket: TICKETS[t],
        },
        Event::Abort(o, t) => Op::ActorSendAbortOwned {
            owner: OWNERS[o],
            ticket: TICKETS[t],
        },
        Event::Read(o) => Op::Read { owner: OWNERS[o] },
        Event::Drop(o) => Op::Drop { owner: OWNERS[o] },
        Event::Suspend => Op::Suspend,
    }
}

// Independent two-owner linear reference. A ticket is affine and bound to
// one prepared owner. Abort returns escrow to local ownership, not source.
fn expected(events: &[Event]) -> Option<Vec<OwnerId>> {
    let mut phase = [Phase::Pending; 2];
    for &event in events {
        match event {
            Event::Commit(o, t) | Event::Abort(o, t) => {
                if o != t || phase[t] != Phase::Pending {
                    return None;
                }
                phase[o] = if matches!(event, Event::Commit(..)) {
                    Phase::Gone
                } else {
                    Phase::Local
                };
            }
            Event::Read(o) => {
                if phase[o] != Phase::Local {
                    return None;
                }
            }
            Event::Drop(o) => {
                if phase[o] != Phase::Local {
                    return None;
                }
                phase[o] = Phase::Gone;
            }
            Event::Suspend => {}
        }
    }
    if phase.contains(&Phase::Pending) {
        return None;
    }
    Some(
        (0..2)
            .rev()
            .filter(|&i| phase[i] == Phase::Local)
            .map(|i| OWNERS[i])
            .collect(),
    )
}

fn actual(events: &[Event]) -> Option<Vec<OwnerId>> {
    let mut operations = Vec::new();
    for (&owner, &ticket) in OWNERS.iter().zip(&TICKETS) {
        let source = owner - 1;
        operations.extend([
            Op::Init {
                owner: source,
                traits: Traits {
                    is_copy: false,
                    is_send: true,
                },
            },
            Op::Move {
                from: source,
                into: owner,
            },
            Op::ActorSendPrepare { owner, ticket },
        ]);
    }
    operations.extend(events.iter().copied().map(operation));
    operations.push(Op::Return);
    verify_paired_sends_v1(&Program {
        entry: 0,
        blocks: vec![Block {
            id: 0,
            operations,
            successors: vec![],
        }],
    })
    .ok()
    .map(|proof| proof.cleanup_by_exit[&0].clone())
}

fn walk(alphabet: &[Event], trace: &mut Vec<Event>, depth: usize, counts: &mut [usize; 2]) {
    let oracle = expected(trace);
    assert_eq!(actual(trace), oracle, "trace={trace:?}");
    counts[usize::from(oracle.is_some())] += 1;
    if depth == 0 {
        return;
    }
    for &event in alphabet {
        trace.push(event);
        walk(alphabet, trace, depth - 1, counts);
        trace.pop();
    }
}

#[test]
fn paired_settlement_matches_independent_linear_oracle() {
    let mut alphabet = vec![Event::Suspend];
    for owner in 0..2 {
        alphabet.extend([Event::Read(owner), Event::Drop(owner)]);
        for ticket in 0..2 {
            alphabet.extend([Event::Commit(owner, ticket), Event::Abort(owner, ticket)]);
        }
    }
    let mut counts = [0; 2];
    walk(&alphabet, &mut Vec::new(), 4, &mut counts);
    assert_eq!(counts.iter().sum::<usize>(), 30_941);
    assert_eq!(counts, [30_685, 256]);
    eprintln!(
        "PAIRED_SETTLEMENT_LINEAR: rejected={} accepted={}",
        counts[0], counts[1]
    );
}

#[test]
fn paired_wire_roundtrip_preserves_both_identities() {
    use atto_borrow_checker::wire_v1::{decode_op, encode_op, parse_json, WireOp};
    for op in [
        operation(Event::Commit(0, 0)),
        operation(Event::Abort(1, 1)),
    ] {
        match decode_op(&encode_op(&op), "test").unwrap() {
            WireOp::Op(decoded) => assert_eq!(decoded, op),
            WireOp::UnknownEffect { .. } => panic!("paired event lost"),
        }
    }
    let missing_owner = parse_json(r#"{"op":"ActorSendCommitOwned","ticket":3}"#).unwrap();
    assert!(decode_op(&missing_owner, "test").is_err());
}

#[test]
fn drop_plan_releases_only_matching_escrow() {
    use atto_borrow_checker::drop_plan_v1::{plan, ExitDrop};
    let mut operations = vec![
        Op::Init {
            owner: 2,
            traits: Traits {
                is_copy: false,
                is_send: true,
            },
        },
        Op::ActorSendPrepare {
            owner: 2,
            ticket: 3,
        },
    ];
    for event in [Event::Commit(0, 0), Event::Abort(0, 0), Event::Commit(1, 0)] {
        operations.truncate(2);
        operations.extend([operation(event), Op::Return]);
        let result = plan(&Program {
            entry: 0,
            blocks: vec![Block {
                id: 0,
                operations: operations.clone(),
                successors: vec![],
            }],
        });
        match event {
            Event::Commit(0, 0) => assert!(result.unwrap().exit_drops[&0].is_empty()),
            Event::Abort(0, 0) => assert_eq!(
                result.unwrap().exit_drops[&0],
                vec![ExitDrop {
                    owner: 2,
                    flagged: false
                }]
            ),
            _ => assert_eq!(result.unwrap_err(), "E_CHANNEL_SEND_OWNER_MISMATCH"),
        }
    }
}
