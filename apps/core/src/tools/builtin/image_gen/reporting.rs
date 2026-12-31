use super::{Context, Failure, Operation, Original, Provider, Service, ToolOutput};
use crate::session::{
    generation_meter::{Meter, Outcome},
    projector, prompt_cache,
    provider_request::{Begin, Completion, Pending, recorded_fields},
    usage,
};
use std::{
    sync::{Arc, OnceLock},
    time::{Duration, Instant},
};
use ycoding_ai::llm;
use ycoding_schema::{DomainEncode, JsonValue, model, provider};
use ycoding_store::{
    analytics::operations::{MediaCohort, Metric, Outcome as Status},
    session::NewEvent,
};

pub(super) struct Report {
    service: Service,
    begin: Begin,
    pending: Option<Pending>,
    route: Provider,
    dispatch: Arc<OnceLock<(MediaCohort, Instant)>>,
    elapsed: Option<Duration>,
    failure: Metric,
    original: Option<(u32, u32, u64)>,
    usage: Option<llm::Usage>,
}

impl Report {
    pub(super) async fn begin(
        service: &Service,
        context: &Context,
        route: Provider,
    ) -> Result<Self, Failure> {
        let (provider, model, route_id) = match route {
            Provider::GptImage => ("openai", "gpt-image-2", "chatgpt-images"),
            Provider::NanoBanana => ("antigravity", "image-generator", "antigravity-acp-images"),
        };
        let begin = Begin {
            session: context.session_id.clone(),
            model: model::Ref {
                id: model.into(),
                provider_id: provider::Id(provider.into()),
                variant: None,
                profile: None,
            },
            route_id: route_id.into(),
            connection_identity_digest: None,
            prompt_cache_key: prompt_cache::sha256(&ycoding_schema::stringify_json(
                &context.invocation_id().encode(),
            )),
            system_digest: prompt_cache::system_digest(&[]),
            tool_digest: prompt_cache::tool_digest(&[]),
        };
        let pending = service
            .begin_provider_request_attributed(&begin, context.attribution.clone())
            .await
            .map_err(|_| {
                Failure::message("Unable to record the image request; nothing was sent")
            })?;
        Ok(Self {
            service: service.clone(),
            begin,
            pending: Some(pending),
            route,
            dispatch: Arc::default(),
            elapsed: None,
            failure: Metric::MediaFailureProvider,
            original: None,
            usage: None,
        })
    }

    pub(super) fn dispatch(&mut self, operation: Operation) {
        self.on_dispatch(operation)();
    }

