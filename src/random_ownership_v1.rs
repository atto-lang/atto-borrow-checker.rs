//! Random ownership programs with a known verdict.
//!
//! [`corpus`] writes a document in the format of
//! `conformance/ownership-programs-v1/programs.json`, with generated cases in
//! place of the written ones. Rendering and judging are the same for both.
//!
//! The verdict comes from a small flow analysis of the generated statements. It
//! shares no code with the checker engines or with a compiler, so a mistake in
//! one of them is not repeated here.
//!
//! A loop that always ends in its first run is thrown away too when a `break` is
//! one of its exits: a compiler may assume that a loop can repeat.
//!
//! Two kinds of program are thrown away, because no single verdict is right:
//! - both a use after move and a borrow conflict, as compilers may report either;
//! - a loop body that moves an outer owner and is safe only because it then
//!   leaves the loop or replaces the owner. atto-spec has not settled that.

use std::collections::{BTreeMap, BTreeSet};

use crate::wire_v1::{Json, WireError};

pub const MOVED: &str = "E_USE_AFTER_MOVE_OR_DROP";
pub const CONFLICT: &str = "E_BORROW_CONFLICT";
pub const MAX_CASES: usize = 10_000;

/// Parts of the language that a dialect may leave out, with the reason, under
/// `random_skip`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Skip {
    /// Named loans.
    pub loan: bool,
    /// `break` and `continue`.
    pub jump: bool,
    /// Giving an existing variable a new owner.
    pub replace: bool,
    /// `match` statements.
    pub match_: bool,
}

impl Skip {
    pub const NAMES: [&'static str; 4] = ["jump", "loan", "match", "replace"];

    pub fn of<'a>(names: impl Iterator<Item = &'a str>) -> Result<Skip, String> {
        let mut skip = Skip::default();
        for name in names {
            match name {
                "loan" => skip.loan = true,
                "jump" => skip.jump = true,
                "match" => skip.match_ = true,
                "replace" => skip.replace = true,
                _ => return Err(format!("random_skip: unknown part {name:?}")),
            }
        }
        return Ok(skip);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Owner,
    ReadLoan,
    WriteLoan,
}

/// Variables are numbered in the order of declaration and never reused.
type Var = usize;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pass {
    Lend,
    LendMut,
    Take,
}

/// The helpers of `programs.json` and how each takes its arguments.
const HELPERS: &[(&str, &[Pass])] = &[
    ("look", &[Pass::Lend]),
    ("both", &[Pass::Lend, Pass::Lend]),
    ("bump", &[Pass::LendMut]),
    ("mixed", &[Pass::LendMut, Pass::Lend]),
    ("mixed_rev", &[Pass::Lend, Pass::LendMut]),
    ("two", &[Pass::LendMut, Pass::LendMut]),
    ("eat", &[Pass::Take]),
    ("eat_and_look", &[Pass::Take, Pass::Lend]),
];

#[derive(Clone, Debug)]
enum Stmt {
    New(Var),
    Move {
        into: Var,
        from: Var,
        /// Through a helper that receives the owner and returns it.
        call: bool,
    },
    Loan {
        name: Var,
        of: Var,
        write: bool,
    },
    Read(Var),
    /// `v.x = v.x + 2`
    Write(Var),
    /// A method call; `write` says that the method changes the object.
    Method {
        on: Var,
        write: bool,
    },
    Replace(Var),
    Call(usize, Vec<Var>),
    If(u64, Vec<Stmt>, Vec<Stmt>),
    Match(Vec<Vec<Stmt>>),
    While(Var, Vec<Stmt>),
    Break,
    Continue,
    Return(Var),
}

/// SplitMix64: the same programs for the same seed on every host.
struct Random(u64);

impl Random {
    fn below(&mut self, limit: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        return ((z ^ (z >> 31)) % limit as u64) as usize;
    }
}

struct Writer {
    random: Random,
    skip: Skip,
    kinds: Vec<Kind>,
}

impl Writer {
    fn declare(&mut self, kind: Kind) -> Var {
        self.kinds.push(kind);
        return self.kinds.len() - 1;
    }

