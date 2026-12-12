use super::*;
use maitake_sync::{Semaphore, WaitQueue};
use std::sync::atomic::{AtomicUsize, Ordering};

#[compio::test]
async fn shutdown_waiters_resume_one_cleanup_and_receive_the_same_failure() {
    let shutdown = Shutdown::default();
    let calls = Arc::new(AtomicUsize::new(0));
    let entered = Arc::new(WaitQueue::new());
    let release = Arc::new(Semaphore::new(0));
    let work = {
        let (calls, entered, release) = (calls.clone(), entered.clone(), release.clone());
        move || async move {
            calls.fetch_add(1, Ordering::SeqCst);
            entered.wake();
            release.acquire(1).await.unwrap().forget();
            Err(unavailable("synthetic owner"))
        }
    };
    let mut first = Box::pin(shutdown.run(work));
    if let futures_util::future::Either::Left((result, _)) =
        futures_util::future::select(first.as_mut(), std::pin::pin!(entered.wait())).await
    {
        panic!("cleanup escaped its gate: {result:?}");
    }
    drop(first);
    let mut second = Box::pin(shutdown.run(|| async { panic!("cleanup replayed") }));
    assert!(futures_util::poll!(&mut second).is_pending());
    release.add_permits(1);
    let (second, third) = futures_util::join!(
        second,
        shutdown.run(|| async { panic!("cleanup replayed") })
    );
    assert_eq!(second, third);
    assert_eq!(second, Err(unavailable("synthetic owner")));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[test]
fn release_results_retain_the_first_failure_and_later_failures() {
    let result = cleanup_results([
        Err(unavailable("first owner")),
        Ok(()),
        Err(unavailable("last owner")),
    ])
    .unwrap_err();
    let Failure::Unavailable(message) = result else {
        panic!("unexpected failure category")
    };
    assert!(message.starts_with("first owner"));
    assert!(message.contains("last owner"));
}
