use crate::{
    browser, convert, credential,
    dispatch::{Dispatcher, Failure, Invocation, RegistrationError},
    event_subscribe, form, guardrail, health, ids, isolated_browser, large, message, permission,
    project, provider_usage, question, session_autonomy, session_create, session_helpers,
    session_list, session_outstanding, session_read_models, session_revert, session_review,
    session_services, session_state, session_subagent, usage, usage_accounting,
};
use crate::{integration, mcp};
use ycoding_core::session::{
    history::{Position, SessionSnapshot, SnapshotHeadRequest},
    pending, run_coordinator,
};
use ycoding_core::ycoding_schema::{
    DecodeError, DomainDecode, JsonValue, prompt, session, session_delivery, session_message,
    session_pending,
};
use ycoding_core::ycoding_store::{
    Error,
    analytics::operations::{self, Metric, Outcome},
};
use ycoding_protocol::{OPERATIONS, v5};

pub fn standard() -> Result<Dispatcher, RegistrationError> {
    let mut dispatcher = Dispatcher::new(OPERATIONS.clone());
    crate::remote_derived::register(&mut dispatcher)?;
    crate::session_ingress::register(&mut dispatcher)?;
    dispatcher.handle("pty.connectToken", crate::pty::connect_token)?;
    dispatcher.handle("pty.control", crate::pty::control)?;
    dispatcher.handle("pty.create", crate::pty::create)?;
    dispatcher.handle("pty.get", crate::pty::get)?;
    dispatcher.handle("pty.list", crate::pty::list)?;
    dispatcher.handle("pty.remove", crate::pty::remove)?;
    dispatcher.handle("pty.update", crate::pty::update)?;
    dispatcher.handle("shell.create", crate::shell::create)?;
    dispatcher.handle("shell.get", crate::shell::get)?;
    dispatcher.handle("shell.list", crate::shell::list)?;
    dispatcher.handle("shell.output", crate::shell::output)?;
    dispatcher.handle("shell.remove", crate::shell::remove)?;
    dispatcher.handle("shell.timeout", crate::shell::timeout)?;
    dispatcher.handle("vcs.branch", crate::vcs::branch)?;
    dispatcher.handle("vcs.diff", crate::vcs::diff)?;
    dispatcher.handle("vcs.status", crate::vcs::status)?;
    dispatcher.handle("projectCopy.create", crate::project_copy::create)?;
    dispatcher.handle("projectCopy.refresh", crate::project_copy::refresh)?;
    dispatcher.handle("projectCopy.remove", crate::project_copy::remove)?;
    dispatcher.handle("fs.find", crate::fs::find)?;
    dispatcher.handle("fs.list", crate::fs::list)?;
    crate::catalog_ops::register(&mut dispatcher)?;
    crate::config_ops::register(&mut dispatcher)?;
    crate::coordination::register(&mut dispatcher)?;
    dispatcher.handle("cue.profile", cue_profile::settle)?;
    crate::interaction::register(&mut dispatcher)?;
    crate::meeting::register(&mut dispatcher)?;
    dispatcher.handle("telemetry.append", crate::telemetry::append)?;
    dispatcher.handle("monitoring.get", crate::monitoring::get)?;
    dispatcher.handle("telemetry.list", crate::telemetry::list)?;
    dispatcher.handle("telemetry.consent.get", crate::telemetry::consent_get)?;
    dispatcher.handle("telemetry.consent.set", crate::telemetry::consent_set)?;
    dispatcher.handle("update.get", crate::update_state::get)?;
    dispatcher.handle("keepAwake.get", crate::keep_awake::get)?;
    dispatcher.handle("keepAwake.set", crate::keep_awake::set)?;
    dispatcher.handle("integration.switches.get", crate::integration_switches::get)?;
    dispatcher.handle("integration.switches.set", crate::integration_switches::set)?;
    dispatcher.handle("agent.settings.get", crate::agent_settings::get)?;
    dispatcher.handle("agent.settings.set", crate::agent_settings::set)?;
    dispatcher.handle("autonomyDefaults.get", crate::autonomy_defaults::get)?;
    dispatcher.handle("autonomyDefaults.set", crate::autonomy_defaults::set)?;
    crate::connector::operations::register(&mut dispatcher)?;
    dispatcher.handle("decision.list", crate::decision::list)?;
    dispatcher.handle("dots.attach", crate::dots::attach)?;
    dispatcher.handle("dots.detach", crate::dots::detach)?;
    dispatcher.handle("dots.remove", crate::dots::remove)?;
    dispatcher.handle("dots.get", crate::dots::get)?;
    dispatcher.handle("dots.set", crate::dots::set)?;
    dispatcher.handle("dots.allow", crate::dots::allow)?;
    dispatcher.handle("dots.threads", crate::dots::threads)?;
    dispatcher.handle("dots.task.updates", crate::dots::task_updates)?;
    dispatcher.handle("dots.thread.read", crate::dots::thread_read)?;
    dispatcher.handle("dots.thread.send", crate::dots::thread_send)?;
    dispatcher.handle("dots.thread.interrupt", crate::dots::thread_interrupt)?;
    dispatcher.handle("dots.thread.requests", crate::dots::thread_requests)?;
    dispatcher.handle("dots.thread.respond", crate::dots::thread_respond)?;
    dispatcher.handle("dots.resume", crate::dots::resume)?;
    integration::register(&mut dispatcher)?;
    mcp::register(&mut dispatcher)?;
    dispatcher.handle("health.get", health_get)?;
    dispatcher.handle("health.stop", health::stop)?;
    dispatcher.handle("server.get", server)?;
    dispatcher.handle("usage.get", usage::get)?;
    dispatcher.handle("usage.report", usage::report)?;
    dispatcher.handle("usage.dashboard", crate::usage_dashboard::read)?;
    dispatcher.handle(
        "providerUsage.refreshInterval.get",
        provider_usage::refresh_interval_get,
    )?;
    dispatcher.handle(
        "providerUsage.refreshInterval.set",
        provider_usage::refresh_interval_set,
    )?;
    dispatcher.handle("providerUsage.get", provider_usage::get)?;
    dispatcher.handle("providerUsage.list", provider_usage::list)?;
    dispatcher.handle("providerUsage.forecast", provider_usage::forecast)?;
    dispatcher.handle("incident.report", crate::incident::report)?;
    dispatcher.handle("incident.recent", crate::incident::recent)?;
    dispatcher.handle("incident.guidance.get", crate::incident::guidance_get)?;
    dispatcher.handle("incident.guidance.clear", crate::incident::guidance_clear)?;
    dispatcher.handle("credential.update", credential::update)?;
    dispatcher.handle("credential.activate", credential::activate)?;
    dispatcher.handle("credential.remove", credential::remove)?;
    dispatcher.handle("credential.refresh", credential::refresh)?;
    dispatcher.handle("browser.status", browser::status)?;
    dispatcher.handle("browser.tabs", browser::tabs)?;
    dispatcher.handle("browser.start", browser::start)?;
    dispatcher.handle("browser.observe", browser::observe)?;
    dispatcher.handle("browser.action", browser::action)?;
    dispatcher.handle("browser.control", browser::control)?;
    dispatcher.handle("browser.open", browser::open)?;
    dispatcher.handle("browser.close", browser::close)?;
    dispatcher.handle("browser.release", browser::release)?;
    dispatcher.handle("browser.stop", browser::stop)?;
    dispatcher.handle("browser.forget", browser::forget)?;
    dispatcher.handle("isolatedBrowser.status", isolated_browser::status)?;
    dispatcher.handle("isolatedBrowser.tabs", isolated_browser::tabs)?;
    dispatcher.handle("isolatedBrowser.start", isolated_browser::start)?;
    dispatcher.handle("isolatedBrowser.observe", isolated_browser::observe)?;
    dispatcher.handle("isolatedBrowser.action", isolated_browser::action)?;
    dispatcher.handle("isolatedBrowser.control", isolated_browser::control)?;
    dispatcher.handle("isolatedBrowser.stop", isolated_browser::stop)?;
    dispatcher.handle("project.current", project::current)?;
    dispatcher.handle("project.directories", project::directories)?;
    dispatcher.handle("project.forget", project::forget)?;
    dispatcher.handle("project.inventory", project::inventory)?;
    dispatcher.handle("project.list", project::list)?;
    dispatcher.handle("session.create", session_create::create)?;
    dispatcher.handle("session.get", session_get)?;
    dispatcher.handle("session.list", session_list::list)?;
    dispatcher.handle("session.archive", session_state::archive)?;
    dispatcher.handle("session.unarchive", session_state::unarchive)?;
    dispatcher.handle("session.pin", session_state::pin)?;
    dispatcher.handle("session.unpin", session_state::unpin)?;
    dispatcher.handle("session.rename", session_state::rename)?;
    dispatcher.handle("session.active", session_state::active)?;
    dispatcher.handle("session.todo.list", session_state::todo_list)?;
    dispatcher.handle("session.todo.update", session_state::todo_update)?;
    dispatcher.handle("session.outstanding", session_outstanding::read)?;
    dispatcher.handle("session.review.list", session_review::list)?;
    dispatcher.handle("session.review.decide", session_review::decide)?;
    dispatcher.handle("session.diagnostics", session_state::diagnostics)?;
    dispatcher.handle("session.usage", session_read_models::usage)?;
    dispatcher.handle("session.usageReport", session_read_models::usage_report)?;
    dispatcher.handle("session.promptCosts", usage_accounting::prompt_costs)?;
    dispatcher.handle("session.taskCosts", usage_accounting::task_costs)?;
    dispatcher.handle("session.completions", session_services::completions)?;
    dispatcher.handle("session.context", session_services::context)?;
    dispatcher.handle("session.fork", session_services::fork)?;
    dispatcher.handle("session.synthetic", session_services::synthetic)?;
    dispatcher.handle("session.daybreak.set", session_services::daybreak_set)?;
    dispatcher.handle(
        "session.fileChange.list",
        session_services::file_change_list,
    )?;
    dispatcher.handle("session.background", session_services::background)?;
    dispatcher.handle(
        "session.instructions.entry.list",
        session_services::instruction_entry_list,
    )?;
    dispatcher.handle(
        "session.instructions.entry.put",
        session_services::instruction_entry_put,
    )?;
    dispatcher.handle(
        "session.instructions.entry.remove",
        session_services::instruction_entry_remove,
    )?;
    dispatcher.handle("session.wait", session_services::wait)?;
    dispatcher.handle(
        "session.capturedInputs",
        session_read_models::captured_inputs,
    )?;
    dispatcher.handle(
        "session.compaction.list",
        session_read_models::compaction_list,
    )?;
    dispatcher.handle("session.revert.commit", session_state::revert_commit)?;
    dispatcher.handle("session.revert.stage", session_revert::stage)?;
    dispatcher.handle("session.revert.clear", session_revert::clear)?;
    dispatcher.handle("session.prompt", session_prompt)?;
    dispatcher.handle("session.message.rate", crate::session_reply::rate)?;
    dispatcher.handle("session.scenario.save", crate::session_scenario::save)?;
    dispatcher.handle("session.scenario.list", crate::session_scenario::list)?;
    dispatcher.handle("session.regenerate", crate::session_reply::regenerate)?;
    dispatcher.handle("session.turn.start", native_turn::start)?;
    dispatcher.handle("session.turn.steer", native_turn::steer)?;
    dispatcher.handle("session.turn.interrupt", native_turn::interrupt)?;
    dispatcher.handle("session.prediction", session_helpers::prediction)?;
    dispatcher.handle("session.promptGenerate", session_helpers::prompt_generate)?;
    dispatcher.handle_encoded("session.snapshot", session_snapshot)?;
    dispatcher.handle_encoded("session.messages", session_messages)?;
    dispatcher.handle("session.message", session_message)?;
    dispatcher.handle("session.deleteMessage", session_delete_message)?;
    dispatcher.handle("session.pending.list", session_pending_list)?;
    dispatcher.handle("session.pending.edit", session_pending_edit)?;
    dispatcher.handle("session.pending.remove", session_pending_remove)?;
    dispatcher.handle("session.pending.steer", session_pending_steer)?;
    dispatcher.handle("session.log", session_log)?;
    dispatcher.handle("session.log.read", session_log_read)?;
    dispatcher.handle("event.subscribe", event_subscribe::subscribe)?;
    dispatcher.handle("event.unsubscribe", event_unsubscribe)?;
    dispatcher.handle("index.subscribe", crate::index_subscribe::subscribe)?;
    dispatcher.handle("index.unsubscribe", crate::index_subscribe::unsubscribe)?;
    dispatcher.handle("session.interrupt", session_interrupt)?;
    dispatcher.handle("session.remove", session_remove)?;
    dispatcher.handle("session.autonomy.get", session_autonomy::get)?;
    dispatcher.handle("session.autonomy.set", session_autonomy::set)?;
    dispatcher.handle("session.subagent.list", session_subagent::list)?;
    dispatcher.handle("session.subagent.control", session_subagent::control)?;
    dispatcher.handle(
        "session.subagent.removeFinished",
        session_subagent::remove_finished,
    )?;
    dispatcher.handle("session.subagent.message", session_subagent::message)?;
    dispatcher.handle("session.subagent.answer", session_subagent::answer)?;
    dispatcher.handle("session.subagent.cancel", session_subagent::cancel)?;
    dispatcher.handle("session.subagent.resume", session_subagent::resume)?;
    dispatcher.handle("session.permission.create", permission::create)?;
    dispatcher.handle("session.permission.list", permission::list)?;
    dispatcher.handle("session.permission.get", permission::get)?;
    dispatcher.handle("session.permission.reply", permission::reply)?;
    dispatcher.handle("session.permission.reject", permission::reject)?;
    dispatcher.handle("permission.request.list", permission::request_list)?;
    dispatcher.handle("permission.saved.list", permission::saved_list)?;
    dispatcher.handle("permission.saved.remove", permission::saved_remove)?;
    dispatcher.handle("session.question.list", question::list)?;
    dispatcher.handle("session.question.reply", question::reply)?;
    dispatcher.handle("session.question.reject", question::reject)?;
    dispatcher.handle("question.request.list", question::request_list)?;
    dispatcher.handle("session.form.create", form::create)?;
    dispatcher.handle("session.form.list", form::list)?;
    dispatcher.handle("session.form.get", form::get)?;
    dispatcher.handle("session.form.state", form::state)?;
    dispatcher.handle("session.form.reply", form::reply)?;
    dispatcher.handle("session.form.cancel", form::cancel)?;
    dispatcher.handle("form.request.list", form::request_list)?;
    dispatcher.handle("session.guardrail.status", guardrail::status)?;
    dispatcher.handle("session.guardrail.request.list", guardrail::request_list)?;
    dispatcher.handle("session.guardrail.request.reply", guardrail::reply)?;
    dispatcher.handle("session.guardrail.request.cancel", guardrail::cancel)?;
    dispatcher.handle("session.guardrail.request.retry", guardrail::retry)?;
    dispatcher.handle_asset("fs.read", crate::fs::read)?;
    dispatcher.handle_asset("session.attachment.read", crate::session_attachment::read)?;
    dispatcher.handle("location.get", crate::location_ops::get)?;
    dispatcher.handle("debug.location", crate::location_ops::list)?;
    dispatcher.handle("debug.location.evict", crate::location_ops::evict)?;
    Ok(dispatcher)
}

