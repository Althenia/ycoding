use std::collections::BTreeMap;
use unicode_segmentation::UnicodeSegmentation;

#[derive(Default)]
pub(crate) struct State {
    current: Option<(String, String, String)>,
    dismissed: BTreeMap<String, String>,
}

impl State {
    pub(crate) fn apply_snapshot(&mut self, session: String, prediction: Option<(String, String)>) {
        match prediction {
            Some((source, text)) if !text.is_empty() => self.ingest(session, source, &text),
            _ => self.clear(),
        }
    }

    pub(crate) fn ingest(&mut self, session: String, source: String, text: &str) {
        if text.is_empty() {
            self.clear();
            return;
        }
        if self.dismissed.get(&session) != Some(&source) {
            self.current = Some((session, source, text.to_owned()));
        }
    }

    pub(crate) fn offer(&self, session: &str) -> Option<&str> {
        let (owner, _, text) = self.current.as_ref()?;
        (owner == session).then_some(text)
    }

    pub(crate) fn source(&self, session: &str) -> Option<&str> {
        let (owner, source, _) = self.current.as_ref()?;
        (owner == session).then_some(source)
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
