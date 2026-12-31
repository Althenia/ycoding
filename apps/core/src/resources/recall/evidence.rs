use super::{analysis, candidate::Reason, document::Document};
use std::{
    cmp::Reverse,
    collections::{BTreeSet, HashMap},
    sync::Arc,
};

pub const PIECE_UNITS: usize = 1024;
pub const PIECES: usize = 8;
const SHORT_WORDS: usize = 6;
const RARE: usize = 3;
const COMMON: &str = "add again already also back branch bug build button change check clean code column compare continue copy create data date delete diff draft edit error fail far file find fix folder format function get give go good help image last line list log long look make move name need new next note now number one open option page part please read remove rename report result reply review run same save screen send set setting short show sort start status step stop table team test text than thing time today two update use user value variable want way week word work write yes";

pub fn words(text: &str) -> Vec<String> {
    let mut analyzer = analysis::analyzer();
    analysis::positioned(&mut analyzer, text)
        .into_iter()
        .map(|(_, word)| singular(word))
        .collect()
}

fn singular(mut word: String) -> String {
    if word.len() > 3 && word.ends_with('s') && !word.ends_with("ss") {
        word.pop();
    }
    word
}

pub fn common(word: &str) -> bool {
    COMMON.split(' ').any(|entry| {
        entry == word
            || entry
                .strip_suffix('s')
                .is_some_and(|stem| stem == word && entry.len() > 3 && !entry.ends_with("ss"))
    })
}

pub fn whole_tag(reason: Reason, prompt: &[String]) -> bool {
    reason == Reason::ExactTag && !prompt.iter().all(|word| common(word))
}

#[derive(Clone)]
struct Terms {
    names: Vec<Vec<String>>,
    phrases: Vec<Vec<String>>,
    heading: BTreeSet<String>,
    all: BTreeSet<String>,
}

#[derive(Clone, Default)]
pub struct Evidence {
    names: HashMap<String, BTreeSet<String>>,
    documents: HashMap<String, Terms>,
    postings: HashMap<String, Vec<Arc<str>>>,
}

impl Evidence {
    pub fn new<'a>(documents: impl IntoIterator<Item = &'a Document>) -> Self {
        let mut result = Self::default();
        for document in documents {
            result.insert(document);
        }
        result
    }

    pub(crate) fn remove(&mut self, id: &str) {
        if let Some(terms) = self.documents.remove(id) {
            for word in terms.all {
                if let Some(ids) = self.postings.get_mut(&word) {
                    ids.retain(|key| key.as_ref() != id);
                    if ids.is_empty() {
                        self.postings.remove(&word);
                    }
                }
            }
            for word in terms.heading {
                if let Some(ids) = self.names.get_mut(&word) {
                    ids.remove(id);
                    if ids.is_empty() {
                        self.names.remove(&word);
                    }
                }
            }
        }
    }

    pub(crate) fn insert(&mut self, document: &Document) {
        self.remove(&document.id);
        let fields = &document.fields;
        let leaf = document.id.rsplit('/').next().unwrap_or(&document.id);
        let names = [words(&fields.title), words(leaf)];
        let described = words(&fields.description);
        let phrases = described
            .windows(2)
            .map(<[String]>::to_vec)
            .chain(
                fields
                    .keywords
                    .iter()
                    .map(|keyword| words(keyword))
                    .filter(|keyword| keyword.len() > 1),
            )
            .collect();
        let heading = [&document.id, &fields.title]
            .into_iter()
            .chain(&fields.tags)
            .flat_map(|text| words(text))
            .collect::<BTreeSet<_>>();
        let all = [&fields.description, &fields.body]
            .into_iter()
            .chain(&fields.keywords)
            .chain(&fields.identifiers)
            .flat_map(|text| words(text))
            .chain(heading.iter().cloned())
            .collect::<BTreeSet<_>>();
        let id: Arc<str> = document.id.as_str().into();
        for word in &all {
            self.postings
                .entry(word.clone())
                .or_default()
                .push(id.clone());
        }
        for word in &heading {
            self.names
                .entry(word.clone())
                .or_default()
                .insert(document.id.clone());
        }
        self.documents.insert(
            document.id.clone(),
            Terms {
                names: names.into(),
                phrases,
                heading,
                all,
            },
        );
    }

    pub(crate) fn distinct_terms<'a>(
        &self,
        words: &'a [String],
        allowed: impl Fn(&str) -> bool,
    ) -> BTreeSet<&'a str> {
        let mut terms = words.iter().map(String::as_str).collect::<BTreeSet<_>>();
        terms.retain(|word| {
            !common(word)
                && self.postings.get(*word).is_some_and(|ids| {
                    let count = ids.iter().filter(|id| allowed(id)).take(RARE + 1).count();
                    (1..=RARE).contains(&count)
                })
        });
        terms
    }

    pub fn strong(&self, id: &str, query: &[String]) -> bool {
        self.strong_for(id, query, &self.distinct_terms(query, |_| true))
    }

    pub(crate) fn strong_for(&self, id: &str, query: &[String], distinct: &BTreeSet<&str>) -> bool {
        let Some(terms) = self.documents.get(id) else {
            return false;
        };
        let present = |phrase: &Vec<String>| {
            !phrase.is_empty()
                && !phrase.iter().all(|word| common(word))
                && query
                    .windows(phrase.len())
                    .any(|window| window == phrase.as_slice())
        };
        terms.names.iter().any(present)
            || terms.phrases.iter().any(present)
            || distinct
                .iter()
                .filter(|word| terms.all.contains(**word))
                .nth(1)
                .is_some()
    }

    pub fn named(&self, prompt: &str) -> Vec<&str> {
        self.named_for(prompt, &self.distinct_terms(&words(prompt), |_| true))
    }

    pub(crate) fn named_for(&self, prompt: &str, distinct: &BTreeSet<&str>) -> Vec<&str> {
        if prompt.split_whitespace().count() > SHORT_WORDS {
            return Vec::new();
        }
        let mut ids = distinct
            .iter()
            .filter_map(|word| self.names.get(*word))
            .flatten()
            .map(String::as_str)
            .collect::<Vec<_>>();
        ids.sort_unstable();
        ids.dedup();
        ids
    }
}