async fn health_get(
    invocation: Invocation,
    _request: v5::HealthGetRequest,
) -> Result<v5::HealthGetResult, Failure> {
    let services = &invocation.environment.services;
    Ok(v5::HealthGetResult {
        data: v5::ServiceHealth {
            healthy: true,
            version: convert::text(&services.identity.version),
            pid: services.identity.pid,
            source_epoch: convert::text(&services.identity.source_epoch),
        },
    })
}

async fn server(
    invocation: Invocation,
    _request: v5::ServerGetRequest,
) -> Result<v5::ServerGetResult, Failure> {
    Ok(v5::ServerGetResult {
        urls: v5::ServerGetResultUrls {
            items: invocation
                .environment
                .urls
                .iter()
                .map(|url| convert::text(url))
                .collect(),
        },
    })
}

async fn session_get(
    invocation: Invocation,
    request: v5::SessionGetRequest,
) -> Result<v5::SessionGetResult, Failure> {
    let core = invocation.core()?;
    let id = invocation.session(&request.params.session_id)?;
    let info = core
        .sessions
        .get_cached_async(&id)
        .await
        .map_err(|_| Failure::Unavailable("Session store unavailable".into()))?
        .ok_or_else(|| Failure::SessionNotFound(String::from_utf16_lossy(&units(&id))))?;
    Ok(v5::SessionGetResult {
        data: convert::session_info(&info.info)
            .map_err(|_| Failure::Unavailable("stored Session is not representable".into()))?,
    })
}

