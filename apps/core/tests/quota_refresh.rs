use maitake_sync::WaitQueue;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use ycoding_core::resources::model::quota::{Cache, Error, normalize_openrouter};
use ycoding_schema::{DomainEncode, parse_json, provider};

fn snapshot() -> ycoding_schema::provider_usage::Snapshot {
    normalize_openrouter(provider::Id("openrouter".into()), "OpenRouter", 100, &parse_json(r#"{"data":{"usage_daily":0,"limit":null,"limit_remaining":null,"is_free_tier":false}}"#).unwrap(), None).unwrap()
}

#[compio::test]
async fn quota_cold_retry_backoff_retains_error_without_inventing_values_and_zero_does_not_hold() {
    let cache = Cache::new();
    let calls = Arc::new(AtomicUsize::new(0));
    for (key, error, holds) in [
        (
            "delay",
            Error::RequestWithRetry {
                status: 429,
                retry_after_ms: 90_000,
            },
            true,
        ),
        (
            "zero",
            Error::RequestWithRetry {
                status: 429,
                retry_after_ms: 0,
            },
            false,
        ),
        ("absent", Error::Request(Some(429)), false),
    ] {
        let observed = calls.clone();
        assert_eq!(
            cache
                .get(key.into(), 0, 100, 60_000, true, move || async move {
                    observed.fetch_add(1, Ordering::SeqCst);
                    Err(error)
                })
                .await
                .unwrap_err(),
            error
        );
        let observed = calls.clone();
        let before = calls.load(Ordering::SeqCst);
        let result = cache
            .get(key.into(), 0, 1000, 60_000, true, move || async move {
                observed.fetch_add(1, Ordering::SeqCst);
                Ok(snapshot())
            })
            .await;
        if holds {
            assert_eq!(result.unwrap_err(), error);
            assert_eq!(calls.load(Ordering::SeqCst), before);
            assert_eq!(
                cache
                    .get(key.into(), 0, 100_000, 60_000, true, || async {
                        Ok(snapshot())
                    })
                    .await
                    .unwrap()
                    .windows[0]
                    .used,
                Some(0.0)
            );
            continue;
        }
        assert_eq!(result.unwrap().windows[0].used, Some(0.0));
        assert_eq!(calls.load(Ordering::SeqCst), before + 1);
    }
    cache.shutdown().await.unwrap();
}

#[test]
fn quota_absent_is_not_zero_and_payload_is_not_exposed() {
    let result = snapshot();
    assert_eq!(result.windows.len(), 1);
    assert_eq!(result.windows[0].used, Some(0.0));
    assert_eq!(result.windows[0].limit, None);
    assert_eq!(result.windows[0].remaining, None);
    assert_eq!(result.source, "provider_api".into());
    assert_eq!(result.stability, "stable".into());
    let encoded = result.encode();
    assert!(!format!("{encoded:?}").contains("is_free_tier"));
    for response in [r#"{}"#, r#"{"data":{"usage_daily":-1}}"#] {
        assert!(
            normalize_openrouter(
                provider::Id("openrouter".into()),
                "OpenRouter",
                100,
                &parse_json(response).unwrap(),
                None
            )
            .is_err()
        );
    }
}

#[compio::test]
async fn coalesces_refresh_and_preserves_stale_values_without_masking_initial_error() {
    let cache = Cache::new();
    let entered = Arc::new(WaitQueue::new());
    let release = Arc::new(WaitQueue::new());
    let calls = Arc::new(AtomicUsize::new(0));
    let first = {
        let cache = cache.clone();
        let entered = entered.clone();
        let release = release.clone();
        let calls = calls.clone();
        ycoding_core::exec::spawn(async move {
            cache
                .get(
                    "fixture".into(),
                    0,
                    100,
                    60_000,
                    false,
                    move || async move {
                        calls.fetch_add(1, Ordering::SeqCst);
                        entered.wake();
                        let _ = release.wait().await;
                        Ok(snapshot())
                    },
                )
                .await
        })
    };
    let _ = entered.wait().await;
    let mut second = Box::pin({
        let cache = cache.clone();
        let calls = calls.clone();
        async move {
            cache
                .get("fixture".into(), 0, 100, 60_000, true, move || async move {
                    calls.fetch_add(1, Ordering::SeqCst);
                    Ok(snapshot())
                })
                .await
        }
    });
    {
        use futures_util::FutureExt;
        futures_util::select_biased! { _ = (&mut second).fuse() => panic!("refresh must join pending load"), _ = std::future::ready(()).fuse() => {} }
    }
    release.wake();
    assert_eq!(first.await.unwrap().unwrap().status, "available".into());
    assert_eq!(second.await.unwrap().status, "available".into());
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let stale = cache
        .get("fixture".into(), 0, 70_000, 60_000, true, || async {
            Err(Error::Request(Some(503)))
        })
        .await
        .unwrap();
    assert_eq!(stale.status, "stale".into());
    assert_eq!(stale.windows[0].used, Some(0.0));
    assert_eq!(stale.message, Some("Provider usage refresh failed".into()));
    assert_eq!(
        cache
            .get("empty".into(), 0, 0, 60_000, false, || async {
                Err(Error::Request(Some(401)))
            })
            .await
            .unwrap_err(),
        Error::Request(Some(401))
    );
    cache.shutdown().await.unwrap();
}

fn used(value: u32) -> ycoding_schema::provider_usage::Snapshot {
    normalize_openrouter(provider::Id("openrouter".into()), "OpenRouter", 100, &parse_json(&format!(r#"{{"data":{{"usage_daily":{value},"limit":null,"limit_remaining":null,"is_free_tier":false}}}}"#)).unwrap(), None).unwrap()
}

fn daily(snapshot: Option<ycoding_schema::provider_usage::Snapshot>) -> Option<f64> {
    snapshot.and_then(|snapshot| snapshot.windows[0].used)
}

#[compio::test]
async fn peek_is_read_only_across_expiry_and_pending_refresh_and_never_serves_an_unloaded_generation()
 {
    let cache = Cache::new();
    assert_eq!(cache.peek("account", 0).unwrap(), None);
    cache
        .get("account".into(), 1, 1_000, 10, false, || async {
            Ok(used(25))
        })
        .await
        .unwrap();
    assert_eq!(daily(cache.peek("account", 1).unwrap()), Some(25.0));
    assert_eq!(daily(cache.peek("account", 0).unwrap()), Some(25.0));
    assert_eq!(cache.peek("account", 2).unwrap(), None);
    let entered = Arc::new(WaitQueue::new());
    let release = Arc::new(WaitQueue::new());
    let refresh = {
        let cache = cache.clone();
        let entered = entered.clone();
        let release = release.clone();
        ycoding_core::exec::spawn(async move {
            cache
                .get("account".into(), 1, 100_000, 10, true, move || async move {
                    entered.wake();
                    let _ = release.wait().await;
                    Ok(used(40))
                })
                .await
        })
    };
    let _ = entered.wait().await;
    assert_eq!(daily(cache.peek("account", 1).unwrap()), Some(25.0));
    release.wake();
    assert_eq!(daily(Some(refresh.await.unwrap().unwrap())), Some(40.0));
    assert_eq!(daily(cache.peek("account", 1).unwrap()), Some(40.0));
    cache.shutdown().await.unwrap();
}

#[compio::test]
async fn generation_rotations_reuse_one_entry_and_the_cache_evicts_only_the_least_recent_account() {
    let cache = Cache::new();
    for index in 0..256u32 {
        cache
            .get(
                format!("account-{index}"),
                0,
                1_000,
                60_000,
                false,
                move || async move { Ok(used(index)) },
            )
            .await
            .unwrap();
    }
    for generation in 1..=300u32 {
        cache
            .get(
                "account-0".into(),
                i64::from(generation),
                1_000,
                60_000,
                false,
                move || async move { Ok(used(generation)) },
            )
            .await
            .unwrap();
    }
    for index in 1..256u32 {
        let value = cache
            .get(
                format!("account-{index}"),
                0,
                1_000,
                60_000,
                false,
                || async { Err(Error::Request(Some(599))) },
            )
            .await
            .unwrap();
        assert_eq!(value.status, "available".into(), "account-{index}");
        assert_eq!(daily(Some(value)), Some(f64::from(index)));
    }
    cache
        .get("overflow".into(), 0, 1_000, 60_000, false, || async {
            Ok(used(400))
        })
        .await
        .unwrap();
    assert_eq!(cache.peek("account-0", 300).unwrap(), None);
    assert_eq!(daily(cache.peek("account-1", 0).unwrap()), Some(1.0));
    let reloaded = cache
        .get("account-0".into(), 300, 1_000, 60_000, false, || async {
            Ok(used(500))
        })
        .await
        .unwrap();
    assert_eq!(daily(Some(reloaded)), Some(500.0));
    cache.shutdown().await.unwrap();
}
