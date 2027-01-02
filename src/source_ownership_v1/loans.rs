//! Local ownership facts for unambiguous, explicitly typed declarations.
//! Branch joins, ambiguous closures and ownership through projections need MIR.
use super::{
    captures, finding, formal, items, label, mark, mark_transfers, operand, operator, word,
    Callable, Exports, Finding, Token, TokenKind, Work, BORROW, LOOKAHEAD, OWNERSHIP,
};
use std::collections::{BTreeMap, BTreeSet};

pub(super) type Receivers<'a> = BTreeMap<String, &'a Exports>;

#[derive(Default)]
pub(super) struct Declarations {
    classes: BTreeSet<String>,
    interfaces: BTreeMap<String, Exports>,
}

/// Named, simple types only. Skip defaults, patterns, generic types and by-value copies.
fn binding(tokens: &[Token], from: usize, to: usize) -> Option<(&str, &str)> {
    let mut words = Vec::new();
    let mut colon = false;
    for at in from..to {
        if mark(tokens, at, ':') && words.len() == 1 && !colon {
            colon = true;
            continue;
        }
        match word(tokens, at)? {
            "mut" | "rebind" => {}
            "byval" => return None,
            name => words.push(name),
        }
    }
    match words.as_slice() {
        [first, second] if colon => Some((*first, *second)),
        [first, second] => Some((*second, *first)),
        _ => None,
    }
}

fn parameters<'a>(
    tokens: &'a [Token],
    callable: &Callable,
) -> impl Iterator<Item = Option<(&'a str, &'a str)>> {
    items(tokens, callable.params.0, callable.params.1, true)
        .into_iter()
        .map(|(from, to)| binding(tokens, from, to))
}

/// Inspect only top-level members of a single declaration. Parentheses and
/// braces use the lexer's matching pairs, so calls in method bodies are skipped.
fn methods(
    tokens: &[Token],
    pair: &[Option<usize>],
    work: &Work,
    mut at: usize,
    interface: bool,
) -> Option<Exports> {
    let mut methods = Exports::new();
    while at < tokens.len() && work.spend(1) {
        if word(tokens, at) == Some("end") {
            return Some(methods);
        }
        if word(tokens, at) == Some("define") {
            return None;
        }
        if mark(tokens, at, '{') {
            at = pair[at]? + 1;
            continue;
        }
        if !mark(tokens, at, '(') {
            at += 1;
            continue;
        }
        let open = at;
        let close = pair[at]?;
        at = close + 1;
        let Some(name) = word(tokens, open - 1) else {
            continue;
        };
        if !mark(tokens, at, ':') && !(mark(tokens, at, '-') && mark(tokens, at + 1, '>')) {
            continue;
        }
        let stop = (at..tokens.len().min(at + LOOKAHEAD))
            .find(|i| mark(tokens, *i, '{') || mark(tokens, *i, ';'))?;
        let body = if mark(tokens, stop, '{') {
            Some((stop, pair[stop]?))
        } else {
            None
        };
        if interface != body.is_none() {
            return None;
        }
        if !work.spend(close - open) {
            return None;
        }
        let mut member = Callable {
            name: Some(name.to_owned()),
            params: (open, close),
            body,
            formals: items(tokens, open, close, true)
                .into_iter()
                .map(|range| formal(tokens, range))
                .collect(),
        };
        if interface {
            // A bodyless rebind parameter always receives the value. Never
            // substitute the behavior of an implementation known in this file.
            for formal in &mut member.formals {
                formal.kept = formal.rebind;
            }
        } else {
            mark_transfers(tokens, pair, &mut member, work);
        }
        methods
            .entry(name.to_owned())
            .and_modify(|it| *it = None)
            .or_insert(Some(member));
        at = body.map_or(stop + 1, |(_, close)| close + 1);
    }
    None
}

