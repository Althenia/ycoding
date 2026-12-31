use super::Flight;
use crate::resources::recall::{SearchControl, search_blocking};
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

const WATCHDOG: Duration = Duration::from_secs(2);

#[test]
fn expired_or_cancelled_flight_does_not_wait_for_result_lock() {
    let check = |cancelled: bool| {
        let flight = Flight::default();
        let (tx, rx) = mpsc::channel();
        thread::scope(|threads| {
            let held = flight.result.lock().unwrap();
            let waiter = threads.spawn(|| {
                let deadline = if cancelled {
                    Instant::now() + Duration::from_secs(10)
                } else {
                    Instant::now()
                };
                let stop = AtomicBool::new(cancelled);
                tx.send(()).unwrap();
                let result = flight.wait(SearchControl::new(deadline, &|| {
                    stop.load(Ordering::Acquire)
                }));
                tx.send(()).unwrap();
                result
            });
            let entered = rx.recv_timeout(WATCHDOG);
            let finished = rx.recv_timeout(WATCHDOG);
            drop(held);
            flight.complete(None);
            let result = waiter.join().unwrap();
            entered.expect("waiter did not start");
            assert!(result.is_none());
            finished
        })
    };
    assert_eq!(
        [check(false), check(true)],
        [Ok(()), Ok(())],
        "expired and cancelled waiters must both leave while the result is locked"
    );
}

#[test]
fn cancelling_one_waiter_keeps_the_shared_flight_open_for_its_sibling() {
    let flight = Flight::default();
    let cancel = AtomicBool::new(false);
    let live = AtomicBool::new(false);
    let deadline = Instant::now() + Duration::from_secs(12);
    let (start, entered) = mpsc::channel();
    let (left, cancelled) = mpsc::channel();
    let (done, sibling) = mpsc::channel();
    thread::scope(|threads| {
        let survivor = threads.spawn(|| {
            start.send(()).unwrap();
            let result = flight.wait(SearchControl::new(deadline, &|| {
                live.load(Ordering::Acquire)
            }));
            done.send(()).unwrap();
            result
        });
        let departing = threads.spawn(|| {
            start.send(()).unwrap();
            let result = flight.wait(SearchControl::new(deadline, &|| {
                cancel.load(Ordering::Acquire)
            }));
            left.send(()).unwrap();
            result
        });
        let started = [
            entered.recv_timeout(WATCHDOG),
            entered.recv_timeout(WATCHDOG),
        ];
        cancel.store(true, Ordering::Release);
        let detached = cancelled.recv_timeout(WATCHDOG);
        let pending = sibling.try_recv();
        let open = flight.result.lock().unwrap().is_none();
        flight.complete(None);
        let released = sibling.recv_timeout(WATCHDOG);
        let first = departing.join().unwrap();
        let second = survivor.join().unwrap();
        assert_eq!(started, [Ok(()), Ok(())]);
        assert_eq!(detached, Ok(()));
        assert!(first.is_none());
        assert!(open, "leaving one waiter settled the shared flight");
        assert_eq!(pending, Err(mpsc::TryRecvError::Empty));
        assert_eq!(released, Ok(()));
        assert!(second.is_none());
        assert!(matches!(*flight.result.lock().unwrap(), Some(None)));
    });
}

#[compio::test]
async fn dropping_search_cancels_an_already_dispatched_flight_wait() {
    use futures_channel::oneshot;
    use futures_util::FutureExt;
    let (started, entered) = oneshot::channel();
    let (stopped, exit) = oneshot::channel();
    let deadline = Instant::now() + Duration::from_secs(12);
    {
        let waiting = search_blocking(deadline, move |control| {
            let flight = Flight::default();
            let _ = started.send(());
            let result = flight.wait(control);
            let _ = stopped.send((control.cancelled(), result, Instant::now()));
        });
        futures_util::select_biased! {
            result = crate::exec::timeout(WATCHDOG, entered).fuse() => result.unwrap().unwrap(),
            _ = waiting.fuse() => panic!("offloaded wait returned without a completion"),
        }
    }
    let (cancelled, result, left) = crate::exec::timeout(WATCHDOG, exit).await.unwrap().unwrap();
    assert!(cancelled && result.is_none() && left < deadline);
}

#[test]
fn interrupted_scoring_never_finishes_or_publishes_a_partial_scan() {
    use crate::resources::{
        memory,
        recall::{
            provision::tests::scratch,
            semantic::{Config, SearchFallback, SearchMode, Semantic, embedding_chunks},
        },
    };
    use std::{cell::Cell, path::Path};
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../docs/okf")
        .canonicalize()
        .unwrap();
    let documents =
        memory::document_snapshot(&root, memory::Limits::default(), chrono::Utc::now()).unwrap();
    let passages: Vec<_> = documents
        .iter()
        .map(|doc| {
            let hashes: Vec<_> = embedding_chunks(doc)
                .into_iter()
                .map(|(hash, _)| hash)
                .collect();
            (doc.id.as_str(), doc.source.content_hash.as_str(), hashes)
        })
        .collect();
    assert!(passages.len() > 1);
    let candidates = || {
        passages
            .iter()
            .map(|(id, hash, chunks)| (*id, *hash, chunks.as_slice()))
    };
    let temp = scratch("interrupted-score");
    let model = Semantic::new(Config::new(temp.0.join("models"), None));
    let seen = Cell::new(0);
    let counted = || candidates().inspect(|_| seen.set(seen.get() + 1));
    let expired = SearchControl::new(Instant::now(), &|| false);
    assert!(
        model
            .score_passages_until(&[], counted(), expired)
            .is_none()
    );
    assert_eq!(seen.get(), 0);
    let after_first = || seen.get() == 1;
    let control = SearchControl::new(Instant::now() + WATCHDOG, &after_first);
    assert!(
        model
            .score_passages_until(&[], counted(), control)
            .is_none()
    );
    assert_eq!(seen.get(), 1);
    let (scores, eligible) = model.score_passages(&[], candidates());
    assert!(scores.is_empty());
    assert_eq!(eligible, passages.len());
    let owner = model.allocate_owner();
    model.update_owner_documents(owner, candidates());
    let index = model.prepare_search(owner, SearchMode::Exact).unwrap();
    let stopped = index.search_until(&[], std::iter::empty(), 1, expired);
    assert_eq!(stopped.fallback, Some(SearchFallback::Deadline));
    assert!(stopped.hits.is_empty());
    assert_eq!(
        index.search(&[], std::iter::empty(), 1).fallback,
        Some(SearchFallback::InvalidQuery)
    );
    assert_eq!(model.health().query_calls, 0);
}
