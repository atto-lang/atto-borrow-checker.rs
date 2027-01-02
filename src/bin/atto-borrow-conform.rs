//! `atto-borrow-conform`: run the canonical checker as the conformance oracle
//! for the `atto-source.*` backends.
//!
//! Exit status: 0 conformant, 1 nonconformant, 2 usage or input error.
//! Output is JSON Lines on stdout; the final line is a `summary` object.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::process::ExitCode;

use atto_borrow_checker::conformance_v1::{
    self, compare_graph_results, decode_backend_record, decode_graph_corpus, decode_graph_result,
    run_graph_corpus, CrossPolicy, GraphCorpus, ReportInventory, REGISTRY,
};
use atto_borrow_checker::conformance_v1::{EngineMode, Verdict};
use atto_borrow_checker::hybrid_v1::Engine;
use atto_borrow_checker::ownership_programs_v1::{self, Programs, Rendered};
use atto_borrow_checker::random_ownership_v1;
use atto_borrow_checker::verdict_cache_v1;
use atto_borrow_checker::wire_v1::{self, parse_json, write_json, Json, MAX_DOCUMENT_BYTES};

const USAGE: &str = "usage:
  atto-borrow-conform source-contract <source.atto|->
      Check bounded source-level lifetime relations before MIR comparison.
  atto-borrow-conform graph-cases <graph-cases.json>
      Canonical self-conformance over the L1 corpus.
  atto-borrow-conform graph-results <graph-cases.json> <results.jsonl> [--require-full]
      L1: compare one backend engine's graph results to the corpus (exact codes).
      UNSUPPORTED cases are tolerated coverage gaps unless --require-full.
  atto-borrow-conform verify-mir <mir.json|->
      Canonically verify one atto-borrow-mir-v1 function.
  atto-borrow-conform verify-mir-paired-sends-v1 <mir.json|->
      Strict paired-settlement verification, without hybrid fallback.
  atto-borrow-conform cross-check <report.jsonl|-> [--allow-stricter|--require-agreement] [--source-inventory <inventory.json>] [--require-mir] [--engine v0|hybrid] [--cache-dir <dir>]
      L3: re-verify each backend-exported function and classify disagreement.
      --require-agreement fails any record without a matching canonical verdict.
      --source-inventory binds the report to independent source and function identities and requires agreement.
      --cache-dir reuses per-function verdicts keyed on canonical MIR content
      and the checker binary hash (incremental; see verdict_cache_v1).
  atto-borrow-conform render-programs <programs.json> <dialect> <new-dir>
      Write the shared ownership programs as one compiler spells them.
  atto-borrow-conform check-programs <programs.json> <dialect> <report.jsonl|-> [--backend <name>] [--require-graphs]
      Compare that compiler's report on them with the expected verdicts.
      --backend names a compiler that uses the dialect of another one.
      --require-graphs also fails a right verdict that no exported graph confirms.
  atto-borrow-conform random-programs <programs.json> <dialect> <seed> <count>
      Print the same document with random cases, for the two commands above.
  atto-borrow-conform registry
      Print the canonical code registry as TSV (code, class, families).";

fn read_input(path: &str) -> Result<String, String> {
    let mut text = String::new();
    if path == "-" {
        std::io::stdin()
            .take(MAX_DOCUMENT_BYTES as u64 * 64 + 1)
            .read_to_string(&mut text)
            .map_err(|e| format!("stdin: {e}"))?;
    } else {
        text = std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
    }
    return Ok(text);
}

fn parse_doc(path: &str) -> Result<Json, String> {
    let text = read_input(path)?;
    return parse_json(&text).map_err(|e| format!("{path}: {e}"));
}

/// Non-empty, non-comment lines of a JSON Lines file, each parsed.
fn parse_lines(path: &str) -> Result<Vec<(usize, Json)>, String> {
    let text = read_input(path)?;
    let mut out = Vec::new();
    for (index, line) in text.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let value = parse_json(trimmed).map_err(|e| format!("{path}:{}: {e}", index + 1))?;
        out.push((index + 1, value));
    }
    return Ok(out);
}

