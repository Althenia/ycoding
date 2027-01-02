use super::*;
use crate::dots::carrier::{SocketError, test_support};
use futures_util::{Sink, Stream};
use std::{
    io,
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    task::{Context, Poll},
};

#[derive(Clone, Copy)]
enum Close {
    Success,
    Failed,
    AlreadyClosed,
    Pending,
}

struct Wire {
    stalled_flush: Option<Arc<AtomicUsize>>,
    sent: Option<async_channel::Sender<Message>>,
    incoming: Pin<Box<async_channel::Receiver<Result<Message, SocketError>>>>,
    close: Close,
    closes: Arc<AtomicUsize>,
}

impl Stream for Wire {
    type Item = Result<Message, SocketError>;
    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.incoming.as_mut().poll_next(cx)
    }
}

impl Sink<Message> for Wire {
    type Error = SocketError;
    fn poll_ready(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Poll::Ready(Ok(()))
    }
    fn start_send(self: Pin<&mut Self>, message: Message) -> Result<(), Self::Error> {
        if let Some(sent) = &self.sent {
            sent.try_send(message).unwrap();
        }
        Ok(())
    }
    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        if let Some(attempts) = &self.stalled_flush {
            attempts.fetch_add(1, Ordering::SeqCst);
            return Poll::Pending;
        }
        Poll::Ready(Ok(()))
    }
    fn poll_close(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.closes.fetch_add(1, Ordering::SeqCst);
        match self.close {
            Close::Success => Poll::Ready(Ok(())),
            Close::Failed => Poll::Ready(Err(SocketError::Io(io::Error::other(
                "synthetic socket error",
            )))),
            Close::AlreadyClosed => Poll::Ready(Err(SocketError::AlreadyClosed)),
            Close::Pending => Poll::Pending,
        }
    }
}

struct Reject;
impl relay::Acceptor for Reject {
    fn accept(
        &self,
        _: &str,
        _: Vec<u8>,
        _: relay::Authorize,
    ) -> Pin<Box<dyn Future<Output = Result<relay::Accepted, ()>> + Send>> {
        Box::pin(async { Err(()) })
    }
}

fn settings(output: relay::Output, clock: Arc<dyn Clock>) -> relay::Settings {
    relay::Settings {
        acceptor: Arc::new(Reject),
        authorize: Arc::new(|_, _, _| Box::pin(async { Err(()) })),
        output,
        clock,
        on_channel: Arc::new(|_| Box::pin(async {})),
        max_stream_queued_bytes: relay::DEFAULT_MAX_STREAM_QUEUED_BYTES,
        max_carrier_inbound_bytes: relay::DEFAULT_MAX_CARRIER_INBOUND_BYTES,
    }
}

fn socket(
    close: Close,
) -> (
    Socket,
    async_channel::Sender<Result<Message, SocketError>>,
    Arc<AtomicUsize>,
) {
    let (incoming, receiver) = async_channel::unbounded();
    let closes = Arc::new(AtomicUsize::new(0));
    (
        Box::new(Wire {
            stalled_flush: None,
            sent: None,
            incoming: Box::pin(receiver),
            close,
            closes: closes.clone(),
        }),
        incoming,
        closes,
    )
}

#[compio::test]
async fn full_data_queue_preserves_control_space_and_fifo_on_resume() {
    let (output, outgoing) = output_queue();
    for index in 0..DATA_FRAMES {
        output(relay::Delivery::Data, vec![index as u8])
            .await
            .unwrap();
    }
    let mut waiting = output(relay::Delivery::Data, vec![255]);
    assert!(waiting.as_mut().now_or_never().is_none());
    output(relay::Delivery::Control, vec![254]).await.unwrap();
    assert_eq!(outgoing.len(), DATA_FRAMES + 1);
    for index in 0..DATA_FRAMES {
        let (bytes, slot) = outgoing.try_recv().unwrap();
        assert_eq!(bytes.as_ref(), &[index as u8]);
        assert!(slot.is_some());
    }
    waiting.await.unwrap();
    assert_eq!(outgoing.try_recv().unwrap().0.as_ref(), &[254]);
    assert_eq!(outgoing.try_recv().unwrap().0.as_ref(), &[255]);
    assert!(
        output(relay::Delivery::Data, vec![0; MAX_MESSAGE_BYTES + 1])
            .await
            .is_err()
    );
    assert!(outgoing.is_empty());
}

#[compio::test]
async fn finish_classifies_socket_errors_without_sensitive_text() {
    for (close, expected) in [
        (Close::Success, Ok(())),
        (Close::AlreadyClosed, Ok(())),
        (Close::Failed, Err(SocketCloseFailed::Failed)),
        (Close::Pending, Err(SocketCloseFailed::TimedOut)),
    ] {
        let (mut socket, _incoming, closes) = socket(close);
        assert_eq!(finish(&mut socket).await, expected);
        assert!(closes.load(Ordering::SeqCst) > 0);
    }
}

