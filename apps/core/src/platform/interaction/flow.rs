use super::*;

pub(crate) const URL: &str = "https://labs.google/fx/tools/flow";

pub(super) struct Grant {
    pub(super) job: String,
    pub(super) transfer: Option<String>,
}

pub(crate) fn project_path(path: &str) -> bool {
    path.strip_prefix("/fx/tools/flow/project/")
        .is_some_and(validation::id)
}

impl Authority {
    pub(crate) fn request_flow(
        self: &Arc<Self>,
        session: &str,
        job: &str,
    ) -> Result<String, Error> {
        if !self.usable(session)
            || !job.strip_prefix("vid_").is_some_and(|id| {
                id.len() == 32
                    && id
                        .bytes()
                        .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
            })
        {
            return Err(Error("invalid"));
        }
        let status = self.open_scoped(
            session,
            json!({"platform":"chrome","mode":"owned","url":URL}),
            Control::Background,
            None,
            Some(Grant {
                job: job.into(),
                transfer: None,
            }),
        )?;
        status["generation"]
            .as_str()
            .filter(|_| status["state"] == "pending")
            .map(str::to_owned)
            .ok_or(Error("unavailable"))
    }

    pub(crate) async fn flow_step(
        self: &Arc<Self>,
        session: &str,
        generation: &str,
        step: Value,
    ) -> Result<Value, Error> {
        let job = step["jobID"].as_str().ok_or(Error("invalid"))?;
        let kind = text(&step, "kind");
        let continuing = matches!(kind, "uploadChunk" | "uploadEnd");
        if !self.usable(session) {
            return Err(Error("unavailable"));
        }
        let (intent, prior) = {
            let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let entry = state
                .entries
                .get(session)
                .filter(|e| e.current(generation))
                .ok_or(Error("stale"))?;
            let grant = entry
                .flow
                .as_ref()
                .filter(|g| g.job == job)
                .ok_or(Error("ownership"))?;
            if continuing != grant.transfer.is_some()
                || (continuing && grant.transfer.as_deref() != step["transferID"].as_str())
            {
                return Err(Error("transfer"));
            }
            (entry.intent(), entry.last_revision)
        };
        let mut call = self.begin_scoped(session, generation, false, Some(job))?;
        if call.target["kind"] != "chrome-owned"
            || call.target["origin"] != "https://labs.google"
            || !(call.target["pathname"] == "/fx/tools/flow"
                || project_path(text(&call.target, "pathname")))
        {
            return Err(Error("ownership"));
        }
        let revision = if continuing {
            prior
        } else {
            let response = call
                .invoke(
                    Operation::Observe,
                    json!({"id":call.lease,"flowJobID":job}),
                    self.options.timeout,
                )
                .await;
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let entry = state
                .entries
                .get_mut(session)
                .filter(|entry| call.live(entry))
                .ok_or(Error("stale"))?;
            if entry.status["state"] == "paused" || entry.intent() != intent {
                call.settled = true;
                return Err(Error("paused"));
            }
            let observed = response?;
            if !valid("Observation", &observed)
                || observed["pathname"] != call.target["pathname"]
                || !observed["elements"].as_array().is_some_and(Vec::is_empty)
            {
                return Err(Error("stale"));
            }
            let revision = observed["revision"]
                .as_u64()
                .filter(|r| *r > entry.last_revision)
                .ok_or(Error("stale"))?;
            entry.last_revision = revision;
            revision
        };
        if *call.cancel.borrow() || !self.usable(session) {
            return Err(Error("stale"));
        }
        call.mutating = !matches!(kind, "track" | "downloadStatus");
        if kind == "track" {
            call.settled = true;
        }
        let payload = json!({"id":call.lease,"revision":revision,"flow":step});
        let mut cancellation = call.cancel.clone();
        let response = futures_util::select_biased! {
            _=cancellation.wait_for(|v|*v).fuse()=>Err(Error("stale")),
            result=crate::exec::timeout(self.options.timeout,call.driver.flow(payload,call.cancel.clone())).fuse()=>result.map_err(|_|Error("uncertain"))?,
        };
        if let Ok(reply) = &response
            && reply["state"] == "paused"
        {
            let reason = text(reply, "reason");
            if !validation::pause_reason(reason) {
                return Err(Error("invalid"));
            }
            self.pause(session, generation, reason);
        }
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let entry = state
            .entries
            .get_mut(session)
            .filter(|entry| call.live(entry))
            .ok_or(Error("stale"))?;
        if entry.status["state"] == "paused" || entry.intent() != intent {
            call.settled = true;
            return Err(Error("paused"));
        }
        let result = response?;
        if let Some(path) = result.get("pathname") {
            if kind != "prepare"
                || result["state"] != "preparing"
                || !path.as_str().is_some_and(project_path)
            {
                return Err(Error("invalid"));
            }
            let target = entry.target.as_mut().ok_or(Error("stale"))?;
            target["pathname"] = path.clone();
            target["url"] = json!(format!(
                "https://labs.google{}",
                path.as_str().unwrap_or_default()
            ));
        }
        if let Some(grant) = entry.flow.as_mut() {
            if kind == "uploadStart" && result["state"] == "uploading" {
                grant.transfer = step["transferID"].as_str().map(str::to_owned);
            }
            if kind == "uploadEnd" || result["state"] == "failed" {
                grant.transfer = None;
            }
        }
        call.settled = true;
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    const TARGET: &str = "10000000-0000-4000-8000-000000000001";
    const LEASE: &str = "10000000-0000-4000-8000-000000000002";
    const SESSION: &str = "ses_flow";
    const JOB: &str = "vid_12345678901234567890123456789012";

    #[derive(Default)]
    struct Peer {
        version: bool,
        revision: AtomicU64,
        calls: Mutex<Vec<Value>>,
    }
    impl Driver for Peer {
        fn platform(&self) -> &'static str {
            "chrome"
        }
        fn supports_flow(&self) -> bool {
            self.version
        }
        fn call(
            &self,
            op: Operation,
            input: Value,
            _: watch::Receiver<bool>,
        ) -> Future<'_, Result<Value, Error>> {
            Box::pin(async move {
                Ok(match op {
                    Operation::Inventory => {
                        assert_eq!(
                            input["selection"],
                            json!({"platform":"chrome","mode":"owned","url":URL})
                        );
                        json!([{"kind":"chrome-owned","id":TARGET,"label":"Fixture","url":URL,"origin":"https://labs.google","pathname":"/fx/tools/flow"}])
                    }
                    Operation::Attach => json!({"id":LEASE}),
                    Operation::Observe => {
                        json!({"revision":self.revision.fetch_add(1,Ordering::SeqCst)+2,"pathname":"/fx/tools/flow","elements":[]})
                    }
                    Operation::Detach => Value::Null,
                    Operation::Resume => json!(true),
                    _ => panic!("unexpected generic call"),
                })
            })
        }
        fn flow(&self, input: Value, _: watch::Receiver<bool>) -> Future<'_, Result<Value, Error>> {
            Box::pin(async move {
                assert_eq!(input["id"], LEASE);
                assert_eq!(input["flow"]["jobID"], JOB);
                self.calls.lock().unwrap().push(input);
                Ok(json!({"state":"preparing"}))
            })
        }
    }
    #[compio::test]
    async fn unsupported_peer_never_opens_or_displaces_an_independent_session_grant() {
        let authority = Authority::new(Options::default());
        let peer = Arc::new(Peer::default());
        let native = authority.register("chrome", peer).unwrap();
        assert_eq!(
            authority.request_flow(SESSION, JOB),
            Err(Error("unsupported"))
        );
        assert!(native.pending().is_empty());
        let status = authority
            .request(SESSION, json!({"platform":"chrome","mode":"tab"}))
            .unwrap();
        assert_eq!(status["state"], "pending");
        assert!(authority.request_flow(SESSION, JOB).is_err());
        assert_eq!(authority.status(SESSION), status);
    }

    #[compio::test]
    async fn owned_flow_grant_fences_sessions_jobs_revisions_pause_and_stop() {
        let authority = Authority::new(Options::default());
        let peer = Arc::new(Peer {
            version: true,
            ..Peer::default()
        });
        let native = authority.register("chrome", peer.clone()).unwrap();
        let generation = authority.request_flow(SESSION, JOB).unwrap();
        let request = native.pending().pop().unwrap();
        let candidate = text(&request, "candidateID");
        assert_eq!(native.inventory(candidate).await.len(), 1);
        assert!(native.approve(json!({"candidateID":candidate,"sessionID":SESSION,"targetID":TARGET,"authorization":"synthetic-consent"})).await);
        let step = || json!({"jobID":JOB,"kind":"prepare"});
        assert_eq!(
            authority
                .flow_step(SESSION, &generation, step())
                .await
                .unwrap(),
            json!({"state":"preparing"})
        );
        assert!(authority.request_flow(SESSION, JOB).is_err());
        assert!(authority.observe(SESSION, &generation).await.is_err());
        assert!(
            authority
                .flow_step("ses_other", &generation, step())
                .await
                .is_err()
        );
        assert!(
            authority
                .flow_step(
                    SESSION,
                    &generation,
                    json!({"jobID":"another","kind":"prepare"})
                )
                .await
                .is_err()
        );
        assert!(
            authority
                .flow_step(
                    SESSION,
                    &generation,
                    json!({"jobID":JOB,"kind":"uploadChunk","transferID":"a".repeat(32)})
                )
                .await
                .is_err()
        );
        assert!(native.pause(LEASE, "user_takeover"));
        assert!(
            authority
                .flow_step(SESSION, &generation, step())
                .await
                .is_err()
        );
        assert!(native.resume(LEASE));
        assert!(
            authority
                .flow_step(SESSION, &generation, step())
                .await
                .is_ok()
        );
        assert!(authority.stop(SESSION, &generation));
        assert!(
            authority
                .flow_step(SESSION, &generation, step())
                .await
                .is_err()
        );
        let calls = peer.calls.lock().unwrap();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0]["revision"], 2);
        assert_eq!(calls[1]["revision"], 3);
    }
}
