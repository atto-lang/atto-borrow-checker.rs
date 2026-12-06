//! Real ref32 metadata API differential tests; no physical heap or guest claim.
use atto_borrow_checker::actor_arena_ref32_v1::{ActorArenaRef32, Ref32Error};

#[test]
fn small_allocation_extents_match_independent_address_arithmetic() {
    let mut checks = 0usize;
    for capacity in 1u64..=16 {
        for size in 1u32..=8 {
            for alignment in [1u32, 2, 4, 8] {
                let mut arena = ActorArenaRef32::new(7, 1, capacity).unwrap();
                // Enumerate feasible starts independently of the bump algorithm.
                let start = (1..=capacity).find(|&offset| {
                    offset % u64::from(alignment) == 0 && offset + u64::from(size) - 1 <= capacity
                });
                let reference = match start {
                    None => {
                        assert_eq!(arena.allocate(size, alignment), Err(Ref32Error::Exhausted));
                        // Failure must not advance the cursor.
                        assert_eq!(arena.allocate(1, 1).unwrap().offset(), 1);
                        checks += 1;
                        continue;
                    }
                    Some(offset) => {
                        let reference = arena.allocate(size, alignment).unwrap();
                        assert_eq!(u64::from(reference.offset()), offset);
                        reference
                    }
                };
                for displacement in 0u32..=size + 1 {
                    for width in 1u32..=size + 1 {
                        for access_alignment in [1u32, 2, 4, 8] {
                            let absolute = reference.offset() + displacement;
                            let expected = if displacement + width > size {
                                Err(Ref32Error::OutOfBounds)
                            } else if absolute % access_alignment != 0 {
                                Err(Ref32Error::Unaligned)
                            } else {
                                Ok(absolute)
                            };
                            assert_eq!(
                                arena.checked_offset(reference, 7, 1, displacement, width, access_alignment),
                                expected,
                                "capacity={capacity} size={size} alignment={alignment} displacement={displacement} width={width}"
                            );
                            checks += 1;
                        }
                    }
                }
            }
        }
    }
    assert!(checks > 10_000);
}

#[test]
fn old_reference_never_reenters_a_restarted_generation() {
    let mut old = ActorArenaRef32::new(7, 1, 64).unwrap();
    let stale = old.allocate(8, 8).unwrap();
    for generation in 2..=32 {
        assert_eq!(old.retire(1), Err(Ref32Error::StaleGeneration));
        assert_eq!(old.checked_offset(stale, 7, 1, 0, 1, 1), Ok(8));
        let mut fresh = ActorArenaRef32::new(7, generation, 64).unwrap();
        let current = fresh.allocate(8, 8).unwrap();
        assert_eq!(current.offset(), stale.offset());
        assert_eq!(
            fresh.checked_offset(stale, 7, generation, 0, 1, 1),
            Err(Ref32Error::StaleGeneration)
        );
        assert_eq!(fresh.checked_offset(current, 7, generation, 0, 1, 1), Ok(8));
        fresh.retire(generation + 1).unwrap();
        assert_eq!(
            fresh.checked_offset(current, 7, generation, 0, 1, 1),
            Err(Ref32Error::Retired)
        );
    }
    old.retire(2).unwrap();
    assert_eq!(
        old.checked_offset(stale, 7, 1, 0, 1, 1),
        Err(Ref32Error::Retired)
    );
}
