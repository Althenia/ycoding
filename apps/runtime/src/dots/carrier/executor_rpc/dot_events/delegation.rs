use super::super::dot_projects::{create_root_session, optional_model};
use super::*;
use std::ops::Bound;
use ycoding_core::{
    dots::native::direct::Grant,
    exec,
    session::{
        pending,
        prompt_cache::{canonical_json, sha256},
    },
    ycoding_schema::{domain, session_delivery, session_message, session_pending},
    ycoding_store::{
        Client, Error, IndexOrder, IndexQuery, KeyPart, Write,
        resources::{self, KvTable},
        session::{AdmissionReceiptTable, Document, EventTable, SequenceTable, SessionTable},
        tuple_key,
    },
};

pub(in super::super) struct Caller<'a> {
    pub environment: &'a Arc<crate::Environment>,
    pub environment_id: &'a str,
    pub context: &'a StdioContext,
    pub authority: &'a Authority,
    pub grant: Grant,
    pub cancellation: Cancellation,
}

pub(in super::super) fn definition() -> ToolDefinition {
    ToolDefinition {
        name: "task_delegate".into(),
        description: "Start an independent YCoding Session and return its admission receipt. The calling Dot receives decision and outcome wakes; read the reply with session_messages. Reuse requestID only for the same task.".into(),
        input_schema: record(
            [
                ("requestID", text_schema(256)),
                ("directory", text_schema(4096)),
                ("title", text_schema(crate::session_create::TITLE_MAX_CHARS)),
                ("prompt", text_schema(65536)),
                ("model", text_schema(512)),
                ("notify", ObjectEncoder::new().field("type", "string").field("const", "supervisor").finish()),
            ],
            ["requestID", "directory", "title", "prompt"],
        ),
        output_schema: None,
        cache: None,
        metadata: None,
        native: None,
    }
}

fn binding(host: &native::Host, environment: &str) -> Option<String> {
    let Configuration::Enabled {
        access_revision,
        profile,
        credential_id,
        account_id,
        account_generation,
    } = host.configuration().ok()?
    else {
        return None;
    };
    Some(sha256(&stringify_json(&JsonValue::Array(
        [
            profile,
            credential_id,
            account_id,
            account_generation.to_string(),
            access_revision.to_string(),
            environment.to_owned(),
        ]
        .into_iter()
        .map(|s| JsonValue::String(s.into()))
        .collect(),
    ))))
}

fn key(value: &LosslessString) -> Vec<u8> {
    tuple_key(&[KeyPart::String(value)])
}