fn obj(fields: Vec<(&str, Json)>) -> Json {
    return Json::Obj(
        fields
            .into_iter()
            .map(|(k, v)| (k.to_string(), v))
            .collect(),
    );
}

fn s(v: &str) -> Json {
    return Json::Str(v.to_string());
}

fn opt_s(v: Option<&str>) -> Json {
    return v.map_or(Json::Null, s);
}

fn counts_json(counts: &BTreeMap<&'static str, u64>) -> Json {
    return Json::Obj(
        counts
            .iter()
            .map(|(k, v)| (k.to_string(), Json::Int(*v)))
            .collect(),
    );
}

fn load_corpus(path: &str) -> Result<GraphCorpus, String> {
    return decode_graph_corpus(&parse_doc(path)?).map_err(|e| format!("{path}: {e}"));
}

fn cmd_source_contract(path: &str) -> Result<bool, String> {
    use atto_borrow_checker::source_precheck_v1::{contracts, MAX_SOURCE_BYTES};
    let mut source = String::new();
    let stream: Box<dyn Read> = if path == "-" {
        Box::new(std::io::stdin())
    } else {
        Box::new(std::fs::File::open(path).map_err(|e| format!("{path}: {e}"))?)
    };
    stream
        .take(MAX_SOURCE_BYTES as u64 + 1)
        .read_to_string(&mut source)
        .map_err(|e| format!("{path}: {e}"))?;
    let verdict = contracts::verify(&source);
    if let Err(contracts::Error::Unsupported) = verdict {
        return Err(format!("{path}: UNSUPPORTED_SOURCE_PROFILE"));
    }
    println!(
        "{}",
        write_json(&obj(vec![
            ("schema", s("atto-borrow-source-contract-v1")),
            ("sourcePath", s(path)),
            (
                "verdict",
                s(if verdict.is_ok() { "accept" } else { "reject" })
            ),
            ("code", opt_s(verdict.err().map(contracts::Error::code))),
        ]))
    );
    Ok(verdict.is_ok())
}

fn cmd_graph_cases(path: &str) -> Result<bool, String> {
    let corpus = load_corpus(path)?;
    let outcomes = run_graph_corpus(&corpus);
    let mut failures = 0u64;
    for outcome in &outcomes {
        if !outcome.conforms {
            failures += 1;
        }
        println!(
            "{}",
            write_json(&obj(vec![
                ("case", s(&outcome.id)),
                ("expected", opt_s(outcome.expected.as_deref())),
                ("canonical", outcome.actual.to_json()),
                ("conforms", Json::Bool(outcome.conforms)),
            ]))
        );
    }
    println!(
        "{}",
        write_json(&obj(vec![(
            "summary",
            obj(vec![
                ("level", s("L1-canonical")),
                ("schema", s(&corpus.schema)),
                (
                    "engine",
                    s(if corpus.engine == EngineMode::Hybrid {
                        "hybrid"
                    } else {
                        "v0"
                    }),
                ),
                ("cases", Json::Int(outcomes.len() as u64)),
                ("failures", Json::Int(failures)),
            ]),
        )]))
    );
    return Ok(failures == 0);
}

fn cmd_graph_results(
    corpus_path: &str,
    results_path: &str,
    require_full: bool,
) -> Result<bool, String> {
    let corpus = load_corpus(corpus_path)?;
    let mut results = Vec::new();
    let mut backend: Option<String> = None;
    for (line, value) in parse_lines(results_path)? {
        let result =
            decode_graph_result(&value).map_err(|e| format!("{results_path}:{line}: {e}"))?;
        match &backend {
            None => backend = Some(result.backend.clone()),
            Some(b) if *b != result.backend => {
                return Err(format!(
                    "{results_path}:{line}: mixed backends {b:?} and {:?}",
                    result.backend
                ))
            }
            Some(_) => {}
        }
        results.push(result);
    }
    let mut counts: BTreeMap<&'static str, u64> = BTreeMap::new();
    let mut failures = 0u64;
    for (case, class) in compare_graph_results(&corpus, &results) {
        *counts.entry(class.name()).or_default() += 1;
        if class.fails(require_full) {
            failures += 1;
        }
        println!(
            "{}",
            write_json(&obj(vec![("case", s(&case)), ("class", s(class.name()))]))
        );
    }
    println!(
        "{}",
        write_json(&obj(vec![(
            "summary",
            obj(vec![
                ("level", s("L1-backend")),
                ("backend", opt_s(backend.as_deref())),
                ("cases", Json::Int(corpus.cases.len() as u64)),
                ("requireFull", Json::Bool(require_full)),
                ("failures", Json::Int(failures)),
                ("counts", counts_json(&counts)),
            ]),
        )]))
    );
    return Ok(failures == 0);
}