    fn pick(&mut self, scope: &[Var], fits: impl Fn(Kind) -> bool) -> Option<Var> {
        let found: Vec<Var> = scope
            .iter()
            .copied()
            .filter(|var| fits(self.kinds[*var]))
            .collect();
        if found.is_empty() {
            return None;
        }
        return Some(found[self.random.below(found.len())]);
    }

    /// Statements of one block. A block ends after a statement that leaves it,
    /// so there is no code that can never run.
    fn block(&mut self, outer: &[Var], depth: usize, length: usize, in_loop: bool) -> Vec<Stmt> {
        let mut scope = outer.to_vec();
        let mut out = Vec::new();
        for _ in 0..length {
            let roll = self.random.below(100);
            let Some(owner) = self.pick(&scope, |kind| kind == Kind::Owner) else {
                let var = self.declare(Kind::Owner);
                scope.push(var);
                out.push(Stmt::New(var));
                continue;
            };
            let any = self.pick(&scope, |_| true).unwrap_or(owner);
            let writable = self
                .pick(&scope, |kind| kind != Kind::ReadLoan)
                .unwrap_or(owner);
            match roll {
                0..=7 => {
                    let var = self.declare(Kind::Owner);
                    scope.push(var);
                    out.push(Stmt::New(var));
                }
                8..=17 => {
                    let into = self.declare(Kind::Owner);
                    scope.push(into);
                    out.push(Stmt::Move {
                        into,
                        from: owner,
                        call: self.random.below(3) == 0,
                    });
                }
                18..=32 if !self.skip.loan => {
                    let write = self.random.below(2) == 0;
                    let name = self.declare(if write {
                        Kind::WriteLoan
                    } else {
                        Kind::ReadLoan
                    });
                    scope.push(name);
                    out.push(Stmt::Loan {
                        name,
                        of: owner,
                        write,
                    });
                }
                33..=42 if !self.skip.replace => out.push(Stmt::Replace(owner)),
                43..=48 => out.push(Stmt::Write(writable)),
                49..=54 => {
                    let write = self.random.below(2) == 0;
                    out.push(Stmt::Method {
                        on: if write { writable } else { any },
                        write,
                    });
                }
                55..=67 => {
                    let helper = self.random.below(HELPERS.len());
                    let arguments = HELPERS[helper]
                        .1
                        .iter()
                        .map(|_| {
                            self.pick(&scope, |kind| kind == Kind::Owner)
                                .unwrap_or(owner)
                        })
                        .collect();
                    out.push(Stmt::Call(helper, arguments));
                }
                68..=71 if depth < 3 && !self.skip.match_ => {
                    let arms: Vec<Vec<Stmt>> = (0..2 + self.random.below(2))
                        .map(|_| {
                            let length = self.random.below(3);
                            return self.block(&scope, depth + 1, length, in_loop);
                        })
                        .collect();
                    let leaves = arms.iter().all(|arm| leaves(arm));
                    out.push(Stmt::Match(arms));
                    if leaves {
                        return out;
                    }
                }
                72..=79 if depth < 3 => {
                    let limit = 1 + self.random.below(6) as u64;
                    let (yes, no) = (1 + self.random.below(3), self.random.below(3));
                    let yes = self.block(&scope, depth + 1, yes, in_loop);
                    let no = self.block(&scope, depth + 1, no, in_loop);
                    let leaves = leaves(&yes) && leaves(&no);
                    out.push(Stmt::If(limit, yes, no));
                    if leaves {
                        return out;
                    }
                }
                80..=86 if depth < 3 => {
                    // The counter is an int; it takes a number and no part in
                    // the analysis.
                    let counter = self.declare(Kind::Owner);
                    let length = 1 + self.random.below(4);
                    let body = self.block(&scope, depth + 1, length, true);
                    out.push(Stmt::While(counter, body));
                }
                87..=96 if in_loop && !self.skip.jump => {
                    out.push(if self.random.below(2) == 0 {
                        Stmt::Break
                    } else {
                        Stmt::Continue
                    });
                    return out;
                }
                97..=99 if depth > 0 => {
                    out.push(Stmt::Return(any));
                    return out;
                }
                _ => out.push(Stmt::Read(any)),
            }
        }
        return out;
    }
}

fn leaves(block: &[Stmt]) -> bool {
    return match block.last() {
        Some(Stmt::Break | Stmt::Continue | Stmt::Return(_)) => true,
        Some(Stmt::If(_, yes, no)) => leaves(yes) && leaves(no),
        Some(Stmt::Match(arms)) => arms.iter().all(|arm| leaves(arm)),
        _ => false,
    };
}

// ---- verdict ---------------------------------------------------------------

#[derive(Default)]
struct Node<'a> {
    statement: Option<&'a Stmt>,
    next: Vec<usize>,
}

