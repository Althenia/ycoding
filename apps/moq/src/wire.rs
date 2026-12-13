use crate::transport::TransportRecvStream;
use crate::{MAX_PRIORITY, Mapping, REQUEST_ERROR_DOES_NOT_EXIST, REQUEST_ERROR_NOT_SUPPORTED};
use bytes::{Buf, BufMut, Bytes, BytesMut};

pub(crate) const CLIENT_SETUP: u64 = 0x20;
pub(crate) const SERVER_SETUP: u64 = 0x21;
pub(crate) const REQUEST_UPDATE: u64 = 0x02;
pub(crate) const SUBSCRIBE: u64 = 0x03;
pub(crate) const SUBSCRIBE_OK: u64 = 0x04;
pub(crate) const REQUEST_ERROR: u64 = 0x05;
pub(crate) const PUBLISH_NAMESPACE: u64 = 0x06;
pub(crate) const REQUEST_OK: u64 = 0x07;
pub(crate) const NAMESPACE: u64 = 0x08;
pub(crate) const PUBLISH_NAMESPACE_DONE: u64 = 0x09;
pub(crate) const UNSUBSCRIBE: u64 = 0x0a;
pub(crate) const PUBLISH_DONE: u64 = 0x0b;
pub(crate) const PUBLISH_NAMESPACE_CANCEL: u64 = 0x0c;
pub(crate) const TRACK_STATUS: u64 = 0x0d;
pub(crate) const GOAWAY: u64 = 0x10;
pub(crate) const SUBSCRIBE_NAMESPACE: u64 = 0x11;
pub(crate) const UNSUBSCRIBE_NAMESPACE: u64 = 0x14;
pub(crate) const MAX_REQUEST_ID: u64 = 0x15;
pub(crate) const FETCH: u64 = 0x16;
pub(crate) const FETCH_CANCEL: u64 = 0x17;
pub(crate) const REQUESTS_BLOCKED: u64 = 0x1a;
pub(crate) const PUBLISH: u64 = 0x1d;

pub(crate) const NOT_SUPPORTED: u64 = REQUEST_ERROR_NOT_SUPPORTED;
pub(crate) const DOES_NOT_EXIST: u64 = REQUEST_ERROR_DOES_NOT_EXIST;

pub(crate) const LEGACY_NAMESPACE_PARTS: [&str; 2] = ["ycoding", "v5"];
pub(crate) const TRACKS_NAMESPACE_PARTS: [&str; 3] = ["ycoding", "v5", "tracks"];
pub(crate) const REQUEST_LIMIT: u64 = 64;
pub(crate) const SUBGROUP_HEADER_ZERO: u64 = 0x10;
pub(crate) const SUBGROUP_HEADER_EXPLICIT: u64 = 0x14;

const PARAM_MAX_REQUEST_ID: u64 = 0x02;
const PARAM_AUTHORIZATION_TOKEN: u64 = 0x03;
const TOKEN_USE_VALUE: u64 = 0x03;
const TOKEN_OUT_OF_BAND: u64 = 0x00;
pub(crate) const PARAM_FORWARD: u64 = 0x10;
pub(crate) const PARAM_DELIVERY: u64 = 0x594302;
pub(crate) const EXTENSION_BYTES: u64 = 64 * 1024;
const CONTROL_BYTES: usize = 65_535;
const READ_AHEAD: usize = 4096;

#[derive(Debug)]
pub(crate) struct Malformed;

pub(crate) fn namespace_for(mapping: Mapping) -> &'static [&'static str] {
    match mapping {
        Mapping::Legacy => &LEGACY_NAMESPACE_PARTS,
        Mapping::Tracks => &TRACKS_NAMESPACE_PARTS,
    }
}

pub(crate) fn varint(buffer: &mut BytesMut, value: u64) {
    match value {
        0..=0x3f => buffer.put_u8(value as u8),
        0x40..=0x3fff => buffer.put_u16(0x4000 | value as u16),
        0x4000..=0x3fff_ffff => buffer.put_u32(0x8000_0000 | value as u32),
        _ => buffer.put_u64(0xc000_0000_0000_0000 | value),
    }
}

fn sized(buffer: &mut BytesMut, bytes: &[u8]) {
    varint(buffer, bytes.len() as u64);
    buffer.put_slice(bytes);
}

