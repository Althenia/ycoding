use super::{
    Failure, Invocation, Target, bounded, convert, history_target, ids, optional, read,
    session_create, target_or_start, text, wire_summary,
};
use std::{
    path::Path,
    sync::{Arc, atomic::Ordering},
};
use ycoding_core::{
    exec,
    meeting::{
        participant::Coordinator,
        runtime::review::{Citation, Page, Query, Revision, current_work, revision},
        sources::{Minutes, Project, Recording},
    },
    session::{pending, prompt_cache::sha256},
    tools::{builtin::filesystem::Paths, context::policy::LeafPolicy},
    ycoding_schema::{location, session, session_delivery, session_message, session_pending},
};
use ycoding_protocol::v5;

fn missing() -> Failure {
    Failure::Invalid("Select a current meeting, revision and evidence".into())
}
fn conflict(message: String) -> Failure {
    Failure::Conflict(message)
}
fn required(value: &Option<v5::LosslessString>) -> Result<String, Failure> {
    optional(value)?
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(missing)
}
fn channel(value: Option<&str>, limit: usize) -> Option<v5::LosslessString> {
    value.filter(|v| !v.is_empty()).map(|v| bounded(v, limit))
}

pub(super) async fn review(
    invocation: Invocation,
    request: v5::MeetingReviewRequest,
) -> Result<v5::MeetingReview, Failure> {
    let query = Query {
        meeting: optional(&request.meeting_id)?,
        search: optional(&request.search)?.unwrap_or_default(),
        cursor: optional(&request.cursor)?,
        limit: request.limit.unwrap_or(40) as usize,
        segment: optional(&request.segment_id)?,
        finding: optional(&request.finding_id)?,
    };
    if !(1..=100).contains(&query.limit) {
        return Err(Failure::Invalid("Review limit must be 1–100".into()));
    }
    let Some((_, database, transient, location)) =
        history_target(&invocation, &request.query).await?
    else {
        return Ok(Default::default());
    };
    let result = database.review(query).await;
    if transient.is_some() {
        database
            .close()
            .await
            .map_err(|e| Failure::Unavailable(e.0))?;
    }
    let page = result.map_err(conflict)?;
    let core = invocation.core()?.clone();
    exec::spawn_blocking(move || wire_page(&core, &location, page))
        .await
        .map_err(|_| Failure::Unavailable("Meeting projection interrupted".into()))
}

fn wire_citation(source: Citation<'_>) -> v5::MeetingCitation {
    v5::MeetingCitation {
        id: text(source.id),
        path: text(source.path),
        revision: text(source.revision),
        first_line: source.first,
        last_line: source.last,
        excerpt: channel(source.excerpt, 4096),
        issue: channel(source.issue, 512),
    }
}

