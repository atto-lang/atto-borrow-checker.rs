use atto_borrow_checker::actor_ref32_v1::{
    check_access, AccessMode, ActorArena, Allocation, Loan, LoanMode, Ref32, MAX_ARENA_BYTES,
};
use atto_borrow_checker::actor_stack_arena_v1::{ActorStackArena, StackError};
#[test]
fn widened_ref32_extent_matches_mathematical_oracle() {
    let mut count = 0usize;
    let edges = [
        0u32,
        1,
        2,
        7,
        8,
        15,
        16,
        31,
        32,
        u32::MAX - 15,
        u32::MAX - 1,
        u32::MAX,
    ];
    for base in edges {
        for bytes in edges {
            for offset in edges {
                for width in edges {
                    for cap in [32u64, MAX_ARENA_BYTES] {
                        let arena = ActorArena {
                            actor_id: 1,
                            arena_id: 2,
                            incarnation: 3,
                            generation: 4,
                            capacity_bytes: cap,
                            retired: false,
                        };
                        let allocation = Allocation {
                            actor_id: 1,
                            arena_id: 2,
                            incarnation: 3,
                            generation: 4,
                            allocation_id: 5,
                            allocation_generation: 6,
                            base,
                            bytes,
                            retired: false,
                        };
                        let reference = Ref32 {
                            actor_id: 1,
                            arena_id: 2,
                            incarnation: 3,
                            generation: 4,
                            allocation_id: 5,
                            allocation_generation: 6,
                            offset,
                        };
                        let loan = Loan {
                            actor_id: 1,
                            arena_id: 2,
                            incarnation: 3,
                            generation: 4,
                            allocation_id: 5,
                            allocation_generation: 6,
                            mode: LoanMode::ExclusiveWrite,
                            live: true,
                        };
                        let a_end = u128::from(base) + u128::from(bytes);
                        let r_end = u128::from(offset) + u128::from(width);
                        let valid = base != 0
                            && bytes != 0
                            && offset != 0
                            && width != 0
                            && offset >= base
                            && a_end <= u128::from(cap)
                            && r_end <= a_end;
                        let result = check_access(
                            &arena,
                            &allocation,
                            &reference,
                            &loan,
                            width,
                            1,
                            AccessMode::Write,
                        );
                        assert_eq!(
                            result.is_ok(),
                            valid,
                            "{base} {bytes} {offset} {width} {cap}"
                        );
                        if let Ok(extent) = result {
                            assert_eq!(u128::from(extent.end_exclusive), r_end);
                        }
                        count += 1;
                    }
                }
            }
        }
    }
    assert_eq!(count, 41472);
    println!("REF32_WIDENED_ORACLE_PASS cases={count}");
}
#[test]
fn stack_reuse_and_lifo_are_distinct_from_heap_extent() {
    let mut count = 0;
    for len in 1..=16 {
        for alignment in [1, 2, 4, 8] {
            let mut stack = ActorStackArena::with_limits(1, 4, 128, 4).unwrap();
            let first = stack.push(len, alignment).unwrap();
            let second = stack.push(len, alignment).unwrap();
            assert!(second.offset() >= first.offset() + first.len());
            stack.with_write(first, |bytes| bytes.fill(7)).unwrap();
            stack.with_write(second, |bytes| bytes.fill(9)).unwrap();
            assert_eq!(stack.pop(first), Err(StackError::NotTopFrame));
            stack.pop(second).unwrap();
            let fresh = stack.push(len, alignment).unwrap();
            assert_eq!(fresh.offset(), second.offset());
            assert_ne!(fresh, second);
            assert_eq!(
                stack.with_read(second, |b| b.len()),
                Err(StackError::UnknownFrame)
            );
            assert_eq!(
                stack.with_read(fresh, |b| b.iter().all(|v| *v == 0)),
                Ok(true)
            );
            assert_eq!(
                stack.with_read(first, |b| b.iter().all(|v| *v == 7)),
                Ok(true)
            );
            stack.pop(fresh).unwrap();
            stack.pop(first).unwrap();
            assert_eq!(stack.active_frames(), 0);
            count += 1;
        }
    }
    assert_eq!(count, 64);
    println!("STACK_LIFETIME_ORACLE_PASS layouts={count}");
}
