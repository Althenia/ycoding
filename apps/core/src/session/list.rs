use super::store::Service;
use ycoding_schema::{LosslessString, session};
use ycoding_store::Error;

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Scope {
    #[default]
    All,
    Directory(LosslessString),
    Project(LosslessString),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Order {
    Ascending,
    #[default]
    Descending,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Background {
    #[default]
    Include,
    Exclude,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Parent {
    Root,
    Child(session::Id),
}

#[derive(Clone, Debug, Default)]
pub struct Query {
    pub scope: Scope,
    pub workspace: Option<LosslessString>,
    pub search: Option<LosslessString>,
    pub parent: Option<Parent>,
    pub background: Background,
    pub order: Order,
    pub limit: Option<usize>,
    pub anchor: Option<session::ListAnchor>,
}

impl Service {
    pub fn list(&self, query: &Query) -> Result<Vec<session::Info>, Error> {
        Ok(self.index_snapshot()?.list(query))
    }
}

pub(super) fn like(pattern: &[char], text: &[char]) -> bool {
    let (mut p, mut t) = (0, 0);
    let mut resume: Option<(usize, usize)> = None;
    while t < text.len() {
        match pattern.get(p) {
            Some('%') => {
                resume = Some((p, t));
                p += 1;
            }
            Some(symbol) if *symbol == '_' || symbol.eq_ignore_ascii_case(&text[t]) => {
                p += 1;
                t += 1;
            }
            _ => match resume {
                Some((star, from)) => {
                    p = star + 1;
                    t = from + 1;
                    resume = Some((star, from + 1));
                }
                None => return false,
            },
        }
    }
    pattern[p..].iter().all(|symbol| *symbol == '%')
}
