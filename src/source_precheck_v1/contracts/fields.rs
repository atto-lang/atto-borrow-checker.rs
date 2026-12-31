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
    Bool,
    Owned(&'a str),
}
struct Formal<'a> {
    name: &'a str,
    ty: &'a str,
    mode: Mode,
    region: Option<&'a str>,
}
struct Function<'a> {
    params: Vec<Formal<'a>>,
    output: Output<'a>,
    generic: Option<&'a str>,
    returned: Vec<usize>,
}
#[derive(Default)]
struct Functions<'a> {
    top: BTreeMap<&'a str, Function<'a>>,
    methods: BTreeMap<(&'a str, &'a str), Function<'a>>,
}
impl<'a> Functions<'a> {
    fn get(&self, name: &str) -> Option<&Function<'a>> {
        self.top.get(name)
    }
    fn contains_key(&self, name: &str) -> bool {
        self.top.contains_key(name)
    }
}

type RawMethod<'a> = (&'a str, &'a str, &'a [super::Token]);

#[derive(Clone, Copy)]
enum Local<'a> {
    Owned(&'a str, OwnerId, bool),
    View(&'a str, OwnerId, LoanId),
    Incoming(&'a str, OwnerId, LoanId, BorrowKind),
    Int,
    Bool,
}
struct ViewResult<'a> {
    ty: &'a str,
    loans: Vec<(OwnerId, LoanId)>,
    named: bool,
}
impl<'a> ViewResult<'a> {
    fn stored(self, trace: &mut Trace) -> Check<Local<'a>> {
        let &(owner, loan) = self.loans.first().ok_or(Origin)?;
        if self.loans.iter().any(|(candidate, _)| *candidate != owner) {
            return Err(Escape);
        }
        if self.named {
            trace.named_results.entry(owner).or_default().insert(loan);
        }
        Ok(Local::View(self.ty, owner, loan))
    }
    fn read(self, trace: &mut Trace) {
        for (owner, loan) in self.loans {
            trace
                .events
                .push(Event::Use(owner, loan, BorrowKind::Shared));
        }
    }
}
struct CallTarget<'a, 'b> {
    function: &'b Function<'a>,
    receiver: Option<Local<'a>>,
    prefix: usize,
}
fn resolve_call<'a, 'b>(
    input: &Input<'a>,
    locals: &BTreeMap<&'a str, Local<'a>>,
    functions: &'b Functions<'a>,
) -> Option<CallTarget<'a, 'b>> {
    let name = input.0.first()?.word()?;
    if input.0.get(1)?.mark('(') {
        return Some(CallTarget {
            function: functions.get(name)?,
            receiver: None,
            prefix: 1,
        });
    }
    let [_, dot, member, open, ..] = input.0 else {
        return None;
    };
    if !dot.mark('.') || !open.mark('(') {
        return None;
    }
    let receiver = *locals.get(name)?;
    let ty = match receiver {
        Local::Owned(ty, ..) | Local::View(ty, ..) | Local::Incoming(ty, ..) => ty,
        _ => return None,
    };
    let function = functions.methods.get(&(ty, member.word()?))?;
    Some(CallTarget {
        function,
        receiver: Some(receiver),
        prefix: 3,
    })
}

#[derive(Clone)]
enum Event {
    Own(OwnerId),
    External(OwnerId),
    Lend(OwnerId, LoanId, BorrowKind),
    Reborrow(OwnerId, LoanId, LoanId, BorrowKind),
    Use(OwnerId, LoanId, BorrowKind),
    Move(OwnerId),
    Drop(OwnerId),
    Unwind,
}