fn namespace(buffer: &mut BytesMut, parts: &[&str]) {
    varint(buffer, parts.len() as u64);
    for part in parts {
        sized(buffer, part.as_bytes());
    }
}

fn encode_message(kind: u64, capacity: usize, write_body: impl FnOnce(&mut BytesMut)) -> Bytes {
    let mut buffer = BytesMut::with_capacity(capacity + 10);
    varint(&mut buffer, kind);
    let len_offset = buffer.len();
    buffer.put_u16(0);
    let body_start = buffer.len();
    write_body(&mut buffer);
    let body_len = (buffer.len() - body_start) as u16;
    buffer[len_offset..body_start].copy_from_slice(&body_len.to_be_bytes());
    buffer.freeze()
}

pub(crate) fn client_setup(token: Option<&[u8]>) -> Bytes {
    let extra = token.map_or(0, |token| token.len() + 12);
    encode_message(CLIENT_SETUP, 16 + extra, |body| {
        varint(body, if token.is_some() { 2 } else { 1 });
        varint(body, PARAM_MAX_REQUEST_ID);
        varint(body, REQUEST_LIMIT);
        if let Some(token) = token {
            let mut value = BytesMut::with_capacity(token.len() + 2);
            varint(&mut value, TOKEN_USE_VALUE);
            varint(&mut value, TOKEN_OUT_OF_BAND);
            value.put_slice(token);
            varint(body, PARAM_AUTHORIZATION_TOKEN - PARAM_MAX_REQUEST_ID);
            sized(body, &value);
        }
    })
}

pub(crate) fn server_setup() -> Bytes {
    encode_message(SERVER_SETUP, 16, |body| {
        varint(body, 1);
        varint(body, PARAM_MAX_REQUEST_ID);
        varint(body, REQUEST_LIMIT);
    })
}

pub(crate) fn subscribe(request: u64, parts: &[&str], track: &str) -> Bytes {
    subscribe_with_receipts(request, parts, track, false)
}

pub(crate) fn subscribe_with_receipts(
    request: u64,
    parts: &[&str],
    track: &str,
    receipts: bool,
) -> Bytes {
    let ns_len: usize = parts.iter().map(|part| part.len() + 2).sum();
    encode_message(SUBSCRIBE, 24 + ns_len + track.len(), |body| {
        varint(body, request);
        namespace(body, parts);
        sized(body, track.as_bytes());
        varint(body, if receipts { 2 } else { 1 });
        varint(body, PARAM_FORWARD);
        varint(body, 1);
        if receipts {
            varint(body, PARAM_DELIVERY - PARAM_FORWARD);
            varint(body, 1);
        }
    })
}

pub(crate) fn subscribe_ok(request: u64, alias: u64) -> Bytes {
    encode_message(SUBSCRIBE_OK, 20, |body| {
        varint(body, request);
        varint(body, alias);
        varint(body, 0);
    })
}

pub(crate) fn unsubscribe(request: u64) -> Bytes {
    encode_message(UNSUBSCRIBE, 8, |body| {
        varint(body, request);
    })
}

pub(crate) fn publish_done(request: u64, code: u64, stream_count: u64, reason: &str) -> Bytes {
    encode_message(PUBLISH_DONE, 28 + reason.len(), |body| {
        varint(body, request);
        varint(body, code);
        varint(body, stream_count);
        sized(body, reason.as_bytes());
    })
}

pub(crate) fn subscribe_namespace(request: u64, prefix: &[&str]) -> Bytes {
    let ns_len: usize = prefix.iter().map(|part| part.len() + 2).sum();
    encode_message(SUBSCRIBE_NAMESPACE, 16 + ns_len, |body| {
        varint(body, request);
        namespace(body, prefix);
        varint(body, 1);
        varint(body, 0);
    })
}

pub(crate) fn request_error(request: u64, code: u64, reason: &str) -> Bytes {
    encode_message(REQUEST_ERROR, 24 + reason.len(), |body| {
        varint(body, request);
        varint(body, code);
        varint(body, 0);
        sized(body, reason.as_bytes());
    })
}