fn cmd_verify_mir(path: &str) -> Result<bool, String> {
    let doc = parse_doc(path)?;
    let mir = wire_v1::decode_mir(&doc, "").map_err(|e| format!("{path}: {e}"))?;
    let (verdict, engine) = conformance_v1::verdict_for_mir_with(&mir, EngineMode::Hybrid);
    let mut json = canonical_json(&verdict, engine);
    let memory = conformance_v1::memory_plan(&verdict, &conformance_v1::program_of_mir(&mir));
    if let Json::Obj(fields) = &mut json {
        fields.push((
            "memory".to_string(),
            memory
                .as_ref()
                .map_or(Json::Null, conformance_v1::memory_json),
        ));
    }
    println!("{}", write_json(&json));
    return Ok(verdict.is_accept());
}

fn cmd_verify_mir_paired_sends_v1(path: &str) -> Result<bool, String> {
    let doc = parse_doc(path)?;
    let mir = wire_v1::decode_mir(&doc, "").map_err(|e| format!("{path}: {e}"))?;
    let verdict = conformance_v1::verdict_for_mir_paired_sends_v1(&mir);
    let mut json = canonical_json(&verdict, Engine::V0);
    if let Json::Obj(fields) = &mut json {
        fields.push(("profile".to_string(), s("paired-sends-v1")));
        fields.push(("scope".to_string(), s("MODEL_ONLY")));
        let memory = conformance_v1::memory_plan(&verdict, &conformance_v1::program_of_mir(&mir));
        fields.push((
            "memory".to_string(),
            memory
                .as_ref()
                .map_or(Json::Null, conformance_v1::memory_json),
        ));
    }
    println!("{}", write_json(&json));
    return Ok(verdict.is_accept());
}

fn canonical_json(verdict: &Verdict, engine: Engine) -> Json {
    let mut json = verdict.to_json();
    if let Json::Obj(fields) = &mut json {
        fields.push(("engine".to_string(), s(engine.name())));
    }
    return json;
}

