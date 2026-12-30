//! Independent source contracts for a deliberately bounded, synchronous
//! read-selector profile and deferred calls on borrowed parameters.
//! This checks information erased by the ownership graph. A clean result
//! still requires a typed MIR comparison. An unsupported shape is never a pass.
use super::{tokenize, Token, TokenKind};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Unsupported,
    Binder,
    Origin,
    Escape,
    Deferred,
    Moved,
}

impl Error {
    pub fn code(self) -> &'static str {
        match self {
            Self::Unsupported => "UNSUPPORTED_SOURCE_PROFILE",
            Self::Binder => "E_LIFETIME_BINDING",
            Self::Origin => "E_LIFETIME_ORIGIN",
            Self::Escape => "E_LIFETIME_ESCAPE",
            Self::Deferred => "E_BORROWED_SUSPENDING_CALL",
            Self::Moved => "E_USE_AFTER_MOVE_OR_DROP",
        }
    }
}
use Error::*;
type Check<T> = Result<T, Error>;

struct Input<'a>(&'a [Token]);
impl<'a> Input<'a> {
    fn item(&mut self) -> Check<&'a Token> {
        let (token, rest) = self.0.split_first().ok_or(Unsupported)?;
        self.0 = rest;
        Ok(token)
    }
    fn id(&mut self) -> Check<&'a str> {
        self.item()?.word().ok_or(Unsupported)
    }
    fn eat(&mut self, text: &str) -> bool {
        let Some(t) = self.0.first() else {
            return false;
        };
        if t.word() == Some(text) || (text.len() == 1 && t.mark(text.as_bytes()[0] as char)) {
            self.0 = &self.0[1..];
            return true;
        }
        false
    }
    fn need(&mut self, text: &str) -> Check<()> {
        self.eat(text).then_some(()).ok_or(Unsupported)
    }
    fn bang(&mut self, keyword: &str) -> Check<()> {
        let token = self.item()?;
        let bang = self.item()?;
        if token.word() != Some(keyword)
            || !bang.mark('!')
            || token.line != bang.line
            || token.column + keyword.len() as u32 != bang.column
        {
            return Err(Unsupported);
        }
        if self
            .0
            .first()
            .is_some_and(|t| t.line == bang.line && t.column == bang.column + 1)
        {
            return Err(Unsupported);
        }
        Ok(())
    }
    fn number(&mut self) -> Check<()> {
        if matches!(&self.item()?.kind,TokenKind::Literal(s) if s.is_empty()) {
            Ok(())
        } else {
            Err(Unsupported)
        }
    }
    fn borrowed(&mut self, class: &str, regions: &BTreeSet<&str>) -> Check<&'a str> {
        self.need("Borrow")?;
        self.need("<")?;
        self.need(class)?;
        self.need(",").map_err(|_| Binder)?;
        self.need("lt").map_err(|_| Binder)?;
        self.need("=").map_err(|_| Binder)?;
        let region = self.id().map_err(|_| Binder)?;
        if !regions.contains(region) {
            return Err(Binder);
        }
        self.need(">")?;
        Ok(region)
    }
    fn origin(&mut self, inputs: &BTreeMap<&str, &str>, result: &str) -> Check<()> {
        self.need("return")?;
        let name = self.id()?;
        if name == "new" || inputs.get(name).copied() != Some(result) {
            return Err(Origin);
        }
        self.need(";")
    }
    fn selector(&mut self, class: &'a str) -> Check<Selector<'a>> {
        self.need("fnc")?;
        let name = self.id()?;
        self.need("<")?;
        let mut regions = BTreeSet::new();
        loop {
            let keyword = self.0.first().and_then(Token::word).ok_or(Unsupported)?;
            if !matches!(keyword, "lt" | "lifetime") {
                return Err(Unsupported);
            }
            self.bang(keyword).map_err(|_| Binder)?;
            if !regions.insert(self.id().map_err(|_| Binder)?) {
                return Err(Binder);
            }
            if self.eat(">") {
                break;
            }
            self.need(",")?;
        }
        self.need("(")?;
        let condition = if self.eat("bool") {
            let cond = self.id()?;
            self.need(",")?;
            Some(cond)
        } else {
            None
        };
        let mut inputs = BTreeMap::new();
        loop {
            let region = self.borrowed(class, &regions)?;
            let param = self.id()?;
            if Some(param) == condition || inputs.insert(param, region).is_some() {
                return Err(Unsupported);
            }
            if self.eat(")") {
                break;
            }
            self.need(",")?;
        }
        self.need("-")?;
        self.need(">")?;
        let result = self.borrowed(class, &regions)?;
        self.need("{")?;
        if self.eat("if") {
            self.need(condition.ok_or(Unsupported)?)?;
            self.need("do")?;
            self.origin(&inputs, result)?;
            self.need("fi")?;
        }
        self.origin(&inputs, result)?;
        self.need("}")?;
        Ok(Selector {
            name,
            class,
            with_bool: condition.is_some(),
            arity: inputs.len(),
        })
    }
}

