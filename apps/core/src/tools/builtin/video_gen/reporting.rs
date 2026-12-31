use super::{Context, Job, Stage};
use crate::session::{
    generation_meter::Outcome, key, projector, prompt_cache, provider_request, usage,
};
use serde::{Deserialize, Serialize};
use ycoding_schema::{
    DomainEncode, ObjectEncoder, model, parse_json, provider, provider_request::Id, session,
    stringify_json,
};
use ycoding_store::{
    Error, Write,
    analytics::operations::{MediaCohort, Metric, Outcome as Status},
    resources::{RequestTable, UsageAnalyticsRequestTable},
    session::{NewEvent, SessionTable},
};

#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct Reporting {
    submitted_at_ms: Option<u64>,
    settled: bool,
    usage_anchor: Option<String>,
}

impl Job {
    pub(super) fn attribute(&mut self, context: &Context) {
        self.reporting.usage_anchor = context
            .attribution
            .anchor()
            .map(|anchor| stringify_json(&anchor.encode()));
    }

    fn cohort(&self) -> Option<MediaCohort> {
        match (
            self.settings["model"].as_str()?,
            self.settings["operation"].as_str()?,
        ) {
            ("omni_flash_1_2", "generate") => Some(MediaCohort::OmniGenerate),
            ("omni_flash_1_2", "animate") => Some(MediaCohort::OmniAnimate),
            ("omni_flash_1_2", "reference") => Some(MediaCohort::OmniReference),
            ("omni_flash_1_2", "edit") => Some(MediaCohort::OmniEdit),
            ("omni_flash_1_2", "extend") => Some(MediaCohort::OmniExtend),
            ("veo_3_1_lite", "generate") => Some(MediaCohort::VeoGenerate),
            ("veo_3_1_lite", "animate") => Some(MediaCohort::VeoAnimate),
            ("veo_3_1_lite", "reference") => Some(MediaCohort::VeoReference),
            _ => None,
        }
    }
}

pub(super) fn observe_estimate(job: &Job) {
    if let (Some(cohort), Some(estimate)) = (job.cohort(), job.estimate) {
        cohort.record(
            Metric::MediaFlowIncludedEstimateCredits,
            estimate,
            Status::Ok,
        );
    }
}

#[derive(Default)]
pub(super) struct Observation(Vec<(MediaCohort, Metric, u64, Status)>);

impl Observation {
    pub(super) fn record(self) {
        for (cohort, metric, value, outcome) in self.0 {
            cohort.record(metric, value, outcome);
        }
    }

    pub(super) fn transition(
        &mut self,
        tx: &mut Write<'_>,
        previous: Option<&Job>,
        next: &mut Job,
        recovery: bool,
    ) -> Result<(), Error> {
        if !next.submitted {
            return Ok(());
        }
        let Some(previous) = previous.filter(|job| job.submitted) else {
            if next.stage == Stage::Submitting {
                next.reporting.submitted_at_ms = Some(next.updated);
            }
            return Ok(());
        };
        let Some(cohort) = next.cohort() else {
            return Ok(());
        };
        if recovery
            && tx
                .get::<SessionTable>(&key(&next.owner.as_str().into()))?
                .is_none_or(|session| session.time_removed.is_some())
        {
            return Ok(());
        }
        let complete = next.stage == Stage::Downloading
            && next.remote_done
            && next.item.is_some()
            && (previous.item.is_none() || previous.item == next.item);
        if !next.reporting.settled && !previous.remote_done && (complete || !next.stage.active()) {
            let (outcome, metric, status) = settlement(next);
            if append(tx, next, outcome, recovery)? {
                self.0.push((cohort, metric, 1, status));
            }
            next.reporting.settled = true;
            next.reporting.submitted_at_ms = None;
            next.reporting.usage_anchor = None;
        }
        if complete
            && previous.credits.is_none()
            && let Some(credits) = next.credits
        {
            self.0.push((
                cohort,
                Metric::MediaFlowItemConfirmedCredits,
                credits,
                Status::Ok,
            ));
        }
        if next.stage == Stage::Completed
            && previous.media.is_none()
            && next.remote_done
            && let Some(media) = &next.media
            && media["original"].is_object()
        {
            self.0.push((cohort, Metric::MediaResults, 1, Status::Ok));
            for (field, metric) in [
                ("width", Metric::MediaWidthPixels),
                ("height", Metric::MediaHeightPixels),
                ("durationMs", Metric::MediaDurationMs),
                ("bytes", Metric::MediaBytes),
            ] {
                if let Some(value) = media["original"][field].as_u64().filter(|value| *value > 0) {
                    self.0.push((cohort, metric, value, Status::Ok));
                }
            }
        }
        Ok(())
    }
}

fn settlement(job: &Job) -> (Outcome, Metric, Status) {
    match job.stage {
        Stage::Downloading | Stage::Completed => {
            (Outcome::Completed, Metric::MediaCompleted, Status::Ok)
        }
        Stage::Cancelled => (
            Outcome::Cancelled,
            Metric::MediaCancelled,
            Status::Cancelled,
        ),
        Stage::Uncertain => (Outcome::Failed, Metric::MediaUncertain, Status::Failed),
        Stage::Interrupted => (Outcome::Failed, Metric::MediaInterrupted, Status::Failed),
        _ => (
            Outcome::Failed,
            match job.code.as_deref() {
                Some("denied" | "account" | "project") => Metric::MediaFailureAccess,
                Some("credits") => Metric::MediaFailureQuota,
                Some("policy") => Metric::MediaFailurePolicy,
                Some("storage") => Metric::MediaFailureStorage,
                _ => Metric::MediaFailureProvider,
            },
            Status::Failed,
        ),
    }
}

