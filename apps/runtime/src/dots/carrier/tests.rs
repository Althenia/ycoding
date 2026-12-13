use super::{state::Store, test_support::HostFixture};

#[compio::test]
async fn socket_admission_parks_before_a_full_outbound_queue() {
    use super::{Message, SendSocket, Sink};
    use futures_util::StreamExt;
    use std::{
        pin::Pin,
        task::{Context, Poll, Waker},
    };
    let (_input, incoming) = futures_channel::mpsc::channel(0);
    let (outbound, mut output) = futures_channel::mpsc::channel(0);
    let mut socket = SendSocket {
        incoming,
        outbound,
        flushing: None,
        closing: None,
        _driver: compio::runtime::spawn(std::future::pending()),
    };
    let mut socket = Pin::new(&mut socket);
    let mut cx = Context::from_waker(Waker::noop());
    assert!(matches!(
        socket.as_mut().poll_ready(&mut cx),
        Poll::Ready(Ok(()))
    ));
    socket
        .as_mut()
        .start_send(Message::Binary(vec![1].into()))
        .unwrap();
    assert!(
        socket.as_mut().poll_ready(&mut cx).is_pending(),
        "the second send must park rather than lose a frame"
    );
    assert!(socket.as_mut().poll_flush(&mut cx).is_pending());
    assert!(
        matches!(output.next().await, Some(super::SocketCommand::Message(Message::Binary(bytes))) if bytes.as_ref() == [1])
    );
    assert!(socket.as_mut().poll_flush(&mut cx).is_pending());
    assert!(socket.as_mut().poll_close(&mut cx).is_pending());
    let Some(super::SocketCommand::Flush(flush)) = output.next().await else {
        panic!("flush must follow the queued message")
    };
    flush.send(Ok(())).unwrap();
    assert!(matches!(
        socket.as_mut().poll_flush(&mut cx),
        Poll::Ready(Ok(()))
    ));
    assert!(socket.as_mut().poll_close(&mut cx).is_pending());
    let Some(super::SocketCommand::Close(close)) = output.next().await else {
        panic!("close must follow flush")
    };
    close.send(Ok(())).unwrap();
    assert!(matches!(
        socket.as_mut().poll_close(&mut cx),
        Poll::Ready(Ok(()))
    ));
}

#[compio::test]
async fn stalled_socket_reader_keeps_one_frame_and_does_not_block_writes() {
    use super::{Message, SendSocket, Sink, SocketError, Stream};
    use futures_util::{SinkExt, StreamExt};
    use std::{
        pin::Pin,
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
        task::{Context, Poll},
    };

    struct Synthetic {
        reads: Arc<AtomicUsize>,
        writes: Arc<AtomicUsize>,
    }

    impl Stream for Synthetic {
        type Item = Result<Message, SocketError>;
        fn poll_next(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Option<Self::Item>> {
            let index = self.reads.fetch_add(1, Ordering::SeqCst);
            Poll::Ready(Some(Ok(Message::Binary(vec![index as u8].into()))))
        }
    }

    impl Sink<Message> for Synthetic {
        type Error = SocketError;
        fn poll_ready(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
            Poll::Ready(Ok(()))
        }
        fn start_send(self: Pin<&mut Self>, item: Message) -> Result<(), Self::Error> {
            assert_eq!(item, Message::Binary(vec![42].into()));
            self.writes.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
        fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
            Poll::Ready(Ok(()))
        }
        fn poll_close(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
            Poll::Ready(Ok(()))
        }
    }

    let reads = Arc::new(AtomicUsize::new(0));
    let writes = Arc::new(AtomicUsize::new(0));
    let mut socket = SendSocket::spawn(Synthetic {
        reads: reads.clone(),
        writes: writes.clone(),
    });
    socket.send(Message::Binary(vec![42].into())).await.unwrap();
    assert_eq!(reads.load(Ordering::SeqCst), 1);
    assert_eq!(writes.load(Ordering::SeqCst), 1);
    for expected in 0..3 {
        assert_eq!(
            socket.next().await.unwrap().unwrap(),
            Message::Binary(vec![expected].into())
        );
    }
    socket.close().await.unwrap();
}

#[compio::test]
async fn installation_identity_is_atomic_private_and_stable_across_loaders() {
    let fixture = HostFixture::new().await;
    let path = fixture.state_path();
    let first = Store::new(path.clone());
    let second = Store::new(path.clone());
    let (first, second) = futures_util::join!(first.load(), second.load());
    let first = first.unwrap();
    assert_eq!(first, second.unwrap());
    assert!(!first.installation_id.is_empty());
    assert!(first.enrollments.is_empty());
    assert_eq!(Store::new(path.clone()).load().await.unwrap(), first);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
}

#[compio::test]
async fn loading_preserves_legacy_enrollments_and_never_replaces_invalid_identity() {
    let fixture = HostFixture::new().await;
    let path = fixture.state_path();
    let legacy = r#"{"installationID":"installation-existing","enrollments":{"legacy-account":{"serverID":"server-existing","environmentID":"environment-existing","serverName":"Fixture","remoteControlEnabled":false,"updatedAt":42}},"futureField":true}"#;
    std::fs::write(&path, legacy).unwrap();
    let loaded = Store::new(path.clone()).load().await.unwrap();
    assert_eq!(loaded.installation_id, "installation-existing");
    assert_eq!(
        loaded.enrollments["legacy-account"].server_id,
        "server-existing"
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), legacy);
    for invalid in ["{", r#"{"installationID":""}"#, r#"{"enrollments":{}}"#] {
        std::fs::write(&path, invalid).unwrap();
        assert!(Store::new(path.clone()).load().await.is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), invalid);
    }
}