fn wire_page(
    core: &crate::services::Core,
    location: &location::Ref,
    page: Page,
) -> v5::MeetingReview {
    let meeting = page
        .cards
        .first()
        .map(|card| card.summary.meeting_id.clone());
    let cards = page
        .cards
        .into_iter()
        .map(|card| v5::MeetingCard {
            meeting: wire_summary(card.summary),
            source: text(&card.source),
            coverage: bounded(&card.coverage, 256),
            unresolved: card.unresolved,
            revision: text(&card.revision),
            issue: channel(card.issue.as_deref(), 512),
        })
        .collect();
    let moments = page
        .moments
        .into_iter()
        .map(|row| {
            let part = |key: &str, max| channel(row[key].as_str(), max);
            let list = |key: &str, limit| {
                row[key]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|v| channel(v.as_str(), limit))
                    .take(32)
                    .collect()
            };
            let time = |key: &str| row[key].as_f64().map(|t| t.round() as u64);
            v5::MeetingMoment {
                segment: v5::MeetingSegment {
                    id: text(row["id"].as_str().unwrap_or_default()),
                    text: bounded(row["text"].as_str().unwrap_or_default(), 16384),
                    source: part("source", 32),
                    start_ms: time("startMs"),
                    end_ms: time("endMs"),
                    original_text: part("originalText", 16384),
                    translated_text: part("translatedText", 16384),
                    target_language: part("targetLanguage", 64),
                    provider: part("provider", 32),
                    model: part("model", 256),
                },
                sequence: row["sequence"].as_u64().unwrap_or_default(),
                revision: row["revision"].as_u64().unwrap_or(1),
                finalised: row["state"] == "final",
                raw_text: part("rawText", 65536),
                speaker: part("speakerID", 128),
                source_id: part("sourceID", 128),
                evidence_id: part("evidenceID", 128),
                evidence_revision: row["evidenceRevision"].as_u64(),
                track: part("track", 80),
                precision: part("precision", 80),
                languages: list("languages", 64),
                frame_id: part("frameID", 128),
                flags: list("flags", 128),
            }
        })
        .collect();
    let conclusions = page.conclusions.into_iter().map(|row| {
        let citations = row["citations"].as_array().into_iter().flatten()
            .filter_map(Citation::read).take(12).map(wire_citation).collect();
        let mut conclusion = v5::MeetingConclusion {
            finding: v5::MeetingFinding {
                id: text(row["id"].as_str().unwrap_or_default()),
                text: bounded(row["summary"].as_str().unwrap_or_default(),4096),
                status: text(row["status"].as_str().unwrap_or_default()),
                segment_ids: row["sourceSegmentIds"].as_array().into_iter().flatten()
                    .filter_map(|v|v.as_str().map(text)).take(101).collect(),
            },
            kind: text(row["kind"].as_str().unwrap_or_default()),
            revision: text(&revision(&row)),
            stale_reason: (row["stale"] == true).then(|| text("Cited evidence was corrected. Review the original and analyze the new revision.")),
            citations,
            acceptance: channel(row["acceptance"].as_str(),2048),
            ..Default::default()
        };
        if let (Some(meeting), Some(finding), Some(link)) = (meeting.as_deref(),row["id"].as_str(),row["workSessionID"].as_str()) {
            conclusion.work_state=Some(text("unavailable"));
            if let Ok(sid) = session::Id::new(link) {
                let input = current_work(&row).map(|session| work_input(meeting, finding, session)).transpose();
                if let Ok(input) = input {
                    linked_work(core,location,&sid,input.as_ref(),&mut conclusion);
                }
            }
        }
        conclusion
    }).collect();
    let directory = location
        .directory
        .as_lossless()
        .as_str()
        .unwrap_or_default();
    v5::MeetingReview {
        cards,
        moments,
        conclusions,
        summary: channel(page.summary.as_deref(), 6000),
        cursor: page.cursor.as_deref().map(text),
        analysis_session: page.analysis.as_deref().map(text),
        project: channel(
            Path::new(directory).file_name().and_then(|v| v.to_str()),
            256,
        ),
        state: channel(page.state.as_deref(), 32),
        issue: channel(page.issue.as_deref(), 512),
        sources: page
            .sources
            .iter()
            .filter_map(Citation::read)
            .take(12)
            .map(wire_citation)
            .collect(),
    }
}

fn work_input(meeting: &str, finding: &str, session: &str) -> Result<session_message::Id, Failure> {
    let key = sha256(&super::length_prefixed(&[
        "meeting.work",
        meeting,
        finding,
        session,
    ]));
    session_message::Id::new(format!("msg_{key}")).map_err(|_| missing())
}

fn linked_work(
    core: &crate::services::Core,
    location: &location::Ref,
    sid: &session::Id,
    input: Option<&session_message::Id>,
    row: &mut v5::MeetingConclusion,
) {
    let Ok(Some(result)) = ycoding_core::meeting::work::read(
        &core.sessions,
        location,
        sid,
        input,
        core.execution.is_active(sid),
    ) else {
        return;
    };
    row.work_session = Some(convert::wire(sid.as_lossless()));
    row.work_state = Some(text(result.state));
    row.diff = channel(Some(&result.diff), 1024);
    row.verification = channel(Some(&result.verification), 1024);
}