fn append(tx: &mut Write<'_>, job: &Job, outcome: Outcome, recovery: bool) -> Result<bool, Error> {
    let digest = prompt_cache::sha256(&format!("{}:{}", job.owner, job.id));
    let id = Id::new(format!("prq_video_{digest}")).map_err(projector::record_error)?;
    let identity = key(id.as_lossless());
    if tx.get::<RequestTable>(&identity)?.is_some()
        || tx.get::<UsageAnalyticsRequestTable>(&identity)?.is_some()
    {
        return Ok(false);
    }
    let session = session::Id::new(job.owner.as_str()).map_err(projector::record_error)?;
    let model = job.settings["model"]
        .as_str()
        .ok_or(Error::Rejected("missing Flow model"))?;
    let begin = provider_request::Begin {
        session,
        model: model::Ref {
            id: model.into(),
            provider_id: provider::Id("flow".into()),
            variant: None,
            profile: None,
        },
        route_id: "flow".into(),
        connection_identity_digest: None,
        prompt_cache_key: digest,
        system_digest: prompt_cache::system_digest(&[]),
        tool_digest: prompt_cache::tool_digest(&[]),
    };
    let owner = begin.session.as_lossless();
    let (ordinal, _) = provider_request::reserve(tx, owner)?;
    let anchor = job
        .reporting
        .usage_anchor
        .as_ref()
        .map(|text| parse_json(text).map_err(|_| Error::Rejected("invalid video usage anchor")))
        .transpose()?;
    let timing = if !recovery && crate::telemetry::allowed(tx)? {
        job.reporting
            .submitted_at_ms
            .filter(|start| *start > 0)
            .and_then(|start| job.updated.checked_sub(start))
            .map(|ms| ObjectEncoder::new().field("totalMs", &(ms as f64)).finish())
    } else {
        None
    };
    let time = job.updated as i64;
    let fields = provider_request::request_fields(
        &begin,
        &id,
        ordinal,
        &provider_request::Completion {
            outcome,
            source: "prompt",
            agent: &"video_gen".into(),
            invalidation: "provider-not-reported",
            continuation: "full",
            attempts: 1,
            cache_read_reported: None,
            cache_write_reported: None,
            usage_reported: false,
            timing,
            cost: None,
            tokens: &usage::tokens(None),
            time,
        },
    );
    projector::append(
        tx,
        &NewEvent {
            id: projector::random_event_id()?.as_lossless().clone(),
            aggregate_id: owner.clone(),
            type_: "session.provider.request.recorded.2".into(),
            data: fields
                .field("sessionID", owner)
                .optional("usageAnchor", &anchor)
                .finish(),
            created: time,
        },
    )?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support;
    use serde_json::json;

    #[compio::test]
    async fn media_telemetry_flow_observes_only_matched_credits_and_first_verified_original() {
        let store = test_support::store();
        let samples = store.submit(|tx| {
            let mut source = Job::new(
                "ses_one".into(),format!("vid_{:032x}",1), "signature".into(),
                json!({"model":"veo_3_1_lite", "operation":"reference", "duration":8}),
            );
            source.submitted = true;
            source.stage = Stage::Generating;
            source.item = Some("private-matched".into());
            source.updated = 100;
            source.reporting.settled = true;
            let mut next = source.clone();
            next.stage = Stage::Downloading;
            next.remote_done = true;
            let mut samples = Observation::default();
            samples.transition(tx,Some(&source),&mut next,false)?;
            next.item = Some("private-wrong".into());
            next.credits = Some(44);
            samples.transition(tx,Some(&source),&mut next,false)?;
            next.item.clone_from(&source.item);
            next.credits = Some(0);
            samples.transition(tx,Some(&source),&mut next,false)?;
            source = next.clone();
            samples.transition(tx,Some(&source),&mut next,false)?;
            next.media = Some(json!({"original":{"width":1280,"height":720,"durationMs":7961,"bytes":25300189,"digest":"private-digest"},"poster":{"bytes":66}}));
            next.stage = Stage::Verifying;
            samples.transition(tx,Some(&source),&mut next,false)?;
            next.stage = Stage::Completed;
            samples.transition(tx,Some(&source),&mut next,false)?;
            source = next.clone();
            next.export = Some("saved".into());
            samples.transition(tx,Some(&source),&mut next,false)?;
            Ok(samples.0)
        }).unwrap().await.unwrap();
        let cohort = MediaCohort::VeoReference;
        assert_eq!(
            samples,
            [
                (cohort, Metric::MediaFlowItemConfirmedCredits, 0, Status::Ok),
                (cohort, Metric::MediaResults, 1, Status::Ok),
                (cohort, Metric::MediaWidthPixels, 1280, Status::Ok),
                (cohort, Metric::MediaHeightPixels, 720, Status::Ok),
                (cohort, Metric::MediaDurationMs, 7961, Status::Ok),
                (cohort, Metric::MediaBytes, 25300189, Status::Ok),
            ]
        );
    }
}
