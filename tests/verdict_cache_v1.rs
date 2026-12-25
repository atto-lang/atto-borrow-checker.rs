//! Incremental L3 cross-check: the per-function verdict cache must be
//! observationally identical to a fresh run, and must key on exactly the
//! inputs the canonical verdict depends on.

use atto_borrow_checker::conformance_v1::EngineMode;
use atto_borrow_checker::mir_v1::Producer;
use atto_borrow_checker::verdict_cache_v1::{compute, hex, key, sha256, VerdictCache};
use atto_borrow_checker::wire_v1::{decode_mir, encode_mir, mir_from_program, write_json, WireMir};
use atto_borrow_checker::{Block, Op, Program, Traits};

const EXAMPLE_REPORT: &str = include_str!("../conformance/examples/backend-report.example.jsonl");

fn producer(git: char, source: char, unit: u64, function: u64) -> Producer {
    return Producer {
        compiler_git_sha: git.to_string().repeat(40),
        source_sha256: source.to_string().repeat(64),
        source_unit_id: unit,
        function_id: function,
    };
}

fn init(owner: u32) -> Op {
    return Op::Init {
        owner,
        traits: Traits {
            is_copy: false,
            is_send: false,
        },
    };
}

fn wire(ops: Vec<Op>, producer: Producer) -> WireMir {
    let program = Program {
        entry: 0,
        blocks: vec![Block {
            id: 0,
            operations: ops,
            successors: vec![],
        }],
    };
    let json = encode_mir(&mir_from_program(&program, producer));
    return decode_mir(&json, "mir").unwrap();
}

fn accept_ops() -> Vec<Op> {
    return vec![init(1), Op::Drop { owner: 1 }, Op::Return];
}

fn reject_ops() -> Vec<Op> {
    return vec![
        init(1),
        Op::Drop { owner: 1 },
        Op::Drop { owner: 1 },
        Op::Return,
    ];
}

