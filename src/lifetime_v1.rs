//! Conservative named lifetime model for lt! a and Borrow<T, lt=a>.
//!
//! This is a type/loan constraint checker, not guest pointer codegen.
//! Explicit named lifetimes never grant extra ownership or turn a borrow into
//! something Sendable. Implicit argument borrowing uses the same machinery.
use crate::{BorrowKind, LoanId, OwnerId};
/// Closed acyclic whole-owner reborrow diagnostic profile.
pub mod reborrow_cfg;
use std::collections::{BTreeMap, BTreeSet};

const MAX_SCOPE_DEPTH: usize = 128;
const MAX_BINDERS: usize = 1024;
// Bound retained identifier bytes and the historical owner-ID census.
const MAX_BINDER_BYTES: usize = 256;
const MAX_OWNERS: usize = 4096;
const MAX_LOANS: usize = 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    InvalidName,
    DuplicateBinder,
    UnknownBinder,
    DuplicateOwner,
    UnknownOwner,
    DuplicateLoan,
    UnknownLoan,
    OutlivesOwner,
    Conflict,
    LoanEscape,
    LiveLoanAtExit,
    SuspendWithLiveLoan,
    CannotDropBorrowedOwner,
    ScopeBudget,
    RootScopeExit,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct Scope {
    names: Vec<String>,
    owners: Vec<OwnerId>,
    live_loans: usize,
}
#[derive(Debug, Clone, PartialEq, Eq)]
struct Owner {
    depth: usize,
    shared: usize,
    exclusive: bool,
}
#[derive(Debug, Clone, PartialEq, Eq)]
struct Loan {
    owner: OwnerId,
    mutable: bool,
    depth: usize,
    parent: Option<LoanId>,
    children: usize,
    exclusive_child: bool,
}

/// All identities are trusted compiler-generated owner/loan IDs. The model
/// rejects reuse across nested scopes so old SSA references cannot resurrect.
#[derive(Debug, Clone)]
pub struct Lifetimes {
    scopes: Vec<Scope>,
    binders: BTreeMap<String, usize>,
    owners: BTreeMap<OwnerId, Owner>,
    loans: BTreeMap<LoanId, Loan>,
    seen_owners: BTreeSet<OwnerId>,
    seen_loans: BTreeSet<LoanId>,
}
impl Default for Lifetimes {
    fn default() -> Self {
        Self::new()
    }
}
impl Lifetimes {
    pub fn new() -> Self {
        Self {
            scopes: vec![Scope::default()],
            binders: BTreeMap::new(),
            owners: BTreeMap::new(),
            loans: BTreeMap::new(),
            seen_owners: BTreeSet::new(),
            seen_loans: BTreeSet::new(),
        }
    }
    fn depth(&self) -> usize {
        self.scopes.len() - 1
    }

    /// Both lt! a and lifetime! a are type-level binders; Rust apostrophe
    /// lifetime names are intentionally invalid AttoLang.
    pub fn bind(&mut self, name: &str) -> Result<(), Error> {
        if name.len() > MAX_BINDER_BYTES {
            return Err(Error::ScopeBudget);
        }
        if matches!(name, "lt" | "lifetime")
            || name.is_empty()
            || !name
                .bytes()
                .next()
                .is_some_and(|c| c.is_ascii_alphabetic() || c == b'_')
            || !name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
        {
            return Err(Error::InvalidName);
        }
        if self.binders.contains_key(name) {
            return Err(Error::DuplicateBinder);
        }
        if self.binders.len() >= MAX_BINDERS {
            return Err(Error::ScopeBudget);
        }
        self.binders.insert(name.to_owned(), self.depth());
        self.scopes
            .last_mut()
            .expect("root exists")
            .names
            .push(name.to_owned());
        Ok(())
    }
    pub fn enter_scope(&mut self) -> Result<(), Error> {
        if self.scopes.len() >= MAX_SCOPE_DEPTH {
            return Err(Error::ScopeBudget);
        }
        self.scopes.push(Scope::default());
        Ok(())
    }
    /// A loan cannot silently escape a lexical scope via a temporary,
    /// exceptional edge, or a hidden compiler local.
    pub fn leave_scope(&mut self) -> Result<(), Error> {
        if self.scopes.len() == 1 {
            return Err(Error::RootScopeExit);
        }
        if self.scopes.last().expect("root exists").live_loans != 0 {
            return Err(Error::LiveLoanAtExit);
        }
        let ended = self.scopes.pop().expect("checked nonroot scope");
        for name in ended.names {
            self.binders.remove(&name);
        }
        for id in ended.owners {
            self.owners.remove(&id);
        }
        Ok(())
    }
    pub fn own(&mut self, id: OwnerId) -> Result<(), Error> {
        if id == 0 || self.seen_owners.contains(&id) {
            return Err(Error::DuplicateOwner);
        }
        if self.seen_owners.len() >= MAX_OWNERS {
            return Err(Error::ScopeBudget);
        }
        self.seen_owners.insert(id);
        self.owners.insert(
            id,
            Owner {
                depth: self.depth(),
                shared: 0,
                exclusive: false,
            },
        );
        self.scopes.last_mut().expect("root exists").owners.push(id);
        Ok(())
    }