pub(crate) fn request_ok(request: u64) -> Bytes {
    encode_message(REQUEST_OK, 12, |body| {
        varint(body, request);
        varint(body, 0);
    })
}

pub(crate) fn advertised(suffix: &[&str]) -> Bytes {
    let ns_len: usize = suffix.iter().map(|part| part.len() + 2).sum();
    encode_message(NAMESPACE, 8 + ns_len, |body| {
        namespace(body, suffix);
    })
}

pub(crate) fn max_request_id(limit: u64) -> Bytes {
    encode_message(MAX_REQUEST_ID, 8, |body| {
        varint(body, limit);
    })
}

pub(crate) fn requests_blocked(limit: u64) -> Bytes {
    encode_message(REQUESTS_BLOCKED, 8, |body| {
        varint(body, limit);
    })
}

pub(crate) fn subgroup_header(alias: u64, subgroup: u64, priority: u8) -> Bytes {
    let mut buffer = BytesMut::with_capacity(32);
    if subgroup == 0 {
        varint(&mut buffer, SUBGROUP_HEADER_ZERO);
        varint(&mut buffer, alias);
        varint(&mut buffer, 0);
    } else {
        varint(&mut buffer, SUBGROUP_HEADER_EXPLICIT);
        varint(&mut buffer, alias);
        varint(&mut buffer, 0);
        varint(&mut buffer, subgroup);
    }
    buffer.put_u8(priority.min(MAX_PRIORITY));
    buffer.freeze()
}

pub(crate) fn object_header(buffer: &mut BytesMut, length: usize) {
    varint(buffer, 0);
    varint(buffer, length as u64);
}

pub(crate) struct Body(pub(crate) Bytes);

pub(crate) enum Param {
    Int(u64),
    Bytes(Bytes),
}

impl Body {
    pub(crate) fn varint(&mut self) -> Result<u64, Malformed> {
        let first = *self.0.first().ok_or(Malformed)?;
        let width = 1usize << (first >> 6);
        if self.0.len() < width {
            return Err(Malformed);
        }
        let mut value = u64::from(first & 0x3f);
        for byte in &self.0[1..width] {
            value = (value << 8) | u64::from(*byte);
        }
        self.0.advance(width);
        Ok(value)
    }

    fn take(&mut self, length: u64) -> Result<Bytes, Malformed> {
        let length = usize::try_from(length).map_err(|_| Malformed)?;
        if self.0.len() < length {
            return Err(Malformed);
        }
        Ok(self.0.split_to(length))
    }

    pub(crate) fn sized(&mut self) -> Result<Bytes, Malformed> {
        let length = self.varint()?;
        self.take(length)
    }

    pub(crate) fn namespace(&mut self) -> Result<Vec<Bytes>, Malformed> {
        let count = self.varint()?;
        if count > 32 {
            return Err(Malformed);
        }
        (0..count).map(|_| self.sized()).collect()
    }

    pub(crate) fn params(&mut self) -> Result<Vec<(u64, Param)>, Malformed> {
        let count = self.varint()?;
        if count > 64 {
            return Err(Malformed);
        }
        let mut key = 0u64;
        (0..count)
            .map(|_| {
                key = key.checked_add(self.varint()?).ok_or(Malformed)?;
                let value = if key % 2 == 1 {
                    Param::Bytes(self.sized()?)
                } else {
                    Param::Int(self.varint()?)
                };
                Ok((key, value))
            })
            .collect()
    }

    pub(crate) fn end(&self) -> Result<(), Malformed> {
        if self.0.is_empty() {
            Ok(())
        } else {
            Err(Malformed)
        }
    }
}

pub(crate) struct Setup {
    pub(crate) max_request: u64,
    pub(crate) token: Option<Vec<u8>>,
}

pub(crate) fn parse_setup(body: Bytes) -> Result<Setup, Malformed> {
    let mut body = Body(body);
    let mut setup = Setup {
        max_request: 0,
        token: None,
    };
    for (key, value) in body.params()? {
        match (key, value) {
            (PARAM_MAX_REQUEST_ID, Param::Int(value)) => setup.max_request = value,
            (PARAM_AUTHORIZATION_TOKEN, Param::Bytes(value)) => {
                let mut token = Body(value);
                if token.varint()? != TOKEN_USE_VALUE {
                    return Err(Malformed);
                }
                token.varint()?;
                setup.token = Some(token.0.to_vec());
            }
            _ => {}
        }
    }
    body.end()?;
    Ok(setup)
}