#[derive(Default, Clone)]
struct Trace {
    events: Vec<Event>,
    owners: OwnerId,
    loans: LoanId,
    named_results: BTreeMap<OwnerId, BTreeSet<LoanId>>,
}
impl Trace {
    fn own(&mut self) -> OwnerId {
        self.owners += 1;
        self.events.push(Event::Own(self.owners));
        self.owners
    }
    fn external(&mut self) -> OwnerId {
        self.owners += 1;
        self.events.push(Event::External(self.owners));
        self.owners
    }
    fn lend(&mut self, owner: OwnerId, kind: BorrowKind) -> LoanId {
        self.loans += 1;
        self.events.push(Event::Lend(owner, self.loans, kind));
        self.loans
    }
    fn reborrow(&mut self, owner: OwnerId, parent: LoanId, kind: BorrowKind) -> LoanId {
        self.loans += 1;
        self.events
            .push(Event::Reborrow(owner, parent, self.loans, kind));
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
        let mut external = BTreeSet::new();
        let mut live_loans = BTreeSet::new();
        if self.owners == 0 || self.owners > 256 || self.loans > 512 || events.len() > 8192 {
            return Err(Unsupported);
        }
        let mut life = Lifetimes::new();
        let mut last = BTreeMap::new();
        for (point, event) in events.iter().enumerate() {
            if let Event::Lend(_, loan, _)
            | Event::Reborrow(_, _, loan, _)
            | Event::Use(_, loan, _) = *event
            {
                last.insert(loan, point);
            }
        }
        for (point, event) in events.iter().enumerate() {
            let root = match *event {
                Event::Own(id)
                | Event::External(id)
                | Event::Lend(id, _, _)
                | Event::Reborrow(id, _, _, _)
                | Event::Use(id, _, _)
                | Event::Move(id)
                | Event::Drop(id) => id,
                Event::Unwind => {
                    life.verify_terminal_cleanup(
                        live_loans.iter().rev().copied(),
                        owned.iter().rev().copied(),
                        &external,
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
                Event::External(owner) => {
                    life.own(owner).map_err(|_| Unsupported)?;
                    external.insert(owner);
                    continue;
                }
                Event::Move(owner) | Event::Drop(owner) => {
                    if external.contains(&owner) {
                        return Err(Conflict);
                    }
                    life.drop_owner(owner).map_err(|error| match error {
                        crate::lifetime_v1::Error::CannotDropBorrowedOwner => {
                            if self.named_results.get(&owner).is_some_and(|loans| {
                                loans.iter().any(|loan| live_loans.contains(loan))
                            }) {
                                Escape
                            } else {
                                Conflict
                            }
                        }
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
                Event::Reborrow(_, parent, loan, kind) => {
                    life.reborrow(parent, loan, kind)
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
        if !live_loans.is_empty() {
            return Err(Unsupported);
        }
        life.verify_terminal_cleanup(std::iter::empty(), owned.into_iter().rev(), &external)
            .map_err(|_| Unsupported)?;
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
fn layouts<'a>(input: &mut Input<'a>) -> Check<(Layouts<'a>, Vec<RawMethod<'a>>)> {
    let mut layouts = Layouts::new();
    let mut methods = Vec::new();
    while input.eat("define") {
        input.need("class")?;
        let class = identifier(input.id()?)?;
        if layouts.contains_key(class) || layouts.len() >= 64 {
            return Err(Unsupported);
        }
        input.need("as")?;
        let mut fields = Vec::new();
        let mut names = BTreeSet::new();
        let method_start = methods.len();
        while input.eat("pub") {
            let rebind = input.eat("let");
            if !rebind && !input.eat("val") {
                let name = identifier(input.id()?)?;
                if !names.insert(name) || methods.len() >= 64 {
                    return Err(Unsupported);
                }
                let start = input.0;
                let mut depth = 0usize;
                let mut opened = false;
                let mut length = 0usize;
                for token in start {
                    length += 1;
                    if token.mark('{') {
                        opened = true;
                        depth += 1;
                        if depth >= 48 {
                            return Err(Unsupported);
                        }
                    } else if token.mark('}') {
                        if !opened {
                            return Err(Unsupported);
                        }
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    } else if !opened && token.word() == Some("end") {
                        return Err(Unsupported);
                    }
                }
                if !opened || depth != 0 {
                    return Err(Unsupported);
                }
                methods.push((class, name, &start[..length]));
                input.0 = &start[length..];
                continue;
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
                if ty == "int" {
                    input.number()?;
                } else if constructor(input, &layouts, 0)? != ty {
                    return Err(Unsupported);
                }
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
        if fields.is_empty() && methods.len() == method_start {
            return Err(Unsupported);
        }
        layouts.insert(class, fields);
    }
    Ok((layouts, methods))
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum ScalarType {
    Int,
    Bool,
}

fn scalar<'a>(
    input: &mut Input<'a>,
    layouts: &Layouts<'a>,
    locals: &BTreeMap<&'a str, Local<'a>>,
    functions: &Functions<'a>,
    trace: &mut Trace,
    depth: u8,
) -> Check<()> {
    if expression(input, layouts, locals, functions, trace, 0, depth)? != ScalarType::Int {
        return Err(Unsupported);
    }
    Ok(())
}

fn atom<'a>(
    input: &mut Input<'a>,
    layouts: &Layouts<'a>,
    locals: &BTreeMap<&'a str, Local<'a>>,
    functions: &Functions<'a>,
    trace: &mut Trace,
    depth: u8,
) -> Check<ScalarType> {
    if depth >= 48 {
        return Err(Unsupported);
    }
    if input.eat("(") {
        let ty = expression(input, layouts, locals, functions, trace, 0, depth + 1)?;
        input.need(")")?;
        return Ok(ty);
    }
    if input.eat("!") || input.eat("not") {
        if atom(input, layouts, locals, functions, trace, depth + 1)? != ScalarType::Bool {
            return Err(Unsupported);
        }
        return Ok(ScalarType::Bool);
    }
    if input.eat("true") || input.eat("false") {
        return Ok(ScalarType::Bool);
    }
    if integer(input) {
        input.number()?;
        return Ok(ScalarType::Int);
    }
    if let Some(target) = resolve_call(input, locals, functions) {
        let output = target.function.output;
        if !matches!(output, Output::Scalar | Output::Bool | Output::View(_)) {
            return Err(Unsupported);
        }
        let value = call(input, layouts, locals, functions, target, trace, depth + 1)?;
        if let Some(view) = value {
            if !input.0.first().is_some_and(|token| token.mark('.')) {
                return Err(Escape);
            }
            if path(input, layouts, view.ty, false)? != "int" {
                return Err(Unsupported);
            }
            view.read(trace);
        }
        return Ok(if output == Output::Bool {
            ScalarType::Bool
        } else {
            ScalarType::Int
        });
    }
    let local = locals.get(input.id()?).ok_or(Unsupported)?;
    let ty = match *local {
        Local::Int => "int",
        Local::Bool => "bool",
        Local::Owned(ty, id, _) => {
            trace.inspect(id);
            ty
        }
        Local::View(ty, owner, id) => {
            trace.events.push(Event::Use(owner, id, BorrowKind::Shared));
            ty
        }
        Local::Incoming(ty, owner, parent, _) => {
            let loan = trace.reborrow(owner, parent, BorrowKind::Shared);
            trace
                .events
                .push(Event::Use(owner, loan, BorrowKind::Shared));
            ty
        }
    };
    match path(input, layouts, ty, false)? {
        "int" => Ok(ScalarType::Int),
        "bool" => Ok(ScalarType::Bool),
        _ => Err(Unsupported),
    }
}

fn expression<'a>(
    input: &mut Input<'a>,
    layouts: &Layouts<'a>,
    locals: &BTreeMap<&'a str, Local<'a>>,
    functions: &Functions<'a>,
    trace: &mut Trace,
    minimum: u8,
    depth: u8,
) -> Check<ScalarType> {
    if depth >= 48 {
        return Err(Unsupported);
    }
    let mut ty = atom(input, layouts, locals, functions, trace, depth)?;
    while let Some(token) = input.0.first() {
        let (level, width, operand, result) = match &token.kind {
            TokenKind::Mark('|') if input.adjacent('|', '|') => {
                (1, 2, Some(ScalarType::Bool), ScalarType::Bool)
            }
            TokenKind::Mark('&') if input.adjacent('&', '&') => {
                (2, 2, Some(ScalarType::Bool), ScalarType::Bool)
            }
            TokenKind::Word(op) if op == "eq" || op == "neq" => (3, 1, None, ScalarType::Bool),
            TokenKind::Mark(op @ ('=' | '!')) if input.adjacent(*op, '=') => {
                (3, 2, None, ScalarType::Bool)
            }
            TokenKind::Mark(op @ ('<' | '>')) => (
                4,
                if input.adjacent(*op, '=') { 2 } else { 1 },
                Some(ScalarType::Int),
                ScalarType::Bool,
            ),
            TokenKind::Mark('+' | '-') => (5, 1, Some(ScalarType::Int), ScalarType::Int),
            TokenKind::Mark('*' | '/') => (6, 1, Some(ScalarType::Int), ScalarType::Int),
            _ => break,
        };
        if level < minimum {
            break;
        }
        input.0 = &input.0[width..];
        let start = trace.events.len();
        let rhs = expression(
            input,
            layouts,
            locals,
            functions,
            trace,
            level + 1,
            depth + 1,
        )?;
        if ty != rhs || operand.is_some_and(|expected| ty != expected) {
            return Err(Unsupported);
        }
        if level <= 2
            && trace.events[start..].iter().any(|event| {
                matches!(
                    event,
                    Event::Own(_)
                        | Event::Move(_)
                        | Event::Drop(_)
                        | Event::Lend(_, _, BorrowKind::Mutable)
                        | Event::Reborrow(_, _, _, BorrowKind::Mutable)
                        | Event::Use(_, _, BorrowKind::Mutable)
                )
            })
        {
            // Short circuit may skip the right operand. The bounded linear
            // expression trace can only prove read-only RHS effects.
            return Err(Unsupported);
        }
        trace.events.push(Event::Unwind);
        ty = result;
    }
    Ok(ty)
}

fn lifetime_binders<'a>(input: &mut Input<'a>) -> Check<(Option<&'a str>, BTreeSet<&'a str>)> {
    let mut regions = BTreeSet::new();
    let mut generic = None;
    if !input.eat("<") {
        return Ok((generic, regions));
    }
    if !matches!(
        input.0.first().and_then(super::Token::word),
        Some("lt" | "lifetime")
    ) {
        let name = identifier(input.id()?)?;
        generic = Some(name);
        input.need(",")?;
    }
    loop {
        let keyword = input.0.first().and_then(super::Token::word).ok_or(Binder)?;
        if !matches!(keyword, "lt" | "lifetime") {
            return Err(Binder);
        }
        input.bang(keyword).map_err(|_| Binder)?;
        let region = input.id().map_err(|_| Binder)?;
        if matches!(region, "lt" | "lifetime" | "static")
            || generic == Some(region)
            || regions.len() >= 64
            || !regions.insert(region)
        {
            return Err(Binder);
        }
        if input.eat(">") {
            break;
        }
        input.need(",")?;
    }
    Ok((generic, regions))
}

fn lifetime_type<'a>(
    input: &mut Input<'a>,
    regions: &BTreeSet<&str>,
    generic: Option<&str>,
) -> Check<(&'a str, &'a str)> {
    input.need("<")?;
    let ty = input.id()?;
    input.need(",").map_err(|_| Binder)?;
    input
        .need("lt")
        .map_err(|_| if generic.is_some() { Syntax } else { Binder })?;
    input.need("=").map_err(|_| Binder)?;
    let region = input.id().map_err(|_| Binder)?;
    if !regions.contains(region) {
        return Err(Binder);
    }
    input.need(">")?;
    Ok((ty, region))
}

fn direct_origin(input: &mut Input<'_>, params: &[Formal<'_>], ty: &str) -> Check<usize> {
    input.need("return")?;
    let root = input.id().map_err(|_| Origin)?;
    let index = params
        .iter()
        .position(|formal| formal.name == root && formal.ty == ty && formal.mode == Mode::Read)
        .ok_or(Origin)?;
    input.need(";").map_err(|_| Origin)?;
    Ok(index)
}

fn check_named_origins(
    params: &[Formal<'_>],
    regions: &BTreeSet<&str>,
    result: &str,
    origins: &[usize],
) -> Check<()> {
    let region_id = |name: &str| -> Check<u16> {
        regions
            .iter()
            .position(|region| *region == name)
            .map(|id| id as u16)
            .ok_or(Binder)
    };
    let mut slots = Vec::new();
    let mut inputs = Vec::new();
    for (slot, formal) in params.iter().enumerate() {
        if matches!(formal.mode, Mode::Read | Mode::Write) {
            slots.push(slot);
            inputs.push(BorrowedFormal {
                lifetime: formal.region.map(region_id).transpose()?,
                mutable: formal.mode == Mode::Write,
            });
        }
    }
    let output = BorrowedFormal {
        lifetime: Some(region_id(result)?),
        mutable: false,
    };
    let concrete = origins
        .iter()
        .map(|slot| slots.iter().position(|candidate| candidate == slot))
        .collect::<Vec<_>>();
    resolve_return_contract(regions.len() as u16, &inputs, output)
        .map_err(|_| Origin)?
        .check_origins(&concrete)
        .map_err(|_| Origin)
}

fn function<'a>(
    input: &mut Input<'a>,
    layouts: &Layouts<'a>,
    functions: &Functions<'a>,
    receiver: Option<&'a str>,
) -> Check<Function<'a>> {
    let (generic, regions) = lifetime_binders(input)?;
    if receiver.is_some() && (!regions.is_empty() || generic.is_some()) {
        return Err(Unsupported);
    }
    input.need("(")?;
    let mut params = Vec::new();
    let mut bindings = BTreeMap::new();
    let mut trace = Trace::default();
    let mut incoming = Vec::new();
    if let Some(ty) = receiver {
        let owner = trace.external();
        let loan = trace.lend(owner, BorrowKind::Shared);
        incoming.push((owner, loan, BorrowKind::Shared));
        bindings.insert("self", Local::Incoming(ty, owner, loan, BorrowKind::Shared));
        params.push(Formal {
            name: "self",
            ty,
            mode: Mode::Read,
            region: None,
        });
    }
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
            let (ty, region) = if input.eat("Borrow") {
                if marker == Some("borrow") || mode != Mode::Read || regions.is_empty() {
                    return Err(Binder);
                }
                let (ty, region) = lifetime_type(input, &regions, generic)?;
                (ty, Some(region))
            } else {
                (input.id()?, None)
            };
            let (mode, local) =
                if matches!(ty, "int" | "bool") && marker != Some("borrow") && mode == Mode::Read {
                    (
                        Mode::Value,
                        if ty == "int" { Local::Int } else { Local::Bool },
                    )
                } else if layouts.contains_key(ty) || generic == Some(ty) {
                    let local = if mode == Mode::Take {
                        Local::Owned(ty, trace.own(), true)
                    } else {
                        let owner = trace.external();
                        let kind = if mode == Mode::Write {
                            BorrowKind::Mutable
                        } else {
                            BorrowKind::Shared
                        };
                        let loan = trace.lend(owner, kind);
                        incoming.push((owner, loan, kind));
                        Local::Incoming(ty, owner, loan, kind)
                    };
                    (mode, local)
                } else {
                    return Err(Unsupported);
                };
            let name = identifier(input.id()?)?;
            if bindings.insert(name, local).is_some() || params.len() >= 64 {
                return Err(Unsupported);
            }
            if generic == Some(ty) && region.is_none() {
                return Err(Unsupported);
            }
            params.push(Formal {
                name,
                ty,
                mode,
                region,
            });
            if input.eat(")") {
                break;
            }
            input.need(",")?;
        }
    }
    annotation(input)?;
    let (output, result_region) = if input.eat("int") {
        (Output::Scalar, None)
    } else if input.eat("bool") {
        (Output::Bool, None)
    } else if input.eat("void") {
        (Output::Write, None)
    } else if input.eat("Borrow") {
        if regions.is_empty() {
            input.need("<")?;
            let returned = input.id()?;
            if !layouts.contains_key(returned) {
                return Err(Unsupported);
            }
            input.need(">")?;
            (Output::View(returned), None)
        } else {
            let (returned, region) = lifetime_type(input, &regions, generic)?;
            if !layouts.contains_key(returned) && generic != Some(returned) {
                return Err(Unsupported);
            }
            (Output::View(returned), Some(region))
        }
    } else {
        let ty = input.id()?;
        if !layouts.contains_key(ty) {
            return Err(Unsupported);
        }
        (Output::Owned(ty), None)
    };
    if let Some(generic) = generic {
        if layouts.contains_key(generic)
            || output != Output::View(generic)
            || !params.iter().any(|formal| formal.ty == generic)
            || params
                .iter()
                .any(|formal| formal.mode != Mode::Value && formal.ty != generic)
        {
            return Err(Unsupported);
        }
    }
    input.need("{")?;
    let mut returned_origins = Vec::new();
    match output {
        Output::Scalar | Output::Bool | Output::Write => {
            loop {
                if !input.eat("set") {
                    if let Some(target) = resolve_call(input, &bindings, functions)
                        .filter(|target| target.function.output == Output::Write)
                    {
                        call(input, layouts, &bindings, functions, target, &mut trace, 0)?;
                        input.need(";")?;
                        continue;
                    }
                    break;
                }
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
                scalar(input, layouts, &bindings, functions, &mut trace, 0)?;
                input.need(";")?;
                let (owner, loan) = match bindings[name] {
                    Local::Incoming(_, owner, parent, BorrowKind::Mutable) => {
                        (owner, trace.reborrow(owner, parent, BorrowKind::Mutable))
                    }
                    Local::Owned(_, owner, true) => (owner, trace.lend(owner, BorrowKind::Mutable)),
                    _ => return Err(Conflict),
                };
                trace
                    .events
                    .push(Event::Use(owner, loan, BorrowKind::Mutable));
            }
            if matches!(output, Output::Scalar | Output::Bool) {
                input.need("return")?;
                let expected = if output == Output::Bool {
                    ScalarType::Bool
                } else {
                    ScalarType::Int
                };
                if expression(input, layouts, &bindings, functions, &mut trace, 0, 0)? != expected {
                    return Err(Unsupported);
                }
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
            if let Some(region) = result_region {
                if input.eat("if") {
                    let condition = input.id()?;
                    if !params.iter().any(|formal| {
                        formal.name == condition
                            && formal.ty == "bool"
                            && formal.mode == Mode::Value
                    }) {
                        return Err(Unsupported);
                    }
                    input.need("do")?;
                    returned_origins.push(direct_origin(input, &params, returned)?);
                    input.need("fi")?;
                }
                returned_origins.push(direct_origin(input, &params, returned)?);
                check_named_origins(&params, &regions, region, &returned_origins)?;
            } else {
                let borrowed = params
                    .iter()
                    .enumerate()
                    .filter(|(_, formal)| formal.mode == Mode::Read)
                    .collect::<Vec<_>>();
                let [(index, formal)] = borrowed.as_slice() else {
                    return Err(Origin);
                };
                if params.len() != 1 {
                    return Err(Unsupported);
                }
                input.need("return")?;
                if input.id()? != formal.name {
                    return Err(Origin);
                }
                if path(input, layouts, formal.ty, false)? != returned {
                    return Err(Origin);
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
                returned_origins.push(*index);
            }
        }
    }
    input.need("}")?;
    // Incoming loans outlive every call-local reborrow. They cannot be
    // consumed or silently upgraded by the body.
    for (owner, loan, kind) in incoming {
        trace.events.push(Event::Use(owner, loan, kind));
    }
    if trace.owners != 0 {
        trace.replay()?;
    }
    Ok(Function {
        params,
        output,
        generic,
        returned: returned_origins,
    })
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
    target: CallTarget<'a, '_>,
    trace: &mut Trace,
    depth: u8,
) -> Check<Option<ViewResult<'a>>> {
    if depth >= 48 {
        return Err(Unsupported);
    }
    let function = target.function;
    input.0 = &input.0[target.prefix..];
    let offset = usize::from(target.receiver.is_some());
    let plan = argument_plan(input, &function.params[offset..])?;
    let mut uses = Vec::new();
    let mut inferred = None;
    if let Some(receiver) = target.receiver {
        let self_formal = &function.params[0];
        let (ty, owner, loan) = match receiver {
            Local::Owned(ty, owner, _) => (ty, owner, trace.lend(owner, BorrowKind::Shared)),
            Local::View(ty, owner, loan) if function.output == Output::Scalar => (ty, owner, loan),
            Local::Incoming(ty, owner, parent, _) if function.output == Output::Scalar => {
                (ty, owner, trace.reborrow(owner, parent, BorrowKind::Shared))
            }
            _ => return Err(Unsupported),
        };
        if ty != self_formal.ty || self_formal.mode != Mode::Read {
            return Err(Unsupported);
        }
        uses.push((0, owner, loan, BorrowKind::Shared));
    }
    let mut temporaries = Vec::new();
    let mut transferred = Vec::new();
    for (slot, tokens) in plan {
        trace.events.push(Event::Unwind);
        let slot = slot + offset;
        let formal = &function.params[slot];
        let mut input = Input(tokens);
        if formal.mode == Mode::Value {
            let expected = if formal.ty == "bool" {
                ScalarType::Bool
            } else {
                ScalarType::Int
            };
            if expression(&mut input, layouts, locals, functions, trace, 0, depth + 1)? != expected
            {
                return Err(Unsupported);
            }
            if !input.0.is_empty() {
                return Err(Unsupported);
            }
            continue;
        }
        let marker = input
            .0
            .first()
            .and_then(super::Token::word)
            .filter(|word| matches!(*word, "borrow" | "take" | "mut"));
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
            Local::Owned(ty, root, _)
            | Local::View(ty, root, _)
            | Local::Incoming(ty, root, _, _) => (ty, root),
            Local::Int | Local::Bool => return Err(Unsupported),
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
        let expected = if function.generic == Some(formal.ty) {
            if !layouts.contains_key(ty) {
                return Err(Unsupported);
            }
            *inferred.get_or_insert(ty)
        } else {
            formal.ty
        };
        if ty != expected || !input.0.is_empty() {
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
                let loan = match actual {
                    Local::View(..) | Local::Incoming(_, _, _, BorrowKind::Shared) => {
                        return Err(Conflict)
                    }
                    Local::Owned(_, _, false) => return Err(ReadonlyField),
                    Local::Owned(..) => {
                        if marker != Some("borrow") {
                            return Err(MissingLoan);
                        }
                        trace.lend(owner, BorrowKind::Mutable)
                    }
                    Local::Incoming(_, _, parent, BorrowKind::Mutable) => {
                        if marker.is_some() && marker != Some("borrow") {
                            return Err(Conflict);
                        }
                        trace.reborrow(owner, parent, BorrowKind::Mutable)
                    }
                    Local::Int | Local::Bool => return Err(Unsupported),
                };
                uses.push((slot, owner, loan, BorrowKind::Mutable));
            }
            Mode::Take => {
                if marker != Some("take") {
                    return Err(Conflict);
                }
                if matches!(actual, Local::View(..) | Local::Incoming(..)) {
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
                    Local::Incoming(_, _, parent, _) if function.output == Output::Scalar => {
                        trace.reborrow(owner, parent, BorrowKind::Shared)
                    }
                    Local::Owned(..) => trace.lend(owner, BorrowKind::Shared),
                    _ => return Err(Unsupported),
                };
                uses.push((slot, owner, loan, BorrowKind::Shared));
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
    // All supplied loans protect the call before selecting a returned
    // origin. Only actual verified return candidates can survive it.
    for &(_, owner, id, kind) in &uses {
        trace.events.push(Event::Use(owner, id, kind));
    }
    match function.output {
        Output::View(ty) => {
            let ty = if function.generic == Some(ty) {
                inferred.ok_or(Unsupported)?
            } else {
                ty
            };
            let mut loans = Vec::new();
            for slot in &function.returned {
                let (_, owner, id, BorrowKind::Shared) = uses
                    .iter()
                    .find(|(actual, _, _, _)| actual == slot)
                    .ok_or(Origin)?
                else {
                    return Err(Origin);
                };
                if !loans.contains(&(*owner, *id)) {
                    loans.push((*owner, *id));
                }
            }
            if loans.is_empty() {
                return Err(Origin);
            }
            Ok(Some(ViewResult {
                ty,
                loans,
                named: function.params.iter().any(|formal| formal.region.is_some()),
            }))
        }
        Output::Scalar | Output::Bool | Output::Write => {
            for owner in temporaries.into_iter().rev() {
                trace.events.push(Event::Drop(owner));
            }
            Ok(None)
        }
        Output::Owned(_) => Err(Unsupported),
    }
}

pub(super) fn verify(input: &mut Input<'_>) -> Check<()> {
    if input.0.len() > 32768 {
        return Err(Unsupported);
    }
    let (classes, methods) = layouts(input)?;
    let mut functions = Functions::default();
    for (class, name, tokens) in methods {
        let mut body = Input(tokens);
        let checked = function(&mut body, &classes, &functions, Some(class))?;
        if !body.0.is_empty() || functions.methods.insert((class, name), checked).is_some() {
            return Err(Unsupported);
        }
    }
    while input.eat("fnc") {
        let name = identifier(input.id()?)?;
        if classes.contains_key(name) || functions.contains_key(name) {
            return Err(Unsupported);
        }
        let checked = function(input, &classes, &functions, None)?;
        functions.top.insert(name, checked);
    }
    if functions.top.is_empty() && functions.methods.is_empty() {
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
    let mut remaining_branches = 64;
    root_body(
        input,
        &classes,
        &functions,
        &mut locals,
        &mut trace,
        0,
        &mut remaining_branches,
    )?;
    input.need("}")?;
    if !input.0.is_empty() {
        return Err(Unsupported);
    }
    trace.replay()
}

fn root_body<'a>(
    input: &mut Input<'a>,
    classes: &Layouts<'a>,
    functions: &Functions<'a>,
    locals: &mut BTreeMap<&'a str, Local<'a>>,
    trace: &mut Trace,
    depth: u8,
    remaining_branches: &mut u8,
) -> Check<()> {
    if depth >= 32 {
        return Err(Unsupported);
    }
    while !input.eat("return") {
        if input.eat("if") {
            *remaining_branches = remaining_branches.checked_sub(1).ok_or(Unsupported)?;
            if expression(input, classes, locals, functions, trace, 0, 0)? != ScalarType::Bool {
                return Err(Unsupported);
            }
            input.need("do")?;
            let mut branch_locals = locals.clone();
            let mut branch_trace = trace.clone();
            root_body(
                input,
                classes,
                functions,
                &mut branch_locals,
                &mut branch_trace,
                depth + 1,
                remaining_branches,
            )?;
            input.need("fi")?;
            branch_trace.replay()?;
            continue;
        }
        if input.eat("set") {
            let target = *locals.get(input.id()?).ok_or(Unsupported)?;
            let Local::Owned(ty, owner, writable) = target else {
                return Err(Conflict);
            };
            if !writable {
                return Err(ReadonlyField);
            }
            if !input.0.first().is_some_and(|token| token.mark('.'))
                || path(input, classes, ty, true)? != "int"
                || !input.adjacent('<', '-')
            {
                return Err(Unsupported);
            }
            input.need("<")?;
            input.need("-")?;
            scalar(input, classes, locals, functions, trace, 0)?;
            input.need(";")?;
            let loan = trace.lend(owner, BorrowKind::Mutable);
            trace
                .events
                .push(Event::Use(owner, loan, BorrowKind::Mutable));
            continue;
        }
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
            let declared = classes.contains_key(first) || matches!(first, "int" | "bool");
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
                let ty = constructor(input, classes, 0)?;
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
            } else if let Some(target) = resolve_call(input, locals, functions)
                .filter(|target| matches!(target.function.output, Output::View(_)))
            {
                let view = call(input, classes, locals, functions, target, trace, 0)?
                    .ok_or(Unsupported)?;
                if input.0.first().is_some_and(|token| token.mark('.')) {
                    if path(input, classes, view.ty, false)? != "int" {
                        return Err(Unsupported);
                    }
                    view.read(trace);
                    (Local::Int, "int")
                } else {
                    let ty = view.ty;
                    (view.stored(trace)?, ty)
                }
            } else {
                match expression(input, classes, locals, functions, trace, 0, 0)? {
                    ScalarType::Int => (Local::Int, "int"),
                    ScalarType::Bool => (Local::Bool, "bool"),
                }
            };
            if declared && (first != ty || matches!(value, Local::View(..))) {
                return Err(Unsupported);
            }
            locals.insert(name, value);
        } else {
            let target = resolve_call(input, locals, functions).ok_or(Unsupported)?;
            if target.function.output != Output::Write {
                return Err(Unsupported);
            }
            call(input, classes, locals, functions, target, trace, 0)?;
        }
        input.need(";")?;
    }
    scalar(input, classes, locals, functions, trace, 0)?;
    input.need(";")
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
    fn formal_forwarding_uses_the_incoming_right_and_external_root() {
        let source = "
            define class Data as pub let int x = 20; pub let int y = 22; end
            fnc read(Data data): int { return data.x+data.y; }
            fnc forward(borrow! Data data): int { return read(data); }
            pub fnc main(): int { let data = new Data(); return forward(borrow! data); }";
        assert_eq!(verify(source), Ok(()));
        assert_eq!(
            verify(&source.replace("read(data)", "read(borrow! data)")),
            Ok(())
        );
        let two = source
            .replace("read(Data data)", "read(Data data, Data second)")
            .replace("data.x+data.y", "data.x+second.y")
            .replace("read(data)", "read(data,data)");
        assert_eq!(verify(&two), Ok(()));
        assert_eq!(
            verify(
                &source
                    .replace("read(Data data)", "read(mut Data data)")
                    .replace("read(data)", "read(borrow! data)")
            ),
            Err(Conflict)
        );
        let exclusive = "
            define class Data as pub let int x=0; end
            fnc write(mut Data data):void { set data.x <- 42; }
            fnc relay(mut Data data):void { write(data); }
            pub fnc main():int { val data=new Data(); relay(borrow! data); return data.x; }";
        assert_eq!(verify(exclusive), Ok(()));
        assert_eq!(
            verify(&exclusive.replace("relay(mut Data", "relay(Data")),
            Err(Conflict)
        );
        let overlap = "
            define class Data as pub let int x=21; end
            fnc sum(Data a,mut Data b):int { return a.x+b.x; }
            fnc relay(mut Data data):int { return sum(data,borrow! data); }
            pub fnc main():int { val d=new Data(); return relay(borrow! d); }";
        assert_eq!(verify(overlap), Err(Conflict));
        let transfer = source
            .replace("read(Data data)", "read(take! Data data)")
            .replace("read(data)", "read(take! data)");
        assert_eq!(verify(&transfer), Err(Conflict));

        let mut life = super::Lifetimes::new();
        life.own(1).unwrap();
        life.own(2).unwrap();
        life.borrow_implicit(1, 1, super::BorrowKind::Shared)
            .unwrap();
        let retained = super::BTreeSet::from([1]);
        assert!(life
            .verify_terminal_cleanup([1].into_iter(), [2].into_iter(), &retained)
            .is_ok());
        assert!(life
            .verify_terminal_cleanup([1].into_iter(), [2, 1].into_iter(), &retained)
            .is_err());
        let mut trace = super::Trace::default();
        let caller = trace.external();
        trace.events.push(super::Event::Move(caller));
        assert_eq!(trace.replay(), Err(Conflict));
    }

    #[test]
    fn method_self_and_default_field_result_keep_the_original_referent() {
        let source = "
            define class Child as pub let int value = 21; end
            define class Parent as
                pub let mut Child child = new Child();
                pub get_child(): Borrow<Child> { return self.child; }
                pub twice(Child item): int { return item.value+item.value; }
            end
            pub fnc main(): int {
                val p=new Parent();
                val view=p.get_child();
                return p.twice(view);
            }";
        assert_eq!(verify(source), Ok(()));
        assert_eq!(
            verify(&source.replace(
                "return p.twice(view);",
                "set p.child.value <- 22; return view.value+view.value;"
            )),
            Err(Conflict)
        );
        assert_eq!(
            verify(&source.replace(
                "return p.twice(view);",
                "val n=view.value; set p.child.value <- 22; return n+p.child.value;"
            )),
            Ok(())
        );
        assert_eq!(
            verify(&source.replace("new Child();", "new Child(5);")),
            Err(Unsupported)
        );
        assert_eq!(
            verify(&source.replace("return self.child;", "return unknown.child;")),
            Err(Origin)
        );
        let conflict = "
            define class Data as
                pub let int x=21;
                pub sum(mut Data other):int { return self.x+other.x; }
            end
            pub fnc main():int { val d=new Data(); return d.sum(borrow! d); }";
        assert_eq!(verify(conflict), Err(Conflict));
    }

    #[test]
    fn generic_return_candidates_are_checked_per_nominal_type_and_region() {
        let source = "
            define class First as pub let int value=21; end
            define class Second as pub let int value=21; end
            fnc identity<T, lifetime! a>(Borrow<T,lt=a> x):Borrow<T,lt=a> { return x; }
            fnc choose<T, lt! a, lt! b>(bool flag,Borrow<T,lt=a> x,Borrow<T,lt=b> y):Borrow<T,lt=a> {
                if flag do return x; fi return x;
            }
            pub fnc main():int {
                val x=new First(); val y=new First(); val z=new Second();
                val other=identity(z);
                val view=choose(true,x,y);
                set y.value <- 22;
                return view.value+other.value;
            }";
        assert_eq!(verify(source), Ok(()));
        assert_eq!(
            verify(&source.replace("set y.value", "set x.value")),
            Err(Conflict)
        );
        assert_eq!(
            verify(&source.replace("set y.value <- 22;", "val m=take! x;")),
            Err(Escape)
        );
        assert_eq!(
            verify(&source.replace("choose(true,x,y)", "choose(true,x,z)")),
            Err(Unsupported)
        );
        assert_eq!(
            verify(&source.replace("fi return x;", "fi return y;")),
            Err(Origin)
        );
        let ambiguous = source
            .replace("lt=b", "lt=a")
            .replace("fi return x;", "fi return y;");
        assert_eq!(verify(&ambiguous), Err(Escape));
        let immediate = ambiguous
            .replace(
                "val view=choose(true,x,y);",
                "val n=choose(true,x,y).value;",
            )
            .replace("return view.value+other.value;", "return n+other.value;");
        assert_eq!(verify(&immediate), Ok(()));
        let same_root = ambiguous.replace("choose(true,x,y)", "choose(true,x,x)");
        assert_eq!(verify(&same_root), Ok(()));
        assert_eq!(
            verify(&source.replace("Borrow<T,lt=a> x", "Borrow<T,lt=missing> x")),
            Err(Binder)
        );
        assert_eq!(
            verify(&source.replace("T, lifetime! a", "T, lifetime! a, lt! a")),
            Err(Binder)
        );
    }

    #[test]
    fn branch_return_uses_the_actual_move_state_without_reviving_transfers() {
        let source = "
            define class Row as pub let int value=42; end
            fnc keep(Row row,bool matched_only):bool { return !matched_only || row.value > 0; }
            fnc encode(take! Row row):int { return row.value; }
            pub fnc main():int {
                val row=new Row();
                if keep(row,true) do
                    val result=encode(take! row);
                    return result;
                fi
                return row.value;
            }";
        assert_eq!(verify(source), Ok(()));
        assert_eq!(
            verify(&source.replace("return result;", "return result+row.value;")),
            Err(Consumed)
        );
        // A skipped short-circuit operand must not silently consume anything.
        let skipped = source
            .replace(
                "!matched_only || row.value > 0",
                "!matched_only || consume(take! row) > 0",
            )
            .replace(
                "fnc keep",
                "fnc consume(take! Row row):int { return row.value; } fnc keep",
            );
        assert_eq!(verify(&skipped), Err(Conflict));
    }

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
            .verify_terminal_cleanup([1].into_iter(), [2, 1].into_iter(), &super::BTreeSet::new())
            .is_ok());
        assert!(life
            .verify_terminal_cleanup([1].into_iter(), [1, 2].into_iter(), &super::BTreeSet::new())
            .is_err());
        assert!(life
            .verify_terminal_cleanup([1].into_iter(), [2].into_iter(), &super::BTreeSet::new())
            .is_err());
        assert!(life
            .verify_terminal_cleanup(
                std::iter::empty(),
                [2, 1].into_iter(),
                &super::BTreeSet::new()
            )
            .is_err());
        assert!(life
            .verify_terminal_cleanup(
                [1].into_iter(),
                [2, 2, 1].into_iter(),
                &super::BTreeSet::new()
            )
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
