//! Independent source contracts for a deliberately bounded, synchronous
//! read-selector profile and deferred calls on borrowed parameters.
//! This checks information erased by the ownership graph. A clean result
//! still requires a typed MIR comparison. An unsupported shape is never a pass.
mod fields;
use super::{tokenize, Token, TokenKind};
use std::collections::BTreeSet;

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
    Syntax,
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
            Self::Syntax => "E_SYNTAX",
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
    if findings
        .iter()
        .any(|finding| finding.severity == super::Severity::Error)
    {
        return Err(Syntax);
    }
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
    // Source ownership and return-origin checks use one ordinary nominal
    // profile. Keep the existing deferred-call admission gate separate.
    let index = input
        .0
        .iter()
        .position(|token| token.word() == Some("fnc"))
        .ok_or(Unsupported)?;
    let deferred_profile = index > 0 && input.0[index - 1].word() == Some("susp");
    if !deferred_profile {
        // Preserve the reference named-lifetime wire alias for a consumed
        // origin, independently of the compiler-facing ordinary E_MOVED code.
        let quantified = input
            .0
            .windows(3)
            .any(|tokens| tokens[0].word() == Some("fnc") && tokens[2].mark('<'));
        let verdict = fields::verify(&mut input);
        return match verdict {
            Err(Consumed) if quantified => Err(Moved),
            other => other,
        };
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
    input.need("susp")?;
    deferred(&mut input, class, &fields)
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
        let stored = SOURCE
            .replace("return pick", "val t = pick")
            .replace(").data;", "); return t.data;");
        assert_eq!(verify(&stored), Ok(()));
        let ambiguous = stored
            .replace("lt=y", "lt=x")
            .replace("fi return a;", "fi return b;");
        assert_eq!(verify(&ambiguous), Err(Escape));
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
