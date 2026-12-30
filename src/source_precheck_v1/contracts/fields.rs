//! Bounded synchronous nominal calls and one-input returned projections.
//! Resolve formal slots, places and ownership from source, then independently
//! replay caller loans through their final use. Indirect calls, unknown effects
//! and exceptional control flow remain outside this profile.
use super::{Check, Error::*, Input, TokenKind};
use crate::lifetime_v1::{resolve_return_contract, BorrowedFormal, Lifetimes};
use crate::{BorrowKind, LoanId, OwnerId};
use std::collections::{BTreeMap, BTreeSet};

struct Field<'a> {
    name: &'a str,
    ty: &'a str,
    through: bool,
    rebind: bool,
    default: bool,
}
type Layouts<'a> = BTreeMap<&'a str, Vec<Field<'a>>>;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Value,
    Read,
    Write,
    Take,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Output<'a> {
    Write,
    View(&'a str),
    Scalar,
    Owned(&'a str),
}
struct Formal<'a> {
    name: &'a str,
    ty: &'a str,
    mode: Mode,
}
struct Function<'a> {
    params: Vec<Formal<'a>>,
    output: Output<'a>,
}
type Functions<'a> = BTreeMap<&'a str, Function<'a>>;

#[derive(Clone, Copy)]
enum Local<'a> {
    Owned(&'a str, OwnerId, bool),
    View(&'a str, OwnerId, LoanId),
    Int,
}
enum Event {
    Own(OwnerId),
    Lend(OwnerId, LoanId, BorrowKind),
    Use(OwnerId, LoanId, BorrowKind),
    Move(OwnerId),
    Drop(OwnerId),
    Unwind,
}

#[derive(Default)]
struct Trace {
    events: Vec<Event>,
    owners: OwnerId,
    loans: LoanId,
}
impl Trace {
    fn own(&mut self) -> OwnerId {
        self.owners += 1;
        self.events.push(Event::Own(self.owners));
        self.owners
    }
    fn lend(&mut self, owner: OwnerId, kind: BorrowKind) -> LoanId {
        self.loans += 1;
        self.events.push(Event::Lend(owner, self.loans, kind));
        self.loans
    }
    fn inspect(&mut self, owner: OwnerId) {
        let loan = self.lend(owner, BorrowKind::Shared);
        self.events
            .push(Event::Use(owner, loan, BorrowKind::Shared));
    }
    fn replay(self) -> Check<()> {
        let events = self.events;
        let mut dead = BTreeSet::new();
        let mut owned = BTreeSet::new();
        let mut live_loans = BTreeSet::new();
        if self.owners == 0 || self.owners > 256 || self.loans > 512 || events.len() > 8192 {
            return Err(Unsupported);
        }
        let mut life = Lifetimes::new();
        let mut last = BTreeMap::new();
        for (point, event) in events.iter().enumerate() {
            if let Event::Lend(_, loan, _) | Event::Use(_, loan, _) = *event {
                last.insert(loan, point);
            }
        }
        for (point, event) in events.iter().enumerate() {
            let root = match *event {
                Event::Own(id)
                | Event::Lend(id, _, _)
                | Event::Use(id, _, _)
                | Event::Move(id)
                | Event::Drop(id) => id,
                Event::Unwind => {
                    life.verify_terminal_cleanup(
                        live_loans.iter().rev().copied(),
                        owned.iter().rev().copied(),
                    )
                    .map_err(|_| Unsupported)?;
                    continue;
                }
            };
            if dead.contains(&root) {
                return Err(Consumed);
            }
            let loan = match *event {
                Event::Own(owner) => {
                    life.own(owner).map_err(|_| Unsupported)?;
                    owned.insert(owner);
                    continue;
                }
                Event::Move(owner) | Event::Drop(owner) => {
                    life.drop_owner(owner).map_err(|error| match error {
                        crate::lifetime_v1::Error::CannotDropBorrowedOwner => Conflict,
                        _ => Unsupported,
                    })?;
                    owned.remove(&owner);
                    dead.insert(owner);
                    continue;
                }
                Event::Lend(owner, loan, kind) => {
                    life.borrow_implicit(owner, loan, kind)
                        .map_err(|error| match error {
                            crate::lifetime_v1::Error::Conflict => Conflict,
                            _ => Unsupported,
                        })?;
                    live_loans.insert(loan);
                    loan
                }
                Event::Use(owner, loan, kind) => {
                    life.check_loan_access(owner, loan, kind)
                        .map_err(|_| Origin)?;
                    loan
                }
                Event::Unwind => unreachable!(),
            };
            if last.get(&loan) == Some(&point) {
                life.end_borrow(loan).map_err(|_| Unsupported)?;
                live_loans.remove(&loan);
            }
        }
        for owner in owned.into_iter().rev() {
            life.drop_owner(owner).map_err(|_| Unsupported)?;
        }
        Ok(())
    }
}

fn identifier(id: &str) -> Check<&str> {
    if matches!(
        id,
        "main"
            | "int"
            | "bool"
            | "true"
            | "false"
            | "void"
            | "string"
            | "val"
            | "let"
            | "mut"
            | "const"
            | "new"
            | "Borrow"
            | "BorrowMut"
            | "borrow"
            | "take"
            | "copy"
            | "share"
            | "pub"
            | "class"
            | "private"
            | "define"
            | "as"
            | "end"
            | "return"
            | "fnc"
            | "set"
            | "if"
            | "do"
            | "else"
            | "fi"
            | "self"
            | "await"
            | "loop"
            | "break"
            | "continue"
            | "match"
            | "actor"
            | "routine"
            | "throw"
            | "try"
            | "catch"
            | "panic"
            | "susp"
            | "sync"
            | "defer"
            | "drop"
            | "_"
    ) {
        return Err(Unsupported);
    }
    Ok(id)
}

fn annotation(input: &mut Input<'_>) -> Check<()> {
    if !input.eat(":") {
        input.arrow()?;
    }
    Ok(())
}
fn integer(input: &mut Input<'_>) -> bool {
    input
        .0
        .first()
        .is_some_and(|t| matches!(t.kind, TokenKind::Number(_) | TokenKind::Mark('-')))
}

// Retain declaration order for fieldwise constructors. The right to
// rebind a field is distinct from writable access through a nominal field.
fn layouts<'a>(input: &mut Input<'a>) -> Check<Layouts<'a>> {
    let mut layouts = Layouts::new();
    while input.eat("define") {
        input.need("class")?;
        let class = identifier(input.id()?)?;
        if layouts.contains_key(class) || layouts.len() >= 64 {
            return Err(Unsupported);
        }
        input.need("as")?;
        let mut fields = Vec::new();
        let mut names = BTreeSet::new();
        while input.eat("pub") {
            let rebind = input.eat("let");
            if !rebind {
                input.need("val")?;
            }
            let through = input.eat("mut");
            let ty = input.id()?;
            if ty != "int" && !layouts.contains_key(ty) {
                return Err(Unsupported);
            }
            let name = identifier(input.id()?)?;
            if !names.insert(name) || fields.len() >= 64 {
                return Err(Unsupported);
            }
            let default = input.eat("=");
            if default {
                if ty != "int" {
                    return Err(Unsupported);
                }
                input.number()?;
            }
            input.need(";")?;
            fields.push(Field {
                name,
                ty,
                through,
                rebind,
                default,
            });
        }
        input.need("end")?;
        if fields.is_empty() {
            return Err(Unsupported);
        }
        layouts.insert(class, fields);
    }
    Ok(layouts)
}