#[derive(Default)]
struct Graph<'a> {
    nodes: Vec<Node<'a>>,
}

impl<'a> Graph<'a> {
    fn add(&mut self, statement: Option<&'a Stmt>, from: &[usize]) -> usize {
        let index = self.nodes.len();
        self.nodes.push(Node {
            statement,
            next: Vec::new(),
        });
        for previous in from {
            self.nodes[*previous].next.push(index);
        }
        return index;
    }

    /// Add a branch after `from`, like [`Graph::block`].
    fn arms(
        &mut self,
        arms: &[&'a [Stmt]],
        from: usize,
        loop_ends: Option<(usize, usize)>,
    ) -> Option<usize> {
        let test = self.add(None, &[from]);
        let ends: Vec<usize> = arms
            .iter()
            .filter_map(|arm| self.block(arm, test, loop_ends))
            .collect();
        if ends.is_empty() {
            return None;
        }
        return Some(self.add(None, &ends));
    }

    /// Add a block after `from`. Returns the node after which execution goes
    /// on, or `None` when every path has left the block.
    fn block(
        &mut self,
        block: &'a [Stmt],
        from: usize,
        loop_ends: Option<(usize, usize)>,
    ) -> Option<usize> {
        let mut at = from;
        for statement in block {
            match statement {
                Stmt::If(_, yes, no) => at = self.arms(&[yes, no], at, loop_ends)?,
                Stmt::Match(arms) => {
                    let arms: Vec<&[Stmt]> = arms.iter().map(Vec::as_slice).collect();
                    at = self.arms(&arms, at, loop_ends)?;
                }
                Stmt::While(_, body) => {
                    let test = self.add(None, &[at]);
                    let exit = self.add(None, &[test]);
                    if let Some(end) = self.block(body, test, Some((test, exit))) {
                        self.nodes[end].next.push(test);
                    }
                    at = exit;
                }
                _ => {
                    let node = self.add(Some(statement), &[at]);
                    let (test, exit) = loop_ends.unwrap_or_default();
                    match statement {
                        Stmt::Break => self.nodes[node].next.push(exit),
                        Stmt::Continue => self.nodes[node].next.push(test),
                        Stmt::Return(_) => {}
                        _ => {
                            at = node;
                            continue;
                        }
                    }
                    return None;
                }
            }
        }
        return Some(at);
    }
}

fn used(statement: &Stmt) -> Vec<Var> {
    return match statement {
        Stmt::Move { from, .. } => vec![*from],
        Stmt::Loan { of, .. } => vec![*of],
        Stmt::Read(var) | Stmt::Write(var) | Stmt::Return(var) | Stmt::Method { on: var, .. } => {
            vec![*var]
        }
        Stmt::Call(_, arguments) => arguments.clone(),
        _ => Vec::new(),
    };
}

/// For every node, the variables that some path from it still uses.
fn needed(graph: &Graph) -> Vec<BTreeSet<Var>> {
    let mut needed = vec![BTreeSet::new(); graph.nodes.len()];
    loop {
        let mut changed = false;
        for (index, node) in graph.nodes.iter().enumerate().rev() {
            let mut now: BTreeSet<Var> = BTreeSet::new();
            for next in &node.next {
                now.extend(&needed[*next]);
            }
            if let Some(statement) = node.statement {
                if let Stmt::New(var)
                | Stmt::Move { into: var, .. }
                | Stmt::Loan { name: var, .. } = statement
                {
                    now.remove(var);
                }
                now.extend(used(statement));
            }
            if now != needed[index] {
                needed[index] = now;
                changed = true;
            }
        }
        if !changed {
            return needed;
        }
    }
}

/// Every diagnostic that some path through the program deserves.
fn diagnostics(body: &[Stmt]) -> BTreeSet<&'static str> {
    let mut graph = Graph::default();
    let start = graph.add(None, &[]);
    graph.block(body, start, None);
    let needed = needed(&graph);
    let mut loans: BTreeMap<Var, (Var, bool)> = BTreeMap::new();
    for node in &graph.nodes {
        if let Some(Stmt::Loan { name, of, write }) = node.statement {
            loans.insert(*name, (*of, *write));
        }
    }
    // Owners that were given away on some path to each node.
    let mut moved: Vec<Option<BTreeSet<Var>>> = vec![None; graph.nodes.len()];
    moved[start] = Some(BTreeSet::new());
    let mut work = vec![start];
    let mut found = BTreeSet::new();
    while let Some(index) = work.pop() {
        let mut gone = moved[index].clone().unwrap_or_default();
        if let Some(statement) = graph.nodes[index].statement {
            // A loan is open while some path still uses it.
            let open: Vec<(Var, bool)> = needed[index]
                .iter()
                .filter_map(|var| loans.get(var).copied())
                .collect();
            step(statement, &open, &mut gone, &mut found);
        }
        for next in &graph.nodes[index].next {
            match &mut moved[*next] {
                Some(known) => {
                    let before = known.len();
                    known.extend(&gone);
                    if known.len() != before {
                        work.push(*next);
                    }
                }
                unseen => {
                    *unseen = Some(gone.clone());
                    work.push(*next);
                }
            }
        }
    }
    return found;
}

