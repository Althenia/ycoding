use crate::{
    convert,
    dispatch::{Failure, Invocation},
    session_read_models,
};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};
use ycoding_core::ycoding_store::Error;
use ycoding_protocol::v5;

const USAGE_READY_WAIT: Duration = Duration::from_secs(15);
const USAGE_READY_POLL: Duration = Duration::from_millis(250);
const ANALYTICS_STARTING_REASON: &str = "Usage store is unavailable";

fn is_transient_unavailable(reason: &str) -> bool {
    matches!(
        reason,
        "Usage has not been published yet"
            | "Usage cells for older records are still being built"
            | "Usage history is still being added to the change log"
            | "This Usage report is queued for preparation"
    ) || (reason.starts_with("Usage consumer is ")
        && reason.ends_with(" changes behind the change log"))
}

pub(crate) async fn wait_ready<T, E, F, R>(
    published: Option<&see::sync::Sender<()>>,
    analytics_starting: Option<&AtomicBool>,
    cancelled: Arc<AtomicBool>,
    make_read: F,
    map_error: impl FnOnce(E) -> Failure,
) -> Result<T, Failure>
where
    T: Send + 'static,
    E: Send + 'static,
    F: Fn() -> R,
    R: FnOnce() -> Result<Result<T, String>, E> + Send + 'static,
{
    wait_ready_with_budget(
        published,
        analytics_starting,
        cancelled,
        USAGE_READY_WAIT,
        USAGE_READY_POLL,
        make_read,
        map_error,
    )
    .await
}

async fn wait_ready_with_budget<T, E, F, R>(
    published: Option<&see::sync::Sender<()>>,
    analytics_starting: Option<&AtomicBool>,
    cancelled: Arc<AtomicBool>,
    budget: Duration,
    poll: Duration,
    make_read: F,
    map_error: impl FnOnce(E) -> Failure,
) -> Result<T, Failure>
where
    T: Send + 'static,
    E: Send + 'static,
    F: Fn() -> R,
    R: FnOnce() -> Result<Result<T, String>, E> + Send + 'static,
{
    let receiver = published.map(see::sync::Sender::subscribe);
    wait_ready_with_receiver(
        receiver,
        analytics_starting,
        cancelled,
        budget,
        poll,
        make_read,
        map_error,
    )
    .await
}

async fn wait_ready_with_receiver<T, E, F, R>(
    mut receiver: Option<see::sync::Receiver<()>>,
    analytics_starting: Option<&AtomicBool>,
    cancelled: Arc<AtomicBool>,
    budget: Duration,
    poll: Duration,
    make_read: F,
    map_error: impl FnOnce(E) -> Failure,
) -> Result<T, Failure>
where
    T: Send + 'static,
    E: Send + 'static,
    F: Fn() -> R,
    R: FnOnce() -> Result<Result<T, String>, E> + Send + 'static,
{
    let deadline = Instant::now() + budget;
    loop {
        if let Some(receiver) = receiver.as_mut() {
            receiver.mark_unchanged();
        }
        let was_starting = analytics_starting.is_some_and(|flag| flag.load(Ordering::Acquire));
        let result = ycoding_core::exec::spawn_read_blocking(make_read())
            .await
            .map_err(|_| Failure::Unavailable("Usage read worker unavailable".into()))?
            .map_err(|error| (error,));
        let reason = match result {
            Err((error,)) => return Err(map_error(error)),
            Ok(Ok(value)) => return Ok(value),
            Ok(Err(reason)) => reason,
        };
        let Some(receiver) = receiver.as_mut() else {
            return Err(Failure::Unavailable(reason));
        };
        if cancelled.load(Ordering::Acquire)
            || ycoding_core::ycoding_store::analytics::stopped_reason().is_some()
        {
            return Err(Failure::Unavailable(reason));
        }
        let still_starting = analytics_starting.is_some_and(|flag| flag.load(Ordering::Acquire));
        if reason == ANALYTICS_STARTING_REASON && was_starting && !still_starting {
            continue;
        }
        let retryable = is_transient_unavailable(&reason)
            || (reason == ANALYTICS_STARTING_REASON && still_starting);
        if !retryable {
            return Err(Failure::Unavailable(reason));
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(Failure::Unavailable(reason));
        }
        if let Ok(Err(_)) =
            ycoding_core::exec::timeout(remaining.min(poll), receiver.changed()).await
        {
            return Err(Failure::Unavailable(reason));
        }
    }
}