    pub fn borrow_named(
        &mut self,
        owner: OwnerId,
        loan: LoanId,
        kind: BorrowKind,
        lifetime: &str,
    ) -> Result<(), Error> {
        let binder_depth = *self.binders.get(lifetime).ok_or(Error::UnknownBinder)?;
        self.borrow_at(owner, loan, kind, binder_depth)
    }
    /// Nonprimitive function parameters borrow implicitly, without a source
    /// Borrow<T> wrapper or an explicit call-site borrow! operation.
    pub fn borrow_implicit(
        &mut self,
        owner: OwnerId,
        loan: LoanId,
        kind: BorrowKind,
    ) -> Result<(), Error> {
        self.borrow_at(owner, loan, kind, self.depth())
    }
    fn borrow_at(
        &mut self,
        owner: OwnerId,
        loan: LoanId,
        kind: BorrowKind,
        binder_depth: usize,
    ) -> Result<(), Error> {
        let owner_state = self.owners.get(&owner).ok_or(Error::UnknownOwner)?;
        // Lifetime declared outside the owner's lexical storage cannot
        // outlive the owner. This is a conservative outlives constraint.
        if binder_depth < owner_state.depth {
            return Err(Error::OutlivesOwner);
        }
        if loan == 0 || self.seen_loans.contains(&loan) {
            return Err(Error::DuplicateLoan);
        }
        if self.seen_loans.len() >= MAX_LOANS {
            return Err(Error::ScopeBudget);
        }
        let mutable = kind == BorrowKind::Mutable;
        if owner_state.exclusive || (mutable && owner_state.shared != 0) {
            return Err(Error::Conflict);
        }
        // All fallible admission checks precede updates. Counts are bounded by MAX_LOANS.
        let depth = self.depth();
        let owner_state = self.owners.get_mut(&owner).expect("admitted owner");
        if mutable {
            owner_state.exclusive = true;
        } else {
            owner_state.shared += 1;
        }
        self.scopes[depth].live_loans += 1;
        self.seen_loans.insert(loan);
        self.loans.insert(
            loan,
            Loan {
                owner,
                mutable,
                depth,
                parent: None,
                children: 0,
                exclusive_child: false,
            },
        );
        Ok(())
    }

    /// Whole-owner reborrow: permit multiple shared children or one exclusive
    /// child. The parent remains inaccessible until every direct child ends.
    /// A shared child cannot acquire exclusive authority. No owner count or
    /// authority is minted, and no field-disjointness is inferred.
    pub fn reborrow(
        &mut self,
        parent: LoanId,
        child: LoanId,
        kind: BorrowKind,
    ) -> Result<(), Error> {
        let source = self.loans.get(&parent).ok_or(Error::UnknownLoan)?;
        if child == 0 || self.seen_loans.contains(&child) {
            return Err(Error::DuplicateLoan);
        }
        if self.seen_loans.len() >= MAX_LOANS {
            return Err(Error::ScopeBudget);
        }
        let mutable = kind == BorrowKind::Mutable;
        if source.exclusive_child || (mutable && (!source.mutable || source.children != 0)) {
            return Err(Error::Conflict);
        }
        let owner = source.owner;
        let depth = self.depth();
        let source = self.loans.get_mut(&parent).expect("live parent");
        source.children += 1;
        source.exclusive_child = mutable;
        self.seen_loans.insert(child);
        self.scopes[depth].live_loans += 1;
        self.loans.insert(
            child,
            Loan {
                owner,
                mutable,
                depth,
                parent: Some(parent),
                children: 0,
                exclusive_child: false,
            },
        );
        Ok(())
    }

    /// Verify access through a live, correctly rooted, unsuspended loan.
    /// The caller must still verify the actual typed place and effects.
    pub fn check_loan_access(
        &self,
        owner: OwnerId,
        id: LoanId,
        kind: BorrowKind,
    ) -> Result<(), Error> {
        let loan = self.loans.get(&id).ok_or(Error::UnknownLoan)?;
        if loan.owner != owner {
            return Err(Error::UnknownLoan);
        }
        if loan.children != 0 || (kind == BorrowKind::Mutable && !loan.mutable) {
            return Err(Error::Conflict);
        }
        Ok(())
    }

