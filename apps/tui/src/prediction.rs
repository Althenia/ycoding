use std::collections::BTreeMap;
use unicode_segmentation::UnicodeSegmentation;

#[derive(Default)]
pub(crate) struct State {
    current: Option<(String, String, String)>,
    dismissed: BTreeMap<String, String>,
}

impl State {
    pub(crate) fn ingest(&mut self, session: String, source: String, text: &str) {
        if self.dismissed.get(&session) != Some(&source) && valid(text) {
            self.current = Some((session, source, text.to_owned()));
        }
    }

    pub(crate) fn offer(&self, session: &str, source: &str) -> Option<&str> {
        let (owner, message, text) = self.current.as_ref()?;
        (owner == session && message == source).then_some(text)
    }

    pub(crate) fn dismiss(&mut self, session: String, source: String) {
        self.dismissed.insert(session, source);
        self.clear();
    }

    pub(crate) fn rearm(&mut self, session: &str) {
        self.dismissed.remove(session);
        self.clear();
    }

    pub(crate) fn clear(&mut self) {
        self.current = None;
    }
}

fn valid(text: &str) -> bool {
    if text.encode_utf16().count() > 400
        || text.chars().any(|ch| {
            ch.is_control()
                || matches!(ch, '\u{61c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
    {
        return false;
    }
    let words = icu_segmenter::WordSegmenter::new_auto(Default::default())
        .segment_str(text)
        .iter_with_word_type()
        .filter(|(_, kind)| kind.is_word_like())
        .count();
    (2..=40).contains(&words)
}

pub(crate) fn lines(text: &str, shortcut: &str, width: usize, rows: usize) -> Vec<String> {
    let shortcut = if shortcut.is_empty() || shortcut == "tab" {
        "tab".to_owned()
    } else {
        format!("tab / {shortcut}")
    };
    let display = format!("{text}  ·  {shortcut} use suggestion");
    let lines = if display
        .graphemes(true)
        .all(|part| crate::terminal::cell_width(part) <= width)
    {
        crate::projects::wrap(&display, width)
    } else {
        crate::terminal::wrap(&display, width)
    };
    lines.into_iter().take(rows).collect()
}