pub async fn get(
    invocation: Invocation,
    _request: v5::UsageGetRequest,
) -> Result<v5::UsageGetResult, Failure> {
    let core = invocation.core()?;
    let sessions = core.sessions.clone();
    let summary = wait_ready(
        core.usage_published.as_ref(),
        core.usage_analytics_starting.as_deref(),
        invocation.cancelled.clone(),
        move || {
            let sessions = sessions.clone();
            move || {
                ycoding_core::session::usage_read::prepared_or_reason(&sessions, || {
                    sessions.usage_all()
                })
            }
        },
        failure,
    )
    .await?;
    Ok(v5::UsageGetResult {
        data: convert::provider_summary(&summary).map_err(|_| {
            Failure::Unavailable("stored Session state is not representable on the wire".into())
        })?,
    })
}

pub async fn report(
    invocation: Invocation,
    request: v5::UsageReportRequest,
) -> Result<v5::UsageReportResult, Failure> {
    let core = invocation.core()?;
    if request.query.scope.is_some() {
        return Err(Failure::InvalidField {
            message: "scope applies only to Session usage".into(),
            field: "scope",
        });
    }
    let input = session_read_models::report_input(&request.query)?;
    let sessions = core.sessions.clone();
    let report = wait_ready(
        core.usage_published.as_ref(),
        core.usage_analytics_starting.as_deref(),
        invocation.cancelled.clone(),
        move || {
            let sessions = sessions.clone();
            let input = input.clone();
            move || {
                ycoding_core::session::usage_read::prepared_or_request(
                    &sessions,
                    None,
                    None,
                    Some(&input),
                    || sessions.usage_report_all(&input),
                )
            }
        },
        failure,
    )
    .await?;
    Ok(v5::UsageReportResult {
        data: session_read_models::wire_report(&report, invocation.additions(request.additions))?,
    })
}