#[compio::test]
async fn dial_failure_and_cancel_before_open_have_no_cleanup_failure() {
    let clock: Arc<dyn Clock> = Arc::new(test_support::clock().0);
    let refused: Connect =
        Arc::new(|_| Box::pin(async { Err(ConnectError { status: Some(403) }) }));
    let (_stop, mut cancel) = watch::channel(false);
    let outcome = serve(
        &refused,
        &clock,
        "wss://example.invalid/ws",
        "synthetic",
        |output| settings(output, clock.clone()),
        &mut cancel,
        &watch::channel(false).0,
    )
    .await;
    assert_eq!(outcome.ended, Ended::Dial { status: Some(403) });
    assert_eq!(outcome.cleanup, Ok(()));
    let (_stop, mut cancel) = watch::channel(true);
    let outcome = serve(
        &refused,
        &clock,
        "wss://example.invalid/ws",
        "synthetic",
        |output| settings(output, clock.clone()),
        &mut cancel,
        &watch::channel(false).0,
    )
    .await;
    assert_eq!(outcome.ended, Ended::Cancelled);
    assert_eq!(outcome.cleanup, Ok(()));
}

#[compio::test]
async fn an_open_socket_reports_success_or_socket_only_cleanup_failure() {
    for close in [Close::Success, Close::AlreadyClosed, Close::Failed] {
        let clock: Arc<dyn Clock> = Arc::new(test_support::clock().0);
        let (socket, incoming, closes) = socket(close);
        let held = Arc::new(Mutex::new(Some(socket)));
        let connect: Connect = Arc::new(move |_| {
            let socket = held.lock().unwrap().take().unwrap();
            Box::pin(async move { Ok(socket) })
        });
        incoming.try_send(Ok(Message::Close(None))).unwrap();
        let (_stop, mut cancel) = watch::channel(false);
        let outcome = serve(
            &connect,
            &clock,
            "wss://example.invalid/ws",
            "synthetic",
            |output| settings(output, clock.clone()),
            &mut cancel,
            &watch::channel(false).0,
        )
        .await;
        assert_eq!(outcome.ended, Ended::Dropped { connected_ms: 0 });
        match close {
            Close::Success | Close::AlreadyClosed => assert_eq!(outcome.cleanup, Ok(())),
            Close::Failed => assert_eq!(
                outcome.cleanup.unwrap_err().failures(),
                &[CleanupFailure::Socket(SocketCloseFailed::Failed)]
            ),
            Close::Pending => unreachable!(),
        }
        assert_eq!(closes.load(Ordering::SeqCst), 1);
    }
}

struct PanicAccept(async_channel::Sender<()>);
impl relay::Acceptor for PanicAccept {
    fn accept(
        &self,
        _: &str,
        _: Vec<u8>,
        _: relay::Authorize,
    ) -> Pin<Box<dyn Future<Output = Result<relay::Accepted, ()>> + Send>> {
        let entered = self.0.clone();
        Box::pin(async move {
            entered.try_send(()).unwrap();
            panic!("synthetic relay panic")
        })
    }
}

#[compio::test]
async fn serve_keeps_the_end_reason_and_both_cleanup_failures_and_closes_after_relay_failure() {
    for cancelled in [false, true] {
        let clock: Arc<dyn Clock> = Arc::new(test_support::clock().0);
        let (socket, incoming, closes) = socket(Close::Failed);
        let held = Arc::new(Mutex::new(Some(socket)));
        let connect: Connect = Arc::new(move |_| {
            let socket = held.lock().unwrap().take().unwrap();
            Box::pin(async move { Ok(socket) })
        });
        let (entered, observed) = async_channel::unbounded();
        let (stop, mut cancel) = watch::channel(false);
        let (ended, finished) = watch::channel(false);
        let task = ycoding_core::exec::spawn(async move {
            serve(
                &connect,
                &clock,
                "wss://example.invalid/ws",
                "synthetic",
                |output| {
                    let mut settings = settings(output, clock.clone());
                    settings.acceptor = Arc::new(PanicAccept(entered));
                    settings
                },
                &mut cancel,
                &ended,
            )
            .await
        });
        incoming
            .try_send(Ok(Message::Binary(
                super::super::relay_wire::encode(&super::super::relay_wire::Frame::new(
                    "synthetic",
                    super::super::relay_wire::Body::Handshake { payload: vec![1] },
                ))
                .into(),
            )))
            .unwrap();
        observed.recv().await.unwrap();
        if cancelled {
            let _ = stop.send_replace(true);
        } else {
            incoming.try_send(Ok(Message::Close(None))).unwrap();
        }
        let outcome = task.await.unwrap();
        assert_eq!(
            outcome.ended,
            if cancelled {
                Ended::Cancelled
            } else {
                Ended::Dropped { connected_ms: 0 }
            }
        );
        assert!(*finished.borrow());
        assert_eq!(closes.load(Ordering::SeqCst), 1);
        let error = outcome.cleanup.unwrap_err();
        assert!(matches!(
            error.failures(),
            [
                CleanupFailure::Relay(_),
                CleanupFailure::Socket(SocketCloseFailed::Failed)
            ]
        ));
        assert!(!format!("{error:?} {error}").contains("synthetic"));
    }
}