mod cue_profile;
mod native_turn;

async fn session_prompt(
    invocation: Invocation,
    request: v5::SessionPromptRequest,
) -> Result<v5::SessionPromptResult, Failure> {
    let external = invocation.external.clone();
    let core = invocation.core()?;
    let session_id = invocation.session(&request.params.session_id)?;
    let payload = request.payload;
    let delivery = match payload.delivery {
        Some(delivery) if delivery == v5::SessionPromptRequestPayloadDelivery::Queue as i32 => {
            "queue"
        }
        _ => "steer",
    };
    let event_id =
        ids::event_id().map_err(|_| Failure::Unavailable("event ID generation failed".into()))?;
    let id = match payload.id {
        Some(id) => session_message::Id::decode(&JsonValue::String(convert::domain(&id)?))
            .map_err(|_| Failure::Invalid("invalid input ID".into()))?,
        None => session_message::Id::from_event(&event_id),
    };
    // A reused input ID returns the admitted record without resolving its attachments again.
    let sessions = core.sessions.clone();
    let lookup_session = session_id.clone();
    let lookup_id = id.clone();
    let admitted_before = ycoding_core::exec::spawn_blocking(move || {
        sessions.admission(&lookup_session, &lookup_id, "user")
    })
    .await
    .map_err(|_| Failure::Unavailable("Session store unavailable".into()))?
    .map_err(|error| store_failure(error, &session_id))?
    .is_some();
    let inline_text = convert::domain(&payload.text)?;
    let text = if let Some(upload) = &payload.text_upload {
        if !admitted_before && inline_text.code_units().next().is_some() {
            return Err(Failure::Invalid(
                "Text and textUpload cannot both be supplied".into(),
            ));
        }
        if admitted_before {
            inline_text
        } else {
            let uri = convert::domain(upload)?
                .to_utf8()
                .map_err(|_| Failure::Invalid("Invalid text upload".into()))?;
            let bytes = invocation.environment.uploads.resolve(
                &invocation.connection_id,
                &convert::readable(session_id.as_lossless()),
                &uri,
            )?;
            String::from_utf8(bytes)
                .map_err(|_| Failure::Invalid("Text upload must be UTF-8".into()))?
                .into()
        }
    } else {
        inline_text
    };
    let (files, paths, _admission_lease) = match payload.files {
        Some(files) if !admitted_before && !files.items.is_empty() => {
            let materialized =
                crate::prompt_attachments::materialize(&invocation, &session_id, &files.items)
                    .await?;
            (
                Some(materialized.files),
                materialized.paths,
                Some(materialized.admission_lease),
            )
        }
        files => (files.map(|_| Vec::new()), Vec::new(), None),
    };
    let data = session_pending::UserData {
        text,
        files,
        agents: payload
            .agents
            .map(|agents| {
                agents
                    .items
                    .iter()
                    .map(convert::agent_domain)
                    .collect::<Result<Vec<prompt::AgentAttachment>, _>>()
            })
            .transpose()?,
        metadata: payload
            .metadata
            .map(|metadata| convert::metadata_domain(&metadata.entries))
            .transpose()?,
    };
    let request = pending::Request {
        id,
        session_id,
        input: session_pending::Message::User(session_pending::UserMessage {
            data,
            delivery: session_delivery::Delivery::decode(&JsonValue::String(delivery.into()))
                .map_err(|_| Failure::Invalid("invalid delivery".into()))?,
        }),
        event_id,
        created: ids::now_millis(),
    };
    let admitted = match external {
        Some(external) => {
            core.execution
                .prompt_native(request, payload.resume, external.admission(), paths)
                .await
        }
        None => {
            core.execution
                .prompt_with_paths(request, payload.resume, paths)
                .await
        }
    }
    .map_err(prompt_failure)?;
    Ok(v5::SessionPromptResult {
        data: message::admission_receipt(&admitted)
            .map_err(|_| Failure::Unavailable("admitted input is not representable".into()))?,
    })
}

const SNAPSHOT_WINDOW: u64 = 100;
const MESSAGE_SLICE: u64 = 48 * 1024;

fn snapshot_position(query: &v5::SessionSnapshotQuery) -> Result<Position, Failure> {
    let cursor = |cursor: &v5::LosslessString| {
        convert::domain(cursor)?
            .to_utf8()
            .map_err(|_| Failure::InvalidCursor("invalid Session history cursor".into()))
    };
    match (
        &query.before,
        &query.after,
        &query.around,
        query.oldest.unwrap_or(false),
    ) {
        (None, None, None, false) => Ok(Position::Newest),
        (None, None, None, true) => Ok(Position::Oldest),
        (Some(before), None, None, false) => cursor(before).map(Position::Before),
        (None, Some(after), None, false) => cursor(after).map(Position::After),
        (None, None, Some(message), false) => session_message::Id::new(convert::domain(message)?)
            .map(Position::Around)
            .map_err(|_| Failure::InvalidCursor("invalid Session message".into())),
        _ => Err(Failure::InvalidCursor(
            "A snapshot reads one place in the history".into(),
        )),
    }
}

fn search_needle(
    text: &v5::LosslessString,
) -> Result<ycoding_core::session::readable::Needle, Failure> {
    let text = convert::domain(text)?
        .to_utf8()
        .map_err(|_| Failure::Invalid("invalid search text".into()))?;
    ycoding_core::session::readable::Needle::new(&text)
        .ok_or_else(|| Failure::Invalid("the search text is empty".into()))
}

