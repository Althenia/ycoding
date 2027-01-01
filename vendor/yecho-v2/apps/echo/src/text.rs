pub(crate) fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

pub(crate) fn is_invisible_or_bidi(c: char) -> bool {
    matches!(
        c,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

pub fn detect_language(text: &str) -> &'static str {
    let mut has_thai = false;
    let mut has_latin = false;
    for c in text.chars() {
        if ('\u{0E01}'..='\u{0E3A}').contains(&c) || ('\u{0E40}'..='\u{0E4E}').contains(&c) {
            has_thai = true;
        } else if c.is_ascii_alphabetic() {
            has_latin = true;
        } else if c.is_alphabetic() {
            return "unknown";
        }
    }
    match (has_thai, has_latin) {
        (true, true) => "mixed",
        (true, false) => "th",
        (false, true) => "en",
        (false, false) => "unknown",
    }
}

pub(crate) fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || ('\u{0E00}'..='\u{0E7F}').contains(&c)
}

pub(crate) fn has_disallowed_control(text: &str, allow_newlines: bool) -> bool {
    text.chars().any(|c| {
        is_invisible_or_bidi(c)
            || (c.is_control() && !(allow_newlines && matches!(c, '\n' | '\r' | '\t')))
    })
}

fn is_secret_delimiter(c: char) -> bool {
    c.is_whitespace()
        || matches!(
            c,
            ':' | '='
                | '/'
                | '@'
                | ','
                | ';'
                | '"'
                | '\''
                | '('
                | ')'
                | '['
                | ']'
                | '{'
                | '}'
                | '<'
                | '>'
        )
}

fn is_secret_prefix(lower_token: &str) -> bool {
    lower_token.contains("voicekey_")
        || lower_token.starts_with("sk-")
        || lower_token.starts_with("aiza")
        || lower_token.starts_with("ghp_")
        || lower_token.starts_with("gho_")
        || lower_token.starts_with("ghs_")
        || lower_token.starts_with("xoxb-")
        || lower_token.starts_with("xoxp-")
}

pub(crate) fn has_secret_pattern(text: &str, strict_basic_auth: bool) -> bool {
    let lower = text.to_ascii_lowercase();
    if lower.contains("voicekey_") {
        return true;
    }
    let mut words = lower
        .split(is_secret_delimiter)
        .filter(|word| !word.is_empty())
        .peekable();
    while let Some(word) = words.next() {
        if is_secret_prefix(word) {
            return true;
        }
        if word == "bearer" && words.peek().is_some() {
            return true;
        }
        if strict_basic_auth && word == "basic" && words.peek().is_some() {
            return true;
        }
    }
    false
}

pub(crate) fn clean_for_wake(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut prev_space = true;
    for c in text.chars() {
        if is_invisible_or_bidi(c) {
            continue;
        }
        let mapped = if c.is_control() || c.is_whitespace() {
            ' '
        } else {
            c
        };
        if mapped == ' ' {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
            continue;
        }
        for lower in mapped.to_lowercase() {
            out.push(lower);
        }
        prev_space = false;
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

pub(crate) fn normalize_for_dedup(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut prev_space = true;
    for c in text.chars() {
        if is_invisible_or_bidi(c) {
            continue;
        }
        if !is_word_char(c) {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
            continue;
        }
        for lower in c.to_lowercase() {
            out.push(lower);
        }
        prev_space = false;
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

pub(crate) fn sanitize_public_context(text: &str, max_utf16: usize) -> String {
    let mut filtered = String::with_capacity(text.len());
    for c in text.chars() {
        if is_invisible_or_bidi(c) {
            continue;
        }
        if c == '\r' {
            filtered.push(' ');
            continue;
        }
        if c.is_control() && !matches!(c, '\n' | '\t') {
            continue;
        }
        filtered.push(c);
    }

    let mut out = String::with_capacity(filtered.len());
    let mut redact_next = false;
    for chunk in filtered.split_inclusive(char::is_whitespace) {
        let token = chunk.trim_end_matches(char::is_whitespace);
        let ws = &chunk[token.len()..];
        let lower = token.to_ascii_lowercase();
        let trimmed = lower.trim_matches(|c: char| matches!(c, ':' | '=' | '"' | '\'' | ',' | ';'));
        if redact_next {
            if !token.is_empty() {
                out.push_str("[redacted]");
                redact_next = false;
            }
            out.push_str(ws);
            continue;
        }
        if lower
            .split(is_secret_delimiter)
            .any(|part| !part.is_empty() && is_secret_prefix(part))
        {
            out.push_str("[redacted]");
            out.push_str(ws);
            continue;
        }
        if trimmed == "bearer" {
            out.push_str("[redacted]");
            redact_next = true;
            out.push_str(ws);
            continue;
        }
        out.push_str(chunk);
    }

    truncate_utf16(out.trim(), max_utf16)
}

pub(crate) fn truncate_utf16(text: &str, max_utf16: usize) -> String {
    let mut out = String::new();
    let mut units = 0usize;
    for c in text.chars() {
        let next = units.saturating_add(c.len_utf16());
        if next > max_utf16 {
            break;
        }
        out.push(c);
        units = next;
    }
    out
}

pub(crate) fn fnv1a_64(text: &str) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in text.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}
