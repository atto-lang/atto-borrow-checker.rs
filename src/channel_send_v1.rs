//! Restricted V0 lowering witness for explicit channel `take!`.
//! Compiler adapters must independently prove endpoint typing, payload/domain
//! admissibility, generation fencing and correspondence to actual CFG edges.
//! These events are NOT runtime admission, channel ABI or source certification.
use crate::{Op, OwnerId, SendTicketId};

/// Unique SSA identities allocated by the source compiler, not runtime tokens.
/// The original binding is consumed before registration, unlike a select
/// reservation, which must leave the original place intact on a losing arm.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TakeEscrow {
    source: OwnerId,
    escrow: OwnerId,
    ticket: SendTicketId,
}

impl TakeEscrow {
    pub fn new(
        source: OwnerId,
        escrow: OwnerId,
        ticket: SendTicketId,
    ) -> Result<Self, &'static str> {
        if source == 0 || escrow == 0 || ticket == 0 || source == escrow {
            return Err("E_CHANNEL_ESCROW_ID");
        }
        Ok(Self {
            source,
            escrow,
            ticket,
        })
    }

    /// Must be emitted once on the unconditional explicit-take path.
    /// The canonical verifier rejects active loans and non-Send payloads.
    pub fn prepare(self) -> [Op; 2] {
        [
            Op::Move {
                from: self.source,
                into: self.escrow,
            },
            Op::ActorSendPrepare {
                owner: self.escrow,
                ticket: self.ticket,
            },
        ]
    }

    /// Only on the actual successful admission edge.
    pub fn commit(self) -> Op {
        Op::ActorSendCommit {
            ticket: self.ticket,
        }
    }

    /// Only on a precommit rejection/cancellation edge that returns ownership.
    /// Reuse of any other SSA definition is rejected by the canonical verifier.
    /// Abort releases the *escrow*, never the original source binding.
    pub fn recover(self, into: OwnerId) -> Result<[Op; 2], &'static str> {
        if into == 0 || into == self.source || into == self.escrow {
            return Err("E_CHANNEL_RECOVERY_ID");
        }
        Ok([
            Op::ActorSendAbort {
                ticket: self.ticket,
            },
            Op::Move {
                from: self.escrow,
                into,
            },
        ])
    }
}

/// Non-consuming snapshot of a source owner into a fresh pending owner.
/// V0 accepts Copy only with its existing Copy witness; nontrivial shallow
/// graph sharing and frozen-handle retention require separate proof profiles.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnapshotKind {
    ValueCopy,
    DeepCopy { graph_proven: bool },
}

/// Shares settlement mechanics with explicit take, but never consumes the
/// source. The caller must independently prove admissible endpoint payload,
/// allocation/domain compatibility and the concrete snapshot operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SnapshotEscrow {
    escrow: TakeEscrow,
    kind: SnapshotKind,
}

impl SnapshotEscrow {
    pub fn new(
        source: OwnerId,
        escrow: OwnerId,
        ticket: SendTicketId,
        kind: SnapshotKind,
    ) -> Result<Self, &'static str> {
        if matches!(kind, SnapshotKind::DeepCopy { graph_proven: false }) {
            return Err("E_DEEP_COPY_PROOF_REQUIRED");
        }
        Ok(Self {
            escrow: TakeEscrow::new(source, escrow, ticket)?,
            kind,
        })
    }

    /// Prepare the independent snapshot before reserving it for admission.
    /// Default sends must select ValueCopy only after proving Copy semantics.
    pub fn prepare(self) -> [Op; 2] {
        let from = self.escrow.source;
        let into = self.escrow.escrow;
        let snapshot = match self.kind {
            SnapshotKind::ValueCopy => Op::Copy { from, into },
            SnapshotKind::DeepCopy { graph_proven } => Op::DeepCopy {
                from,
                into,
                graph_proven,
            },
        };
        [
            snapshot,
            Op::ActorSendPrepare {
                owner: into,
                ticket: self.escrow.ticket,
            },
        ]
    }

    pub fn commit(self) -> Op {
        self.escrow.commit()
    }

    /// Return the uncommitted snapshot, not the original sender value.
    pub fn recover(self, into: OwnerId) -> Result<[Op; 2], &'static str> {
        self.escrow.recover(into)
    }

    /// Release a failed snapshot when the checked endpoint contract does not
    /// return it. Only emit on an independently established precommit edge.
    pub fn discard(self) -> [Op; 2] {
        [
            Op::ActorSendAbort {
                ticket: self.escrow.ticket,
            },
            Op::Drop {
                owner: self.escrow.escrow,
            },
        ]
    }
}

/// Ordinary queued channels cannot retain a transient loan. The frontend
/// must not fall back to implicit function-argument borrowing.
pub fn reject_ordinary_channel_borrow() -> Result<(), &'static str> {
    Err("E_CHANNEL_BORROW_ESCAPE")
}
