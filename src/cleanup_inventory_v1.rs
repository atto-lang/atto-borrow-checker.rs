//! Exact typed-MIR cleanup lowering inventory for a restricted V0 profile.
//!
//! This compares an independently collected emitted-event inventory with
//! canonical obligations. It does not inspect machine code, authenticate the
//! emitter, or execute a destructor. No cyclic, exceptional, shared, actor,
//! copy-only or suspension effects are admitted by this initial profile.

use std::collections::BTreeMap;

use crate::master_evidence_v1::{verify_strict, EvidenceResolver, StrictError};
use crate::mir_v1::MirFunction;
use crate::ownership_bang_v1::BangManifest;
use crate::{BlockId, Op, OwnerId, Proof};

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Action {
    Acquire(OwnerId),
    Move { from: OwnerId, into: OwnerId },
    DropAndAcknowledge(OwnerId),
    ExitDrain(Vec<OwnerId>),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Site {
    pub block: BlockId,
    pub instruction_id: u64,
    pub source_node_id: u64,
    pub action: Action,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Error {
    Strict(StrictError),
    Unsupported { instruction_id: u64 },
    MissingExit(BlockId),
    InventoryBudget,
    InventoryMismatch,
}

/// Derive obligations only after the existing strict checker accepts. The
/// resolver must independently attest compiler provenance. A successful
/// result authorizes no guest execution by itself.
pub fn expected_inventory(
    function: &MirFunction,
    manifest: &BangManifest,
    resolver: &mut dyn EvidenceResolver,
) -> Result<Vec<Site>, Error> {
    let proof = verify_strict(function, manifest, resolver).map_err(Error::Strict)?;
    inventory_from_proof(function, &proof)
}

fn inventory_from_proof(function: &MirFunction, proof: &Proof) -> Result<Vec<Site>, Error> {
    let mut sites = Vec::new();
    let blocks: BTreeMap<_, _> = function.blocks.iter().map(|b| (b.id, b)).collect();
    for block in blocks.values() {
        for instruction in &block.instructions {
            let action = match &instruction.operation {
                Op::Init { owner, traits } if !traits.is_copy => Action::Acquire(*owner),
                Op::Move { from, into } => Action::Move {
                    from: *from,
                    into: *into,
                },
                Op::Drop { owner } => Action::DropAndAcknowledge(*owner),
                Op::Return => Action::ExitDrain(
                    proof
                        .cleanup_by_exit
                        .get(&block.id)
                        .ok_or(Error::MissingExit(block.id))?
                        .clone(),
                ),
                Op::Read { .. }
                | Op::Write { .. }
                | Op::Borrow { .. }
                | Op::ReadThrough { .. }
                | Op::WriteThrough { .. }
                | Op::EndBorrow { .. } => continue,
                // Never silently erase an operation with unknown cleanup
                // effects. In particular, Copy is not treated as ownership.
                _ => {
                    return Err(Error::Unsupported {
                        instruction_id: instruction.instruction_id,
                    });
                }
            };
            sites.push(Site {
                block: block.id,
                instruction_id: instruction.instruction_id,
                source_node_id: instruction.source_node_id,
                action,
            });
        }
    }
    Ok(sites)
}

/// Compare actual submitted sites in canonical block-ID/instruction order.
/// A backend must collect these from lowered instructions, independently
/// of this expected inventory. Reject omissions, extra effects, duplicates,
/// wrong ownership roots, wrong source identities and wrong drop order.
pub fn verify_inventory(
    function: &MirFunction,
    manifest: &BangManifest,
    resolver: &mut dyn EvidenceResolver,
    emitted: &[Site],
) -> Result<(), Error> {
    if emitted.len() > crate::MAX_OPERATIONS
        || emitted.iter().any(|site| {
            matches!(&site.action, Action::ExitDrain(owners) if owners.len() > crate::MAX_OWNERS)
        })
    {
        return Err(Error::InventoryBudget);
    }
    let expected = expected_inventory(function, manifest, resolver)?;
    if expected != emitted {
        return Err(Error::InventoryMismatch);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::master_evidence_v1::EvidenceRequest;
    use crate::mir_v1::{expected_effect, Instruction, MirBlock, Producer, CONTRACT_VERSION};
    use crate::ownership_bang_v1::CONTRACT_VERSION as BANG_VERSION;
    use crate::Traits;

    // Host test stub only: not an authenticated compiler resolver.
    struct TestResolver;
    impl EvidenceResolver for TestResolver {
        fn prove(&mut self, _: &Producer, _: &EvidenceRequest) -> bool {
            true
        }
    }

    fn init(owner: OwnerId, is_copy: bool) -> Op {
        Op::Init {
            owner,
            traits: Traits {
                is_copy,
                is_send: false,
            },
        }
    }

    fn typed(ops: Vec<Op>) -> MirFunction {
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
        MirFunction {
            version: CONTRACT_VERSION.into(),
            producer: Producer {
                compiler_git_sha: "a".repeat(40),
                source_sha256: "b".repeat(64),
                source_unit_id: 1,
                function_id: 2,
            },
            entry: 0,
            expected_instruction_ids: instructions.iter().map(|i| i.instruction_id).collect(),
            blocks: vec![MirBlock {
                id: 0,
                instructions,
                successors: vec![],
            }],
        }
    }

    fn manifest() -> BangManifest {
        BangManifest {
            version: BANG_VERSION.into(),
            sites: vec![],
            source_bang_instruction_ids: vec![],
        }
    }

    fn site(id: u64, action: Action) -> Site {
        Site {
            block: 0,
            instruction_id: id,
            source_node_id: id + 100,
            action,
        }
    }

    #[test]
    fn exact_inventory_preserves_acquisition_order_across_move() {
        let function = typed(vec![
            init(1, false),
            init(2, false),
            Op::Move { from: 1, into: 3 },
            Op::Return,
        ]);
        let emitted = vec![
            site(1, Action::Acquire(1)),
            site(2, Action::Acquire(2)),
            site(3, Action::Move { from: 1, into: 3 }),
            site(4, Action::ExitDrain(vec![2, 3])),
        ];
        assert_eq!(
            verify_inventory(&function, &manifest(), &mut TestResolver, &emitted),
            Ok(())
        );
        let mut wrong = emitted.clone();
        wrong[3].action = Action::ExitDrain(vec![3, 2]);
        assert_eq!(
            verify_inventory(&function, &manifest(), &mut TestResolver, &wrong),
            Err(Error::InventoryMismatch)
        );
        wrong = emitted.clone();
        wrong.remove(2);
        assert_eq!(
            verify_inventory(&function, &manifest(), &mut TestResolver, &wrong),
            Err(Error::InventoryMismatch)
        );
        wrong = emitted.clone();
        wrong[2].source_node_id += 1;
        assert_eq!(
            verify_inventory(&function, &manifest(), &mut TestResolver, &wrong),
            Err(Error::InventoryMismatch)
        );
        wrong = emitted.clone();
        wrong.push(emitted[0].clone());
        assert_eq!(
            verify_inventory(&function, &manifest(), &mut TestResolver, &wrong),
            Err(Error::InventoryMismatch)
        );
    }

    #[test]
    fn early_drop_is_not_repeated_at_exit() {
        let function = typed(vec![
            init(1, false),
            init(2, false),
            Op::Drop { owner: 1 },
            Op::Return,
        ]);
        let emitted = vec![
            site(1, Action::Acquire(1)),
            site(2, Action::Acquire(2)),
            site(3, Action::DropAndAcknowledge(1)),
            site(4, Action::ExitDrain(vec![2])),
        ];
        assert_eq!(
            verify_inventory(&function, &manifest(), &mut TestResolver, &emitted),
            Ok(())
        );
    }

    #[test]
    fn unsupported_effects_do_not_get_a_cleanup_inventory() {
        let function = typed(vec![init(1, true), Op::Return]);
        assert_eq!(
            expected_inventory(&function, &manifest(), &mut TestResolver),
            Err(Error::Unsupported { instruction_id: 1 })
        );
        let function = typed(vec![init(1, false), Op::Suspend, Op::Return]);
        assert_eq!(
            expected_inventory(&function, &manifest(), &mut TestResolver),
            Err(Error::Unsupported { instruction_id: 2 })
        );
    }

    #[test]
    fn unsafe_or_incomplete_mir_cannot_produce_obligations() {
        let function = typed(vec![Op::Read { owner: 1 }, Op::Return]);
        assert!(matches!(
            expected_inventory(&function, &manifest(), &mut TestResolver),
            Err(Error::Strict(_))
        ));
        let mut function = typed(vec![init(1, false), Op::Return]);
        function.expected_instruction_ids.pop();
        assert!(matches!(
            expected_inventory(&function, &manifest(), &mut TestResolver),
            Err(Error::Strict(_))
        ));
    }
}
