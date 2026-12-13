use ycoding_store::{IndexDefinition, TableDeclaration, upgrade::before_read_projections};

mod historical;
#[allow(unused_imports)]
pub use historical::*;

#[allow(dead_code)]
pub fn unwrap_framed(bytes: &[u8]) -> Vec<u8> {
    use std::io::Read;
    let (&tag, payload) = bytes.split_first().expect("framed record tag");
    if tag & 0x80 == 0 {
        return bytes.to_vec();
    }
    let mut out = vec![tag & !0x80];
    flate2::read::DeflateDecoder::new(payload)
        .read_to_end(&mut out)
        .expect("valid deflate framed record");
    out
}