fn changed(id: &str, state: &str) -> v5::MeetingChange {
    v5::MeetingChange {
        meeting_id: text(id),
        state: text(state),
        ..Default::default()
    }
}

pub(super) async fn revise(
    invocation: Invocation,
    request: v5::MeetingReviseRequest,
) -> Result<v5::MeetingChange, Failure> {
    let action = read(&request.action)?;
    let nonce = read(&request.request_id)?;
    let target = target_or_start(&invocation, &request.query).await?;
    let runtime = target.coordinator.runtime();
    let db = runtime.database();
    if request.preview.is_some() && !matches!(action.as_str(), "frame" | "clip") {
        return Err(Failure::Invalid(
            "Select a single frame or clip to preview".into(),
        ));
    }
    if action == "passive-start" && invocation.remote {
        return Err(Failure::Forbidden(
            "Start passive capture on the runtime computer in Desktop or the terminal.".into(),
        ));
    }
    let id = if matches!(action.as_str(), "import" | "passive-start") {
        if request.meeting_id.is_some() {
            return Err(missing());
        }
        String::new()
    } else {
        required(&request.meeting_id)?
    };
    match action.as_str() {
        "confirm" | "reject-finding" | "correct" | "delete" => {
            runtime
                .revise_review(
                    &id,
                    &required(&request.revision)?,
                    &action,
                    Revision {
                        segment: optional(&request.segment_id)?,
                        finding: optional(&request.finding_id)?,
                        text: optional(&request.text)?,
                        confirmed: request.confirmed == Some(true),
                    },
                )
                .await
                .map_err(conflict)?;
            return Ok(changed(&id, &action));
        }
        "draft" | "implement" => {
            return handoff(invocation, target, request, &id, action == "implement").await;
        }
        "cancel" => {
            let row = db.retained(&id).await.map_err(conflict)?;
            let sid = session::Id::new(row["sessionID"].as_str().ok_or_else(missing)?)
                .map_err(|_| missing())?;
            let core = invocation.core()?;
            if !core
                .sessions
                .get_cached(&sid)
                .ok()
                .flatten()
                .is_some_and(|entry| {
                    entry.info.location == target.location
                        && entry.info.agent.as_ref().and_then(|v| v.as_str())
                            == Some("meeting-intelligence")
                })
            {
                return Err(missing());
            }
            core.execution
                .request_interrupt(&sid)
                .map_err(|_| Failure::Unavailable("Analysis cancellation unavailable".into()))?;
            return Ok(changed(&id, "interrupted"));
        }
        "analyze" if request.paths.is_empty() => {
            runtime
                .analyze_project(
                    &id,
                    &required(&request.revision)?,
                    optional(&request.text)?,
                    None,
                    Vec::new(),
                )
                .await
                .map_err(conflict)?;
            return Ok(changed(&id, "reviewed"));
        }
        "import" | "passive-start" | "passive-stop" | "frame" | "clip" | "analyze" => (),
        _ => return Err(Failure::Invalid("Unknown engineering review action".into())),
    }
    let services = invocation
        .location_async(request.query.location.as_ref())
        .await?;
    let composed = services.production.as_ref().ok_or_else(missing)?;
    let core = invocation.core()?;
    let sid: session::Id = convert::identifier(
        request
            .session_id
            .as_ref()
            .ok_or_else(|| Failure::Invalid("Open a project Session first".into()))?,
    )?;
    let info = core
        .sessions
        .get_async(&sid)
        .await
        .map_err(|_| missing())?
        .ok_or_else(missing)?;
    if info.location != target.location
        || info.project_id != services.info.project.id
        || info.parent_id.is_some()
        || info.scope != session::Scope::Bound
        || info.time.archived.is_some()
        || info.revert.is_some()
        || info.agent.as_ref().and_then(|v| v.as_str()) == Some("meeting-intelligence")
    {
        return Err(Failure::Forbidden(
            "Open a root Session in this project".into(),
        ));
    }
    if invocation.remote {
        crate::remote_derived::target::verify_async(core, &sid).await?;
    }
    let current = || {
        !invocation.cancelled.load(Ordering::Acquire)
            && !core.execution.is_active(&sid)
            && core
                .sessions
                .get_cached(&sid)
                .ok()
                .flatten()
                .is_some_and(|entry| {
                    entry.removed.is_none()
                        && !entry.archived
                        && entry.info.location == info.location
                        && entry.info.revert.is_none()
                        && entry.info.agent == info.agent
                        && entry.info.permission_ceiling == info.permission_ceiling
                })
            && core
                .locations
                .loaded_location(
                    info.location.directory.as_lossless(),
                    info.location.workspace_id.as_ref().map(|v| v.as_lossless()),
                )
                .ok()
                .and_then(|l| l.production.as_ref().map(|p| p.generation))
                == Some(composed.generation)
    };
    if !current() {
        return Err(Failure::Conflict(
            "Finish current Session work before reading project sources".into(),
        ));
    }
    let project = Project {
        session: &info,
        runner: &composed.runner,
        current: &current,
        policy: LeafPolicy {
            permissions: services.permissions.clone(),
            guardrails: services.guardrails.clone(),
        },
        paths: Arc::new(Paths {
            directory: convert::readable(info.location.directory.as_lossless()).into(),
            data: composed.configuration.roots().data.clone(),
            git: composed.platform.git.clone(),
        }),
    };
    if action == "analyze" {
        let sources = project
            .inspect(
                &request
                    .paths
                    .iter()
                    .map(read)
                    .collect::<Result<Vec<_>, _>>()?,
            )
            .await
            .map_err(conflict)?;
        if !current() {
            return Err(missing());
        }
        runtime
            .analyze_project(
                &id,
                &required(&request.revision)?,
                optional(&request.text)?,
                Some(sid),
                sources,
            )
            .await
            .map_err(conflict)?;
        return Ok(changed(&id, "reviewed"));
    }
    composed.native_mcp_ready().await?;
    let minutes = Minutes {
        project,
        coordinator: core.execution.coordinator(),
        config: &composed.configuration,
        registry: &composed.mcp,
    };
    if action == "passive-start" {
        if request.package.is_some()
            || request.path.is_some()
            || request.replay.is_some()
            || !request.paths.is_empty()
        {
            return Err(missing());
        }
        let source = Recording::Passive {
            provider: required(&request.provider)?,
            track: required(&request.track)?,
            device: required(&request.device)?,
            model: optional(&request.model)?,
        };
        let title = optional(&request.text)?.unwrap_or_else(|| "Passive capture".into());
        let started = target
            .coordinator
            .start_passive(&minutes, &nonce, &title, source)
            .await
            .map_err(conflict)?;
        return Ok(changed(&started, "recording"));
    }
    if action == "passive-stop" {
        let stopped = target
            .coordinator
            .stop_passive(&minutes, &id)
            .await
            .map_err(conflict)?;
        return Ok(changed(&stopped, "imported"));
    }
    if action == "import" {
        if target
            .coordinator
            .snapshot(None)
            .map_err(super::failed)?
            .is_some_and(|snapshot| !Coordinator::ended(&snapshot))
        {
            return Err(Failure::Conflict(
                "Leave the current room before importing".into(),
            ));
        }
        let recording = match (&request.package, &request.path) {
            (Some(handle), None)
                if request.provider.is_none()
                    && request.replay.is_none()
                    && request.model.is_none() =>
            {
                Recording::Package(read(handle)?)
            }
            (None, Some(path)) => Recording::File {
                path: read(path)?,
                provider: required(&request.provider)?,
                model: optional(&request.model)?,
                replay: optional(&request.replay)?,
            },
            _ => {
                return Err(Failure::Invalid(
                    "Select exactly one recording or package".into(),
                ));
            }
        };
        let title = optional(&request.text)?.unwrap_or_else(|| "Recording".into());
        let imported = target
            .coordinator
            .import_recording(&minutes, &nonce, &title, recording)
            .await
            .map_err(conflict)?;
        return Ok(changed(&imported, "imported"));
    }
    let key = required(&request.segment_id)?;
    let expected = (request.preview == Some(true))
        .then(|| required(&request.revision))
        .transpose()?;
    let media = minutes
        .media(db, &id, &key, &action, expected.as_deref())
        .await
        .map_err(conflict)?;
    Ok(v5::MeetingChange {
        artifact: Some(text(&media.handle)),
        preview: media.preview.map(|preview| v5::MeetingPreview {
            segment_id: text(&key),
            revision: preview.revision,
            mime: text(&preview.mime),
            sha256: text(&preview.sha256),
            size_bytes: preview.data.len() as u32,
            data: preview.data,
        }),
        ..changed(&id, "available")
    })
}

