use atto_borrow_checker::mir_v1::*;
use atto_borrow_checker::{BorrowKind, Op, Traits};

struct Resolver {
    calls: usize,
    allow: bool,
}
impl WaitEvidenceResolver for Resolver {
    fn attest_complete(&mut self, _: &MirFunction, _: &WaitCensus) -> bool {
        self.calls += 1;
        self.allow
    }
}

// Synthetic model fixtures, not a production compiler resolver.
fn fixture(kind: BorrowKind, release_first: bool) -> (MirFunction, WaitCensus) {
    let producer = Producer {
        compiler_git_sha: "a".repeat(40),
        source_sha256: "b".repeat(64),
        source_unit_id: 1,
        function_id: 2,
    };
    let init = Op::Init {
        owner: 1,
        traits: Traits {
            is_copy: false,
            is_send: false,
        },
    };
    let borrow = Op::Borrow {
        owner: 1,
        loan: 7,
        kind,
    };
    let end = Op::EndBorrow { loan: 7 };
    let ops = if release_first {
        vec![init, borrow, end, Op::Suspend, Op::Return]
    } else {
        vec![init, borrow, Op::Suspend, end, Op::Return]
    };
    let instructions: Vec<_> = ops
        .into_iter()
        .enumerate()
        .map(|(i, operation)| Instruction {
            instruction_id: i as u64 + 1,
            source_node_id: i as u64 + 101,
            effect: expected_effect(&operation),
            operation,
        })
        .collect();
    let sites = instructions
        .iter()
        .enumerate()
        .map(|(ordinal, op)| WaitSite {
            block: 0,
            ordinal,
            instruction_id: op.instruction_id,
            source_node_id: op.source_node_id,
            effect: if op.effect == Effect::Suspension {
                WaitEffect::MayWait
            } else {
                WaitEffect::NoWait
            },
        })
        .collect();
    let mir = MirFunction {
        version: CONTRACT_VERSION.into(),
        producer: producer.clone(),
        entry: 0,
        expected_instruction_ids: instructions.iter().map(|op| op.instruction_id).collect(),
        blocks: vec![MirBlock {
            id: 0,
            instructions,
            successors: vec![],
        }],
    };
    (mir, WaitCensus { producer, sites })
}

#[test]
fn ordinary_release_before_wait_is_required_for_both_loan_kinds() {
    for kind in [BorrowKind::Shared, BorrowKind::Mutable] {
        for release_first in [false, true] {
            let (mir, census) = fixture(kind, release_first);
            let mut resolver = Resolver {
                calls: 0,
                allow: true,
            };
            let result = verify_mir_wait_census_v1(&mir, &census, &mut resolver);
            if release_first {
                assert!(result.is_ok(), "{result:?}");
                assert_eq!(resolver.calls, 1);
            } else {
                assert!(
                    matches!(result, Err(WaitCensusError::Canonical(MirError::Unsafe(d)))
                    if d.code == "E_SUSPEND_WITH_LIVE_LOAN")
                );
                assert_eq!(resolver.calls, 0);
            }
        }
    }
}

#[test]
fn hidden_unknown_or_mislowered_wait_fails_before_resolver() {
    let (mir, original) = fixture(BorrowKind::Mutable, true);
    for (index, effect, code) in [
        (1, WaitEffect::MayWait, "E_WAIT_EFFECT_LOWERING"),
        (2, WaitEffect::MayWait, "E_WAIT_EFFECT_LOWERING"),
        (4, WaitEffect::MayWait, "E_WAIT_EFFECT_LOWERING"),
        (3, WaitEffect::NoWait, "E_WAIT_EFFECT_LOWERING"),
        (3, WaitEffect::Unknown, "E_WAIT_EFFECT_UNKNOWN"),
    ] {
        let mut census = original.clone();
        census.sites[index].effect = effect;
        let mut resolver = Resolver {
            calls: 0,
            allow: true,
        };
        assert_eq!(
            verify_mir_wait_census_v1(&mir, &census, &mut resolver),
            Err(WaitCensusError::Site {
                instruction_id: index as u64 + 1,
                code
            })
        );
        assert_eq!(resolver.calls, 0);
    }
}

#[test]
fn exact_site_and_producer_identity_and_complete_inventory() {
    let (mir, original) = fixture(BorrowKind::Shared, true);
    for mutation in 0..7 {
        let mut census = original.clone();
        match mutation {
            0 => {
                census.sites.pop();
            }
            1 => census.sites.push(census.sites[0].clone()),
            2 => census.sites[0].block = 1,
            3 => census.sites[0].ordinal = 1,
            4 => census.sites[0].source_node_id += 1,
            5 => census.producer.function_id += 1,
            6 => {
                let mut extra = census.sites[0].clone();
                extra.instruction_id = 999;
                census.sites.push(extra);
            }
            _ => unreachable!(),
        }
        let mut resolver = Resolver {
            calls: 0,
            allow: true,
        };
        assert!(verify_mir_wait_census_v1(&mir, &census, &mut resolver).is_err());
        assert_eq!(resolver.calls, 0);
    }
    let mut reordered = original.clone();
    reordered.sites.reverse(); // record storage order has no semantic meaning
    let mut resolver = Resolver {
        calls: 0,
        allow: true,
    };
    assert!(verify_mir_wait_census_v1(&mir, &reordered, &mut resolver).is_ok());
    assert_eq!(resolver.calls, 1);
}

#[test]
fn independent_attestation_cannot_be_omitted() {
    let (mir, census) = fixture(BorrowKind::Shared, true);
    let mut resolver = Resolver {
        calls: 0,
        allow: false,
    };
    assert_eq!(
        verify_mir_wait_census_v1(&mir, &census, &mut resolver),
        Err(WaitCensusError::Invalid("E_WAIT_CENSUS_UNATTESTED"))
    );
    assert_eq!(resolver.calls, 1);
}
