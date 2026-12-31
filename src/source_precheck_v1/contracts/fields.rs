//! Synchronous one-input projections. Resolve the returned place from
//! source, then replay caller loans through their final scalar read.
use super::{Check, Error::*, Input, TokenKind};
use crate::lifetime_v1::{resolve_return_contract, BorrowedFormal, Lifetimes};
use crate::{BorrowKind, LoanId, OwnerId};
use std::collections::BTreeMap;

struct Field<'a> {
    name: &'a str,
    ty: &'a str,
    through: bool,
    default: bool,
}
type Layouts<'a> = BTreeMap<&'a str, Field<'a>>;

#[derive(PartialEq, Eq)]
enum Mode {
    Read,
    Write,
    Take,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Output<'a> {
    Write,
    View(&'a str),
    Scalar,
}
struct Function<'a> {
    params: Vec<(&'a str, Mode)>,
    output: Output<'a>,
}
type Functions<'a> = BTreeMap<&'a str, Function<'a>>;

#[derive(Clone, Copy)]
enum Local<'a> {
    Owned(&'a str, OwnerId),
    View(&'a str, OwnerId, LoanId),
    Int,
}
enum Event {
    Lend(OwnerId, LoanId),
    Read(OwnerId, LoanId),
    Write(OwnerId, LoanId),
    Inspect(OwnerId),
    Move(OwnerId),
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
        self.owners
    }
    fn lend(&mut self, owner: OwnerId) -> LoanId {
        self.loans += 1;
        self.events.push(Event::Lend(owner, self.loans));
        self.loans
    }
    fn replay(self) -> Check<()> {
        let events = self.events;
        let count = self.owners;
        let mut moved = std::collections::BTreeSet::new();
        if events.is_empty() {
            return Err(Unsupported);
        }

        let mut life = Lifetimes::new();
        for owner in 1..=count {
            life.own(owner).map_err(|_| Unsupported)?;
        }
        let mut last = BTreeMap::new();
        for (point, event) in events.iter().enumerate() {
            if let Event::Lend(_, loan) | Event::Read(_, loan) = *event {
                last.insert(loan, point);
            }
        }
        for (point, event) in events.iter().enumerate() {
            let root = match *event {
                Event::Lend(id, _)
                | Event::Read(id, _)
                | Event::Inspect(id)
                | Event::Write(id, _)
                | Event::Move(id) => id,
            };
            if moved.contains(&root) {
                return Err(Consumed);
            }
            let id = match *event {
                Event::Inspect(_) => continue,
                Event::Move(owner) => {
                    life.drop_owner(owner).map_err(|e| match e {
                        crate::lifetime_v1::Error::CannotDropBorrowedOwner => Conflict,
                        _ => Unsupported,
                    })?;
                    moved.insert(owner);
                    continue;
                }
                Event::Lend(owner, loan) => {
                    life.borrow_implicit(owner, loan, BorrowKind::Shared)
                        .map_err(|_| Unsupported)?;
                    loan
                }
                Event::Read(owner, loan) => {
                    life.check_loan_access(owner, loan, BorrowKind::Shared)
                        .map_err(|_| Origin)?;
                    loan
                }
                Event::Write(owner, loan) => {
                    life.borrow_implicit(owner, loan, BorrowKind::Mutable)
                        .map_err(|e| match e {
                            crate::lifetime_v1::Error::Conflict => Conflict,
                            _ => Unsupported,
                        })?;
                    life.end_borrow(loan).map_err(|_| Unsupported)?;
                    continue;
                }
            };
            if last.get(&id) == Some(&point) {
                life.end_borrow(id).map_err(|_| Unsupported)?;
            }
        }
        for owner in 1..=count {
            if !moved.contains(&owner) {
                life.drop_owner(owner).map_err(|_| Unsupported)?;
            }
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

// One explicitly rebindable field per nominal layout. The permission to
// mutate its referent is separate from permission to rebind the field.
fn layouts<'a>(input: &mut Input<'a>) -> Check<Layouts<'a>> {
    let mut layouts = Layouts::new();
    while input.eat("define") {
        input.need("class")?;
        let class = input.id()?;
        if identifier(class).is_err() || layouts.contains_key(class) || layouts.len() >= 64 {
            return Err(Unsupported);
        }
        for name in ["as", "pub", "let"] {
            input.need(name)?;
        }
        let through = input.eat("mut");
        let ty = input.id()?;
        if ty != "int" && !layouts.contains_key(ty) {
            return Err(Unsupported);
        }
        let name = identifier(input.id()?)?;
        let default = input.eat("=");
        if default {
            if ty != "int" {
                return Err(Unsupported);
            }
            input.number()?;
        }
        input.need(";")?;
        input.need("end")?;
        layouts.insert(
            class,
            Field {
                name,
                ty,
                through,
                default,
            },
        );
    }
    Ok(layouts)
}

fn path<'a>(
    input: &mut Input<'a>,
    layouts: &Layouts<'a>,
    mut ty: &'a str,
    write: bool,
) -> Check<&'a str> {
    while input.eat(".") {
        let field = layouts.get(ty).ok_or(Unsupported)?;
        input.need(field.name)?;
        if write && !field.through && input.0.first().is_some_and(|t| t.mark('.')) {
            return Err(ReadonlyField);
        }
        ty = field.ty;
    }
    Ok(ty)
}

