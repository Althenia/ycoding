use icu_normalizer::ComposingNormalizerBorrowed;
use icu_properties::{
    CodePointMapData,
    props::{GeneralCategory, GeneralCategoryGroup},
};
use icu_segmenter::WordSegmenter;
use tantivy::tokenizer::{LowerCaser, StopWordFilter, TextAnalyzer, Token, TokenStream, Tokenizer};

pub const ANALYZER: &str = "cue";
pub const REVISION: &str = "a6";
const MAX_TOKEN_BYTES: usize = 1024;
const STOP_WORDS: &str = "a about after all also am an and any are as at be been before being both but by can could did do does down during each for from had has have he her his how i if in into is it its may might more most must my no not of off on only or other our out over own same she should so some such than that the their then there these they this to too under up use used using very was we were what when where which who why will with would you your";

pub fn analyzer() -> TextAnalyzer {
    TextAnalyzer::builder(WordTokenizer::default())
        .filter(LowerCaser)
        .filter(StopWordFilter::remove(
            STOP_WORDS.split(' ').map(str::to_owned),
        ))
        .build()
}

pub fn prepare(text: &str) -> String {
    ComposingNormalizerBorrowed::new_nfc()
        .normalize(&text.to_lowercase())
        .into_owned()
}

pub fn normalize(text: &str) -> String {
    prepare(text.trim())
}

pub fn positioned(analyzer: &mut TextAnalyzer, text: &str) -> Vec<(usize, String)> {
    let normalized = prepare(text);
    let mut stream = analyzer.token_stream(&normalized);
    let mut out = Vec::new();
    while stream.advance() {
        let token = stream.token();
        out.push((token.position, token.text.clone()));
    }
    out
}

fn thai(ch: char) -> bool {
    ('\u{0e00}'..='\u{0e7f}').contains(&ch)
}

fn word_char(ch: char) -> bool {
    ch == '_'
        || ch.is_alphanumeric()
        || !ch.is_ascii()
            && GeneralCategoryGroup::Mark
                .contains(CodePointMapData::<GeneralCategory>::new().get(ch))
}

#[derive(Clone, Default)]
pub struct WordTokenizer {
    token: Token,
}

pub struct WordTokenStream<'a> {
    text: &'a str,
    chars: std::iter::Peekable<std::str::CharIndices<'a>>,
    segments: std::vec::IntoIter<(usize, usize)>,
    token: &'a mut Token,
}

impl Tokenizer for WordTokenizer {
    type TokenStream<'a> = WordTokenStream<'a>;

    fn token_stream<'a>(&'a mut self, text: &'a str) -> WordTokenStream<'a> {
        self.token.reset();
        WordTokenStream {
            text,
            chars: text.char_indices().peekable(),
            segments: Default::default(),
            token: &mut self.token,
        }
    }
}

impl WordTokenStream<'_> {
    fn span(&mut self) -> Option<(usize, usize)> {
        if let Some(span) = self.segments.next() {
            return Some(span);
        }
        while let Some((from, ch)) = self.chars.next() {
            if ch != '_' && !ch.is_alphanumeric() {
                continue;
            }
            let is_thai = thai(ch);
            while self
                .chars
                .next_if(|(_, c)| thai(*c) == is_thai && word_char(*c))
                .is_some()
            {}
            let to = self.chars.peek().map_or(self.text.len(), |(at, _)| *at);
            if !is_thai {
                return Some((from, to));
            }
            let mut previous = from;
            self.segments = WordSegmenter::new_auto(Default::default())
                .segment_str(&self.text[from..to])
                .iter_with_word_type()
                .filter_map(|(offset, kind)| {
                    let start = std::mem::replace(&mut previous, from + offset);
                    (kind.is_word_like() && previous > start).then_some((start, previous))
                })
                .collect::<Vec<_>>()
                .into_iter();
            if let Some(span) = self.segments.next() {
                return Some(span);
            }
        }
        None
    }
}

impl TokenStream for WordTokenStream<'_> {
    fn advance(&mut self) -> bool {
        let Some((from, to)) = self.span() else {
            return false;
        };
        self.token.text.clear();
        self.token.position = self.token.position.wrapping_add(1);
        self.token.offset_from = from;
        self.token.offset_to = to;
        let slice = &self.text[from..to];
        if slice.len() > MAX_TOKEN_BYTES {
            use std::fmt::Write;
            self.token.text.push('~');
            for byte in ring::digest::digest(&ring::digest::SHA256, slice.as_bytes()).as_ref() {
                write!(self.token.text, "{byte:02x}").expect("string write");
            }
        } else {
            self.token.text.push_str(slice);
        }
        true
    }

    fn token(&self) -> &Token {
        self.token
    }

    fn token_mut(&mut self) -> &mut Token {
        self.token
    }
}
