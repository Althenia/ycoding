use super::*;
use crate::usage;
use serde_json::json;

fn session(
    id: &str,
    title: &str,
    directory: &str,
    activity: u64,
    pinned: bool,
    running: bool,
    waiting: bool,
) -> ui::SessionRow {
    ui::SessionRow {
        id: id.into(),
        title: title.into(),
        directory: Some(directory.into()),
        parent_id: None,
        origin: None,
        activity,
        archived: false,
        removed: false,
        pinned,
        ordinary: true,
        status_known: true,
        running,
        waiting,
    }
}

pub(super) fn rows() -> Vec<ui::SessionRow> {
    vec![
        session(
            "ses_relay",
            "Harden relay reconnect backoff",
            "/workspace/ycoding",
            9,
            false,
            true,
            false,
        ),
        session(
            super::SESSION_ID,
            super::SESSION_TITLE,
            super::DIRECTORY,
            8,
            false,
            true,
            true,
        ),
        session(
            "ses_carrier",
            "Audit MoQ carrier fault isolation",
            "/workspace/ycoding",
            7,
            true,
            false,
            false,
        ),
        session(
            "ses_notes",
            "Summarize v0.16 release notes",
            "/workspace/docs",
            6,
            false,
            false,
            false,
        ),
        session(
            "ses_guide",
            "Draft the migration guide",
            "/workspace/docs",
            5,
            false,
            false,
            false,
        ),
        {
            let mut dots = session(
                "ses_dots",
                "Reconcile the invoice export",
                "/workspace/docs",
                4,
                false,
                true,
                false,
            );
            dots.origin = Some("dots-executor".into());
            dots
        },
    ]
}

pub(super) fn connected(page: Page) -> State {
    let mut state = State {
        page,
        ..Default::default()
    };
    state.connection.phase = ui::ConnectionPhase::Ready {
        revision: 1,
        version: "synthetic fixture".into(),
        pid: 101,
    };
    state.sessions = Read::Ready(ui::AtRevision {
        revision: 1,
        value: ui::SessionPage {
            items: rows(),
            next: None,
        },
    });
    state.chat.directories = Read::Ready(ui::AtRevision {
        revision: 1,
        value: vec![
            ui::Directory {
                path: "/workspace/ycoding".into(),
                name: "YCoding".into(),
            },
            ui::Directory {
                path: "/workspace/docs".into(),
                name: "Documentation".into(),
            },
        ],
    });
    state.models = models(ui::ModelSource::Directory(None));
    state
}

/// The landing after an explicit shared endpoint refused its health check: nothing was read,
/// so no Session, repository or model is shown.
pub(super) fn offline() -> State {
    let mut state = State {
        page: Page::Chat,
        ..Default::default()
    };
    state.connection.mode = Some(ui::Mode::Shared);
    state.connection.phase = ui::ConnectionPhase::Failed(
        "Could not reach the backend: health connection refused. Check that it is running.".into(),
    );
    state.settings.shared_endpoint = Some("http://127.0.0.1:42189/".into());
    state
}

/// A synthetic one-model catalog whose current choice carries an effort and a fast route, so
/// the status footer has a reported model to show.
pub(super) fn models(source: ui::ModelSource) -> Read<ui::AtRevision<ui::ModelCatalog>> {
    let identity = ui::ModelIdentity {
        id: "fixture-model".into(),
        provider_id: "fixture".into(),
    };
    Read::Ready(ui::AtRevision {
        revision: 1,
        value: ui::ModelCatalog {
            configured: Vec::new(),
            source,
            items: vec![ui::ModelItem {
                identity: identity.clone(),
                name: "Fixture model".into(),
                enabled: true,
                context_limit: 200_000,
                variants: vec!["high".into()],
                profiles: Vec::new(),
                speed: Some(ui::ModelSpeed {
                    base: "fixture-model".into(),
                    tier: ui::SpeedTier::Fast,
                }),
            }],
            current: Some(ui::ModelChoice {
                identity,
                profile: None,
                variant: Some("high".into()),
            }),
            default: Some(ui::ModelChoice {
                identity: ui::ModelIdentity {
                    id: "fixture-model".into(),
                    provider_id: "fixture".into(),
                },
                profile: None,
                variant: Some("high".into()),
            }),
            running: false,
            agents: Vec::new(),
            location_default: None,
        },
    })
}