fn constructor<'a>(input: &mut Input<'a>, layouts: &Layouts<'a>) -> Check<&'a str> {
    input.need("new")?;
    let ty = input.id()?;
    let mut next = ty;
    let mut depth = 0;
    loop {
        let field = layouts.get(next).ok_or(Unsupported)?;
        input.need("(")?;
        depth += 1;
        if field.default {
            break;
        }
        if field.ty == "int" {
            input.number()?;
            break;
        }
        input.need("new")?;
        input.need(field.ty)?;
        next = field.ty;
    }
    for _ in 0..depth {
        input.need(")")?;
    }
    Ok(ty)
}

fn scalar<'a>(
    input: &mut Input<'a>,
    layouts: &Layouts<'a>,
    locals: &BTreeMap<&'a str, Local<'a>>,
    functions: &Functions<'a>,
    trace: &mut Trace,
) -> Check<()> {
    loop {
        if integer(input) {
            input.number()?;
        } else if let Some(f) = input
            .0
            .first()
            .and_then(super::Token::word)
            .and_then(|n| functions.get(n))
        {
            if f.output != Output::Scalar {
                return Err(Unsupported);
            }
            input.id()?;
            call(input, locals, f, trace)?;
        } else {
            let local = locals.get(input.id()?).ok_or(Unsupported)?;
            let ty = match *local {
                Local::Int => "int",
                Local::Owned(ty, id) => {
                    trace.events.push(Event::Inspect(id));
                    ty
                }
                Local::View(ty, owner, id) => {
                    trace.events.push(Event::Read(owner, id));
                    ty
                }
            };
            if path(input, layouts, ty, false)? != "int" {
                return Err(Unsupported);
            }
        }
        if !input.eat("+") && !input.eat("-") {
            return Ok(());
        }
    }
}

fn function<'a>(input: &mut Input<'a>, layouts: &Layouts<'a>) -> Check<Function<'a>> {
    input.need("(")?;

    let mut params = Vec::new();
    let mut bindings = BTreeMap::new();
    loop {
        let mode = match input.0.first().and_then(super::Token::word) {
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
                Mode::Read
            }
            _ => Mode::Read,
        };
        let ty = input.id()?;
        if !layouts.contains_key(ty) {
            return Err(Unsupported);
        }
        let param = identifier(input.id()?)?;
        if bindings.insert(param, Local::Owned(ty, 0)).is_some() {
            return Err(Unsupported);
        }
        params.push((ty, mode));
        if !input.eat(",") {
            break;
        }
    }
    input.need(")")?;
    annotation(input)?;
    let output = if input.eat("int") {
        if params.iter().any(|(_, m)| *m == Mode::Write) {
            return Err(Unsupported);
        }
        input.need("{")?;
        input.need("return")?;
        scalar(
            input,
            layouts,
            &bindings,
            &Functions::new(),
            &mut Trace::default(),
        )?;
        input.need(";")?;
        Output::Scalar
    } else if let [(ty, Mode::Write)] = params.as_slice() {
        let param = *bindings.keys().next().ok_or(Unsupported)?;
        input.need("void")?;
        input.need("{")?;
        input.need("set")?;
        input.need(param)?;
        if path(input, layouts, ty, true)? != "int" || !input.adjacent('<', '-') {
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
        )?;
        input.need(";")?;
        if input.eat("return") {
            input.need(";")?;
        }
        Output::Write
    } else if let [(ty, Mode::Read)] = params.as_slice() {
        let param = *bindings.keys().next().ok_or(Unsupported)?;
        if input.eat(ty) {
            // A read formal does not become an owner because the body
            // returns it, even if the body spells an explicit transfer.
            input.need("{")?;
            input.need("return")?;
            if input.0.first().and_then(super::Token::word) == Some("take") {
                input.bang("take")?;
            }
            input.need(param)?;
            input.need(";")?;
            input.need("}")?;
            return Err(Conflict);
        }
        input.need("Borrow")?;
        input.need("<")?;
        let returned = input.id()?;
        if !layouts.contains_key(returned) {
            return Err(Unsupported);
        }
        input.need(">")?;
        input.need("{")?;
        input.need("return")?;
        if input.id()? != param {
            return Err(Origin);
        }
        let field = layouts.get(*ty).ok_or(Unsupported)?;
        input.need(".")?;
        input.need(field.name)?;
        if field.ty != returned {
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

        Output::View(returned)
    } else {
        return Err(Unsupported);
    };
    input.need("}")?;
    Ok(Function { params, output })
}