pub(crate) fn parse_request_error(mut body: Body) -> Result<(u64, u64, String), Malformed> {
    let request = body.varint()?;
    let code = body.varint()?;
    let _retry_interval = body.varint()?;
    let reason = String::from_utf8_lossy(&body.sized()?).into_owned();
    body.end()?;
    Ok((request, code, reason))
}

pub(crate) fn parse_publish_done(mut body: Body) -> Result<(u64, u64, u64, String), Malformed> {
    let request = body.varint()?;
    let code = body.varint()?;
    let stream_count = body.varint()?;
    let reason = String::from_utf8_lossy(&body.sized()?).into_owned();
    body.end()?;
    Ok((request, code, stream_count, reason))
}

pub(crate) fn parse_unsubscribe(mut body: Body) -> Result<u64, Malformed> {
    let request = body.varint()?;
    body.end()?;
    Ok(request)
}

pub(crate) fn parse_max_request_id(mut body: Body) -> Result<u64, Malformed> {
    let limit = body.varint()?;
    body.end()?;
    Ok(limit)
}

pub(crate) fn parse_requests_blocked(mut body: Body) -> Result<u64, Malformed> {
    let limit = body.varint()?;
    body.end()?;
    Ok(limit)
}

fn matches_namespace(parts: &[Bytes], expected: &[&str]) -> bool {
    parts.len() == expected.len()
        && parts
            .iter()
            .zip(expected)
            .all(|(part, expected)| part.as_ref() == expected.as_bytes())
}

pub(crate) fn is_legacy_namespace(parts: &[Bytes]) -> bool {
    matches_namespace(parts, &LEGACY_NAMESPACE_PARTS)
}

pub(crate) fn is_tracks_namespace(parts: &[Bytes]) -> bool {
    matches_namespace(parts, &TRACKS_NAMESPACE_PARTS)
}

pub(crate) fn matching_namespaces(
    prefix: &[Bytes],
    allow_tracks: bool,
) -> Vec<&'static [&'static str]> {
    let candidates: &[&[&str]] = if allow_tracks {
        &[&TRACKS_NAMESPACE_PARTS, &LEGACY_NAMESPACE_PARTS]
    } else {
        &[&LEGACY_NAMESPACE_PARTS]
    };
    candidates
        .iter()
        .filter(|candidate| {
            prefix.len() <= candidate.len()
                && prefix
                    .iter()
                    .zip(candidate.iter())
                    .all(|(part, expected)| part.as_ref() == expected.as_bytes())
        })
        .map(|candidate| &candidate[prefix.len()..])
        .collect()
}

pub(crate) struct Reader<R> {
    stream: R,
    buffer: BytesMut,
}

pub(crate) enum ReadError<E> {
    Malformed,
    Finished,
    Transport(E),
}

impl<E> From<Malformed> for ReadError<E> {
    fn from(_: Malformed) -> Self {
        Self::Malformed
    }
}

impl<R: TransportRecvStream> Reader<R> {
    pub(crate) fn new(stream: R) -> Self {
        Self {
            stream,
            buffer: BytesMut::new(),
        }
    }

    async fn fill(&mut self, length: usize) -> Result<(), ReadError<R::Error>> {
        while self.buffer.len() < length {
            let need = length - self.buffer.len();
            match self
                .stream
                .read_chunk(need.max(READ_AHEAD))
                .await
                .map_err(ReadError::Transport)?
            {
                Some(chunk) => {
                    if chunk.is_empty() {
                        continue;
                    }
                    self.buffer.extend_from_slice(&chunk);
                }
                None => return Err(ReadError::Finished),
            }
        }
        Ok(())
    }

    pub(crate) async fn varint(&mut self) -> Result<u64, ReadError<R::Error>> {
        self.fill(1).await?;
        let width = 1usize << (self.buffer[0] >> 6);
        self.fill(width).await?;
        Ok(Body(self.buffer.split_to(width).freeze()).varint()?)
    }