fn step(
    statement: &Stmt,
    open: &[(Var, bool)],
    gone: &mut BTreeSet<Var>,
    found: &mut BTreeSet<&'static str>,
) {
    let mut access = |var: Var, write: bool, open: &[(Var, bool)], gone: &BTreeSet<Var>| {
        if gone.contains(&var) {
            found.insert(MOVED);
        }
        if open.iter().any(|(of, loan)| *of == var && (write || *loan)) {
            found.insert(CONFLICT);
        }
    };
    match statement {
        Stmt::New(var) => {
            gone.remove(var);
        }
        Stmt::Move { into, from, .. } => {
            access(*from, true, open, gone);
            gone.insert(*from);
            gone.remove(into);
        }
        Stmt::Loan { of, write, .. } => access(*of, *write, open, gone),
        Stmt::Read(var) | Stmt::Return(var) => access(*var, false, open, gone),
        Stmt::Write(var) => access(*var, true, open, gone),
        Stmt::Method { on, write } => access(*on, *write, open, gone),
        Stmt::Replace(var) => {
            // The old value may be gone already, but it may not be on loan.
            access(*var, true, open, &BTreeSet::new());
            gone.remove(var);
        }
        Stmt::Call(helper, arguments) => {
            let mut open = open.to_vec();
            for (pass, var) in HELPERS[*helper].1.iter().zip(arguments) {
                access(*var, *pass != Pass::Lend, &open, gone);
                match pass {
                    Pass::Take => {
                        gone.insert(*var);
                    }
                    Pass::Lend => open.push((*var, false)),
                    Pass::LendMut => open.push((*var, true)),
                }
            }
        }
        Stmt::If(..) | Stmt::Match(..) | Stmt::While(..) | Stmt::Break | Stmt::Continue => {}
    }
}

