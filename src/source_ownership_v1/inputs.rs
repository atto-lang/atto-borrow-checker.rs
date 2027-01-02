//! A parameter still denotes its input at a join if any incoming path
//! retained that input. Only replacements proven on all arms kill it.
use super::{mark, word, Token, Work};
use std::collections::BTreeSet;

#[derive(Default)]
pub(super) struct Inputs<'a> {
    replaced: BTreeSet<&'a str>,
    pending: Option<(&'a str, usize)>,
    branches: Vec<Branch<'a>>,
}

struct Branch<'a> {
    entry: BTreeSet<&'a str>,
    joined: Option<BTreeSet<&'a str>>,
    exhaustive: bool,
    brace_end: Option<usize>,
}

impl<'a> Inputs<'a> {
    pub(super) fn original(&self, name: &str) -> bool {
        !self.replaced.contains(name)
    }

    pub(super) fn replace(
        &mut self,
        name: &'a str,
        tokens: &[Token],
        pair: &[Option<usize>],
        at: usize,
        work: &Work,
    ) {
        // The initializer still sees the incoming value. Do not hide a
        // transfer inside the expression or stop at a nested semicolon.
        let mut cursor = at + 1;
        while cursor < tokens.len() && work.spend(1) {
            if mark(tokens, cursor, ';') {
                self.pending = Some((name, cursor));
                break;
            }
            if mark(tokens, cursor, '}') {
                break;
            }
            cursor = pair[cursor].filter(|end| *end > cursor).unwrap_or(cursor) + 1;
        }
    }

    // The branch stack never copies the callable's full parameter table.
    // Bound work for inputs containing many nested replacement arms.
    pub(super) fn advance(
        &mut self,
        tokens: &[Token],
        pair: &[Option<usize>],
        at: usize,
        work: &Work,
    ) -> bool {
        if let Some((name, end)) = self.pending {
            if at == end {
                self.pending = None;
                self.replaced.insert(name);
            }
        }
        if mark(tokens, at - 1, '.') {
            return true;
        }
        let keyword = word(tokens, at);
        if keyword == Some("if") {
            if !work.spend(self.replaced.len()) {
                return false;
            }
            let mut cursor = at + 1;
            while cursor < tokens.len()
                && !mark(tokens, cursor, '{')
                && !mark(tokens, cursor, ';')
                && word(tokens, cursor) != Some("do")
            {
                if !work.spend(1) {
                    return false;
                }
                cursor += 1;
            }
            let brace_end = if mark(tokens, cursor, '{') {
                pair[cursor]
            } else {
                None
            };
            if word(tokens, at - 1) == Some("else") && brace_end.is_some() {
                if let Some(scope) = self
                    .branches
                    .last_mut()
                    .filter(|scope| scope.brace_end.is_some())
                {
                    scope.brace_end = brace_end;
                    scope.exhaustive = false;
                    return true;
                }
            }
            self.branches.push(Branch {
                entry: self.replaced.clone(),
                joined: None,
                exhaustive: false,
                brace_end,
            });
            return true;
        }
        let Some(scope) = self.branches.last_mut() else {
            return true;
        };
        if matches!(keyword, Some("else" | "elif")) {
            if !work.spend(scope.entry.len() + self.replaced.len()) {
                return false;
            }
            let arm = std::mem::replace(&mut self.replaced, scope.entry.clone());
            if let Some(joined) = &mut scope.joined {
                joined.retain(|key| arm.contains(key));
            } else {
                scope.joined = Some(arm);
            }
            scope.exhaustive = keyword == Some("else");
            if mark(tokens, at + 1, '{') {
                scope.brace_end = pair[at + 1];
            }
        } else if (keyword == Some("fi") && scope.brace_end.is_none())
            || (scope.brace_end == Some(at) && word(tokens, at + 1) != Some("else"))
        {
            let scope = self.branches.pop().unwrap();
            if let Some(joined) = scope.joined.filter(|_| scope.exhaustive) {
                if !work.spend(self.replaced.len()) {
                    return false;
                }
                self.replaced.retain(|key| joined.contains(key));
            } else {
                // Without an else, execution can bypass every assignment.
                self.replaced = scope.entry;
            }
        }
        true
    }
}