    pub(crate) async fn varint_or_eof(&mut self) -> Result<Option<u64>, ReadError<R::Error>> {
        while self.buffer.is_empty() {
            match self
                .stream
                .read_chunk(READ_AHEAD)
                .await
                .map_err(ReadError::Transport)?
            {
                Some(chunk) => {
                    if chunk.is_empty() {
                        continue;
                    }
                    self.buffer.extend_from_slice(&chunk);
                }
                None => return Ok(None),
            }
        }
        let width = 1usize << (self.buffer[0] >> 6);
        self.fill(width).await?;
        Ok(Some(Body(self.buffer.split_to(width).freeze()).varint()?))
    }

    pub(crate) async fn skip(&mut self, length: u64) -> Result<(), ReadError<R::Error>> {
        let mut remaining = usize::try_from(length).map_err(|_| ReadError::Malformed)?;
        while remaining > 0 {
            if !self.buffer.is_empty() {
                let take = remaining.min(self.buffer.len());
                self.buffer.advance(take);
                remaining -= take;
                continue;
            }
            let step = remaining.min(8 * 1024);
            self.fill(step).await?;
            self.buffer.advance(step);
            remaining -= step;
        }
        Ok(())
    }

    pub(crate) async fn byte(&mut self) -> Result<u8, ReadError<R::Error>> {
        self.fill(1).await?;
        Ok(self.buffer.split_to(1)[0])
    }

    pub(crate) async fn exact(&mut self, length: usize) -> Result<Bytes, ReadError<R::Error>> {
        if length == 0 {
            return Ok(Bytes::new());
        }
        if self.buffer.len() >= length {
            return Ok(self.buffer.split_to(length).freeze());
        }
        if self.buffer.is_empty() && length >= READ_AHEAD {
            let chunk = self
                .stream
                .read_chunk(length)
                .await
                .map_err(ReadError::Transport)?
                .ok_or(ReadError::Finished)?;
            if chunk.len() == length {
                return Ok(chunk);
            }
            self.buffer.reserve(length);
            self.buffer.extend_from_slice(&chunk);
        }
        self.fill(length).await?;
        Ok(self.buffer.split_to(length).freeze())
    }

    pub(crate) async fn message(&mut self) -> Result<(u64, Bytes), ReadError<R::Error>> {
        let kind = self.varint().await?;
        let length = self.exact(2).await?;
        let length = usize::from(u16::from_be_bytes([length[0], length[1]]));
        if length > CONTROL_BYTES {
            return Err(ReadError::Malformed);
        }
        Ok((kind, self.exact(length).await?))
    }

    pub(crate) fn into_inner(self) -> R {
        self.stream
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Body, Bytes, BytesMut, LEGACY_NAMESPACE_PARTS, MAX_REQUEST_ID, PUBLISH_DONE,
        REQUESTS_BLOCKED, SUBGROUP_HEADER_EXPLICIT, SUBGROUP_HEADER_ZERO, SUBSCRIBE_NAMESPACE,
        TRACKS_NAMESPACE_PARTS, UNSUBSCRIBE, client_setup, is_legacy_namespace,
        is_tracks_namespace, matching_namespaces, max_request_id, parse_max_request_id,
        parse_publish_done, parse_request_error, parse_requests_blocked, parse_setup,
        parse_unsubscribe, publish_done, request_error, requests_blocked, subgroup_header,
        subscribe, subscribe_namespace, unsubscribe, varint,
    };

    #[test]
    fn varints_use_the_quic_encoding_at_every_width() {
        for (value, encoded) in [
            (37u64, vec![0x25]),
            (15_293, vec![0x7b, 0xbd]),
            (494_878_333, vec![0x9d, 0x7f, 0x3e, 0x7d]),
            (
                151_288_809_941_952_652,
                vec![0xc2, 0x19, 0x7c, 0x5e, 0xff, 0x14, 0xe8, 0x8c],
            ),
        ] {
            let mut buffer = BytesMut::new();
            varint(&mut buffer, value);
            assert_eq!(buffer.as_ref(), encoded.as_slice());
            assert_eq!(Body(buffer.freeze()).varint().unwrap(), value);
        }
    }