/// Version 0.4.6 never sends these fields and refuses an answer with a field it doesn't know.
fn reads_places(query: &v5::SessionSnapshotQuery) -> bool {
    query.after.is_some()
        || query.around.is_some()
        || query.oldest.is_some()
        || query.search.is_some()
        || query.max_bytes.is_some()
        || query.max_row_bytes.is_some()
}

async fn session_snapshot(
    invocation: Invocation,
    request: v5::SessionSnapshotRequest,
) -> Result<crate::dispatch::Encoded<v5::SessionSnapshotResult>, Failure> {
    let core = invocation.core()?.clone();
    let id = invocation.session(&request.params.session_id)?;
    let position = snapshot_position(&request.query)?;
    let places = reads_places(&request.query);
    if (position != Position::Newest || request.query.search.is_some())
        && request.query.limit.is_none()
    {
        return Err(Failure::InvalidCursor(
            "A snapshot cursor requires a window limit".into(),
        ));
    }
    let search = request
        .query
        .search
        .as_ref()
        .map(|text| {
            convert::domain(text)?
                .to_utf8()
                .map_err(|_| Failure::Invalid("invalid search text".into()))
        })
        .transpose()?;
    let newest = position == Position::Newest && search.is_none();
    let source_epoch = invocation
        .environment
        .services
        .identity
        .source_epoch
        .clone();
    let limit = request.query.limit.unwrap_or(SNAPSHOT_WINDOW) as usize;
    let known_head = request
        .query
        .known_head
        .as_ref()
        .map(convert::domain)
        .transpose()?;
    let outlined = request.query.outline.unwrap_or(false);
    let bodies = !outlined || request.query.bodies.unwrap_or(true);
    let segment_request = request.query.transcript.filter(|_| !outlined);
    let bounds =
        crate::transcript::Bounds::new(request.query.max_bytes, request.query.max_row_bytes);
    let replies = core.events.replies(&id);
    let head_request = known_head
        .as_ref()
        .filter(|_| bodies && segment_request.is_none() && replies.is_empty())
        .map(|known| SnapshotHeadRequest {
            known,
            source_epoch: &source_epoch,
            bounds: (bounds.page, bounds.row),
        });
    let cohort = operations::TranscriptSnapshotCohort::new(invocation.remote, !newest);
    let started = std::time::Instant::now();
    let snapshot = match &search {
        Some(text) => core
            .sessions
            .search_snapshot_async(&id, limit, text, position, &core.generation)
            .await
            .map(|(snapshot, found)| (snapshot, None, found)),
        None => core
            .sessions
            .snapshot_conditional_async(&id, limit, position, &core.generation, head_request)
            .await
            .map(|(snapshot, head)| (snapshot, head, None)),
    };
    cohort.record(
        Metric::TranscriptSnapshotReadMicros,
        started.elapsed().as_micros().try_into().unwrap_or(u64::MAX),
        if snapshot.is_ok() {
            Outcome::Ok
        } else {
            Outcome::Failed
        },
    );
    let (mut snapshot, head, found) = snapshot.map_err(|error| store_failure(error, &id))?;
    crate::transcript::add_replies(&mut snapshot, &replies);
    let needle = search
        .as_deref()
        .and_then(ycoding_core::session::readable::Needle::new);
    let result = ycoding_core::exec::spawn_read_blocking(move || {
        let started = std::time::Instant::now();
        let after = |snapshot: &SessionSnapshot| {
            snapshot
                .after
                .as_deref()
                .filter(|_| places)
                .map(convert::text)
        };
        let result = (|| {
            let prediction = if newest {
                core.locations
                    .cached_prediction(&snapshot.session)
                    .map(|current| v5::SessionProjectionPrediction {
                        source_message_id: convert::wire(current.source_message_id.as_lossless()),
                        text: convert::wire(&current.text),
                    })
            } else {
                None
            };
            let mut result = v5::SessionSnapshotResult {
                data: v5::SessionProjection {
                    source_epoch: convert::text(&source_epoch),
                    session: convert::session_info(&snapshot.session)
                        .map_err(unrepresentable_info)?,
                    messages: v5::SessionProjectionMessages { items: Vec::new() },
                    watermark: v5::EventLogSynced {
                        r#type: 1,
                        aggregate_id: convert::wire(id.as_lossless()),
                        seq: snapshot.watermark.map(|watermark| watermark as u64),
                    },
                    generation_speed: snapshot
                        .generation_speed
                        .as_ref()
                        .map(convert::generation_speed)
                        .transpose()
                        .map_err(unrepresentable_info)?,
                    before: snapshot.before.as_deref().map(convert::text),
                    after: after(&snapshot),
                    prediction,
                    head_token: head.as_ref().map(|head| convert::text(&head.token)),
                    head_unchanged: head.as_ref().filter(|head| head.unchanged).map(|_| true),
                    transcript: None,
                    found: found
                        .as_ref()
                        .map(|message| convert::wire(message.as_lossless())),
                    oversized: Vec::new(),
                    matches: Vec::new(),
                    outline: Vec::new(),
                },
            };
            let outline = |snapshot: &SessionSnapshot, cuts: &[bool]| -> Vec<_> {
                snapshot
                    .messages
                    .iter()
                    .zip(&snapshot.revisions)
                    .zip(cuts)
                    .filter(|_| outlined)
                    .map(|((message, revision), shortened)| v5::SnapshotOutlineRow {
                        message_id: convert::wire(message.id().as_lossless()),
                        revision: revision.clone(),
                        shortened: *shortened,
                    })
                    .collect()
            };
            let matching = |snapshot: &SessionSnapshot| -> Vec<_> {
                needle.as_ref().map_or_else(Vec::new, |needle| {
                    snapshot
                        .messages
                        .iter()
                        .filter(|message| needle.find(message, 0).is_some())
                        .map(|message| convert::wire(message.id().as_lossless()))
                        .collect()
                })
            };
            result.data.matches = matching(&snapshot);
            if !bodies {
                result.data.outline = outline(&snapshot, &vec![false; snapshot.messages.len()]);
                return crate::dispatch::Encoded::validate(&result).map_err(|_| {
                    Failure::Unavailable("Session snapshot is not representable on the wire".into())
                });
            }
            let mut cuts = Vec::new();
            if let Some(known) = segment_request.as_ref()
                && snapshot.revisions.len() == snapshot.messages.len()
            {
                let conditional = crate::transcript::Conditional::new(known, &source_epoch);
                loop {
                    let page = conditional.page(&snapshot, bounds);
                    match page.and_then(|(page, oversized)| {
                        result.data.transcript = Some(page);
                        result.data.oversized = if places { oversized } else { Vec::new() };
                        crate::dispatch::Encoded::validate(&result)
                    }) {
                        Ok(encoded) => {
                            operations::record(
                                Metric::TranscriptSegmentNoPayload,
                                u64::from(
                                    result
                                        .data
                                        .transcript
                                        .as_ref()
                                        .is_some_and(|page| page.segments.is_empty()),
                                ),
                                Outcome::Ok,
                            );
                            return Ok(encoded);
                        }
                        Err("byte limit" | "field count limit" | "count constraint")
                            if snapshot.messages.len() > 1 =>
                        {
                            snapshot.shrink(snapshot.messages.len() / 2);
                            result.data.matches = matching(&snapshot);
                            result.data.before = snapshot.before.as_deref().map(convert::text);
                            result.data.after = after(&snapshot);
                        }
                        Err(_) => {
                            result.data.transcript = None;
                            result.data.oversized.clear();
                            break;
                        }
                    }
                }
            }
            loop {
                let mut bytes = 0;
                for original in &snapshot.messages {
                    let (row, cut) = large::row(original, bounds.row).map_err(unrepresentable)?;
                    bytes += encoded_bytes(std::slice::from_ref(&row));
                    if bytes > bounds.page && snapshot.messages.len() > 1 {
                        break;
                    }
                    result.data.messages.items.push(row);
                    cuts.push(cut);
                    if cut {
                        result.data.head_token = None;
                    }
                    if cut && places && large::readable(original) {
                        result
                            .data
                            .oversized
                            .push(convert::wire(original.id().as_lossless()));
                    }
                }
                if result.data.messages.items.len() == snapshot.messages.len() {
                    break;
                }
                snapshot.shrink(snapshot.messages.len() / 2);
                result.data.matches = matching(&snapshot);
                result.data.messages.items.clear();
                cuts.clear();
                result.data.oversized.clear();
                result.data.head_token = None;
                result.data.before = snapshot.before.as_deref().map(convert::text);
                result.data.after = after(&snapshot);
            }
            loop {
                result.data.outline = outline(&snapshot, &cuts);
                match crate::dispatch::Encoded::validate(&result) {
                    Ok(encoded) => return Ok(encoded),
                    Err("byte limit" | "field count limit") if snapshot.messages.len() > 1 => {
                        result.data.head_token = None;
                        let kept = snapshot.shrink(snapshot.messages.len() / 2);
                        result.data.messages.items.truncate(kept.end);
                        result.data.messages.items.drain(..kept.start);
                        cuts.truncate(kept.end);
                        cuts.drain(..kept.start);
                        let held = snapshot
                            .messages
                            .iter()
                            .map(|message| convert::wire(message.id().as_lossless()))
                            .collect::<Vec<_>>();
                        result.data.oversized.retain(|id| held.contains(id));
                        result.data.matches.retain(|id| held.contains(id));
                        result.data.before = snapshot.before.as_deref().map(convert::text);
                        result.data.after = after(&snapshot);
                    }
                    Err("byte limit" | "field count limit") => {
                        let Some(original) = snapshot.messages.first() else {
                            return Err(Failure::Unavailable(
                                "Session snapshot exceeds the typed message bound".into(),
                            ));
                        };
                        if result.data.messages.items.len() != 1 {
                            return Err(Failure::Unavailable(
                                "Session snapshot exceeds the typed message bound".into(),
                            ));
                        }
                        result.data.head_token = None;
                        result.data.messages.items.clear();
                        if crate::dispatch::Encoded::validate(&result).is_err() {
                            return Err(Failure::Unavailable(
                                "Session snapshot is not representable on the wire".into(),
                            ));
                        }
                        result
                            .data
                            .messages
                            .items
                            .push(large::shortened(original, bounds.row).map_err(unrepresentable)?);
                        result.data.outline = outline(&snapshot, &[true]);
                        result.data.oversized = (places && large::readable(original))
                            .then(|| convert::wire(original.id().as_lossless()))
                            .into_iter()
                            .collect();
                        return match crate::dispatch::Encoded::validate(&result) {
                            Ok(encoded) => Ok(encoded),
                            Err(_) => Err(Failure::Unavailable(
                                "Session snapshot is not representable on the wire".into(),
                            )),
                        };
                    }
                    Err(_) => {
                        return Err(Failure::Unavailable(
                            "Session snapshot is not representable on the wire".into(),
                        ));
                    }
                }
            }
        })();
        cohort.record(
            Metric::TranscriptSnapshotSerializeMicros,
            started.elapsed().as_micros().try_into().unwrap_or(u64::MAX),
            if result.is_ok() {
                Outcome::Ok
            } else {
                Outcome::Failed
            },
        );
        result
    })
    .await
    .map_err(|_| Failure::Unavailable("Session snapshot worker failed".into()))?;
    if let Ok(snapshot) = &result {
        cohort.record(
            Metric::TranscriptSnapshotBytes,
            snapshot.byte_len().try_into().unwrap_or(u64::MAX),
            Outcome::Ok,
        );
    }
    result
}

