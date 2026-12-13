pub(crate) const BIDI: &[char] = &[
    '\u{061c}', '\u{200e}', '\u{200f}', '\u{2028}', '\u{2029}', '\u{202a}', '\u{202b}', '\u{202c}',
    '\u{202d}', '\u{202e}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
];

pub(crate) fn safe(text: &str) -> String {
    escape(text, " ")
}

pub(crate) fn safe_multiline(text: &str) -> String {
    escape(text, "\n")
}

/// Whether `safe` or `safe_multiline` would change `text`.
pub(crate) fn needs_escape(text: &str) -> bool {
    if text.is_ascii() {
        return text.bytes().any(|byte| byte.is_ascii_control());
    }
    text.chars().any(|ch| ch.is_control() || BIDI.contains(&ch))
}

fn escape(text: &str, newline: &str) -> String {
    use std::fmt::Write as _;
    let mut output = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '\n' => output.push_str(newline),
            '\t' => output.push_str("    "),
            ch if ch.is_control() || BIDI.contains(&ch) => {
                let _ = write!(output, "\\u{{{:x}}}", ch as u32);
            }
            _ => output.push(ch),
        }
    }
    output
}
