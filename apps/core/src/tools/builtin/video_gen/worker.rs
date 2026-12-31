use super::{
    Context, Failure, Job, Progress, Reservation, Stage, ToolOutput, VideoGen, artifact, encoding,
    exec,
    flow::{self, Lease},
    input::Request,
    job, location, media, native, orchestration, receipt,
    record::Transfer,
    sources::{Destination, Source},
    unavailable, verify,
};
use crate::{platform, tools::code_mode::Cancellation};
use futures_util::FutureExt;
use serde_json::{Value, json};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use ycoding_schema::{JsonValue, session_message};

type Step<T> = Result<T, &'static str>;

pub(super) struct Work {
    tool: VideoGen,
    context: Context,
    location: location::Ref,
    job: Job,
    held: Vec<Reservation>,
    lease: Option<Lease>,
    sources: Vec<Option<Source>>,
    destination: Option<Destination>,
}

impl Work {
    pub(super) fn new(
        tool: VideoGen,
        context: Context,
        location: location::Ref,
        job: Job,
        guard: Reservation,
    ) -> Self {
        Self {
            tool,
            context,
            location,
            job,
            held: vec![guard],
            lease: None,
            sources: vec![],
            destination: None,
        }
    }

    async fn preflight(&mut self, resume: bool) -> Result<(), Failure> {
        let mut lease = Lease::open(&self.tool, &self.context, &self.job).await?;
        lease
            .prepare(&self.tool, &self.context, &mut self.job, resume)
            .await?;
        self.lease = Some(lease);
        Ok(())
    }

    pub(super) async fn start(mut self, request: Request) -> Result<ToolOutput, Failure> {
        if !matches!(request.route.as_str(), "auto" | "flow") {
            return Err(unavailable());
        }
        if let Some(path) = &request.save_path {
            self.held
                .push(self.tool.authorize(&self.context, "save").await?);
            self.destination = Some(self.tool.destination(&self.context, path).await?);
        }
        for (index, input) in request.inputs.iter().enumerate() {
            let mut info = json!({"index":index,"role":input.role});
            let source = if let Some(id) = &input.job_id {
                let parent = Job::load(&self.tool.sessions, &self.job.owner, id)
                    .await?
                    .filter(|job| job.stage == Stage::Completed)
                    .ok_or_else(unavailable)?;
                let original = parent.media.ok_or_else(unavailable)?["original"].clone();
                self.job.source_ms = original["durationMs"].as_u64().ok_or_else(unavailable)?;
                let root = artifact::root(&self.tool.paths.data, id);
                exec::spawn_read_blocking(move || media::read(&root, "original", &original, 0, 0))
                    .await
                    .map_err(|_| unavailable())?
                    .map_err(|_| unavailable())?;
                self.job.parent = Some(id.clone());
                self.job.account = Some(parent.account.ok_or_else(unavailable)?);
                self.job.project = Some(parent.project.ok_or_else(unavailable)?);
                info["item"] = json!(parent.item.ok_or_else(unavailable)?);
                None
            } else {
                let source = self.tool.source(&self.context, input).await?;
                if input.role == "source" {
                    self.job.source_ms = source.duration_ms;
                }
                info["digest"] = json!(source.digest);
                Some(source)
            };
            self.job.inputs.push(info);
            self.sources.push(source);
        }
        if self.tool.location(&self.context).await? != self.location {
            return Err(Failure::Cancelled);
        }
        self.preflight(false).await?;
        self.launch(Stage::Queued, Some(request.prompt)).await
    }

    pub(super) async fn resume(mut self) -> Result<ToolOutput, Failure> {
        if self.job.account.is_none()
            || self.job.project.is_none()
            || self
                .tool
                .jobs
                .get(&self.job.id)
                .is_some_and(|i| i.status == job::Status::Running)
        {
            return Err(unavailable());
        }
        self.held
            .push(self.tool.authorize(&self.context, "flow").await?);
        let stage = if self.job.transfer.as_ref().is_some_and(|t| t.bytes > 0) {
            Stage::Verifying
        } else {
            self.preflight(true).await?;
            if self.job.remote_done {
                Stage::Downloading
            } else {
                Stage::Generating
            }
        };
        self.job.code = None;
        self.launch(stage, None).await
    }