/// Does a loop body move an owner that was made outside that body?
fn moves_outer_owner(block: &[Stmt], first_inner: Option<Var>) -> bool {
    return block.iter().any(|statement| match statement {
        Stmt::If(_, yes, no) => {
            moves_outer_owner(yes, first_inner) || moves_outer_owner(no, first_inner)
        }
        Stmt::Match(arms) => arms.iter().any(|arm| moves_outer_owner(arm, first_inner)),
        // Variables are numbered in order, so those after the counter are inner.
        Stmt::While(counter, body) => moves_outer_owner(body, Some(*counter)),
        Stmt::Move { from, .. } => first_inner.is_some_and(|first| *from < first),
        Stmt::Call(helper, arguments) => HELPERS[*helper]
            .1
            .iter()
            .zip(arguments)
            .any(|(pass, var)| *pass == Pass::Take && first_inner.is_some_and(|f| *var < f)),
        _ => false,
    });
}

/// Does the block hold a loop that can only end in its first run, by `break` on
/// some path?
fn breaks_at_once(block: &[Stmt]) -> bool {
    return block.iter().any(|statement| match statement {
        Stmt::If(_, yes, no) => breaks_at_once(yes) || breaks_at_once(no),
        Stmt::Match(arms) => arms.iter().any(|arm| breaks_at_once(arm)),
        Stmt::While(_, body) => {
            breaks_at_once(body)
                || (leaves(body)
                    && jumps(body, &|jump| matches!(jump, Stmt::Break))
                    && !jumps(body, &|jump| matches!(jump, Stmt::Continue)))
        }
        _ => false,
    });
}

/// Does the block hold such a statement for its own loop?
fn jumps(block: &[Stmt], fits: &dyn Fn(&Stmt) -> bool) -> bool {
    return block.iter().any(|statement| match statement {
        Stmt::If(_, yes, no) => jumps(yes, fits) || jumps(no, fits),
        Stmt::Match(arms) => arms.iter().any(|arm| jumps(arm, fits)),
        other => fits(other),
    });
}

/// The one right verdict, or `None` when there is not exactly one.
fn verdict(body: &[Stmt]) -> Option<Option<&'static str>> {
    if breaks_at_once(body) {
        return None;
    }
    let found = diagnostics(body);
    if found.len() > 1 {
        return None;
    }
    let code = found.first().copied();
    if code != Some(MOVED) && moves_outer_owner(body, None) {
        return None;
    }
    return Some(code);
}

// ---- text ------------------------------------------------------------------

