//! Independent concrete path oracle versus the actual V1 Rust bridge.
//! Exhaustive bounded DAGs, not production cyclic CFG admission.
use atto_borrow_checker::atto_compiler_cfg_bridge_v1::{analyze_manifest, CONTRACT};

const EDGES: [(usize, usize); 6] = [(0, 1), (0, 2), (0, 3), (1, 2), (1, 3), (2, 3)];
// N, issue 0/1, end 0/1, marker 0/1, direct read/write owner 0,
// borrowed read 0/1, trap. R is a terminal return.
const OPS: usize = 12;
const R: usize = 12;

fn owner(loan: usize, same: bool) -> usize {
    if same { 0 } else { loan }
}

fn exclusive(loan: usize, mode: usize) -> bool {
    mode & (1 << loan) != 0
}

fn visit(
    g: &[Vec<usize>; 4],
    p: &[usize; 4],
    n: usize,
    live: u8,
    same: bool,
    mode: usize,
) -> bool {
    let op = p[n];
    let has = |loan: usize| live & (1 << loan) != 0;
    let overlaps = |loan: usize| {
        (0..2).any(|other| {
            has(other)
                && owner(loan, same) == owner(other, same)
                && (exclusive(loan, mode) || exclusive(other, mode))
        })
    };
    let next = match op {
        0 => live,
        1 | 2 => {
            let loan = op - 1;
            if has(loan) || overlaps(loan) {
                return false;
            }
            live | (1 << loan)
        }
        3 | 4 => {
            let loan = op - 3;
            if !has(loan) {
                return false;
            }
            live & !(1 << loan)
        }
        5 | 6 | 9 | 10 => {
            let loan = if op < 7 { op - 5 } else { op - 9 };
            if !has(loan) {
                return false;
            }
            live
        }
        7 => {
            if (0..2).any(|loan| has(loan) && owner(loan, same) == 0 && exclusive(loan, mode)) {
                return false;
            }
            live
        }
        8 => {
            if (0..2).any(|loan| has(loan) && owner(loan, same) == 0) {
                return false;
            }
            live
        }
        11 => {
            if live != 0 {
                return false;
            }
            live
        }
        R => return live == 0,
        _ => unreachable!(),
    };
    g[n].iter().all(|&j| visit(g, p, j, next, same, mode))
}

fn wire(g: &[Vec<usize>; 4], p: &[usize; 4], same: bool, mode: usize) -> String {
    use std::fmt::Write;
    let mut w = format!("{CONTRACT}\nF|main|1|4\n");
    for (n, &op) in p.iter().enumerate() {
        let succ = if g[n].is_empty() {
            "-".to_owned()
        } else {
            g[n]
                .iter()
                .map(|j| (j + 1).to_string())
                .collect::<Vec<_>>()
                .join(",")
        };
        let id = n + 1;
        match op {
            1..=6 => {
                let loan = (op - 1) % 2;
                let k = ["I", "E", "M"][(op - 1) / 2];
                let o = owner(loan, same);
                let flag = usize::from(exclusive(loan, mode));
                writeln!(w, "P|{id}|{k}|{}|{o}|{flag}|0|{succ}|-|-|0|0", loan + 1).unwrap();
            }
            7 => writeln!(w, "P|{id}|V|0|0|0|0|{succ}|-|0|0|0").unwrap(),
            8 => writeln!(w, "P|{id}|S|0|0|0|0|{succ}|-|-|0|0").unwrap(),
            9 | 10 => {
                let loan = op - 9;
                writeln!(
                    w,
                    "P|{id}|V|0|0|0|0|{succ}|{}:{}|-|0|0",
                    loan + 1,
                    owner(loan, same)
                )
                .unwrap();
            }
            11 => writeln!(w, "P|{id}|V|0|0|0|0|{succ}|-|-|1|0").unwrap(),
            R => writeln!(w, "P|{id}|R|0|0|0|0|-|-|-|0|0").unwrap(),
            0 => writeln!(w, "P|{id}|V|0|0|0|0|{succ}|-|-|0|0").unwrap(),
            _ => unreachable!(),
        }
    }
    w.push_str("END\n");
    w
}

#[test]
fn actual_bridge_agrees_with_concrete_dag_path_oracle() {
    let mut graphs = 0;
    let mut checks = 0;
    let mut accepted = 0;
    for mask in 0..64 {
        let mut g: [Vec<usize>; 4] = std::array::from_fn(|_| Vec::new());
        for (i, &(a, b)) in EDGES.iter().enumerate() {
            if mask & (1 << i) != 0 {
                g[a].push(b);
            }
        }
        if g[..3].iter().any(Vec::is_empty) {
            continue;
        }
        let mut reachable = [false; 4];
        reachable[0] = true;
        for n in 0..4 {
            if reachable[n] {
                for &j in &g[n] {
                    reachable[j] = true;
                }
            }
        }
        if !reachable.iter().all(|&v| v) {
            continue;
        }
        graphs += 1;
        for same in [false, true] {
            for mode in 0..4 {
                for a in 0..OPS {
                    for b in 0..OPS {
                        for c in 0..OPS {
                            let p = [a, b, c, R];
                            // Wire V1 has a static single issuer per loan.
                            if [1, 2]
                                .iter()
                                .any(|i| p.iter().filter(|x| *x == i).count() > 1)
                            {
                                continue;
                            }
                            let want = visit(&g, &p, 0, 0, same, mode);
                            let source = wire(&g, &p, same, mode);
                            let got = analyze_manifest(&source);
                            assert_eq!(got.is_ok(), want, "{source}\n{got:?}");
                            checks += 1;
                            accepted += usize::from(want);
                        }
                    }
                }
            }
        }
    }
    assert_eq!(
        (graphs, checks, accepted, checks - accepted),
        (10, 132800, 5516, 127284)
    );
    println!(
        "ACTUAL_RUST_BRIDGE_PATH_CHECKS={checks}; accepted={accepted}; rejected={}",
        checks - accepted
    );
}