    async fn launch(mut self, stage: Stage, prompt: Option<String>) -> Result<ToolOutput, Failure> {
        if self.tool.location(&self.context).await? != self.location {
            return Err(Failure::Cancelled);
        }
        self.job.persist(&self.tool.sessions, stage).await?;
        let result = receipt(&self.job)?;
        let JsonValue::Object(structured) = result.structured.clone() else {
            return Err(unavailable());
        };
        self.context
            .report(Progress {
                structured,
                content: vec![],
            })
            .await;
        if self.context.cancellation.is_cancelled() || !self.context.is_current().await {
            self.job
                .persist(&self.tool.sessions, Stage::Cancelled)
                .await?;
            return Err(Failure::Cancelled);
        }
        let stop = Cancellation::default();
        let sessions = self.tool.sessions.clone();
        let id = self.context.session_id.clone();
        let location = self.location.clone();
        self.context.cancellation = stop.clone();
        self.context.progress = None;
        self.context.invocation_settled = None;
        self.context.current = Some(Arc::new(move || {
            let (sessions, id, location) = (sessions.clone(), id.clone(), location.clone());
            Box::pin(async move {
                let owned = sessions
                    .get_cached_async(&id)
                    .await
                    .ok()
                    .flatten()
                    .is_some_and(|entry| {
                        !entry.archived
                            && entry.removed.is_none()
                            && entry.info.location == location
                    });
                if !owned {
                    return Err(Failure::Cancelled);
                }
                Ok(())
            })
        }));
        let jobs = self.tool.jobs.clone();
        jobs.start_with_stop(
            job::StartInput {
                id: Some(self.job.id.clone()),
                kind: "video".into(),
                title: Some("Google Flow video".into()),
                metadata: None,
                run: Box::pin(async move { self.run(prompt).await }),
            },
            Some(stop),
        )
        .map_err(|_| unavailable())?;
        Ok(result)
    }

    async fn run(mut self, prompt: Option<String>) -> Result<String, String> {
        let outcome = self.process(prompt).await;
        let stage = match outcome {
            Ok(()) => Stage::Completed,
            Err(_) if self.context.cancellation.is_cancelled() => {
                self.cancel().await;
                Stage::Cancelled
            }
            Err(reason) => {
                self.job.code = Some(reason.into());
                match reason {
                    "uncertain" => Stage::Uncertain,
                    "target_lost" | "timeout" | "paused" | "transfer_interrupted" => {
                        self.job.interrupted()
                    }
                    "generation" | "policy" => {
                        self.job.remote_done = true;
                        Stage::Failed
                    }
                    _ if self.job.stage == Stage::Submitting && self.job.submitted => {
                        Stage::Uncertain
                    }
                    _ => Stage::Failed,
                }
            }
        };
        self.lease.take();
        self.held.clear();
        self.job
            .persist(&self.tool.sessions, stage)
            .await
            .map_err(|_| "Video job no longer available".to_owned())?;
        self.notify().await;
        if stage == Stage::Completed {
            Ok("Video verified and available in this Session".into())
        } else if stage == Stage::Cancelled {
            self.tool.jobs.mark_cancelled(&self.job.id);
            Err("Video stopped locally".into())
        } else {
            Err(
                "Video did not complete. Check the recorded job before taking any further action."
                    .into(),
            )
        }
    }

    async fn notify(&self) {
        let Some(notices) = &self.tool.notices else {
            return;
        };
        let Ok(id) =
            session_message::Id::new(format!("msg_video_{}_{}", self.job.id, self.job.revision))
        else {
            return;
        };
        let view = self.job.view();
        let Ok(metadata) = native::to_json(&json!({"source":"video_gen","video":view})) else {
            return;
        };
        if notices
            .notice(orchestration::Notice {
                id,
                session_id: self.context.session_id.clone(),
                text: format!("Video job result: {view}. Do not repeat generation."),
                description: "Video job result".into(),
                metadata,
                resume: self.job.stage != Stage::Cancelled,
            })
            .await
            .is_err()
        {
            tracing::warn!("Video job notification was not delivered");
        }
    }

    async fn process(&mut self, prompt: Option<String>) -> Step<()> {
        if let Some(prompt) = prompt {
            self.submit(prompt).await?;
        }
        if !self.job.transfer.as_ref().is_some_and(|t| t.bytes > 0) {
            self.track().await?;
            self.download().await?;
        }
        self.verify().await
    }

    async fn record(&mut self, stage: Stage) -> Step<()> {
        self.job
            .persist(&self.tool.sessions, stage)
            .await
            .map_err(|_| "storage")
    }

    async fn delay(&self, duration: Duration) -> Step<()> {
        futures_util::select_biased! {
            _=self.context.cancellation.cancelled().fuse()=>Err("cancelled"),
            _=exec::sleep(duration).fuse()=>Ok(()),
        }
    }