fn encoded_bytes(items: &[v5::SessionMessageInfo]) -> u64 {
    use prost::Message as _;
    items.iter().map(|item| item.encoded_len() as u64).sum()
}

async fn session_messages(
    invocation: Invocation,
    request: v5::SessionMessagesRequest,
) -> Result<crate::dispatch::Encoded<v5::SessionMessagesResult>, Failure> {
    use prost::Message as _;
    let core = invocation.core()?;
    let id = invocation.session(&request.params.session_id)?;
    let sessions = core.sessions.clone();
    let cohort = operations::TranscriptExportCohort::new(invocation.remote);
    ycoding_core::exec::spawn_read_blocking(move || {
        let started = std::time::Instant::now();
        let mut serialization = std::time::Duration::ZERO;
        let mut serialized = false;
        let result = (|| {
            let mut items = Vec::new();
            let mut size = 0;
            sessions
                .visit_transcript(&id, |info| {
                    let item_started = std::time::Instant::now();
                    serialized = true;
                    let item = message::message(info).map_err(|error| Error::Domain {
                        kind: "transcript_wire",
                        message: error.0,
                    });
                    if let Ok(item) = &item {
                        size += prost::encoding::message::encoded_len(1, item);
                    }
                    serialization += item_started.elapsed();
                    let item = item?;
                    if size > ycoding_protocol::limits::BULK_MESSAGE_BYTES as usize {
                        return Err(Error::Domain {
                            kind: "transcript_wire",
                            message: "result exceeds the typed message bound",
                        });
                    }
                    items.push(item);
                    Ok(())
                })
                .map_err(|error| match error {
                    Error::Domain {
                        kind: "transcript_wire",
                        message,
                    } => Failure::Unavailable(message.into()),
                    error => store_failure(error, &id),
                })?;
            let result = v5::SessionMessagesResult {
                data: v5::SessionMessagesResponse {
                    data: v5::SessionMessagesResponseData { items },
                },
            };
            let encoding_started = std::time::Instant::now();
            serialized = true;
            let encoded =
                if result.encoded_len() > ycoding_protocol::limits::BULK_MESSAGE_BYTES as usize {
                    Err(Failure::Unavailable(
                        "result exceeds the typed message bound".into(),
                    ))
                } else {
                    crate::dispatch::Encoded::validate(&result).map_err(|reason| {
                        Failure::Unavailable(
                            match reason {
                                "byte limit" | "field count limit" => {
                                    "result exceeds the typed message bound"
                                }
                                _ => "result is not representable on the wire",
                            }
                            .into(),
                        )
                    })
                };
            serialization += encoding_started.elapsed();
            encoded
        })();
        let outcome = if result.is_ok() {
            Outcome::Ok
        } else {
            Outcome::Failed
        };
        cohort.record(
            Metric::TranscriptExportWorkMicros,
            started.elapsed().as_micros().try_into().unwrap_or(u64::MAX),
            outcome,
        );
        if serialized {
            cohort.record(
                Metric::TranscriptExportSerializeMicros,
                serialization.as_micros().try_into().unwrap_or(u64::MAX),
                outcome,
            );
        }
        if let Ok(encoded) = &result {
            cohort.record(
                Metric::TranscriptExportBytes,
                encoded.byte_len().try_into().unwrap_or(u64::MAX),
                Outcome::Ok,
            );
        }
        result
    })
    .await
    .map_err(|_| Failure::Unavailable("Session store unavailable".into()))?
}

