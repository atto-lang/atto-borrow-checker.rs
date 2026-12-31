//! Structural obligations for monomorphized typed MIR. This is an opt-in,
//! bounded profile with explicitly guarded recursion. A type fact alone grants no runtime authority.
use super::*;
use std::collections::BTreeMap;

/// Except for OwnedLink, indices reference earlier nodes in the same table. An aggregate includes
/// every field, enum alternative, closure capture and destructor dependency.
/// Use WorkerLocal for thread-affine cleanup, including implicit destructors.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Shape {
    Scalar,
    Aggregate(Vec<usize>),
    /// Owned, movable state with unsynchronized interior mutation.
    Cell(usize),
    /// Nullable, uniquely owned indirection. The only permitted back edge.
    /// The adapter must prove finite acyclic values, movable storage and
    /// correct deallocation. A raw pointer or reference cannot use this form.
    OwnedLink(usize),
    /// An owned resource with no cross-heap relocation contract.
    ActorLocal(usize),
    /// Explicitly immutable backing with an independently retained lifetime.
    RetainedRead(usize),
    WorkerLocal,
    Borrowed,
    Opaque,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Properties {
    pub send: bool,
    pub sync: bool,
    /// Candidate for a move. Domain, allocator and policy checks still apply.
    pub actor_move: bool,
    /// Candidate for a retained read. Publication still requires a lease.
    pub actor_read: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    Budget,
    InvalidEdge,
    Producer,
    Inventory,
    SendMismatch(u64),
    ActorMoveDenied(u64),
    Unattested,
    Wait(WaitCensusError),
    Transfer(TransferCensusError),
}

