#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Encoding {
    Utf8,
    #[default]
    Utf16,
    Utf32,
}

impl Encoding {
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "utf-8" => Some(Self::Utf8),
            "utf-16" => Some(Self::Utf16),
            "utf-32" => Some(Self::Utf32),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Utf8 => "utf-8",
            Self::Utf16 => "utf-16",
            Self::Utf32 => "utf-32",
        }
    }

    fn units(self, c: char) -> u32 {
        match self {
            Self::Utf8 => c.len_utf8() as u32,
            Self::Utf16 => c.len_utf16() as u32,
            Self::Utf32 => 1,
        }
    }
}

fn line_range(text: &str, line: u32) -> Option<(usize, usize)> {
    let bytes = text.as_bytes();
    let (mut start, mut number, mut i) = (0, 0u32, 0);
    while i < bytes.len() {
        let width = match bytes[i] {
            b'\n' => 1,
            b'\r' if bytes.get(i + 1) == Some(&b'\n') => 2,
            b'\r' => 1,
            _ => {
                i += 1;
                continue;
            }
        };
        if number == line {
            return Some((start, i));
        }
        i += width;
        start = i;
        number += 1;
    }
    (number == line).then_some((start, bytes.len()))
}

pub fn line_text(text: &str, line: u32) -> Option<&str> {
    line_range(text, line).map(|(start, end)| &text[start..end])
}

pub fn line_count(text: &str) -> u32 {
    let bytes = text.as_bytes();
    let (mut count, mut i) = (1u32, 0);
    while i < bytes.len() {
        match bytes[i] {
            b'\r' if bytes.get(i + 1) == Some(&b'\n') => {
                i += 1;
                count += 1;
            }
            b'\n' | b'\r' => count += 1,
            _ => {}
        }
        i += 1;
    }
    count
}

pub fn to_lsp_column(line: &str, char_column: u32, enc: Encoding) -> Option<u32> {
    let mut units = 0;
    let mut chars = line.chars();
    for _ in 0..char_column {
        units += enc.units(chars.next()?);
    }
    Some(units)
}

pub fn from_lsp_column(line: &str, lsp_column: u32, enc: Encoding) -> u32 {
    let mut units = 0;
    let mut index = 0;
    for c in line.chars() {
        let next = units + enc.units(c);
        if next > lsp_column {
            return index;
        }
        units = next;
        index += 1;
    }
    index
}

pub fn to_lsp_position(
    text: &str,
    line: u32,
    char_column: u32,
    enc: Encoding,
) -> Option<(u32, u32)> {
    to_lsp_column(line_text(text, line)?, char_column, enc).map(|column| (line, column))
}

pub fn offset(text: &str, line: u32, lsp_column: u32, enc: Encoding) -> Option<usize> {
    let (start, end) = line_range(text, line)?;
    let mut units = 0;
    for (index, c) in text[start..end].char_indices() {
        let next = units + enc.units(c);
        if next > lsp_column {
            return Some(start + index);
        }
        units = next;
    }
    Some(end)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = "ab\r\n😀x\rlast\n";

    #[test]
    fn parses_encoding_names() {
        for enc in [Encoding::Utf8, Encoding::Utf16, Encoding::Utf32] {
            assert_eq!(Encoding::parse(enc.name()), Some(enc));
        }
        assert_eq!(Encoding::parse("utf-7"), None);
        assert_eq!(Encoding::default(), Encoding::Utf16);
    }

    #[test]
    fn splits_lines_on_all_terminators() {
        assert_eq!(line_count(TEXT), 4);
        assert_eq!(line_text(TEXT, 0), Some("ab"));
        assert_eq!(line_text(TEXT, 1), Some("😀x"));
        assert_eq!(line_text(TEXT, 2), Some("last"));
        assert_eq!(line_text(TEXT, 3), Some(""));
        assert_eq!(line_text(TEXT, 4), None);
        assert_eq!(line_count(""), 1);
        assert_eq!(line_text("", 0), Some(""));
        assert_eq!(line_count("a\r\n\r\nb"), 3);
    }

    #[test]
    fn converts_columns_per_encoding() {
        let line = "😀x";
        assert_eq!(to_lsp_column(line, 1, Encoding::Utf8), Some(4));
        assert_eq!(to_lsp_column(line, 1, Encoding::Utf16), Some(2));
        assert_eq!(to_lsp_column(line, 1, Encoding::Utf32), Some(1));
        assert_eq!(to_lsp_column(line, 2, Encoding::Utf16), Some(3));
        assert_eq!(to_lsp_column(line, 3, Encoding::Utf16), None);
        assert_eq!(from_lsp_column(line, 4, Encoding::Utf8), 1);
        assert_eq!(from_lsp_column(line, 2, Encoding::Utf16), 1);
        assert_eq!(from_lsp_column(line, 1, Encoding::Utf32), 1);
        assert_eq!(from_lsp_column(line, 99, Encoding::Utf16), 2);
    }

    #[test]
    fn column_inside_scalar_rounds_down() {
        assert_eq!(from_lsp_column("😀x", 1, Encoding::Utf16), 0);
        assert_eq!(from_lsp_column("😀x", 3, Encoding::Utf8), 0);
        assert_eq!(offset("😀x", 0, 1, Encoding::Utf16), Some(0));
    }

    #[test]
    fn positions_and_offsets() {
        assert_eq!(to_lsp_position(TEXT, 1, 1, Encoding::Utf16), Some((1, 2)));
        assert_eq!(to_lsp_position(TEXT, 9, 0, Encoding::Utf16), None);
        assert_eq!(offset(TEXT, 1, 2, Encoding::Utf16), Some(8));
        assert_eq!(offset(TEXT, 1, 4, Encoding::Utf8), Some(8));
        assert_eq!(offset(TEXT, 1, 1, Encoding::Utf32), Some(8));
        assert_eq!(offset(TEXT, 1, 99, Encoding::Utf16), Some(9));
        assert_eq!(offset(TEXT, 2, 0, Encoding::Utf16), Some(10));
        assert_eq!(offset(TEXT, 4, 0, Encoding::Utf16), None);
    }
}