    pub fn end_borrow(&mut self, id: LoanId) -> Result<(), Error> {
        let live = self.loans.get(&id).ok_or(Error::UnknownLoan)?;
        if live.children != 0 {
            return Err(Error::Conflict);
        }
        let loan = self.loans.remove(&id).expect("checked live loan");
        if let Some(parent) = loan.parent {
            let source = self.loans.get_mut(&parent).expect("live parent");
            source.children -= 1;
            if loan.mutable {
                source.exclusive_child = false;
            }
        } else {
            let owner = self.owners.get_mut(&loan.owner).expect("live loan owner");
            if loan.mutable {
                owner.exclusive = false;
            } else {
                owner.shared -= 1;
            }
        }
        self.scopes[loan.depth].live_loans -= 1;
        Ok(())
    }
    /// Return signatures that prove longer outlives relations are a later
    /// profile. V1 never allows an arbitrary borrowed local to escape.
    pub fn return_loan(&self, id: LoanId) -> Result<(), Error> {
        if !self.loans.contains_key(&id) {
            return Err(Error::UnknownLoan);
        }
        Err(Error::LoanEscape)
    }
    pub fn suspend(&self) -> Result<(), Error> {
        if self.loans.is_empty() {
            Ok(())
        } else {
            Err(Error::SuspendWithLiveLoan)
        }
    }
    /// Verify a terminal failure edge without changing its ordinary
    /// continuation. The source trace supplies reverse evaluation order.
    /// Incoming external owners remain registered; only their call-local
    /// loans may be ended. Omitted or duplicated active rights are invalid.
    pub(crate) fn verify_terminal_cleanup(
        &self,
        loans: impl Iterator<Item = LoanId>,
        mut owners: impl Iterator<Item = OwnerId>,
        retained: &BTreeSet<OwnerId>,
    ) -> Result<(), Error> {
        let mut failed = self.clone();
        for loan in loans {
            failed.end_borrow(loan)?;
        }
        let expected = self
            .scopes
            .iter()
            .rev()
            .flat_map(|scope| scope.owners.iter().rev())
            .filter(|owner| self.owners.contains_key(owner) && !retained.contains(owner));
        for &owner in expected {
            if owners.next() != Some(owner) {
                return Err(Error::CannotDropBorrowedOwner);
            }
            failed.drop_owner(owner)?;
        }
        if owners.next().is_some() {
            return Err(Error::UnknownOwner);
        }
        if !failed.loans.is_empty() {
            return Err(Error::LiveLoanAtExit);
        }
        if failed.owners.keys().copied().collect::<BTreeSet<_>>() != *retained {
            return Err(Error::CannotDropBorrowedOwner);
        }
        Ok(())
    }

    pub fn drop_owner(&mut self, owner: OwnerId) -> Result<(), Error> {
        let state = self.owners.get(&owner).ok_or(Error::UnknownOwner)?;
        if state.exclusive || state.shared != 0 {
            return Err(Error::CannotDropBorrowedOwner);
        }
        self.owners.remove(&owner);
        Ok(())
    }
}

