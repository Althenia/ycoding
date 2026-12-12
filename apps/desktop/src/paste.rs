use serde::{Deserialize, Serialize};
use std::ops::Range;

#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
pub struct PastedText {
    pub label: String,
    pub text: String,
}

impl std::fmt::Debug for PastedText {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PastedText")
            .field("label", &self.label)
            .field("bytes", &self.text.len())
            .finish()
    }
}

fn ranges<'a>(text: &str, pastes: &'a [PastedText]) -> Vec<(Range<usize>, &'a PastedText)> {
    let mut ranges = pastes
        .iter()
        .filter_map(|paste| {
            if paste.label.is_empty() {
                return None;
            }
            let start = text.find(&paste.label)?;
            Some((start..start + paste.label.len(), paste))
        })
        .collect::<Vec<_>>();
    ranges.sort_by_key(|(range, _)| range.start);
    let mut end = 0;
    ranges.retain(|(range, _)| {
        if range.start < end {
            return false;
        }
        end = range.end;
        true
    });
    ranges
}

pub(crate) fn live(text: &str, pastes: &[PastedText]) -> Vec<PastedText> {
    ranges(text, pastes)
        .into_iter()
        .map(|(_, paste)| paste.clone())
        .collect()
}

pub(crate) fn place(
    text: &mut String,
    pastes: &mut Vec<PastedText>,
    start: usize,
    length: usize,
    clipboard: &str,
    compact: bool,
) -> usize {
    let first = crate::slash::byte_offset(text, start);
    let last = crate::slash::byte_offset(text, start.saturating_add(length)).max(first);
    let normalized = clipboard.replace("\r\n", "\n").replace('\r', "\n");
    let trimmed = normalized
        .trim_matches(|ch: char| ch == '\u{feff}' || ch != '\u{85}' && ch.is_whitespace());
    let lines = trimmed.bytes().filter(|&byte| byte == b'\n').count() + 1;
    let mut kept = ranges(text, pastes)
        .into_iter()
        .filter(|(range, _)| range.end <= first || range.start >= last)
        .map(|(_, paste)| paste.clone())
        .collect::<Vec<_>>();
    let mut inserted = &normalized[..];
    if compact && (lines >= 3 || trimmed.encode_utf16().count() > 150) {
        let base = format!("[Pasted ~{lines} lines]");
        let mut label = base;
        let mut index = 2;
        while text.contains(&label) || pastes.iter().any(|paste| paste.label == label) {
            label = format!("[Pasted ~{lines} lines #{index}]");
            index += 1;
        }
        kept.push(PastedText {
            label,
            text: normalized.clone(),
        });
        inserted = &kept.last().expect("paste inserted").label;
    }
    text.replace_range(first..last, inserted);
    let caret = first + inserted.len();
    *pastes = live(text, &kept);
    crate::slash::utf16_offset(text, caret)
}

pub(crate) struct Expanded {
    pub text: String,
    shifts: Vec<(usize, isize)>,
}

impl Expanded {
    pub fn new(source: &str, pastes: &[PastedText]) -> Self {
        let mut text = source.to_owned();
        let mut shifts = Vec::new();
        for (range, paste) in ranges(source, pastes).into_iter().rev() {
            let end = crate::slash::utf16_offset(source, range.end);
            let label_units = paste.label.encode_utf16().count() as isize;
            let paste_units = paste.text.encode_utf16().count() as isize;
            shifts.push((end, paste_units - label_units));
            text.replace_range(range, &paste.text);
        }
        Self { text, shifts }
    }

    pub fn shift_mention(&self, mention: &mut serde_json::Value) {
        let Some(start) = mention["start"].as_u64().map(|value| value as usize) else {
            return;
        };
        let Some(end) = mention["end"].as_u64().map(|value| value as usize) else {
            return;
        };
        let delta = self
            .shifts
            .iter()
            .filter(|(position, _)| *position <= start)
            .map(|(_, delta)| delta)
            .sum::<isize>();
        mention["start"] = serde_json::json!(start.saturating_add_signed(delta));
        mention["end"] = serde_json::json!(end.saturating_add_signed(delta));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        slash::{self, MentionPick},
        stash,
        view::DraftEditor,
    };

