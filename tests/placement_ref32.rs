//! Placement is checked separately by the host. Even without a tenant
//! discriminator the private heap check must reject a foreign actor.
use atto_borrow_checker::actor_ref32_v1::*;

#[test]
fn equal_offsets_do_not_confer_access_between_actors() {
    let arena = ActorArena {
        actor_id: 1,
        arena_id: 1,
        incarnation: 2,
        generation: 3,
        capacity_bytes: 256,
        retired: false,
    };
    let allocation = Allocation {
        actor_id: 1,
        arena_id: 1,
        incarnation: 2,
        generation: 3,
        allocation_id: 4,
        allocation_generation: 5,
        base: 8,
        bytes: 16,
        retired: false,
    };
    let local = Ref32 {
        actor_id: 1,
        arena_id: 1,
        incarnation: 2,
        generation: 3,
        allocation_id: 4,
        allocation_generation: 5,
        offset: 8,
    };
    let loan = Loan {
        actor_id: 1,
        arena_id: 1,
        incarnation: 2,
        generation: 3,
        allocation_id: 4,
        allocation_generation: 5,
        mode: LoanMode::ExclusiveWrite,
        live: true,
    };
    for mode in [AccessMode::Read, AccessMode::Write] {
        let check = |r: Ref32| check_access(&arena, &allocation, &r, &loan, 4, 4, mode);
        assert!(check(local).is_ok());
        let foreign = Ref32 {
            actor_id: 2,
            ..local
        };
        assert_eq!(check(foreign), Err(Ref32Error::WrongDomain));
        let stale = Ref32 {
            incarnation: 1,
            ..local
        };
        assert_eq!(check(stale), Err(Ref32Error::StaleGeneration));
    }
}