struct Selector<'a> {
    name: &'a str,
    class: &'a str,
    with_bool: bool,
    arity: usize,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Ty {
    Owner,
    Int,
    Bool,
    Consumed,
}

struct Body<'a> {
    selector: Selector<'a>,
    fields: BTreeSet<&'a str>,
    vars: BTreeMap<&'a str, Ty>,
    projections: usize,
}
impl<'a> Body<'a> {
    fn lookup(&self, name: &str) -> Check<Ty> {
        match self.vars.get(name) {
            Some(Ty::Consumed) => Err(Moved),
            Some(ty) => Ok(*ty),
            None => Err(Unsupported),
        }
    }
    fn arg(&self, input: &mut Input<'a>, ty: Ty) -> Check<()> {
        let name = input.id()?;
        if (ty == Ty::Bool && matches!(name, "true" | "false")) || self.lookup(name)? == ty {
            Ok(())
        } else {
            Err(Unsupported)
        }
    }
    fn atom(&mut self, input: &mut Input<'a>) -> Check<Ty> {
        if input
            .0
            .first()
            .is_some_and(|t| matches!(t.kind, TokenKind::Literal(_)))
        {
            input.number()?;
            return Ok(Ty::Int);
        }
        let name = input.id()?;
        if name == self.selector.name {
            input.need("(")?;
            if self.selector.with_bool {
                self.arg(input, Ty::Bool)?;
                input.need(",")?;
            }
            for index in 0..self.selector.arity {
                if index > 0 {
                    input.need(",")?;
                }
                self.arg(input, Ty::Owner)?;
            }
            input.need(")")?;
            if !input.eat(".") {
                return Err(Escape);
            }
            self.projections += 1;
        } else {
            let ty = self.lookup(name)?;
            if ty != Ty::Owner {
                return Ok(ty);
            }
            input.need(".")?;
        }
        if !self.fields.contains(input.id()?) {
            return Err(Unsupported);
        }
        Ok(Ty::Int)
    }
    // Only scalar operators. Precedence has no effect on ownership.
    fn expr(&mut self, input: &mut Input<'a>) -> Check<Ty> {
        let mut ty = self.atom(input)?;
        let mut logical = false;
        loop {
            if let Some(TokenKind::Mark(op @ ('&' | '|'))) = input.0.first().map(|t| &t.kind) {
                if ty != Ty::Bool {
                    return Err(Unsupported);
                }
                let op = if *op == '&' { "&" } else { "|" };
                input.need(op)?;
                input.need(op)?;
                logical = true;
                ty = self.atom(input)?;
            } else {
                let relation = if input.eat("<") || input.eat(">") {
                    input.eat("=");
                    true
                } else if input.eat("neq") || input.eat("eq") {
                    true
                } else if input.eat("+") || input.eat("-") || input.eat("*") || input.eat("/") {
                    false
                } else {
                    break;
                };
                if ty != Ty::Int || self.atom(input)? != Ty::Int {
                    return Err(Unsupported);
                }
                if relation {
                    ty = Ty::Bool;
                }
            }
        }
        if logical && ty != Ty::Bool {
            return Err(Unsupported);
        }
        Ok(ty)
    }
    fn binding(&mut self, input: &mut Input<'a>) -> Check<()> {
        let declared = if input.eat("bool") {
            Some(Ty::Bool)
        } else if input.eat("int") {
            Some(Ty::Int)
        } else {
            None
        };
        let name = input.id()?;
        input.need("=")?;
        let ty = if input.eat("new") {
            input.need(self.selector.class)?;
            input.need("(")?;
            for n in 0..self.fields.len() {
                if n > 0 {
                    input.need(",")?;
                }
                input.number()?;
            }
            input.need(")")?;
            Ty::Owner
        } else if input.0.first().and_then(Token::word) == Some("take") {
            input.bang("take")?;
            let source = input.id()?;
            if self.lookup(source)? != Ty::Owner {
                return Err(Unsupported);
            }
            self.vars.insert(source, Ty::Consumed);
            Ty::Owner
        } else {
            self.expr(input)?
        };
        if declared.is_some_and(|t| t != ty)
            || name == self.selector.name
            || self.vars.insert(name, ty).is_some()
        {
            return Err(Unsupported);
        }
        input.need(";")
    }
    fn verify(&mut self, input: &mut Input<'a>) -> Check<()> {
        while input.eat("val") {
            self.binding(input)?;
        }
        while input.eat("if") {
            if self.expr(input)? != Ty::Bool {
                return Err(Unsupported);
            }
            input.need("do")?;
            input.need("return")?;
            if self.expr(input)? != Ty::Int {
                return Err(Unsupported);
            }
            input.need(";")?;
            input.need("fi")?;
        }
        input.need("return")?;
        if self.expr(input)? != Ty::Int {
            return Err(Unsupported);
        }
        input.need(";")?;
        input.need("}")?;
        if !input.0.is_empty() || self.projections == 0 {
            return Err(Unsupported);
        }
        Ok(())
    }
}