    async fn allowed(&self) -> Step<()> {
        if self.context.cancellation.is_cancelled() {
            return Err("cancelled");
        }
        if !self.context.is_current().await
            || !self
                .tool
                .policy
                .permitted(&self.context, "video_gen", "flow")
                .await
        {
            return Err("denied");
        }
        Ok(())
    }

    async fn step(&mut self, kind: &str, fields: Value) -> Step<Value> {
        let stage = self.job.stage;
        loop {
            self.allowed().await?;
            let lease = self.lease.as_ref().ok_or("target_lost")?;
            let response = if lease.status() == "paused" {
                Err("paused")
            } else {
                lease
                    .check(&self.tool, &self.context, kind == "submit")
                    .await?;
                lease
                    .call(&self.context, &self.job, kind, fields.clone())
                    .await
            };
            if !matches!(response, Err("paused")) {
                return response;
            }
            self.record(Stage::Paused).await?;
            self.lease
                .as_ref()
                .ok_or("target_lost")?
                .wait(&self.context)
                .await
                .map_err(|_| "target_lost")?;
            if !matches!(kind, "track" | "downloadStatus") {
                return Err("paused");
            }
            self.record(stage).await?;
        }
    }

    async fn submit(&mut self, prompt: String) -> Step<()> {
        self.record(Stage::Preparing).await?;
        let sources = std::mem::take(&mut self.sources);
        for (index, source) in sources.into_iter().enumerate() {
            let info = self.job.inputs[index].clone();
            if let Some(source) = source {
                self.upload(index, info, source).await?;
                continue;
            }
            let reply = self.step("select", info.clone()).await?;
            if reply["state"] != "selected"
                || reply["index"] != index
                || reply["item"] != info["item"]
            {
                return Err("source");
            }
        }
        let fields = json!({"settings":self.job.settings,"prompt":prompt,"estimate":self.job.estimate,"inputs":self.job.inputs});
        let staged = self.step("stage", fields).await?;
        if staged["state"] != "staged" {
            return Err("staging");
        }
        let proof = flow::digest(&staged["proof"])?;
        self.allowed().await?;
        self.lease
            .as_ref()
            .ok_or("target_lost")?
            .check(&self.tool, &self.context, true)
            .await?;
        self.job.submitted = true;
        self.record(Stage::Submitting).await?;
        let reply = self.step("submit", json!({"proof":proof})).await?;
        if reply["state"] != "submitted" {
            return Err("uncertain");
        }
        self.job.item = reply.get("item").map(flow::digest).transpose()?;
        self.record(Stage::Generating).await
    }

    async fn upload(&mut self, index: usize, mut info: Value, source: Source) -> Step<()> {
        let transfer = encoding::random_hex(16);
        info["transferID"] = json!(transfer);
        info["bytes"] = json!(source.bytes);
        info["mime"] = json!(source.mime);
        let reply = self.step("uploadStart", info).await?;
        if reply["state"] != "uploading" || reply["offset"] != 0 {
            return Err("upload");
        }
        let mut offset = 0;
        while offset < source.bytes {
            let len = (source.bytes - offset).min(147456);
            let data = source
                .chunk(&self.context, offset, len as usize)
                .await
                .map_err(|_| "source")?;
            let reply = self
                .step(
                    "uploadChunk",
                    json!({"transferID":transfer,"offset":offset,"data":data}),
                )
                .await?;
            offset += len;
            if reply["state"] != "uploading" || reply["offset"] != offset {
                return Err("upload");
            }
        }
        let reply = self
            .step("uploadEnd", json!({"transferID":transfer}))
            .await?;
        if reply["state"] != "uploaded"
            || reply["index"] != index
            || reply["digest"] != source.digest
        {
            return Err("upload");
        }
        Ok(())
    }

    async fn track(&mut self) -> Step<()> {
        let deadline = Instant::now() + Duration::from_secs(30 * 60);
        let mut delay = Duration::from_millis(500);
        while Instant::now() < deadline {
            let mut request = json!({});
            if let Some(item) = &self.job.item {
                request["item"] = json!(item);
            }
            let result = self.step("track", request).await?;
            let item = result.get("item").map(flow::digest).transpose()?;
            if self.job.item.is_some() && item != self.job.item {
                return Err("uncertain");
            }
            match result["state"].as_str() {
                Some("complete") if item.is_some() => {
                    self.job.item = item;
                    self.job.credits = self
                        .job
                        .credits
                        .or_else(|| flow::credits(&result["credits"]));
                    self.job.remote_done = true;
                    self.job.progress = None;
                    return self.record(Stage::Downloading).await;
                }
                Some("generating") => {
                    let progress = result["progress"].as_u64().filter(|n| *n <= 100);
                    if item != self.job.item || progress != self.job.progress {
                        self.job.item = item;
                        self.job.progress = progress;
                        self.record(Stage::Generating).await?;
                    }
                }
                _ => return Err("uncertain"),
            }
            self.delay(delay).await?;
            delay = (delay * 2).min(Duration::from_secs(8));
        }
        Err("timeout")
    }