    #[test]
    fn compact_placeholders_normalize_and_keep_originals_in_clipboard_and_stash() {
        let mut draft = DraftEditor::default();
        draft.edit("🧪 ".into());
        let caret = draft.paste_text("  a\r\nb\rc  ", 3, 0, true).unwrap();
        assert_eq!(draft.text(), "🧪 [Pasted ~3 lines]");
        assert_eq!(caret, draft.text().encode_utf16().count());
        assert_eq!(
            Expanded::new("[Pasted ~3 lines]", draft.pastes()).text,
            "  a\nb\nc  "
        );
        let (saved, _) = stash::toggle(
            &[],
            draft.text(),
            draft.picks(),
            draft.pastes(),
            None,
            "fixture".into(),
            1,
        );
        let mut restored = DraftEditor::default();
        restored.restore_stash(stash::parse(Some(&stash::to_json(&saved))).pop().unwrap());
        assert_eq!(restored.text(), draft.text());
        assert_eq!(
            Expanded::new(restored.text(), restored.pastes()).text,
            "🧪   a\nb\nc  "
        );
        restored.edit("edited without the marker".into());
        assert!(restored.pastes().is_empty());
    }

    #[test]
    fn thresholds_and_full_mode_keep_short_and_whitespace_pastes_literal() {
        for (value, compact, placeholder) in [
            ("🙂".repeat(75), true, false),
            ("🙂".repeat(76), true, true),
            ("\r\n \r\n".into(), true, false),
            ("short\r\ntext".into(), true, false),
            ("a\rb\r\nc".into(), false, false),
        ] {
            let mut text = String::new();
            let mut pastes = Vec::new();
            place(&mut text, &mut pastes, 0, 0, &value, compact);
            assert_eq!(!pastes.is_empty(), placeholder, "{value:?}");
            assert_eq!(
                Expanded::new(&text, &pastes).text,
                value.replace("\r\n", "\n").replace('\r', "\n")
            );
        }
        assert!(crate::presentation::Presentation::parse(None).compact_paste);
        assert!(
            !crate::presentation::Presentation::parse(Some(&serde_json::json!({"paste":"full"})))
                .compact_paste
        );
    }

    #[test]
    fn labels_are_unique_and_replacing_one_releases_its_text() {
        let mut text = String::new();
        let mut pastes = Vec::new();
        let caret = place(&mut text, &mut pastes, 0, 0, "a\nb\nc", true);
        place(&mut text, &mut pastes, caret, 0, "d\ne\nf", true);
        assert_eq!(text, "[Pasted ~3 lines][Pasted ~3 lines #2]");
        place(&mut text, &mut pastes, 0, caret, "plain:", true);
        assert_eq!(Expanded::new(&text, &pastes).text, "plain:d\ne\nf");
        assert_eq!(pastes.len(), 1);
        let twice = text.repeat(2);
        assert_eq!(
            Expanded::new(&twice, &pastes).text,
            format!("plain:d\ne\nf{text}")
        );
    }

    #[test]
    fn remapping_keeps_utf16_file_and_agent_mentions_outside_expanded_text() {
        let mut text = "🧪 @main @agent".to_owned();
        let mut pastes = Vec::new();
        place(
            &mut text,
            &mut pastes,
            3,
            0,
            "literal @main\n🦀\n@agent ",
            true,
        );
        let picks = [
            MentionPick::File {
                display: "@main".into(),
                uri: "file:///tmp/main".into(),
            },
            MentionPick::Agent {
                display: "@agent".into(),
                name: "agent".into(),
            },
        ];
        let expanded = Expanded::new(&text, &pastes);
        let (mut files, mut agents) = slash::prompt_mentions(&text, &picks).unwrap();
        for entry in files.iter_mut().chain(&mut agents) {
            expanded.shift_mention(&mut entry["mention"]);
            let label = entry["mention"]["text"].as_str().unwrap();
            let expected = slash::utf16_offset(&expanded.text, expanded.text.rfind(label).unwrap());
            assert_eq!(entry["mention"]["start"], expected);
            assert_eq!(
                entry["mention"]["end"],
                expected + label.encode_utf16().count()
            );
        }
    }
}