    #[test]
    fn client_setup_carries_the_authorization_token_by_value() {
        let setup = client_setup(Some(b"Basic eWNvZGluZzpwdw=="));
        assert_eq!(&setup[..3], &[0x20, 0x00, (setup.len() - 3) as u8]);
        let parsed = parse_setup(setup.slice(3..)).unwrap();
        assert_eq!(parsed.max_request, 64);
        assert_eq!(parsed.token.unwrap(), b"Basic eWNvZGluZzpwdw==");
        assert!(
            parse_setup(client_setup(None).slice(3..))
                .unwrap()
                .token
                .is_none()
        );
    }

    #[test]
    fn subscribe_carries_only_forward() {
        let message = subscribe(0, &LEGACY_NAMESPACE_PARTS, "responder");
        let mut body = Body(message.slice(3..));
        assert_eq!(body.varint().unwrap(), 0);
        let namespace = body.namespace().unwrap();
        assert!(is_legacy_namespace(&namespace));
        assert_eq!(body.sized().unwrap().as_ref(), b"responder");
        let params = body.params().unwrap();
        assert!(matches!(params.as_slice(), [(0x10, super::Param::Int(1))]));
        body.end().unwrap();

        let tracks = subscribe(2, &TRACKS_NAMESPACE_PARTS, "control");
        let mut body = Body(tracks.slice(3..));
        assert_eq!(body.varint().unwrap(), 2);
        let namespace = body.namespace().unwrap();
        assert!(is_tracks_namespace(&namespace));
        assert_eq!(body.sized().unwrap().as_ref(), b"control");
    }

    #[test]
    fn subgroup_headers_encode_zero_and_explicit_subgroups_with_priority() {
        let zero = subgroup_header(5, 0, 1);
        assert_eq!(zero.as_ref(), &[SUBGROUP_HEADER_ZERO as u8, 5, 0, 1]);

        let explicit = subgroup_header(5, 7, 2);
        assert_eq!(
            explicit.as_ref(),
            &[SUBGROUP_HEADER_EXPLICIT as u8, 5, 0, 7, 2]
        );

        let clamped = subgroup_header(1, 0, 99);
        assert_eq!(clamped.as_ref(), &[SUBGROUP_HEADER_ZERO as u8, 1, 0, 3]);
    }

    #[test]
    fn control_codecs_round_trip_subscribe_namespace_publish_done_unsubscribe_and_limits() {
        let ns = subscribe_namespace(0, &TRACKS_NAMESPACE_PARTS);
        assert_eq!(ns[0], SUBSCRIBE_NAMESPACE as u8);
        let mut body = Body(ns.slice(3..));
        assert_eq!(body.varint().unwrap(), 0);
        assert!(is_tracks_namespace(&body.namespace().unwrap()));
        assert_eq!(body.varint().unwrap(), 1);
        assert!(body.params().unwrap().is_empty());
        body.end().unwrap();

        let done = publish_done(4, 0x6, 3, "slow consumer");
        assert_eq!(done[0], PUBLISH_DONE as u8);
        assert_eq!(
            parse_publish_done(Body(done.slice(3..))).unwrap(),
            (4, 0x6, 3, "slow consumer".into())
        );

        let unsub = unsubscribe(6);
        assert_eq!(unsub[0], UNSUBSCRIBE as u8);
        assert_eq!(parse_unsubscribe(Body(unsub.slice(3..))).unwrap(), 6);

        let err = request_error(8, 0x1, "unauthorized");
        assert_eq!(
            parse_request_error(Body(err.slice(3..))).unwrap(),
            (8, 0x1, "unauthorized".into())
        );

        let max = max_request_id(128);
        assert_eq!(max[0], MAX_REQUEST_ID as u8);
        assert_eq!(parse_max_request_id(Body(max.slice(3..))).unwrap(), 128);

        let blocked = requests_blocked(64);
        assert_eq!(blocked[0], REQUESTS_BLOCKED as u8);
        assert_eq!(
            parse_requests_blocked(Body(blocked.slice(3..))).unwrap(),
            64
        );
    }