// Signature-only reference model. Inputs are resolved borrowed formal positions
// (including self if applicable). Named lifetime IDs are dense, compiler-owned
// indices; None represents a fresh elided input region, not a shared region.
const MAX_SIGNATURE_INPUTS: usize = 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BorrowedFormal {
    pub lifetime: Option<u16>,
    pub mutable: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReturnContractError {
    Budget,
    UnknownLifetime,
    Ambiguous,
    NoInput,
    InvalidOrigin,
    Mutability,
    NoReturnEvidence,
    Arity,
    InvalidInterval,
    InputNotLive,
    ResultOutlivesInput,
}

/// A conservative summary of allowed input origins, not a proof of a function
/// body or authorization to emit code. Caller instantiation, CFG, effects,
/// projections, storage, actor domain and live-loan checks remain mandatory.
#[derive(Debug, PartialEq, Eq)]
pub struct ReturnContract {
    allowed: Vec<usize>,
    input_mutable: Vec<bool>,
}

impl ReturnContract {
    pub fn allowed_origins(&self) -> &[usize] {
        &self.allowed
    }

    /// Check the compiler-provided complete census of reachable return origins.
    /// None represents a local, unknown, or otherwise unsupported origin.
    pub fn check_origins(&self, origins: &[Option<usize>]) -> Result<(), ReturnContractError> {
        if origins.len() > MAX_SIGNATURE_INPUTS {
            return Err(ReturnContractError::Budget);
        }
        if origins.is_empty() {
            return Err(ReturnContractError::NoReturnEvidence);
        }
        for origin in origins {
            let index = origin.ok_or(ReturnContractError::InvalidOrigin)?;
            if self.allowed.binary_search(&index).is_err() {
                return Err(ReturnContractError::InvalidOrigin);
            }
        }
        Ok(())
    }
}

/// Resolve only borrowed-result signatures in the conservative v1 profile.
/// With no explicit output region, only a single borrowed formal is eligible.
/// Named return regions must occur on at least one input. Static storage,
/// outlives coercion and inferred equivalent multi-input summaries are deferred.
/// A mutable result requires every admitted origin to be exclusively borrowed.
pub fn resolve_return_contract(
    declared: u16,
    inputs: &[BorrowedFormal],
    output: BorrowedFormal,
) -> Result<ReturnContract, ReturnContractError> {
    use ReturnContractError::*;
    if usize::from(declared) > MAX_SIGNATURE_INPUTS || inputs.len() > MAX_SIGNATURE_INPUTS {
        return Err(Budget);
    }
    if inputs
        .iter()
        .chain(std::iter::once(&output))
        .any(|formal| formal.lifetime.is_some_and(|id| id >= declared))
    {
        return Err(UnknownLifetime);
    }
    let allowed = match output.lifetime {
        Some(id) => inputs
            .iter()
            .enumerate()
            .filter_map(|(index, formal)| (formal.lifetime == Some(id)).then_some(index))
            .collect::<Vec<_>>(),
        None => match inputs.len() {
            0 => return Err(NoInput),
            1 => vec![0],
            _ => return Err(Ambiguous),
        },
    };
    if allowed.is_empty() {
        return Err(NoInput);
    }
    if output.mutable && allowed.iter().any(|&index| !inputs[index].mutable) {
        return Err(Mutability);
    }
    Ok(ReturnContract {
        allowed,
        input_mutable: inputs.iter().map(|formal| formal.mutable).collect(),
    })
}

/// Compiler-supplied inclusive loan interval in a single straight-line
/// synchronous caller trace. These facts must be established independently
/// by the caller's typed ownership verifier, not accepted from guest input.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CallerLoanInterval {
    pub first: u32,
    pub last: u32,
    pub mutable: bool,
}

impl ReturnContract {
    /// Instantiate a return bound from every signature-permitted origin.
    /// All inputs must cover the entire invocation, even those excluded
    /// from the result. The result can never extend a caller's loan.
    /// No CFG ordering, alias independence, call effect, pinning, or
    /// authentication is inferred here; this model is not codegen authority.
    pub fn check_call_interval(
        &self,
        inputs: &[CallerLoanInterval],
        call_first: u32,
        call_last: u32,
        result_last: u32,
    ) -> Result<u32, ReturnContractError> {
        use ReturnContractError::*;
        if inputs.len() > MAX_SIGNATURE_INPUTS {
            return Err(Budget);
        }
        if inputs.len() != self.input_mutable.len() {
            return Err(Arity);
        }
        if call_first > call_last || result_last < call_last {
            return Err(InvalidInterval);
        }
        for (loan, &requires_mutable) in inputs.iter().zip(&self.input_mutable) {
            if loan.first > loan.last {
                return Err(InvalidInterval);
            }
            if loan.first > call_first || loan.last < call_last {
                return Err(InputNotLive);
            }
            if requires_mutable && !loan.mutable {
                return Err(Mutability);
            }
        }
        let bound = self
            .allowed
            .iter()
            .map(|&index| inputs[index].last)
            .min()
            .ok_or(NoInput)?;
        if result_last > bound {
            return Err(ResultOutlivesInput);
        }
        Ok(bound)
    }
}

#[cfg(test)]
mod binder_tests {
    use super::*;

    #[test]
    fn reserved_lifetime_binder_words_do_not_enter_the_namespace() {
        let mut c = Lifetimes::new();
        c.own(1).unwrap();
        for name in ["lt", "lifetime"] {
            assert_eq!(c.bind(name), Err(Error::InvalidName));
            assert_eq!(
                c.borrow_named(1, 1, BorrowKind::Shared, name),
                Err(Error::UnknownBinder)
            );
        }
        for name in ["lt_", "lifetime_2", "_lt"] {
            c.bind(name).unwrap();
        }
        c.borrow_named(1, 1, BorrowKind::Shared, "lt_").unwrap();
        c.end_borrow(1).unwrap();
        c.drop_owner(1).unwrap();
    }
}