async fn session_message(
    invocation: Invocation,
    request: v5::SessionMessageRequest,
) -> Result<v5::SessionMessageResult, Failure> {
    let core = invocation.core()?;
    let id = invocation.session(&request.params.session_id)?;
    let message_id = session_message::Id::decode(&JsonValue::String(convert::domain(
        &request.params.message_id,
    )?))
    .map_err(|_| Failure::Invalid("invalid message ID".into()))?;
    let query = request.query.unwrap_or_default();
    let needle = query.search.as_ref().map(search_needle).transpose()?;
    let sessions = core.sessions.clone();
    let (owner, lookup) = (id.clone(), message_id.clone());
    let read = move |row: ycoding_core::ycoding_store::session::Message, revision: String| {
        let offset = query.offset.unwrap_or(0);
        let length = query.limit.unwrap_or(MESSAGE_SLICE);
        if query.record.unwrap_or(false) {
            return Ok(large::named(&row).map_err(unrepresentable).map(|data| {
                v5::SessionMessageResult {
                    data,
                    slice: Some(large::record(&row, &revision, offset, length)),
                }
            }));
        }
        let info = row.into_info()?;
        let limit = query.max_bytes.unwrap_or(u64::MAX);
        Ok((|| {
            let data = if query.offset.is_none() && needle.is_none() {
                let (data, cut) = large::row(&info, limit).map_err(unrepresentable)?;
                if !cut {
                    return Ok(v5::SessionMessageResult { data, slice: None });
                }
                data
            } else {
                large::shortened(&info, limit).map_err(unrepresentable)?
            };
            Ok(v5::SessionMessageResult {
                data,
                slice: Some(large::part(
                    &info,
                    &revision,
                    offset,
                    length,
                    needle.as_ref(),
                )),
            })
        })())
    };
    ycoding_core::exec::spawn_read_blocking(move || sessions.read_message(&owner, &lookup, read))
        .await
        .map_err(|_| Failure::Unavailable("Session store unavailable".into()))?
        .map_err(|error| store_failure(error, &id))?
        .unwrap_or_else(|| {
            Err(Failure::MessageNotFound {
                session: name(&id),
                message: String::from_utf16_lossy(
                    &message_id.as_lossless().code_units().collect::<Vec<_>>(),
                ),
            })
        })
}

async fn session_delete_message(
    invocation: Invocation,
    request: v5::SessionDeleteMessageRequest,
) -> Result<v5::SessionDeleteMessageResult, Failure> {
    let core = invocation.core()?;
    let session = invocation.session(&request.params.session_id)?;
    let message: session_message::Id = convert::identifier(&request.params.message_id)?;
    core.sessions
        .delete_message(&session, &message, ids::now_millis())
        .await
        .map_err(|error| {
            use v5::MessageDeleteRefusedErrorReason as Reason;
            let (reason, diagnostic) = match error {
                Error::Domain {
                    kind: "message_not_found",
                    message,
                } => (None, message),
                Error::Domain {
                    kind: "message_read",
                    message,
                } => (Some(Reason::MessagedeleterefusederrorReasonRead), message),
                Error::Domain {
                    kind: "message_not_owned",
                    message,
                } => (
                    Some(Reason::MessagedeleterefusederrorReasonNotOwned),
                    message,
                ),
                error => return store_failure(error, &session),
            };
            Failure::MessageDelete {
                session: session.as_lossless().clone(),
                message: message.as_lossless().clone(),
                reason,
                diagnostic,
            }
        })?;
    Ok(v5::SessionDeleteMessageResult { data: v5::Empty {} })
}

async fn session_pending_list(
    invocation: Invocation,
    request: v5::SessionPendingListRequest,
) -> Result<v5::SessionPendingListResult, Failure> {
    let sessions = invocation.core()?.sessions.clone();
    let id = invocation.session(&request.params.session_id)?;
    let records = sessions
        .pending_list_shared(&id)
        .await
        .map_err(|error| store_failure(error, &id))?;
    Ok(v5::SessionPendingListResult {
        data: v5::SessionPendingListResultData {
            items: records
                .iter()
                .map(|row| message::pending(row, request.include_edit_revision.unwrap_or(false)))
                .collect::<Result<_, _>>()
                .map_err(unrepresentable)?,
        },
    })
}

fn pending_failure(error: Error, session: &session::Id, message: &session_message::Id) -> Failure {
    match error {
        Error::Domain {
            kind: "pending_input_not_found",
            ..
        } => Failure::PendingInputNotFound {
            session: session.as_lossless().clone(),
            message: message.as_lossless().clone(),
        },
        Error::Domain {
            kind: "pending_input_invalid",
            ..
        } => Failure::PendingInputInvalid(message.as_lossless().clone()),
        Error::Domain {
            kind: kind @ ("pending_edit_stale" | "pending_edit_invalid"),
            message,
        } => Failure::InvalidRequest {
            kind,
            message: message.into(),
        },
        error => store_failure(error, session),
    }
}

async fn session_pending_edit(
    invocation: Invocation,
    request: v5::SessionPendingEditRequest,
) -> Result<v5::SessionPendingEditResult, Failure> {
    let core = invocation.core()?;
    let session = invocation.session(&request.params.session_id)?;
    let message = convert::identifier(&request.params.message_id)?;
    let edit_revision = core
        .sessions
        .edit_pending(
            &session,
            &message,
            request.payload.expected_revision,
            convert::domain(&request.payload.text)?,
            ids::now_millis(),
        )
        .await
        .map_err(|error| pending_failure(error, &session, &message))?;
    Ok(v5::SessionPendingEditResult {
        data: v5::SessionPendingEditResultData { edit_revision },
    })
}

async fn control_pending(
    invocation: &Invocation,
    session_id: &v5::LosslessString,
    message_id: &v5::LosslessString,
    control: ycoding_core::session::pending::Control,
) -> Result<(), Failure> {
    let core = invocation.core()?;
    let session = invocation.session(session_id)?;
    let message = convert::identifier(message_id)?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|_| Failure::Unavailable("System clock predates the Unix epoch".into()))?
        .as_millis() as i64;
    let changed = core
        .sessions
        .control_pending(&session, &message, control, now)
        .await
        .map_err(|error| pending_failure(error, &session, &message))?;
    if changed && control == ycoding_core::session::pending::Control::Steer {
        core.execution
            .wake(&session)
            .map_err(|error| Failure::Unavailable(error.to_string()))?;
    }
    Ok(())
}
async fn session_pending_remove(
    invocation: Invocation,
    request: v5::SessionPendingRemoveRequest,
) -> Result<v5::SessionPendingRemoveResult, Failure> {
    control_pending(
        &invocation,
        &request.params.session_id,
        &request.params.message_id,
        ycoding_core::session::pending::Control::Remove,
    )
    .await?;
    Ok(v5::SessionPendingRemoveResult { data: v5::Empty {} })
}
async fn session_pending_steer(
    invocation: Invocation,
    request: v5::SessionPendingSteerRequest,
) -> Result<v5::SessionPendingSteerResult, Failure> {
    control_pending(
        &invocation,
        &request.params.session_id,
        &request.params.message_id,
        ycoding_core::session::pending::Control::Steer,
    )
    .await?;
    Ok(v5::SessionPendingSteerResult { data: v5::Empty {} })
}