fn write_block(block: &[Stmt], kinds: &[Kind], indent: usize, out: &mut Vec<String>) {
    let name = |var: &Var| match kinds[*var] {
        Kind::Owner => format!("c{var}"),
        Kind::ReadLoan => format!("v{var}"),
        Kind::WriteLoan => format!("w{var}"),
    };
    let pad = "  ".repeat(indent);
    for statement in block {
        let text = match statement {
            Stmt::New(var) => format!("let mut C {} = new C();", name(var)),
            Stmt::Move { into, from, call } => {
                let (open, close) = if *call { ("make(", ")") } else { ("", "") };
                format!(
                    "let mut C {} = {open}<<take {}>>{close};",
                    name(into),
                    name(from)
                )
            }
            Stmt::Loan {
                name: loan,
                of,
                write,
            } => {
                let operation = if *write { "loan_mut" } else { "loan" };
                format!("<<{operation} {} {}>>", name(loan), name(of))
            }
            Stmt::Read(var) => format!("k = k + {}.x;", name(var)),
            Stmt::Write(var) => format!("{0}.x = {0}.x + 2;", name(var)),
            Stmt::Method { on, write } => {
                format!(
                    "k = k + {}.{}();",
                    name(on),
                    if *write { "grow" } else { "sum" }
                )
            }
            Stmt::Replace(var) => format!("{} = new C();", name(var)),
            Stmt::Call(helper, arguments) => {
                let (helper, passes) = HELPERS[*helper];
                let arguments: Vec<String> = passes
                    .iter()
                    .zip(arguments)
                    .map(|(pass, var)| {
                        let operation = match pass {
                            Pass::Lend => "lend",
                            Pass::LendMut => "lend_mut",
                            Pass::Take => "take",
                        };
                        return format!("<<{operation} {}>>", name(var));
                    })
                    .collect();
                format!("k = k + {helper}({});", arguments.join(", "))
            }
            Stmt::If(limit, yes, no) => {
                out.push(format!("{pad}if k > {limit} then"));
                write_block(yes, kinds, indent + 1, out);
                if !no.is_empty() {
                    out.push(format!("{pad}else"));
                    write_block(no, kinds, indent + 1, out);
                }
                "fi".to_string()
            }
            Stmt::Match(arms) => {
                out.push(format!("{pad}match k over"));
                for (index, arm) in arms.iter().enumerate() {
                    let pattern = if index + 1 == arms.len() {
                        "_".to_string()
                    } else {
                        (index + 1).to_string()
                    };
                    out.push(format!("{pad}  on {pattern} -> {{"));
                    write_block(arm, kinds, indent + 2, out);
                    out.push(format!("{pad}  }}"));
                }
                "end".to_string()
            }
            Stmt::While(counter, body) => {
                out.push(format!("{pad}let int i{counter} = 0;"));
                out.push(format!("{pad}while i{counter} < 2 {{"));
                out.push(format!("{pad}  i{counter} = i{counter} + 1;"));
                write_block(body, kinds, indent + 1, out);
                "}".to_string()
            }
            Stmt::Break => "break;".to_string(),
            Stmt::Continue => "continue;".to_string(),
            Stmt::Return(var) => format!("return k + {}.x;", name(var)),
        };
        out.push(pad.clone() + &text);
    }
}

pub struct RandomCase {
    /// `None` when the program is valid.
    pub diagnostic: Option<&'static str>,
    pub main: Vec<String>,
}

/// `count` programs for `seed`. About half of them must be rejected.
pub fn cases(seed: u64, count: usize, skip: Skip) -> Vec<RandomCase> {
    let mut writer = Writer {
        random: Random(seed),
        skip,
        kinds: Vec::new(),
    };
    let (mut valid, mut invalid) = (0, 0);
    let mut out = Vec::new();
    while out.len() < count {
        writer.kinds.clear();
        let owner = writer.declare(Kind::Owner);
        let length = 4 + writer.random.below(7);
        let mut body = vec![Stmt::New(owner)];
        body.extend(writer.block(&[owner], 0, length, false));
        let Some(diagnostic) = verdict(&body) else {
            continue;
        };
        let same = if diagnostic.is_none() {
            &mut valid
        } else {
            &mut invalid
        };
        if *same >= count.div_ceil(2) {
            continue;
        }
        *same += 1;
        let mut main = vec!["let int k = 0;".to_string()];
        write_block(&body, &writer.kinds, 0, &mut main);
        if !leaves(&body) {
            main.push("return k;".to_string());
        }
        out.push(RandomCase { diagnostic, main });
    }
    return out;
}