fn units(text: &str) -> usize {
    text.encode_utf16().count()
}

fn segments(text: &str) -> Vec<&str> {
    text.split_inclusive('\n')
        .flat_map(|line| {
            if units(line) <= PIECE_UNITS {
                vec![line]
            } else {
                line.split_inclusive(". ").collect()
            }
        })
        .flat_map(|mut part| {
            let mut cut = Vec::new();
            while units(part) > PIECE_UNITS {
                let mut used = 0;
                let end = part
                    .char_indices()
                    .find(|(_, character)| {
                        used += character.len_utf16();
                        used > PIECE_UNITS
                    })
                    .map_or(part.len(), |(offset, _)| offset);
                let (head, tail) = part.split_at(end);
                cut.push(head);
                part = tail;
            }
            cut.push(part);
            cut
        })
        .collect()
}

fn signals(piece: &str) -> usize {
    let symbols = piece
        .split_whitespace()
        .filter(|token| token.contains(['/', '_', '\\']) || token.contains("::"))
        .count();
    let failures = piece
        .lines()
        .filter(|line| {
            let line = line.to_lowercase();
            ["error", "fail", "panic", "not found", "denied", "exception"]
                .iter()
                .any(|marker| line.contains(marker))
        })
        .count();
    symbols + failures
}

pub fn pieces(text: &str) -> Vec<String> {
    if units(text) <= PIECE_UNITS {
        return vec![text.to_owned()];
    }
    let mut chunks = Vec::<String>::new();
    let mut current = String::new();
    for segment in segments(text) {
        if !current.is_empty() && units(&current) + units(segment) > PIECE_UNITS {
            chunks.push(std::mem::take(&mut current));
        }
        current.push_str(segment);
    }
    chunks.push(current);
    chunks.retain(|chunk| !chunk.trim().is_empty());
    if chunks.len() <= PIECES {
        return chunks;
    }
    let last = chunks.len() - 1;
    let mut middle = (1..last).collect::<Vec<_>>();
    middle.sort_by_key(|index| Reverse(signals(&chunks[*index])));
    middle.truncate(PIECES - 2);
    middle.extend([0, last]);
    middle.sort_unstable();
    middle
        .into_iter()
        .map(|index| std::mem::take(&mut chunks[index]))
        .collect()
}
