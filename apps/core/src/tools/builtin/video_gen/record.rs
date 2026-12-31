use super::{
    Failure, Service,
    reporting::{Observation, Reporting},
    unavailable,
};
use crate::{exec, platform, session::key};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use ycoding_schema::{JsonValue, LosslessString, parse_json, stringify_json};
use ycoding_store::{Error, Write, resources, session};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Stage {
    Queued,
    Preparing,
    Submitting,
    Generating,
    Paused,
    Downloading,
    Verifying,
    Completed,
    Failed,
    Cancelled,
    Interrupted,
    Uncertain,
}

impl Stage {
    pub(super) fn active(self) -> bool {
        matches!(
            self,
            Self::Queued
                | Self::Preparing
                | Self::Submitting
                | Self::Generating
                | Self::Paused
                | Self::Downloading
                | Self::Verifying
        )
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Transfer {
    pub id: String,
    pub earliest: u64,
    pub bytes: u64,
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Job {
    pub owner: String,
    pub id: String,
    pub revision: u64,
    #[serde(default)]
    pub request: String,
    pub stage: Stage,
    pub started: u64,
    pub updated: u64,
    pub settings: Value,
    pub inputs: Vec<Value>,
    pub parent: Option<String>,
    pub source_ms: u64,
    pub account: Option<String>,
    pub project: Option<String>,
    pub item: Option<String>,
    pub submitted: bool,
    pub remote_done: bool,
    pub estimate: Option<u64>,
    pub credits: Option<u64>,
    pub progress: Option<u64>,
    pub transfer: Option<Transfer>,
    pub media: Option<Value>,
    pub export: Option<String>,
    pub code: Option<String>,
    #[serde(default)]
    pub(super) reporting: Reporting,
}

fn job_key(owner: &str, id: &str) -> LosslessString {
    format!("{}{id}", session::video_job_prefix(&owner.into())).into()
}

fn decode(value: &JsonValue) -> Result<Job, Error> {
    serde_json::from_str(&stringify_json(value))
        .map_err(|_| Error::Rejected("invalid video record"))
}

impl Job {
    pub(super) fn new(owner: String, id: String, request: String, settings: Value) -> Self {
        Self {
            owner,
            id,
            request,
            settings,
            revision: 0,
            stage: Stage::Queued,
            started: platform::now() as u64,
            updated: 0,
            inputs: vec![],
            parent: None,
            source_ms: 0,
            account: None,
            project: None,
            item: None,
            submitted: false,
            remote_done: false,
            estimate: None,
            credits: None,
            progress: None,
            transfer: None,
            media: None,
            export: None,
            code: None,
            reporting: Reporting::default(),
        }
    }

    pub(super) fn view(&self) -> Value {
        let mut result =
            json!({"jobID":self.id,"revision":self.revision,"route":"flow","stage":self.stage});
        for field in [
            "operation",
            "model",
            "aspectRatio",
            "duration",
            "resolution",
            "audio",
        ] {
            if let Some(value) = self.settings.get(field) {
                result[field] = value.clone();
            }
        }
        for (field, value) in [
            ("progress", self.progress),
            ("estimatedCredits", self.estimate),
            ("confirmedCredits", self.credits),
        ] {
            if let Some(n) = value {
                result[field] = json!(n);
            }
        }
        for (field, value) in [
            ("parentJobID", &self.parent),
            ("code", &self.code),
            ("export", &self.export),
        ] {
            if let Some(text) = value {
                result[field] = json!(text);
            }
        }
        if !self.stage.active() && self.submitted && !self.remote_done {
            result["remoteMayContinue"] = json!(true);
        }
        if self.stage == Stage::Completed
            && let Some(media) = &self.media
        {
            for field in ["original", "poster"] {
                result[field] = media[field].clone();
            }
        }
        result
    }

    fn write(
        &mut self,
        tx: &mut Write<'_>,
        previous: Option<&Self>,
        recovery: bool,
        observations: &mut Observation,
    ) -> Result<(), Error> {
        let row = job_key(&self.owner, &self.id);
        self.revision = self
            .revision
            .checked_add(1)
            .ok_or(Error::Rejected("video revision overflow"))?;
        self.updated = platform::now() as u64;
        observations.transition(tx, previous, self, recovery)?;
        let now = self.updated as i64;
        let bytes =
            serde_json::to_string(self).map_err(|_| Error::Rejected("invalid video record"))?;
        let value = parse_json(&bytes).map_err(|_| Error::Rejected("invalid video value"))?;
        resources::set_kv(tx, &row, &session::Document::new(value)?, now)?;
        let active = format!("video-active:{}", self.id).into();
        if self.stage.active() {
            resources::set_kv(
                tx,
                &active,
                &session::Document::new(JsonValue::String(row))?,
                now,
            )?;
        } else {
            resources::remove_kv(tx, &active)?;
        }
        Ok(())
    }

    pub(super) async fn persist(
        &mut self,
        sessions: &Service,
        stage: Stage,
    ) -> Result<(), Failure> {
        let mut next = self.clone();
        next.stage = stage;
        let (committed, observations) = sessions
            .client
            .submit(move |tx| {
                let owner = tx
                    .get::<session::SessionTable>(&key(&next.owner.as_str().into()))?
                    .ok_or(Error::Rejected("video Session missing"))?;
                if owner.time_removed.is_some()
                    || (stage.active()
                        && (owner.time_archived.is_some() || owner.time_suspended.is_some()))
                {
                    return Err(Error::Rejected("video Session unavailable"));
                }
                let previous = tx
                    .get::<resources::KvTable>(&key(&job_key(&next.owner, &next.id)))?
                    .map(|row| decode(row.value.value()))
                    .transpose()?;
                if previous.as_ref().map(|job| job.revision)
                    != (next.revision > 0).then_some(next.revision)
                {
                    return Err(Error::Rejected("stale video revision"));
                }
                let mut observations = Observation::default();
                next.write(tx, previous.as_ref(), false, &mut observations)?;
                Ok((next, observations))
            })
            .map_err(|_| unavailable())?
            .await
            .map_err(|_| unavailable())?;
        *self = committed;
        observations.record();
        Ok(())
    }

    pub(super) fn get(sessions: &Service, owner: &str, id: &str) -> Result<Option<Self>, Error> {
        let snapshot = sessions.client.snapshot()?;
        let Some(row) = snapshot.get::<session::SessionTable>(&key(&owner.into()))? else {
            return Ok(None);
        };
        if row.time_removed.is_some() {
            return Ok(None);
        }
        let job = resources::get_kv(&snapshot, &job_key(owner, id))?
            .map(|doc| decode(doc.value()))
            .transpose()?;
        Ok(job.filter(|job| job.owner == owner && job.id == id && job.revision > 0))
    }

    pub(super) async fn load(
        sessions: &Service,
        owner: &str,
        id: &str,
    ) -> Result<Option<Self>, Failure> {
        let (sessions, owner, id) = (sessions.clone(), owner.to_owned(), id.to_owned());
        exec::spawn_read_blocking(move || Self::get(&sessions, &owner, &id))
            .await
            .map_err(|_| unavailable())?
            .map_err(|_| unavailable())
    }

    pub(super) fn interrupted(&self) -> Stage {
        if self.submitted && self.item.is_none() && !self.remote_done {
            Stage::Uncertain
        } else {
            Stage::Interrupted
        }
    }
}

pub async fn recover(sessions: &Service) -> Result<usize, Error> {
    let mut count = 0;
    loop {
        let (processed, settled, observations) = sessions
            .client
            .submit(|tx| {
                let mut processed = 0;
                let mut settled = 0;
                let mut observations = Observation::default();
                while processed < 16 {
                    let Some(index) = resources::first_kv(tx, &"video-active:".into())? else {
                        break;
                    };
                    processed += 1;
                    resources::remove_kv(tx, &index.key)?;
                    let JsonValue::String(row) = index.value.value() else {
                        continue;
                    };
                    let Some(saved) = tx.get::<resources::KvTable>(&key(row))? else {
                        continue;
                    };
                    let mut job = decode(saved.value.value())?;
                    if row != &job_key(&job.owner, &job.id)
                        || index.key.as_str() != Some(&format!("video-active:{}", job.id))
                        || !job.stage.active()
                    {
                        continue;
                    }
                    let previous = job.clone();
                    job.stage = job.interrupted();
                    job.code = Some("restart".into());
                    job.write(tx, Some(&previous), true, &mut observations)?;
                    settled += 1;
                }
                Ok((processed, settled, observations))
            })?
            .await?;
        observations.record();
        count += settled;
        if processed == 0 {
            return Ok(count);
        }
    }
}

pub async fn retire(sessions: &Service, data: &std::path::Path) -> Result<usize, Error> {
    let mut removed = 0;
    while removed < 32 {
        let Some(marker) = sessions
            .client
            .submit_background(|tx| resources::first_kv(tx, &"video-retired:".into()))?
            .await?
        else {
            break;
        };
        let id = marker
            .key
            .as_str()
            .and_then(|s| s.strip_prefix("video-retired:"))
            .filter(|id| {
                super::input::job_id(id).is_ok()
                    && marker.value.value() == &JsonValue::String((*id).into())
            })
            .ok_or(Error::Rejected("invalid video retirement"))?;
        let root = super::artifact::root(data, id);
        exec::spawn_blocking(move || super::media::retire(&root))
            .await
            .map_err(|_| Error::Closed)?
            .map_err(Error::Rejected)?;
        sessions
            .client
            .submit_background(move |tx| resources::remove_kv(tx, &marker.key))?
            .await?;
        removed += 1;
    }
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{session::key, test_support};
    use ycoding_schema::{JsonValue, parse_json, stringify_json};
    use ycoding_store::{resources, session};

    fn flow_job(index: usize) -> Job {
        let mut job = Job::new(
            "ses_one".into(),
            format!("vid_{index:032x}"),
            "private-request".into(),
            json!({"model":"omni_flash_1_2","operation":"generate","duration":6}),
        );
        job.account = Some("private-account".into());
        job.project = Some("private-project".into());
        job.estimate = Some(7);
        job
    }

    #[compio::test]
    async fn media_telemetry_flow_once_on_first_remote_completion_not_download_or_export() {
        let store = test_support::store();
        let sessions = Service::new(store.client());
        let mut rejected = flow_job(1);
        rejected.persist(&sessions, Stage::Queued).await.unwrap();
        rejected.persist(&sessions, Stage::Cancelled).await.unwrap();
        let mut job = flow_job(2);
        job.persist(&sessions, Stage::Queued).await.unwrap();
        job.submitted = true;
        job.persist(&sessions, Stage::Submitting).await.unwrap();
        job.item = Some("private-item".into());
        job.persist(&sessions, Stage::Generating).await.unwrap();
        let mut stale = job.clone();
        assert!(
            resources::request_by_number(&store.snapshot().unwrap(), &"ses_one".into(), 1)
                .unwrap()
                .is_none()
        );
        store
            .submit(|tx| {
                resources::ConsentTable::put(
                    tx,
                    &resources::Consent {
                        id: 1,
                        enabled: 1,
                        notice_version: ycoding_schema::telemetry::CURRENT_NOTICE_VERSION,
                        decided_at: 1,
                    },
                )
            })
            .unwrap()
            .await
            .unwrap();
        job.remote_done = true;
        job.credits = Some(0);
        job.persist(&sessions, Stage::Downloading).await.unwrap();
        let row = resources::request_by_number(&store.snapshot().unwrap(), &"ses_one".into(), 1)
            .unwrap()
            .expect("Flow attempt settled before download");
        assert_eq!(row.route_id.as_str(), Some("flow"));
        assert_eq!(row.source.as_str(), Some("prompt"));
        assert_eq!(row.outcome.as_ref().unwrap().as_str(), Some("completed"));
        assert_eq!(row.attempts, 1);
        let model = row.model.domain().unwrap();
        assert_eq!(model.provider_id.0.as_str(), Some("flow"));
        assert_eq!(model.id.as_str(), Some("omni_flash_1_2"));
        assert!(model.profile.is_none() && model.variant.is_none());
        assert_eq!(row.usage_reported, Some(0));
        assert!(row.cache_read_reported.is_none() && row.cache_write_reported.is_none());
        assert!(row.cost.is_none() && row.connection_identity_digest.is_none());
        let timing = row.timing.unwrap().domain().unwrap();
        assert!(timing.total_ms.is_some() && timing.first_output_ms.is_none());
        assert!(stale.persist(&sessions, Stage::Failed).await.is_err());
        job.persist(&sessions, Stage::Failed).await.unwrap();
        job.persist(&sessions, Stage::Downloading).await.unwrap();
        job.persist(&sessions, Stage::Verifying).await.unwrap();
        job.media =
            Some(json!({"original":{"width":640,"height":360,"durationMs":5984,"bytes":203091}}));
        job.persist(&sessions, Stage::Completed).await.unwrap();
        job.export = Some("saved".into());
        job.persist(&sessions, Stage::Completed).await.unwrap();
        let snap = store.snapshot().unwrap();
        assert!(
            resources::request_by_number(&snap, &"ses_one".into(), 2)
                .unwrap()
                .is_none()
        );
        let events = snap
            .scan::<session::EventTable>(std::ops::Bound::Unbounded, std::ops::Bound::Unbounded, 3)
            .unwrap();
        assert_eq!(events.len(), 1);
        let payload = stringify_json(&events[0].data);
        for secret in [
            "private-",
            "vid_",
            "\"bytes\":",
            "\"credits\":",
            "\"durationMs\":",
        ] {
            assert!(
                !payload.contains(secret),
                "private media data reached the provider ledger"
            );
        }
    }

    #[compio::test]
    async fn media_telemetry_flow_cancellation_and_restart_do_not_recount_resumed_jobs() {
        let store = test_support::store();
        let sessions = Service::new(store.client());
        let mut job = flow_job(3);
        job.submitted = true;
        job.persist(&sessions, Stage::Submitting).await.unwrap();
        job.persist(&sessions, Stage::Cancelled).await.unwrap();
        let mut interrupted = flow_job(4);
        interrupted.submitted = true;
        interrupted
            .persist(&sessions, Stage::Submitting)
            .await
            .unwrap();
        interrupted.item = Some("private-known".into());
        interrupted
            .persist(&sessions, Stage::Generating)
            .await
            .unwrap();
        let mut uncertain = flow_job(5);
        uncertain.submitted = true;
        uncertain
            .persist(&sessions, Stage::Submitting)
            .await
            .unwrap();
        store
            .submit(|tx| {
                resources::ConsentTable::put(
                    tx,
                    &resources::Consent {
                        id: 1,
                        enabled: 1,
                        notice_version: ycoding_schema::telemetry::CURRENT_NOTICE_VERSION,
                        decided_at: 1,
                    },
                )
            })
            .unwrap()
            .await
            .unwrap();
        assert_eq!(recover(&sessions).await.unwrap(), 2);
        assert_eq!(recover(&sessions).await.unwrap(), 0);
        let mut resumed = Job::get(&sessions, "ses_one", &interrupted.id)
            .unwrap()
            .unwrap();
        assert_eq!(resumed.stage, Stage::Interrupted);
        resumed.persist(&sessions, Stage::Generating).await.unwrap();
        resumed.remote_done = true;
        resumed
            .persist(&sessions, Stage::Downloading)
            .await
            .unwrap();
        assert_eq!(recover(&sessions).await.unwrap(), 1);
        let snap = store.snapshot().unwrap();
        for (n, expected) in [(1, "cancelled"), (2, "failed"), (3, "failed")] {
            let row = resources::request_by_number(&snap, &"ses_one".into(), n)
                .unwrap()
                .expect("one settled record per attempted submission");
            assert_eq!(row.outcome.unwrap().as_str(), Some(expected));
            assert!(row.timing.is_none() && row.cost.is_none());
        }
        assert!(
            resources::request_by_number(&snap, &"ses_one".into(), 4)
                .unwrap()
                .is_none()
        );
    }

    #[compio::test]
    async fn media_telemetry_flow_original_attribution_survives_recovery_and_pruning() {
        use crate::session::usage_attribution::Attribution;
        use ycoding_schema::{session_message_id, usage_anchor};
        let store = test_support::store();
        let sessions = Service::new(store.client());
        let mut context =
            super::super::Context::new("ses_one", "build", "msg_source", "private-call").unwrap();
        let anchor = usage_anchor::Ref {
            session_id: context.session_id.clone(),
            input_id: session_message_id::Id::new("msg_initial").unwrap(),
        };
        context.attribution = Attribution::Anchored(anchor.clone());
        let mut job = flow_job(6);
        job.attribute(&context);
        job.submitted = true;
        job.persist(&sessions, Stage::Submitting).await.unwrap();
        job.item = Some("private-item".into());
        job.persist(&sessions, Stage::Generating).await.unwrap();
        assert!(!job.view().to_string().contains("msg_initial"));
        assert_eq!(recover(&sessions).await.unwrap(), 1);
        let row = resources::request_by_number(&store.snapshot().unwrap(), &"ses_one".into(), 1)
            .unwrap()
            .unwrap();
        assert_eq!(row.usage_anchor.unwrap().domain().unwrap(), anchor);
        let identity = key(&row.id);
        store
            .submit(move |tx| {
                assert!(resources::RequestTable::delete(tx, &identity)?);
                assert!(resources::UsageAnalyticsRequestTable::delete(
                    tx, &identity
                )?);
                Ok(())
            })
            .unwrap()
            .await
            .unwrap();
        let mut resumed = Job::get(&sessions, "ses_one", &job.id).unwrap().unwrap();
        resumed.persist(&sessions, Stage::Generating).await.unwrap();
        resumed.remote_done = true;
        resumed.credits = Some(7);
        resumed
            .persist(&sessions, Stage::Downloading)
            .await
            .unwrap();
        let snap = store.snapshot().unwrap();
        assert!(
            snap.scan::<resources::RequestTable>(
                std::ops::Bound::Unbounded,
                std::ops::Bound::Unbounded,
                1
            )
            .unwrap()
            .is_empty()
        );
        assert_eq!(
            snap.scan::<session::EventTable>(
                std::ops::Bound::Unbounded,
                std::ops::Bound::Unbounded,
                2
            )
            .unwrap()
            .len(),
            1
        );
    }

    #[compio::test]
    async fn recovery_never_replays_submission_and_keeps_receipted_transfers_separate() {
        let store = test_support::store();
        let sessions = Service::new(store.client());
        let names = [
            "queued",
            "submitting",
            "generating",
            "downloading",
            "verifying",
            "completed",
            "cancelled",
            "failed",
            "paused",
        ];
        store.submit(move |tx| {
            session::SessionTable::insert(tx,&test_support::record("ses_vid"))?;
            for (i,stage) in names.iter().enumerate() {
                let id=format!("vid_{i:032x}");
                let mut value=serde_json::json!({"owner":"ses_vid","id":id,"revision":2,"stage":stage,"started":1,"updated":2,"source_ms":0,"inputs":[],"submitted":i!=0,"remote_done":matches!(i,3..=5),"settings":{"model":"omni_flash_1_2","resolution":"720p","operation":"generate","aspectRatio":"16:9","duration":6,"outputs":1}});
                if i>=2 { value["item"]=serde_json::json!("a".repeat(64));value["account"]=serde_json::json!("b".repeat(64));value["project"]=serde_json::json!("c".repeat(64)); }
                if i==4 {value["transfer"]=serde_json::json!({"id":"e".repeat(32),"bytes":200000,"earliest":2});}
                let key=format!("{}{id}",session::video_job_prefix(&"ses_vid".into()));
                resources::set_kv(tx,&key.as_str().into(),&session::Document::new(parse_json(&value.to_string()).unwrap())?,2)?;
                if !matches!(i,5..=7) {resources::set_kv(tx,&format!("video-active:{id}").into(),&session::Document::new(JsonValue::String(key.into()))?,2)?;}
            }
            Ok(())
        }).unwrap().await.unwrap();
        assert_eq!(recover(&sessions).await.unwrap(), 6);
        assert_eq!(recover(&sessions).await.unwrap(), 0);
        let snap = store.snapshot().unwrap();
        for (i, expected) in [
            "interrupted",
            "uncertain",
            "interrupted",
            "interrupted",
            "interrupted",
            "completed",
            "cancelled",
            "failed",
            "interrupted",
        ]
        .iter()
        .enumerate()
        {
            let id = format!("vid_{i:032x}");
            assert!(
                snap.get::<resources::KvTable>(&key(&format!("video-active:{id}").into()))
                    .unwrap()
                    .is_none()
            );
            let key = format!("{}{id}", session::video_job_prefix(&"ses_vid".into()));
            let value = resources::get_kv(&snap, &key.into()).unwrap().unwrap();
            let job: serde_json::Value =
                serde_json::from_str(&stringify_json(value.value())).unwrap();
            assert_eq!(job["stage"], *expected);
            assert_eq!(job["revision"], if matches!(i, 5..=7) { 2 } else { 3 });
            if i == 4 {
                assert_eq!(job["transfer"]["bytes"], 200000);
            }
            if matches!(i, 1 | 2 | 8) {
                assert!(job["submitted"].as_bool().unwrap());
            }
        }
    }
}
