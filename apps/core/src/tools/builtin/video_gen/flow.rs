use super::{
    Context, Failure, Job, Reservation, VideoGen, exec, interaction, native, policy_error,
    unavailable,
};
use crate::platform::interaction::flow::URL;
use futures_util::FutureExt;
use serde_json::{Value, json};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

pub(super) struct Lease {
    authority: Arc<interaction::Authority>,
    owner: String,
    generation: String,
    site: String,
    _open: Reservation,
    _mutation: Option<Reservation>,
}

impl Drop for Lease {
    fn drop(&mut self) {
        self.authority.stop(&self.owner, &self.generation);
    }
}

pub(super) fn digest(value: &Value) -> Result<String, &'static str> {
    value
        .as_str()
        .filter(|s| {
            s.len() == 64
                && s.bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        })
        .map(str::to_owned)
        .ok_or("identity")
}

pub(super) fn credits(value: &Value) -> Option<u64> {
    value.as_u64().filter(|n| *n <= i32::MAX as u64)
}

impl Lease {
    pub(super) async fn open(
        tool: &VideoGen,
        context: &Context,
        job: &Job,
    ) -> Result<Self, Failure> {
        tool.policy
            .assert(
                context,
                "interaction",
                vec![URL.into()],
                vec![URL.into()],
                None,
            )
            .await
            .map_err(policy_error)?;
        let open = tool
            .policy
            .reserve(context, "browser_owned_open", vec![URL.into()], None)
            .await
            .map_err(policy_error)?;
        if context.cancellation.is_cancelled() || !context.is_current().await {
            return Err(Failure::Cancelled);
        }
        let generation = tool.authority.request_flow(&job.owner,&job.id).map_err(|e|Failure::message(match e.0 {
            "busy"=>"Another Interaction owns this Session; finish it before starting a video",
            _=>"Google Flow needs a paired YCoding Chrome extension with video transfer support. Nothing was submitted.",
        }))?;
        let mut lease = Self {
            authority: tool.authority.clone(),
            owner: job.owner.clone(),
            generation,
            site: String::new(),
            _open: open,
            _mutation: None,
        };
        lease.wait(context).await?;
        lease.bind(tool, context).await?;
        Ok(lease)
    }