fn main_header(input: &mut Input<'_>, suspending: bool) -> Check<()> {
    input.need("pub")?;
    if suspending {
        input.need("susp")?;
    }
    for token in ["fnc", "main", "(", ")", "-", ">", "int", "{"] {
        input.need(token)?;
    }
    Ok(())
}

// Early rejection for a stored, non-awaited call with a retained loan.
// No verdict on unrelated continuation or task shapes.
fn deferred(input: &mut Input<'_>, class: &str, fields: &BTreeSet<&str>) -> Check<()> {
    input.need("fnc")?;
    let name = input.id()?;
    input.need("(")?;
    input.bang("borrow")?;
    input.need(class)?;
    input.id()?;
    for token in [")", "-", ">", "int", "{"] {
        input.need(token)?;
    }
    while !input.eat("}") {
        let token = input.item()?;
        if token.mark('{') || token.word() == Some("fnc") {
            return Err(Unsupported);
        }
    }
    main_header(input, true)?;
    let mut owners = BTreeSet::new();
    while input.eat("val") {
        let binding = input.id()?;
        input.need("=")?;
        if input.eat("new") {
            input.need(class)?;
            input.need("(")?;
            for n in 0..fields.len() {
                if n > 0 {
                    input.need(",")?;
                }
                input.number()?;
            }
            input.need(")")?;
            input.need(";")?;
            if binding == name || !owners.insert(binding) {
                return Err(Unsupported);
            }
        } else {
            input.need(name)?;
            input.need("(")?;
            if !owners.contains(input.id()?) {
                return Err(Unsupported);
            }
            input.need(")")?;
            input.need(";")?;
            return Err(Deferred);
        }
    }
    Err(Unsupported)
}