impl Declarations {
    pub(super) fn collect(
        tokens: &[Token],
        pair: &[Option<usize>],
        work: &Work,
        out: &mut Vec<Finding>,
    ) -> Self {
        let mut declarations = Self::default();
        let mut ambiguous = BTreeSet::new();
        let mut implementations = Vec::new();
        for at in 0..tokens.len() {
            if word(tokens, at) != Some("define") {
                continue;
            }
            let kind = at + 1 + usize::from(word(tokens, at + 1) == Some("pub"));
            let Some(name) = word(tokens, kind + 1) else {
                continue;
            };
            match word(tokens, kind) {
                Some("class") => {
                    if !declarations.classes.insert(name.to_owned()) {
                        ambiguous.insert(name.to_owned());
                    }
                    if word(tokens, kind + 2) == Some("implements")
                        && word(tokens, kind + 4) == Some("as")
                    {
                        if let Some(contract) = word(tokens, kind + 3) {
                            implementations.push((name, contract, kind + 5));
                        }
                    }
                }
                Some("interface") if word(tokens, kind + 2) == Some("as") => {
                    if let Some(exports) = methods(tokens, pair, work, kind + 3, true) {
                        if declarations
                            .interfaces
                            .insert(name.to_owned(), exports)
                            .is_some()
                        {
                            ambiguous.insert(name.to_owned());
                        }
                    }
                }
                _ => {}
            }
        }
        for name in &ambiguous {
            declarations.classes.remove(name);
            declarations.interfaces.remove(name);
        }
        for (class, contract, start) in implementations {
            let Some(declared) = declarations.interfaces.get(contract) else {
                continue;
            };
            if ambiguous.contains(class) {
                continue;
            }
            let Some(actual) = methods(tokens, pair, work, start, false) else {
                continue;
            };
            for (name, method) in actual {
                let (Some(method), Some(Some(signature))) = (method, declared.get(&name)) else {
                    continue;
                };
                if method.formals.len() != signature.formals.len() {
                    continue;
                }
                let matching = parameters(tokens, &method)
                    .zip(parameters(tokens, signature))
                    .all(|(left, right)| {
                        matches!((left, right), (Some((_, a)), Some((_, b))) if a == b)
                    });
                if !matching {
                    continue;
                }
                for (actual, promised) in method.formals.iter().zip(&signature.formals) {
                    if promised.writable && !promised.rebind && actual.kept && !promised.scalar {
                        let message =
                            format!("`{contract}.{name}` cannot keep a parameter callers may lend");
                        out.push(finding(&tokens[method.params.0 - 1], OWNERSHIP, message));
                    }
                }
            }
        }
        declarations
    }

