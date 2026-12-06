//! Restricted V0 lowering witnesses for channel ownership escrow.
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

    /// Evaluate the payload ownership operation, before any send registration.
    /// For value-first syntax the endpoint expression follows this operation.
    pub fn prepare_payload(self) -> Op {
        Op::Move {
            from: self.source,
            into: self.escrow,
        }
    }

    /// Register only after both operand evaluations have completed successfully.
    /// The canonical verifier requires a live Send owner and no active loan.
    pub fn register(self) -> Op {
        Op::ActorSendPrepare {
            owner: self.escrow,
            ticket: self.ticket,
        }
    }

    /// Cleanup if the endpoint expression fails before registration.
    /// This is not an admission abort and does not restore the source place.
    pub fn discard_unregistered(self) -> Op {
        Op::Drop { owner: self.escrow }
    }

    /// Convenience for a pre-evaluated endpoint with no intervening effects.
    /// Do not use this to reorder the endpoint expression in value-first syntax.
    pub fn prepare(self) -> [Op; 2] {
        [self.prepare_payload(), self.register()]
    }

    /// Only on the actual successful admission edge.
    pub fn commit(self) -> Op {
        Op::ActorSendCommitOwned {
            owner: self.escrow,
            ticket: self.ticket,
        }
    }

    /// Non-returning rejection/cancellation: release the matching ticket
    /// before disposing of its prepared owner. Never resurrect the source.
    pub fn discard(self) -> [Op; 2] {
        [
            Op::ActorSendAbortOwned {
                owner: self.escrow,
                ticket: self.ticket,
            },
            Op::Drop { owner: self.escrow },
        ]
    }

    /// Only on a precommit rejection/cancellation edge that returns ownership.
    /// Reuse of any other SSA definition is rejected by the canonical verifier.
    /// Abort releases the *escrow*, never the original source binding.
    pub fn recover(self, into: OwnerId) -> Result<[Op; 2], &'static str> {
        if into == 0 || into == self.source || into == self.escrow {
            return Err("E_CHANNEL_RECOVERY_ID");
        }
        Ok([
            Op::ActorSendAbortOwned {
                owner: self.escrow,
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
        if matches!(
            kind,
            SnapshotKind::DeepCopy {
                graph_proven: false
            }
        ) {
            return Err("E_DEEP_COPY_PROOF_REQUIRED");
        }
        Ok(Self {
            escrow: TakeEscrow::new(source, escrow, ticket)?,
            kind,
        })
    }

    /// Prepare the independent snapshot before evaluating a later endpoint.
    /// Default sends must select ValueCopy only after proving Copy semantics.
    pub fn prepare_payload(self) -> Op {
        let from = self.escrow.source;
        let into = self.escrow.escrow;
        match self.kind {
            SnapshotKind::ValueCopy => Op::Copy { from, into },
            SnapshotKind::DeepCopy { graph_proven } => Op::DeepCopy {
                from,
                into,
                graph_proven,
            },
        }
    }

    pub fn register(self) -> Op {
        self.escrow.register()
    }

    pub fn discard_unregistered(self) -> Op {
        self.escrow.discard_unregistered()
    }

    /// Convenience for a pre-evaluated endpoint with no intervening effects.
    pub fn prepare(self) -> [Op; 2] {
        [self.prepare_payload(), self.register()]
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
        self.escrow.discard()
    }
}
