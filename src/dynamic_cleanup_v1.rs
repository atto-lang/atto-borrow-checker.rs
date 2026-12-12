//! Reference cleanup ledger for dynamically ordered owned resources.
//!
//! This models a single activation/continuation, not actual destructors,
//! compiler admission, actor mailbox settlement, or a guest runtime.
//! The caller must supply a unique frame identity and independently verified
//! ownership events. Copy-only values are not registered. The existing
//! static MIR cleanup gate is deliberately unchanged.

use crate::OwnerId;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResourceId {
    frame: u64,
    generation: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Resource {
    pub owner: OwnerId,
    pub id: ResourceId,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Running,
    Unwinding,
    Retired,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    InvalidIdentity,
    DuplicateOwner,
    MissingOwner,
    Capacity,
    GenerationExhausted,
    WrongPhase,
    DropPending,
    WrongDrop,
    LiveResources,
}

/// Non-cloneable ledger; one pending destructor at a time. A Resource is
/// a model identity, not authority to free memory or authenticate a callback.
#[derive(Debug)]
pub struct CleanupLedger {
    frame: u64,
    next_generation: u64,
    phase: Phase,
    live: Vec<Resource>,
    pending: Option<Resource>,
}

impl CleanupLedger {
    pub fn new(frame: u64) -> Result<Self, Error> {
        if frame == 0 {
            return Err(Error::InvalidIdentity);
        }
        Ok(Self {
            frame,
            next_generation: 1,
            phase: Phase::Running,
            live: Vec::new(),
            pending: None,
        })
    }

    fn require_idle(&self, phase: Phase) -> Result<(), Error> {
        if self.phase != phase {
            return Err(Error::WrongPhase);
        }
        if self.pending.is_some() {
            return Err(Error::DropPending);
        }
        Ok(())
    }

    fn position(&self, owner: OwnerId) -> Result<usize, Error> {
        self.live
            .iter()
            .position(|resource| resource.owner == owner)
            .ok_or(Error::MissingOwner)
    }

    fn require_fresh_owner(&self, owner: OwnerId) -> Result<(), Error> {
        if owner == 0 {
            return Err(Error::InvalidIdentity);
        }
        if self.live.iter().any(|resource| resource.owner == owner) {
            return Err(Error::DuplicateOwner);
        }
        Ok(())
    }

    /// Register an acquisition only after successful initialization.
    /// Reusing a lexical owner slot creates a fresh dynamic identity.
    pub fn acquire(&mut self, owner: OwnerId) -> Result<ResourceId, Error> {
        self.require_idle(Phase::Running)?;
        self.require_fresh_owner(owner)?;
        if self.live.len() >= crate::MAX_OWNERS {
            return Err(Error::Capacity);
        }
        let next = self
            .next_generation
            .checked_add(1)
            .ok_or(Error::GenerationExhausted)?;
        let id = ResourceId {
            frame: self.frame,
            generation: self.next_generation,
        };
        self.live.push(Resource { owner, id });
        self.next_generation = next;
        Ok(id)
    }

    /// A move changes the owning slot, never the acquisition position.
    pub fn move_owner(&mut self, from: OwnerId, into: OwnerId) -> Result<(), Error> {
        self.require_idle(Phase::Running)?;
        let position = self.position(from)?;
        self.require_fresh_owner(into)?;
        self.live[position].owner = into;
        Ok(())
    }

    /// Remove only after an external transfer has actually committed.
    /// This does not authorize or implement a mailbox transaction.
    pub fn transfer_committed(&mut self, owner: OwnerId) -> Result<Resource, Error> {
        self.require_idle(Phase::Running)?;
        let position = self.position(owner)?;
        Ok(self.live.remove(position))
    }

    /// Explicit early destruction may target any live owner. The caller
    /// must acknowledge its physical completion before any further event.
    pub fn begin_explicit_drop(&mut self, owner: OwnerId) -> Result<Resource, Error> {
        self.require_idle(Phase::Running)?;
        let position = self.position(owner)?;
        let resource = self.live.remove(position);
        self.pending = Some(resource);
        Ok(resource)
    }

    /// Stop acquisitions, moves and transfers before return/unwind cleanup.
    pub fn begin_unwind(&mut self) -> Result<(), Error> {
        self.require_idle(Phase::Running)?;
        self.phase = Phase::Unwinding;
        Ok(())
    }

    /// Begin destruction of the newest surviving dynamic acquisition.
    pub fn begin_next_drop(&mut self) -> Result<Option<Resource>, Error> {
        self.require_idle(Phase::Unwinding)?;
        self.pending = self.live.pop();
        Ok(self.pending)
    }

    /// Acknowledge physical disposal, not just scheduling a destructor.
    /// A wrong, stale, or foreign-frame identity leaves the ledger unchanged.
    pub fn complete_drop(&mut self, id: ResourceId) -> Result<(), Error> {
        if self.pending.map(|resource| resource.id) != Some(id) {
            return Err(Error::WrongDrop);
        }
        self.pending = None;
        Ok(())
    }

    pub fn finish(&mut self) -> Result<(), Error> {
        self.require_idle(Phase::Unwinding)?;
        if !self.live.is_empty() {
            return Err(Error::LiveResources);
        }
        self.phase = Phase::Retired;
        Ok(())
    }

    pub fn live_resources(&self) -> &[Resource] {
        &self.live
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drain(ledger: &mut CleanupLedger) -> Vec<Resource> {
        ledger.begin_unwind().unwrap();
        let mut dropped = Vec::new();
        while let Some(resource) = ledger.begin_next_drop().unwrap() {
            ledger.complete_drop(resource.id).unwrap();
            dropped.push(resource);
        }
        ledger.finish().unwrap();
        dropped
    }

    #[test]
    fn every_three_owner_acquisition_order_is_reversed() {
        for order in [
            [1, 2, 3],
            [1, 3, 2],
            [2, 1, 3],
            [2, 3, 1],
            [3, 1, 2],
            [3, 2, 1],
        ] {
            let mut ledger = CleanupLedger::new(1).unwrap();
            let acquired: Vec<_> = order
                .iter()
                .map(|&owner| Resource {
                    owner,
                    id: ledger.acquire(owner).unwrap(),
                })
                .collect();
            assert_eq!(
                drain(&mut ledger),
                acquired.into_iter().rev().collect::<Vec<_>>()
            );
            assert_eq!(ledger.begin_unwind(), Err(Error::WrongPhase));
        }
    }

    #[test]
    fn move_reacquisition_and_transfer_preserve_resource_identity() {
        let mut ledger = CleanupLedger::new(1).unwrap();
        let first = ledger.acquire(1).unwrap();
        let second = ledger.acquire(2).unwrap();
        ledger.move_owner(1, 3).unwrap();
        let third = ledger.acquire(1).unwrap();
        assert_ne!(first, third);
        assert_eq!(
            ledger.transfer_committed(2).unwrap(),
            Resource {
                owner: 2,
                id: second
            }
        );
        assert_eq!(
            drain(&mut ledger),
            [
                Resource {
                    owner: 1,
                    id: third
                },
                Resource {
                    owner: 3,
                    id: first
                }
            ]
        );
    }

    #[test]
    fn explicit_drop_requires_completion_and_slot_reuse_is_fresh() {
        let mut ledger = CleanupLedger::new(1).unwrap();
        let old = ledger.acquire(1).unwrap();
        assert_eq!(ledger.begin_explicit_drop(1).unwrap().id, old);
        assert_eq!(ledger.acquire(1), Err(Error::DropPending));
        assert_eq!(ledger.begin_unwind(), Err(Error::DropPending));
        ledger.complete_drop(old).unwrap();
        let new = ledger.acquire(1).unwrap();
        assert_ne!(old, new);
        ledger.begin_unwind().unwrap();
        assert_eq!(ledger.begin_next_drop().unwrap().unwrap().id, new);
        assert_eq!(ledger.complete_drop(old), Err(Error::WrongDrop));
        assert_eq!(ledger.finish(), Err(Error::DropPending));
        ledger.complete_drop(new).unwrap();
        assert_eq!(ledger.complete_drop(new), Err(Error::WrongDrop));
        ledger.finish().unwrap();
    }

    #[test]
    fn partial_initialization_and_foreign_acknowledgment_fail_closed() {
        let mut ledger = CleanupLedger::new(1).unwrap();
        let first = ledger.acquire(1).unwrap();
        let mut other = CleanupLedger::new(2).unwrap();
        let foreign = other.acquire(1).unwrap();
        // Failed initialization of owner 2 was never registered.
        assert_eq!(ledger.move_owner(2, 3), Err(Error::MissingOwner));
        ledger.begin_unwind().unwrap();
        assert_eq!(ledger.acquire(2), Err(Error::WrongPhase));
        assert_eq!(ledger.finish(), Err(Error::LiveResources));
        assert_eq!(ledger.begin_next_drop().unwrap().unwrap().id, first);
        assert_eq!(ledger.complete_drop(foreign), Err(Error::WrongDrop));
        assert_eq!(ledger.begin_next_drop(), Err(Error::DropPending));
        ledger.complete_drop(first).unwrap();
        assert_eq!(ledger.begin_next_drop(), Ok(None));
        ledger.finish().unwrap();
    }

    #[test]
    fn invalid_transitions_and_capacity_leave_state_unchanged() {
        assert_eq!(CleanupLedger::new(0).unwrap_err(), Error::InvalidIdentity);
        let mut ledger = CleanupLedger::new(1).unwrap();
        for owner in 1..=crate::MAX_OWNERS as OwnerId {
            ledger.acquire(owner).unwrap();
        }
        let before = ledger.live_resources().to_vec();
        assert_eq!(ledger.acquire(0), Err(Error::InvalidIdentity));
        assert_eq!(ledger.acquire(1), Err(Error::DuplicateOwner));
        assert_eq!(
            ledger.acquire(crate::MAX_OWNERS as OwnerId + 1),
            Err(Error::Capacity)
        );
        assert_eq!(ledger.move_owner(1, 2), Err(Error::DuplicateOwner));
        assert_eq!(ledger.transfer_committed(0), Err(Error::MissingOwner));
        assert_eq!(ledger.live_resources(), before);
        assert_eq!(drain(&mut ledger).len(), crate::MAX_OWNERS);
    }

    #[test]
    fn exhausted_generation_does_not_register_a_resource() {
        let mut ledger = CleanupLedger::new(1).unwrap();
        ledger.next_generation = u64::MAX;
        assert_eq!(ledger.acquire(1), Err(Error::GenerationExhausted));
        assert!(ledger.live_resources().is_empty());
    }
}