#[compio::test]
async fn stalled_pong_flush_and_ping_send_obey_cancellation_and_write_deadline() {
    for (pong, cancel_write) in [(true, true), (false, true), (true, false), (false, false)] {
        let (clock, _armed) = test_support::clock();
        let shared: Arc<dyn Clock> = Arc::new(clock.clone());
        let (input, incoming) = async_channel::bounded(1);
        let attempts = Arc::new(AtomicUsize::new(0));
        let closes = Arc::new(AtomicUsize::new(0));
        let socket = Mutex::new(Some(Wire {
            stalled_flush: Some(attempts.clone()),
            sent: None,
            incoming: Box::pin(incoming),
            close: Close::Success,
            closes: closes.clone(),
        }));
        let connect: Connect = Arc::new(move |_| {
            let wire = socket.lock().unwrap().take().unwrap();
            Box::pin(async move { Ok(Box::new(wire) as Socket) })
        });
        let (stop, mut cancel) = watch::channel(false);
        let (ended, finished) = watch::channel(false);
        let mut server = std::pin::pin!(serve(
            &connect,
            &shared,
            "wss://example.invalid/ws",
            "synthetic",
            |output| settings(output, shared.clone()),
            &mut cancel,
            &ended,
        ));
        assert!(server.as_mut().now_or_never().is_none());
        if pong {
            input
                .try_send(Ok(Message::Ping(Default::default())))
                .unwrap();
        } else {
            clock.advance_to(KEEPALIVE_INTERVAL_MS);
        }
        assert!(server.as_mut().now_or_never().is_none());
        assert!(attempts.load(Ordering::SeqCst) > 0);
        let deadline = clock.now() + WRITE_TIMEOUT_MS;
        let expected = if cancel_write {
            let _ = stop.send_replace(true);
            Ended::Cancelled
        } else {
            clock.advance_to(deadline - 1);
            assert!(server.as_mut().now_or_never().is_none());
            clock.advance_to(deadline);
            Ended::Dropped {
                connected_ms: deadline,
            }
        };
        let outcome = server
            .as_mut()
            .now_or_never()
            .expect("a stalled socket write must not hold shutdown past cancellation or deadline");
        assert_eq!(outcome.ended, expected);
        assert_eq!(outcome.cleanup, Ok(()));
        assert!(*finished.borrow());
        assert_eq!(closes.load(Ordering::SeqCst), 1);
    }
}

#[compio::test]
async fn a_silent_peer_is_dropped_when_the_pong_deadline_passes() {
    let (clock, armed) = test_support::clock();
    let shared: Arc<dyn Clock> = Arc::new(clock.clone());
    let (_held, incoming) = async_channel::bounded(1);
    let (sent, messages) = async_channel::bounded(1);
    let socket = Mutex::new(Some(Wire {
        stalled_flush: None,
        incoming: Box::pin(incoming),
        sent: Some(sent),
        close: Close::Success,
        closes: Arc::default(),
    }));
    let connect: Connect = Arc::new(move |_| {
        let wire = socket.lock().unwrap().take().unwrap();
        Box::pin(async move { Ok(Box::new(wire) as Socket) })
    });
    let (_stop, mut cancel) = watch::channel(false);
    let (ended, _receiver) = watch::channel(false);
    let server = serve(
        &connect,
        &shared,
        "wss://example.invalid/ws",
        "synthetic",
        |output| settings(output, shared.clone()),
        &mut cancel,
        &ended,
    );
    let peer = async {
        assert_eq!(armed.recv().await.unwrap(), KEEPALIVE_INTERVAL_MS);
        clock.advance_to(KEEPALIVE_INTERVAL_MS);
        assert!(matches!(messages.recv().await, Ok(Message::Ping(_))));
        assert_eq!(armed.recv().await.unwrap(), KEEPALIVE_INTERVAL_MS * 2);
        assert_eq!(
            armed.recv().await.unwrap(),
            KEEPALIVE_INTERVAL_MS + PONG_TIMEOUT_MS
        );
        clock.advance_to(KEEPALIVE_INTERVAL_MS + PONG_TIMEOUT_MS);
    };
    let (outcome, ()) = ycoding_core::exec::timeout(Duration::from_secs(5), async {
        futures_util::join!(server, peer)
    })
    .await
    .unwrap();
    assert_eq!(
        outcome,
        Outcome {
            ended: Ended::Dropped {
                connected_ms: KEEPALIVE_INTERVAL_MS + PONG_TIMEOUT_MS
            },
            cleanup: Ok(())
        }
    );
    assert!(messages.is_empty());
}
