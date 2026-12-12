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
            frames.into_iter().collect::<Result<Vec<_>, _>>().unwrap(),
            ["{\"text\":\"ไทย\"}", "first\nsecond"],
            "split {index}"
        );
    }
    let mut parser = Sse::default();
    let frames: Vec<_> = bytes
        .iter()
        .flat_map(|byte| parser.push(&[*byte]))
        .collect::<Result<_, _>>()
        .unwrap();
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
            parser
                .push(b"data: {\"text\":\"first\"}\n\n")
                .into_iter()
                .collect::<Result<Vec<_>, _>>()
                .unwrap(),
            ["{\"text\":\"first\"}"]
        );
        assert!(parser.push(fragment).is_empty());
        let failure = parser.finish().unwrap_err();
        assert_eq!(failure.reason, Reason::Transport);
        assert_eq!(failure.transport_kind, Some("read"));
        assert!(!failure.is_missing_terminal());
    }
}

#[test]
fn sse_rejects_invalid_utf8_instead_of_replacing_content() {
    let mut parser = Sse::default();
    let frames = parser.push(b"data: first\n\ndata: {\"text\":\"\xff\"}\n\ndata: last\n\n");
    assert_eq!(frames.len(), 2);
    assert_eq!(frames[0].as_deref(), Ok("first"));
    assert_eq!(
        frames[1].as_ref().unwrap_err().reason,
        Reason::InvalidProviderOutput
    );
    assert_eq!(
        parser.finish().unwrap_err().reason,
        Reason::InvalidProviderOutput
    );
}