/// Replace the cases of a shared ownership programs document by random ones.
/// `known` failures name written cases, so they are dropped.
pub fn corpus(document: &Json, dialect: &str, seed: u64, count: usize) -> Result<Json, WireError> {
    let wrong = |message: String| WireError {
        message,
        at: "random".to_string(),
    };
    if count == 0 || count > MAX_CASES {
        return Err(wrong(format!("count must be 1 to {MAX_CASES}")));
    }
    let Json::Obj(mut entries) = document.clone() else {
        return Err(wrong("expected an object".to_string()));
    };
    let mut skip = None;
    for (key, value) in &mut entries {
        if let ("dialects", Json::Obj(dialects)) = (key.as_str(), value) {
            for (name, value) in dialects {
                let Json::Obj(fields) = value else {
                    return Err(wrong(format!("{name}: expected an object")));
                };
                if name == dialect {
                    let parts = fields.iter().find(|(key, _)| key == "random_skip");
                    let names: Vec<&str> = match parts {
                        Some((_, Json::Obj(parts))) => {
                            parts.iter().map(|(name, _)| name.as_str()).collect()
                        }
                        _ => Vec::new(),
                    };
                    skip = Some(Skip::of(names.into_iter()).map_err(wrong)?);
                }
                fields.retain(|(key, _)| key != "known");
            }
        }
    }
    let skip = skip.ok_or_else(|| wrong(format!("unknown dialect {dialect:?}")))?;
    let text = |text: &str| Json::Str(text.to_string());
    let generated = cases(seed, count, skip)
        .into_iter()
        .enumerate()
        .map(|(index, case)| {
            let expected = if case.diagnostic.is_some() {
                "reject"
            } else {
                "accept"
            };
            let fields = [
                ("id", Json::Str(format!("random-{seed}-{index}"))),
                ("title", text("A random program")),
                ("expected", text(expected)),
                ("diagnostic", case.diagnostic.map_or(Json::Null, text)),
                (
                    "main",
                    Json::Arr(case.main.into_iter().map(Json::Str).collect()),
                ),
            ];
            return Json::Obj(
                fields
                    .into_iter()
                    .map(|(key, value)| (key.to_string(), value))
                    .collect(),
            );
        })
        .collect();
    for (key, value) in &mut entries {
        if key == "cases" {
            *value = Json::Arr(generated);
            return Ok(Json::Obj(entries));
        }
    }
    return Err(wrong("the document has no cases".to_string()));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn moved(into: Var, from: Var) -> Stmt {
        return Stmt::Move {
            into,
            from,
            call: false,
        };
    }

    fn owner_moved_then(rest: Vec<Stmt>) -> Vec<Stmt> {
        let mut body = vec![Stmt::New(0), moved(1, 0)];
        body.extend(rest);
        return body;
    }

    #[test]
    fn an_owner_replaced_in_a_loop_stays_moved_after_it() {
        // while ... { c0 = new C(); } return c0.x
        let zero_runs = owner_moved_then(vec![
            Stmt::While(2, vec![Stmt::Replace(0)]),
            Stmt::Return(0),
        ]);
        assert_eq!(verdict(&zero_runs), Some(Some(MOVED)));
        // while ... { c0 = new C(); k = k + c0.x; } return c1.x
        let used_inside = owner_moved_then(vec![
            Stmt::While(2, vec![Stmt::Replace(0), Stmt::Read(0)]),
            Stmt::Return(1),
        ]);
        assert_eq!(verdict(&used_inside), Some(None));
    }

    #[test]
    fn a_branch_that_leaves_the_loop_does_not_reach_the_code_after_it() {
        let body = vec![Stmt::While(
            0,
            vec![
                Stmt::New(1),
                Stmt::If(1, vec![moved(2, 1), Stmt::Break], vec![]),
                Stmt::Read(1),
            ],
        )];
        assert_eq!(verdict(&body), Some(None));
    }

    #[test]
    fn match_arms_are_separate_paths() {
        let program = |first: Vec<Stmt>, after: Stmt| {
            return vec![
                Stmt::New(0),
                Stmt::Match(vec![first, vec![Stmt::Read(0)]]),
                after,
            ];
        };
        let falls_through = program(vec![moved(1, 0)], Stmt::Read(0));
        assert_eq!(verdict(&falls_through), Some(Some(MOVED)));
        let leaves = program(vec![moved(1, 0), Stmt::Return(1)], Stmt::Read(0));
        assert_eq!(verdict(&leaves), Some(None));
    }

    #[test]
    fn a_method_uses_its_object_as_the_field_it_touches_does() {
        let lent = |write: bool, method: Stmt| {
            let loan = Stmt::Loan {
                name: 1,
                of: 0,
                write,
            };
            return verdict(&[Stmt::New(0), loan, method, Stmt::Read(1)]);
        };
        let method = |on: Var, write: bool| Stmt::Method { on, write };
        assert_eq!(lent(false, method(0, false)), Some(None));
        assert_eq!(lent(false, method(0, true)), Some(Some(CONFLICT)));
        assert_eq!(lent(true, method(0, false)), Some(Some(CONFLICT)));
        assert_eq!(lent(true, method(1, true)), Some(None));
    }

    #[test]
    fn a_loan_ends_after_its_last_use_on_each_path() {
        let loan = Stmt::Loan {
            name: 1,
            of: 0,
            write: false,
        };
        let per_branch = vec![
            Stmt::New(0),
            loan.clone(),
            Stmt::If(1, vec![Stmt::Write(0)], vec![Stmt::Read(1)]),
        ];
        assert_eq!(verdict(&per_branch), Some(None));
        let next_iteration = vec![
            Stmt::New(0),
            loan,
            Stmt::While(2, vec![Stmt::Read(1), Stmt::Write(0)]),
        ];
        assert_eq!(verdict(&next_iteration), Some(Some(CONFLICT)));
    }

    #[test]
    fn open_questions_and_double_errors_are_thrown_away() {
        let eat = Stmt::Call(6, vec![0]);
        let move_then_break = vec![Stmt::New(0), Stmt::While(1, vec![eat.clone(), Stmt::Break])];
        assert_eq!(verdict(&move_then_break), None);
        let move_twice = vec![Stmt::New(0), Stmt::While(1, vec![eat.clone()])];
        assert_eq!(verdict(&move_twice), Some(Some(MOVED)));
        let both_errors = vec![
            Stmt::New(0),
            Stmt::Loan {
                name: 1,
                of: 0,
                write: false,
            },
            eat,
            Stmt::Read(0),
            Stmt::Read(1),
        ];
        assert_eq!(verdict(&both_errors), None);
    }

    #[test]
    fn a_loop_that_always_breaks_is_thrown_away() {
        let program = |last: Stmt| {
            let branch = Stmt::If(1, vec![Stmt::Return(0)], vec![last]);
            return vec![Stmt::New(0), Stmt::While(1, vec![branch])];
        };
        assert_eq!(verdict(&program(Stmt::Break)), None);
        assert_eq!(verdict(&program(Stmt::Continue)), Some(None));
        assert_eq!(verdict(&program(Stmt::Return(0))), Some(None));
        let sometimes = Stmt::If(1, vec![Stmt::Break], vec![]);
        assert_eq!(verdict(&program(sometimes)), Some(None));
    }

    #[test]
    fn arguments_are_checked_from_left_to_right() {
        let call = |helper: usize| vec![Stmt::New(0), Stmt::Call(helper, vec![0, 0])];
        let names = ["both", "mixed", "mixed_rev", "two", "eat_and_look"];
        let expected = [
            None,
            Some(CONFLICT),
            Some(CONFLICT),
            Some(CONFLICT),
            Some(MOVED),
        ];
        for (name, expected) in names.iter().zip(expected) {
            let helper = HELPERS.iter().position(|(h, _)| h == name).unwrap();
            assert_eq!(verdict(&call(helper)), Some(expected), "{name}");
        }
    }
}
