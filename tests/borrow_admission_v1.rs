//! The reference checker and `stdlib/core/borrow_admission.atto` in
//! atto-common-source must allow the same steps in the same loan states.
//! Both sides test against one table; this is the checker's side.
use atto_borrow_checker::{verify, Block, BorrowKind, Op, Program, Traits};
use std::collections::BTreeSet;

const TABLE: &str = include_str!("../conformance/borrow-admission-v1/decisions.tsv");
const OWNER: u32 = 1;
const WRITE_LOAN: u32 = 50;
const NEW_LOAN: u32 = 99;

fn accepted(steps: &[Op]) -> bool {
    let mut operations = steps.to_vec();
    operations.push(Op::Return);
    verify(&Program {
        entry: 0,
        blocks: vec![Block {
            id: 0,
            operations,
            successors: vec![],
        }],
    })
    .is_ok()
}

fn lend(loan: u32, kind: BorrowKind) -> Op {
    Op::Borrow {
        owner: OWNER,
        loan,
        kind,
    }
}

/// Every order in which a program could try to reach the state.
fn ways(readers: u32, writer: bool, live: bool) -> Vec<Vec<Op>> {
    let shared: Vec<Op> = (0..readers)
        .map(|n| lend(10 + n, BorrowKind::Shared))
        .collect();
    let exclusive: Vec<Op> = writer
        .then(|| lend(WRITE_LOAN, BorrowKind::Mutable))
        .into_iter()
        .collect();
    let gone: Vec<Op> = (!live)
        .then_some(Op::Drop { owner: OWNER })
        .into_iter()
        .collect();
    [
        [&shared, &exclusive, &gone],
        [&exclusive, &shared, &gone],
        [&gone, &shared, &exclusive],
        [&gone, &exclusive, &shared],
    ]
    .map(|parts| {
        let mut steps = vec![Op::Init {
            owner: OWNER,
            traits: Traits {
                is_copy: false,
                is_send: false,
            },
        }];
        steps.extend(parts.into_iter().flatten().cloned());
        steps
    })
    .to_vec()
}

/// Loans still open after `step`, closed so that only `step` can be refused.
fn closing(readers: u32, writer: bool, step: &str) -> Vec<Op> {
    let mut open: Vec<u32> = (0..readers).map(|n| 10 + n).collect();
    open.extend(writer.then_some(WRITE_LOAN));
    match step {
        "lend_read" | "lend_write" => open.push(NEW_LOAN),
        "end_read" => open.retain(|loan| *loan != 10),
        "end_write" => open.retain(|loan| *loan != WRITE_LOAN),
        _ => {}
    }
    open.into_iter()
        .map(|loan| Op::EndBorrow { loan })
        .collect()
}

#[test]
fn the_checker_agrees_with_the_shared_table() {
    let mut rows = TABLE.lines().filter(|line| !line.starts_with('#'));
    let columns: Vec<&str> = rows.next().unwrap().split('\t').collect();
    let yes = |text: &str| match text {
        "yes" => true,
        "no" => false,
        other => panic!("expected yes or no, found {other:?}"),
    };
    let mut seen = BTreeSet::new();
    for row in rows {
        let cells: Vec<&str> = row.split('\t').collect();
        assert_eq!(cells.len(), columns.len(), "{row}");
        let readers: u32 = cells[0].parse().unwrap();
        let (writer, live) = (yes(cells[1]), yes(cells[2]));
        assert!(
            seen.insert((readers.min(1), readers, writer, live)),
            "{row}"
        );

        let reached: Vec<Vec<Op>> = ways(readers, writer, live)
            .into_iter()
            .filter(|steps| {
                let mut all = steps.clone();
                all.extend(closing(readers, writer, ""));
                accepted(&all)
            })
            .collect();
        assert_eq!(!reached.is_empty(), cells[3] == "reachable", "{row}");

        for (step, cell) in columns.iter().zip(&cells).skip(4) {
            let operation = match *step {
                "lend_read" => lend(NEW_LOAN, BorrowKind::Shared),
                "lend_write" => lend(NEW_LOAN, BorrowKind::Mutable),
                "move" => Op::Move {
                    from: OWNER,
                    into: 2,
                },
                "drop" => Op::Drop { owner: OWNER },
                "end_read" => Op::EndBorrow { loan: 10 },
                "end_write" => Op::EndBorrow { loan: WRITE_LOAN },
                other => panic!("unknown step {other}"),
            };
            for steps in &reached {
                let mut all = steps.clone();
                all.push(operation.clone());
                all.extend(closing(readers, writer, step));
                assert_eq!(accepted(&all), yes(cell), "{step} in state: {row}");
            }
            // Nothing is allowed in a state that no program can reach.
            assert!(!reached.is_empty() || !yes(cell), "{step}: {row}");
        }
    }
    // Every mix of no or some readers, a writer and a live owner is listed.
    let mixes: BTreeSet<_> = seen.iter().map(|(some, _, w, l)| (*some, *w, *l)).collect();
    assert_eq!(mixes.len(), 8);
}
