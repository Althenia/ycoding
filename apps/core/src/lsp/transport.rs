use crate::resources::mcp::protocol::JsonRpcMessage;
use std::{fmt, io};

pub(crate) const MAX_FRAME_BYTES: usize = 64 * 1024 * 1024;
const MAX_HEADER_BYTES: usize = 8 * 1024;

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum FrameError {
    Header(String),
    TooLarge(usize),
}

impl fmt::Display for FrameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Header(reason) => write!(f, "invalid LSP header: {reason}"),
            Self::TooLarge(length) => write!(f, "LSP message of {length} bytes exceeds the limit"),
        }
    }
}

impl From<FrameError> for io::Error {
    fn from(error: FrameError) -> Self {
        io::Error::new(io::ErrorKind::InvalidData, error.to_string())
    }
}

pub(crate) fn encode(message: &JsonRpcMessage) -> io::Result<Vec<u8>> {
    let body = serde_json::to_vec(message).map_err(io::Error::other)?;
    let mut frame = format!("Content-Length: {}\r\n\r\n", body.len()).into_bytes();
    frame.extend_from_slice(&body);
    Ok(frame)
}

#[derive(Default)]
pub(crate) struct Decoder {
    buffer: Vec<u8>,
    start: usize,
}

impl Decoder {
    pub(crate) fn push(&mut self, bytes: &[u8]) {
        if self.start > 0 && self.start == self.buffer.len() {
            self.buffer.clear();
            self.start = 0;
        } else if self.start > MAX_HEADER_BYTES && self.start * 2 > self.buffer.len() {
            self.buffer.drain(..self.start);
            self.start = 0;
        }
        self.buffer.extend_from_slice(bytes);
    }

    pub(crate) fn next_frame(&mut self) -> Result<Option<Vec<u8>>, FrameError> {
        let pending = &self.buffer[self.start..];
        let Some(end) = pending.windows(4).position(|window| window == b"\r\n\r\n") else {
            if pending.len() > MAX_HEADER_BYTES {
                return Err(FrameError::Header("header block is too long".into()));
            }
            return Ok(None);
        };
        if end > MAX_HEADER_BYTES {
            return Err(FrameError::Header("header block is too long".into()));
        }
        let header = std::str::from_utf8(&pending[..end])
            .map_err(|_| FrameError::Header("header is not UTF-8".into()))?;
        let mut length = None;
        for line in header.split("\r\n") {
            let Some((name, value)) = line.split_once(':') else {
                return Err(FrameError::Header(format!("malformed line `{line}`")));
            };
            if name.trim().eq_ignore_ascii_case("content-length") {
                length =
                    Some(value.trim().parse::<usize>().map_err(|_| {
                        FrameError::Header("Content-Length is not a number".into())
                    })?);
            }
        }
        let length = length.ok_or_else(|| FrameError::Header("missing Content-Length".into()))?;
        if length > MAX_FRAME_BYTES {
            return Err(FrameError::TooLarge(length));
        }
        let body_start = end + 4;
        if pending.len() < body_start + length {
            return Ok(None);
        }
        let body = pending[body_start..body_start + length].to_vec();
        self.start += body_start + length;
        Ok(Some(body))
    }
}

pub(crate) fn decode(body: &[u8]) -> serde_json::Result<JsonRpcMessage> {
    serde_json::from_slice(body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::resources::mcp::protocol::RequestId;
    use serde_json::json;

    #[test]
    fn encode_prefixes_the_exact_byte_length_of_multibyte_bodies() {
        let message = JsonRpcMessage::notification("x", Some(json!({"t": "é😀"})));
        let frame = encode(&message).unwrap();
        let split = frame.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
        let header = std::str::from_utf8(&frame[..split]).unwrap();
        let body = &frame[split + 4..];
        assert_eq!(header, format!("Content-Length: {}", body.len()));
        assert_eq!(decode(body).unwrap(), message);
    }

    #[test]
    fn decoder_reassembles_fragments_and_back_to_back_frames() {
        let first = encode(&JsonRpcMessage::request(RequestId::Number(1), "a", None)).unwrap();
        let second = encode(&JsonRpcMessage::notification("b", None)).unwrap();
        let mut stream = first.clone();
        stream.extend_from_slice(&second);
        let mut decoder = Decoder::default();
        let mut frames = Vec::new();
        for byte in &stream {
            decoder.push(std::slice::from_ref(byte));
            while let Some(frame) = decoder.next_frame().unwrap() {
                frames.push(decode(&frame).unwrap());
            }
        }
        assert_eq!(frames.len(), 2);
        assert!(matches!(&frames[0], JsonRpcMessage::Request(r) if r.method == "a"));
        assert!(matches!(&frames[1], JsonRpcMessage::Notification(n) if n.method == "b"));
    }

    #[test]
    fn decoder_accepts_extra_headers_and_case_insensitive_names() {
        let mut decoder = Decoder::default();
        decoder.push(
            b"content-type: application/vscode-jsonrpc; charset=utf-8\r\ncontent-length: 2\r\n\r\n{}",
        );
        assert_eq!(decoder.next_frame().unwrap(), Some(b"{}".to_vec()));
        assert_eq!(decoder.next_frame().unwrap(), None);
    }

    #[test]
    fn decoder_rejects_missing_oversized_and_malformed_headers() {
        let mut decoder = Decoder::default();
        decoder.push(b"Foo: bar\r\n\r\n");
        assert!(matches!(decoder.next_frame(), Err(FrameError::Header(_))));
        let mut decoder = Decoder::default();
        decoder.push(format!("Content-Length: {}\r\n\r\n", MAX_FRAME_BYTES + 1).as_bytes());
        assert_eq!(
            decoder.next_frame(),
            Err(FrameError::TooLarge(MAX_FRAME_BYTES + 1))
        );
        let mut decoder = Decoder::default();
        decoder.push(&vec![b'a'; MAX_HEADER_BYTES + 1]);
        assert!(matches!(decoder.next_frame(), Err(FrameError::Header(_))));
        let mut decoder = Decoder::default();
        decoder.push(b"Content-Length: x\r\n\r\n");
        assert!(matches!(decoder.next_frame(), Err(FrameError::Header(_))));
    }
}
