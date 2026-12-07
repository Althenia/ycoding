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

pub(super) enum LikePattern {
    Ascii(Vec<u8>),
    Unicode(Vec<char>),
}

impl LikePattern {
    pub(super) fn contains_substring(search: &str) -> Self {
        if search.is_ascii() {
            let mut bytes = Vec::with_capacity(search.len() + 2);
            bytes.push(b'%');
            bytes.extend_from_slice(search.as_bytes());
            bytes.push(b'%');
            Self::Ascii(bytes)
        } else {
            let mut chars = Vec::with_capacity(search.chars().count() + 2);
            chars.push('%');
            chars.extend(search.chars());
            chars.push('%');
            Self::Unicode(chars)
        }
    }

    pub(super) fn matches(&self, text: &str) -> bool {
        match self {
            Self::Ascii(pattern) if text.is_ascii() => like_ascii(pattern, text.as_bytes()),
            Self::Ascii(pattern) => {
                let pat: Vec<char> = pattern.iter().map(|&b| b as char).collect();
                let chars: Vec<char> = text.chars().collect();
                like(&pat, &chars)
            }
            Self::Unicode(pattern) => {
                let chars: Vec<char> = text.chars().collect();
                like(pattern, &chars)
            }
        }
    }
}

fn like_ascii(pattern: &[u8], text: &[u8]) -> bool {
    let (mut p, mut t) = (0, 0);
    let mut resume: Option<(usize, usize)> = None;
    while t < text.len() {
        match pattern.get(p) {
            Some(b'%') => {
                resume = Some((p, t));
                p += 1;
            }
            Some(symbol) if *symbol == b'_' || symbol.eq_ignore_ascii_case(&text[t]) => {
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
    pattern[p..].iter().all(|symbol| *symbol == b'%')
}

fn like(pattern: &[char], text: &[char]) -> bool {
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