fn field<'a, 'b>(layouts: &'b Layouts<'a>, ty: &str, name: &str) -> Check<&'b Field<'a>> {
    layouts
        .get(ty)
        .ok_or(Unsupported)?
        .iter()
        .find(|field| field.name == name)
        .ok_or(Unsupported)
}

fn path<'a>(
    input: &mut Input<'a>,
    layouts: &Layouts<'a>,
    mut ty: &'a str,
    write: bool,
) -> Check<&'a str> {
    while input.eat(".") {
        let field = field(layouts, ty, input.id()?)?;
        if write {
            let nested = input.0.first().is_some_and(|token| token.mark('.'));
            if (nested && !field.through) || (!nested && !field.rebind) {
                return Err(ReadonlyField);
            }
        }
        ty = field.ty;
    }
    Ok(ty)
}

fn constructor<'a>(input: &mut Input<'a>, layouts: &Layouts<'a>, depth: u8) -> Check<&'a str> {
    if depth >= 48 {
        return Err(Unsupported);
    }
    input.need("new")?;
    let ty = input.id()?;
    input.need("(")?;
    let fields = layouts.get(ty).ok_or(Unsupported)?;
    for (index, field) in fields.iter().filter(|field| !field.default).enumerate() {
        if index > 0 {
            input.need(",")?;
        }
        if field.ty == "int" {
            input.number()?;
        } else if constructor(input, layouts, depth + 1)? != field.ty {
            return Err(Unsupported);
        }
    }
    input.need(")")?;
    Ok(ty)
}