async fn session_log(
    invocation: Invocation,
    request: v5::SessionLogRequest,
) -> Result<v5::SessionLogResult, Failure> {
    const MAX_SAFE: u64 = 9_007_199_254_740_991;
    let core = invocation.core()?;
    let id = invocation.session(&request.params.session_id)?;
    let after = request
        .query
        .after
        .map(|after| {
            (after <= MAX_SAFE)
                .then_some(after as i64)
                .ok_or_else(|| Failure::Invalid("invalid session log cursor".into()))
        })
        .transpose()?;
    let sessions = core.sessions.clone();
    let lookup = id.clone();
    ycoding_core::exec::spawn_read_blocking(move || sessions.log(&lookup, after, 1))
        .await
        .map_err(|_| Failure::Unavailable("Session store unavailable".into()))?
        .map_err(|error| store_failure(error, &id))?;
    Ok(v5::SessionLogResult {
        subscription_id: convert::text(&format!(
            "{}_{}",
            invocation.connection_id,
            ids::subscription_id()
        )),
    })
}

const RECALL_TYPES: &[&str] = &[
    "session.cue.detected.1",
    "session.recall.recorded.1",
    "session.recall.recorded.2",
];
const LIFECYCLE_TYPES: &[&str] = &[
    "session.lifecycle.recorded.1",
    "session.harness.evaluated.1",
    "session.harness.proposed.1",
    "session.harness.probed.1",
    "session.harness.composed.1",
    "session.harness.adopted.1",
    "session.harness.rolled-back.1",
    "session.harness.reflected.1",
];
const EXECUTION_TYPES: &[&str] = &[
    "session.execution.started.1",
    "session.execution.succeeded.1",
    "session.execution.failed.1",
    "session.execution.interrupted.1",
];

const LOG_PAGE_BYTES: usize = 8 * 1024 * 1024;
/// The wire fields of a log page's events; the page itself adds its data, watermark and cursor.
const LOG_PAGE_FIELDS: usize = ycoding_protocol::limits::TOTAL_FIELDS as usize - 3;

async fn session_log_read(
    invocation: Invocation,
    request: v5::SessionLogReadRequest,
) -> Result<v5::SessionLogReadResult, Failure> {
    use prost::Message as _;
    const MAX_SAFE: u64 = 9_007_199_254_740_991;
    let query = &request.query;
    let types = [
        (query.recall, RECALL_TYPES),
        (query.lifecycle, LIFECYCLE_TYPES),
        (query.execution, EXECUTION_TYPES),
    ]
    .into_iter()
    .filter(|(selected, _)| *selected == Some(true))
    .flat_map(|(_, types)| types.iter().copied())
    .collect::<Vec<_>>();
    let after = query
        .after
        .map(|after| {
            (after <= MAX_SAFE)
                .then_some(after as i64)
                .ok_or_else(|| Failure::Invalid("invalid session log cursor".into()))
        })
        .transpose()?;
    let limit = match query.limit {
        None => ycoding_core::session::log::MAX_PAGE,
        Some(limit) if (1..=ycoding_core::session::log::MAX_PAGE as u64).contains(&limit) => {
            limit as usize
        }
        Some(_) => return Err(Failure::Invalid("invalid session log window".into())),
    };
    let core = invocation.core()?;
    let id = invocation.session(&request.params.session_id)?;
    let source_epoch = ycoding_core::ycoding_schema::LosslessString::from(
        invocation
            .environment
            .services
            .identity
            .source_epoch
            .as_str(),
    );
    let sessions = core.sessions.clone();
    let data = ycoding_core::exec::spawn_read_blocking(move || {
        let mut items = Vec::new();
        let mut bytes = 0;
        let mut fields = 0;
        let mut cursor = after;
        let mut delivered = None;
        let mut taken = 0;
        let (watermark, next) = loop {
            let (events, watermark, more) = if types.is_empty() {
                sessions
                    .log(&id, cursor, 1)
                    .map(|page| (page.events, page.watermark, true))
            } else {
                sessions
                    .log_selected(&id, &types, cursor, 1)
                    .map(|page| (page.events, page.watermark, page.next.is_some()))
            }
            .map_err(|error| store_failure(error, &id))?;
            let Some(entry) = events.first() else {
                break (watermark, None);
            };
            let versioned = format!(
                "{}.{}",
                entry.event.0.event_type.as_str().unwrap_or(""),
                entry.version
            );
            if !crate::log::excluded(&versioned) {
                let item = crate::log::record(entry, &id, &source_epoch)
                    .map_err(unrepresentable)?
                    .item;
                let size = prost::encoding::message::encoded_len(1, &item);
                let count = 1 + ycoding_protocol::field_count(
                    &<v5::SessionLogItem as prost::Name>::full_name(),
                    &item.encode_to_vec(),
                )
                .unwrap_or(LOG_PAGE_FIELDS);
                if !items.is_empty()
                    && (bytes + size > LOG_PAGE_BYTES || fields + count > LOG_PAGE_FIELDS)
                {
                    break (watermark, delivered);
                }
                bytes += size;
                fields += count;
                items.push(item);
                delivered = Some(entry.seq);
            }
            taken += 1;
            if !more || taken == limit {
                break (watermark, more.then_some(entry.seq));
            }
            cursor = Some(entry.seq);
        };
        Ok::<_, Failure>(v5::SessionLogReadResultData {
            items,
            watermark: watermark.map(|watermark| watermark as u64),
            next: next.map(|next| next as u64),
        })
    })
    .await
    .map_err(|_| Failure::Unavailable("Session store unavailable".into()))??;
    Ok(v5::SessionLogReadResult { data })
}

async fn event_unsubscribe(
    invocation: Invocation,
    request: v5::EventUnsubscribeRequest,
) -> Result<v5::EventUnsubscribeResult, Failure> {
    if request.subscription_id.is_empty() {
        return Err(Failure::Invalid("invalid subscription".into()));
    }
    if !invocation
        .environment
        .subscriptions
        .end(&invocation.connection_id, &request.subscription_id)
    {
        return Err(Failure::Invalid("unknown subscription".into()));
    }
    Ok(v5::EventUnsubscribeResult { data: v5::Empty {} })
}

async fn session_interrupt(
    invocation: Invocation,
    request: v5::SessionInterruptRequest,
) -> Result<v5::SessionInterruptResult, Failure> {
    let core = invocation.core()?;
    let id = invocation.session(&request.params.session_id)?;
    let failure = |error| match error {
        run_coordinator::Error::Runner(error) if error.r#type.as_str() == Some("not_found") => {
            Failure::SessionNotFound(name(&id))
        }
        run_coordinator::Error::TurnConflict(message) => Failure::Invalid(message.into()),
        _ => Failure::Unavailable("Session interruption unavailable".into()),
    };
    if let Some(expected) = &request.params.expected_execution_id {
        if request.params.signal_only != Some(true) || invocation.older_peer {
            return Err(Failure::Invalid(
                "A verified stop requires a matching client and signalOnly".into(),
            ));
        }
        let stale = || Failure::Invalid("The selected execution has changed".into());
        let expected = convert::domain(expected)?;
        let epoch = &invocation.environment.services.identity.source_epoch;
        let coordinator = core.execution.coordinator();
        let generation = coordinator
            .interruptible_generation(&id)
            .ok_or_else(stale)?;
        if expected.as_str() != Some(ids::execution_id(epoch, &id, generation).as_str()) {
            return Err(stale());
        }
        let _transition = coordinator.transition(&id).await.map_err(failure)?;
        core.execution
            .signal_execution(&id, generation)
            .map_err(failure)?;
        core.coordination
            .pause_master_async(&id)
            .await
            .map_err(|_| {
                Failure::Unavailable(
                    "Stop signalled, but the Project pause was not confirmed".into(),
                )
            })?;
        return Ok(v5::SessionInterruptResult { data: v5::Empty {} });
    }
    core.coordination
        .pause_master_async(&id)
        .await
        .map_err(|_| Failure::Unavailable("Project pause unavailable".into()))?;
    if request.params.signal_only == Some(true) {
        core.execution.request_interrupt(&id)
    } else {
        core.execution.interrupt(&id).await
    }
    .map_err(failure)?;
    Ok(v5::SessionInterruptResult { data: v5::Empty {} })
}