fn scratch(name: &str) -> std::path::PathBuf {
    let dir =
        std::env::temp_dir().join(format!("atto-verdict-cache-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    return dir;
}

#[test]
fn sha256_matches_fips_180_vectors() {
    assert_eq!(
        hex(&sha256(b"")),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(
        hex(&sha256(b"abc")),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    let long = b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq";
    assert_eq!(
        hex(&sha256(long)),
        "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
    );
}

#[test]
fn key_ignores_provenance_values_but_not_function_content() {
    let id = [7u8; 32];
    let hybrid = EngineMode::Hybrid;
    let base = key(&wire(accept_ops(), producer('a', 'b', 1, 1)), hybrid, &id).unwrap();
    // Another function in the same file changed (sourceSha256), the compiler
    // moved (git sha), or ids were renumbered: same function, same key.
    for other in [
        producer('c', 'b', 1, 1),
        producer('a', 'd', 1, 1),
        producer('a', 'b', 9, 4),
    ] {
        assert_eq!(key(&wire(accept_ops(), other), hybrid, &id), Some(base));
    }
    // The function body, engine mode or checker identity changed: new key.
    let p = || producer('a', 'b', 1, 1);
    assert_ne!(key(&wire(reject_ops(), p()), hybrid, &id), Some(base));
    assert_ne!(
        key(&wire(accept_ops(), p()), EngineMode::V0, &id),
        Some(base)
    );
    assert_ne!(
        key(&wire(accept_ops(), p()), hybrid, &[8u8; 32]),
        Some(base)
    );
}

#[test]
fn malformed_provenance_is_never_cached() {
    let mut bad = wire(accept_ops(), producer('a', 'b', 1, 1));
    bad.function.producer.source_sha256 = "short".into();
    assert_eq!(key(&bad, EngineMode::Hybrid, &[0u8; 32]), None);
    let dir = scratch("uncacheable");
    let mut cache = VerdictCache::with_identity(&dir, [0u8; 32]).unwrap();
    let outcome = cache.outcome(&bad, EngineMode::Hybrid);
    assert_eq!(outcome, compute(&bad, EngineMode::Hybrid));
    assert!(outcome.code.is_some(), "envelope rejection is not hidden");
    assert_eq!(cache.stats.uncacheable, 1);
    assert_eq!((cache.stats.hits, cache.stats.misses), (0, 0));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn hits_are_identical_to_fresh_computation_and_corruption_is_a_miss() {
    let dir = scratch("hits");
    for ops in [accept_ops(), reject_ops()] {
        let mir = wire(ops, producer('a', 'b', 1, 1));
        let fresh = compute(&mir, EngineMode::Hybrid);
        let mut cache = VerdictCache::with_identity(&dir, [1u8; 32]).unwrap();
        assert_eq!(cache.outcome(&mir, EngineMode::Hybrid), fresh);
        assert_eq!(cache.outcome(&mir, EngineMode::Hybrid), fresh);
        assert_eq!((cache.stats.hits, cache.stats.misses), (1, 1));

        // A torn or tampered entry is a miss and is rewritten.
        let digest = key(&mir, EngineMode::Hybrid, &[1u8; 32]).unwrap();
        let name = hex(&digest);
        let path = dir.join(&name[..2]).join(format!("{name}.json"));
        std::fs::write(&path, "{\"schema\":\"bogus\"}").unwrap();
        let mut cache = VerdictCache::with_identity(&dir, [1u8; 32]).unwrap();
        assert_eq!(cache.outcome(&mir, EngineMode::Hybrid), fresh);
        assert_eq!(cache.outcome(&mir, EngineMode::Hybrid), fresh);
        assert_eq!((cache.stats.hits, cache.stats.misses), (1, 1));

        // A different checker build never reuses entries.
        let mut cache = VerdictCache::with_identity(&dir, [2u8; 32]).unwrap();
        assert_eq!(cache.outcome(&mir, EngineMode::Hybrid), fresh);
        assert_eq!(cache.stats.misses, 1);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn accepted_function_cache_carries_the_zero_gc_plan() {
    let dir = scratch("plan");
    let mir = wire(accept_ops(), producer('a', 'b', 1, 1));
    let mut cache = VerdictCache::with_identity(&dir, [3u8; 32]).unwrap();
    let first = cache.outcome(&mir, EngineMode::Hybrid);
    let second = cache.outcome(&mir, EngineMode::Hybrid);
    assert_eq!(first.code, None);
    assert_eq!(second.strategy, first.strategy);
    assert!(second.strategy.is_some());
    assert_eq!(
        second.memory.as_ref().map(write_json),
        first.memory.as_ref().map(write_json)
    );
    let _ = std::fs::remove_dir_all(&dir);
}

fn run_cross_check(flags: &[&str]) -> (Option<i32>, Vec<String>) {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let mut child = Command::new(env!("CARGO_BIN_EXE_atto-borrow-conform"))
        .args(["cross-check", "-"])
        .args(flags)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(EXAMPLE_REPORT.as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    let lines = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(str::to_string)
        .collect();
    return (output.status.code(), lines);
}

#[test]
fn cli_cached_runs_print_the_same_records_and_report_hits() {
    let dir = scratch("cli");
    let dir_arg = dir.to_str().unwrap();
    let (status, plain) = run_cross_check(&[]);
    let (cold_status, cold) = run_cross_check(&["--cache-dir", dir_arg]);
    let (warm_status, warm) = run_cross_check(&["--cache-dir", dir_arg]);
    assert_eq!((cold_status, warm_status), (status, status));
    let records = |lines: &[String]| lines[..lines.len() - 1].to_vec();
    assert_eq!(records(&cold), records(&plain));
    assert_eq!(records(&warm), records(&plain));

    let exported = EXAMPLE_REPORT
        .lines()
        .filter(|line| line.contains("\"mir\":{"))
        .count();
    assert!(exported > 0);
    let cold_summary = cold.last().unwrap();
    let warm_summary = warm.last().unwrap();
    assert!(
        cold_summary.contains(&format!("\"misses\":{exported}")),
        "{cold_summary}"
    );
    assert!(
        warm_summary.contains(&format!("\"hits\":{exported}")),
        "{warm_summary}"
    );
    assert!(warm_summary.contains("\"misses\":0"), "{warm_summary}");
    assert!(
        warm_summary.contains("\"sourcesReverified\":0"),
        "{warm_summary}"
    );
    assert!(!plain.last().unwrap().contains("\"cache\""));
    let _ = std::fs::remove_dir_all(&dir);
}
