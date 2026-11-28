//! Bounded exhaustive differential tests for the signature and caller models.
//! The independent oracle enumerates point membership rather than comparing
//! interval endpoints. These are host-model tests, not guest compiler proofs.
use atto_borrow_checker::lifetime_v1::{
    resolve_return_contract, BorrowedFormal, CallerLoanInterval, ReturnContractError,
};

fn formal(lifetime: Option<u16>, mutable: bool) -> BorrowedFormal {
    BorrowedFormal { lifetime, mutable }
}

fn interval(first: u32, last: u32, mutable: bool) -> CallerLoanInterval {
    CallerLoanInterval {
        first,
        last,
        mutable,
    }
}

fn points(first: u32, last: u32) -> u8 {
    (first..=last).fold(0, |mask, p| mask | (1 << p))
}

#[test]
fn exhaustive_caller_admission_matches_point_set_oracle() {
    let mut actuals = Vec::new();
    for first in 0..4 {
        for last in first..4 {
            for mutable in [false, true] {
                actuals.push(interval(first, last, mutable));
            }
        }
    }

    let mut checked = 0;
    let mut accepted = 0;
    for (names, permitted) in [
        ([Some(0), Some(0)], [true, true]),
        ([Some(0), Some(1)], [true, false]),
        ([Some(1), Some(0)], [false, true]),
    ] {
        for left_mut in [false, true] {
            for right_mut in [false, true] {
                let formals = [formal(names[0], left_mut), formal(names[1], right_mut)];
                let contract =
                    resolve_return_contract(2, &formals, formal(Some(0), false)).unwrap();
                for &left in &actuals {
                    for &right in &actuals {
                        let masks = [
                            points(left.first, left.last),
                            points(right.first, right.last),
                        ];
                        let mut common = 0b1111;
                        for (&mask, allowed) in masks.iter().zip(permitted) {
                            if allowed {
                                common &= mask;
                            }
                        }
                        for first in 0..4 {
                            for last in first..4 {
                                for result_last in last..4 {
                                    let invocation = points(first, last);
                                    let returned = points(last, result_last);
                                    let expected = masks
                                        .iter()
                                        .all(|&mask| mask & invocation == invocation)
                                        && (!left_mut || left.mutable)
                                        && (!right_mut || right.mutable)
                                        && common & returned == returned;
                                    let actual = contract.check_call_interval(
                                        &[left, right],
                                        first,
                                        last,
                                        result_last,
                                    );
                                    assert_eq!(
                                        actual.is_ok(),
                                        expected,
                                        "{formals:?}, {left:?}, {right:?}, {first}, {last}, {result_last}"
                                    );
                                    if let Ok(bound) = actual {
                                        let last_common = (0..4)
                                            .rev()
                                            .find(|&point| common & (1 << point) != 0)
                                            .unwrap();
                                        assert_eq!(bound, last_common);
                                        accepted += 1;
                                    }
                                    checked += 1;
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    assert_eq!(checked, 96_000);
    assert!(accepted > 0 && accepted < checked);
}

#[test]
fn exhaustive_signature_and_origin_admission_matches_relation_oracle() {
    let variants = [
        formal(None, false),
        formal(None, true),
        formal(Some(0), false),
        formal(Some(0), true),
        formal(Some(1), false),
        formal(Some(1), true),
    ];
    let mut checked = 0;
    for arity in 0..=3 {
        for mut encoding in 0..6_usize.pow(arity) {
            let mut inputs = Vec::new();
            for _ in 0..arity {
                inputs.push(variants[encoding % 6]);
                encoding /= 6;
            }
            for declared in 0..=2 {
                for output in variants {
                    let names_valid = inputs
                        .iter()
                        .chain(std::iter::once(&output))
                        .all(|f| match f.lifetime {
                            Some(id) => id < declared,
                            None => true,
                        });
                    let permitted: Vec<_> = inputs
                        .iter()
                        .enumerate()
                        .filter(|(_, f)| match output.lifetime {
                            Some(name) => f.lifetime == Some(name),
                            None => inputs.len() == 1,
                        })
                        .map(|(i, _)| i)
                        .collect();
                    let expected = names_valid
                        && !permitted.is_empty()
                        && (!output.mutable || permitted.iter().all(|&i| inputs[i].mutable));
                    let actual = resolve_return_contract(declared, &inputs, output);
                    assert_eq!(
                        actual.is_ok(),
                        expected,
                        "{declared}, {inputs:?}, {output:?}"
                    );
                    if let Ok(contract) = actual {
                        assert_eq!(contract.allowed_origins(), permitted.as_slice());
                        let origins: Vec<_> =
                            std::iter::once(None)
                                .chain((0..=inputs.len()).map(Some))
                                .collect();
                        for &a in &origins {
                            for &b in &origins {
                                let expected = [a, b].iter().all(|origin| match origin {
                                    Some(i) => permitted.contains(i),
                                    None => false,
                                });
                                assert_eq!(contract.check_origins(&[a, b]).is_ok(), expected);
                            }
                        }
                    }
                    checked += 1;
                }
            }
        }
    }
    assert_eq!(checked, 4662);
}

#[test]
fn exact_maximum_arity_and_return_census_are_admitted_without_wraparound() {
    let formals = vec![formal(Some(1023), false); 1024];
    let contract = resolve_return_contract(1024, &formals, formal(Some(1023), false)).unwrap();
    assert_eq!(contract.allowed_origins().len(), 1024);
    let origins: Vec<_> = (0..1024).map(Some).collect();
    assert_eq!(contract.check_origins(&origins), Ok(()));
    let mut loans = vec![interval(0, u32::MAX, false); 1024];
    loans[1023].last = u32::MAX - 1;
    assert_eq!(
        contract.check_call_interval(&loans, 0, u32::MAX - 1, u32::MAX - 1),
        Ok(u32::MAX - 1)
    );
    assert_eq!(
        contract.check_call_interval(&loans, 0, u32::MAX - 1, u32::MAX),
        Err(ReturnContractError::ResultOutlivesInput)
    );
    loans[1023].first = u32::MAX;
    assert_eq!(
        contract.check_call_interval(&loans, 0, 0, 0),
        Err(ReturnContractError::InvalidInterval)
    );
}

#[test]
fn instantaneous_call_at_last_point_cannot_resurrect_expired_input() {
    let contract = resolve_return_contract(0, &[formal(None, false)], formal(None, false)).unwrap();
    assert_eq!(
        contract.check_call_interval(
            &[interval(u32::MAX, u32::MAX, false)],
            u32::MAX,
            u32::MAX,
            u32::MAX
        ),
        Ok(u32::MAX)
    );
    assert_eq!(
        contract.check_call_interval(
            &[interval(0, u32::MAX - 1, false)],
            u32::MAX,
            u32::MAX,
            u32::MAX
        ),
        Err(ReturnContractError::InputNotLive)
    );
}
