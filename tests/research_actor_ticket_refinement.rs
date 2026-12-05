//! Differential test of the real V0 ownership verifier, not guest/runtime admission.
//! Two distinct prepared tickets; the reference model contains no checker code.
use atto_borrow_checker::{verify, verify_with_shadow_v0, Block, Op, Program, Traits};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Location {
    Escrow,
    Sender,
    Receiver,
}

fn reference(history: &[u8]) -> Option<Vec<u32>> {
    let mut owners = [Location::Escrow; 2];
    for &event in history {
        match event {
            0..=3 => {
                let i = usize::from(event / 2);
                if owners[i] != Location::Escrow {
                    return None;
                }
                owners[i] = if event % 2 == 0 {
                    Location::Receiver
                } else {
                    Location::Sender
                };
            }
            4..=5 if owners[usize::from(event - 4)] != Location::Sender => return None,
            4..=6 => {}
            _ => unreachable!(),
        }
    }
    if owners.contains(&Location::Escrow) {
        return None;
    }
    // Independent reverse acquisition order for remaining sender owners.
    Some(
        (0..2)
            .rev()
            .filter(|&i| owners[i] == Location::Sender)
            .map(|i| i as u32 + 1)
            .collect(),
    )
}

fn program(history: &[u8]) -> Program {
    let mut operations = vec![];
    for owner in 1..=2 {
        operations.push(Op::Init {
            owner,
            traits: Traits {
                is_copy: false,
                is_send: true,
            },
        });
        operations.push(Op::ActorSendPrepare {
            owner,
            ticket: owner + 10,
        });
    }
    for &event in history {
        operations.push(match event {
            0 | 2 => Op::ActorSendCommit {
                ticket: u32::from(event / 2) + 11,
            },
            1 | 3 => Op::ActorSendAbort {
                ticket: u32::from(event / 2) + 11,
            },
            4 | 5 => Op::Read {
                owner: u32::from(event - 4) + 1,
            },
            6 => Op::Suspend,
            _ => unreachable!(),
        });
    }
    operations.push(Op::Return);
    Program {
        entry: 0,
        blocks: vec![Block {
            id: 0,
            operations,
            successors: vec![],
        }],
    }
}

#[test]
fn every_two_ticket_history_through_four_events_refines_the_abstract_model() {
    let mut frontier = vec![vec![]];
    let (mut cases, mut accepted, mut rejected) = (0, 0, 0);
    for depth in 0..=4 {
        let mut next = vec![];
        for history in frontier {
            let p = program(&history);
            let expected = reference(&history);
            let actual = verify(&p);
            let mut events = vec![];
            let shadow = verify_with_shadow_v0(&p, &mut |event| {
                events.push(event);
                Ok(())
            });
            match expected {
                Some(cleanup) => {
                    let proof = actual.unwrap_or_else(|e| panic!("{history:?}: {e:?}"));
                    assert_eq!(proof.cleanup_by_exit[&0], cleanup, "{history:?}");
                    assert_eq!(shadow.unwrap().cleanup_by_exit[&0], cleanup, "{history:?}");
                    assert_eq!(events.len(), p.blocks[0].operations.len());
                    accepted += 1;
                }
                None => {
                    assert!(actual.is_err(), "unexpected admission: {history:?}");
                    assert!(shadow.is_err(), "unexpected shadow admission: {history:?}");
                    assert!(events.is_empty(), "partial shadow publication: {history:?}");
                    rejected += 1;
                }
            }
            cases += 1;
            if depth < 4 {
                for event in 0..7 {
                    let mut extended = history.clone();
                    extended.push(event);
                    next.push(extended);
                }
            }
        }
        frontier = next;
    }
    assert_eq!(cases, 2801);
    assert_eq!(accepted + rejected, cases);
    assert!(accepted > 0 && rejected > 0);
}