fn scalar<'a>(
    input: &mut Input<'a>,
    layouts: &Layouts<'a>,
    locals: &BTreeMap<&'a str, Local<'a>>,
    functions: &Functions<'a>,
    trace: &mut Trace,
    depth: u8,
) -> Check<()> {
    if depth >= 48 {
        return Err(Unsupported);
    }
    loop {
        if input.eat("(") {
            scalar(input, layouts, locals, functions, trace, depth + 1)?;
            input.need(")")?;
        } else if integer(input) {
            input.number()?;
        } else if let Some(function) = input
            .0
            .first()
            .and_then(super::Token::word)
            .and_then(|name| functions.get(name))
        {
            if function.output != Output::Scalar {
                return Err(Unsupported);
            }
            input.id()?;
            call(
                input,
                layouts,
                locals,
                functions,
                function,
                trace,
                depth + 1,
            )?;
        } else {
            let local = locals.get(input.id()?).ok_or(Unsupported)?;
            let ty = match *local {
                Local::Int => "int",
                Local::Owned(ty, id, _) => {
                    trace.inspect(id);
                    ty
                }
                Local::View(ty, owner, id) => {
                    trace.events.push(Event::Use(owner, id, BorrowKind::Shared));
                    ty
                }
            };
            if path(input, layouts, ty, false)? != "int" {
                return Err(Unsupported);
            }
        }
        if !input.eat("+") && !input.eat("-") && !input.eat("*") && !input.eat("/") {
            return Ok(());
        }
        trace.events.push(Event::Unwind);
    }
}

fn function<'a>(input: &mut Input<'a>, layouts: &Layouts<'a>) -> Check<Function<'a>> {
    input.need("(")?;
    let mut params = Vec::new();
    let mut bindings = BTreeMap::new();
    if !input.eat(")") {
        loop {
            let marker = input.0.first().and_then(super::Token::word);
            let mode = match marker {
                Some("mut") => {
                    input.id()?;
                    Mode::Write
                }
                Some("take") => {
                    input.bang("take")?;
                    Mode::Take
                }
                Some("borrow") => {
                    input.bang("borrow")?;
                    if input.eat("mut") {
                        Mode::Write
                    } else {
                        Mode::Read
                    }
                }
                _ => Mode::Read,
            };
            let ty = input.id()?;
            let (mode, local) = if ty == "int" && marker != Some("borrow") && mode == Mode::Read {
                (Mode::Value, Local::Int)
            } else if layouts.contains_key(ty) {
                (
                    mode,
                    Local::Owned(ty, 0, matches!(mode, Mode::Write | Mode::Take)),
                )
            } else {
                return Err(Unsupported);
            };
            let name = identifier(input.id()?)?;
            if bindings.insert(name, local).is_some() || params.len() >= 64 {
                return Err(Unsupported);
            }
            params.push(Formal { name, ty, mode });
            if input.eat(")") {
                break;
            }
            input.need(",")?;
        }
    }
    annotation(input)?;
    let output = if input.eat("int") {
        Output::Scalar
    } else if input.eat("void") {
        Output::Write
    } else if input.eat("Borrow") {
        input.need("<")?;
        let returned = input.id()?;
        if !layouts.contains_key(returned) {
            return Err(Unsupported);
        }
        input.need(">")?;
        Output::View(returned)
    } else {
        let ty = input.id()?;
        if !layouts.contains_key(ty) {
            return Err(Unsupported);
        }
        Output::Owned(ty)
    };
    input.need("{")?;
    match output {
        Output::Scalar | Output::Write => {
            while input.eat("set") {
                let name = input.id()?;
                let param = params
                    .iter()
                    .find(|param| param.name == name)
                    .ok_or(Unsupported)?;
                if param.mode != Mode::Write && param.mode != Mode::Take {
                    return Err(Conflict);
                }
                if !input.0.first().is_some_and(|token| token.mark('.'))
                    || path(input, layouts, param.ty, true)? != "int"
                    || !input.adjacent('<', '-')
                {
                    return Err(Unsupported);
                }
                input.need("<")?;
                input.need("-")?;
                scalar(
                    input,
                    layouts,
                    &bindings,
                    &Functions::new(),
                    &mut Trace::default(),
                    0,
                )?;
                input.need(";")?;
            }
            if output == Output::Scalar {
                input.need("return")?;
                scalar(
                    input,
                    layouts,
                    &bindings,
                    &Functions::new(),
                    &mut Trace::default(),
                    0,
                )?;
                input.need(";")?;
            } else if input.eat("return") {
                input.need(";")?;
            }
        }
        Output::Owned(ty) => {
            input.need("return")?;
            if params.is_empty() {
                if constructor(input, layouts, 0)? != ty {
                    return Err(Unsupported);
                }
            } else if let [formal] = params.as_slice() {
                if formal.mode != Mode::Read || formal.ty != ty {
                    return Err(Unsupported);
                }
                if input.0.first().and_then(super::Token::word) == Some("take") {
                    input.bang("take")?;
                }
                input.need(formal.name)?;
                input.need(";")?;
                input.need("}")?;
                return Err(Conflict);
            } else {
                return Err(Unsupported);
            }
            input.need(";")?;
        }
        Output::View(returned) => {
            let [formal] = params.as_slice() else {
                return Err(Unsupported);
            };
            if formal.mode != Mode::Read {
                return Err(Unsupported);
            }
            input.need("return")?;
            if input.id()? != formal.name {
                return Err(Origin);
            }
            if !input.0.first().is_some_and(|token| token.mark('.'))
                || path(input, layouts, formal.ty, false)? != returned
            {
                return Err(Unsupported);
            }
            input.need(";")?;
            let read = BorrowedFormal {
                lifetime: None,
                mutable: false,
            };
            resolve_return_contract(0, &[read], read)
                .map_err(|_| Origin)?
                .check_origins(&[Some(0)])
                .map_err(|_| Origin)?;
        }
    }
    input.need("}")?;
    Ok(Function { params, output })
}