    async fn download(&mut self) -> Step<()> {
        let id = encoding::random_hex(16);
        let earliest = platform::now() as u64;
        let item = self.job.item.clone().ok_or("uncertain")?;
        let packet =
            json!({"transferID":id,"item":item,"resolution":self.job.settings["resolution"]});
        let mut started = false;
        for _ in 0..4 {
            let response = self.step("download", packet.clone()).await?;
            match response["state"].as_str() {
                Some("downloading") => {
                    started = true;
                    break;
                }
                Some("selecting") => self.delay(Duration::from_millis(250)).await?,
                _ => return Err("download"),
            }
        }
        if !started {
            return Err("download");
        }
        let deadline = Instant::now() + Duration::from_secs(120);
        while Instant::now() < deadline {
            let response = self
                .step("downloadStatus", json!({"item":item,"transferID":id}))
                .await?;
            if response["state"] == "downloading" {
                self.delay(Duration::from_millis(500)).await?;
                continue;
            }
            if response["state"] != "downloaded" || response["transferID"] != id {
                return Err("download");
            }
            let bytes = response["bytes"]
                .as_u64()
                .filter(|n| (1..=134217728).contains(n))
                .ok_or("download")?;
            self.job.transfer = Some(Transfer {
                id,
                earliest,
                bytes,
            });
            return self.record(Stage::Verifying).await;
        }
        Err("timeout")
    }

    async fn verify(&mut self) -> Step<()> {
        self.allowed().await?;
        let transfer = self.job.transfer.clone().ok_or("download")?;
        let settings = &self.job.settings;
        let (wide, short) = match settings["resolution"].as_str() {
            Some("720p") => (1280, 720),
            Some("360p") => (640, 360),
            _ => return Err("settings"),
        };
        let (width, height) = if settings["aspectRatio"] == "9:16" {
            (short, wide)
        } else {
            (wide, short)
        };
        let additional = if settings["operation"] == "extend" {
            self.job.source_ms
        } else {
            0
        };
        let expected = verify::Expected {
            width,
            height,
            audio: settings["audio"].as_bool(),
            duration_ms: settings["duration"].as_u64().ok_or("settings")? * 1000 + additional,
        };
        let root = artifact::root(&self.tool.paths.data, &self.job.id);
        let dir = root.clone();
        let downloads = self.tool.downloads.clone();
        let stop = self.context.cancellation.clone();
        let busy = Arc::new(());
        let active = Arc::downgrade(&busy);
        let media = exec::spawn_blocking(move || {
            media::prepare(&dir)?;
            media::import(
                &dir,
                &downloads,
                &transfer.id,
                transfer.bytes,
                transfer.earliest,
                &expected,
                &|| stop.is_cancelled() || active.strong_count() == 0,
            )
        })
        .await
        .map_err(|_| "import")??;
        drop(busy);
        self.allowed().await?;
        if let Some(destination) = self.destination.take() {
            let saved = self
                .tool
                .export(&self.context, destination, root, media["original"].clone())
                .await
                .is_ok();
            self.job.export = Some(if saved { "saved" } else { "failed" }.into());
        }
        self.allowed().await?;
        self.job.media = Some(media);
        Ok(())
    }

    async fn cancel(&mut self) {
        let (Some(item), Some(lease)) = (&self.job.item, &self.lease) else {
            return;
        };
        if !self.job.submitted || self.job.remote_done || lease.status() != "active" {
            return;
        }
        let mut context = self.context.clone();
        context.cancellation = Cancellation::default();
        if !self
            .tool
            .policy
            .permitted(&context, "video_gen", "cancel")
            .await
            || lease.check(&self.tool, &context, true).await.is_err()
        {
            return;
        }
        if let Ok(reply) = lease
            .call(&context, &self.job, "cancel", json!({"item":item}))
            .await
            && reply["state"] == "cancelled"
        {
            self.job.remote_done = true;
        }
    }
}
