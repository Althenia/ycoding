const ENABLE_PROCESSED_INPUT: u32 = 0x0001;
const ENABLE_LINE_INPUT: u32 = 0x0002;
const ENABLE_ECHO_INPUT: u32 = 0x0004;
const ENABLE_WINDOW_INPUT: u32 = 0x0008;
const ENABLE_MOUSE_INPUT: u32 = 0x0010;
const ENABLE_QUICK_EDIT_MODE: u32 = 0x0040;
const ENABLE_EXTENDED_FLAGS: u32 = 0x0080;
const ENABLE_VIRTUAL_TERMINAL_INPUT: u32 = 0x0200;
const ENABLE_PROCESSED_OUTPUT: u32 = 0x0001;
const ENABLE_VIRTUAL_TERMINAL_PROCESSING: u32 = 0x0004;
const VK_MENU: u16 = 0x12;
const REPLACEMENT: char = '\u{FFFD}';

/// Raw VT input: no line editing, echo or Ctrl+C signal, no QuickEdit selection stealing the
/// mouse, and window-size records so resizes wake the reader.
pub(crate) fn raw_input_mode(saved: u32) -> u32 {
    saved
        & !(ENABLE_PROCESSED_INPUT | ENABLE_LINE_INPUT | ENABLE_ECHO_INPUT | ENABLE_QUICK_EDIT_MODE)
        | ENABLE_VIRTUAL_TERMINAL_INPUT
        | ENABLE_WINDOW_INPUT
        | ENABLE_MOUSE_INPUT
        | ENABLE_EXTENDED_FLAGS
}

pub(crate) fn raw_output_mode(saved: u32) -> u32 {
    saved | ENABLE_PROCESSED_OUTPUT | ENABLE_VIRTUAL_TERMINAL_PROCESSING
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct KeyRecord {
    pub down: bool,
    pub virtual_key: u16,
    pub unit: u16,
    pub repeat: u16,
}

/// Turns console key records into the UTF-8 byte stream a Unix terminal would deliver.
/// A surrogate pair may span two reads, so the pending high half survives between batches.
#[derive(Default)]
pub(crate) struct Translator {
    high: Option<u16>,
}

impl Translator {
    /// Key-up records carry no text except the character an Alt+numpad code produces.
    pub(crate) fn push(&mut self, key: KeyRecord, bytes: &mut Vec<u8>) {
        if key.unit == 0 || !(key.down || key.virtual_key == VK_MENU) {
            return;
        }
        for _ in 0..key.repeat.max(1) {
            self.unit(key.unit, bytes);
        }
    }

    fn unit(&mut self, unit: u16, bytes: &mut Vec<u8>) {
        let mut put = |character: char| {
            bytes.extend_from_slice(character.encode_utf8(&mut [0; 4]).as_bytes());
        };
        match unit {
            0xD800..=0xDBFF => {
                if self.high.replace(unit).is_some() {
                    put(REPLACEMENT);
                }
            }
            0xDC00..=0xDFFF => match self.high.take() {
                Some(high) => put(char::decode_utf16([high, unit])
                    .next()
                    .and_then(Result::ok)
                    .unwrap_or(REPLACEMENT)),
                None => put(REPLACEMENT),
            },
            _ => {
                if self.high.take().is_some() {
                    put(REPLACEMENT);
                }
                put(char::from_u32(u32::from(unit)).unwrap_or(REPLACEMENT));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::{Decoder, Key};

    fn keys(text: &str) -> Vec<KeyRecord> {
        text.encode_utf16()
            .map(|unit| KeyRecord {
                down: true,
                virtual_key: 0,
                unit,
                repeat: 1,
            })
            .collect()
    }

    fn translate(translator: &mut Translator, records: &[KeyRecord]) -> Vec<u8> {
        let mut bytes = Vec::new();
        for record in records {
            translator.push(*record, &mut bytes);
        }
        bytes
    }

    #[test]
    fn raw_modes_drop_line_editing_and_enable_virtual_terminal() {
        let cooked_input = ENABLE_PROCESSED_INPUT
            | ENABLE_LINE_INPUT
            | ENABLE_ECHO_INPUT
            | 0x0020
            | ENABLE_QUICK_EDIT_MODE
            | ENABLE_EXTENDED_FLAGS;
        assert_eq!(
            raw_input_mode(cooked_input),
            0x0020 | 0x0080 | 0x0200 | 0x0008 | 0x0010
        );
        assert_eq!(
            raw_input_mode(raw_input_mode(cooked_input)),
            raw_input_mode(cooked_input)
        );
        assert_eq!(raw_output_mode(0x0002), 0x0002 | 0x0001 | 0x0004);
    }

    #[test]
    fn key_records_become_utf8_with_repeats_and_alt_codes() {
        let mut translator = Translator::default();
        let records = [
            KeyRecord {
                down: true,
                virtual_key: 0x41,
                unit: u16::from(b'a'),
                repeat: 3,
            },
            KeyRecord {
                down: false,
                virtual_key: 0x41,
                unit: u16::from(b'a'),
                repeat: 1,
            },
            KeyRecord {
                down: true,
                virtual_key: 0x10,
                unit: 0,
                repeat: 1,
            },
            KeyRecord {
                down: false,
                virtual_key: VK_MENU,
                unit: 0x00E9,
                repeat: 1,
            },
        ];
        assert_eq!(translate(&mut translator, &records), "aaaé".as_bytes());
    }

    #[test]
    fn surrogate_pairs_join_across_reads_and_strays_become_replacements() {
        let mut translator = Translator::default();
        let [high, low] = [0xD83D, 0xDE00].map(|unit| KeyRecord {
            down: true,
            virtual_key: 0,
            unit,
            repeat: 1,
        });
        assert_eq!(translate(&mut translator, &[high]), b"");
        assert_eq!(translate(&mut translator, &[low]), "😀".as_bytes());
        let mut stray = vec![low, high, high];
        stray.extend(keys("x"));
        assert_eq!(
            translate(&mut translator, &stray),
            "\u{FFFD}\u{FFFD}\u{FFFD}x".as_bytes()
        );
    }

    #[test]
    fn virtual_terminal_records_decode_like_a_unix_terminal() {
        let mut translator = Translator::default();
        let mut decoder = Decoder::default();
        let bytes = translate(
            &mut translator,
            &keys("a\x1b[<64;4;8M\x1b[200~\x03paste é\x1b[201~\x03"),
        );
        assert_eq!(
            decoder.feed(&bytes, false),
            [
                Key::Char('a'),
                Key::Wheel {
                    up: true,
                    col: 3,
                    row: 7
                },
                Key::Paste("\x03paste é".into()),
                Key::Ctrl('c'),
            ]
        );
    }
}
