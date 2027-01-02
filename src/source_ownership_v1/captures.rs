//! Lexical capture boundaries for independent tasks and returned closures.
//! Only the caller's unambiguous outer bindings are considered for transfer.
use super::{label, mark, word, Token, Work, LOOKAHEAD};
use std::collections::BTreeMap;

/// A sync task is inline and member calls do not spawn a child.
pub(super) fn task(
    tokens: &[Token],
    pair: &[Option<usize>],
    at: usize,
    limit: usize,
) -> Option<(usize, usize)> {
    if word(tokens, at) != Some("task")
        || (at > 0 && (mark(tokens, at - 1, '.') || word(tokens, at - 1) == Some("sync")))
    {
        return None;
    }
    let mut open = at + 1;
    if mark(tokens, open, '<') {
        let mut depth = 1;
        open += 1;
        while depth > 0 && open < limit.min(at + LOOKAHEAD) {
            if mark(tokens, open, '<') {
                depth += 1;
            }
            if mark(tokens, open, '>') {
                depth -= 1;
            }
            if mark(tokens, open, ';') || mark(tokens, open, '{') {
                return None;
            }
            open += 1;
        }
        if depth != 0 {
            return None;
        }
    }
    if !mark(tokens, open, '{') {
        return None;
    }
    let close = pair.get(open).copied().flatten()?;
    (close < limit).then_some((open + 1, close))
}

/// Keep one location for each name. Local shadowing is filtered by the
/// enclosing callable's binding counts. Leave nested callable scopes to MIR.
pub(super) fn uses<'a>(
    tokens: &'a [Token],
    start: usize,
    end: usize,
    work: &Work,
) -> BTreeMap<&'a str, usize> {
    let mut uses = BTreeMap::new();
    if !work.spend(end - start) {
        return uses;
    }
    for at in start..end {
        if mark(tokens, at, '|')
            || matches!(word(tokens, at), Some("fnc" | "routine" | "mtd" | "define"))
        {
            break;
        }
        if mark(tokens, at - 1, '.')
            || label(tokens, at + 1)
            || matches!(word(tokens, at - 1), Some("new" | "is" | "as"))
        {
            continue;
        }
        if let Some(name) = word(tokens, at) {
            uses.entry(name).or_insert(at);
        }
    }
    uses
}

/// A lambda returned from a function keeps its outer owners. A lambda
/// supplied to another call might instead be lent, so leave it alone.
pub(super) fn returned_lambda<'a>(
    tokens: &'a [Token],
    open: usize,
    limit: usize,
    work: &Work,
) -> Vec<&'a str> {
    let Some(pipe) = (open + 1..limit.min(open + LOOKAHEAD)).find(|&at| mark(tokens, at, '|'))
    else {
        return vec![];
    };
    if !mark(tokens, pipe + 1, '-') || !mark(tokens, pipe + 2, '>') {
        return vec![];
    }
    let start = pipe + 3;
    let Some(end) = (start..limit).find(|&at| mark(tokens, at, ';') || !work.spend(1)) else {
        return vec![];
    };
    let mut used = uses(tokens, start, end, work);
    for at in open + 1..pipe {
        if let Some(name) = word(tokens, at) {
            used.remove(name);
        }
    }
    used.into_keys().collect()
}
