mod artifact;
mod flow;
mod input;
#[cfg(test)]
mod input_tests;
mod media;
mod record;
mod reporting;
mod sources;
#[cfg(test)]
mod tests;
mod verify;
mod worker;

pub use artifact::{Artifact, artifact, storage_root};
pub use record::{recover, retire};

fn unavailable() -> Failure {
    Failure::message("Video job unavailable in this Session or its revision changed")
}

fn policy_error(error: Failure) -> Failure {
    match error {
        Failure::Cancelled => error,
        _ => Failure::message(
            "Video access denied or awaiting a permission or guardrail decision. Nothing was submitted.",
        ),
    }
}

use super::{
    filesystem::{Paths, same_directory},
    native,
    session_action::output,
};
use crate::{
    cca::encoding,
    exec,
    job::{self, Jobs},
    platform::{filesystem::mutation, interaction},
    process::guardrails::Reservation,
    resources::attachment_store,
    session::{orchestration, store::Service},
    tools::{
        context::{Context, Progress, policy::LeafPolicy},
        registry::{Failure, Tool, ToolFuture},
    },
};
use futures_util::FutureExt;
use record::{Job, Stage};
use serde_json::json;
use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use ycoding_ai::llm::{ToolDefinition, ToolOutput};
use ycoding_schema::{DomainEncode, JsonValue, location, session, stringify_json};

#[derive(Clone)]
pub struct VideoGen {
    pub paths: Arc<Paths>,
    pub files: Arc<mutation::Service>,
    pub attachments: Arc<attachment_store::Store>,
    pub sessions: Service,
    pub policy: Arc<LeafPolicy>,
    pub authority: Arc<interaction::Authority>,
    pub jobs: Jobs,
    pub notices: Option<orchestration::Service>,
    pub downloads: PathBuf,
}

impl Tool for VideoGen {
    fn definition(&self, name: &str) -> ToolDefinition {
        native::definition(name, include_str!("../video_gen.tool.json"))
    }
    fn permission(&self) -> Option<&str> {
        Some("video_gen")
    }
    fn settle(&self, input: JsonValue, context: Context) -> ToolFuture<'_> {
        Box::pin(async move {
            let request = input::decode(&input)?;
            if context.assistant().is_none() || context.invocation_id().is_empty() {
                return Err(Failure::message(
                    "Video operations require an assistant tool call in this Session",
                ));
            }
            let location = self.location(&context).await?;
            let owner = context
                .session_id
                .as_lossless()
                .to_utf8()
                .map_err(|_| unavailable())?;
            if let Some(id) = &request.job_id {
                let held = self.authorize(&context, &request.operation).await?;
                let mut job = Job::load(&self.sessions, &owner, id)
                    .await?
                    .ok_or_else(unavailable)?;
                return match request.operation.as_str() {
                    "status" => receipt(&job),
                    "cancel" => self.stop(&context, job).await,
                    "save" if job.stage == Stage::Completed => {
                        let destination = self
                            .destination(
                                &context,
                                request.save_path.as_deref().ok_or_else(unavailable)?,
                            )
                            .await?;
                        let original =
                            job.media.as_ref().ok_or_else(unavailable)?["original"].clone();
                        self.export(
                            &context,
                            destination,
                            artifact::root(&self.paths.data, id),
                            original,
                        )
                        .await?;
                        if job.export.as_deref() != Some("saved") {
                            job.export = Some("saved".into());
                            job.persist(&self.sessions, Stage::Completed).await?;
                        }
                        receipt(&job)
                    }
                    "resume"
                        if matches!(
                            job.stage,
                            Stage::Interrupted | Stage::Uncertain | Stage::Failed
                        ) && job.submitted
                            && job.item.is_some()
                            && !matches!(job.code.as_deref(), Some("generation" | "policy")) =>
                    {
                        let work = worker::Work::new(self.clone(), context, location, job, held);
                        work.resume().await
                    }
                    "resume" => Err(Failure::message(
                        "No uniquely recorded provider item can be resumed. Generate was not repeated.",
                    )),
                    _ => Err(unavailable()),
                };
            }
            let held = self.authorize(&context, "flow").await?;
            let identity = JsonValue::Array(vec![
                context.session_id.encode(),
                context.source.encode(),
                context.invocation_id().encode(),
            ]);
            let id = format!(
                "vid_{}",
                &encoding::sha256_hex(stringify_json(&identity).as_bytes())[..32]
            );
            let signature = encoding::sha256_hex(stringify_json(&input).as_bytes());
            if let Some(prior) = Job::load(&self.sessions, &owner, &id).await? {
                if prior.request != signature {
                    return Err(Failure::message(
                        "This video call already identifies a different request",
                    ));
                }
                return receipt(&prior);
            }
            let mut job = Job::new(owner, id, signature, request.settings.clone());
            job.attribute(&context);
            let work = worker::Work::new(self.clone(), context, location, job, held);
            work.start(request).await
        })
    }
}