fn cmd_cross_check(
    path: &str,
    policy: CrossPolicy,
    mode: EngineMode,
    require_agreement: bool,
    source_inventory_path: Option<&str>,
    cache_dir: Option<&str>,
) -> Result<bool, String> {
    let mut cache = cache_dir
        .map(verdict_cache_v1::VerdictCache::for_current_exe)
        .transpose()?;
    let mut reverified_sources: BTreeSet<String> = BTreeSet::new();
    let mut all_sources: BTreeSet<String> = BTreeSet::new();
    let inventory_doc = source_inventory_path
        .map(|path| parse_doc(path).map(|doc| (path, doc)))
        .transpose()?;
    let mut inventory = inventory_doc
        .as_ref()
        .map(|(path, doc)| ReportInventory::decode(doc).map_err(|e| format!("{path}: {e}")))
        .transpose()?;
    let mut cyclic_decided = 0u64;
    let mut strategies: BTreeMap<&'static str, u64> = BTreeMap::new();
    let mut counts: BTreeMap<&'static str, u64> = BTreeMap::new();
    let mut per_backend: BTreeMap<String, BTreeMap<&'static str, u64>> = BTreeMap::new();
    let mut failures = 0u64;
    let mut records = 0u64;
    for (line, value) in parse_lines(path)? {
        let record = decode_backend_record(&value).map_err(|e| format!("{path}:{line}: {e}"))?;
        if let Some(inventory) = &mut inventory {
            inventory
                .observe(&record)
                .map_err(|e| format!("{path}:{line}: {e}"))?;
        }
        records += 1;
        all_sources.insert(record.source_path.clone());
        let misses_before = cache.as_ref().map(|c| c.stats.misses + c.stats.uncacheable);
        // Canonical verdict + zero-GC plan, reused per function when cached.
        let outcome = record.mir.as_ref().ok().map(|mir| match cache.as_mut() {
            Some(cache) => cache.outcome(mir, mode),
            None => verdict_cache_v1::compute(mir, mode),
        });
        if let (Some(before), Some(cache)) = (misses_before, cache.as_ref()) {
            if cache.stats.misses + cache.stats.uncacheable != before {
                reverified_sources.insert(record.source_path.clone());
            }
        }
        let class = conformance_v1::classify_outcome(
            &record.local,
            outcome.as_ref().map(|o| o.code.as_deref()),
        );
        if let Some(strategy) = outcome.as_ref().and_then(|o| o.strategy) {
            *strategies.entry(strategy).or_default() += 1;
        }
        if outcome
            .as_ref()
            .is_some_and(|o| o.engine == Engine::CyclicV1)
        {
            cyclic_decided += 1;
        }
        let fails = if require_agreement {
            class != conformance_v1::CrossClass::Agree
        } else {
            class.fails(policy)
        };
        if fails {
            failures += 1;
        }
        *counts.entry(class.name()).or_default() += 1;
        *per_backend
            .entry(record.backend.clone())
            .or_default()
            .entry(class.name())
            .or_default() += 1;
        println!(
            "{}",
            write_json(&obj(vec![
                ("line", Json::Int(line as u64)),
                ("backend", s(&record.backend)),
                ("compilerGitSha", s(&record.compiler_git_sha)),
                ("sourcePath", s(&record.source_path)),
                ("case", opt_s(record.case.as_deref())),
                ("function", s(&record.function)),
                (
                    "local",
                    obj(vec![
                        (
                            "verdict",
                            s(if record.local.accept {
                                "accept"
                            } else {
                                "reject"
                            }),
                        ),
                        ("code", opt_s(record.local.code.as_deref())),
                    ]),
                ),
                (
                    "canonical",
                    outcome.as_ref().map_or(Json::Null, |o| o.canonical.clone()),
                ),
                (
                    "memory",
                    outcome
                        .as_ref()
                        .and_then(|o| o.memory.clone())
                        .unwrap_or(Json::Null),
                ),
                (
                    "mirUnavailable",
                    opt_s(record.mir.as_ref().err().map(String::as_str)),
                ),
                ("class", s(class.name())),
                ("fails", Json::Bool(fails)),
            ]))
        );
    }
    if let Some(inventory) = inventory {
        inventory.finish().map_err(|e| format!("{path}: {e}"))?;
    } else if records == 0 {
        return Err(format!("{path}: report contains no function records"));
    }
    let mut summary = vec![
        ("level", s("L3-cross-check")),
        ("records", Json::Int(records)),
        ("failures", Json::Int(failures)),
        ("allowStricter", Json::Bool(policy.allow_stricter)),
        ("requireMir", Json::Bool(policy.require_mir)),
        ("requireAgreement", Json::Bool(require_agreement)),
        (
            "engine",
            s(if mode == EngineMode::Hybrid {
                "hybrid"
            } else {
                "v0"
            }),
        ),
        ("decidedByCyclicV1", Json::Int(cyclic_decided)),
        ("memoryStrategies", counts_json(&strategies)),
        ("counts", counts_json(&counts)),
        (
            "byBackend",
            Json::Obj(
                per_backend
                    .iter()
                    .map(|(b, c)| (b.clone(), counts_json(c)))
                    .collect(),
            ),
        ),
    ];
    if source_inventory_path.is_some() {
        summary.push(("sourceInventoryChecked", Json::Bool(true)));
    }
    if let Some(cache) = &cache {
        summary.push((
            "cache",
            obj(vec![
                ("hits", Json::Int(cache.stats.hits)),
                ("misses", Json::Int(cache.stats.misses)),
                ("uncacheable", Json::Int(cache.stats.uncacheable)),
                ("sources", Json::Int(all_sources.len() as u64)),
                (
                    "sourcesReverified",
                    Json::Int(reverified_sources.len() as u64),
                ),
            ]),
        ));
    }
    println!("{}", write_json(&obj(vec![("summary", obj(summary))])));
    return Ok(failures == 0);
}