pub(super) fn sessions() -> State {
    let mut state = connected(Page::Sessions);
    let mut items = rows();
    let mut unknown = session(
        "ses_unknown",
        "Investigate the flaky release job",
        "/workspace/other",
        3,
        false,
        false,
        false,
    );
    unknown.status_known = false;
    let mut archived = session(
        "ses_archived",
        "Prototype the keyboard overlay",
        "/workspace/ycoding",
        2,
        false,
        false,
        false,
    );
    archived.archived = true;
    items.extend([unknown, archived]);
    state.sessions = Read::Ready(ui::AtRevision {
        revision: 1,
        value: ui::SessionPage { items, next: None },
    });
    state
}

pub(super) fn dots() -> State {
    let mut state = connected(Page::DotThreads);
    let thread = |id: &str, name: &str, preview: Option<&str>, status: &str, updated: u64| {
        crate::ui::DotThreadSummary {
            thread_id: id.into(),
            kind: "task".into(),
            name: Some(name.into()),
            preview: preview.map(str::to_owned),
            status: Some(status.into()),
            updated_at: Some(updated),
        }
    };
    state.dot_threads = Read::Ready(ui::AtRevision {
        revision: 1,
        value: vec![
            thread(
                "thr_smoke",
                "Fresh V native smoke test",
                Some("Run smoke check"),
                "active",
                1796400500,
            ),
            thread(
                "thr_renewal",
                "Renewal notice report summary design",
                None,
                "idle",
                1796400400,
            ),
            thread(
                "thr_invoice",
                "Invoice export reconciliation",
                Some("Waiting for approval"),
                "waitingOnApproval",
                1796400300,
            ),
            thread("thr_old", "Archived cleanup", None, "idle", 1796400100),
        ],
    });
    state.pinned_dot_threads = vec!["thr_renewal".into()];
    state.archived_dot_threads = vec!["thr_old".into()];
    state
}

pub(super) fn workspaces() -> State {
    let mut state = connected(Page::Workspaces);
    let entry = |name: &str, project: &str, directory: &str, root: &str, available, sessions| {
        ui::DisplayRow {
            title: name.into(),
            details: ui::DisplayValue::Fields(
                [
                    ("projectID", ui::DisplayValue::Text(project.into())),
                    ("directory", ui::DisplayValue::Text(directory.into())),
                    ("worktree", ui::DisplayValue::Text(root.into())),
                    ("available", ui::DisplayValue::Flag(available)),
                    ("sessions", ui::DisplayValue::Number(sessions)),
                ]
                .into_iter()
                .map(|(key, value)| (key.to_owned(), value))
                .collect(),
            ),
            session_id: None,
        }
    };
    state.workspace = Read::Ready(ui::AtRevision {
        revision: 1,
        value: vec![
            entry(
                "YCoding",
                "prj_ycoding",
                "/workspace/ycoding",
                "/workspace/ycoding",
                true,
                4.,
            ),
            entry(
                "Documentation",
                "prj_docs",
                "/workspace/docs",
                "/workspace/docs",
                true,
                1.,
            ),
            entry(
                "YCoding release notes",
                "prj_ycoding",
                "/workspace/ycoding-worktrees/release-notes",
                "/workspace/ycoding",
                true,
                2.,
            ),
            entry(
                "Other repository",
                "prj_other",
                "/workspace/other",
                "/workspace/other",
                false,
                0.,
            ),
        ],
    });
    state
}