// The last read of a call loan follows evaluation of *all* arguments.
// A returned alias reuses that loan, so any later read extends its lifetime.
fn call<'a>(
    input: &mut Input<'a>,
    locals: &BTreeMap<&'a str, Local<'a>>,
    function: &Function<'a>,
    trace: &mut Trace,
) -> Check<Option<Local<'a>>> {
    input.need("(")?;
    let mut reads = Vec::new();
    for (index, (expected, mode)) in function.params.iter().enumerate() {
        if index > 0 {
            input.need(",")?;
        }
        let marker = input.0.first().and_then(super::Token::word);
        match marker {
            Some("borrow" | "take") => input.bang(marker.ok_or(Unsupported)?)?,
            Some("mut") => {
                input.id()?;
            }
            _ => (),
        }
        let actual = locals.get(input.id()?).ok_or(Unsupported)?;
        let (ty, owner) = match *actual {
            Local::Owned(ty, root) | Local::View(ty, root, _) => (ty, root),
            Local::Int => return Err(Unsupported),
        };
        if ty != *expected || !input.0.first().is_some_and(|t| t.mark(')') || t.mark(',')) {
            return Err(Unsupported);
        }
        if marker == Some("mut") {
            return Err(BareMut);
        }
        match mode {
            Mode::Write => {
                if marker == Some("take") {
                    return Err(Unsupported);
                }
                if marker != Some("borrow") {
                    return Err(MissingLoan);
                }
                if matches!(actual, Local::View(..)) {
                    return Err(Conflict);
                }
                trace.loans += 1;
                trace.events.push(Event::Write(owner, trace.loans));
            }
            Mode::Take => {
                if marker != Some("take") {
                    return Err(Unsupported);
                }
                if matches!(actual, Local::View(..)) {
                    return Err(Conflict);
                }
                trace.events.push(Event::Move(owner));
            }
            Mode::Read => {
                if marker == Some("take") {
                    return Err(Unsupported);
                }
                let loan = match *actual {
                    Local::View(_, _, id) if function.output == Output::Scalar => id,
                    Local::Owned(..) => trace.lend(owner),
                    _ => return Err(Unsupported),
                };
                reads.push((owner, loan));
            }
        }
    }
    input.need(")")?;
    match function.output {
        Output::View(ty) => {
            let [(owner, id)] = reads.as_slice() else {
                return Err(Unsupported);
            };
            Ok(Some(Local::View(ty, *owner, *id)))
        }
        Output::Scalar | Output::Write => {
            for (owner, id) in reads {
                trace.events.push(Event::Read(owner, id));
            }
            Ok(None)
        }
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
        if input.eat("val") || input.eat("let") {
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
                let ty = constructor(input, &classes)?;

                (Local::Owned(ty, trace.own()), ty)
            } else if next == Some("borrow") || next == Some("take") {
                input.bang(next.ok_or(Unsupported)?)?;
                let Some(&Local::Owned(ty, owner)) = locals.get(input.id()?) else {
                    return Err(Unsupported);
                };
                if next == Some("take") {
                    trace.events.push(Event::Move(owner));
                    (Local::Owned(ty, trace.own()), ty)
                } else {
                    (Local::View(ty, owner, trace.lend(owner)), ty)
                }
            } else if let Some(f) = next
                .and_then(|k| functions.get(k))
                .filter(|f| matches!(f.output, Output::View(_)))
            {
                input.id()?;
                let view = call(input, &locals, f, &mut trace)?.ok_or(Unsupported)?;
                let Local::View(ty, ..) = view else {
                    return Err(Unsupported);
                };
                (view, ty)
            } else {
                scalar(input, &classes, &locals, &functions, &mut trace)?;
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
            call(input, &locals, f, &mut trace)?;
        }
        input.need(";")?;
    }
    scalar(input, &classes, &locals, &functions, &mut trace)?;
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
