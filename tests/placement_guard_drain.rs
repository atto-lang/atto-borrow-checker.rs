//! Logical borrow tests. Runtime placement and physical lock checks are separate.
use atto_borrow_checker::actor_ref32_guarded_v1::{GuardedRef32Arena, Ref32Access};
use atto_borrow_checker::actor_state_guard_v1::Mode;

#[test]
fn concurrent_readers_prevent_writer_and_reclamation_until_both_exit() {
    let mut state = GuardedRef32Arena::new(1, 1, 4096).unwrap();
    let handle = state.allocate_before_seal(8, 8).unwrap();
    state.seal();
    for owner in [10, 11] {
        state.request(owner, 1, Mode::Read).unwrap();
    }
    let writer = state.request(12, 1, Mode::Write).unwrap();
    let permits = state.admit_ready().unwrap();
    assert_eq!(permits.len(), 2);
    let read = Ref32Access::read(0, 8, 8);
    let write = Ref32Access::write(0, 8, 8);
    for (owner, permit) in [10, 11].into_iter().zip(&permits) {
        assert!(state.checked_offset(handle, permit, owner, read).is_ok());
        assert!(state.checked_offset(handle, permit, owner, write).is_err());
    }
    assert!(state.admit_ready().unwrap().is_empty());
    state.cancel_pending(writer, 12, 1).unwrap();
    state.retire(2).unwrap();
    for (owner, permit) in [10, 11].into_iter().zip(&permits) {
        assert!(!state.may_reclaim());
        assert!(state.checked_offset(handle, permit, owner, read).is_err());
        state.complete_physical_quiescence(permit, owner).unwrap();
        assert!(state.complete_physical_quiescence(permit, owner).is_err());
    }
    assert!(state.may_reclaim());
}

#[test]
fn serial_handoff_rejects_previous_permit_and_foreign_actor() {
    let mut a = GuardedRef32Arena::new(1, 1, 4096).unwrap();
    let mut b = GuardedRef32Arena::new(2, 1, 4096).unwrap();
    let x = a.allocate_before_seal(8, 8).unwrap();
    let y = b.allocate_before_seal(8, 8).unwrap();
    a.seal();
    b.seal();
    a.request(10, 1, Mode::Write).unwrap();
    let first = a.admit_ready().unwrap().pop().unwrap();
    a.request(11, 1, Mode::Write).unwrap();
    assert!(a.admit_ready().unwrap().is_empty());
    let write = Ref32Access::write(0, 8, 8);
    assert!(a.checked_offset(x, &first, 10, write).is_ok());
    assert!(a.checked_offset(y, &first, 10, write).is_err());
    a.release(&first, 10).unwrap();
    let next = a.admit_ready().unwrap().pop().unwrap();
    assert!(a.checked_offset(x, &first, 10, write).is_err());
    assert!(a.checked_offset(x, &next, 11, write).is_ok());
    a.release(&next, 11).unwrap();
}
