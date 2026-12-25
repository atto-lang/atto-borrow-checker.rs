//! Incremental L3 cross-check: a content-addressed, per-function verdict cache.
//!
//! Faster-than-Rust compiles mean a one-function edit must not re-verify a
//! whole package. The canonical verdict, deciding engine and zero-GC memory
//! plan of an exported function are pure functions of
//!
//! * the checker itself (identified by the SHA-256 of its executable, or an
//!   explicit identity supplied by the embedder),
//! * the engine mode (`v0` | `hybrid`), and
//! * the function's canonical MIR *minus producer provenance values*.
//!
//! `verify_mir` only checks the producer's *shape* (40/64-hex digests, nonzero
//! unit/function ids), so the key normalizes valid provenance to fixed
//! placeholders: editing another function in the same source file changes
//! `sourceSha256` but not this function's key, so only the edited function is
//! re-verified. A record whose provenance is malformed is never cached; it is
//! always computed directly, so the cache cannot hide an envelope rejection.
//!
//! Soundness: a hit returns exactly the outcome a fresh run would compute for
//! byte-identical key material. Entries are self-describing (schema + key);
//! anything undecodable or mismatched is a miss and is overwritten. Entries
//! are written via a temp file and rename so concurrent writers never expose
//! a torn entry. There are no timestamps or mtime heuristics.
//!
//! Interprocedural note: MIR V1 is intraprocedural. Calls are already lowered
//! by the producer into Borrow/Move/Drop ops against callee *signatures*, so a
//! callee signature change changes the caller's MIR and therefore its key; a
//! callee *body* change does not, which is the namespace/package early cutoff.
use crate::conformance_v1::{self, verdict_for_mir_with, EngineMode};
use crate::hybrid_v1::Engine;
use crate::mir_v1::{MirFunction, Producer};
use crate::wire_v1::{encode_mir, parse_json, write_json, Json, WireMir};
use std::path::{Path, PathBuf};

pub const ENTRY_SCHEMA: &str = "atto-borrow-verdict-cache-entry-v1";
const KEY_DOMAIN: &[u8] = b"atto-borrow-verdict-cache-key-v1\0";
const PLACEHOLDER_GIT_SHA: &str = "0000000000000000000000000000000000000000";
const PLACEHOLDER_SOURCE_SHA: &str =
    "0000000000000000000000000000000000000000000000000000000000000000";

/// Everything the cross-check derives from one exported MIR function.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Outcome {
    /// `None` = canonical ACCEPT, `Some(code)` = canonical REJECT.
    pub code: Option<String>,
    pub engine: Engine,
    /// `Verdict::to_json` plus `"engine"`, exactly as the report prints it.
    pub canonical: Json,
    pub memory: Option<Json>,
    pub strategy: Option<&'static str>,
}

/// Compute an outcome from scratch (the cache-miss path).
pub fn compute(mir: &WireMir, mode: EngineMode) -> Outcome {
    let (verdict, engine) = verdict_for_mir_with(mir, mode);
    let plan = conformance_v1::memory_plan(&verdict, &conformance_v1::program_of_mir(mir));
    let mut canonical = verdict.to_json();
    if let Json::Obj(fields) = &mut canonical {
        fields.push(("engine".to_string(), Json::Str(engine.name().to_string())));
    }
    return Outcome {
        code: verdict.code().map(str::to_string),
        engine,
        canonical,
        memory: plan.as_ref().map(conformance_v1::memory_json),
        strategy: plan.as_ref().map(|p| p.strategy.name()),
    };
}

fn mode_name(mode: EngineMode) -> &'static str {
    return if mode == EngineMode::Hybrid {
        "hybrid"
    } else {
        "v0"
    };
}

fn valid_provenance(producer: &Producer) -> bool {
    let hex = |v: &str, n: usize| v.len() == n && v.bytes().all(|b| b.is_ascii_hexdigit());
    return hex(&producer.compiler_git_sha, 40)
        && hex(&producer.source_sha256, 64)
        && producer.source_unit_id != 0
        && producer.function_id != 0;
}

/// Content-addressed key, or `None` when the record must not be cached.
pub fn key(mir: &WireMir, mode: EngineMode, checker: &[u8; 32]) -> Option<[u8; 32]> {
    if !valid_provenance(&mir.function.producer) {
        return None;
    }
    let normalized = MirFunction {
        producer: Producer {
            compiler_git_sha: PLACEHOLDER_GIT_SHA.to_string(),
            source_sha256: PLACEHOLDER_SOURCE_SHA.to_string(),
            source_unit_id: 1,
            function_id: 1,
        },
        ..mir.function.clone()
    };
    let mut material = Vec::with_capacity(1024);
    let mut field = |bytes: &[u8]| {
        material.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
        material.extend_from_slice(bytes);
    };
    field(KEY_DOMAIN);
    field(checker);
    field(mode_name(mode).as_bytes());
    field(write_json(&encode_mir(&normalized)).as_bytes());
    for (block, instruction, kind) in &mir.unsupported {
        field(&block.to_le_bytes());
        field(&instruction.to_le_bytes());
        field(kind.as_bytes());
    }
    return Some(sha256(&material));
}