    pub(super) fn status(&self) -> &'static str {
        let status = self.authority.status(&self.owner);
        if status["generation"] != self.generation {
            return "stopped";
        }
        match status["state"].as_str() {
            Some("pending") => "pending",
            Some("paused") => "paused",
            Some("active") => "active",
            _ => "stopped",
        }
    }

    pub(super) async fn wait(&self, context: &Context) -> Result<(), Failure> {
        let until = Instant::now() + Duration::from_secs(120);
        loop {
            if context.cancellation.is_cancelled() || !context.is_current().await {
                return Err(Failure::Cancelled);
            }
            match self.status() {
                "active" => return Ok(()),
                "pending" | "paused" if Instant::now() < until => {}
                _ => {
                    return Err(Failure::message(
                        "Flow needs an active, approved Chrome tab. The grant ended or timed out.",
                    ));
                }
            }
            futures_util::select_biased! {
                _=context.cancellation.cancelled().fuse()=>return Err(Failure::Cancelled),
                _=exec::sleep(Duration::from_millis(100)).fuse()=>{},
            }
        }
    }

    async fn bind(&mut self, tool: &VideoGen, context: &Context) -> Result<(), Failure> {
        let target = self
            .authority
            .target(&self.owner, &self.generation)
            .ok_or_else(unavailable)?;
        let path = target["pathname"].as_str().ok_or_else(unavailable)?;
        if target["kind"] != "chrome-owned"
            || target["origin"] != "https://labs.google"
            || !(path == "/fx/tools/flow" || interaction::flow::project_path(path))
        {
            return Err(unavailable());
        }
        let site = format!("https://labs.google{path}");
        if site == self.site {
            return Ok(());
        }
        for action in ["interaction", "browser_read", "browser_interact"] {
            if action == "interaction" && site == URL {
                continue;
            }
            tool.policy
                .assert(
                    context,
                    action,
                    vec![site.as_str().into()],
                    vec![site.as_str().into()],
                    None,
                )
                .await
                .map_err(policy_error)?;
        }
        self._mutation = None;
        self._mutation = Some(
            tool.policy
                .reserve(
                    context,
                    "browser_mutation",
                    vec![site.as_str().into()],
                    None,
                )
                .await
                .map_err(policy_error)?,
        );
        self.site = site;
        Ok(())
    }

    pub(super) async fn check(
        &self,
        tool: &VideoGen,
        context: &Context,
        irreversible: bool,
    ) -> Result<(), &'static str> {
        if self.status() != "active" || !context.is_current().await {
            return Err("target_lost");
        }
        for action in [
            "interaction",
            "browser_read",
            "browser_interact",
            "browser_mutation",
            "browser_irreversible",
        ] {
            if !irreversible && action == "browser_irreversible" {
                continue;
            }
            if !tool.policy.permitted(context, action, &self.site).await {
                return Err("denied");
            }
        }
        Ok(())
    }

    pub(super) async fn call(
        &self,
        context: &Context,
        job: &Job,
        kind: &str,
        mut fields: Value,
    ) -> Result<Value, &'static str> {
        fields["kind"] = json!(kind);
        fields["jobID"] = json!(job.id);
        if !matches!(kind, "uploadChunk" | "uploadEnd")
            && let (Some(account), Some(project)) = (&job.account, &job.project)
        {
            fields["account"] = json!(account);
            fields["project"] = json!(project);
        }
        let result = futures_util::select_biased! {
            _=context.cancellation.cancelled().fuse()=>return Err("cancelled"),
            reply=self.authority.flow_step(&self.owner,&self.generation,fields).fuse()=>reply,
        };
        let result = result.map_err(|e| match e.0 {
            "paused" => "paused",
            _ => "target_lost",
        })?;
        if result["state"] == "failed" {
            return Err(match result["code"].as_str() {
                Some("generation") => "generation",
                Some("policy") => "policy",
                Some("credits") => "credits",
                Some("account") => "account",
                Some("project") => "project",
                Some("settings") => "settings",
                Some("unsupported") => "unsupported",
                Some("ambiguous") => "ambiguous",
                _ => "flow_unavailable",
            });
        }
        Ok(result)
    }

    pub(super) async fn prepare(
        &mut self,
        tool: &VideoGen,
        context: &Context,
        job: &mut Job,
        resume: bool,
    ) -> Result<(), Failure> {
        let mut fields = json!({"settings":job.settings});
        if resume {
            fields["resume"] = json!(true);
        }
        let deadline = Instant::now() + Duration::from_secs(120);
        for _ in 0..32 {
            if Instant::now() >= deadline {
                break;
            }
            self.wait(context).await?;
            self.bind(tool, context).await?;
            self.check(tool, context, false).await.map_err(|_| {
                Failure::message("Flow access denied or the granted target changed")
            })?;
            if !tool.policy.permitted(context, "video_gen", "flow").await {
                return Err(Failure::message("Video generation denied by policy"));
            }
            let response = match self.call(context, job, "prepare", fields.clone()).await {
                Ok(response) if response["state"] == "preparing" => {
                    exec::sleep(Duration::from_millis(250)).await;
                    continue;
                }
                Ok(response) if response["state"] == "ready" => response,
                Err("paused") => continue,
                Err("cancelled") => return Err(Failure::Cancelled),
                Err("credits") => {
                    return Err(Failure::message(
                        "Insufficient included Flow credits. Nothing was submitted.",
                    ));
                }
                Err("account") => {
                    return Err(Failure::message(
                        "The signed-in Flow account is unavailable or changed. Nothing was submitted.",
                    ));
                }
                _ => break,
            };
            let account = digest(&response["account"]).map_err(|_| unavailable())?;
            let project = digest(&response["project"]).map_err(|_| unavailable())?;
            if job.account.as_ref().is_some_and(|a| a != &account)
                || job.project.as_ref().is_some_and(|p| p != &project)
            {
                return Err(Failure::message(
                    "Flow account or project changed. No item was selected.",
                ));
            }
            if resume {
                return Ok(());
            }
            let mut expected = job.settings.clone();
            if expected.get("audio").is_none() && response["settings"]["audio"].is_boolean() {
                expected["audio"] = response["settings"]["audio"].clone();
            }
            if response["settings"] != expected || !expected["audio"].is_boolean() {
                break;
            }
            let Some(estimate) = credits(&response["estimate"]) else {
                break;
            };
            if response["subscription"] != true
                || response["paid"] != false
                || credits(&response["remaining"]).is_none_or(|n| n < estimate)
            {
                return Err(Failure::message(
                    "Included subscription credits are insufficient or unverified. Nothing was submitted.",
                ));
            }
            job.account = Some(account);
            job.project = Some(project);
            job.settings = expected;
            job.estimate = Some(estimate);
            super::reporting::observe_estimate(job);
            let metadata = native::to_json(
                &json!({"operation":"video_gen","jobID":job.id,"settings":job.settings,"estimatedCredits":estimate}),
            )?;
            let ycoding_schema::JsonValue::Object(metadata) = metadata else {
                return Err(unavailable());
            };
            tool.policy
                .assert(
                    context,
                    "browser_irreversible",
                    vec![self.site.as_str().into()],
                    vec![self.site.as_str().into()],
                    Some(metadata),
                )
                .await
                .map_err(policy_error)?;
            return Ok(());
        }
        Err(Failure::message(
            "Flow could not verify the subscription, private project and requested settings. Nothing was submitted.",
        ))
    }
}