fn cmd_registry() -> Result<bool, String> {
    println!("code\tclass\tfamilies");
    for info in REGISTRY {
        println!(
            "{}\t{}\t{}",
            info.code,
            info.class.name(),
            info.families.join(",")
        );
    }
    return Ok(true);
}

fn load_programs(path: &str) -> Result<Programs, String> {
    return ownership_programs_v1::decode(&parse_doc(path)?).map_err(|e| format!("{path}: {e}"));
}

/// The directory must be new, so that a stale program can never be reported on.
fn cmd_random_programs(path: &str, dialect: &str, seed: &str, count: &str) -> Result<bool, String> {
    let seed = seed.parse().map_err(|e| format!("seed {seed:?}: {e}"))?;
    let count = count.parse().map_err(|e| format!("count {count:?}: {e}"))?;
    let document = random_ownership_v1::corpus(&parse_doc(path)?, dialect, seed, count)
        .map_err(|e| format!("{path}: {e}"))?;
    ownership_programs_v1::decode(&document).map_err(|e| format!("random programs: {e}"))?;
    println!("{}", write_json(&document));
    return Ok(true);
}

fn cmd_render_programs(path: &str, dialect: &str, dir: &str) -> Result<bool, String> {
    let programs = load_programs(path)?;
    let mut sources = Vec::new();
    let mut libraries = Vec::new();
    let mut gaps = 0u64;
    for case in &programs.cases {
        match ownership_programs_v1::render(&programs, dialect, case)
            .map_err(|e| format!("{path}: {e}"))?
        {
            Rendered::Source(source) => sources.push((format!("{}.atto", case.id), source)),
            Rendered::Linked { source, library } => {
                sources.push((format!("{}.atto", case.id), source));
                libraries.push((ownership_programs_v1::library_path(&case.id), library));
            }
            Rendered::Gap(missing) => {
                gaps += 1;
                println!(
                    "{}",
                    write_json(&obj(vec![("gap", s(&case.id)), ("missing", s(&missing))]))
                );
            }
        }
    }
    std::fs::create_dir(dir).map_err(|e| format!("{dir}: {e}"))?;
    if !libraries.is_empty() {
        let folder = std::path::Path::new(dir).join("library");
        std::fs::create_dir(&folder).map_err(|e| format!("{}: {e}", folder.display()))?;
    }
    for (name, source) in sources.iter().chain(&libraries) {
        let file = std::path::Path::new(dir).join(name);
        std::fs::write(&file, source).map_err(|e| format!("{}: {e}", file.display()))?;
    }
    println!(
        "{}",
        write_json(&obj(vec![(
            "summary",
            obj(vec![
                ("dialect", s(dialect)),
                ("programs", Json::Int(sources.len() as u64)),
                ("gaps", Json::Int(gaps)),
            ]),
        )]))
    );
    return Ok(true);
}

fn cmd_check_programs(
    path: &str,
    dialect: &str,
    backend: &str,
    report: &str,
    require_graphs: bool,
) -> Result<bool, String> {
    let programs = load_programs(path)?;
    let mut records = Vec::new();
    for (line, value) in parse_lines(report)? {
        records.push(decode_backend_record(&value).map_err(|e| format!("{report}:{line}: {e}"))?);
    }
    let findings =
        ownership_programs_v1::judge(&programs, dialect, backend, &records, EngineMode::Hybrid)
            .map_err(|e| format!("{report}: {e}"))?;
    let mut counts: BTreeMap<&'static str, u64> = BTreeMap::new();
    let mut failures = 0u64;
    for finding in &findings {
        let fails = finding.outcome.fails(require_graphs);
        failures += u64::from(fails);
        *counts.entry(finding.outcome.name()).or_default() += 1;
        println!(
            "{}",
            write_json(&obj(vec![
                ("case", s(&finding.case)),
                ("outcome", s(finding.outcome.name())),
                ("detail", s(&finding.detail)),
                ("fails", Json::Bool(fails)),
            ]))
        );
    }
    println!(
        "{}",
        write_json(&obj(vec![(
            "summary",
            obj(vec![
                ("level", s("shared-ownership-programs")),
                ("dialect", s(dialect)),
                ("backend", s(backend)),
                (
                    "compilerGitSha",
                    opt_s(records.first().map(|r| r.compiler_git_sha.as_str()))
                ),
                ("cases", Json::Int(findings.len() as u64)),
                ("failures", Json::Int(failures)),
                ("requireGraphs", Json::Bool(require_graphs)),
                ("counts", counts_json(&counts)),
            ]),
        )]))
    );
    return Ok(failures == 0);
}

