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

    /// Cancellation can be latched during an in-flight explicit destructor.
    /// This never acknowledges, restarts or discards the pending resource.
    /// Further progress must await the original physical acknowledgment.
    /// Repeated cancellation during unwind is idempotent.
    pub fn request_cancel(&mut self) -> Result<(), Error> {
        match self.phase {
            Phase::Running => {
                self.phase = Phase::Unwinding;
                Ok(())
            }
            Phase::Unwinding => Ok(()),
            Phase::Retired => Err(Error::WrongPhase),
        }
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

#[cfg(test)]
mod differential_tests {
    use super::*;
    use std::collections::{BTreeSet, VecDeque};

    // Independent resource-indexed oracle. A generation's location is
    // unissued (0), an owner slot (1..=3), pending (4), destroyed (5),
    // or transferred (6). Array position, not a mutable stack, defines age.
    #[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
    struct Model {
        phase: u8,
        location: [u8; 4],
    }

    #[derive(Clone, Copy, Debug)]
    enum Command {
        Acquire(u8),
        Move(u8, u8),
        Transfer(u8),
        Drop(u8),
        Unwind,
        Cancel,
        Next,
        Ack(u64, u64),
        Finish,
    }

    impl Model {
        fn step(mut self, command: Command) -> Option<Self> {
            let pending = self.location.iter().position(|&x| x == 4);
            let running = self.phase == 0 && pending.is_none();
            let owner = |slot| self.location.iter().position(|&x| x == slot);
            match command {
                Command::Acquire(slot) if running && owner(slot).is_none() => {
                    let index = owner(0)?;
                    self.location[index] = slot;
                }
                Command::Move(from, into) if running && owner(into).is_none() => {
                    let index = owner(from)?;
                    self.location[index] = into;
                }
                Command::Transfer(slot) if running => {
                    let index = owner(slot)?;
                    self.location[index] = 6;
                }
                Command::Drop(slot) if running => {
                    let index = owner(slot)?;
                    self.location[index] = 4;
                }
                Command::Unwind if running => self.phase = 1,
                Command::Cancel if self.phase != 2 => self.phase = 1,
                Command::Next if self.phase == 1 && pending.is_none() => {
                    if let Some(index) = self.location.iter().rposition(|&x| (1..=3).contains(&x)) {
                        self.location[index] = 4;
                    }
                }
                Command::Ack(frame, generation)
                    if frame == 1 && pending.map(|i| i as u64 + 1) == Some(generation) =>
                {
                    self.location[pending?] = 5;
                }
                Command::Finish
                    if self.phase == 1
                        && pending.is_none()
                        && !self.location.iter().any(|x| (1..=3).contains(x)) =>
                {
                    self.phase = 2;
                }
                _ => return None,
            }
            Some(self)
        }

        fn compare(self, actual: &CleanupLedger) {
            let phase = match self.phase {
                0 => Phase::Running,
                1 => Phase::Unwinding,
                2 => Phase::Retired,
                _ => unreachable!(),
            };
            assert_eq!(actual.phase, phase);
            let expected: Vec<_> = self
                .location
                .iter()
                .enumerate()
                .filter(|(_, slot)| (1..=3).contains(*slot))
                .map(|(i, &slot)| Resource {
                    owner: u32::from(slot),
                    id: ResourceId {
                        frame: 1,
                        generation: i as u64 + 1,
                    },
                })
                .collect();
            assert_eq!(actual.live_resources(), expected);
            let pending = self.location.iter().position(|&slot| slot == 4);
            assert_eq!(
                actual.pending.map(|r| r.id),
                pending.map(|i| ResourceId {
                    frame: 1,
                    generation: i as u64 + 1,
                })
            );
            assert_eq!(
                actual.next_generation,
                self.location.iter().filter(|&&slot| slot != 0).count() as u64 + 1
            );
        }
    }

    fn apply(actual: &mut CleanupLedger, command: Command) -> bool {
        match command {
            Command::Acquire(slot) => actual.acquire(slot.into()).is_ok(),
            Command::Move(from, into) => actual.move_owner(from.into(), into.into()).is_ok(),
            Command::Transfer(slot) => {
                let before = actual
                    .live_resources()
                    .iter()
                    .find(|r| r.owner == u32::from(slot))
                    .copied();
                match actual.transfer_committed(slot.into()) {
                    Ok(resource) => {
                        assert_eq!(Some(resource), before);
                        true
                    }
                    Err(_) => false,
                }
            }
            Command::Drop(slot) => actual.begin_explicit_drop(slot.into()).is_ok(),
            Command::Unwind => actual.begin_unwind().is_ok(),
            Command::Cancel => actual.request_cancel().is_ok(),
            Command::Next => actual.begin_next_drop().is_ok(),
            Command::Ack(frame, generation) => actual
                .complete_drop(ResourceId { frame, generation })
                .is_ok(),
            Command::Finish => actual.finish().is_ok(),
        }
    }

    #[test]
    fn actual_ledger_agrees_with_resource_indexed_fixed_point() {
        let initial = Model {
            phase: 0,
            location: [0; 4],
        };
        let mut commands = vec![
            Command::Unwind,
            Command::Cancel,
            Command::Next,
            Command::Finish,
        ];
        for slot in 1..=3 {
            commands.extend([
                Command::Acquire(slot),
                Command::Transfer(slot),
                Command::Drop(slot),
            ]);
            for into in 1..=3 {
                commands.push(Command::Move(slot, into));
            }
        }
        for frame in [0, 1, 2, u64::MAX] {
            for generation in 0..=5 {
                commands.push(Command::Ack(frame, generation));
            }
            commands.push(Command::Ack(frame, u64::MAX));
        }
        let mut seen = BTreeSet::from([initial]);
        let mut queue = VecDeque::from([(initial, Vec::<Command>::new())]);
        let mut accepted = 0;
        let mut denied = 0;
        while let Some((model, path)) = queue.pop_front() {
            for &command in &commands {
                // The four-generation horizon bounds the oracle, not Rust.
                if matches!(command, Command::Acquire(_)) && !model.location.contains(&0) {
                    continue;
                }
                let mut actual = CleanupLedger::new(1).unwrap();
                for &event in &path {
                    assert!(apply(&mut actual, event));
                }
                model.compare(&actual);
                let expected = model.step(command);
                assert_eq!(
                    apply(&mut actual, command),
                    expected.is_some(),
                    "{model:?} {command:?}"
                );
                if let Some(next) = expected {
                    accepted += 1;
                    next.compare(&actual);
                    if seen.insert(next) {
                        let mut history = path.clone();
                        history.push(command);
                        queue.push_back((next, history));
                    }
                } else {
                    denied += 1;
                    model.compare(&actual);
                }
            }
        }
        assert!(seen.len() > 100 && accepted > 100 && denied > 100);
        println!(
            "CLEANUP_LEDGER_DIFFERENTIAL states={} accepted={accepted} denied={denied}",
            seen.len()
        );
    }
}

#[cfg(test)]
mod cancel_tests {
    use super::*;

    #[test]
    fn cancel_during_explicit_destructor_preserves_pending_identity() {
        let mut ledger = CleanupLedger::new(1).unwrap();
        let oldest = ledger.acquire(1).unwrap();
        let newest = ledger.acquire(2).unwrap();
        assert_eq!(ledger.begin_explicit_drop(1).unwrap().id, oldest);
        ledger.request_cancel().unwrap();
        ledger.request_cancel().unwrap();
        assert_eq!(ledger.begin_next_drop(), Err(Error::DropPending));
        assert_eq!(ledger.finish(), Err(Error::DropPending));
        assert_eq!(ledger.acquire(3), Err(Error::WrongPhase));
        assert_eq!(ledger.complete_drop(newest), Err(Error::WrongDrop));
        ledger.complete_drop(oldest).unwrap();
        assert_eq!(ledger.complete_drop(oldest), Err(Error::WrongDrop));
        assert_eq!(ledger.begin_next_drop().unwrap().unwrap().id, newest);
        ledger.request_cancel().unwrap();
        assert_eq!(ledger.finish(), Err(Error::DropPending));
        ledger.complete_drop(newest).unwrap();
        ledger.finish().unwrap();
        assert_eq!(ledger.request_cancel(), Err(Error::WrongPhase));
    }
}

#[cfg(test)]
mod boundary_identity_tests {
    use super::*;

    #[test]
    fn exhausted_counter_and_foreign_frames_preserve_pending_debt() {
        let mut a = CleanupLedger::new(1).unwrap();
        let mut b = CleanupLedger::new(2).unwrap();
        a.next_generation = u64::MAX - 1;
        b.next_generation = u64::MAX - 1;
        let local = a.acquire(1).unwrap();
        let foreign = b.acquire(1).unwrap();
        assert_eq!(local.generation, foreign.generation);
        assert_ne!(local, foreign);
        assert_eq!(a.next_generation, u64::MAX);
        assert_eq!(a.acquire(2), Err(Error::GenerationExhausted));
        assert_eq!(
            a.live_resources(),
            &[Resource {
                owner: 1,
                id: local
            }]
        );
        a.begin_explicit_drop(1).unwrap();
        b.begin_explicit_drop(1).unwrap();
        a.request_cancel().unwrap();
        let before = a.pending;
        for id in [
            foreign,
            ResourceId {
                frame: 1,
                generation: 0,
            },
            ResourceId {
                frame: 1,
                generation: u64::MAX,
            },
        ] {
            assert_eq!(a.complete_drop(id), Err(Error::WrongDrop));
            assert_eq!(a.pending, before);
            assert_eq!(a.finish(), Err(Error::DropPending));
        }
        a.complete_drop(local).unwrap();
        assert_eq!(a.complete_drop(local), Err(Error::WrongDrop));
        assert_eq!(a.next_generation, u64::MAX);
        a.finish().unwrap();
        assert_eq!(b.pending.unwrap().id, foreign);
        b.complete_drop(foreign).unwrap();
        assert_eq!(b.acquire(1), Err(Error::GenerationExhausted));
    }
}

#[cfg(test)]
mod issued_interleaving_tests {
    use super::*;

    // All shuffles of two independently ordered eight-event lifecycles.
    // Each frame has two generations, including cancellation during an
    // explicit pending destructor. Only actually issued IDs are replayed.
    const STEPS: usize = 8;

    fn replay(schedule: &[usize], rejected: &mut usize, accepted: &mut usize) {
        let mut ledgers = [
            CleanupLedger::new(1).unwrap(),
            CleanupLedger::new(2).unwrap(),
        ];
        let mut issued: [Vec<ResourceId>; 2] = [Vec::new(), Vec::new()];
        let mut cursors = [0; 2];
        for &which in schedule {
            let ledger = &mut ledgers[which];
            match cursors[which] {
                0 => issued[which].push(ledger.acquire(1).unwrap()),
                1 => issued[which].push(ledger.acquire(2).unwrap()),
                2 => assert_eq!(
                    ledger.begin_explicit_drop(1).unwrap().id,
                    issued[which][0]
                ),
                3 => ledger.request_cancel().unwrap(),
                4 => {
                    ledger.complete_drop(issued[which][0]).unwrap();
                    *accepted += 1;
                }
                5 => assert_eq!(
                    ledger.begin_next_drop().unwrap().unwrap().id,
                    issued[which][1]
                ),
                6 => {
                    ledger.complete_drop(issued[which][1]).unwrap();
                    *accepted += 1;
                }
                7 => ledger.finish().unwrap(),
                _ => unreachable!(),
            }
            cursors[which] += 1;
            // Probe every issued identity against both ledgers without
            // consuming the one expected currently pending completion.
            for (target, ledger) in ledgers.iter_mut().enumerate() {
                let before = (
                    ledger.phase,
                    ledger.next_generation,
                    ledger.live.clone(),
                    ledger.pending,
                );
                for (source, ids) in issued.iter().enumerate() {
                    for &id in ids {
                        if target == source && before.3.map(|r| r.id) == Some(id) {
                            continue;
                        }
                        assert_eq!(ledger.complete_drop(id), Err(Error::WrongDrop));
                        assert_eq!(
                            (
                                ledger.phase,
                                ledger.next_generation,
                                ledger.live.clone(),
                                ledger.pending,
                            ),
                            before
                        );
                        *rejected += 1;
                    }
                }
            }
        }
        for ledger in ledgers {
            assert_eq!(ledger.phase, Phase::Retired);
            assert!(ledger.live.is_empty());
            assert!(ledger.pending.is_none());
        }
    }

    fn enumerate(
        path: &mut Vec<usize>,
        remaining: [usize; 2],
        schedules: &mut usize,
        rejected: &mut usize,
        accepted: &mut usize,
    ) {
        if remaining == [0, 0] {
            replay(path, rejected, accepted);
            *schedules += 1;
            return;
        }
        for which in 0..2 {
            if remaining[which] != 0 {
                let mut next = remaining;
                next[which] -= 1;
                path.push(which);
                enumerate(path, next, schedules, rejected, accepted);
                path.pop();
            }
        }
    }

    #[test]
    fn all_two_frame_issued_identity_interleavings() {
        let (mut schedules, mut rejected, mut accepted) = (0, 0, 0);
        enumerate(
            &mut Vec::new(),
            [STEPS; 2],
            &mut schedules,
            &mut rejected,
            &mut accepted,
        );
        assert_eq!(schedules, 12_870); // C(16, 8)
        assert_eq!(accepted, schedules * 4);
        assert!(rejected > schedules * 20);
        println!(
            "CLEANUP_ISSUED_INTERLEAVINGS schedules={schedules} accepted={accepted} rejected={rejected}"
        );
    }
}
