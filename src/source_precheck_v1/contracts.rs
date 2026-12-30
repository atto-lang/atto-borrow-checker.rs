//! Independent source contracts for a deliberately bounded, synchronous
//! read-selector profile and deferred calls on borrowed parameters.
//! This checks information erased by the ownership graph. A clean result
//! still requires a typed MIR comparison. An unsupported shape is never a pass.
mod fields;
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
    BareMut,
    MissingLoan,
    Conflict,
    ReadonlyField,
    Consumed,
    Ambiguous,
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
            Self::BareMut => "E_CALLSITE_MUT_REQUIRES_BORROW",
            Self::MissingLoan => "E_BORROW_MUT_REQUIRED",
            Self::Conflict => "E_BORROW",
            Self::Consumed => "E_MOVED",
            Self::Ambiguous => "E_BORROW_AMBIGUOUS",
            Self::ReadonlyField => "E_MUTABILITY",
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
        let negative = self.eat("-");
        if let TokenKind::Number(s) = &self.item()?.kind {
            if s.bytes().all(|byte| byte.is_ascii_digit()) {
                let magnitude = s.parse::<u64>().map_err(|_| Unsupported)?;
                let limit = i64::MAX as u64 + u64::from(negative);
                if magnitude <= limit {
                    return Ok(());
                }
            }
        }
        Err(Unsupported)
    }
    fn adjacent(&self, a: char, b: char) -> bool {
        matches!(self.0, [first, second, ..] if first.mark(a) && second.mark(b)
            && first.line == second.line && first.column + 1 == second.column)
    }
    fn arrow(&mut self) -> Check<()> {
        if !self.adjacent('-', '>') {
            return Err(Unsupported);
        }
        self.0 = &self.0[2..];
        Ok(())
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
            let region = self.id().map_err(|_| Binder)?;
            if matches!(region, "lt" | "lifetime" | "static") || !regions.insert(region) {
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
        self.arrow()?;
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
    fn atom(&mut self, input: &mut Input<'a>, depth: u8) -> Check<Ty> {
        if input.eat("(") {
            let ty = self.scalar(input, 0, depth + 1)?;
            input.need(")")?;
            return Ok(ty);
        }
        if input
            .0
            .first()
            .is_some_and(|t| matches!(t.kind, TokenKind::Number(_) | TokenKind::Mark('-')))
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
    fn expr(&mut self, input: &mut Input<'a>) -> Check<Ty> {
        self.scalar(input, 0, 0)
    }
    fn scalar(&mut self, input: &mut Input<'a>, minimum: u8, depth: u8) -> Check<Ty> {
        if depth > 48 {
            return Err(Unsupported);
        }
        let mut ty = self.atom(input, depth)?;
        while let Some(token) = input.0.first() {
            let (level, width, operand, result) = match &token.kind {
                TokenKind::Mark('|') if input.adjacent('|', '|') => (1, 2, Ty::Bool, Ty::Bool),
                TokenKind::Mark('&') if input.adjacent('&', '&') => (2, 2, Ty::Bool, Ty::Bool),
                TokenKind::Word(op) if op == "eq" || op == "neq" => (3, 1, Ty::Int, Ty::Bool),
                TokenKind::Mark(op @ ('<' | '>')) => (
                    4,
                    if input.adjacent(*op, '=') { 2 } else { 1 },
                    Ty::Int,
                    Ty::Bool,
                ),
                TokenKind::Mark('+' | '-') => (5, 1, Ty::Int, Ty::Int),
                TokenKind::Mark('*' | '/') => (6, 1, Ty::Int, Ty::Int),
                _ => break,
            };
            if level < minimum {
                break;
            }
            input.0 = &input.0[width..];
            if ty != operand || self.scalar(input, level + 1, depth + 1)? != operand {
                return Err(Unsupported);
            }
            ty = result;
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
    for token in ["fnc", "main", "(", ")"] {
        input.need(token)?;
    }
    input.arrow()?;
    input.need("int")?;
    input.need("{")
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
    input.need(")")?;
    input.arrow()?;
    input.need("int")?;
    input.need("{")?;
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
    if !source.is_ascii() {
        return Err(Unsupported);
    }
    let (tokens, findings) = tokenize(source).ok_or(Unsupported)?;
    if !findings.is_empty()
        || tokens
            .iter()
            .any(|t| matches!(t.kind, TokenKind::Literal(_)))
    {
        return Err(Unsupported);
    }
    // Comments disappear from the token list. Check the physical byte
    // after a bang before accepting a gap as a valid separator.
    let lines: Vec<_> = source.as_bytes().split(|b| *b == b'\n').collect();
    for pair in tokens.windows(2) {
        if let [keyword, bang] = pair {
            if matches!(keyword.word(), Some("lt" | "lifetime" | "take" | "borrow"))
                && bang.mark('!')
                && !lines[bang.line as usize - 1]
                    .get(bang.column as usize)
                    .is_some_and(u8::is_ascii_whitespace)
                && !(lines[bang.line as usize - 1].len() == bang.column as usize
                    && (bang.line as usize) < lines.len())
            {
                return Err(if matches!(keyword.word(), Some("lt" | "lifetime")) {
                    Binder
                } else {
                    Unsupported
                });
            }
        }
    }
    let mut input = Input(&tokens);
    if input.eat("use") {
        input.need("namespace")?;
        input.id()?;
        input.need(";")?;
    }
    // The bounded ordinary-call and quantified selector profiles have
    // distinct signature grammars. Each parser still consumes the whole source.
    if let Some(index) = input.0.iter().position(|token| token.word() == Some("fnc")) {
        let deferred = index > 0 && input.0[index - 1].word() == Some("susp");
        let quantified = input.0.get(index + 2).is_some_and(|token| token.mark('<'));
        if !deferred && !quantified {
            return fields::verify(&mut input);
        }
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
        for bad in ["lt ! x", "lt!x", "lt!/* gap */x", "lt/* no */! x", "lt! y"] {
            assert_eq!(verify(&SOURCE.replace("lt! x", bad)), Err(Binder));
        }
        assert_eq!(verify(&SOURCE.replace("lt! x", "lt! /* gap */x")), Ok(()));
        assert_eq!(verify(&SOURCE.replace("lt! x", "lt!\nx")), Ok(()));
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

    #[test]
    fn scalar_syntax_does_not_create_false_evidence() {
        let valid=SOURCE.replace("Cell(4)","Cell(-4)").replace("return pick(false, p, q).data;",
            "if p.data neq q.data + 1 && p.data <= 0 do return 2; fi return (pick(false, p, q).data);");
        assert_eq!(verify(&valid), Ok(()));
        for invalid in ["4.0", "4suffix", "4_"] {
            assert_eq!(
                verify(&SOURCE.replace("Cell(4)", &format!("Cell({invalid})"))),
                Err(Unsupported)
            );
        }
        for (a, b) in [("&&", "& &"), ("<=", "< ="), ("->", "- >")] {
            assert_eq!(verify(&valid.replace(a, b)), Err(Unsupported));
        }
        assert_eq!(
            verify(&SOURCE.replace(
                "pick(false, p, q).data",
                &format!("{}1{}", "(".repeat(64), ")".repeat(64))
            )),
            Err(Unsupported)
        );
    }
}