// Bind every argument slot before evaluating any ownership operation.
// Only positional leading arguments and explicit static labels are admitted.
fn argument_plan<'a>(
    input: &mut Input<'a>,
    params: &[Formal<'a>],
) -> Check<Vec<(usize, &'a [super::Token])>> {
    input.need("(")?;
    let mut plan = Vec::new();
    let mut seen = BTreeSet::new();
    let mut named = false;
    if !input.eat(")") {
        loop {
            let slot = if let [label, separator, ..] = input.0 {
                if let Some(label) = label
                    .word()
                    .filter(|_| separator.mark(':') || separator.mark('='))
                {
                    named = true;
                    input.0 = &input.0[2..];
                    params
                        .iter()
                        .position(|formal| formal.name == label)
                        .ok_or(Unsupported)?
                } else {
                    if named {
                        return Err(Unsupported);
                    }
                    plan.len()
                }
            } else {
                return Err(Unsupported);
            };
            if slot >= params.len() || !seen.insert(slot) {
                return Err(Unsupported);
            }
            let start = input.0;
            let mut nesting = 0;
            let mut index = 0;
            for token in start {
                if token.mark('(') {
                    nesting += 1;
                    if nesting >= 48 {
                        return Err(Unsupported);
                    }
                } else if token.mark(')') {
                    if nesting == 0 {
                        break;
                    }
                    nesting -= 1;
                } else if token.mark(',') && nesting == 0 {
                    break;
                }
                index += 1;
            }
            if index == 0 || index == start.len() || nesting != 0 {
                return Err(Unsupported);
            }
            plan.push((slot, &start[..index]));
            input.0 = &start[index..];
            if input.eat(")") {
                break;
            }
            input.need(",")?;
        }
    }
    if seen.len() != params.len() {
        return Err(Unsupported);
    }
    Ok(plan)
}

