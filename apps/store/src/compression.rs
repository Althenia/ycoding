use crate::Error;
use flate2::{Compression, read::DeflateDecoder, write::DeflateEncoder};
use std::{
    borrow::Cow,
    io::{Read, Write},
};

pub(crate) const COMPRESSED_FLAG: u8 = 0x80;
const MIN_COMPRESS_BYTES: usize = 256;
const MAX_COMPRESS_BYTES: usize = 8 * 1024 * 1024;
pub(crate) const SAVED_BYTES: usize = 128 * 1024 * 1024;
const MAX_DECOMPRESSED_BYTES: u64 = 1024 * 1024 * 1024;

pub fn encode_framed(version: u8, body: &[u8]) -> Result<Vec<u8>, Error> {
    debug_assert_eq!(version & COMPRESSED_FLAG, 0);
    if body.len() > SAVED_BYTES {
        return Err(Error::Rejected("record exceeds the 128 MiB saving limit"));
    }
    if (MIN_COMPRESS_BYTES..=MAX_COMPRESS_BYTES).contains(&body.len()) {
        let mut out = Vec::with_capacity(1 + body.len() / 2);
        out.push(version | COMPRESSED_FLAG);
        let mut encoder = DeflateEncoder::new(out, Compression::fast());
        if encoder.write_all(body).is_ok()
            && let Ok(compressed) = encoder.finish()
            && compressed.len() < 1 + body.len()
        {
            return Ok(compressed);
        }
    }
    let mut out = Vec::with_capacity(1 + body.len());
    out.push(version);
    out.extend_from_slice(body);
    Ok(out)
}

pub fn decode_framed(input: &[u8]) -> Result<(u8, Cow<'_, [u8]>), Error> {
    decode_framed_bounded(input, MAX_DECOMPRESSED_BYTES)
}

pub(crate) fn decode_framed_bounded(
    input: &[u8],
    max_decompressed_bytes: u64,
) -> Result<(u8, Cow<'_, [u8]>), Error> {
    let (&tag, payload) = input
        .split_first()
        .ok_or(Error::Incompatible("empty framed record"))?;
    if tag & COMPRESSED_FLAG == 0 {
        if payload.len() as u64 > max_decompressed_bytes {
            return Err(Error::Incompatible("framed record exceeds size limit"));
        }
        return Ok((tag, Cow::Borrowed(payload)));
    }
    let version = tag & !COMPRESSED_FLAG;
    let mut decoder = DeflateDecoder::new(payload);
    let mut out = Vec::new();
    (&mut decoder)
        .take(max_decompressed_bytes.saturating_add(1))
        .read_to_end(&mut out)
        .map_err(|_| Error::Incompatible("corrupt compressed record"))?;
    if out.len() as u64 > max_decompressed_bytes {
        return Err(Error::Incompatible(
            "decompressed record exceeds size limit",
        ));
    }
    if decoder.total_in() as usize != payload.len() {
        return Err(Error::Incompatible("trailing compressed record bytes"));
    }
    Ok((version, Cow::Owned(out)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_very_large_payload_is_saved_without_spending_time_on_compression() {
        for (length, compressed) in [(MAX_COMPRESS_BYTES, true), (MAX_COMPRESS_BYTES + 1, false)] {
            let body = vec![b'a'; length];
            let encoded = encode_framed(3, &body).unwrap();
            assert_eq!(encoded[0] & COMPRESSED_FLAG != 0, compressed);
            assert_eq!(encoded.len() == length + 1, !compressed);
            let (version, read) = decode_framed(&encoded).unwrap();
            assert_eq!((version, read.as_ref()), (3, body.as_slice()));
        }
    }

    #[test]
    fn small_or_incompressible_payloads_stay_uncompressed_and_compressible_shrink() {
        let small = vec![b'a'; MIN_COMPRESS_BYTES - 1];
        let encoded = encode_framed(1, &small).unwrap();
        assert_eq!(encoded[0], 1);
        assert_eq!(encoded.len(), 1 + small.len());
        let (version, body) = decode_framed(&encoded).unwrap();
        assert_eq!(version, 1);
        assert_eq!(body.as_ref(), small.as_slice());

        let compressible =
            b"{\"role\":\"assistant\",\"content\":\"repeated tool output\"}".repeat(64);
        let encoded = encode_framed(2, &compressible).unwrap();
        assert_eq!(encoded[0], 2 | COMPRESSED_FLAG);
        assert!(encoded.len() < compressible.len() / 4);
        let (version, body) = decode_framed(&encoded).unwrap();
        assert_eq!(version, 2);
        assert_eq!(body.as_ref(), compressible.as_slice());

        let mut incompressible = Vec::with_capacity(512);
        let mut state: u64 = 0x9e37_79b9_7f4a_7c15;
        for _ in 0..512 {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            incompressible.push(state as u8);
        }
        let encoded = encode_framed(1, &incompressible).unwrap();
        assert_eq!(encoded[0], 1);
        let (version, body) = decode_framed(&encoded).unwrap();
        assert_eq!(version, 1);
        assert_eq!(body.as_ref(), incompressible.as_slice());
    }

    #[test]
    fn decodes_legacy_uncompressed_tags_and_rejects_corrupt_trailing_or_oversized() {
        let mut legacy = vec![1];
        legacy.extend_from_slice(&vec![b'z'; 1024]);
        let (version, body) = decode_framed(&legacy).unwrap();
        assert_eq!(version, 1);
        assert_eq!(body.len(), 1024);

        assert!(decode_framed(&[]).is_err());
        assert!(decode_framed(&[1 | COMPRESSED_FLAG]).is_err());

        let payload = vec![b'x'; 1024];
        let mut compressed = encode_framed(1, &payload).unwrap();
        assert_eq!(compressed[0], 1 | COMPRESSED_FLAG);
        assert!(decode_framed(&compressed[..compressed.len() - 1]).is_err());

        compressed.push(0);
        assert!(decode_framed(&compressed).is_err());

        let compressed = encode_framed(1, &payload).unwrap();
        assert!(decode_framed_bounded(&compressed, 512).is_err());
        assert_eq!(
            decode_framed_bounded(&compressed, 1024).unwrap().1.as_ref(),
            payload.as_slice()
        );
    }

    #[test]
    fn saving_stops_at_the_limit_and_reading_accepts_what_older_versions_saved() {
        let largest = vec![b'x'; SAVED_BYTES];
        let saved = encode_framed(1, &largest).unwrap();
        assert!(decode_framed_bounded(&saved, 128 * 1024 * 1024).is_ok());

        let mut older = vec![b'x'; SAVED_BYTES + 1];
        assert!(matches!(encode_framed(1, &older), Err(Error::Rejected(_))));
        older.insert(0, 1);
        assert_eq!(decode_framed(&older).unwrap().1.len(), SAVED_BYTES + 1);
    }
}