pub(super) fn projects() -> State {
    let mut state = workspaces();
    state.page = Page::Projects;
    let participant = |id: &str, title: &str, directory: &str, status: &str| ui::Participant {
        session_id: id.into(),
        title: title.into(),
        directory: directory.into(),
        state: status.into(),
    };
    state.projects = Read::Ready(ui::AtRevision {
        revision: 1,
        value: vec![
            ui::ProjectGroup {
                id: "cgrp_release".into(),
                name: "Release train".into(),
                outcome: None,
                revision: 3,
                active: true,
                master: participant(
                    "ses_lead",
                    "Coordinate the v0.16 release",
                    "/workspace/ycoding",
                    "running",
                ),
                members: vec![
                    participant(
                        "ses_relay",
                        "Harden relay reconnect backoff",
                        "/workspace/ycoding",
                        "waiting",
                    ),
                    participant(
                        "ses_carrier",
                        "Audit MoQ carrier fault isolation",
                        "/workspace/ycoding",
                        "running",
                    ),
                    participant(
                        "ses_notes",
                        "Summarize v0.16 release notes",
                        "/workspace/docs",
                        "idle",
                    ),
                    participant(
                        "ses_bundle",
                        "Verify the signed bundle",
                        "/workspace/ycoding",
                        "failed",
                    ),
                ],
            },
            ui::ProjectGroup {
                id: "prj_docs".into(),
                name: "Docs sweep".into(),
                outcome: None,
                revision: 1,
                active: false,
                master: participant(
                    "ses_spare",
                    "Sweep stale documentation",
                    "/workspace/docs",
                    "idle",
                ),
                members: vec![participant(
                    "ses_guide",
                    "Draft the migration guide",
                    "/workspace/docs",
                    "idle",
                )],
            },
        ],
    });
    let fixture: serde_json::Value =
        serde_json::from_str(include_str!("../../../tests/fixtures/project-home.json")).unwrap();
    let Read::Ready(projects) = &state.projects else {
        unreachable!()
    };
    let project = &projects.value[0];
    state.project_home.projection = Some(crate::project_home::Projection {
        target: crate::project_home::Target::for_group(&state, project, 1),
        refreshing: false,
        brief: crate::project_home::Observation {
            value: Some(
                ycoding_client::project::Brief::parse(
                    &fixture["continuity"],
                    &project.id,
                    &project.master.session_id,
                    project.revision,
                    project.active,
                )
                .unwrap(),
            ),
            error: None,
        },
        inbox: crate::project_home::Observation {
            value: Some(ycoding_client::project::inbox(&fixture["detail"])),
            error: None,
        },
    });
    state
}

pub(super) fn settings() -> State {
    let mut state = connected(Page::Settings);
    state.settings = ui::Settings {
        mode: Mode::Own,
        shared_endpoint: None,
    };
    state.backend_settings = Read::Ready(ui::AtRevision {
        revision: 1,
        value: ui::BackendSettings {
            source: ui::ModelSource::Directory(None),
            round_trip_ms: Some(12),
            runtime_kind: ui::Read::Ready("shared".into()),
            session_defaults: Read::Ready(ui::SessionDefaults {
                modes: ui::AutonomyModes([ui::Autonomy::Manual; 3]),
                execution: Some(ui::ExecutionMode::Sandboxed),
            }),
            agent_settings: Read::Ready(ui::AgentSettings {
                default_agent: "god".into(),
                skills: true,
                memory: true,
            }),
            switches: Read::Ready(ui::IntegrationSwitches {
                plugins: true,
                mcp_servers: true,
            }),
            keep_awake: Read::Ready(ui::KeepAwake {
                state: "off".into(),
                manual: Some(false),
                defer_hold: Some(false),
                message: None,
            }),
            quota_refresh: Read::Ready(crate::quota_interval::Interval {
                refresh_interval_seconds: 300,
                configured: false,
            }),
            telemetry: Read::Ready(Some(true)),
            samples: Read::Ready(vec![
                ui::LatencySample {
                    kind: "session.snapshot".into(),
                    duration_ms: Some(41.0),
                },
                ui::LatencySample {
                    kind: "session.list".into(),
                    duration_ms: Some(18.0),
                },
            ]),
            monitoring: Read::Ready(vec![
                "Runtime healthy · 0 stalled cores".into(),
                "Store 41 MiB · no compaction due".into(),
            ]),
            saved_permissions: Read::Ready(vec![
                ui::SavedPermission {
                    id: "perm_a".into(),
                    action: "shell".into(),
                    resource: "cargo test *".into(),
                },
                ui::SavedPermission {
                    id: "perm_b".into(),
                    action: "edit".into(),
                    resource: "apps/desktop/**".into(),
                },
            ]),
        },
    });
    state
}