// The last use of each call loan follows evaluation of all arguments.
// A returned alias reuses its formal's loan, extending the endpoint to
// later reads. Fresh known owners are released in reverse evaluation order
// after their call loans end; transfers do not reacquire a caller owner.
fn call<'a>(
    input: &mut Input<'a>,
    layouts: &Layouts<'a>,
    locals: &BTreeMap<&'a str, Local<'a>>,
    functions: &Functions<'a>,
    function: &Function<'a>,
    trace: &mut Trace,
    depth: u8,
) -> Check<Option<Local<'a>>> {
    if depth >= 48 {
        return Err(Unsupported);
    }
    let plan = argument_plan(input, &function.params)?;
    let mut uses = Vec::new();
    let mut temporaries = Vec::new();
    let mut transferred = Vec::new();
    for (slot, tokens) in plan {
        trace.events.push(Event::Unwind);
        let formal = &function.params[slot];
        let mut input = Input(tokens);
        if formal.mode == Mode::Value {
            scalar(&mut input, layouts, locals, functions, trace, depth + 1)?;
            if !input.0.is_empty() {
                return Err(Unsupported);
            }
            continue;
        }
        let marker = input.0.first().and_then(super::Token::word);
        let explicit_mut = match marker {
            Some("borrow" | "take") => {
                input.bang(marker.ok_or(Unsupported)?)?;
                marker == Some("borrow") && input.eat("mut")
            }
            Some("mut") => return Err(BareMut),
            _ => false,
        };
        let (actual, fresh) = if input.0.first().and_then(super::Token::word) == Some("new") {
            let ty = constructor(&mut input, layouts, 0)?;
            (Local::Owned(ty, trace.own(), true), true)
        } else if let Some(factory) = input
            .0
            .first()
            .and_then(super::Token::word)
            .and_then(|name| functions.get(name))
            .filter(|factory| matches!(factory.output, Output::Owned(_)))
        {
            let Output::Owned(ty) = factory.output else {
                unreachable!()
            };
            input.id()?;
            if !factory.params.is_empty() {
                return Err(Unsupported);
            }
            input.need("(")?;
            input.need(")")?;
            (Local::Owned(ty, trace.own(), true), true)
        } else {
            (*locals.get(input.id()?).ok_or(Unsupported)?, false)
        };
        let (ty, owner) = match actual {
            Local::Owned(ty, root, _) | Local::View(ty, root, _) => (ty, root),
            Local::Int => return Err(Unsupported),
        };
        if fresh && input.0.first().is_some_and(|token| token.mark('.')) {
            // A fresh whole owner has storage, but a derived owning
            // projection needs independent provenance and a live interval.
            let projected = path(&mut input, layouts, ty, false)?;
            if projected == formal.ty && input.0.is_empty() {
                return Err(Ambiguous);
            }
            return Err(Unsupported);
        }
        if ty != formal.ty || !input.0.is_empty() {
            return Err(Unsupported);
        }
        if fresh {
            if formal.mode != Mode::Read || marker == Some("take") || explicit_mut {
                return Err(Conflict);
            }
            if matches!(function.output, Output::View(_)) {
                return Err(Escape);
            }
            temporaries.push(owner);
        }
        match formal.mode {
            Mode::Write => {
                if marker == Some("take") {
                    return Err(Conflict);
                }
                if marker != Some("borrow") {
                    return Err(MissingLoan);
                }
                match actual {
                    Local::View(..) => return Err(Conflict),
                    Local::Owned(_, _, false) => return Err(ReadonlyField),
                    _ => {}
                }
                let loan = trace.lend(owner, BorrowKind::Mutable);
                uses.push((owner, loan, BorrowKind::Mutable));
            }
            Mode::Take => {
                if marker != Some("take") {
                    return Err(Conflict);
                }
                if matches!(actual, Local::View(..)) {
                    return Err(Conflict);
                }
                trace.events.push(Event::Move(owner));
                transferred.push(trace.own());
            }
            Mode::Read => {
                if marker == Some("take") || explicit_mut {
                    return Err(Conflict);
                }
                let loan = match actual {
                    Local::View(_, _, id) if function.output == Output::Scalar => id,
                    Local::Owned(..) => trace.lend(owner, BorrowKind::Shared),
                    _ => return Err(Unsupported),
                };
                uses.push((owner, loan, BorrowKind::Shared));
            }
            Mode::Value => unreachable!(),
        }
    }
    // A failure before delivery retires pending argument owners. After
    // delivery, transferred owners are the verified callee's obligation.
    trace.events.push(Event::Unwind);
    for owner in transferred {
        trace.events.push(Event::Move(owner));
    }
    trace.events.push(Event::Unwind);
    match function.output {
        Output::View(ty) => {
            let [(owner, id, BorrowKind::Shared)] = uses.as_slice() else {
                return Err(Unsupported);
            };
            Ok(Some(Local::View(ty, *owner, *id)))
        }
        Output::Scalar | Output::Write => {
            for (owner, id, kind) in uses {
                trace.events.push(Event::Use(owner, id, kind));
            }
            for owner in temporaries.into_iter().rev() {
                trace.events.push(Event::Drop(owner));
            }
            Ok(None)
        }
        Output::Owned(_) => Err(Unsupported),
    }
}