    pub(super) fn on_dispatch(&self, operation: Operation) -> impl FnOnce() + Send + 'static {
        let dispatch = self.dispatch.clone();
        let route = self.route;
        move || {
            let cohort = match (route, operation) {
                (Provider::GptImage, Operation::Generate) => MediaCohort::GptImageGenerate,
                (Provider::GptImage, Operation::Edit) => MediaCohort::GptImageEdit,
                (Provider::NanoBanana, Operation::Generate) => MediaCohort::NanoBananaGenerate,
                (Provider::NanoBanana, Operation::Edit) => MediaCohort::NanoBananaEdit,
                (_, Operation::Save) => return,
            };
            dispatch.get_or_init(|| (cohort, Instant::now()));
        }
    }

    pub(super) fn returned(&mut self, usage: Option<llm::Usage>) {
        self.elapsed = self.dispatch.get().map(|(_, start)| start.elapsed());
        self.usage = usage;
        self.failure = Metric::MediaFailureAccess;
    }

    pub(super) fn failed(&mut self, code: &'static str) {
        if self.route == Provider::NanoBanana
            && matches!(code, "permission" | "invalid_input" | "unavailable")
        {
            self.pending = None;
            return;
        }
        self.failure = match code {
            "access" | "authentication" | "subscription" | "unavailable" | "capability" => {
                Metric::MediaFailureAccess
            }
            "quota" | "rate_limit" => Metric::MediaFailureQuota,
            "permission" | "native_permission" | "native_execution" | "refusal" => {
                Metric::MediaFailurePolicy
            }
            "artifact" | "malformed_response" | "verification" => Metric::MediaFailureVerification,
            "storage" | "cleanup" => Metric::MediaFailureStorage,
            "timeout" => Metric::MediaFailureTimeout,
            "interrupted" => Metric::MediaInterrupted,
            _ => Metric::MediaFailureProvider,
        };
    }

    pub(super) fn verified(&mut self, image: &Original) {
        self.original = Some((
            image.picture.width,
            image.picture.height,
            image.bytes.len() as u64,
        ));
        self.failure = Metric::MediaFailureStorage;
    }

    pub(super) fn finish(&mut self, result: &Result<ToolOutput, Failure>) {
        self.settle(match result {
            Ok(_) => Outcome::Completed,
            Err(Failure::Cancelled) => Outcome::Cancelled,
            Err(_) => Outcome::Failed,
        });
    }

    fn observations(&self, outcome: Outcome) -> Vec<(Metric, u64, Status)> {
        let (metric, status) = match outcome {
            Outcome::Completed => (Metric::MediaCompleted, Status::Ok),
            Outcome::Cancelled => (Metric::MediaCancelled, Status::Cancelled),
            Outcome::Failed if self.failure == Metric::MediaFailureTimeout => {
                (self.failure, Status::Timeout)
            }
            Outcome::Failed => (self.failure, Status::Failed),
        };
        let mut observations = vec![(metric, 1, status)];
        if outcome == Outcome::Completed
            && let Some((width, height, bytes)) = self.original
        {
            observations.extend([
                (Metric::MediaResults, 1, Status::Ok),
                (Metric::MediaWidthPixels, u64::from(width), Status::Ok),
                (Metric::MediaHeightPixels, u64::from(height), Status::Ok),
                (Metric::MediaBytes, bytes, Status::Ok),
            ]);
        }
        if let Some(usage) = &self.usage {
            let input = match self.route {
                Provider::GptImage => usage.input_tokens,
                Provider::NanoBanana => usage.non_cached_input_tokens,
            };
            for (metric, count) in [
                (Metric::MediaInputTokens, input),
                (Metric::MediaOutputTokens, usage.output_tokens),
                (Metric::MediaTotalTokens, usage.total_tokens),
            ] {
                if let Some(count) = count.filter(|value| {
                    value.fract() == 0.0 && (0.0..=9_007_199_254_740_991.0).contains(value)
                }) {
                    observations.push((metric, count as u64, Status::Ok));
                }
            }
        }
        observations
    }

    fn settle(&mut self, outcome: Outcome) {
        let (Some(pending), Some(&(cohort, start))) = (self.pending.take(), self.dispatch.get())
        else {
            return;
        };
        let mut meter = Meter::new(pending.id.clone(), 1, self.begin.model.clone(), 0);
        meter.settle(
            outcome,
            self.elapsed
                .unwrap_or_else(|| start.elapsed())
                .as_nanos()
                .min(u64::MAX as u128) as u64,
        );
        let observations = self.observations(outcome);
        let usage = self.usage.as_ref();
        let now = chrono::Utc::now().timestamp_millis();
        let completion = Completion {
            outcome,
            source: "prompt",
            agent: &"image_gen".into(),
            invalidation: "provider-not-reported",
            continuation: "full",
            attempts: 1,
            cache_read_reported: usage.and_then(|u| u.cache_read_input_tokens).map(|_| true),
            cache_write_reported: usage.and_then(|u| u.cache_write_input_tokens).map(|_| true),
            usage_reported: usage::reported(usage),
            timing: None,
            cost: None,
            tokens: &usage::tokens(usage),
            time: now,
        };
        let result = (|| {
            let JsonValue::Object(mut fields) =
                recorded_fields(&self.begin, &pending, &completion)?
            else {
                return Err(ycoding_store::Error::Rejected("Invalid image usage record"));
            };
            fields.insert("sessionID".into(), self.begin.session.encode());
            let id = projector::random_event_id()?.as_lossless().clone();
            let aggregate_id = self.begin.session.as_lossless().clone();
            self.service.client.submit_owned(
                move |tx| {
                    if let Some(timing) = meter.recorded_timing(crate::telemetry::allowed(tx)?) {
                        fields.insert("timing".into(), timing);
                    }
                    projector::append(
                        tx,
                        &NewEvent {
                            id,
                            aggregate_id,
                            type_: "session.provider.request.recorded.2".into(),
                            created: now,
                            data: JsonValue::Object(fields),
                        },
                    )
                    .map(|_| ())
                },
                move |status| {
                    if status.is_ok() {
                        for (metric, value, status) in observations {
                            cohort.record(metric, value, status);
                        }
                    } else {
                        tracing::error!("Image usage settlement failed");
                    }
                    drop(pending);
                },
            )
        })();
        if result.is_err() {
            tracing::error!("Image usage settlement could not be submitted");
        }
    }
}

