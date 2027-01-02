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
//! A loop may move an object that was made outside it if that path then always
//! leaves the loop. Some compilers still assume that every loop can repeat; for
//! them, `leave` under `random_skip` also throws away loops that always end in
//! their first run with a `break`.
//!
//! Three kinds of program are thrown away, because no single verdict is right:
//! - both a use after move and a borrow conflict, as compilers may report either;
//! - a loop body that moves an outer owner and also gives that variable a new
//!   value. atto-spec has not settled that;
//! - a variable that borrows on some path (`a <- b`) and is then written, moved
//!   or lent. It is an error or unsupported, but the code is not settled.
//!
//! An arrow loan ends when its variable is set again or goes out of scope, and a
//! compiler may end it at the last use. A program is kept only if both readings
//! give the same verdict. The same holds for `try`: a compiler may assume that any
//! statement in it can throw, or only `throw`.

use std::collections::{BTreeMap, BTreeSet};

use crate::wire_v1::{Json, WireError};

pub const MOVED: &str = "E_USE_AFTER_MOVE_OR_DROP";
pub const CONFLICT: &str = "E_BORROW_CONFLICT";
/// Something that a borrowing variable may not do; see the module text.
const UNSETTLED: &str = "unsettled";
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
    /// `let a <- b` and `set a <- b`, which borrow, and `set a <- take! b`.
    pub arrow: bool,
    /// `try` with `catch` and `finally`, and `throw`.
    pub try_: bool,
    /// `try … end`, which gives a value.
    pub try_value: bool,
    /// The same as an argument of a call, beside an object that the call borrows.
    pub try_beside: bool,
    /// Sending an object to an actor.
    pub send: bool,
    /// A program that is the `receive` of an actor and uses the object it was sent.
    pub mail: bool,
    /// `if` and `match` that give a value.
    pub value: bool,
    /// An `if` or `match` that is one argument of a call, beside an object that
    /// the call borrows.
    pub beside: bool,
    /// `for` loops.
    pub for_: bool,
    /// Arrays of objects, and loops over them.
    pub array: bool,
    /// Code that is right only because it always leaves the loop it is in.
    pub leave: bool,
}

impl Skip {
    pub const NAMES: [&'static str; 15] = [
        "array",
        "arrow",
        "beside",
        "for",
        "jump",
        "leave",
        "loan",
        "mail",
        "match",
        "replace",
        "send",
        "try",
        "try_beside",
        "try_value",
        "value",
    ];

    pub fn of<'a>(names: impl Iterator<Item = &'a str>) -> Result<Skip, String> {
        let mut skip = Skip::default();
        for name in names {
            match name {
                "array" => skip.array = true,
                "arrow" => skip.arrow = true,
                "beside" => skip.beside = true,
                "for" => skip.for_ = true,
                "loan" => skip.loan = true,
                "mail" => skip.mail = true,
                "jump" => skip.jump = true,
                "leave" => skip.leave = true,
                "match" => skip.match_ = true,
                "replace" => skip.replace = true,
                "send" => skip.send = true,
                "try" => skip.try_ = true,
                "try_beside" => skip.try_beside = true,
                "try_value" => skip.try_value = true,
                "value" => skip.value = true,
                _ => return Err(format!("random_skip: unknown part {name:?}")),
            }
        }
        return Ok(skip);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Owner,
    /// An array, which owns its objects.
    List,
    ReadLoan,
    WriteLoan,
}

/// What a statement does with an array.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ListOp {
    New,
    /// Add an object, or put it in the place of the first one. It is new, or
    /// moved out of the variable.
    Add(Option<Var>),
    Set(Option<Var>),
    /// Read a field of the first object.
    Read,
    /// Move the array into a new variable.
    Move,
    Replace,
    /// Name the first object.
    Loan,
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
    /// `let a <- b`: a variable that borrows until it is set again.
    Bind {
        name: Var,
        of: Var,
    },
    /// `set a <- b`: the variable drops what it has and borrows.
    Lean {
        name: Var,
        of: Var,
    },
    /// `set a <- take! b`: the variable drops what it has and owns the value.
    Hand {
        into: Var,
        from: Var,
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
    /// To an actor, which owns the object from then on.
    Send(Var),
    Call(usize, Vec<Var>),
    If(u64, Vec<Stmt>, Vec<Stmt>),
    Match(Vec<Vec<Stmt>>),
    /// An `if`, or a `match` when there is no limit, whose value goes into the
    /// new variable `into`, or is the next number. Each arm is the one
    /// statement that would do the same.
    Value {
        into: Option<Var>,
        limit: Option<u64>,
        arms: Vec<Vec<Stmt>>,
    },
    /// A call whose first argument lends an object and whose second one is an
    /// `if` or `match`. The parts are the loan, under a name that is not in the
    /// program, the choice, and the use of the loan by the call. With `bound`,
    /// the arms of an `if` declare a name of their own first.
    Beside {
        parts: Vec<Stmt>,
        bound: bool,
    },
    /// A statement about the array `list`. The parts do the same with a variable
    /// that owns one object.
    List {
        list: Var,
        op: ListOp,
        parts: Vec<Stmt>,
    },
    /// A loop over an array. It lends the array until it ends, under the name
    /// `held`, which is not in the program. `lent` begins that loan and `test`
    /// uses it before each run. The body starts with the loan of one object.
    Each {
        held: Var,
        list: Var,
        lent: Vec<Stmt>,
        test: Vec<Stmt>,
        body: Vec<Stmt>,
    },
    While(Var, Vec<Stmt>),
    /// A `for` with a counter. Its step, which the first block holds, runs after
    /// the body and after `continue`, and may use what is outside the loop.
    For(Var, Vec<Stmt>, Vec<Stmt>),
    /// `try`, its `catch` block and its `finally` block. An empty last block
    /// means that there is no `finally`.
    Try(Vec<Stmt>, Vec<Stmt>, Vec<Stmt>),
    /// A `try … end` whose value goes into the new variable `into`, or is the
    /// next number. The one part is the same `try` as a statement, in which the
    /// body and the handler end with what gives the value.
    Tried {
        into: Option<Var>,
        parts: Vec<Stmt>,
    },
    Throw,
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
    /// Writing the checked block of a `try`.
    in_try: bool,
    /// In a `try` or its `catch` block.
    guarded: bool,
    /// In a `finally` block, which only ends normally here. What a `return`
    /// or `throw` in it does to the first one is another question.
    in_last: bool,
}

impl Writer {
    fn declare(&mut self, kind: Kind) -> Var {
        self.kinds.push(kind);
        return self.kinds.len() - 1;
    }

    /// A variable that holds one object.
    fn pick(&mut self, scope: &[Var], fits: impl Fn(Kind) -> bool) -> Option<Var> {
        return self.pick_any(scope, |kind| kind != Kind::List && fits(kind));
    }