pub(super) fn verify(input: &mut Input<'_>) -> Check<()> {
    let classes = layouts(input)?;
    let mut functions = BTreeMap::new();
    while input.eat("fnc") {
        let name = identifier(input.id()?)?;
        if classes.contains_key(name)
            || functions.insert(name, function(input, &classes)?).is_some()
        {
            return Err(Unsupported);
        }
    }
    if functions.is_empty() {
        return Err(Unsupported);
    }
    for token in ["pub", "fnc", "main", "(", ")"] {
        input.need(token)?;
    }
    annotation(input)?;
    input.need("int")?;
    input.need("{")?;
    let mut locals = BTreeMap::new();
    let mut trace = Trace::default();
    while !input.eat("return") {
        let writable = if input.eat("val") {
            input.eat("mut");
            Some(true)
        } else if input.eat("let") {
            Some(input.eat("mut"))
        } else {
            None
        };
        if let Some(writable) = writable {
            let first = input.id()?;
            let declared = classes.contains_key(first) || first == "int";
            let name = if declared { input.id()? } else { first };
            if identifier(name).is_err()
                || locals.contains_key(name)
                || classes.contains_key(name)
                || functions.contains_key(name)
            {
                return Err(Unsupported);
            }
            input.need("=")?;
            let next = input.0.first().and_then(super::Token::word);
            let (value, ty) = if next == Some("new") {
                let ty = constructor(input, &classes, 0)?;
                trace.events.push(Event::Unwind);
                (Local::Owned(ty, trace.own(), writable), ty)
            } else if next == Some("borrow") || next == Some("take") {
                input.bang(next.ok_or(Unsupported)?)?;
                let Some(&Local::Owned(ty, owner, _)) = locals.get(input.id()?) else {
                    return Err(Unsupported);
                };
                if next == Some("take") {
                    trace.events.push(Event::Move(owner));
                    (Local::Owned(ty, trace.own(), writable), ty)
                } else {
                    (
                        Local::View(ty, owner, trace.lend(owner, BorrowKind::Shared)),
                        ty,
                    )
                }
            } else if let Some(f) = next
                .and_then(|k| functions.get(k))
                .filter(|f| matches!(f.output, Output::View(_)))
            {
                input.id()?;
                let view = call(input, &classes, &locals, &functions, f, &mut trace, 0)?
                    .ok_or(Unsupported)?;
                let Local::View(ty, ..) = view else {
                    return Err(Unsupported);
                };
                (view, ty)
            } else {
                scalar(input, &classes, &locals, &functions, &mut trace, 0)?;
                (Local::Int, "int")
            };
            if declared && (first != ty || matches!(value, Local::View(..))) {
                return Err(Unsupported);
            }
            locals.insert(name, value);
        } else {
            let f = functions.get(input.id()?).ok_or(Unsupported)?;
            if f.output != Output::Write {
                return Err(Unsupported);
            }
            call(input, &classes, &locals, &functions, f, &mut trace, 0)?;
        }
        input.need(";")?;
    }
    scalar(input, &classes, &locals, &functions, &mut trace, 0)?;
    input.need(";")?;
    input.need("}")?;
    if !input.0.is_empty() {
        return Err(Unsupported);
    }
    trace.replay()
}
#[cfg(test)]
mod tests {
    use super::super::{verify, Error::*};

    const PROJECTION: &str = "
    define class Leaf as pub let int count = 20; end
    define class Branch as pub let mut Leaf item; end
    fnc select_leaf(Branch tree): Borrow<Leaf> { return tree.item; }
    fnc increment(mut Branch tree): void { set tree.item.count <- tree.item.count + 1; }
    fnc sum(Leaf a, borrow! Leaf b): int { return a.count + b.count; }
    pub fnc main(): int {
        val left = new Branch(new Leaf());
        val right = new Branch(new Leaf());
        val x = select_leaf(left);
        val y = select_leaf(borrow! right);
        val n = sum(x, borrow! x);
        increment(borrow! left);
        return n + y.count;
    }";

    #[test]
    fn projected_alias_lives_through_last_use_only_on_its_root() {
        assert_eq!(verify(PROJECTION), Ok(()));
        for changed in [
            PROJECTION.replace("y.count;", "x.count;"),
            PROJECTION.replace("borrow! left", "borrow! right"),
            PROJECTION
                .replace("val n =", "val z = select_leaf(left); val n =")
                .replace("y.count;", "z.count;"),
            PROJECTION.replace("val n =", "val other = take! left; val n ="),
            PROJECTION.replace("return n + y.count;", "return sum(x, y);"),
        ] {
            assert_eq!(verify(&changed), Err(Conflict));
        }
        assert_eq!(
            verify(&PROJECTION.replace("mut Leaf", "Leaf")),
            Err(ReadonlyField)
        );
    }