fn run(args: &[String]) -> Result<bool, String> {
    let rest: Vec<&str> = args.iter().map(String::as_str).collect();
    return match rest.as_slice() {
        ["source-contract", path] => cmd_source_contract(path),
        ["graph-cases", corpus] => cmd_graph_cases(corpus),
        ["graph-results", corpus, results] => cmd_graph_results(corpus, results, false),
        ["graph-results", corpus, results, "--require-full"] => {
            cmd_graph_results(corpus, results, true)
        }
        ["verify-mir", mir] => cmd_verify_mir(mir),
        ["verify-mir-paired-sends-v1", mir] => cmd_verify_mir_paired_sends_v1(mir),
        ["cross-check", report, flags @ ..] => {
            let mut policy = CrossPolicy::default();
            let mut mode = EngineMode::Hybrid;
            let mut require_agreement = false;
            let mut source_inventory_path = None;
            let mut cache_dir = None;
            let mut flags = flags.iter();
            while let Some(flag) = flags.next() {
                match *flag {
                    "--allow-stricter" => policy.allow_stricter = true,
                    "--require-mir" => policy.require_mir = true,
                    "--require-agreement" => require_agreement = true,
                    "--source-inventory" => {
                        if source_inventory_path.is_some() {
                            return Err("--source-inventory can only be used once".into());
                        }
                        source_inventory_path = Some(
                            flags
                                .next()
                                .copied()
                                .filter(|path| *path == "-" || !path.starts_with('-'))
                                .ok_or("--source-inventory needs a path")?,
                        );
                        require_agreement = true;
                    }
                    "--cache-dir" => {
                        cache_dir = Some(
                            flags
                                .next()
                                .copied()
                                .filter(|path| !path.starts_with('-'))
                                .ok_or("--cache-dir needs a directory")?,
                        );
                    }
                    "--engine" => {
                        mode = flags
                            .next()
                            .and_then(|m| EngineMode::parse(m))
                            .ok_or_else(|| format!("--engine needs v0 or hybrid\n{USAGE}"))?;
                    }
                    other => return Err(format!("unknown flag {other}\n{USAGE}")),
                }
            }
            if require_agreement && policy.allow_stricter {
                let flag = if source_inventory_path.is_some() {
                    "--source-inventory"
                } else {
                    "--require-agreement"
                };
                return Err(format!("{flag} conflicts with --allow-stricter"));
            }
            if *report == "-" && source_inventory_path == Some("-") {
                return Err("report and source inventory cannot both use stdin".into());
            }
            cmd_cross_check(
                report,
                policy,
                mode,
                require_agreement,
                source_inventory_path,
                cache_dir,
            )
        }
        ["render-programs", programs, dialect, dir] => cmd_render_programs(programs, dialect, dir),
        ["check-programs", programs, dialect, report, options @ ..] => {
            let (backend, options) = match options {
                ["--backend", backend, rest @ ..] => (*backend, rest),
                rest => (*dialect, rest),
            };
            match options {
                [] => cmd_check_programs(programs, dialect, backend, report, false),
                ["--require-graphs"] => {
                    cmd_check_programs(programs, dialect, backend, report, true)
                }
                _ => Err(USAGE.to_string()),
            }
        }
        ["random-programs", programs, dialect, seed, count] => {
            cmd_random_programs(programs, dialect, seed, count)
        }
        ["registry"] => cmd_registry(),
        _ => Err(USAGE.to_string()),
    };
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    return match run(&args) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(message) => {
            eprintln!("{message}");
            ExitCode::from(2)
        }
    };
}