async fn session_remove(
    invocation: Invocation,
    request: v5::SessionRemoveRequest,
) -> Result<v5::SessionRemoveResult, Failure> {
    let core = invocation.core()?;
    let id = invocation.session(&request.params.session_id)?;
    use ycoding_core::session::removal::Removal;
    let command = request
        .params
        .command_id
        .as_ref()
        .map(convert::domain)
        .transpose()?;
    let Some(intent) = core
        .sessions
        .begin_removal(&id, command.as_ref())
        .await
        .map_err(|error| store_failure(error, &id))?
    else {
        return Ok(v5::SessionRemoveResult { data: v5::Empty {} });
    };
    let mut initial = true;
    loop {
        let mut family =
            removal_family(core.locations.client(), &core.sessions, &id, initial).await?;
        family.sort_unstable();
        let reservations = family
            .iter()
            .map(|member| core.execution.coordinator().reserve_transition(member))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| Failure::Unavailable("Session removal transition unavailable".into()))?;
        for member in &family {
            let _ = core.execution.request_interrupt(member);
        }
        for member in &family {
            let _ = core.coordination.pause_master_async(member).await;
        }
        let mut guards = Vec::with_capacity(reservations.len());
        for reservation in reservations {
            guards.push(reservation.await);
        }
        let covered = family
            .iter()
            .map(|member| member.as_lossless().clone())
            .collect();
        match intent
            .commit(Some(covered))
            .await
            .map_err(|error| store_failure(error, &id))?
        {
            Removal::Missing => return Err(Failure::SessionNotFound(name(&id))),
            Removal::Replayed => break,
            Removal::Changed => {
                initial = false;
            }
            Removal::Committed(members) => {
                for member in &members {
                    core.execution.revoke_removed(member);
                }
                break;
            }
        }
    }
    Ok(v5::SessionRemoveResult { data: v5::Empty {} })
}

pub(crate) async fn removal_family(
    client: &ycoding_core::ycoding_store::Client,
    sessions: &ycoding_core::session::store::Service,
    root: &session::Id,
    initial: bool,
) -> Result<Vec<session::Id>, Failure> {
    let client = client.clone();
    let root = root.clone();
    let index = initial.then(|| sessions.index_snapshot()).transpose();
    ycoding_core::exec::spawn_blocking(move || {
        match index {
            Ok(Some(index)) => {
                let mut family = vec![root.clone()];
                let mut seen = std::collections::BTreeSet::from([root]);
                let mut next = 0;
                while next < family.len() {
                    for child in index.children_of(family[next].as_lossless()) {
                        if seen.insert(child.info.id.clone()) {
                            family.push(child.info.id.clone());
                        }
                    }
                    next += 1;
                }
                return Ok(family);
            }
            Err(error) if !ycoding_core::session::index::is_recovering(&error) => {
                return Err(store_failure(error, &root));
            }
            _ => {}
        }
        let snapshot = client
            .control_snapshot()
            .map_err(|error| store_failure(error, &root))?;
        ycoding_core::session::removal::family_in_snapshot(&snapshot, root.as_lossless())
            .map_err(|error| store_failure(error, &root))?
            .into_iter()
            .rev()
            .map(|member| {
                session::Id::new(member)
                    .map_err(|_| Failure::Unavailable("Invalid descendant Session".into()))
            })
            .collect()
    })
    .await
    .map_err(|_| Failure::Unavailable("Session family read failed".into()))?
}

fn unrepresentable(error: message::Unrepresentable) -> Failure {
    Failure::Unavailable(format!(
        "stored message is not representable on the wire: {}",
        error.0
    ))
}

fn unrepresentable_info(_: DecodeError) -> Failure {
    Failure::Unavailable("stored Session is not representable on the wire".into())
}

fn name(id: &session::Id) -> String {
    String::from_utf16_lossy(&units(id))
}

pub(crate) fn store_failure(error: Error, id: &session::Id) -> Failure {
    match error {
        Error::Domain {
            kind: "not_found" | "aggregate_deleted",
            ..
        } => Failure::SessionNotFound(name(id)),
        Error::Domain {
            kind: "invalid_cursor",
            message,
        } => Failure::InvalidCursor(message.into()),
        Error::Domain {
            kind: "input_identity" | "fork_copying" | "revert_finishing",
            message,
        } => Failure::Conflict(message.into()),
        Error::QueueFull => Failure::Unavailable("Session store write queue is full".into()),
        Error::SnapshotLimit => {
            Failure::Unavailable("Session store read snapshot limit reached".into())
        }
        Error::StorageBudgetExceeded => {
            Failure::Unavailable("Session store storage budget exceeded".into())
        }
        Error::DiskFull => disk_full(Error::DiskFull.to_string()),
        Error::Closed => Failure::Unavailable("Session store is closed".into()),
        Error::WriterFenced => Failure::Unavailable("Session store writer is fenced".into()),
        Error::WriterPanicked => Failure::Unavailable("Session store writer panicked".into()),
        Error::Rejected(message) => {
            Failure::Unavailable(format!("Session store rejected operation: {message}"))
        }
        _ => Failure::Unavailable("Session store unavailable".into()),
    }
}

pub(crate) fn disk_full(message: String) -> Failure {
    Failure::InvalidRequest {
        kind: "disk-full",
        message,
    }
}

pub(crate) fn prompt_failure(error: run_coordinator::Error) -> Failure {
    match error {
        run_coordinator::Error::Runner(error)
            if error.r#type.as_str() == Some(run_coordinator::DISK_FULL) =>
        {
            disk_full(Error::DiskFull.to_string())
        }
        run_coordinator::Error::Store(store) => match store.as_ref() {
            Error::Domain {
                kind: "input_identity",
                message,
            } => Failure::Conflict((*message).into()),
            _ => Failure::Unavailable("Session store unavailable".into()),
        },
        _ => Failure::Unavailable("Session execution unavailable".into()),
    }
}

fn units(id: &session::Id) -> Vec<u16> {
    id.as_lossless().code_units().collect()
}

#[cfg(test)]
mod store_failure_tests {
    use super::*;

    #[test]
    fn a_deleted_or_missing_session_answers_session_not_found() {
        let id = session::Id::new("ses_gone").unwrap();
        for kind in ["not_found", "aggregate_deleted"] {
            let failure = store_failure(Error::Domain { kind, message: "x" }, &id);
            assert!(matches!(failure, Failure::SessionNotFound(ref found) if found == "ses_gone"));
        }
        let other = store_failure(
            Error::Domain {
                kind: "other",
                message: "x",
            },
            &id,
        );
        assert!(matches!(other, Failure::Unavailable(_)));
    }
}