    #[test]
    fn a_stored_read_alias_has_no_write_authority() {
        let source = PROJECTION.replace("val x =", "val alias = borrow! left; val x =");
        assert_eq!(verify(&source), Ok(()));
        assert_eq!(
            verify(&source.replace("borrow! left);", "borrow! alias);")),
            Err(Conflict)
        );
        assert_eq!(
            verify(&source.replace("y.count;", "alias.item.count;")),
            Err(Conflict)
        );
    }
    #[test]
    fn check_argument_order_even_if_an_owner_is_used_only_at_the_call() {
        let program = "// A caller's loan through an argument list
            define class Ticket as pub let int number; end
            fnc add(Ticket a, take! Ticket b) -> int { return a.number + b.number; }
            pub fnc main() -> int {
                let p = new Ticket(10);
                val q = new Ticket(32);
                return add(p, take! q);
            }";
        assert_eq!(verify(program), Ok(()));
        assert_eq!(
            verify(&program.replace("take! q", "take! p")),
            Err(Conflict)
        );
        assert_eq!(
            verify(&program.replace("p, take! q", "borrow! q, take! q")),
            Err(Conflict)
        );
        assert_eq!(
            verify(
                &program
                    .replace("Ticket a, take! Ticket b", "take! Ticket a, Ticket b")
                    .replace("p, take! q", "take! q, q")
            ),
            Err(Consumed)
        );
        assert_eq!(
            verify(&program.replace("take! q);", "take! q) + q.number;")),
            Err(Consumed)
        );
        assert_eq!(
            verify(&program.replace("return add", "val z = take! p; return add")),
            Err(Consumed)
        );
    }

    #[test]
    fn fresh_whole_owner_admission_and_escape() {
        let program = "
            define class Ticket as pub let int number = 42; end
            define class Holder as pub val Ticket ticket; end
            fnc fresh(): Ticket { return new Ticket(); }
            fnc container(): Holder { return new Holder(new Ticket()); }
            fnc read(Ticket t): int { return t.number; }
            pub fnc main(): int { return read(fresh()); }";
        for expression in [
            "fresh()",
            "new Ticket()",
            "borrow! fresh()",
            "borrow! new Ticket()",
        ] {
            assert_eq!(
                verify(&program.replace("read(fresh())", &format!("read({expression})"))),
                Ok(()),
                "{expression}"
            );
        }
        assert_eq!(
            verify(&program.replace("read(fresh())", "read(container().ticket)")),
            Err(Ambiguous)
        );
        assert_eq!(
            verify(&program.replace(
                "return read(fresh());",
                "val t = new Ticket(); return read(take! t);"
            )),
            Err(Conflict)
        );
        let consumes = program.replace("fnc read(Ticket t)", "fnc read(take! Ticket t)");
        assert_eq!(verify(&consumes), Err(Conflict));
        let escape = program
            .replace(
                "fnc read(Ticket t): int { return t.number; }",
                "fnc read(Holder h): Borrow<Ticket> { return h.ticket; }",
            )
            .replace(
                "return read(fresh());",
                "val v = read(container()); return v.number;",
            );
        assert_eq!(verify(&escape), Err(Escape));
    }

    #[test]
    fn ordered_named_static_calls_keep_earlier_loans_until_delivery() {
        let program = "
            define class Counter as pub let int count=0; end
            fnc step(mut Counter counter, int digit): int {
                set counter.count <- counter.count*10+digit;
                return counter.count;
            }
            fnc combine(int first, int second): int { return first*2+second; }
            fnc inspect(Counter owner, int value): int { return owner.count+value; }
            fnc change(mut Counter owner, int value): int {
                set owner.count <- value;
                return owner.count;
            }
            fnc both(mut Counter a, mut Counter b): int { return a.count+b.count; }
            pub fnc main(): int {
                val c = new Counter();
                return combine(second:step(borrow! c,2), first=step(borrow! c,0));
            }";
        assert_eq!(verify(program), Ok(()));
        assert_eq!(
            verify(&program.replace("val c", "let c")),
            Err(ReadonlyField)
        );
        assert_eq!(verify(&program.replace("val c", "let mut c")), Ok(()));
        assert_eq!(verify(&program.replace("val c", "val mut c")), Ok(()));
        let call = "combine(second:step(borrow! c,2), first=step(borrow! c,0))";
        for (replacement, expected) in [
            ("inspect(value:step(borrow! c,2),owner:c)", Ok(())),
            ("inspect(owner:c,value:step(borrow! c,2))", Err(Conflict)),
            ("change(value:c.count,owner:borrow! c)", Ok(())),
            ("change(owner:borrow! c,value:c.count)", Err(Conflict)),
            ("both(b:borrow! c,a:borrow! c)", Err(Conflict)),
            ("combine(2,second:40)", Ok(())),
            ("combine(second:2,first:40)", Ok(())),
            ("combine(first:2,first:40)", Err(Unsupported)),
            ("combine(second:2,40)", Err(Unsupported)),
            ("combine(2,first:40)", Err(Unsupported)),
            ("combine(unknown:2,second:40)", Err(Unsupported)),
            ("combine(first:2)", Err(Unsupported)),
        ] {
            assert_eq!(
                verify(&program.replace(call, replacement)),
                expected,
                "{replacement}"
            );
        }
        let moved = "define class Item as pub val int value; end
            fnc inspect(Item first,take! Item second):int { return first.value+second.value; }
            pub fnc main():int { val a=new Item(21); val b=new Item(21); return inspect(second:take! b,first:a); }";
        assert_eq!(verify(moved), Ok(()));
        assert_eq!(
            verify(&moved.replace("take! b,first:a", "take! a,first:a")),
            Err(Consumed)
        );
        assert_eq!(
            verify(&moved.replace("second:take! b,first:a", "first:a,second:take! a")),
            Err(Conflict)
        );
    }