fn unavailable<T>(_: T) -> external::Outcome {
    failed(
        "tool.unavailable",
        "Delegation state unavailable; inspect the original request before retrying",
    )
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Route {
    binding: String,
    environment: String,
    task: String,
    thread: String,
    session: session::Id,
    input: session_message::Id,
    digest: String,
}

impl Route {
    fn key(&self, active: bool) -> LosslessString {
        let state = if active { "active" } else { "closed" };
        format!("dots.delegate.{}.{}.{}", self.binding, state, self.task).into()
    }

    fn receipt(&self) -> JsonValue {
        ObjectEncoder::new()
            .field("taskID", self.task.as_str())
            .field("sessionID", &self.session)
            .field("inputID", &self.input)
            .field("status", "admitted")
            .field(
                "delivery",
                &ObjectEncoder::new()
                    .field("mode", "dot_thread")
                    .field("wakeSupported", &true)
                    .finish(),
            )
            .finish()
    }

    fn decode(value: &JsonValue) -> Result<Self, Error> {
        let err = || Error::Rejected("Invalid delegation record");
        let string = |name| text(get(value, name)).map(str::to_owned).ok_or_else(err);
        Ok(Self {
            binding: string("binding")?,
            environment: string("environment")?,
            task: string("taskID")?,
            thread: string("threadID")?,
            digest: string("digest")?,
            session: session::Id::decode(get(value, "sessionID").ok_or_else(err)?)
                .map_err(|_| err())?,
            input: session_message::Id::decode(get(value, "inputID").ok_or_else(err)?)
                .map_err(|_| err())?,
        })
    }

    fn save(&self, tx: &mut Write<'_>, state: &str, outcome: Option<&str>) -> Result<(), Error> {
        let active = state == "watching";
        let value = ObjectEncoder::new()
            .field("binding", self.binding.as_str())
            .field("environment", self.environment.as_str())
            .field("taskID", self.task.as_str())
            .field("threadID", self.thread.as_str())
            .field("digest", self.digest.as_str())
            .field("sessionID", &self.session)
            .field("inputID", &self.input)
            .field("state", state)
            .optional("outcome", &outcome.map(LosslessString::from))
            .finish();
        let doc = Document::from_domain(
            &domain::Json::new(value).map_err(|_| Error::Rejected("Invalid delegation"))?,
        )?;
        resources::remove_kv(tx, &self.key(!active))?;
        resources::set_kv(tx, &self.key(active), &doc, crate::ids::now_millis())
    }

    fn admitted(&self, tx: &mut Write<'_>) -> Result<bool, Error> {
        Ok(tx
            .get::<AdmissionReceiptTable>(&key(self.input.as_lossless()))?
            .is_some_and(|r| {
                r.session_id == *self.session.as_lossless() && r.type_.as_str() == Some("user")
            }))
    }

    pub(super) fn matches_work(&self, event: &ycoding_store::session::Event) -> bool {
        event.aggregate_id == *self.session.as_lossless()
            && text(get(&event.data, "inputID")) == self.input.as_lossless().as_str()
    }

    fn eligible(&self, tx: &mut Write<'_>) -> Result<bool, Error> {
        let id = key(self.session.as_lossless());
        Ok(self.admitted(tx)?
            && tx
                .get::<SessionTable>(&id)?
                .is_some_and(|r| r.parent_id.is_none() && r.time_archived.is_none())
            && tx
                .get::<SequenceTable>(&id)?
                .is_none_or(|r| r.owner_id.is_none()))
    }
}

impl DotEventRouter {
    fn watch_task(&self, route: &Route) {
        let mut state = self.0.state.lock().unwrap_or_else(|e| e.into_inner());
        let fingerprint = SubscriptionFingerprint {
            session_id: route.session.as_lossless().as_str().map(str::to_owned),
            include_descendants: true,
            events: default_subscribe_events(),
            delivery: SubscriptionDelivery::DotThread {
                target: "current".into(),
                resolved_thread_id: route.thread.clone(),
                profile: Profile::Supervisor,
            },
        };
        self.insert_subscription(
            &mut state,
            route.task.clone(),
            fingerprint,
            None,
            Some(route.clone()),
        );
    }

    pub(in super::super) async fn delegate(
        &self,
        args: &JsonValue,
        caller: Caller<'_>,
    ) -> Result<JsonValue, external::Outcome> {
        check_object_keys(
            args,
            &[
                "requestID",
                "directory",
                "title",
                "prompt",
                "model",
                "notify",
            ],
        )
        .map_err(invalid)?;
        let required = |name, limit| {
            text(get(args, name))
                .filter(|s| !s.trim().is_empty() && s.encode_utf16().count() <= limit)
                .ok_or_else(|| invalid("Invalid or missing delegation argument"))
        };
        let request = required("requestID", 256)?;
        let directory = required("directory", 4096)?;
        let title = required("title", crate::session_create::TITLE_MAX_CHARS)?;
        let prompt = required("prompt", 65536)?;
        if !std::path::Path::new(directory).is_absolute()
            || crate::session_create::session_title(title.into()).is_err()
            || get(args, "notify").is_some() && text(get(args, "notify")) != Some("supervisor")
        {
            return Err(invalid(
                "Expected absolute directory, valid title and supervisor notifications",
            ));
        }
        let model = if get(args, "model").is_some() {
            let (provider, id) = required("model", 512)?
                .split_once('/')
                .filter(|(p, i)| !p.is_empty() && !i.is_empty())
                .ok_or_else(|| invalid("Expected providerID/modelID"))?;
            optional_model(Some(
                &ObjectEncoder::new()
                    .field("providerID", provider)
                    .field("id", id)
                    .finish(),
            ))?
        } else {
            None
        };
        if !exec::fs::metadata(directory)
            .await
            .is_ok_and(|meta| meta.is_dir())
        {
            return Err(invalid("directory must name an existing directory"));
        }
        let host = self.0.host.as_ref().ok_or_else(|| unavailable(()))?;
        let binding = binding(host, caller.environment_id).ok_or(external::Outcome::Cancelled)?;
        let thread = self
            .resolve_target("current", caller.context)
            .await
            .map_err(|_| wake_required_failure(None))?;
        let client = self.0.store_client.get().ok_or_else(|| unavailable(()))?;
        let core = caller
            .environment
            .services
            .core
            .as_ref()
            .ok_or_else(|| unavailable(()))?;
        let event_id = crate::ids::event_id().map_err(unavailable)?;
        let route = Route {
            binding,
            environment: caller.environment_id.to_owned(),
            task: format!(
                "task_{}",
                sha256(&format!("{}:{thread}:{request}", thread.len()))
            ),
            thread,
            session: crate::ids::session_id().map_err(unavailable)?,
            input: session_message::Id::from_event(&event_id),
            digest: sha256(&canonical_json(args)),
        };
        let _lock = self.0.delegating.lock().await;
        if caller.cancellation.is_cancelled() {
            return Err(external::Outcome::Cancelled);
        }
        let admission = caller.grant.admission().clone();
        let candidate = route.clone();
        let previous = client
            .submit(move |tx| {
                admission.validate_in(tx, None)?;
                for active in [true, false] {
                    if let Some(row) = tx.get::<KvTable>(&key(&candidate.key(active)))? {
                        let existing = Route::decode(&row.value.domain()?.into_value())?;
                        return Ok(Some((existing.eligible(tx)?, existing)));
                    }
                }
                candidate.save(tx, "watching", None)?;
                Ok(None)
            })
            .map_err(unavailable)?
            .await
            .map_err(unavailable)?;
        if let Some((eligible, existing)) = previous {
            if existing.digest != route.digest || existing.thread != route.thread {
                return Err(failed(
                    "tool.conflict",
                    "requestID already belongs to another task",
                ));
            }
            if !eligible {
                return Err(external::Outcome::OutcomeUnknown);
            }
            caller
                .authority
                .grant(Some(&existing.session))
                .await
                .map_err(unavailable)?;
            return Ok(existing.receipt());
        }
        let result = async {
            create_root_session(
                caller.environment,
                request,
                Some(&route.session),
                directory,
                Some(title),
                None,
                model,
                Some(crate::dispatch::ExternalAdmission::new(
                    caller.grant.admission().clone(),
                    None,
                )),
                true,
            )
            .await?;
            let grant = caller
                .authority
                .grant(Some(&route.session))
                .await
                .map_err(unavailable)?;
            if caller.cancellation.is_cancelled() {
                return Err(external::Outcome::Cancelled);
            }
            self.watch_task(&route);
            let input = pending::Request {
                id: route.input.clone(),
                session_id: route.session.clone(),
                event_id,
                created: crate::ids::now_millis(),
                input: session_pending::Message::User(session_pending::UserMessage {
                    delivery: session_delivery::Delivery::Steer,
                    data: session_pending::UserData {
                        text: prompt.into(),
                        files: None,
                        agents: None,
                        metadata: None,
                    },
                }),
            };
            core.execution
                .prompt_native(input, Some(true), grant.admission().clone(), vec![])
                .await
                .map_err(unavailable)?;
            Ok(route.receipt())
        }
        .await;
        if result.is_err() {
            let candidate = route.clone();
            let admitted = client
                .submit(move |tx| {
                    if candidate.admitted(tx)? {
                        return Ok(true);
                    }
                    resources::remove_kv(tx, &candidate.key(true))?;
                    Ok(false)
                })
                .map_err(unavailable)?
                .await
                .map_err(unavailable)?;
            if admitted {
                caller
                    .authority
                    .current()
                    .map_err(|_| external::Outcome::Cancelled)?;
                return Ok(route.receipt());
            }
            self.0
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove_subscription(&route.task);
        }
        caller
            .authority
            .current()
            .map_err(|_| external::Outcome::Cancelled)?;
        result
    }
}

fn outstanding(
    client: &Client,
    binding: &str,
    after: Option<LosslessString>,
) -> Result<Vec<Route>, Error> {
    let prefix = format!("dots.delegate.{binding}.active.");
    let start = key(&after.clone().unwrap_or_else(|| prefix.clone().into()));
    let lower = if after.is_some() {
        Bound::Excluded(start.as_slice())
    } else {
        Bound::Included(start.as_slice())
    };
    client
        .snapshot()?
        .scan::<KvTable>(lower, Bound::Unbounded, 64)?
        .into_iter()
        .take_while(|row| row.key.as_str().is_some_and(|k| k.starts_with(&prefix)))
        .map(|row| {
            let route = Route::decode(&row.value.domain()?.into_value())?;
            if route.key(true) != row.key {
                return Err(Error::Rejected("Invalid delegation key"));
            }
            Ok(route)
        })
        .collect()
}

fn latest_result(
    client: &Client,
    route: &Route,
) -> Result<Option<ycoding_store::session::Event>, Error> {
    let snapshot = client.snapshot()?;
    let id = route.session.as_lossless();
    let mut latest = None;
    for kind in [
        "session.work.completed.1",
        "session.execution.failed.1",
        "session.execution.interrupted.1",
        "session.execution.succeeded.1",
        "session.execution.started.1",
        "session.input.admitted.1",
    ] {
        let prefix = tuple_key(&[KeyPart::String(id), KeyPart::String(&kind.into())]);
        if let Some(row) = snapshot
            .index_range::<EventTable>(
                "event_aggregate_type_seq_idx",
                IndexQuery {
                    lower: Bound::Unbounded,
                    upper: Bound::Unbounded,
                    prefix: Some(&prefix),
                    order: IndexOrder::Descending,
                    after: None,
                    limit: 1,
                },
            )?
            .pop()
        {
            if kind == "session.work.completed.1" && route.matches_work(&row.record) {
                return Ok(Some(row.record));
            }
            if latest
                .as_ref()
                .is_none_or(|e: &ycoding_store::session::Event| e.seq < row.record.seq)
            {
                latest = Some(row.record)
            }
        }
    }
    Ok(latest.filter(|event| {
        matches!(
            event.type_.as_str(),
            Some(
                "session.execution.failed.1"
                    | "session.execution.interrupted.1"
                    | "session.execution.succeeded.1"
            )
        )
    }))
}

impl DotEventRouter {
    pub(crate) async fn recover_delegations(&self, environment: &str) -> Result<(), Error> {
        let Some(host) = self.0.host.as_ref() else {
            return Ok(());
        };
        let Some(pin) = binding(host, environment) else {
            return Ok(());
        };
        let client = self.0.store_client.get().ok_or(Error::Closed)?;
        let mut after = None;
        loop {
            let db = client.clone();
            let scope = pin.clone();
            let page = exec::spawn_blocking(move || outstanding(&db, &scope, after))
                .await
                .map_err(|_| Error::Closed)??;
            after = page.last().map(|r| r.key(true));
            let more = page.len() == 64;
            for route in page {
                let _lock = self.0.delegating.lock().await;
                if binding(host, environment).as_ref() != Some(&pin) || *self.0.stop.borrow() {
                    return Ok(());
                }
                let candidate = route.clone();
                let live = client
                    .submit(move |tx| {
                        if tx.get::<KvTable>(&key(&candidate.key(true)))?.is_none() {
                            return Ok(false);
                        }
                        if !candidate.eligible(tx)? {
                            candidate.save(tx, "retired", None)?;
                            return Ok(false);
                        }
                        Ok(true)
                    })?
                    .await?;
                if !live {
                    continue;
                }
                self.watch_task(&route);
                let task = route.task.clone();
                let db = client.clone();
                let result = exec::spawn_blocking(move || latest_result(&db, &route))
                    .await
                    .map_err(|_| Error::Closed)??;
                if let Some(event) = result {
                    self.route_item(
                        Arc::new(Item {
                            position: 0,
                            payload: event_feed::Payload::Durable(event),
                        }),
                        Some(&task),
                    )
                    .await;
                }
            }
            if !more {
                return Ok(());
            }
        }
    }
}

impl Route {
    pub(super) fn task(&self) -> &str {
        &self.task
    }
    pub(super) fn session(&self) -> &str {
        self.session.as_lossless().as_str().unwrap_or_default()
    }
    pub(super) fn current(&self, inner: &RouterInner) -> bool {
        inner
            .host
            .as_ref()
            .and_then(|host| binding(host, &self.environment))
            .as_ref()
            == Some(&self.binding)
    }
    pub(super) async fn checkpoint(
        &self,
        inner: &RouterInner,
        kind: &'static str,
        state: &'static str,
    ) -> Result<bool, Error> {
        if !self.current(inner) {
            return Ok(false);
        }
        let route = self.clone();
        let terminal = matches!(kind, "work" | "reply" | "error");
        let client = inner.store_client.get().ok_or(Error::Closed)?;
        client
            .submit(move |tx| {
                let Some(saved) = tx.get::<KvTable>(&key(&route.key(state == "sending")))? else {
                    return Ok(false);
                };
                let record = saved.value.domain()?.into_value();
                if Route::decode(&record)? != route
                    || state != "sending" && text(get(&record, "state")) != Some("sending")
                {
                    return Ok(false);
                }
                if !route.eligible(tx)? {
                    route.save(tx, "retired", None)?;
                    return Ok(false);
                }
                if terminal {
                    route.save(tx, state, Some(kind))?;
                }
                Ok(true)
            })?
            .await
    }
}
