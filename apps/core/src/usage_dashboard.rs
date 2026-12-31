use crate::{generation_activity, usage_view};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use ycoding_schema::{DomainDecode, usage_dashboard as domain};

#[derive(Clone)]
pub struct Service {
    views: usage_view::Service,
    activity: generation_activity::Service,
    clock: Arc<dyn Fn() -> (i64, u64) + Send + Sync>,
    closed: Arc<AtomicBool>,
}

impl Service {
    pub fn new(
        views: usage_view::Service,
        activity: generation_activity::Service,
        clock: Arc<dyn Fn() -> (i64, u64) + Send + Sync>,
    ) -> Self {
        Self {
            views,
            activity,
            clock,
            closed: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn read(&self, quota: domain::Quota, input: &domain::Input) -> domain::Info {
        if self.closed.load(Ordering::Acquire) {
            return failure(None, None);
        }
        if let Some(message) = ycoding_store::analytics::stopped_reason() {
            return domain::Info::Error {
                message: message.into(),
                quota: Some(quota),
            };
        }
        let inputs = [&input.daily, &input.monthly, &input.breakdown]
            .into_iter()
            .filter_map(Clone::clone)
            .collect::<Vec<_>>();
        let prepared = match self
            .views
            .dashboard_isolated(&inputs, input.refresh.unwrap_or(false))
        {
            Ok(Some(prepared)) => prepared,
            Ok(None) => {
                return domain::Info::Preparing {
                    quota: Some(quota),
                    notice: self.views.rebuilding_notice(),
                };
            }
            Err(error) => return failure(Some(&error), Some(quota)),
        };
        let live = match domain::Live::decode(&self.activity.snapshot((self.clock)().1)) {
            Ok(live) => live,
            Err(_) => {
                tracing::warn!(
                    "Usage dashboard live activity decode failed; isolating live section"
                );
                domain::Live {
                    as_of: prepared.as_of,
                    active: ycoding_schema::schema::NonNegativeInt::new(0)
                        .expect("zero is non-negative"),
                    streaming: ycoding_schema::schema::NonNegativeInt::new(0)
                        .expect("zero is non-negative"),
                    output_tokens_per_second: None,
                    models: Vec::new(),
                    history: Vec::new(),
                }
            }
        };
        let mut reports = prepared.reports.into_iter();
        if self.closed.load(Ordering::Acquire) {
            return failure(None, None);
        }
        domain::Info::Ready(Box::new(domain::Ready {
            as_of: prepared.as_of,
            backfilling: prepared.backfilling.then_some(true),
            features: self
                .views
                .features(&prepared.revision)
                .filter(|report| report.as_of == prepared.as_of),
            revision: prepared.revision,
            summary: prepared.summary,
            quota,
            live,
            daily: input.daily.as_ref().and_then(|_| reports.next().flatten()),
            monthly: input
                .monthly
                .as_ref()
                .and_then(|_| reports.next().flatten()),
            breakdown: input
                .breakdown
                .as_ref()
                .and_then(|_| reports.next().flatten()),
        }))
    }

    pub async fn shutdown(&self) -> Result<(), crate::exec::TaskError> {
        self.closed.store(true, Ordering::Release);
        Ok(())
    }
}

fn failure(error: Option<&ycoding_store::Error>, quota: Option<domain::Quota>) -> domain::Info {
    let message = match error {
        Some(ycoding_store::Error::StorageBudgetExceeded) => {
            "YCoding storage budget is exhausted. Reclaim storage and retry Usage."
        }
        Some(ycoding_store::Error::Record(error))
            if matches!(
                error.downcast_ref::<ycoding_store::analytics::Error>(),
                Some(ycoding_store::analytics::Error::Store(
                    ycoding_store::Error::StorageBudgetExceeded
                ))
            ) =>
        {
            "YCoding storage budget is exhausted. Reclaim storage and retry Usage."
        }
        Some(ycoding_store::Error::Record(error))
            if matches!(
                error.downcast_ref::<ycoding_store::analytics::Error>(),
                Some(ycoding_store::analytics::Error::StorageBudgetExceeded)
            ) =>
        {
            "Usage analytics storage budget is exhausted. Reclaim analytics storage and retry Usage."
        }
        _ => "Usage dashboard preparation failed",
    };
    domain::Info::Error {
        message: message.into(),
        quota,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capacity_errors_report_the_affected_storage_without_hiding_other_failures() {
        let analytics = ycoding_store::Error::Record(Box::new(
            ycoding_store::analytics::Error::StorageBudgetExceeded,
        ));
        for (error, expected) in [
            (
                &ycoding_store::Error::StorageBudgetExceeded,
                "YCoding storage budget is exhausted. Reclaim storage and retry Usage.",
            ),
            (
                &analytics,
                "Usage analytics storage budget is exhausted. Reclaim analytics storage and retry Usage.",
            ),
            (
                &ycoding_store::Error::Rejected("synthetic"),
                "Usage dashboard preparation failed",
            ),
        ] {
            assert!(
                matches!(failure(Some(error), None), domain::Info::Error { message, .. } if message == expected.into())
            );
        }
    }

    #[test]
    fn failed_optional_report_section_is_isolated_while_summary_stays_ready() {
        use ycoding_schema::parse_json;
        use ycoding_store::{Metadata, Options, Store, analytics, native};

        let _serial = crate::usage_view::ANALYTICS_TEST_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let store = Store::disposable(
            Options::core(),
            native::catalog(native::DatabaseKind::Core),
            Metadata::new([74; 16], 1),
        )
        .unwrap();
        let client = store.client();
        let root = std::env::temp_dir().join(format!(
            "ycoding-dashboard-isolate-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let engine = analytics::reports::start(client.clone(), &root).unwrap();
        while !ycoding_store::usage_cells::maintain(&client).unwrap() {}
        let views =
            usage_view::Service::new(crate::session::store::Service::new(client.clone()), None);
        assert!(views.publish().unwrap());
        engine.prepare_presentations().unwrap();

        let query = domain::Input::decode(&parse_json(r#"{"breakdown":{"group":"day"}}"#).unwrap())
            .unwrap();
        let key = ycoding_schema::stringify_json(&ycoding_schema::JsonValue::Array(vec![
            ycoding_schema::JsonValue::Null,
            parse_json(r#"{"group":"day","offset":0,"limit":100,"sort":"key","order":"asc"}"#)
                .unwrap(),
        ]));
        assert!(
            engine
                .request_presentation(key, false, || {
                    Err(ycoding_store::Error::Rejected("synthetic breakdown error"))
                })
                .unwrap()
                .is_none()
        );
        assert!(engine.prepare_presentations().is_err());

        let service = Service::new(
            views,
            generation_activity::Service::new(0, 0),
            Arc::new(|| (1_000, 0)),
        );
        let result = service.read(domain::Quota::Preparing, &query);
        let domain::Info::Ready(ready) = result else {
            panic!("expected ready dashboard with isolated failed breakdown, got {result:?}");
        };
        assert!(ready.breakdown.is_none());

        engine.shutdown().unwrap();
        let _ = std::fs::remove_dir_all(&root);
        store.shutdown().unwrap();
    }

    #[test]
    fn cold_dashboard_keeps_explicit_local_recipes_until_publication() {
        use ycoding_schema::parse_json;
        use ycoding_store::{Metadata, Options, Store, analytics, native};

        let _serial = crate::usage_view::ANALYTICS_TEST_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let store = Store::disposable(
            Options::core(),
            native::catalog(native::DatabaseKind::Core),
            Metadata::new([76; 16], 1),
        )
        .unwrap();
        let client = store.client();
        let root = std::env::temp_dir().join(format!(
            "ycoding-dashboard-cold-{}",
            crate::meeting::store::uuid().unwrap()
        ));
        let engine = analytics::reports::start(client.clone(), &root).unwrap();
        let views =
            usage_view::Service::new(crate::session::store::Service::new(client.clone()), None);
        let service = Service::new(
            views.clone(),
            generation_activity::Service::new(0, 0),
            Arc::new(|| (1_000, 0)),
        );
        let mut query = domain::Input::decode(
            &parse_json(r#"{"daily":{"group":"day","timeZone":"Asia/Bangkok","limit":30},"monthly":{"group":"model","timeZone":"Asia/Bangkok","limit":200},"breakdown":{"group":"model","limit":25}}"#).unwrap(),
        )
        .unwrap();
        for refresh in [false, true, true] {
            query.refresh = Some(refresh);
            assert!(matches!(
                service.read(domain::Quota::Preparing, &query),
                domain::Info::Preparing { .. }
            ));
            engine.prepare_presentations().unwrap();
        }
        while !ycoding_store::usage_cells::maintain(&client).unwrap() {}
        assert!(views.publish().unwrap());
        engine.prepare_presentations().unwrap();
        query.refresh = Some(false);
        let domain::Info::Ready(ready) = service.read(domain::Quota::Preparing, &query) else {
            panic!("expected the published summary");
        };
        assert!(ready.daily.is_some() && ready.monthly.is_some() && ready.breakdown.is_some());
        assert!(matches!(ready.quota, domain::Quota::Preparing));
        engine.shutdown().unwrap();
        std::fs::remove_dir_all(root).unwrap();
        store.shutdown().unwrap();
    }

    #[test]
    fn missing_optional_report_section_is_isolated_and_queued_once() {
        use std::sync::atomic::AtomicUsize;
        use ycoding_schema::parse_json;
        use ycoding_store::{Metadata, Options, Store, analytics, native};

        let _serial = crate::usage_view::ANALYTICS_TEST_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let store = Store::disposable(
            Options::core(),
            native::catalog(native::DatabaseKind::Core),
            Metadata::new([75; 16], 1),
        )
        .unwrap();
        let client = store.client();
        let root = std::env::temp_dir().join(format!(
            "ycoding-dashboard-missing-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let engine = analytics::reports::start(client.clone(), &root).unwrap();
        while !ycoding_store::usage_cells::maintain(&client).unwrap() {}
        let views =
            usage_view::Service::new(crate::session::store::Service::new(client.clone()), None);
        assert!(views.publish().unwrap());
        let daily_input = ycoding_schema::provider_request::ReportInput::decode(
            &parse_json(r#"{"group":"day"}"#).unwrap(),
        )
        .unwrap();
        views
            .refresh_prepared(std::slice::from_ref(&daily_input))
            .unwrap();
        engine.prepare_presentations().unwrap();

        let queued = Arc::new(AtomicUsize::new(0));
        let observed = queued.clone();
        let _observation = engine.observe_presentations(move |change| {
            if matches!(change, analytics::PresentationChange::Queued) {
                observed.fetch_add(1, Ordering::SeqCst);
            }
        });

        let query = domain::Input::decode(
            &parse_json(r#"{"daily":{"group":"day"},"breakdown":{"group":"model"}}"#).unwrap(),
        )
        .unwrap();
        let service = Service::new(
            views,
            generation_activity::Service::new(0, 0),
            Arc::new(|| (1_000, 0)),
        );
        let result = service.read(domain::Quota::Preparing, &query);
        let domain::Info::Ready(ready) = result else {
            panic!("expected ready dashboard with isolated missing breakdown, got {result:?}");
        };
        assert!(ready.daily.is_some());
        assert!(ready.breakdown.is_none());
        assert_eq!(queued.load(Ordering::SeqCst), 1);
        assert!(matches!(
            service.read(domain::Quota::Preparing, &query),
            domain::Info::Ready(ready) if ready.breakdown.is_none()
        ));
        assert_eq!(queued.load(Ordering::SeqCst), 1);

        engine.shutdown().unwrap();
        let _ = std::fs::remove_dir_all(&root);
        store.shutdown().unwrap();
    }
}
