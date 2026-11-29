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