fn receipt(job: &Job) -> Result<ToolOutput, Failure> {
    let video = job.view();
    let warning = if video["remoteMayContinue"] == true {
        " Remote work may continue and use included credits. Do not regenerate."
    } else {
        ""
    };
    let text = if job.stage.active() {
        format!(
            "Video job {} is running in the background. Continue other work. Use video_gen status or cancel with this jobID, never submit it again.",
            job.id
        )
    } else {
        format!(
            "Video job {}: {}.{warning}",
            job.id,
            video["stage"].as_str().ok_or_else(unavailable)?
        )
    };
    Ok(output(native::to_json(&json!({"video":video}))?, text))
}

impl VideoGen {
    async fn location(&self, context: &Context) -> Result<location::Ref, Failure> {
        if context.cancellation.is_cancelled() || !context.is_current().await {
            return Err(Failure::Cancelled);
        }
        let entry = self
            .sessions
            .get_cached_async(&context.session_id)
            .await
            .map_err(|_| unavailable())?
            .ok_or_else(unavailable)?;
        if entry.archived || entry.removed.is_some() || entry.info.scope != session::Scope::Bound {
            return Err(unavailable());
        }
        let location = entry.info.location.clone();
        let directory = self.paths.directory.clone();
        exec::spawn_read_blocking(move || {
            if !same_directory(
                &directory,
                Path::new(
                    location
                        .directory
                        .as_lossless()
                        .as_str()
                        .ok_or_else(unavailable)?,
                ),
            ) {
                return Err(unavailable());
            }
            Ok(location)
        })
        .await
        .map_err(|_| Failure::Cancelled)?
    }

    async fn authorize(&self, context: &Context, resource: &str) -> Result<Reservation, Failure> {
        self.policy
            .assert(
                context,
                "video_gen",
                vec![resource.into()],
                vec![resource.into()],
                None,
            )
            .await
            .map_err(policy_error)?;
        self.policy
            .reserve(context, "video_gen", vec![resource.into()], None)
            .await
            .map_err(policy_error)
    }

    async fn stop(&self, context: &Context, job: Job) -> Result<ToolOutput, Failure> {
        if !job.stage.active() {
            return receipt(&job);
        }
        if context.cancellation.is_cancelled() || !context.is_current().await {
            return Err(Failure::Cancelled);
        }
        self.jobs.request_stop(&job.id);
        let waited = futures_util::select_biased! {
            _=context.cancellation.cancelled().fuse()=>return Err(Failure::Cancelled),
            result=self.jobs.wait(&job.id,Some(Duration::from_secs(20))).fuse()=>result,
        };
        if waited.timed_out {
            return Err(Failure::message(
                "Video cancellation is pending; remote work may continue and use credits",
            ));
        }
        let current = Job::load(&self.sessions, &job.owner, &job.id)
            .await?
            .ok_or_else(unavailable)?;
        if current.stage.active() {
            return Err(unavailable());
        }
        receipt(&current)
    }
}