    #[test]
    fn constructor_order_and_terminal_unwind_are_checked_without_assuming_catch_edges() {
        let program = "
            define class Leaf as pub let int number = 20; end
            define class Data as pub val int tag; pub let mut Leaf leaf; end
            fnc read(Data d):int { return d.tag+d.leaf.number; }
            fnc change(mut Data d):int { set d.leaf.number <- 21; return d.tag; }
            pub fnc main():int {
                val data = new Data(22,new Leaf());
                return read(data);
            }";
        assert_eq!(verify(program), Ok(()));
        assert_eq!(
            verify(&program.replace("22,new Leaf()", "new Leaf(),22")),
            Err(Unsupported)
        );
        assert_eq!(
            verify(&program.replace("let mut Leaf", "let Leaf")),
            Err(ReadonlyField)
        );
        assert_eq!(
            verify(&program.replace("d.leaf.number <- 21", "d.tag <- 21")),
            Err(ReadonlyField)
        );
        assert_eq!(
            verify(&program.replace(
                "return read(data);",
                "try { return read(data); } catch(e) { return 42; }"
            )),
            Err(Unsupported)
        );

        let mut life = super::Lifetimes::new();
        life.own(1).unwrap();
        life.own(2).unwrap();
        life.borrow_implicit(1, 1, super::BorrowKind::Shared)
            .unwrap();
        assert!(life
            .verify_terminal_cleanup([1].into_iter(), [2, 1].into_iter())
            .is_ok());
        assert!(life
            .verify_terminal_cleanup([1].into_iter(), [1, 2].into_iter())
            .is_err());
        assert!(life
            .verify_terminal_cleanup([1].into_iter(), [2].into_iter())
            .is_err());
        assert!(life
            .verify_terminal_cleanup(std::iter::empty(), [2, 1].into_iter())
            .is_err());
        assert!(life
            .verify_terminal_cleanup([1].into_iter(), [2, 2, 1].into_iter())
            .is_err());
        // The failure check did not consume the ordinary-path loan or owner.
        assert!(life
            .check_loan_access(1, 1, super::BorrowKind::Shared)
            .is_ok());
        life.end_borrow(1).unwrap();
        life.drop_owner(1).unwrap();
        life.drop_owner(2).unwrap();
    }

    #[test]
    fn writable_formal_requires_a_named_exclusive_loan() {
        for (actual, error) in [
            ("left", MissingLoan),
            ("mut left", BareMut),
            ("undeclared", Unsupported),
            ("borrow! x", Unsupported),
            ("borrow!left", Unsupported),
            ("borrow! left.item", Unsupported),
        ] {
            assert_eq!(
                verify(&PROJECTION.replace("borrow! left", actual)),
                Err(error)
            );
        }
    }
    #[test]
    fn returning_a_plain_or_explicit_read_never_grants_ownership() {
        for formal in ["Leaf", "borrow! Leaf"] {
            for returned in ["x", "take! x"] {
                let f = format!("fnc leak({formal} x): Leaf {{ return {returned}; }}");
                let source = PROJECTION.replace("pub fnc main", &format!("{f} pub fnc main"));
                assert_eq!(verify(&source), Err(Conflict));
                assert_eq!(
                    verify(&source.replace(
                        &f,
                        &f.replace(&format!("return {returned}"), "return new Leaf()")
                    )),
                    Err(Unsupported)
                );
            }
        }
    }

    #[test]
    fn partial_matches_never_establish_a_source_pass() {
        for (before, after) in [
            ("new Branch(new Leaf())", "new Branch()"),
            ("tree.item;", "tree.secret;"),
            ("val n =", "val return ="),
            ("sum(x, borrow! x)", "sum(x, unknown)"),
            ("return n + y.count;", "return y;"),
            (
                "return n + y.count;",
                "return n + y.count; if true do increment(borrow! right); fi",
            ),
            ("val x =", "val x = await"),
            ("new Leaf()", "new Leaf(1)"),
            ("val n =", "val alias = borrow! x; val n ="),
        ] {
            assert_eq!(
                verify(&PROJECTION.replace(before, after)),
                Err(Unsupported),
                "{after}"
            );
        }
    }
}
