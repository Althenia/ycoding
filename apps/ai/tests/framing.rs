use ycoding_ai::{framing::Sse, provider_error::Reason};

#[test]
fn sse_every_byte_boundary() {
    let bytes = concat!(
        ": keepalive\r\nretry: 1000\r\n\r\ndata: \r\n\r\n",
        "event: message\r\ndata: {\"text\":\"ไทย\"}\r\n\r\n",
        "data: [DONE]\r\n\r\nretry: 2000\n\ndata: first\ndata: second\n\n"
    )
    .as_bytes();
    for index in 0..=bytes.len() {
        let mut parser = Sse::default();
        let mut frames = parser.push(&bytes[..index]);
        frames.extend(parser.push(&bytes[index..]));
        assert_eq!(parser.finish(), Ok(()));
        assert_eq!(
            frames,
            ["{\"text\":\"ไทย\"}", "first\nsecond"],
            "split {index}"
        );
    }
    let mut parser = Sse::default();
    let frames: Vec<_> = bytes
        .iter()
        .flat_map(|byte| parser.push(&[*byte]))
        .collect();
    assert_eq!(frames, ["{\"text\":\"ไทย\"}", "first\nsecond"]);
}

#[test]
fn sse_truncated_final_frame_is_retryable() {
    for fragment in [
        b"data: {\"text\":".as_slice(),
        b"data: {\"text\":\"tail\"}\n",
        b"data: [DONE]\n",
    ] {
        let mut parser = Sse::default();
        assert_eq!(
            parser.push(b"data: {\"text\":\"first\"}\n\n"),
            ["{\"text\":\"first\"}"]
        );
        assert!(parser.push(fragment).is_empty());
        let failure = parser.finish().unwrap_err();
        assert_eq!(failure.reason, Reason::Transport);
        assert_eq!(failure.transport_kind, Some("read"));
        assert!(!failure.is_missing_terminal());
    }
}