/// Verify binder syntax, every possible returned root, and all uses of the
/// direct selector in the admitted language fragment. Caller ownership is
/// checked separately via the MIR verifier, even on success here.
pub fn verify(source: &str) -> Check<()> {
    if !source.is_ascii() || source.contains(['"', '\'', '`']) {
        return Err(Unsupported);
    }
    let (tokens, findings) = tokenize(source).ok_or(Unsupported)?;
    if !findings.is_empty() {
        return Err(Unsupported);
    }
    let mut input = Input(&tokens);
    if input.eat("use") {
        input.need("namespace")?;
        input.id()?;
        input.need(";")?;
    }
    input.need("define")?;
    input.need("class")?;
    let class = input.id()?;
    input.need("as")?;
    let mut fields = BTreeSet::new();
    while input.eat("pub") {
        input.need("val")?;
        input.need("int")?;
        if !fields.insert(input.id()?) {
            return Err(Unsupported);
        }
        input.need(";")?;
    }
    input.need("end")?;
    if fields.is_empty() {
        return Err(Unsupported);
    }
    if input.eat("susp") {
        return deferred(&mut input, class, &fields);
    }
    let selector = input.selector(class)?;
    main_header(&mut input, false)?;
    Body {
        selector,
        fields,
        vars: BTreeMap::new(),
        projections: 0,
    }
    .verify(&mut input)
}

#[cfg(test)]
mod tests {
    use super::*;
    const SOURCE:&str="define class Cell as pub val int data; end
        fnc pick<lt! x, lifetime! y>(bool first, Borrow<Cell, lt=x> a, Borrow<Cell, lt=y> b) -> Borrow<Cell, lt=x> {
            if first do return a; fi return a;
        }
        pub fnc main() -> int {
            val p = new Cell(4); val q = new Cell(9);
            return pick(false, p, q).data;
        }";

    #[test]
    fn actual_origin_in_every_arm() {
        assert_eq!(verify(SOURCE), Ok(()));
        let shared = SOURCE
            .replace("lt=y", "lt=x")
            .replace("return a;", "return b;");
        assert_eq!(verify(&shared), Ok(()));
        for wrong in [
            "if first do return b; fi return a;",
            "if first do return a; fi return b;",
            "return new Cell(1);",
        ] {
            assert_eq!(
                verify(&SOURCE.replace("if first do return a; fi return a;", wrong)),
                Err(Origin)
            );
        }
    }

    #[test]
    fn binders_are_scoped_and_contiguous() {
        for bad in ["lt ! x", "lt!x", "lt/* no */! x", "lt! y"] {
            assert_eq!(verify(&SOURCE.replace("lt! x", bad)), Err(Binder));
        }
        assert_eq!(verify(&SOURCE.replace("lt=x", "x")), Err(Binder));
        assert_eq!(verify(&SOURCE.replace("lt=x", "lt=unknown")), Err(Binder));
    }

    #[test]
    fn moved_and_escaping_owners() {
        assert_eq!(
            verify(&SOURCE.replace("return pick", "val other = take! q; return pick")),
            Err(Moved)
        );
        assert_eq!(verify(&SOURCE.replace(").data;", ");")), Err(Escape));
        assert_eq!(
            verify(
                &SOURCE
                    .replace("return pick", "val t = pick")
                    .replace(").data;", "); return t.data;")
            ),
            Err(Escape)
        );
        assert_eq!(verify(&SOURCE.replace("p, q).", "q, q).")), Ok(()));
    }

    #[test]
    fn no_guess_for_unsupported_shapes() {
        for invalid in [
            String::new(),
            format!("{SOURCE} fnc extra() {{}}"),
            SOURCE.replace(").data", ").other"),
            SOURCE.replace("val int data", "mut int data"),
            SOURCE.replace("p, q).", "p, unknown)."),
            SOURCE.replace("return pick", "return await pick"),
        ] {
            assert_eq!(verify(&invalid), Err(Unsupported));
        }
        assert_eq!(verify(&format!("// lt ! wrong\n{SOURCE}")), Ok(()));
    }

    #[test]
    fn stored_borrowed_future() {
        let source="define class Cell as pub val int data; end
            susp fnc inspect(borrow! Cell c) -> int { return c.data; }
            pub susp fnc main() -> int { val x = new Cell(5); val pending = inspect(x); return await pending; }";
        assert_eq!(verify(source), Err(Deferred));
        assert_eq!(
            verify(&source.replace("= inspect", "= await inspect")),
            Err(Unsupported)
        );
        assert_eq!(
            verify(&source.replace("borrow!", "take!")),
            Err(Unsupported)
        );
    }
}