    fn pick_any(&mut self, scope: &[Var], fits: impl Fn(Kind) -> bool) -> Option<Var> {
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

    fn arrow(&mut self, scope: &mut Vec<Var>, owner: Var) -> Stmt {
        let other = self
            .pick(scope, |kind| kind == Kind::Owner)
            .unwrap_or(owner);
        // The older variable lends, so it lives at least as long as the loan.
        let (of, name) = (owner.min(other), owner.max(other));
        if of == name || self.random.below(3) == 0 {
            let name = self.declare(Kind::Owner);
            scope.push(name);
            return Stmt::Bind { name, of: owner };
        }
        if self.random.below(3) == 0 {
            return Stmt::Hand {
                into: owner,
                from: other,
            };
        }
        return Stmt::Lean { name, of };
    }

    /// A call of a helper, and with `pure` of one that changes no argument.
    fn call(&mut self, scope: &[Var], owner: Var, pure: bool) -> Stmt {
        let fits: Vec<usize> = (0..HELPERS.len())
            .filter(|helper| !pure || !HELPERS[*helper].1.contains(&Pass::LendMut))
            .collect();
        let helper = fits[self.random.below(fits.len())];
        let arguments = HELPERS[helper]
            .1
            .iter()
            .map(|_| {
                self.pick(scope, |kind| kind == Kind::Owner)
                    .unwrap_or(owner)
            })
            .collect();
        return Stmt::Call(helper, arguments);
    }

    /// An `if` or `match` that gives a number, or an owner for a new variable.
    /// atto-spec chapter 27: nothing in a value `if` may change anything. It may
    /// move an owner.
    fn value(&mut self, scope: &mut Vec<Var>, owner: Var, number: bool) -> Stmt {
        let limit = (self.skip.match_ || self.random.below(2) == 0)
            .then(|| 1 + self.random.below(6) as u64);
        let count = match limit {
            Some(_) => 2,
            None => 2 + self.random.below(2),
        };
        let into = (!number && self.random.below(3) == 0).then(|| self.declare(Kind::Owner));
        let arms = (0..count)
            .map(|_| {
                let from = self
                    .pick(scope, |kind| kind == Kind::Owner)
                    .unwrap_or(owner);
                let any = self.pick(scope, |_| true).unwrap_or(owner);
                let roll = self.random.below(3);
                return vec![match (into, roll) {
                    (Some(into), 0) => Stmt::New(into),
                    (Some(into), _) => Stmt::Move {
                        into,
                        from,
                        call: roll == 1,
                    },
                    (None, 0) => Stmt::Read(any),
                    (None, 1) => Stmt::Method {
                        on: any,
                        write: false,
                    },
                    (None, _) => self.call(scope, owner, limit.is_some()),
                }];
            })
            .collect();
        scope.extend(into);
        return Stmt::Value { into, limit, arms };
    }

    /// A `try` that gives a number, or an owner for a new variable.
    fn tried(&mut self, scope: &mut Vec<Var>, owner: Var, number: bool) -> Stmt {
        let into = (!number && self.random.below(2) == 0).then(|| self.declare(Kind::Owner));
        // Plain statements only. No `return` or `throw` may end a block here,
        // because the value comes after it.
        let inner = std::mem::replace(&mut self.in_last, true);
        let mut body = self.plain(scope);
        if self.random.below(2) == 0 {
            let limit = 1 + self.random.below(6) as u64;
            body.push(Stmt::If(limit, vec![Stmt::Throw], Vec::new()));
            body.extend(self.plain(scope));
        }
        body.push(self.given(scope, owner, into, &body));
        let mut handler = self.plain(scope);
        handler.push(self.given(scope, owner, into, &handler));
        let last = match self.random.below(3) {
            0 => self.plain(scope),
            _ => Vec::new(),
        };
        self.in_last = inner;
        scope.extend(into);
        let parts = vec![Stmt::Try(body, handler, last)];
        return Stmt::Tried { into, parts };
    }

    /// A `try` that gives a number while the call around it borrows `of`. Most
    /// of them also do something with `of`.
    fn tried_beside(&mut self, scope: &mut Vec<Var>, owner: Var, of: Var) -> Stmt {
        let mut tried = self.tried(scope, owner, true);
        let Stmt::Tried { parts, .. } = &mut tried else {
            unreachable!("a `try` value");
        };
        let Stmt::Try(body, handler, _) = &mut parts[0] else {
            unreachable!("one `try`");
        };
        let change = match self.random.below(6) {
            0 | 1 if !self.skip.replace => Stmt::Replace(of),
            2 => Stmt::Write(of),
            3 => Stmt::Move {
                into: self.declare(Kind::Owner),
                from: of,
                call: false,
            },
            4 => Stmt::Read(of),
            _ => return tried,
        };
        match self.random.below(3) {
            0 => handler.insert(0, change),
            _ => body.insert(0, change),
        }
        return tried;
    }

    /// Up to three statements that hold no others. Arrows are more frequent than
    /// elsewhere, as a loan may start here and be used after the value.
    fn plain(&mut self, scope: &[Var]) -> Vec<Stmt> {
        let mut out = Vec::new();
        let mut scope = scope.to_vec();
        if !self.skip.arrow && self.random.below(3) == 0 {
            if let Some(owner) = self.pick(&scope, |kind| kind == Kind::Owner) {
                out.push(self.arrow(&mut scope, owner));
            }
        }
        let length = self.random.below(3);
        out.extend(self.block(&scope, 3, length, false));
        return out;
    }

    /// What gives the value at the end of `block`. It may use an owner that the
    /// block has made.
    fn given(&mut self, scope: &[Var], owner: Var, into: Option<Var>, block: &[Stmt]) -> Stmt {
        let mut scope = scope.to_vec();
        for statement in block {
            match statement {
                Stmt::New(var) | Stmt::Move { into: var, .. } => scope.push(*var),
                _ => {}
            }
        }
        let from = self
            .pick(&scope, |kind| kind == Kind::Owner)
            .unwrap_or(owner);
        let any = self.pick(&scope, |_| true).unwrap_or(owner);
        let Some(into) = into else {
            return match self.random.below(3) {
                0 => Stmt::Read(any),
                1 => Stmt::Method {
                    on: any,
                    write: false,
                },
                _ => self.call(&scope, owner, false),
            };
        };
        return match self.random.below(3) {
            0 => Stmt::New(into),
            roll => Stmt::Move {
                into,
                from,
                call: roll == 1,
            },
        };
    }

    /// A call that borrows an object while another argument makes a choice.
    fn beside(&mut self, scope: &mut Vec<Var>, owner: Var) -> Stmt {
        let of = self
            .pick(scope, |kind| kind == Kind::Owner)
            .unwrap_or(owner);
        let write = self.random.below(3) == 0;
        let bound = self.random.below(3) != 0;
        let choice =
            match !(self.skip.try_value || self.skip.try_beside) && self.random.below(3) == 0 {
                true => self.tried_beside(scope, owner, of),
                false => self.value(scope, owner, true),
            };
        let name = self.declare(if write {
            Kind::WriteLoan
        } else {
            Kind::ReadLoan
        });
        let parts = vec![Stmt::Loan { name, of, write }, choice, Stmt::Read(name)];
        return Stmt::Beside { parts, bound };
    }

    /// A statement about an array.
    fn list(&mut self, scope: &mut Vec<Var>, owner: Var, depth: usize) -> Stmt {
        let Some(list) = self.pick_any(scope, |kind| kind == Kind::List) else {
            let list = self.declare(Kind::List);
            scope.push(list);
            return Stmt::List {
                list,
                op: ListOp::New,
                parts: vec![Stmt::New(list)],
            };
        };
        let roll = self.random.below(12);
        if roll >= 7 && depth < 3 {
            let (held, item) = (self.declare(Kind::ReadLoan), self.declare(Kind::ReadLoan));
            let mut inner = scope.clone();
            inner.push(item);
            let length = 1 + self.random.below(4);
            let mut body = vec![Stmt::Loan {
                name: item,
                of: list,
                write: false,
            }];
            body.extend(self.block(&inner, depth + 1, length, true));
            return Stmt::Each {
                held,
                list,
                lent: vec![Stmt::Bind {
                    name: held,
                    of: list,
                }],
                test: vec![Stmt::Read(held)],
                body,
            };
        }
        let (op, parts) = match roll {
            0..=2 => {
                let from = (self.random.below(4) != 0).then_some(owner);
                let mut parts = Vec::new();
                if let Some(from) = from {
                    // The place in the array that it goes to.
                    let into = self.declare(Kind::Owner);
                    parts.push(Stmt::Move {
                        into,
                        from,
                        call: false,
                    });
                }
                parts.push(Stmt::Write(list));
                let op = match roll {
                    0 => ListOp::Set(from),
                    _ => ListOp::Add(from),
                };
                (op, parts)
            }
            3 => {
                let into = self.declare(Kind::List);
                scope.push(into);
                let moved = Stmt::Move {
                    into,
                    from: list,
                    call: false,
                };
                (ListOp::Move, vec![moved])
            }
            4 if !self.skip.replace => (ListOp::Replace, vec![Stmt::Replace(list)]),
            5 if !self.skip.loan => {
                let name = self.declare(Kind::ReadLoan);
                scope.push(name);
                let loan = Stmt::Loan {
                    name,
                    of: list,
                    write: false,
                };
                (ListOp::Loan, vec![loan])
            }
            _ => (ListOp::Read, vec![Stmt::Read(list)]),
        };
        return Stmt::List { list, op, parts };
    }

    /// A `finally` block for every third `try`, and an empty one for the rest.
    fn last_block(&mut self, scope: &[Var], depth: usize) -> Vec<Stmt> {
        if self.random.below(3) != 0 {
            return Vec::new();
        }
        let length = 1 + self.random.below(3);
        let outer = std::mem::replace(&mut self.in_last, true);
        let last = self.block(scope, depth, length, false);
        self.in_last = outer;
        return last;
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
            if !self.skip.arrow && self.random.below(5) == 0 {
                let statement = self.arrow(&mut scope, owner);
                out.push(statement);
                continue;
            }
            // Most programs with an array do several things with it.
            let has_list = scope.iter().any(|var| self.kinds[*var] == Kind::List);
            let often = if has_list { 3 } else { 9 };
            if !self.skip.array && self.random.below(often) == 0 {
                let statement = self.list(&mut scope, owner, depth);
                out.push(statement);
                continue;
            }
            if !self.skip.send && self.random.below(14) == 0 {
                out.push(Stmt::Send(owner));
                continue;
            }
            if !self.skip.beside && self.random.below(12) == 0 {
                let statement = self.beside(&mut scope, owner);
                out.push(statement);
                continue;
            }
            if !self.skip.value && self.random.below(10) == 0 {
                let statement = self.value(&mut scope, owner, false);
                out.push(statement);
                continue;
            }
            if !self.skip.try_value && depth < 3 && self.random.below(10) == 0 {
                let statement = self.tried(&mut scope, owner, false);
                out.push(statement);
                continue;
            }
            if !self.skip.try_ && depth < 3 && self.random.below(12) == 0 {
                let (body, handler) = (1 + self.random.below(4), self.random.below(3));
                // No `break` or `continue` may leave a `try`: rs has no such jump.
                let outer = std::mem::replace(&mut self.in_try, true);
                let guarded = std::mem::replace(&mut self.guarded, true);
                let body = self.block(&scope, depth + 1, body, false);
                self.in_try = outer;
                let handler = self.block(&scope, depth + 1, handler, false);
                self.guarded = guarded;
                let last = self.last_block(&scope, depth + 1);
                let leaves = leaves(&body) && leaves(&handler);
                out.push(Stmt::Try(body, handler, last));
                if leaves {
                    return out;
                }
                continue;
            }
            if self.in_try && !self.in_last && depth > 1 && self.random.below(6) == 0 {
                out.push(Stmt::Throw);
                return out;
            }
            let jumps = in_loop && !self.skip.jump;
            let leaves_early = self.guarded && !self.in_last;
            if (jumps || leaves_early) && self.random.below(6) == 0 {
                // An exit on some paths only. Code after it can still run, so
                // this tests what the exit does more often than a bare one.
                let limit = 1 + self.random.below(6) as u64;
                let before = self.random.below(3);
                let mut path = self.block(&scope, 3, before, false);
                if !leaves(&path) {
                    let way = self.random.below(2) == 0;
                    path.push(match (jumps, self.in_try) {
                        (true, _) if way => Stmt::Break,
                        (true, _) => Stmt::Continue,
                        (false, true) if way => Stmt::Throw,
                        (false, _) => Stmt::Return(any),
                    });
                }
                out.push(Stmt::If(limit, path, vec![]));
                continue;
            }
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
                    let statement = self.call(&scope, owner, false);
                    out.push(statement);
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
                    out.push(match !self.skip.for_ && self.random.below(3) == 0 {
                        true => Stmt::For(counter, vec![Stmt::Read(any)], body),
                        false => Stmt::While(counter, body),
                    });
                }
                87..=96 if in_loop && !self.skip.jump => {
                    out.push(if self.random.below(2) == 0 {
                        Stmt::Break
                    } else {
                        Stmt::Continue
                    });
                    return out;
                }
                97..=99 if depth > 0 && !self.in_last => {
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
        Some(Stmt::Break | Stmt::Continue | Stmt::Return(_) | Stmt::Throw) => true,
        Some(Stmt::Try(body, handler, _)) => leaves(body) && leaves(handler),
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
    /// Variables that are out of scope from here on.
    ended: Vec<Var>,
}

#[derive(Default)]
struct Graph<'a> {
    nodes: Vec<Node<'a>>,
    /// Any statement in a `try` may throw, not only `throw`.
    all_throw: bool,
}

/// Where the jumps of a block lead.
#[derive(Clone, Copy, Default)]
struct Exits {
    /// `continue` and `break`.
    around: Option<(usize, usize)>,
    handler: Option<usize>,
    /// The `finally` block that runs before a `return`.
    last: Option<usize>,
}

impl<'a> Graph<'a> {
    fn add(&mut self, statement: Option<&'a Stmt>, from: &[usize]) -> usize {
        let index = self.nodes.len();
        self.nodes.push(Node {
            statement,
            next: Vec::new(),
            ended: Vec::new(),
        });
        for previous in from {
            self.nodes[*previous].next.push(index);
        }
        return index;
    }

