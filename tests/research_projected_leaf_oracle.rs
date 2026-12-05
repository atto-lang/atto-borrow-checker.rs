//! Differential test of the existing cyclic ownership checker, not a source-to-MIR proof.
//! Product layouts and root identity are assumed compiler-authenticated.
use atto_borrow_checker::cyclic_v1::{check, Block, Code, LoanKind, Op, Place, Program, Root};

#[test]
fn projected_product_loans_match_concrete_leaf_sets() {
    let paths: &[&[u32]] = &[&[], &[1], &[2], &[1, 1], &[1, 2], &[2, 1], &[2, 2]];
    let leaves = [[1, 1], [1, 2], [2, 1], [2, 2]];
    let place = |path: &[u32]| path.iter().fold(Place::root(1), |p, &f| p.field(f));
    let mut accepted = 0;
    let mut rejected = 0;
    for &a in paths {
        for &b in paths {
            let conflicts = leaves
                .iter()
                .any(|leaf| leaf.starts_with(a) && leaf.starts_with(b));
            let ir = Program {
                roots: vec![Root {
                    id: 1,
                    is_copy: false,
                    is_transferable: true,
                }],
                entry: 0,
                blocks: vec![Block {
                    id: 0,
                    successors: vec![],
                    ops: vec![
                        Op::Borrow {
                            loan: 10,
                            place: place(a),
                            kind: LoanKind::Shared,
                        },
                        Op::Write(place(b)),
                        Op::ReadThrough(10),
                        Op::EndLoan(10),
                    ],
                }],
            };
            let result = check(&ir);
            if conflicts {
                assert_eq!(result.unwrap_err().code, Code::LoanConflict, "{a:?} {b:?}");
                rejected += 1;
            } else {
                result.unwrap();
                accepted += 1;
            }
        }
    }
    assert_eq!(accepted + rejected, 49);
    assert!(accepted > 0 && rejected > 0);
}
