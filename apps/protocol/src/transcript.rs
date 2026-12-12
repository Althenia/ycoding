use crate::{contract_hash::sha256, domain_json};

pub fn segment_revision(bytes: &[u8]) -> String {
    let mut result = String::with_capacity(64);
    for byte in sha256(bytes) {
        use std::fmt::Write as _;
        write!(result, "{byte:02x}").expect("string write is infallible");
    }
    result
}

pub fn message_segments(bytes: &[u8]) -> Vec<&[u8]> {
    let mut boundaries = vec![0];
    if fields("ycoding.v5.Session_Message_Info", bytes, 0, &mut boundaries).is_none() {
        return vec![bytes];
    }
    boundaries.push(bytes.len());
    boundaries.dedup();
    boundaries
        .windows(2)
        .map(|offset| &bytes[offset[0]..offset[1]])
        .collect()
}

fn fields(name: &str, bytes: &[u8], start: usize, boundaries: &mut Vec<usize>) -> Option<()> {
    const LARGE_FIELD: usize = 4096;
    if bytes.len() < LARGE_FIELD {
        return Some(());
    }
    let schema = domain_json::message(name)?;
    let mut rest = bytes;
    while !rest.is_empty() {
        let tag = prost::encoding::decode_varint(&mut rest).ok()?;
        let kind = tag & 7;
        let len = match kind {
            0 => {
                prost::encoding::decode_varint(&mut rest).ok()?;
                continue;
            }
            1 => 8,
            2 => usize::try_from(prost::encoding::decode_varint(&mut rest).ok()?).ok()?,
            5 => 4,
            _ => return None,
        };
        let (payload, after) = rest.split_at_checked(len)?;
        let offset = start + bytes.len() - rest.len();
        if kind == 2 && len >= LARGE_FIELD {
            boundaries.push(offset);
            let field = schema
                .fields
                .iter()
                .find(|field| u64::from(field.tag) == tag >> 3)?;
            if field.kind == 11 {
                fields(field.target, payload, offset, boundaries)?;
            }
            boundaries.push(offset + len);
        }
        rest = after;
    }
    Some(())
}