impl Drop for Report {
    fn drop(&mut self) {
        self.settle(Outcome::Cancelled);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support;
    use std::ops::Bound::Unbounded;
    use ycoding_store::{Store, resources, session::EventTable};

    async fn consent(store: &Store, enabled: bool) {
        store
            .submit(move |tx| {
                resources::ConsentTable::put(
                    tx,
                    &resources::Consent {
                        id: 1,
                        enabled: i64::from(enabled),
                        notice_version: ycoding_schema::telemetry::CURRENT_NOTICE_VERSION,
                        decided_at: 1,
                    },
                )
            })
            .unwrap()
            .await
            .unwrap();
    }

    async fn requests(store: &Store) -> Vec<resources::Request> {
        store.submit(|_| Ok(())).unwrap().await.unwrap();
        store
            .snapshot()
            .unwrap()
            .scan::<resources::RequestTable>(Unbounded, Unbounded, 8)
            .unwrap()
    }

    async fn begin(store: &Store, provider: Provider) -> Report {
        Report::begin(
            &Service::new(store.client()),
            &Context::new("ses_one", "build", "msg_images", "private-call").unwrap(),
            provider,
        )
        .await
        .unwrap()
    }

    #[compio::test]
    async fn media_telemetry_images_skip_undispatched_work() {
        let store = test_support::store();
        drop(begin(&store, Provider::NanoBanana).await);
        let negotiating = begin(&store, Provider::NanoBanana).await;
        let notify = negotiating.on_dispatch(Operation::Generate);
        drop(negotiating);
        drop(notify);
        let mut save = begin(&store, Provider::GptImage).await;
        save.dispatch(Operation::Save);
        drop(save);
        let mut stale = begin(&store, Provider::GptImage).await;
        stale.finish(&Err(Failure::Cancelled));
        drop(stale);
        assert!(requests(&store).await.is_empty());
    }

    #[compio::test]
    async fn media_telemetry_images_settlement_consent_and_partial_gpt_usage() {
        let store = test_support::store();
        consent(&store, true).await;
        let mut report = begin(&store, Provider::GptImage).await;
        report.dispatch(Operation::Generate);
        consent(&store, false).await;
        report.returned(Some(llm::Usage {
            input_tokens: Some(29.0),
            output_tokens: Some(8.0),
            total_tokens: Some(37.0),
            provider_metadata: Some(JsonValue::String("private-marker".into())),
            ..Default::default()
        }));
        report.failed("verification");
        assert_eq!(
            report.observations(Outcome::Failed),
            [
                (Metric::MediaFailureVerification, 1, Status::Failed),
                (Metric::MediaInputTokens, 29, Status::Ok),
                (Metric::MediaOutputTokens, 8, Status::Ok),
                (Metric::MediaTotalTokens, 37, Status::Ok),
            ]
        );
        report.finish(&Err(Failure::message("private-error")));
        report.finish(&Err(Failure::Cancelled));
        drop(report);
        let rows = requests(&store).await;
        assert_eq!(rows.len(), 1);
        let row = &rows[0];
        assert!(row.timing.is_none(), "consent revoked before settlement");
        assert_eq!(row.route_id.as_str(), Some("chatgpt-images"));
        assert_eq!(row.agent.as_str(), Some("image_gen"));
        assert_eq!(row.outcome.as_ref().unwrap().as_str(), Some("failed"));
        assert_eq!(row.usage_reported, Some(0));
        assert_eq!(row.tokens.domain().unwrap().output.get(), 8.0);
        assert!(row.cost.is_none() && row.connection_identity_digest.is_none());
        assert!(row.cache_read_reported.is_none() && row.cache_write_reported.is_none());
        let events = store
            .snapshot()
            .unwrap()
            .scan::<EventTable>(Unbounded, Unbounded, 2)
            .unwrap();
        assert_eq!(events.len(), 1);
        assert!(!ycoding_schema::stringify_json(&events[0].data).contains("private-"));
    }

    #[compio::test]
    async fn media_telemetry_images_explicit_zero_cache_write_and_late_consent() {
        let store = test_support::store();
        let mut report = begin(&store, Provider::NanoBanana).await;
        report.dispatch(Operation::Edit);
        consent(&store, true).await;
        report.returned(Some(llm::Usage {
            non_cached_input_tokens: Some(0.0),
            output_tokens: Some(8.0),
            reasoning_tokens: Some(2.0),
            cache_read_input_tokens: Some(4.0),
            cache_write_input_tokens: Some(0.0),
            ..Default::default()
        }));
        let bytes = include_bytes!("../../../resources/image/small.png");
        let image = Original {
            bytes: bytes.to_vec(),
            picture: super::super::inspect(bytes, Some("image/png"), false).unwrap(),
        };
        report.verified(&image);
        assert_eq!(
            report.observations(Outcome::Completed),
            [
                (Metric::MediaCompleted, 1, Status::Ok),
                (Metric::MediaResults, 1, Status::Ok),
                (
                    Metric::MediaWidthPixels,
                    u64::from(image.picture.width),
                    Status::Ok
                ),
                (
                    Metric::MediaHeightPixels,
                    u64::from(image.picture.height),
                    Status::Ok
                ),
                (Metric::MediaBytes, bytes.len() as u64, Status::Ok),
                (Metric::MediaInputTokens, 0, Status::Ok),
                (Metric::MediaOutputTokens, 8, Status::Ok),
            ]
        );
        assert_eq!(
            report.observations(Outcome::Failed),
            [
                (Metric::MediaFailureStorage, 1, Status::Failed),
                (Metric::MediaInputTokens, 0, Status::Ok),
                (Metric::MediaOutputTokens, 8, Status::Ok),
            ]
        );
        report.finish(&Ok(ToolOutput {
            structured: JsonValue::Null,
            content: vec![],
        }));
        drop(report);
        let rows = requests(&store).await;
        assert_eq!(rows.len(), 1);
        let row = &rows[0];
        assert_eq!(row.route_id.as_str(), Some("antigravity-acp-images"));
        assert_eq!(row.agent.as_str(), Some("image_gen"));
        assert_eq!(row.outcome.as_ref().unwrap().as_str(), Some("completed"));
        assert_eq!(row.usage_reported, Some(1));
        assert_eq!(row.cache_read_reported, Some(1));
        assert_eq!(row.cache_write_reported, Some(1));
        let timing = row.timing.as_ref().unwrap().domain().unwrap();
        assert!(timing.total_ms.is_some() && timing.first_output_ms.is_none());
        assert_eq!(row.tokens.domain().unwrap().output.get(), 6.0);
        assert!(row.cost.is_none());
    }

    #[compio::test]
    async fn media_telemetry_images_dispatched_drop_records_only_a_cancellation() {
        let store = test_support::store();
        let mut report = begin(&store, Provider::NanoBanana).await;
        report.dispatch(Operation::Generate);
        assert_eq!(
            report.observations(Outcome::Cancelled),
            [(Metric::MediaCancelled, 1, Status::Cancelled)]
        );
        drop(report);
        let rows = requests(&store).await;
        assert_eq!(rows.len(), 1);
        let row = &rows[0];
        assert_eq!(row.outcome.as_ref().unwrap().as_str(), Some("cancelled"));
        assert_eq!(row.usage_reported, Some(0));
        assert!(row.timing.is_none() && row.cost.is_none());
        assert!(row.cache_read_reported.is_none() && row.cache_write_reported.is_none());
    }

    #[compio::test]
    async fn media_telemetry_images_rejected_acp_launch_is_not_a_dispatch() {
        let store = test_support::store();
        for code in ["permission", "invalid_input", "unavailable"] {
            let mut report = begin(&store, Provider::NanoBanana).await;
            report.dispatch(Operation::Generate);
            report.failed(code);
            report.finish(&Err(Failure::message("local launch rejected")));
        }
        assert!(
            requests(&store).await.is_empty(),
            "local ACP launch rejections must not count as dispatched requests"
        );
        for code in ["native_permission", "native_execution", "refusal"] {
            let mut report = begin(&store, Provider::NanoBanana).await;
            report.dispatch(Operation::Edit);
            report.failed(code);
            assert_eq!(
                report.observations(Outcome::Failed),
                [(Metric::MediaFailurePolicy, 1, Status::Failed)]
            );
            report.finish(&Err(Failure::message("dispatched operation failed")));
        }
        let rows = requests(&store).await;
        assert_eq!(rows.len(), 3);
        for row in rows {
            assert_eq!(row.outcome.unwrap().as_str(), Some("failed"));
            assert_eq!(row.route_id.as_str(), Some("antigravity-acp-images"));
            assert_eq!(row.attempts, 1);
        }
        let events = store
            .snapshot()
            .unwrap()
            .scan::<EventTable>(Unbounded, Unbounded, 8)
            .unwrap();
        assert_eq!(events.len(), 3);
    }

    #[compio::test]
    async fn media_telemetry_images_have_closed_failure_categories_and_sparse_usage() {
        let store = test_support::store();
        let mut report = begin(&store, Provider::GptImage).await;
        report.dispatch(Operation::Edit);
        report.returned(Some(llm::Usage {
            total_tokens: Some(0.0),
            ..Default::default()
        }));
        for (code, expected) in [
            ("subscription", Metric::MediaFailureAccess),
            ("quota", Metric::MediaFailureQuota),
            ("rate_limit", Metric::MediaFailureQuota),
            ("native_permission", Metric::MediaFailurePolicy),
            ("refusal", Metric::MediaFailurePolicy),
            ("artifact", Metric::MediaFailureVerification),
            ("cleanup", Metric::MediaFailureStorage),
            ("interrupted", Metric::MediaInterrupted),
            ("private-marker", Metric::MediaFailureProvider),
        ] {
            report.failed(code);
            assert_eq!(
                report.observations(Outcome::Failed),
                [
                    (expected, 1, Status::Failed),
                    (Metric::MediaTotalTokens, 0, Status::Ok),
                ]
            );
        }
        report.failed("timeout");
        assert_eq!(
            report.observations(Outcome::Failed)[0],
            (Metric::MediaFailureTimeout, 1, Status::Timeout)
        );
        report.finish(&Err(Failure::message("private-marker")));
        let rows = requests(&store).await;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].usage_reported, Some(0));
        assert!(rows[0].cost.is_none());
    }
}