fn failure(error: Error) -> Failure {
    match error {
        Error::Rejected(message @ ("Invalid IANA time zone" | "invalid calendar time zone")) => {
            Failure::InvalidField {
                message: message.into(),
                field: "timeZone",
            }
        }
        Error::Rejected(
            message @ ("Invalid Usage grouping"
            | "invalid calendar key"
            | "invalid calendar date"
            | "invalid calendar boundary"
            | "calendar overflow"
            | "Usage calendar overflow"
            | "Usage identity is not representable"),
        ) => Failure::Invalid(message.into()),
        Error::Rejected(message) => Failure::Unavailable(message.into()),
        Error::StorageBudgetExceeded => Failure::Unavailable("Storage budget exceeded".into()),
        _ => Failure::Unavailable("Usage store unavailable".into()),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    };
    use std::time::{Duration, Instant};

    #[test]
    fn failure_maps_only_timezone_errors_to_timezone_field() {
        assert!(matches!(
            super::failure(ycoding_core::ycoding_store::Error::Rejected(
                "Invalid IANA time zone"
            )),
            crate::dispatch::Failure::InvalidField {
                field: "timeZone",
                ..
            }
        ));
        assert!(matches!(
            super::failure(ycoding_core::ycoding_store::Error::Rejected(
                "Invalid Usage grouping"
            )),
            crate::dispatch::Failure::Invalid(_)
        ));
        assert!(matches!(
            super::failure(ycoding_core::ycoding_store::Error::Rejected(
                "Usage count overflow"
            )),
            crate::dispatch::Failure::Unavailable(_)
        ));
    }

    #[test]
    fn transient_unavailable_matches_only_pending_reasons() {
        for reason in [
            "Usage has not been published yet",
            "Usage cells for older records are still being built",
            "Usage history is still being added to the change log",
            "Usage consumer is 4 changes behind the change log",
            "This Usage report is queued for preparation",
        ] {
            assert!(
                super::is_transient_unavailable(reason),
                "expected transient: {reason}"
            );
        }
        for reason in [
            "Storage budget exceeded",
            "Usage preparation failed and is retrying",
            "Usage store is unavailable",
            "Usage analytics stopped",
            "Invalid IANA time zone",
            "Usage consumer is waiting",
        ] {
            assert!(
                !super::is_transient_unavailable(reason),
                "expected terminal: {reason}"
            );
        }
    }

    #[compio::test]
    async fn wait_ready_returns_immediately_without_publisher() {
        let attempts = Arc::new(AtomicUsize::new(0));
        let seen = attempts.clone();
        let result = super::wait_ready_with_budget::<u32, (), _, _>(
            None,
            None,
            Arc::new(AtomicBool::new(false)),
            Duration::from_secs(2),
            Duration::from_millis(50),
            move || {
                let seen = seen.clone();
                move || {
                    seen.fetch_add(1, Ordering::AcqRel);
                    Ok(Err("Usage has not been published yet".into()))
                }
            },
            |()| crate::dispatch::Failure::Unavailable("err".into()),
        )
        .await;
        assert!(matches!(
            result,
            Err(crate::dispatch::Failure::Unavailable(message))
                if message == "Usage has not been published yet"
        ));
        assert_eq!(attempts.load(Ordering::Acquire), 1);
    }

    #[compio::test]
    async fn wait_ready_waits_across_unpublished_and_queued_until_ready() {
        let tx = see::sync::Sender::new(());
        let notify = tx.clone();
        let attempts = Arc::new(AtomicUsize::new(0));
        let seen = attempts.clone();
        let worker = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(20));
            notify.send_modify(|_| {});
            std::thread::sleep(Duration::from_millis(20));
            notify.send_modify(|_| {});
            std::thread::sleep(Duration::from_millis(20));
            notify.send_modify(|_| {});
        });
        let result = super::wait_ready_with_budget::<u32, (), _, _>(
            Some(&tx),
            None,
            Arc::new(AtomicBool::new(false)),
            Duration::from_secs(5),
            Duration::from_secs(2),
            move || {
                let seen = seen.clone();
                move || match seen.fetch_add(1, Ordering::AcqRel) {
                    0 | 1 => Ok(Err("Usage has not been published yet".into())),
                    2 => Ok(Err("This Usage report is queued for preparation".into())),
                    _ => Ok(Ok(42)),
                }
            },
            |()| crate::dispatch::Failure::Unavailable("err".into()),
        )
        .await;
        worker.join().unwrap();
        assert_eq!(result.ok(), Some(42));
        assert!(attempts.load(Ordering::Acquire) >= 4);
    }

    #[compio::test]
    async fn wait_ready_does_not_lose_wakeup_during_read() {
        let tx = see::sync::Sender::new(());
        let notify = tx.clone();
        let attempts = Arc::new(AtomicUsize::new(0));
        let seen = attempts.clone();
        let started = Instant::now();
        let result = super::wait_ready_with_budget::<u32, (), _, _>(
            Some(&tx),
            None,
            Arc::new(AtomicBool::new(false)),
            Duration::from_secs(5),
            Duration::from_secs(2),
            move || {
                let seen = seen.clone();
                let notify = notify.clone();
                move || {
                    if seen.fetch_add(1, Ordering::AcqRel) == 0 {
                        notify.send_modify(|_| {});
                        Ok(Err("Usage has not been published yet".into()))
                    } else {
                        Ok(Ok(7))
                    }
                }
            },
            |()| crate::dispatch::Failure::Unavailable("err".into()),
        )
        .await;
        assert_eq!(result.ok(), Some(7));
        assert_eq!(attempts.load(Ordering::Acquire), 2);
        assert!(
            started.elapsed() < Duration::from_millis(500),
            "must not sleep for poll when send_modify occurred during read"
        );
    }

    #[compio::test]
    async fn wait_ready_fails_immediately_on_terminal_reason_and_domain_error() {
        let tx = see::sync::Sender::new(());
        let attempts = Arc::new(AtomicUsize::new(0));
        let seen = attempts.clone();
        let terminal = super::wait_ready_with_budget::<u32, (), _, _>(
            Some(&tx),
            None,
            Arc::new(AtomicBool::new(false)),
            Duration::from_secs(5),
            Duration::from_secs(1),
            move || {
                let seen = seen.clone();
                move || {
                    seen.fetch_add(1, Ordering::AcqRel);
                    Ok(Err("Storage budget exceeded".into()))
                }
            },
            |()| crate::dispatch::Failure::Unavailable("err".into()),
        )
        .await;
        assert!(matches!(
            terminal,
            Err(crate::dispatch::Failure::Unavailable(message))
                if message == "Storage budget exceeded"
        ));
        assert_eq!(attempts.load(Ordering::Acquire), 1);

        let attempts = Arc::new(AtomicUsize::new(0));
        let seen = attempts.clone();
        let domain = super::wait_ready_with_budget::<u32, &str, _, _>(
            Some(&tx),
            None,
            Arc::new(AtomicBool::new(false)),
            Duration::from_secs(5),
            Duration::from_secs(1),
            move || {
                let seen = seen.clone();
                move || {
                    seen.fetch_add(1, Ordering::AcqRel);
                    Err("not_found")
                }
            },
            |err| crate::dispatch::Failure::SessionNotFound(err.into()),
        )
        .await;
        assert!(matches!(
            domain,
            Err(crate::dispatch::Failure::SessionNotFound(message)) if message == "not_found"
        ));
        assert_eq!(attempts.load(Ordering::Acquire), 1);
    }

    #[compio::test]
    async fn wait_ready_stops_on_cancel_drop_and_budget() {
        let tx = see::sync::Sender::new(());
        let cancelled = Arc::new(AtomicBool::new(false));
        let cancel_flag = cancelled.clone();
        let handle = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(25));
            cancel_flag.store(true, Ordering::Release);
        });
        let started = Instant::now();
        let result = super::wait_ready_with_budget::<u32, (), _, _>(
            Some(&tx),
            None,
            cancelled,
            Duration::from_secs(5),
            Duration::from_millis(40),
            || || Ok(Err("Usage has not been published yet".into())),
            |()| crate::dispatch::Failure::Unavailable("err".into()),
        )
        .await;
        handle.join().unwrap();
        assert!(matches!(
            result,
            Err(crate::dispatch::Failure::Unavailable(_))
        ));
        assert!(started.elapsed() < Duration::from_millis(500));

        let tx = see::sync::Sender::new(());
        let rx = tx.subscribe();
        let handle = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(25));
            drop(tx);
        });
        let started = Instant::now();
        let result = super::wait_ready_with_receiver::<u32, (), _, _>(
            Some(rx),
            None,
            Arc::new(AtomicBool::new(false)),
            Duration::from_secs(5),
            Duration::from_secs(2),
            || || Ok(Err("Usage has not been published yet".into())),
            |()| crate::dispatch::Failure::Unavailable("err".into()),
        )
        .await;
        handle.join().unwrap();
        assert!(matches!(
            result,
            Err(crate::dispatch::Failure::Unavailable(message))
                if message == "Usage has not been published yet"
        ));
        assert!(started.elapsed() < Duration::from_millis(500));

        let tx = see::sync::Sender::new(());
        let result = super::wait_ready_with_budget::<u32, (), _, _>(
            Some(&tx),
            None,
            Arc::new(AtomicBool::new(false)),
            Duration::from_millis(80),
            Duration::from_millis(20),
            || || Ok(Err("Usage has not been published yet".into())),
            |()| crate::dispatch::Failure::Unavailable("err".into()),
        )
        .await;
        assert!(matches!(
            result,
            Err(crate::dispatch::Failure::Unavailable(message))
                if message == "Usage has not been published yet"
        ));
    }

    #[compio::test]
    async fn wait_ready_waits_for_analytics_startup_and_fails_once_startup_fails() {
        let tx = see::sync::Sender::new(());
        let starting = Arc::new(AtomicBool::new(true));
        let flag = starting.clone();
        let notify = tx.clone();
        let attempts = Arc::new(AtomicUsize::new(0));
        let seen = attempts.clone();
        let worker = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(25));
            flag.store(false, Ordering::Release);
            notify.send_modify(|_| {});
        });
        let started = Instant::now();
        let ok = super::wait_ready_with_budget::<u32, (), _, _>(
            Some(&tx),
            Some(&starting),
            Arc::new(AtomicBool::new(false)),
            Duration::from_secs(5),
            Duration::from_secs(2),
            move || {
                let seen = seen.clone();
                move || {
                    if seen.fetch_add(1, Ordering::AcqRel) == 0 {
                        Ok(Err("Usage store is unavailable".into()))
                    } else {
                        Ok(Ok(99))
                    }
                }
            },
            |()| crate::dispatch::Failure::Unavailable("err".into()),
        )
        .await;
        worker.join().unwrap();
        assert_eq!(ok.ok(), Some(99));
        assert_eq!(attempts.load(Ordering::Acquire), 2);
        assert!(started.elapsed() < Duration::from_millis(500));

        let attempts = Arc::new(AtomicUsize::new(0));
        let seen = attempts.clone();
        let failed_after_start = super::wait_ready_with_budget::<u32, (), _, _>(
            Some(&tx),
            Some(&starting),
            Arc::new(AtomicBool::new(false)),
            Duration::from_secs(5),
            Duration::from_secs(2),
            move || {
                let seen = seen.clone();
                move || {
                    seen.fetch_add(1, Ordering::AcqRel);
                    Ok(Err("Usage store is unavailable".into()))
                }
            },
            |()| crate::dispatch::Failure::Unavailable("err".into()),
        )
        .await;
        assert!(matches!(
            failed_after_start,
            Err(crate::dispatch::Failure::Unavailable(message))
                if message == "Usage store is unavailable"
        ));
        assert_eq!(attempts.load(Ordering::Acquire), 1);

        let flipping = Arc::new(AtomicBool::new(true));
        let flip_during_read = flipping.clone();
        let attempts = Arc::new(AtomicUsize::new(0));
        let seen = attempts.clone();
        let started = Instant::now();
        let settled_fail = super::wait_ready_with_budget::<u32, (), _, _>(
            Some(&tx),
            Some(&flipping),
            Arc::new(AtomicBool::new(false)),
            Duration::from_secs(5),
            Duration::from_secs(2),
            move || {
                let seen = seen.clone();
                let flip_during_read = flip_during_read.clone();
                move || {
                    if seen.fetch_add(1, Ordering::AcqRel) == 0 {
                        flip_during_read.store(false, Ordering::Release);
                    }
                    Ok(Err("Usage store is unavailable".into()))
                }
            },
            |()| crate::dispatch::Failure::Unavailable("err".into()),
        )
        .await;
        assert!(matches!(
            settled_fail,
            Err(crate::dispatch::Failure::Unavailable(message))
                if message == "Usage store is unavailable"
        ));
        assert_eq!(attempts.load(Ordering::Acquire), 2);
        assert!(started.elapsed() < Duration::from_millis(500));
    }
}