async fn handoff(
    invocation: Invocation,
    target: Target,
    request: v5::MeetingReviseRequest,
    id: &str,
    implement: bool,
) -> Result<v5::MeetingChange, Failure> {
    let finding = required(&request.finding_id)?;
    let expected = required(&request.revision)?;
    let runtime = target.coordinator.runtime();
    let work = if implement {
        runtime.implementation(id, &finding, &expected).await
    } else {
        runtime.draft(id, &finding, &expected).await
    }
    .map_err(conflict)?;
    let sid = session::Id::new(work.session.clone()).map_err(|_| missing())?;
    let core = invocation.core()?.clone();
    let wire = convert::wire(sid.as_lossless());
    let existing = core.sessions.get_async(&sid).await.map_err(|_| missing())?;
    if let Some(info) = existing {
        if info.location != target.location
            || info.parent_id.is_some()
            || info.time.archived.is_some()
            || info.revert.is_some()
        {
            return Err(missing());
        }
        if invocation.remote {
            crate::remote_derived::target::verify_async(&core, &sid).await?;
        }
    } else if implement {
        return Err(conflict("The linked work Session is unavailable".into()));
    } else {
        let location = (!invocation.remote)
            .then(|| {
                target
                    .location
                    .workspace_id
                    .as_ref()
                    .map(|workspace| v5::LocationRef {
                        directory: convert::wire(target.location.directory.as_lossless()),
                        workspace_id: Some(convert::wire(workspace.as_lossless())),
                    })
            })
            .flatten();
        let created = session_create::create(
            invocation,
            v5::SessionCreateRequest {
                payload: v5::SessionCreateRequestPayload {
                    id: Some(wire.clone()),
                    title: Some(text(&work.title)),
                    location,
                    ..Default::default()
                },
            },
        )
        .await?;
        if created.data.id != wire {
            return Err(missing());
        }
    }
    if implement {
        let input = pending::Request {
            id: work_input(id, &finding, &work.session)?,
            session_id: sid,
            input: session_pending::Message::User(session_pending::UserMessage {
                data: session_pending::UserData {
                    text: work.prompt.into(),
                    agents: None,
                    files: None,
                    metadata: None,
                },
                delivery: session_delivery::Delivery::Steer,
            }),
            event_id: ids::event_id().map_err(|_| missing())?,
            created: ids::now_millis(),
        };
        core.execution
            .prompt_meeting(input, target.location)
            .await
            .map_err(|_| Failure::Conflict("Check the linked work before retrying".into()))?;
    }
    Ok(v5::MeetingChange {
        session_id: Some(wire),
        ..changed(id, if implement { "pending" } else { "draft" })
    })
}