    pub(super) fn check_body<'a>(
        &'a self,
        tokens: &[Token],
        callable: &Callable,
        scope: &BTreeMap<String, (u32, bool)>,
        pair: &[Option<usize>],
        work: &Work,
        out: &mut Vec<Finding>,
    ) -> Receivers<'a> {
        let mut receivers = Receivers::new();
        let Some((open, close)) = callable.body else {
            return receivers;
        };
        let unique = |name: &str| scope.get(name).is_some_and(|(count, _)| *count == 1);
        let mut parameters_by_name = BTreeMap::new();
        for (param, mode) in parameters(tokens, callable).zip(&callable.formals) {
            if let Some((name, ty)) = param.filter(|(name, _)| unique(name)) {
                if let Some(methods) = self.interfaces.get(ty) {
                    receivers.insert(name.to_owned(), methods);
                }
                if self.classes.contains(ty) {
                    parameters_by_name.insert(name, mode);
                }
            }
        }
        // A loan overlaps a transfer only if its alias is used afterwards,
        // without a redefinition or a change in control flow.
        let mut views: BTreeMap<&str, (&str, usize)> = BTreeMap::new();
        let mut owners = BTreeSet::new();
        let mut moves = BTreeMap::new();
        // An independent task has its own locals. Preserve the parent's
        // outstanding loans while checking the body of an unrelated child.
        let mut parents = Vec::new();
        for at in open + 1..close {
            if matches!(parents.last(), Some((end, _, _)) if *end == at) {
                (_, views, moves) = parents.pop().unwrap();
                continue;
            }
            if let Some((start, end)) = captures::task(tokens, pair, at, close) {
                let used = captures::uses(tokens, start, end, work);
                let later = |name: &str| {
                    super::use_after_transfer(tokens, (open, close), at, end + 1, name, work)
                };
                for (&name, &site) in &used {
                    let param = parameters_by_name.get(name);
                    if param.is_some_and(|mode| !mode.consumes) || views.contains_key(name) {
                        out.push(finding(
                            &tokens[site],
                            BORROW,
                            format!(
                                "A loan of `{name}` cannot become the independent task's owner"
                            ),
                        ));
                        continue;
                    }
                    if !owners.contains(name) && param.is_none() {
                        continue;
                    }
                    if let Some(next) = later(name) {
                        out.push(finding(
                            &tokens[next],
                            super::MOVED,
                            format!(
                                "`{name}` moved into a task at {}:{} and cannot be used here",
                                tokens[at].line, tokens[at].column
                            ),
                        ));
                    }
                }
                if work.spend(views.len()) {
                    for (&alias, &(owner, _)) in &views {
                        if used.contains_key(owner)
                            && (used.contains_key(alias) || later(alias).is_some())
                        {
                            out.push(finding(
                                &tokens[at],
                                BORROW,
                                format!("`{owner}` is still lent to `{alias}` at task submission"),
                            ));
                        }
                    }
                }
                parents.push((end, std::mem::take(&mut views), std::mem::take(&mut moves)));
            }
            if boundary(tokens, at) {
                views.clear();
                moves.clear();
                if matches!(word(tokens, at), Some("fnc" | "mtd" | "routine" | "define"))
                    || mark(tokens, at, '|')
                {
                    parameters_by_name.clear();
                }
            }
            let Some(name) = word(tokens, at) else {
                continue;
            };
            if mark(tokens, at - 1, '.') || label(tokens, at + 1) {
                continue;
            }
            if matches!(name, "let" | "val" | "const" | "var") {
                if let Some(eq) = (at + 1..close.min(at + 16))
                    .find(|&i| mark(tokens, i, '=') || mark(tokens, i, ';'))
                    .filter(|&i| mark(tokens, i, '='))
                {
                    let typed = binding(tokens, at + 1, eq);
                    if let Some((local, ty)) = typed.filter(|(local, _)| unique(local)) {
                        if let Some(methods) = self.interfaces.get(ty) {
                            receivers.insert(local.to_owned(), methods);
                        }
                    }
                    let alias = typed
                        .map(|(local, _)| local)
                        .or_else(|| (eq == at + 2).then(|| word(tokens, at + 1)).flatten());
                    if word(tokens, eq + 1) == Some("new")
                        && word(tokens, eq + 2).is_some_and(|ty| self.classes.contains(ty))
                    {
                        if let Some(local) = alias.filter(|local| unique(local)) {
                            owners.insert(local);
                        }
                    }
                    if operator(tokens, eq + 1) == Some("borrow") {
                        let place = operand(tokens, eq + 1);
                        if let (Some(alias), Some(owner)) = (alias, word(tokens, place)) {
                            if unique(alias) && unique(owner) && mark(tokens, place + 1, ';') {
                                views.insert(alias, (owner, place));
                            }
                        }
                    }
                }
            }
            if let Some(mode) = parameters_by_name.get(name) {
                if !mode.rebind
                    && word(tokens, at - 1) == Some("set")
                    && mark(tokens, at + 1, '<')
                    && mark(tokens, at + 2, '-')
                {
                    out.push(finding(
                        &tokens[at],
                        "E_IMMUTABLE_REBIND",
                        format!("Replacing `{name}` requires a rebind parameter"),
                    ));
                }
                if !mode.writable
                    && mark(tokens, at + 1, '.')
                    && word(tokens, at + 2).is_some()
                    && (word(tokens, at - 1) == Some("set")
                        && mark(tokens, at + 3, '<')
                        && mark(tokens, at + 4, '-')
                        || mark(tokens, at + 3, '=') && !mark(tokens, at + 4, '='))
                {
                    out.push(finding(
                        &tokens[at],
                        "E_MUTABILITY",
                        format!("Writing through `{name}` requires a mut parameter"),
                    ));
                }
                if !mode.consumes
                    && at >= 2
                    && operator(tokens, at - 2) == Some("take")
                    && matches!(tokens[at + 1].kind, TokenKind::Mark(')' | ',' | ';'))
                {
                    out.push(finding(
                        &tokens[at - 2],
                        BORROW,
                        format!("`{name}` is a read loan and cannot be transferred"),
                    ));
                }
            }
            if matches!(operator(tokens, at), Some("take" | "move")) {
                let place = operand(tokens, at);
                if let Some(owner) = word(tokens, place).filter(|_| {
                    tokens
                        .get(place + 1)
                        .is_some_and(|t| matches!(t.kind, TokenKind::Mark(')' | ',' | ';')))
                }) {
                    moves.insert(owner, at);
                }
            }
            if let Some(&(owner, created)) = views.get(name) {
                if at <= created {
                    continue;
                }
                if word(tokens, at - 1) == Some("set")
                    && mark(tokens, at + 1, '<')
                    && mark(tokens, at + 2, '-')
                    || mark(tokens, at + 1, '=') && !mark(tokens, at + 2, '=')
                {
                    views.remove(name);
                } else if let Some(&moved) = moves.get(owner).filter(|&&moved| moved > created) {
                    out.push(finding(
                        &tokens[moved],
                        BORROW,
                        format!("`{owner}` is still lent to `{name}` at this transfer"),
                    ));
                    views.remove(name);
                }
            }
        }
        receivers
    }
}

pub(super) fn boundary(tokens: &[Token], at: usize) -> bool {
    matches!(
        tokens[at].kind,
        TokenKind::Mark('{' | '}' | '?' | '|' | '&')
    ) || matches!(
        word(tokens, at),
        Some(
            "if" | "else"
                | "elif"
                | "fi"
                | "while"
                | "for"
                | "loop"
                | "do"
                | "done"
                | "match"
                | "case"
                | "switch"
                | "select"
                | "try"
                | "catch"
                | "defer"
                | "fnc"
                | "mtd"
                | "routine"
                | "define"
        )
    )
}