pub(super) fn usage() -> State {
    usage_for(&usage::Query::default())
}

pub(super) fn usage_for(query: &usage::Query) -> State {
    const NOW: u64 = 1_800_000_000_000;
    const DAY: u64 = 86_400_000;
    let mut state = connected(Page::Usage);
    let window = |label: &str, detail: &str, percent: f64| usage::QuotaWindow {
        label: label.into(),
        group: None,
        details: vec![detail.into()],
        percent: Some(percent),
    };
    let tokens = |input: u64, output: u64| serde_json::json!({"input":input,"output":output,"reasoning":0,"cache":{"read":0,"write":0}});
    let metrics = |logical: u64, input: u64, output: u64, cost: f64, unpriced: u64| {
        serde_json::json!({
            "logical":logical,"usageReportedRequests":logical,"tokens":tokens(input, output),
            "cost":cost,"costCoverage":{"pricedRequests":logical - unpriced,"unpricedRequests":unpriced}
        })
    };
    let days = [0.42, 0.78, 1.16, 0.64, 0.92, 0.54, 0.40]
        .into_iter()
        .enumerate()
        .map(|(index, cost)| {
            let date = crate::usage::utc_timestamp((NOW / DAY - 6 + index as u64) * DAY);
            let mut row = metrics(
                26 + u64::from(index < 4),
                200_000,
                14_000,
                cost,
                if index == 2 { 2 } else { 0 },
            );
            row["key"] = serde_json::json!(&date[..10]);
            row["label"] = row["key"].clone();
            row
        })
        .collect::<Vec<_>>();
    let group = match query.view {
        usage::View::Stats => "session",
        _ => query.group_key().unwrap_or("model"),
    };
    let sessions = [
        ("ses_relay", "Harden relay reconnect backoff"),
        ("ses_carrier", "Audit MoQ carrier fault isolation"),
        ("ses_guide", "Draft the migration guide"),
    ];
    let projects = [
        ("cgrp_release", "Release train"),
        ("prj_docs", "Docs sweep"),
        ("global", "Global (no project)"),
    ];
    let breakdown = match group {
        "day" => days.clone(),
        "provider" | "profile" => [
            ("openai", metrics(124, 960_000, 67_000, 3.38, 0)),
            ("anthropic", metrics(62, 440_000, 31_000, 1.48, 2)),
        ]
        .into_iter()
        .map(|(provider, mut row)| {
            let key = if group == "profile" { json!([group, provider, null]) } else { json!([group, provider]) };
            row["key"] = json!(key.to_string());
            row["label"] = json!(provider);
            row["dimensions"] = json!({"group":group,"providerID":provider});
            if group == "profile" {
                row["label"] = json!(format!("{provider} · Provider default"));
                row["dimensions"]["profileState"] = json!("provider-default");
            }
            row
        })
        .collect(),
        _ => [
            ("openai", "gpt-5.4-codex", metrics(94, 780_000, 54_000, 2.84, 0)),
            ("anthropic", "claude-sonnet-4.6", metrics(62, 440_000, 31_000, 1.48, 2)),
            ("openai", "gpt-5.4-mini", metrics(30, 180_000, 13_000, 0.54, 0)),
        ]
        .into_iter()
        .enumerate()
        .map(|(index, (provider, model, mut row))| {
            let (session, title) = sessions[index];
            let key = match group {
                "model" => {
                    row["model"] = json!({"providerID":provider,"id":model});
                    model.to_owned()
                }
                "provider-model" | "provider-profile-model" => {
                    let mut label = format!("{provider}/{model}");
                    row["dimensions"] = json!({"group":group,"providerID":provider,"modelID":model});
                    if group == "provider-profile-model" {
                        row["dimensions"]["profileState"] = json!("provider-default");
                        label.push_str(" · Provider default");
                    }
                    row["label"] = json!(label);
                    if group == "provider-profile-model" { json!([group, provider, null, model]) } else { json!([group, provider, model]) }.to_string()
                }
                "model-id" => {
                    row["dimensions"] = json!({"group":group,"modelID":model});
                    row["label"] = json!(model);
                    json!([group, model]).to_string()
                }
                "hour" => {
                    let hour = format!("2027-01-15T{:02}:00", index + 6);
                    row["label"] = json!(format!("{hour} UTC"));
                    format!("{hour}:00.000Z")
                }
                "month" => ["2026-11", "2026-12", "2027-01"][index].into(),
                "session" => {
                    row["label"] = json!(title);
                    session.into()
                }
                "project" => {
                    let (key, label) = projects[index];
                    row["label"] = json!(label);
                    key.into()
                }
                "agent" => ["build", "explore", "review"][index].into(),
                "prompt" => {
                    let input = format!("msg_request_{index}");
                    row["label"] = json!(input);
                    row["dimensions"] = json!({"group":group,"anchor":{"sessionID":session,"inputID":input},"attribution":"complete"});
                    json!([group, session, input]).to_string()
                }
                "task" => {
                    row["label"] = json!(session);
                    row["dimensions"] = json!({"group":group,"sessionID":session,"attribution":"complete"});
                    json!([group, session]).to_string()
                }
                _ => panic!("missing fixture for Usage group {group}"),
            };
            if row.get("label").is_none() {
                row["label"] = json!(key);
            }
            row["key"] = json!(key);
            row
        })
        .collect(),
    };
    let value = serde_json::json!({
        "status":"ready",
        "groups":2,
        "rows":[
            {"providerID":"openai","modelID":"gpt-5.4-codex","agent":"build","fallbacks":2,"escalated":1,"rejected":0,"last":NOW},
            {"providerID":"anthropic","modelID":"claude-sonnet-4.6","agent":"review","fallbacks":0,"escalated":0,"rejected":1,"last":NOW}
        ],
        "live":{"active":0,"streaming":0,"models":[],"history":[]},
        "quota":{"status":"preparing"},
        "daily":{"rows":days,"total":metrics(186, 1_400_000, 98_000, 4.86, 2)},
        "breakdown":{"rows":breakdown,"total":metrics(186, 1_400_000, 98_000, 4.86, 2)},
    });
    let mut report = usage::present(query, &value, NOW);
    let mut rows = Vec::new();
    for (provider, account, windows) in [
        (
            "OpenAI",
            "Pro",
            vec![
                window("5 hours", "Resets in 2 h 10 m", 42.0),
                window("Weekly", "Resets in 3 d", 68.0),
            ],
        ),
        (
            "Claude",
            "Max",
            vec![
                window("5 hours", "Resets in 4 h 40 m", 91.0),
                window("Weekly", "Resets in 5 d", 37.0),
            ],
        ),
    ] {
        rows.push(usage::Row {
            label: provider.into(),
            lines: Vec::new(),
            incident: None,
            quota: Some(usage::QuotaProvider {
                account: Some(account.into()),
                status: None,
                windows,
            }),
            accounting: None,
            detail: None,
        });
    }
    report.rows.extend(rows);
    state.usage = Read::Ready(ui::AtRevision {
        revision: 1,
        value: report,
    });
    state
}