/// Greatest fixed point over finite values. The empty owned link terminates
/// recursion. Starting with all candidates, propagate each lost permission
/// to parents. Each node changes at most four times, even on a cycle.
pub fn derive(nodes: &[Shape]) -> Result<Vec<Properties>, Error> {
    let mut remaining = MAX_MIR_OPERATIONS
        .checked_sub(nodes.len())
        .ok_or(Error::Budget)?;
    let top = Properties {
        send: true,
        sync: true,
        actor_move: true,
        actor_read: true,
    };
    let mut facts = vec![top; nodes.len()];
    let mut parents = vec![Vec::new(); nodes.len()];
    let mut pending = Vec::new();
    for (i, node) in nodes.iter().enumerate() {
        let edges: &[usize] = match node {
            Shape::Aggregate(ids) => {
                remaining = remaining.checked_sub(ids.len()).ok_or(Error::Budget)?;
                ids
            }
            Shape::OwnedLink(id)
            | Shape::Cell(id)
            | Shape::ActorLocal(id)
            | Shape::RetainedRead(id) => std::slice::from_ref(id),
            _ => &[],
        };
        for &id in edges {
            if id >= nodes.len() || (id >= i && !matches!(node, Shape::OwnedLink(_))) {
                return Err(Error::InvalidEdge);
            }
            parents[id].push(i);
        }
        facts[i] = match node {
            Shape::Scalar | Shape::Aggregate(_) | Shape::RetainedRead(_) => top,
            Shape::OwnedLink(_) => Properties {
                actor_read: false,
                ..top
            },
            Shape::Cell(_) => Properties {
                send: true,
                actor_move: true,
                ..Properties::default()
            },
            Shape::ActorLocal(_) => Properties {
                send: true,
                sync: true,
                ..Properties::default()
            },
            Shape::Borrowed | Shape::WorkerLocal | Shape::Opaque => Properties::default(),
        };
        if facts[i] != top {
            pending.push(i)
        }
    }
    while let Some(child) = pending.pop() {
        let f = facts[child];
        for &parent in &parents[child] {
            let before = facts[parent];
            let mut next = before;
            if matches!(nodes[parent], Shape::RetainedRead(_)) {
                if !(f.send && f.sync && f.actor_read) {
                    next = Properties::default();
                }
            } else {
                next.send &= f.send;
                next.sync &= f.sync;
                next.actor_move &= f.actor_move;
                next.actor_read &= f.actor_read;
            }
            if before != next {
                facts[parent] = next;
                pending.push(parent);
            }
        }
    }
    Ok(facts)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Inventory {
    pub producer: Producer,
    pub nodes: Vec<Shape>,
    /// Exactly one root for each Init. Moves and copies inherit that root.
    /// The key is the MIR instruction ID, not the source variable name.
    pub roots: BTreeMap<u64, usize>,
}

/// Trusted adapter must reconstruct roots, aliases, resource kinds, all
/// implicit fields and cleanup from independent typed source evidence.
/// In particular, check the actual operand type at each prepare after moves.
pub trait ShapeResolver {
    fn attest_shapes(&mut self, function: &MirFunction, inventory: &Inventory) -> bool;
}

/// Compose the structural gate with the canonical paired-send, wait and
/// mobile-frame checks. Only the final result represents the combined proof.
pub fn verify(
    function: &MirFunction,
    inventory: &Inventory,
    waits: &WaitCensus,
    transfers: &TransferCensus,
    resolver: &mut (impl ShapeResolver + WaitEvidenceResolver + TransferEvidenceResolver),
) -> Result<Proof, Error> {
    if inventory.producer != function.producer {
        return Err(Error::Producer);
    }
    if inventory.roots.len() > MAX_MIR_OPERATIONS {
        return Err(Error::Budget);
    }
    let facts = derive(&inventory.nodes)?;
    validate_and_lower(function).map_err(|e| Error::Wait(WaitCensusError::Canonical(e)))?;
    // Block storage order need not match dominance order. Resolve the
    // single-definition owner graph once, including uses on sibling paths.
    let mut movable = BTreeMap::new();
    let mut derived = BTreeMap::<crate::OwnerId, Vec<crate::OwnerId>>::new();
    let mut sends = Vec::new();
    let mut used = 0;
    for instruction in function.blocks.iter().flat_map(|block| &block.instructions) {
        let id = instruction.instruction_id;
        let root = || {
            inventory
                .roots
                .get(&id)
                .and_then(|i| facts.get(*i))
                .ok_or(Error::Inventory)
        };
        match instruction.operation {
            Op::Init { owner, traits } => {
                if root()?.send != traits.is_send {
                    return Err(Error::SendMismatch(id));
                }
                movable.insert(owner, root()?.actor_move);
                used += 1;
            }
            Op::Move { from, into }
            | Op::Copy { from, into }
            | Op::DeepCopy { from, into, .. }
            | Op::Freeze { from, into, .. }
            | Op::CopyThrough {
                owner: from, into, ..
            } => {
                derived.entry(from).or_default().push(into);
            }
            Op::CriticalCopyI64 { into, .. } => {
                movable.insert(into, true);
            }
            Op::ActorSendPrepare { owner, .. } => sends.push((owner, id)),
            _ => {}
        }
    }
    if used != inventory.roots.len() {
        return Err(Error::Inventory);
    }
    let mut pending: Vec<_> = movable.keys().copied().collect();
    while let Some(owner) = pending.pop() {
        if let Some(children) = derived.remove(&owner) {
            let allowed = movable[&owner];
            for child in children {
                if movable.insert(child, allowed).is_some() {
                    return Err(Error::Inventory);
                }
                pending.push(child);
            }
        }
    }
    for (owner, id) in sends {
        if movable.get(&owner) != Some(&true) {
            return Err(Error::ActorMoveDenied(id));
        }
    }
    if !resolver.attest_shapes(function, inventory) {
        return Err(Error::Unattested);
    }
    verify_mir_domain_transfers_v1(function, transfers, resolver).map_err(Error::Transfer)?;
    verify_mobile_task_v1(function, waits, resolver).map_err(Error::Wait)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn recursive_list_is_movable_but_its_owned_link_cannot_be_shared() {
        use Shape::*;
        let f = derive(&[Scalar, OwnedLink(2), Aggregate(vec![0, 1]), RetainedRead(2)]).unwrap();
        assert!(f[2].send && f[2].sync && f[2].actor_move && !f[2].actor_read);
        assert_eq!(f[3], Properties::default());
        assert_eq!(derive(&[OwnedLink(1)]), Err(Error::InvalidEdge));
        assert_eq!(derive(&[Aggregate(vec![0])]), Err(Error::InvalidEdge));
    }

    #[test]
    fn mutually_recursive_types_propagate_confinement_in_both_directions() {
        use Shape::*;
        for leaf in [Opaque, Borrowed, WorkerLocal] {
            let f = derive(&[
                OwnedLink(4),
                Aggregate(vec![0]),
                OwnedLink(1),
                leaf,
                Aggregate(vec![2, 3]),
            ])
            .unwrap();
            assert!(f.iter().all(|x| *x == Properties::default()));
        }
        let f = derive(&[OwnedLink(3), Scalar, ActorLocal(1), Aggregate(vec![0, 2])]).unwrap();
        assert!(f[0].send && f[0].sync && !f[0].actor_move);
    }

    #[test]
    fn long_recursive_chain_converges_without_stack_recursion() {
        let mut nodes: Vec<_> = (1..=20000).map(Shape::OwnedLink).collect();
        nodes.push(Shape::Aggregate(vec![0]));
        let f = derive(&nodes).unwrap();
        assert!(f.iter().all(|x| x.send && !x.actor_read));
    }

    struct Evidence(bool);
    impl ShapeResolver for Evidence {
        fn attest_shapes(&mut self, _: &MirFunction, _: &Inventory) -> bool {
            self.0
        }
    }
    impl WaitEvidenceResolver for Evidence {
        fn attest_complete(&mut self, _: &MirFunction, _: &WaitCensus) -> bool {
            true
        }
    }
    impl TransferEvidenceResolver for Evidence {
        fn attest_complete(&mut self, _: &MirFunction, _: &TransferCensus) -> bool {
            true
        }
    }
    #[test]
    fn shared_reads_require_the_entire_reachable_graph() {
        use Shape::*;
        let f = derive(&[
            Scalar,
            Cell(0),
            Aggregate(vec![0, 1]),
            RetainedRead(2),
            ActorLocal(0),
            RetainedRead(4),
            RetainedRead(0),
        ])
        .unwrap();
        assert!(f[2].send && f[2].actor_move && !f[2].sync);
        assert_eq!(f[3], Properties::default());
        assert!(f[4].send && f[4].sync && !f[4].actor_move);
        assert_eq!(f[5], Properties::default());
        assert!(f[6].actor_read);
    }
    #[test]
    fn invalid_or_excessive_graphs_fail_closed() {
        assert_eq!(derive(&[Shape::Cell(0)]), Err(Error::InvalidEdge));
        assert_eq!(
            derive(&[Shape::Scalar, Shape::Aggregate(vec![0; MAX_MIR_OPERATIONS])]),
            Err(Error::Budget)
        );
        let mut chain = vec![Shape::WorkerLocal];
        for i in 0..20000 {
            chain.push(Shape::Aggregate(vec![i, i]));
        }
        assert!(!derive(&chain).unwrap().last().unwrap().send);
    }
    #[test]
    fn check_claims_before_worker_migration() {
        let (f, w) = super::super::mobile_tests::frame(
            true,
            Op::Freeze {
                from: 1,
                into: 2,
                deep_proven: true,
            },
        );
        let t = TransferCensus {
            producer: f.producer.clone(),
            sites: vec![],
        };
        let mut inventory = Inventory {
            producer: f.producer.clone(),
            nodes: vec![Shape::Scalar, Shape::Aggregate(vec![0])],
            roots: BTreeMap::from([(1, 1)]),
        };
        let check = |i: &Inventory| verify(&f, i, &w, &t, &mut Evidence(true));
        check(&inventory).unwrap();
        assert_eq!(
            verify(&f, &inventory, &w, &t, &mut Evidence(false)),
            Err(Error::Unattested)
        );
        for bad in [Shape::WorkerLocal, Shape::Opaque, Shape::Borrowed] {
            inventory.nodes[0] = bad;
            assert_eq!(check(&inventory), Err(Error::SendMismatch(1)));
        }
        inventory.nodes[0] = Shape::Scalar;
        inventory.roots.insert(42, 0);
        assert_eq!(check(&inventory), Err(Error::Inventory));
        inventory.roots.clear();
        assert_eq!(check(&inventory), Err(Error::Inventory));
        inventory.producer.function_id += 1;
        assert_eq!(check(&inventory), Err(Error::Producer));
    }
    #[test]
    fn worker_send_does_not_authorize_mail() {
        let (mut f, t) = super::super::domain_transfer_tests::fixture();
        // Move from an earlier block stored after the send blocks.
        let mut init = f.blocks[0].instructions[0].clone();
        if let Op::Init { owner, .. } = &mut init.operation {
            *owner = 9;
        }
        f.blocks[0].instructions[0].instruction_id = 7;
        f.blocks[0].instructions[0].source_node_id = 107;
        f.blocks[0].instructions[0].operation = Op::Move { from: 9, into: 1 };
        f.blocks.push(MirBlock {
            id: 4,
            instructions: vec![init],
            successors: vec![1],
        });
        f.entry = 4;
        f.expected_instruction_ids.push(7);
        let mut w = WaitCensus {
            producer: f.producer.clone(),
            sites: vec![],
        };
        for b in &f.blocks {
            for (ordinal, i) in b.instructions.iter().enumerate() {
                w.sites.push(WaitSite {
                    block: b.id,
                    ordinal,
                    instruction_id: i.instruction_id,
                    source_node_id: i.source_node_id,
                    effect: WaitEffect::NoWait,
                });
            }
        }
        let mut inventory = Inventory {
            producer: f.producer.clone(),
            nodes: vec![Shape::Scalar, Shape::ActorLocal(0)],
            roots: BTreeMap::from([(1, 1)]),
        };
        assert_eq!(
            verify(&f, &inventory, &w, &t, &mut Evidence(true)),
            Err(Error::ActorMoveDenied(2))
        );
        inventory.nodes[1] = Shape::Aggregate(vec![0]);
        verify(&f, &inventory, &w, &t, &mut Evidence(true)).unwrap();
        let mut missing = t.clone();
        missing.sites.pop();
        assert!(matches!(
            verify(&f, &inventory, &w, &missing, &mut Evidence(true)),
            Err(Error::Transfer(_))
        ));
    }
}