    /// Add a branch after `from`, like [`Graph::block`].
    fn arms(&mut self, arms: &[&'a [Stmt]], from: usize, exits: Exits) -> Option<usize> {
        let test = self.add(None, &[from]);
        let ends: Vec<usize> = arms
            .iter()
            .filter_map(|arm| self.block(arm, test, exits))
            .collect();
        if ends.is_empty() {
            return None;
        }
        let join = self.add(None, &ends);
        for arm in arms {
            declared(arm, &mut self.nodes[join].ended);
        }
        return Some(join);
    }

    /// Add a copy of a `finally` block that goes on at `then`. Returns its
    /// first node.
    fn last(
        &mut self,
        body: &[Stmt],
        handler: &[Stmt],
        last: &'a [Stmt],
        exits: Exits,
        then: Option<usize>,
    ) -> Option<usize> {
        let first = self.add(None, &[]);
        declared(body, &mut self.nodes[first].ended);
        declared(handler, &mut self.nodes[first].ended);
        let end = self.block(last, first, exits)?;
        let end = self.add(None, &[end]);
        declared(last, &mut self.nodes[end].ended);
        self.nodes[end].next.extend(then);
        return Some(first);
    }

    /// Add a block after `from`. Returns the node after which execution goes
    /// on, or `None` when every path has left the block.
    fn block(&mut self, block: &'a [Stmt], from: usize, exits: Exits) -> Option<usize> {
        let mut at = from;
        for statement in block {
            match statement {
                Stmt::If(_, yes, no) => at = self.arms(&[yes, no], at, exits)?,
                Stmt::Match(arms) | Stmt::Value { arms, .. } => {
                    let arms: Vec<&[Stmt]> = arms.iter().map(Vec::as_slice).collect();
                    at = self.arms(&arms, at, exits)?;
                }
                Stmt::Beside { parts, .. }
                | Stmt::List { parts, .. }
                | Stmt::Tried { parts, .. } => {
                    at = self.block(parts, at, exits)?;
                }
                Stmt::Each {
                    held,
                    lent,
                    test,
                    body,
                    ..
                } => {
                    at = self.block(lent, at, exits)?;
                    let test = self.block(test, at, exits)?;
                    let exit = self.add(None, &[test]);
                    declared(body, &mut self.nodes[test].ended);
                    declared(body, &mut self.nodes[exit].ended);
                    self.nodes[exit].ended.push(*held);
                    let inner = Exits {
                        around: Some((test, exit)),
                        ..exits
                    };
                    if let Some(end) = self.block(body, test, inner) {
                        self.nodes[end].next.push(test);
                    }
                    at = exit;
                }
                Stmt::While(_, body) => {
                    let test = self.add(None, &[at]);
                    let exit = self.add(None, &[test]);
                    declared(body, &mut self.nodes[test].ended);
                    declared(body, &mut self.nodes[exit].ended);
                    let inner = Exits {
                        around: Some((test, exit)),
                        ..exits
                    };
                    if let Some(end) = self.block(body, test, inner) {
                        self.nodes[end].next.push(test);
                    }
                    at = exit;
                }
                Stmt::For(_, step, body) => {
                    let test = self.add(None, &[at]);
                    let exit = self.add(None, &[test]);
                    let after = self.add(None, &[]);
                    declared(body, &mut self.nodes[after].ended);
                    declared(body, &mut self.nodes[exit].ended);
                    let inner = Exits {
                        around: Some((after, exit)),
                        ..exits
                    };
                    if let Some(end) = self.block(body, test, inner) {
                        self.nodes[end].next.push(after);
                    }
                    if let Some(end) = self.block(step, after, exits) {
                        self.nodes[end].next.push(test);
                    }
                    at = exit;
                }
                Stmt::Try(body, handler, last) => {
                    // `finally` runs on three kinds of path, and each has its
                    // own copy here: an error, a `return`, and the normal end.
                    let mut outer = exits;
                    if !last.is_empty() {
                        outer.handler = self.last(body, handler, last, exits, exits.handler);
                        outer.last = self.last(body, handler, last, exits, exits.last);
                    }
                    let caught = self.add(None, &[]);
                    declared(body, &mut self.nodes[caught].ended);
                    if self.all_throw {
                        self.nodes[at].next.push(caught);
                        // An error of another type passes this handler.
                        self.nodes[caught].next.extend(outer.handler);
                    }
                    let inner = Exits {
                        handler: Some(caught),
                        ..outer
                    };
                    let ends = [
                        self.block(body, at, inner),
                        self.block(handler, caught, outer),
                    ];
                    let ends: Vec<usize> = ends.into_iter().flatten().collect();
                    if ends.is_empty() {
                        return None;
                    }
                    at = self.add(None, &ends);
                    declared(body, &mut self.nodes[at].ended);
                    declared(handler, &mut self.nodes[at].ended);
                    at = self.block(last, at, exits)?;
                    if !last.is_empty() {
                        at = self.add(None, &[at]);
                        declared(last, &mut self.nodes[at].ended);
                    }
                }
                _ => {
                    let node = self.add(Some(statement), &[at]);
                    let (test, exit) = exits.around.unwrap_or_default();
                    if self.all_throw || matches!(statement, Stmt::Throw) {
                        self.nodes[node].next.extend(exits.handler);
                    }
                    if self.all_throw {
                        // It may also fail before it has done anything.
                        self.nodes[at].next.extend(exits.handler);
                    }
                    match statement {
                        Stmt::Break => self.nodes[node].next.push(exit),
                        Stmt::Continue => self.nodes[node].next.push(test),
                        Stmt::Return(_) => self.nodes[node].next.extend(exits.last),
                        Stmt::Throw => {}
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

/// The variables that a block declares, in its inner blocks too.
fn declared(block: &[Stmt], out: &mut Vec<Var>) {
    for statement in block {
        match statement {
            Stmt::New(var)
            | Stmt::Move { into: var, .. }
            | Stmt::Bind { name: var, .. }
            | Stmt::Loan { name: var, .. } => out.push(*var),
            Stmt::If(_, yes, no) => {
                declared(yes, out);
                declared(no, out);
            }
            Stmt::Match(arms) => arms.iter().for_each(|arm| declared(arm, out)),
            Stmt::Value { into, .. } => out.extend(into),
            Stmt::Tried { parts, .. } => declared(parts, out),
            Stmt::While(_, body)
            | Stmt::For(_, _, body)
            | Stmt::Beside { parts: body, .. }
            | Stmt::List { parts: body, .. } => declared(body, out),
            Stmt::Each { held, body, .. } => {
                out.push(*held);
                declared(body, out);
            }
            Stmt::Try(body, handler, last) => {
                declared(body, out);
                declared(handler, out);
                declared(last, out);
            }
            _ => {}
        }
    }
}

fn used(statement: &Stmt) -> Vec<Var> {
    return match statement {
        Stmt::Move { from, .. } => vec![*from],
        Stmt::Loan { of, .. } | Stmt::Bind { of, .. } | Stmt::Lean { of, .. } => vec![*of],
        Stmt::Hand { from, .. } | Stmt::Send(from) => vec![*from],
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
                | Stmt::Replace(var)
                | Stmt::Move { into: var, .. }
                | Stmt::Hand { into: var, .. }
                | Stmt::Bind { name: var, .. }
                | Stmt::Lean { name: var, .. }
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

/// What some path to a node may have done.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Past {
    /// Owners that were given away.
    gone: BTreeSet<Var>,
    /// Variables that borrow through an arrow, each with its lender.
    leans: BTreeSet<(Var, Var)>,
}

impl Past {
    /// The variable gets a value of its own, or a new lender.
    fn set(&mut self, var: Var, lender: Option<Var>) {
        self.gone.remove(&var);
        self.leans.retain(|(name, _)| *name != var);
        self.leans.extend(lender.map(|lender| (var, lender)));
    }

    /// Returns whether this added anything.
    fn join(&mut self, other: &Past) -> bool {
        let before = (self.gone.len(), self.leans.len());
        self.gone.extend(&other.gone);
        self.leans.extend(&other.leans);
        return before != (self.gone.len(), self.leans.len());
    }
}

/// Every diagnostic that some path through the program deserves. With `early`,
/// an arrow loan ends at its last use. With `all_throw`, any statement in a
/// `try` may throw.
fn diagnostics(body: &[Stmt], early: bool, all_throw: bool) -> BTreeSet<&'static str> {
    let mut graph = Graph {
        all_throw,
        ..Graph::default()
    };
    let start = graph.add(None, &[]);
    graph.block(body, start, Exits::default());
    let needed = needed(&graph);
    let mut loans: BTreeMap<Var, (Var, bool)> = BTreeMap::new();
    for node in &graph.nodes {
        if let Some(Stmt::Loan { name, of, write }) = node.statement {
            loans.insert(*name, (*of, *write));
        }
    }
    let mut past: Vec<Option<Past>> = vec![None; graph.nodes.len()];
    past[start] = Some(Past::default());
    let mut work = vec![start];
    let mut found = BTreeSet::new();
    while let Some(index) = work.pop() {
        let mut now = past[index].clone().unwrap_or_default();
        let ended = &graph.nodes[index].ended;
        now.leans.retain(|(name, _)| !ended.contains(name));
        if let Some(statement) = graph.nodes[index].statement {
            // A loan is open while some path still uses it.
            let named = needed[index]
                .iter()
                .filter_map(|var| loans.get(var).copied());
            let leaning = now
                .leans
                .iter()
                .filter(|(name, _)| !early || needed[index].contains(name))
                .map(|(_, lender)| (*lender, false));
            let open: Vec<(Var, bool)> = named.chain(leaning).collect();
            step(statement, &open, &mut now, &mut found);
        }
        for next in &graph.nodes[index].next {
            match &mut past[*next] {
                Some(known) => {
                    if known.join(&now) {
                        work.push(*next);
                    }
                }
                unseen => {
                    *unseen = Some(now.clone());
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
    past: &mut Past,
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
    let before = past.leans.clone();
    // The old value may be gone already, but it may not be on loan.
    let none = BTreeSet::new();
    let mut owned = Vec::new();
    match statement {
        Stmt::New(var) => past.set(*var, None),
        Stmt::Move { into, from, .. } => {
            owned.push(*from);
            access(*from, true, open, &past.gone);
            past.gone.insert(*from);
            past.set(*into, None);
        }
        Stmt::Send(from) => {
            owned.push(*from);
            access(*from, true, open, &past.gone);
            past.gone.insert(*from);
        }
        Stmt::Hand { into, from } => {
            owned.push(*from);
            access(*from, true, open, &past.gone);
            access(*into, true, open, &none);
            past.gone.insert(*from);
            past.set(*into, None);
        }
        Stmt::Loan { of, write, .. } => {
            owned.push(*of);
            access(*of, *write, open, &past.gone);
        }
        Stmt::Bind { name, of } | Stmt::Lean { name, of } => {
            owned.push(*of);
            access(*of, false, open, &past.gone);
            access(*name, true, open, &none);
            past.set(*name, Some(*of));
        }
        Stmt::Read(var) | Stmt::Return(var) => access(*var, false, open, &past.gone),
        Stmt::Write(var) => {
            owned.push(*var);
            access(*var, true, open, &past.gone);
        }
        Stmt::Method { on, write } => {
            if *write {
                owned.push(*on);
            }
            access(*on, *write, open, &past.gone);
        }
        Stmt::Replace(var) => {
            access(*var, true, open, &none);
            past.set(*var, None);
        }
        Stmt::Call(helper, arguments) => {
            let mut open = open.to_vec();
            for (pass, var) in HELPERS[*helper].1.iter().zip(arguments) {
                owned.push(*var);
                access(*var, *pass != Pass::Lend, &open, &past.gone);
                match pass {
                    Pass::Take => {
                        past.gone.insert(*var);
                    }
                    Pass::Lend => open.push((*var, false)),
                    Pass::LendMut => open.push((*var, true)),
                }
            }
        }
        Stmt::If(..)
        | Stmt::Match(..)
        | Stmt::Value { .. }
        | Stmt::Beside { .. }
        | Stmt::List { .. }
        | Stmt::Each { .. }
        | Stmt::While(..)
        | Stmt::For(..)
        | Stmt::Try(..)
        | Stmt::Tried { .. }
        | Stmt::Throw
        | Stmt::Break
        | Stmt::Continue => {}
    }
    if before.iter().any(|(name, _)| owned.contains(name)) {
        found.insert(UNSETTLED);
    }
}

/// Does a loop body move an owner that was made outside that body?
fn moves_outer_owner(block: &[Stmt], first_inner: Option<Var>) -> bool {
    return block.iter().any(|statement| match statement {
        Stmt::If(_, yes, no) => {
            moves_outer_owner(yes, first_inner) || moves_outer_owner(no, first_inner)
        }
        Stmt::Match(arms) | Stmt::Value { arms, .. } => {
            arms.iter().any(|arm| moves_outer_owner(arm, first_inner))
        }
        Stmt::Beside { parts, .. } | Stmt::List { parts, .. } | Stmt::Tried { parts, .. } => {
            moves_outer_owner(parts, first_inner)
        }
        Stmt::Each { held, body, .. } => moves_outer_owner(body, Some(*held)),
        // Variables are numbered in order, so those after the counter are inner.
        Stmt::While(counter, body) | Stmt::For(counter, _, body) => {
            moves_outer_owner(body, Some(*counter))
        }
        Stmt::Try(body, handler, last) => [body, handler, last]
            .iter()
            .any(|block| moves_outer_owner(block, first_inner)),
        Stmt::Move { from, .. } | Stmt::Hand { from, .. } | Stmt::Send(from) => {
            first_inner.is_some_and(|first| *from < first)
        }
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
    return has_loop(block, &|body, _| {
        runs_once(body) && jumps(body, &|jump| matches!(jump, Stmt::Break))
    });
}

/// Does the block hold a `for` whose step never runs? A compiler may check the
/// step all the same, so such a program has no settled answer.
fn has_dead_step(block: &[Stmt]) -> bool {
    return has_loop(block, &|body, has_step| has_step && runs_once(body));
}

/// Does the block hold a loop that fits? `fits` gets its body, and whether it
/// has a step.
fn has_loop(block: &[Stmt], fits: &dyn Fn(&[Stmt], bool) -> bool) -> bool {
    return block.iter().any(|statement| match statement {
        Stmt::If(_, yes, no) => has_loop(yes, fits) || has_loop(no, fits),
        Stmt::Try(body, handler, last) => [body, handler, last]
            .iter()
            .any(|block| has_loop(block, fits)),
        Stmt::Match(arms) => arms.iter().any(|arm| has_loop(arm, fits)),
        Stmt::While(_, body) | Stmt::Each { body, .. } => has_loop(body, fits) || fits(body, false),
        Stmt::For(_, _, body) => has_loop(body, fits) || fits(body, true),
        _ => false,
    });
}

/// Does every path through a loop body leave the loop?
fn runs_once(body: &[Stmt]) -> bool {
    return leaves(body) && !jumps(body, &|jump| matches!(jump, Stmt::Continue));
}

/// Does the block hold such a statement for its own loop?
fn jumps(block: &[Stmt], fits: &dyn Fn(&Stmt) -> bool) -> bool {
    return block.iter().any(|statement| match statement {
        Stmt::If(_, yes, no) => jumps(yes, fits) || jumps(no, fits),
        Stmt::Try(body, handler, last) => {
            [body, handler, last].iter().any(|block| jumps(block, fits))
        }
        Stmt::Match(arms) => arms.iter().any(|arm| jumps(arm, fits)),
        other => fits(other),
    });
}

/// Does a loop body move an owner that was made outside that body, and also give
/// that variable a new value or a lender?
fn moves_and_refills(block: &[Stmt]) -> bool {
    return block.iter().any(|statement| match statement {
        Stmt::If(_, yes, no) => moves_and_refills(yes) || moves_and_refills(no),
        Stmt::Match(arms) | Stmt::Value { arms, .. } => {
            arms.iter().any(|arm| moves_and_refills(arm))
        }
        Stmt::Try(body, handler, last) => [body, handler, last]
            .iter()
            .any(|block| moves_and_refills(block)),
        Stmt::While(counter, body)
        | Stmt::For(counter, _, body)
        | Stmt::Each {
            held: counter,
            body,
            ..
        } => {
            let (mut gone, mut filled) = (BTreeSet::new(), BTreeSet::new());
            moved_and_filled(body, &mut gone, &mut filled);
            moves_and_refills(body) || gone.intersection(&filled).any(|var| var < counter)
        }
        _ => false,
    });
}

/// The variables that a block moves, and those that it sets.
fn moved_and_filled(block: &[Stmt], gone: &mut BTreeSet<Var>, filled: &mut BTreeSet<Var>) {
    for statement in block {
        match statement {
            Stmt::If(_, yes, no) => {
                moved_and_filled(yes, gone, filled);
                moved_and_filled(no, gone, filled);
            }
            Stmt::Match(arms) => {
                for arm in arms {
                    moved_and_filled(arm, gone, filled);
                }
            }
            Stmt::Value { into, arms, .. } => {
                filled.extend(into.iter().copied());
                for arm in arms {
                    moved_and_filled(arm, gone, filled);
                }
            }
            Stmt::While(_, body)
            | Stmt::For(_, _, body)
            | Stmt::Beside { parts: body, .. }
            | Stmt::List { parts: body, .. }
            | Stmt::Tried { parts: body, .. }
            | Stmt::Each { body, .. } => moved_and_filled(body, gone, filled),
            Stmt::Try(body, handler, last) => {
                for block in [body, handler, last] {
                    moved_and_filled(block, gone, filled);
                }
            }
            Stmt::Move { from, .. } | Stmt::Send(from) => {
                gone.insert(*from);
            }
            Stmt::Hand { into, from } => {
                gone.insert(*from);
                filled.insert(*into);
            }
            Stmt::Replace(var) => {
                filled.insert(*var);
            }
            Stmt::Lean { name, .. } => {
                filled.insert(*name);
            }
            Stmt::Call(helper, arguments) => {
                let passes = HELPERS[*helper].1.iter().zip(arguments);
                gone.extend(
                    passes
                        .filter(|(pass, _)| **pass == Pass::Take)
                        .map(|(_, var)| *var),
                );
            }
            _ => {}
        }
    }
}

/// The one right verdict, or `None` when there is not exactly one. With
/// `repeats`, code that is right only because it leaves its loop has none.
fn verdict(body: &[Stmt], repeats: bool) -> Option<Option<&'static str>> {
    if has_dead_step(body) || repeats && breaks_at_once(body) {
        return None;
    }
    let found = diagnostics(body, true, false);
    let readings = [(true, true), (false, false), (false, true)];
    if readings
        .iter()
        .any(|(early, all_throw)| found != diagnostics(body, *early, *all_throw))
    {
        return None;
    }
    if found.len() > 1 || found.contains(UNSETTLED) {
        return None;
    }
    let code = found.first().copied();
    if code != Some(MOVED) && (repeats && moves_outer_owner(body, None) || moves_and_refills(body))
    {
        return None;
    }
    return Some(code);
}

// ---- text ------------------------------------------------------------------

/// Where the first object of a program comes from.
#[derive(Clone, Copy, PartialEq, Eq)]
enum First {
    /// It is new.
    New,
    /// An actor was sent it, and takes it from the mail at once.
    Taken,
    /// An actor was sent it, and uses it where it is.
    InMail,
}

/// Does the program only do with its first object what an actor may do with
/// one that is still in the mail? It cannot change it or put another there.
fn can_stay_in_mail(block: &[Stmt]) -> bool {
    return block.iter().all(|statement| match statement {
        Stmt::If(_, yes, no) => can_stay_in_mail(yes) && can_stay_in_mail(no),
        Stmt::Match(arms) | Stmt::Value { arms, .. } => {
            arms.iter().all(|arm| can_stay_in_mail(arm))
        }
        Stmt::While(_, body)
        | Stmt::For(_, _, body)
        | Stmt::Beside { parts: body, .. }
        | Stmt::List { parts: body, .. }
        | Stmt::Tried { parts: body, .. }
        | Stmt::Each { body, .. } => can_stay_in_mail(body),
        Stmt::Try(body, handler, last) => [body, handler, last].iter().all(|b| can_stay_in_mail(b)),
        Stmt::Write(var) | Stmt::Replace(var) => *var != 0,
        Stmt::Method { on, .. } => *on != 0,
        Stmt::Loan { of, write, .. } => !write || *of != 0,
        Stmt::Bind { name, of } | Stmt::Lean { name, of } => *name != 0 && *of != 0,
        Stmt::Hand { into, from } => *into != 0 && *from != 0,
        Stmt::Call(helper, arguments) => {
            let (_, passes) = HELPERS[*helper];
            let mut pairs = passes.iter().zip(arguments);
            !pairs.any(|(pass, var)| *pass == Pass::LendMut && *var == 0)
        }
        _ => true,
    });
}

/// An `if` or a `match` that gives a value.
fn choice(limit: Option<u64>, arms: &[String]) -> String {
    let Some(limit) = limit else {
        let last = arms.len() - 1;
        let arms: Vec<String> = arms
            .iter()
            .enumerate()
            .map(|(index, arm)| {
                if index == last {
                    return format!("on _ -> {arm}");
                }
                return format!("on {} -> {arm}", index + 1);
            })
            .collect();
        return format!("match k over {} end", arms.join(" "));
    };
    return format!("if k > {limit} then {} fi", arms.join(" else "));
}

fn name_of(var: Var, kinds: &[Kind], first: First) -> String {
    return match kinds[var] {
        Kind::Owner if var == 0 && first == First::InMail => "mail".to_string(),
        Kind::Owner => format!("c{var}"),
        Kind::List => format!("xs{var}"),
        Kind::ReadLoan => format!("v{var}"),
        Kind::WriteLoan => format!("w{var}"),
    };
}

/// What a statement adds to the number, or puts into its new variable.
fn value_of(statement: &Stmt, kinds: &[Kind], first: First) -> String {
    let name = |var: &Var| name_of(*var, kinds, first);
    let field = |var: &Var| match name(var).as_str() {
        "mail" => "<<mail>>.x".to_string(),
        name => format!("{name}.x"),
    };
    return match statement {
        Stmt::Move { from, call, .. } => {
            let (open, close) = if *call { ("make(", ")") } else { ("", "") };
            format!("{open}<<take {}>>{close}", name(from))
        }
        Stmt::Read(var) => format!("k + {}", field(var)),
        Stmt::Method { on, write } => {
            format!("k + {}.{}()", name(on), if *write { "grow" } else { "sum" })
        }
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
            format!("k + {helper}({})", arguments.join(", "))
        }
        _ => "new C()".to_string(),
    };
}

/// The lines of a `try … end`. The first one is not indented.
fn tried(parts: &[Stmt], kinds: &[Kind], first: First, indent: usize) -> Vec<String> {
    let [Stmt::Try(body, handler, last)] = parts else {
        unreachable!("one `try`");
    };
    let pad = "  ".repeat(indent);
    let mut out = vec!["try".to_string()];
    for (index, block) in [body, handler].into_iter().enumerate() {
        if index == 1 {
            out.push(format!("{pad}catch (Error e{indent})"));
        }
        let (given, before) = block.split_last().expect("a value");
        write_block(before, kinds, first, indent + 1, &mut out);
        out.push(format!("{pad}  {}", value_of(given, kinds, first)));
    }
    if !last.is_empty() {
        out.push(format!("{pad}finally"));
        write_block(last, kinds, first, indent + 1, &mut out);
    }
    out.push(format!("{pad}end"));
    return out;
}

fn write_block(block: &[Stmt], kinds: &[Kind], first: First, indent: usize, out: &mut Vec<String>) {
    let name = |var: &Var| name_of(*var, kinds, first);
    let field = |var: &Var| match name(var).as_str() {
        "mail" => "<<mail>>.x".to_string(),
        name => format!("{name}.x"),
    };
    let value = |statement: &Stmt| value_of(statement, kinds, first);
    let pad = "  ".repeat(indent);
    for statement in block {
        let text = match statement {
            Stmt::New(0) if first == First::InMail => continue,
            Stmt::New(0) if first == First::Taken => "let mut C c0 = <<take mail>>;".to_string(),
            Stmt::New(var) => format!("let mut C {} = new C();", name(var)),
            Stmt::Move { into, .. } => {
                format!("let mut C {} = {};", name(into), value(statement))
            }
            Stmt::Loan {
                name: loan,
                of,
                write,
            } => {
                let operation = if *write { "loan_mut" } else { "loan" };
                format!("<<{operation} {} {}>>", name(loan), name(of))
            }
            Stmt::Bind { name: to, of } => format!("<<bind {} {}>>", name(to), name(of)),
            Stmt::Lean { name: to, of } => format!("set {} <- {};", name(to), name(of)),
            Stmt::Hand { into, from } => format!("set {} <- <<take {}>>;", name(into), name(from)),
            Stmt::Read(_) | Stmt::Method { .. } | Stmt::Call(..) => {
                format!("set k <- {};", value(statement))
            }
            Stmt::Beside { parts, bound } => {
                let [Stmt::Loan { of, write, .. }, argument, _] = &parts[..] else {
                    unreachable!("a call with a loan and another argument");
                };
                let chosen = match argument {
                    Stmt::Value { limit, arms, .. } => {
                        let arms: Vec<String> = arms
                            .iter()
                            .map(|arm| match *bound && limit.is_some() {
                                true => format!("val int j = 1; {} + j", value(&arm[0])),
                                false => value(&arm[0]),
                            })
                            .collect();
                        choice(*limit, &arms)
                    }
                    Stmt::Tried { parts, .. } => {
                        let lines = tried(parts, kinds, first, 0);
                        let lines: Vec<&str> = lines.iter().map(|line| line.trim()).collect();
                        lines.join(" ")
                    }
                    _ => unreachable!("an argument that gives a number"),
                };
                let (helper, operation) = match write {
                    true => ("beside_mut", "lend_mut"),
                    false => ("beside", "lend"),
                };
                format!(
                    "set k <- k + {helper}(<<{operation} {}>>, {chosen});",
                    name(of)
                )
            }
            Stmt::Value { into, limit, arms } => {
                let arms: Vec<String> = arms.iter().map(|arm| value(&arm[0])).collect();
                let chosen = choice(*limit, &arms);
                match into {
                    Some(into) => format!("let mut C {} = {chosen};", name(into)),
                    None => format!("set k <- {chosen};"),
                }
            }
            Stmt::Write(var) => format!("{0}.x = {0}.x + 2;", name(var)),
            Stmt::Replace(var) => format!("set {} <- new C();", name(var)),
            Stmt::Send(var) => format!("<<send {}>>", name(var)),
            Stmt::If(limit, yes, no) => {
                out.push(format!("{pad}if k > {limit} do"));
                write_block(yes, kinds, first, indent + 1, out);
                if !no.is_empty() {
                    out.push(format!("{pad}else"));
                    write_block(no, kinds, first, indent + 1, out);
                }
                "fi".to_string()
            }
            Stmt::Match(arms) => {
                out.push(format!("{pad}do match k over"));
                for (index, arm) in arms.iter().enumerate() {
                    let pattern = if index + 1 == arms.len() {
                        "_".to_string()
                    } else {
                        (index + 1).to_string()
                    };
                    out.push(format!("{pad}  on {pattern} -> {{"));
                    write_block(arm, kinds, first, indent + 2, out);
                    out.push(format!("{pad}  }}"));
                }
                "end".to_string()
            }
            Stmt::List { list, op, parts } => {
                let list = name(list);
                let object = |from: &Option<Var>| match from {
                    Some(from) => format!("<<take {}>>", name(from)),
                    None => "new C()".to_string(),
                };
                match (op, &parts[0]) {
                    (ListOp::New, _) => format!("let mut Array<C> {list} = [new C(), new C()];"),
                    (ListOp::Add(from), _) => format!("{list}.add({});", object(from)),
                    (ListOp::Set(from), _) => format!("{list}.set(0, {});", object(from)),
                    (ListOp::Move, Stmt::Move { into, .. }) => {
                        format!("let mut Array<C> {} = <<take {list}>>;", name(into))
                    }
                    (ListOp::Replace, _) => format!("set {list} <- [new C()];"),
                    (ListOp::Loan, Stmt::Loan { name: loan, .. }) => {
                        format!("<<loan {} {list}[0]>>", name(loan))
                    }
                    _ => format!("set k <- k + {list}[0].x;"),
                }
            }
            Stmt::Each { list, body, .. } => {
                let Stmt::Loan { name: item, .. } = &body[0] else {
                    unreachable!("a loop with the loan of an object");
                };
                out.push(format!(
                    "{pad}for (const {} of {}) {{",
                    name(item),
                    name(list)
                ));
                write_block(&body[1..], kinds, first, indent + 1, out);
                "}".to_string()
            }
            Stmt::While(counter, body) => {
                out.push(format!("{pad}let int n{counter} = 0;"));
                out.push(format!("{pad}while n{counter} < 2 do"));
                out.push(format!("{pad}  set n{counter} <- n{counter} + 1;"));
                write_block(body, kinds, first, indent + 1, out);
                "done".to_string()
            }
            Stmt::For(counter, step, body) => {
                let n = format!("n{counter}");
                let step = format!("{n} + 1 + ({}) * 0", value(&step[0]));
                out.push(format!(
                    "{pad}for (let int {n} = 0; {n} < 2; set {n} <- {step}) {{"
                ));
                write_block(body, kinds, first, indent + 1, out);
                "}".to_string()
            }
            Stmt::Try(body, handler, last) => {
                out.push(format!("{pad}try {{"));
                write_block(body, kinds, first, indent + 1, out);
                out.push(format!("{pad}}} catch (Error e{indent}) {{"));
                write_block(handler, kinds, first, indent + 1, out);
                if !last.is_empty() {
                    out.push(format!("{pad}}} finally {{"));
                    write_block(last, kinds, first, indent + 1, out);
                }
                "}".to_string()
            }
            Stmt::Tried { into, parts } => {
                let mut lines = tried(parts, kinds, first, indent).into_iter();
                let start = lines.next().unwrap_or_default();
                out.push(match into {
                    Some(into) => format!("{pad}let mut C {} = {start}", name(into)),
                    None => format!("{pad}set k <- {start}"),
                });
                out.extend(lines);
                let end = out.pop().unwrap_or_default();
                format!("{};", end.trim_start())
            }
            Stmt::Throw => "throw new Error(\"stop\");".to_string(),
            Stmt::Break => "break;".to_string(),
            Stmt::Continue => "continue;".to_string(),
            Stmt::Return(var) if first == First::New => format!("return k + {};", field(var)),
            Stmt::Return(var) => {
                out.push(format!("{pad}set k <- k + {};", field(var)));
                "return;".to_string()
            }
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
        in_try: false,
        guarded: false,
        in_last: false,
    };
    let (mut valid, mut invalid) = (0, 0);
    let mut out = Vec::new();
    while out.len() < count {
        writer.kinds.clear();
        let owner = writer.declare(Kind::Owner);
        let length = 4 + writer.random.below(7);
        let mut body = vec![Stmt::New(owner)];
        body.extend(writer.block(&[owner], 0, length, false));
        let Some(diagnostic) = verdict(&body, skip.leave) else {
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
        let first = match writer.skip.mail {
            false if writer.random.below(3) == 0 => {
                if can_stay_in_mail(&body) {
                    First::InMail
                } else {
                    First::Taken
                }
            }
            _ => First::New,
        };
        let written = |first| {
            let mut main = vec!["let int k = 0;".to_string()];
            write_block(&body, &writer.kinds, first, 0, &mut main);
            return main;
        };
        let mut main = written(first);
        if first == First::InMail && !main.iter().any(|line| line.contains("mail")) {
            // Only the name of the mail makes it a program about mail.
            main = written(First::Taken);
        }
        if first == First::New && !leaves(&body) {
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

    fn judged(body: &[Stmt]) -> Option<Option<&'static str>> {
        return verdict(body, true);
    }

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
        // while ... { set c0 <- new C(); } return c0.x
        let zero_runs = owner_moved_then(vec![
            Stmt::While(2, vec![Stmt::Replace(0)]),
            Stmt::Return(0),
        ]);
        assert_eq!(judged(&zero_runs), Some(Some(MOVED)));
        // while ... { set c0 <- new C(); set k <- k + c0.x; } return c1.x
        let used_inside = owner_moved_then(vec![
            Stmt::While(2, vec![Stmt::Replace(0), Stmt::Read(0)]),
            Stmt::Return(1),
        ]);
        assert_eq!(judged(&used_inside), Some(None));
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
        assert_eq!(judged(&body), Some(None));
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
        assert_eq!(judged(&falls_through), Some(Some(MOVED)));
        let leaves = program(vec![moved(1, 0), Stmt::Return(1)], Stmt::Read(0));
        assert_eq!(judged(&leaves), Some(None));
    }

    #[test]
    fn a_method_uses_its_object_as_the_field_it_touches_does() {
        let lent = |write: bool, method: Stmt| {
            let loan = Stmt::Loan {
                name: 1,
                of: 0,
                write,
            };
            return judged(&[Stmt::New(0), loan, method, Stmt::Read(1)]);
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
        assert_eq!(judged(&per_branch), Some(None));
        let next_iteration = vec![
            Stmt::New(0),
            loan,
            Stmt::While(2, vec![Stmt::Read(1), Stmt::Write(0)]),
        ];
        assert_eq!(judged(&next_iteration), Some(Some(CONFLICT)));
    }

    #[test]
    fn open_questions_and_double_errors_are_thrown_away() {
        let eat = Stmt::Call(6, vec![0]);
        let move_then_break = vec![Stmt::New(0), Stmt::While(1, vec![eat.clone(), Stmt::Break])];
        assert_eq!(judged(&move_then_break), None);
        assert_eq!(verdict(&move_then_break, false), Some(None));
        let refill = vec![eat.clone(), Stmt::Replace(0)];
        let refilled = vec![Stmt::New(0), Stmt::While(1, refill)];
        assert_eq!(verdict(&refilled, false), None);
        let used_after = [move_then_break.clone(), vec![Stmt::Read(0)]].concat();
        assert_eq!(verdict(&used_after, false), Some(Some(MOVED)));
        let inner = Stmt::While(2, vec![eat.clone(), Stmt::Break]);
        let outer_repeats = vec![Stmt::New(0), Stmt::While(1, vec![inner])];
        assert_eq!(verdict(&outer_repeats, false), Some(Some(MOVED)));
        let move_twice = vec![Stmt::New(0), Stmt::While(1, vec![eat.clone()])];
        assert_eq!(judged(&move_twice), Some(Some(MOVED)));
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
        assert_eq!(judged(&both_errors), None);
    }

    #[test]
    fn an_arrow_lends_until_its_variable_is_set_again() {
        let (bind, lean) = (Stmt::Bind { name: 1, of: 0 }, Stmt::Lean { name: 1, of: 0 });
        let after = |middle: Vec<Stmt>| {
            let mut body = vec![Stmt::New(0), bind.clone()];
            body.extend(middle);
            body.push(Stmt::Read(1));
            return judged(&body);
        };
        assert_eq!(after(vec![Stmt::Read(0)]), Some(None));
        assert_eq!(after(vec![Stmt::Write(0)]), Some(Some(CONFLICT)));
        assert_eq!(after(vec![Stmt::Replace(1), Stmt::Write(0)]), Some(None));
        assert_eq!(after(vec![Stmt::Write(1)]), None, "a borrower is read-only");
        let owner = vec![Stmt::New(0), Stmt::New(1), lean.clone()];
        let program = |rest: Vec<Stmt>| judged(&[owner.clone(), rest].concat());
        assert_eq!(
            program(vec![Stmt::Write(0), Stmt::Read(1)]),
            Some(Some(CONFLICT))
        );
        // Valid only if the loan ends at its last use.
        assert_eq!(program(vec![Stmt::Read(1), Stmt::Write(0)]), None);
        let inner = Stmt::If(
            1,
            vec![Stmt::Bind { name: 2, of: 0 }, Stmt::Read(2)],
            vec![],
        );
        assert_eq!(
            program(vec![Stmt::Replace(1), inner, Stmt::Write(0)]),
            Some(None)
        );
    }

    #[test]
    fn an_arrow_on_one_path_or_in_an_earlier_run_still_lends() {
        let lean = Stmt::Lean { name: 1, of: 0 };
        let start = vec![Stmt::New(0), Stmt::New(1)];
        let program = |rest: Vec<Stmt>| judged(&[start.clone(), rest].concat());
        let one_arm = Stmt::If(1, vec![lean.clone()], vec![]);
        let write_then_read = vec![one_arm.clone(), Stmt::Write(0), Stmt::Read(1)];
        assert_eq!(program(write_then_read), Some(Some(CONFLICT)));
        assert_eq!(program(vec![one_arm, Stmt::Write(1)]), None);
        let next_run = Stmt::While(2, vec![Stmt::Read(1), Stmt::Write(0), lean.clone()]);
        assert_eq!(
            program(vec![next_run]),
            None,
            "only if the loan ends at the read"
        );
        let held = Stmt::While(2, vec![Stmt::Write(0), Stmt::Read(1), lean]);
        assert_eq!(program(vec![held]), Some(Some(CONFLICT)));
    }

    #[test]
    fn a_hand_over_revives_one_variable_and_ends_the_other() {
        let hand = Stmt::Hand { into: 1, from: 0 };
        let start = vec![Stmt::New(0), Stmt::New(1), moved(2, 1), hand];
        let program = |last: Stmt| judged(&[start.clone(), vec![last]].concat());
        assert_eq!(program(Stmt::Read(1)), Some(None));
        assert_eq!(program(Stmt::Read(0)), Some(Some(MOVED)));
    }

    #[test]
    fn a_handler_sees_what_a_throwing_path_did() {
        let throw_after = |statement: Stmt| Stmt::If(1, vec![statement, Stmt::Throw], vec![]);
        let program = |body: Vec<Stmt>, handler: Vec<Stmt>, last: Stmt| {
            return judged(&[Stmt::New(0), Stmt::Try(body, handler, vec![]), last]);
        };
        let moves = vec![throw_after(moved(1, 0))];
        let in_handler = program(moves.clone(), vec![Stmt::Read(0)], Stmt::Break);
        assert_eq!(in_handler, Some(Some(MOVED)));
        // The normal path still has the owner, and the handler gives it a new one.
        let revived = program(moves, vec![Stmt::Replace(0)], Stmt::Read(0));
        assert_eq!(revived, Some(None));
        // The other way round: gone when nothing was thrown.
        let body = vec![throw_after(Stmt::Read(0)), moved(1, 0)];
        let gone = program(body, vec![Stmt::Replace(0)], Stmt::Read(0));
        assert_eq!(gone, Some(Some(MOVED)));
        // Wrong only if a statement other than `throw` can throw.
        let quiet = program(vec![moved(1, 0)], vec![Stmt::Read(0)], Stmt::Return(0));
        assert_eq!(
            quiet,
            Some(Some(MOVED)),
            "the last read is wrong either way"
        );
        let quiet = program(
            vec![moved(1, 0), Stmt::Return(1)],
            vec![Stmt::Read(0)],
            Stmt::New(2),
        );
        assert_eq!(quiet, None);
    }

    #[test]
    fn finally_sees_every_path_but_the_code_after_it_only_the_normal_one() {
        let program = |body: Vec<Stmt>, handler: Vec<Stmt>, last: Stmt, after: Stmt| {
            let attempt = Stmt::Try(body, handler, vec![last]);
            return judged(&[Stmt::New(0), Stmt::New(1), attempt, after]);
        };
        let leaving = |last: Stmt| vec![Stmt::If(1, vec![moved(2, 0), last], vec![])];
        let returns = || leaving(Stmt::Return(1));
        // The path with the move returns, and `finally` still runs on it.
        let read = program(
            returns(),
            vec![Stmt::Return(1)],
            Stmt::Read(0),
            Stmt::Read(1),
        );
        assert_eq!(read, Some(Some(MOVED)));
        // Nothing but that path has moved the owner.
        let after = program(
            returns(),
            vec![Stmt::Return(1)],
            Stmt::Read(1),
            Stmt::Read(0),
        );
        assert_eq!(after, Some(None));
        // The same from the handler.
        let throws = vec![Stmt::If(1, vec![Stmt::Throw], vec![])];
        let read = program(throws, returns(), Stmt::Read(0), Stmt::Read(1));
        assert_eq!(read, Some(Some(MOVED)));
        // A new owner from `finally` is there on the normal path.
        let moves = vec![moved(2, 0)];
        let revived = program(moves, vec![], Stmt::Replace(0), Stmt::Read(0));
        assert_eq!(revived, Some(None));
        // `finally` itself may give the owner away.
        let gone = program(vec![], vec![], moved(2, 0), Stmt::Read(0));
        assert_eq!(gone, Some(Some(MOVED)));
    }

    #[test]
    fn a_try_value_moves_what_either_body_gives() {
        let judged = |body: Vec<Stmt>, handler: Vec<Stmt>, last: Stmt| {
            let parts = vec![Stmt::Try(body, handler, vec![])];
            let tried = Stmt::Tried {
                into: Some(1),
                parts,
            };
            return judged(&[Stmt::New(0), tried, last]);
        };
        let given = |from| vec![moved(1, from)];
        let new = || vec![Stmt::New(1)];
        assert_eq!(judged(given(0), new(), Stmt::Read(1)), Some(None));
        assert_eq!(judged(given(0), new(), Stmt::Read(0)), Some(Some(MOVED)));
        assert_eq!(judged(new(), given(0), Stmt::Read(1)), Some(None));
        // Whether the handler can run is for the compiler to say, unless the
        // body throws.
        assert_eq!(judged(new(), given(0), Stmt::Read(0)), None);
        let throws = Stmt::If(1, vec![Stmt::Throw], vec![]);
        let body = vec![throws, Stmt::New(1)];
        assert_eq!(judged(body, given(0), Stmt::Read(0)), Some(Some(MOVED)));
    }

    #[test]
    fn a_handler_that_may_fail_first_has_no_clear_verdict() {
        let inner = Stmt::Try(vec![moved(1, 0)], vec![Stmt::Replace(0)], vec![]);
        let body = vec![inner, Stmt::Replace(0)];
        let program = vec![Stmt::New(0), Stmt::Try(body, vec![], vec![]), Stmt::Read(0)];
        assert_eq!(judged(&program), None);
    }

    #[test]
    fn a_call_borrows_while_another_argument_makes_a_choice() {
        let call = |write: bool, arm: Stmt, after: Stmt| {
            let arms = vec![vec![arm], vec![Stmt::Read(1)]];
            let choice = Stmt::Value {
                into: None,
                limit: Some(1),
                arms,
            };
            let loan = Stmt::Loan {
                name: 2,
                of: 0,
                write,
            };
            let parts = vec![loan, choice, Stmt::Read(2)];
            let bound = true;
            return judged(&[
                Stmt::New(0),
                Stmt::New(1),
                Stmt::Beside { parts, bound },
                after,
            ]);
        };
        let eat = |var| Stmt::Call(6, vec![var]);
        assert_eq!(call(false, Stmt::Read(0), Stmt::Write(0)), Some(None));
        assert_eq!(
            call(true, Stmt::Read(0), Stmt::Read(1)),
            Some(Some(CONFLICT))
        );
        assert_eq!(call(false, eat(0), Stmt::Read(1)), Some(Some(CONFLICT)));
        assert_eq!(call(false, eat(1), Stmt::Read(0)), Some(None));
        assert_eq!(call(false, eat(1), Stmt::Read(1)), Some(Some(MOVED)));
    }

    #[test]
    fn a_loop_over_an_array_lends_it_until_the_end() {
        let each = |body: Vec<Stmt>| {
            let loan = Stmt::Loan {
                name: 3,
                of: 1,
                write: false,
            };
            return Stmt::Each {
                held: 2,
                list: 1,
                lent: vec![Stmt::Bind { name: 2, of: 1 }],
                test: vec![Stmt::Read(2)],
                body: [vec![loan], body].concat(),
            };
        };
        let program = |body: Vec<Stmt>, after: Stmt| {
            return verdict(&[Stmt::New(0), Stmt::New(1), each(body), after], false);
        };
        let eat = |var| Stmt::Call(6, vec![var]);
        assert_eq!(program(vec![Stmt::Read(3)], Stmt::Write(1)), Some(None));
        // The next run needs the array as it was.
        let changed = program(vec![Stmt::Write(1)], Stmt::Read(0));
        assert_eq!(changed, Some(Some(CONFLICT)));
        assert_eq!(program(vec![eat(1)], Stmt::Read(0)), None, "both errors");
        // No run follows, so this is wrong only if the loop still lends.
        let last = program(vec![Stmt::Write(1), Stmt::Break], Stmt::Read(0));
        assert_eq!(last, None);
        assert_eq!(
            program(vec![eat(0)], Stmt::Read(1)),
            Some(Some(MOVED)),
            "the second run has no owner"
        );
        assert_eq!(program(vec![eat(0), Stmt::Break], eat(1)), Some(None));
        // Runs of a loop around it lend the array again.
        let twice = Stmt::While(4, vec![each(vec![Stmt::Read(3)]), Stmt::Write(1)]);
        let twice = verdict(&[Stmt::New(1), twice], false);
        assert_eq!(twice, Some(None));
    }

    #[test]
    fn a_loop_that_always_breaks_is_thrown_away() {
        let program = |last: Stmt| {
            let branch = Stmt::If(1, vec![Stmt::Return(0)], vec![last]);
            return vec![Stmt::New(0), Stmt::While(1, vec![branch])];
        };
        assert_eq!(judged(&program(Stmt::Break)), None);
        assert_eq!(judged(&program(Stmt::Continue)), Some(None));
        assert_eq!(judged(&program(Stmt::Return(0))), Some(None));
        let sometimes = Stmt::If(1, vec![Stmt::Break], vec![]);
        assert_eq!(judged(&program(sometimes)), Some(None));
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
            assert_eq!(judged(&call(helper)), Some(expected), "{name}");
        }
    }
}