    #[test]
    fn matching_namespaces_advertises_tracks_and_legacy_for_prefixes() {
        let p = |parts: &[&str]| -> Vec<Bytes> {
            parts
                .iter()
                .map(|part| Bytes::copy_from_slice(part.as_bytes()))
                .collect()
        };
        assert_eq!(
            matching_namespaces(&p(&[]), true),
            vec![&["ycoding", "v5", "tracks"][..], &["ycoding", "v5"][..]]
        );
        assert_eq!(
            matching_namespaces(&p(&["ycoding"]), true),
            vec![&["v5", "tracks"][..], &["v5"][..]]
        );
        assert_eq!(
            matching_namespaces(&p(&["ycoding", "v5"]), true),
            vec![&["tracks"][..], &[][..]]
        );
        assert_eq!(
            matching_namespaces(&p(&["ycoding", "v5", "tracks"]), true),
            vec![&[] as &[&str]]
        );
        assert!(matching_namespaces(&p(&["ycoding", "v5", "tracks"]), false).is_empty());
        assert_eq!(
            matching_namespaces(&p(&["ycoding", "v5"]), false),
            vec![&[] as &[&str]]
        );
        assert!(matching_namespaces(&p(&["other"]), true).is_empty());
    }

    #[compio::test]
    async fn reader_read_ahead_coalesces_varints_and_handles_trickle_and_eof() {
        use crate::transport::{TransportError, TransportRecvStream};
        use std::collections::VecDeque;

        #[derive(Debug)]
        struct DummyError;
        impl std::fmt::Display for DummyError {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("dummy")
            }
        }
        impl std::error::Error for DummyError {}
        impl TransportError for DummyError {
            fn session_error(&self) -> Option<(u32, String)> {
                None
            }
            fn stream_error(&self) -> Option<u32> {
                None
            }
        }

        struct ChunkStream {
            chunks: VecDeque<Bytes>,
            reads: usize,
        }

        impl TransportRecvStream for ChunkStream {
            type Error = DummyError;

            async fn read_chunk(&mut self, max: usize) -> Result<Option<Bytes>, Self::Error> {
                self.reads += 1;
                let Some(mut front) = self.chunks.pop_front() else {
                    return Ok(None);
                };
                if front.len() > max {
                    let rest = front.split_off(max);
                    self.chunks.push_front(rest);
                }
                Ok(Some(front))
            }

            fn stop(&mut self, _code: u32) {}

            async fn closed(&mut self) -> Result<(), Self::Error> {
                Ok(())
            }
        }

        let mut encoded = BytesMut::new();
        super::object_header(&mut encoded, 5);
        encoded.extend_from_slice(b"hello");
        super::object_header(&mut encoded, 5);
        encoded.extend_from_slice(b"world");
        let combined = encoded.freeze();

        let mut reader = super::Reader::new(ChunkStream {
            chunks: VecDeque::from([combined.clone()]),
            reads: 0,
        });
        assert_eq!(reader.varint_or_eof().await.ok(), Some(Some(0)));
        assert_eq!(reader.varint().await.ok(), Some(5));
        assert_eq!(
            reader.exact(5).await.ok(),
            Some(Bytes::from_static(b"hello"))
        );
        assert_eq!(reader.varint_or_eof().await.ok(), Some(Some(0)));
        assert_eq!(reader.varint().await.ok(), Some(5));
        assert_eq!(
            reader.exact(5).await.ok(),
            Some(Bytes::from_static(b"world"))
        );
        assert_eq!(reader.varint_or_eof().await.ok(), Some(None));
        assert_eq!(reader.into_inner().reads, 2);

        let trickle_chunks: VecDeque<Bytes> = combined
            .iter()
            .map(|byte| Bytes::copy_from_slice(&[*byte]))
            .collect();
        let mut trickle = super::Reader::new(ChunkStream {
            chunks: trickle_chunks,
            reads: 0,
        });
        assert_eq!(trickle.varint_or_eof().await.ok(), Some(Some(0)));
        assert_eq!(trickle.varint().await.ok(), Some(5));
        assert_eq!(
            trickle.exact(5).await.ok(),
            Some(Bytes::from_static(b"hello"))
        );
        assert_eq!(trickle.varint_or_eof().await.ok(), Some(Some(0)));
        assert_eq!(trickle.varint().await.ok(), Some(5));
        assert_eq!(
            trickle.exact(5).await.ok(),
            Some(Bytes::from_static(b"world"))
        );
        assert_eq!(trickle.varint_or_eof().await.ok(), Some(None));
    }
}
