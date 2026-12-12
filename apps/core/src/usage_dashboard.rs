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
            return failure(None);
        }
        let inputs = [&input.daily, &input.monthly, &input.breakdown]
            .into_iter()
            .filter_map(Clone::clone)
            .collect::<Vec<_>>();
        let prepared = match self
            .views
            .dashboard(&inputs, input.refresh.unwrap_or(false))
        {
            Ok(Some(prepared)) => prepared,
            Ok(None) => return domain::Info::Preparing,
            Err(error) => return failure(Some(&error)),
        };
        let live = match domain::Live::decode(&self.activity.snapshot((self.clock)().1)) {
            Ok(live) => live,
            Err(_) => return failure(None),
        };
        let mut reports = prepared.reports.into_iter();
        if self.closed.load(Ordering::Acquire) {
            return failure(None);
        }
        domain::Info::Ready(Box::new(domain::Ready {
            as_of: prepared.as_of,
            backfilling: prepared.backfilling.then_some(true),
            revision: prepared.revision,
            summary: prepared.summary,
            quota,
            live,
            daily: input.daily.as_ref().and_then(|_| reports.next()),
            monthly: input.monthly.as_ref().and_then(|_| reports.next()),
            breakdown: input.breakdown.as_ref().and_then(|_| reports.next()),
        }))
    }

    pub async fn shutdown(&self) -> Result<(), crate::exec::TaskError> {
        self.closed.store(true, Ordering::Release);
        Ok(())
    }
}

fn failure(error: Option<&ycoding_store::Error>) -> domain::Info {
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
                matches!(failure(Some(error)), domain::Info::Error { message } if message == expected.into())
            );
        }
    }
}
