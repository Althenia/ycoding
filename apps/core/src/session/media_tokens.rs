const IMAGE_TOKENS: i64 = 1_600;
const IMAGE_TOKENS_MAX: i64 = 4_800;
const IMAGE_TOKENS_MIN: i64 = 85;
const PAGE_TOKENS: i64 = 2_000;
const PAGE_BYTES: usize = 50_000;
const PAGES_MAX: usize = 100;
const HEADER_CHARACTERS: usize = 64 * 1024;

pub(super) fn sent(mime: &str, data: &str) -> i64 {
    if data.is_empty() {
        return 0;
    }
    if let Some((declared, data)) = inline(data) {
        return encoded(declared, data);
    }
    if data.contains("://") {
        return IMAGE_TOKENS;
    }
    encoded(mime, data)
}

pub(super) fn inline(uri: &str) -> Option<(&str, &str)> {
    uri.strip_prefix("data:")?.split_once(";base64,")
}

fn encoded(mime: &str, data: &str) -> i64 {
    let end = data.len().min(HEADER_CHARACTERS) / 4 * 4;
    let bytes = data
        .get(..end)
        .map(crate::resources::image::decode_base64)
        .unwrap_or_default();
    of(mime, &bytes, data.len() / 4 * 3)
}

pub(super) fn of(mime: &str, head: &[u8], length: usize) -> i64 {
    let bytes = length as i64;
    if mime.starts_with("image/") {
        return dimensions(head).map_or(IMAGE_TOKENS, |(width, height)| {
            (i64::from(width).saturating_mul(i64::from(height)) / 750)
                .clamp(IMAGE_TOKENS_MIN, IMAGE_TOKENS_MAX)
        });
    }
    if mime == "application/pdf" {
        return PAGE_TOKENS * length.div_ceil(PAGE_BYTES).clamp(1, PAGES_MAX) as i64;
    }
    if mime.starts_with("text/") {
        return bytes / 4;
    }
    if mime.starts_with("audio/") {
        return bytes / 500;
    }
    if mime.starts_with("video/") {
        return bytes / 1_000;
    }
    IMAGE_TOKENS
}

fn dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    let big = |at: usize| Some(u32::from_be_bytes(bytes.get(at..at + 4)?.try_into().ok()?));
    let short = |at: usize| {
        Some(u32::from(u16::from_be_bytes(
            bytes.get(at..at + 2)?.try_into().ok()?,
        )))
    };
    let little = |at: usize| {
        Some(u32::from(u16::from_le_bytes(
            bytes.get(at..at + 2)?.try_into().ok()?,
        )))
    };
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Some((big(16)?, big(20)?));
    }
    if bytes.starts_with(b"GIF8") {
        return Some((little(6)?, little(8)?));
    }
    if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        return match bytes.get(12..16)? {
            b"VP8X" => {
                let side = |at: usize| {
                    let part = bytes.get(at..at + 3)?;
                    Some(u32::from_le_bytes([part[0], part[1], part[2], 0]) + 1)
                };
                Some((side(24)?, side(27)?))
            }
            b"VP8 " => Some((little(26)? & 0x3fff, little(28)? & 0x3fff)),
            b"VP8L" => {
                let bits = u32::from_le_bytes(bytes.get(21..25)?.try_into().ok()?);
                Some(((bits & 0x3fff) + 1, ((bits >> 14) & 0x3fff) + 1))
            }
            _ => None,
        };
    }
    if !bytes.starts_with(&[0xff, 0xd8]) {
        return None;
    }
    let mut at = 2;
    while *bytes.get(at)? == 0xff {
        let marker = *bytes.get(at + 1)?;
        if matches!(marker, 0xc0..=0xcf) && !matches!(marker, 0xc4 | 0xc8 | 0xcc) {
            return Some((short(at + 7)?, short(at + 5)?));
        }
        at += 2 + short(at + 2)? as usize;
    }
    None
}