pub fn hex(digest: &[u8; 32]) -> String {
    return digest.iter().map(|b| format!("{b:02x}")).collect();
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CacheStats {
    pub hits: u64,
    pub misses: u64,
    /// Records computed directly because their provenance is malformed.
    pub uncacheable: u64,
}

/// Directory-backed verdict cache (`<dir>/<k0k1>/<key>.json`).
pub struct VerdictCache {
    dir: PathBuf,
    checker: [u8; 32],
    pub stats: CacheStats,
}

impl VerdictCache {
    /// A cache whose checker identity is the SHA-256 of the running binary,
    /// so any checker change (code, engine, dependency) invalidates it.
    pub fn for_current_exe(dir: impl Into<PathBuf>) -> Result<Self, String> {
        let exe = std::env::current_exe().map_err(|e| format!("current_exe: {e}"))?;
        let bytes = std::fs::read(&exe).map_err(|e| format!("{}: {e}", exe.display()))?;
        return Self::with_identity(dir, sha256(&bytes));
    }

    pub fn with_identity(dir: impl Into<PathBuf>, checker: [u8; 32]) -> Result<Self, String> {
        let dir = dir.into();
        std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        return Ok(VerdictCache {
            dir,
            checker,
            stats: CacheStats::default(),
        });
    }

    fn path(&self, key_hex: &str) -> PathBuf {
        return self.dir.join(&key_hex[..2]).join(format!("{key_hex}.json"));
    }

    /// Return the cached outcome, or compute, store and return it.
    pub fn outcome(&mut self, mir: &WireMir, mode: EngineMode) -> Outcome {
        let Some(digest) = key(mir, mode, &self.checker) else {
            self.stats.uncacheable += 1;
            return compute(mir, mode);
        };
        let key_hex = hex(&digest);
        let path = self.path(&key_hex);
        if let Some(outcome) = read_entry(&path, &key_hex) {
            self.stats.hits += 1;
            return outcome;
        }
        self.stats.misses += 1;
        let outcome = compute(mir, mode);
        // A failed write only costs a future miss; it never affects results.
        let _ = write_entry(&path, &key_hex, &outcome);
        return outcome;
    }
}

fn entry_json(key_hex: &str, outcome: &Outcome) -> Json {
    let opt = |v: Option<&str>| v.map_or(Json::Null, |v| Json::Str(v.to_string()));
    return Json::Obj(vec![
        ("schema".into(), Json::Str(ENTRY_SCHEMA.into())),
        ("key".into(), Json::Str(key_hex.into())),
        ("code".into(), opt(outcome.code.as_deref())),
        ("engine".into(), Json::Str(outcome.engine.name().into())),
        ("canonical".into(), outcome.canonical.clone()),
        (
            "memory".into(),
            outcome.memory.clone().unwrap_or(Json::Null),
        ),
        ("strategy".into(), opt(outcome.strategy)),
    ]);
}

fn write_entry(path: &Path, key_hex: &str, outcome: &Outcome) -> std::io::Result<()> {
    let parent = path.parent().expect("entry path has a shard directory");
    std::fs::create_dir_all(parent)?;
    let tmp = parent.join(format!(".{key_hex}.{}.tmp", std::process::id()));
    std::fs::write(&tmp, write_json(&entry_json(key_hex, outcome)))?;
    return std::fs::rename(&tmp, path);
}

fn field<'a>(fields: &'a [(String, Json)], name: &str) -> Option<&'a Json> {
    return fields.iter().find(|(k, _)| k == name).map(|(_, v)| v);
}

fn read_entry(path: &Path, key_hex: &str) -> Option<Outcome> {
    let text = std::fs::read_to_string(path).ok()?;
    let Json::Obj(fields) = parse_json(&text).ok()? else {
        return None;
    };
    let str_of = |name: &str| match field(&fields, name) {
        Some(Json::Str(v)) => Some(Some(v.clone())),
        Some(Json::Null) => Some(None),
        _ => None,
    };
    if str_of("schema")?.as_deref() != Some(ENTRY_SCHEMA)
        || str_of("key")?.as_deref() != Some(key_hex)
    {
        return None;
    }
    let engine = match str_of("engine")?.as_deref() {
        Some("v0") => Engine::V0,
        Some("cyclic_v1") => Engine::CyclicV1,
        _ => return None,
    };
    let strategy = match str_of("strategy")?.as_deref() {
        None => None,
        Some("STATIC") => Some("STATIC"),
        Some("STATIC_WITH_FLAGS") => Some("STATIC_WITH_FLAGS"),
        Some("REGION_MANAGED") => Some("REGION_MANAGED"),
        Some(_) => return None,
    };
    let canonical = field(&fields, "canonical")?.clone();
    if !matches!(canonical, Json::Obj(_)) {
        return None;
    }
    let memory = match field(&fields, "memory")? {
        Json::Null => None,
        other => Some(other.clone()),
    };
    if memory.is_some() != strategy.is_some() {
        return None;
    }
    return Some(Outcome {
        code: str_of("code")?,
        engine,
        canonical,
        memory,
        strategy,
    });
}

/// SHA-256 (FIPS 180-4). The crate has no dependencies, so it carries its own.
pub fn sha256(data: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let mut message = data.to_vec();
    let bit_len = (data.len() as u64).wrapping_mul(8);
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in message.as_chunks::<64>().0 {
        let mut w = [0u32; 64];
        for (i, word) in chunk.as_chunks::<4>().0.iter().enumerate() {
            w[i] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ (!e & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (slot, value) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *slot = slot.wrapping_add(value);
        }
    }
    let mut out = [0u8; 32];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    return out;
}
