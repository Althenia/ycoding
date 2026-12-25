use super::*;

const DIRECTORY_PATH: &str = "/workspace/ycoding";

struct Screens(RefCell<Arc<State>>);

impl Application for Screens {
    fn submit(&self, intent: Intent) -> Result<(), &'static str> {
        let mut snapshot = self.0.borrow_mut();
        match intent {
            Intent::Show(page) => Arc::make_mut(&mut snapshot).page = page,
            Intent::Usage(control) => {
                let state = Arc::make_mut(&mut snapshot);
                if state.usage_query.change(control, None).is_ok() {
                    state.usage = usage_report(&state.usage_query);
                }
            }
            Intent::LoadVoiceIntegrations(source) => {
                Arc::make_mut(&mut snapshot).voice_integrations = Read::Ready(ui::AtRevision {
                    revision: 1,
                    value: (source, voice_journey::synthetic_integrations(false)),
                });
            }
            Intent::ReadSystem { revision, source } => {
                Arc::make_mut(&mut snapshot).system = Read::Ready(ui::AtRevision {
                    revision,
                    value: system(source),
                });
            }
            Intent::LoadTeamShellOutput { shell_id, .. } => {
                let output = "Compiling ycoding-desktop\n    Finished dev profile\n";
                Arc::make_mut(&mut snapshot).team_shell_output = Some((
                    shell_id,
                    Read::Ready(crate::team::ShellOutputPage {
                        output: output.into(),
                        cursor: output.len() as u64,
                        size: output.len() as u64,
                        truncated: false,
                    }),
                ));
            }
            _ => {}
        }
        Ok(())
    }
    fn snapshot(&self) -> Arc<State> {
        self.0.borrow().clone()
    }
    fn drain_attention(&self) -> (ui::Connection, Vec<serde_json::Value>) {
        (self.0.borrow().connection.clone(), Vec::new())
    }
    fn shutdown(&self) {}
}

fn usage_report(query: &crate::usage::Query) -> Read<ui::AtRevision<crate::usage::Report>> {
    pages::usage_for(query).usage
}

fn text(value: &str) -> ui::DisplayValue {
    ui::DisplayValue::Text(value.into())
}

fn fields(pairs: Vec<(&str, ui::DisplayValue)>) -> ui::DisplayValue {
    ui::DisplayValue::Fields(
        pairs
            .into_iter()
            .map(|(key, value)| (key.to_owned(), value))
            .collect(),
    )
}

fn system(source: ui::ModelSource) -> ui::SystemView {
    let mut view = plugins::console_view();
    view.source = source;
    let provider = |id: &str, name: &str, label: &str, kind: &str, status: &str| {
        fields(vec![
            ("id", text(id)),
            ("name", text(name)),
            (
                "connections",
                ui::DisplayValue::List(vec![fields(vec![
                    ("id", text(&format!("con_{id}"))),
                    ("type", text("credential")),
                    ("label", text(label)),
                    ("kind", text(kind)),
                    ("status", text(status)),
                ])]),
            ),
        ])
    };
    view.sections.insert(
        "Providers".into(),
        ui::DisplayValue::List(vec![
            provider("openai", "OpenAI", "Work", "oauth", "connected"),
            provider("anthropic", "Anthropic", "Personal", "key", "connected"),
            provider("google", "Google", "Studio", "key", "needs attention"),
        ]),
    );
    view.sections.insert(
        "MCP servers".into(),
        ui::DisplayValue::List(vec![
            fields(vec![
                ("name", text("docs")),
                ("status", text("connected")),
                ("url", text("https://mcp.example.test/docs")),
            ]),
            fields(vec![
                ("name", text("tickets")),
                ("status", text("failed")),
                ("command", text("tickets-mcp --stdio")),
            ]),
        ]),
    );
    view.sections.insert(
        "Remote".into(),
        fields(vec![(
            "device",
            fields(vec![
                ("id", text("dev_sample")),
                ("name", text("Studio Mac")),
            ]),
        )]),
    );
    view
}

fn requests(id: usize) -> Vec<ui::PendingRequest> {
    let request = |key: &str, title: &str, kind| ui::PendingRequest {
        id: key.into(),
        owner_session_id: SESSION_ID.into(),
        title: title.into(),
        details: ui::DisplayValue::Text("Synthetic request for the release build".into()),
        kind,
        created: Some(290),
    };
    let choice = |value: &str| ui::Choice {
        value: value.into(),
        label: value.into(),
    };
    match id {
        88 => [89, 90, 91, 92, 93]
            .into_iter()
            .flat_map(requests)
            .collect(),
        89 => vec![request(
            "req_question",
            "Which package should the build target?",
            ui::RequestKind::Question(vec![ui::Question {
                title: "Which package should the build target?".into(),
                choices: vec![choice("apps/desktop"), choice("apps/web")],
                multiple: false,
                custom: true,
            }]),
        )],
        90 => vec![request(
            "req_form",
            "Release details",
            ui::RequestKind::Form(
                ["Version", "Channel"]
                    .map(|title| ui::FormField {
                        key: title.to_lowercase(),
                        title: title.into(),
                        description: None,
                        required: true,
                        when: Vec::new(),
                        kind: ui::FieldKind::Text,
                    })
                    .into(),
            ),
        )],
        91 => vec![request(
            "req_guardrail",
            "Read .env to compare settings",
            ui::RequestKind::Guardrail,
        )],
        92 => vec![request(
            "req_permission",
            "Run bun run build",
            ui::RequestKind::Permission { allow_always: true },
        )],
        93 => vec![request(
            "req_recovery",
            "Continue or stop the interrupted run",
            ui::RequestKind::Review(ui::ReviewKind::Recovery),
        )],
        _ => Vec::new(),
    }
}

fn files(state: &mut State) {
    use crate::files::{DataOrigin, DiffFile, DiffSnapshot, FileItem, FilePreview, RevisionMode};
    let entry = |path: &str, directory| FileItem {
        path: path.into(),
        directory,
        origin: DataOrigin::LiveFile,
    };
    let diff = |mode, origin| {
        DiffSnapshot {
        mode,
        branch_current: Some("paging-cursor".into()),
        branch_default: Some("main".into()),
        files: vec![DiffFile {
            path: "src/pagination.rs".into(),
            status: Some("modified".into()),
            additions: Some(2),
            deletions: Some(1),
            patch: Some("@@ -1,2 +1,3 @@\n fn page() {\n-    skip(cursor)\n+    let cursor = cursor.max(0);\n+    skip(cursor)\n".into()),
            origin,
        }],
        origin,
    }
    };
    let text = "fn page(cursor: usize) {\n    skip(cursor)\n}\n";
    state.files.revision = Some(1);
    state.files.session_id = Some(SESSION_ID.into());
    state.files.entries = Read::Ready(vec![
        entry("src", true),
        entry("src/pagination.rs", false),
        entry("README.md", false),
    ]);
    state.files.selected_path = Some("src/pagination.rs".into());
    state.files.preview = Read::Ready(FilePreview {
        path: "src/pagination.rs".into(),
        byte_count: text.len(),
        text: Some(text.into()),
        truncated: false,
        binary: false,
        picture: None,
        origin: DataOrigin::LiveFile,
    });
    state.files.working_diff = Read::Ready(diff(RevisionMode::Working, DataOrigin::VcsWorking));
    state.files.branch_diff = Read::Ready(diff(RevisionMode::Branch, DataOrigin::VcsBranch));
}

fn interaction(state: &mut State, id: usize) {
    use crate::interaction::{Generation, Owner, PauseReason, Platform, Status, View};
    session_tool(state);
    let Some(owner) = Owner::current(state) else {
        return;
    };
    let generation = Generation("screen-sample".into());
    let status = match id {
        32 | 33 => Status::Active {
            platform: Platform::Macos,
            generation,
            label: if id == 33 {
                "Highlighting the editor"
            } else {
                "Testing input in Sample app"
            }
            .into(),
        },
        116 => Status::Paused {
            platform: Platform::Macos,
            generation,
            label: "Sample window".into(),
            reason: PauseReason::UserTakeover,
        },
        _ => Status::Unavailable,
    };
    let grant = |given: bool| if given { "granted" } else { "missing" };
    state.interaction = Some(View {
        owner,
        local: true,
        status: Read::Ready(status),
        revealed: None,
        preview: Read::Unavailable,
        busy: None,
        notice: None,
        live: None,
        report: Some(crate::live_control::Report::parse(&serde_json::json!({
            "capabilities": {
                "accessibility": grant(id != 48),
                "screenRecording": grant(!matches!(id, 48 | 115)),
                "microphone": "granted",
                "helperAttended": "granted",
                "extensionAttended": "unsupported"
            },
            "machine": "Sample Mac",
            "pill": true
        }))),
        pill_action: None,
        last_engaged: None,
    });
}

fn artifacts(state: &mut State, id: usize) {
    use crate::artifact::{
        ArtifactEntry, FileBody, FilePreview, SelectedFileState, ViewerContent, ViewerState,
    };
    let entry = |name: &str, kind: &str, mime: &str, size: u64| ArtifactEntry {
        path: name.into(),
        name: name.into(),
        kind: kind.into(),
        mime: mime.into(),
        size,
        modified_ms: HOME_NOW,
        revision: "sample".into(),
        thumbnail: None,
    };
    let selected = (id == 99).then(|| {
        SelectedFileState::Ready(FilePreview {
            rel_path: "Release notes.md".into(),
            name: "Release notes.md".into(),
            kind: "text".into(),
            mime: "text/markdown".into(),
            size: 3_072,
            revision: "sample".into(),
            body: FileBody::Text {
                text: "# Release notes\n\n- Paging keeps the cursor in reverse order.\n- Restored notes stay with the Session.\n".into(),
                truncated: false,
            },
        })
    });
    state.chat.artifact = Some(ViewerState {
        revision: 1,
        session_id: SESSION_ID.into(),
        requested_path: "release-planning".into(),
        title: "Release planning".into(),
        resolved: None,
        content: ViewerContent::Folder {
            subpath: String::new(),
            entries: vec![
                entry("Rollout scenarios", "data", "application/json", 2_048),
                entry("Release notes.md", "text", "text/markdown", 3_072),
                entry("Voice sample", "audio", "audio/wav", 96_000),
                entry("Bicycle assembly", "model", "model/gltf+json", 18_432),
            ],
            total_count: 4,
            next_cursor: None,
            report_entry: None,
            kind_filter: String::new(),
            query: String::new(),
            directory_revision: "sample".into(),
            loading_more: false,
            selected,
        },
        save: None,
    });
}

fn mcp_app(state: &mut State) {
    if let Some(reply) = messages(state)
        .into_iter()
        .flatten()
        .find(|message| message.id == REPLY)
    {
        reply.parts.push(ui::MessagePart::Tool {
            id: "part_sample_app".into(),
            name: "release_dashboard".into(),
            status: "completed".into(),
            input: "{\"range\":\"last 7 days\"}".into(),
            content: Vec::new(),
            executed: None,
            time: ui::ToolTime::default(),
            structured: None,
            result: None,
            error: None,
        });
    }
    state.files.mcp_target = Some(crate::files::McpAppTarget {
        session_id: SESSION_ID.into(),
        message_id: REPLY.into(),
        call_id: "part_sample_app".into(),
        tool_name: "release_dashboard".into(),
    });
    state.files.mcp_view = Read::Ready(Some(crate::files::McpAppData {
        resource_uri: "ui://sample/release-dashboard".into(),
        html: "<main><h1>Release dashboard</h1></main>".into(),
        tool: "release_dashboard".into(),
        input_text: "{\"range\":\"last 7 days\"}".into(),
        output_text: r#"{"checks":[{"name":"Mac","status":"passed"},{"name":"Web","status":"passed"},{"name":"Voice","status":"waiting","progress":0.6}]}"#.into(),
        csp: Default::default(),
        permissions: Default::default(),
        prefers_border: Some(true),
        origin: crate::files::DataOrigin::McpToolResult,
    }));
}

const REPLY: &str = "msg_atelier_reply_2";
const SHELL_PART: &str = "part_suite";

fn messages(state: &mut State) -> Option<&mut Vec<ui::Message>> {
    match &mut state.chat.transcript {
        Read::Ready(read) => Some(&mut read.value),
        _ => None,
    }
}

fn session_tool(state: &mut State) {
    state.chat.tool_session = Some(crate::session_tools::Session {
        id: SESSION_ID.into(),
        directory: DIRECTORY.into(),
        workspace_id: None,
        parent_id: None,
        btw: false,
        standalone: false,
    });
}

fn side_chat(state: &mut State) {
    let Some(mut row) = state.chat.session.clone() else {
        return;
    };
    row.id = "ses_side_chat".into();
    row.title = "Why does the cursor reset?".into();
    row.parent_id = Some(SESSION_ID.into());
    row.running = false;
    row.waiting = false;
    if let Read::Ready(read) = &mut state.sessions {
        read.value.items.push(row);
    }
}

fn pending(state: &mut State) {
    let queued = |id: &str, text: &str| ui::PendingInput {
        edit_revision: Some(1),
        id: id.into(),
        text: text.into(),
        delivery: ui::PendingDelivery::Queue,
    };
    state.chat.pending_inputs = Read::Ready(ui::AtRevision {
        revision: 1,
        value: vec![
            queued("msg_queued_1", "Add a test for the reverse order."),
            queued("msg_queued_2", "Then update the paging notes."),
        ],
    });
}

fn goal(state: &mut State) {
    if let Some(companion) = &mut state.companion
        && let Read::Ready(context) = &mut companion.context
        && let Ok(policy) = &mut context.policy
    {
        policy.goal = Some(("Ship reverse paging with its tests".into(), "active".into()));
    }
}

fn prompts(state: &mut State) {
    let Some(messages) = messages(state) else {
        return;
    };
    let Some(first) = messages.first().cloned() else {
        return;
    };
    for (id, created, text) in [
        ("msg_atelier_prompt_3", 360, "Check the empty page."),
        ("msg_atelier_prompt_4", 420, "Write the release note."),
    ] {
        let mut prompt = first.clone();
        prompt.id = id.into();
        prompt.created = created;
        prompt.text = text.into();
        prompt.parts = vec![ui::MessagePart::Text(text.into())];
        messages.push(prompt);
    }
}

fn shell_call(state: &mut State) {
    let Some(messages) = messages(state) else {
        return;
    };
    for message in messages {
        message
            .parts
            .retain(|part| !matches!(part, ui::MessagePart::Tool { id, .. } if id != SHELL_PART));
        for part in &mut message.parts {
            if let ui::MessagePart::Tool { content, .. } = part {
                *content = vec![
                    "bun test test/page.test.ts\n\n 12 pass\n 0 fail\nRan 12 tests across 1 file."
                        .into(),
                ];
            }
        }
    }
}

fn recalls(state: &mut State) {
    let receipt = |id: &str, created: u64, source: &str, reason: &str| {
        ui::TranscriptNotice::Recall(Arc::new(serde_json::json!({
            "type": "session.recall.recorded",
            "id": id,
            "created": created,
            "cue": {"kind": "prompt", "subject": "paging"},
            "data": {
                "trigger": "cue",
                "outcome": "injected",
                "methods": ["semantic"],
                "elapsedMs": 42,
                "injectedTokens": 18,
                "budgetTokens": 200,
                "items": [{
                    "kind": "memory",
                    "id": source,
                    "stage": "injected",
                    "method": "semantic",
                    "reason": reason,
                    "source": {"id": format!("docs/{source}.md"), "revision": "r3"},
                    "scores": {"semantic": 0.91, "rank": 0},
                    "okf": {"type": "fact", "trust": "trusted", "freshness": "fresh", "lifecycle": "active"},
                    "tokens": 18
                }]
            }
        })))
    };
    state.chat.transcript_history = Some(ui::TranscriptHistory {
        session_id: SESSION_ID.into(),
        revision: 1,
        generation: state.connection.generation,
        list: 0,
        notices: Read::Ready(vec![
            receipt("rec_sample_1", 110, "paging-cursor", "matched the cursor"),
            receipt("rec_sample_2", 250, "release-notes", "matched the release"),
            receipt("rec_sample_3", 270, "sort-order", "matched reverse order"),
        ]),
        position: None,
    });
}

fn project_settings(state: &mut State) {
    let row = ui::DisplayRow {
        title: "Release train".into(),
        details: fields(vec![
            ("id", text("cgrp_release")),
            (
                "settings",
                fields(vec![("concurrency", ui::DisplayValue::Number(3.0))]),
            ),
        ]),
        session_id: None,
    };
    match &mut state.workspace {
        Read::Ready(read) => read.value.insert(0, row),
        _ => {
            state.workspace = Read::Ready(ui::AtRevision {
                revision: 1,
                value: vec![row],
            });
        }
    }
}

fn project_board(state: &mut State) {
    let task = |id: &str, owner: &str, title: &str, status: &str| ui::ProjectBoardTask {
        id: id.into(),
        session_id: owner.into(),
        owner_id: owner.into(),
        title: title.into(),
        state: status.into(),
        dependencies: Vec::new(),
        summary: None,
    };
    state.project_board = Some(ui::ProjectBoardRead {
        target: ui::ProjectBoardTarget {
            revision: 1,
            group_id: "cgrp_release".into(),
            group_revision: 3,
        },
        read: Read::Ready(ui::ProjectBoard {
            tasks: vec![
                task(
                    "tsk_1",
                    "ses_notes",
                    "Summarize the release notes",
                    "queued",
                ),
                task("tsk_2", "ses_relay", "Harden reconnect backoff", "running"),
                task("tsk_3", "ses_carrier", "Choose the fault budget", "waiting"),
                task(
                    "tsk_4",
                    "ses_relay",
                    "Reproduce the reconnect loop",
                    "completed",
                ),
            ],
            ..Default::default()
        }),
        open: true,
    });
}

fn captured_files(state: &mut State) {
    let file = |path: &str, patch: &str, additions, deletions| crate::workspace::FileChange {
        latest_only: false,
        path: path.into(),
        patch: patch.into(),
        additions,
        deletions,
    };
    state.chat.files = Read::Ready(ui::AtRevision {
        revision: 1,
        value: vec![
            file("src/page.ts", ATELIER_PATCH, 3, 1),
            file("test/page.test.ts", ATELIER_SECOND_PATCH, 3, 0),
        ],
    });
}

fn idle(state: &mut State) {
    if let Some(row) = &mut state.chat.session {
        row.running = false;
        row.waiting = false;
    }
    for message in messages(state).into_iter().flatten() {
        message.streaming = false;
    }
}

fn ended_meeting(state: &mut State) {
    if let Some(room) = &mut state.meeting.room {
        room.phase = "left".into();
        room.partial_transcript = None;
        room.latency_ms = None;
        room.speaking_enabled = false;
    }
}

const ROLLOUT: &str = r#"Fifty invitations over seven days is seven or eight people a day.

```ycoding-ui
{"v":2,"op":"create","id":"beta-rollout","kind":"simulator","title":"Beta invitations","fallback":"Invite 7–8 people per day to reach 50 in 7 days.","inputs":[{"id":"people","type":"slider","label":"People","min":10,"max":500,"step":10,"default":50},{"id":"days","type":"slider","label":"Days","min":1,"max":14,"step":1,"default":7}],"nodes":[{"id":"per-day","label":"Per day","round":1,"expr":{"op":"div","args":[{"ref":"people"},{"ref":"days"}]}}],"views":[{"id":"out","type":"values","items":["per-day"]}]}
```"#;
const BROKEN_PATCH: &str = "```ycoding-ui\n{\"v\":2,\"op\":\"patch\",\"id\":\"bike\",\"base\":9,\"remove\":[\"frame\"]}\n```";

fn rollout(state: &mut State) {
    if let Some(reply) = messages(state).and_then(|messages| messages.last_mut()) {
        reply.text = ROLLOUT.into();
        reply.parts = vec![ui::MessagePart::Text(ROLLOUT.into())];
    }
}

fn failed_update(state: &mut State) {
    let Some(messages) = messages(state) else {
        return;
    };
    let Some(mut broken) = messages.last().cloned() else {
        return;
    };
    broken.id = "msg_broken".into();
    broken.created += 1;
    broken.text = BROKEN_PATCH.into();
    broken.parts = vec![ui::MessagePart::Text(BROKEN_PATCH.into())];
    messages.push(broken);
}

fn shells(state: &mut State) {
    let processes = [
        (
            "shell_suite",
            "ses_child_build",
            "bun test test/page.test.ts",
            90_000_u64,
        ),
        (
            "shell_watch",
            SESSION_ID,
            "bun run build --watch",
            420_000_u64,
        ),
    ];
    if let Read::Ready(read) = &mut state.team {
        read.value.shells = processes
            .iter()
            .enumerate()
            .map(|(index, (id, owner, _, _))| ui::TeamShell {
                id: (*id).into(),
                owner_session_id: (*owner).into(),
                status: "running".into(),
                directory: DIRECTORY.into(),
                pid: Some(4_100 + index as u64),
            })
            .collect();
    }
    state.team_shell_records = Read::Ready(ui::AtRevision {
        revision: 1,
        value: processes
            .iter()
            .enumerate()
            .map(
                |(index, (id, owner, command, age))| crate::team::ShellRecord {
                    id: (*id).into(),
                    owner_id: (*owner).into(),
                    command: (*command).into(),
                    status: "running".into(),
                    started_at: (HOME_NOW - age) as f64,
                    completed_at: None,
                    cwd: Some(DIRECTORY.into()),
                    shell: Some("/bin/zsh".into()),
                    pid: Some(4_100 + index as u64),
                    exit: None,
                    owner_agent: Some("build".into()),
                    owner_title: Some("Verify the bundle".into()),
                    project_id: None,
                },
            )
            .collect(),
    });
}

fn review(state: &mut State) {
    let owner = model::Owner::current(state);
    if let (Read::Ready(origins), Some(owner)) = (&mut state.chat.captured_origins, owner) {
        Arc::make_mut(origins).owner = owner;
    }
}

fn meeting_recents() -> Vec<crate::meeting::Recent> {
    [
        (
            "meeting-example",
            "Paging review",
            1_860_000,
            "2025-12-12T06:00:00Z",
        ),
        (
            "meeting-release",
            "Release planning",
            2_520_000,
            "2025-12-11T09:30:00Z",
        ),
        (
            "meeting-carrier",
            "Carrier fault budget",
            900_000,
            "2025-12-09T03:15:00Z",
        ),
    ]
    .into_iter()
    .map(|(id, title, elapsed, at)| crate::meeting::Recent {
        meeting_id: id.into(),
        session_id: Some(SESSION_ID.into()),
        title: title.into(),
        status: "stopped".into(),
        created_at: at.into(),
        updated_at: at.into(),
        elapsed_ms: Some(elapsed),
    })
    .collect()
}

fn meeting_home(state: &mut State) {
    state.meeting.room = None;
    state.meeting.notes = None;
    state.meeting.connection = state.connection.revision();
    state.meeting.recents = meeting_recents();
}

fn paused_meeting(state: &mut State) {
    if let Some(room) = &mut state.meeting.room {
        room.reason = Some("Paused".into());
        room.partial_transcript = None;
    }
}

fn reconnecting_meeting(state: &mut State) {
    if let Some(room) = &mut state.meeting.room {
        room.phase = "reconnecting".into();
        room.partial_transcript = None;
    }
}

fn recap(state: &mut State) {
    ended_meeting(state);
    let segment = |id: &str, start: u64, text: &str| crate::meeting::Segment {
        id: id.into(),
        text: text.into(),
        start_ms: Some(start),
        source: Some("remote".into()),
        ..Default::default()
    };
    let finding = |text: &str, status: &str, segment: &str| crate::meeting::Finding {
        text: text.into(),
        status: status.into(),
        segment_ids: vec![segment.into()],
    };
    let notes = Arc::new(crate::meeting::Notes {
        meeting_id: "meeting-example".into(),
        segments: vec![
            segment(
                "first",
                32_000,
                "Can we check the pagination boundary before the review?",
            ),
            segment(
                "second",
                95_000,
                "Keep the cursor when the order is reversed.",
            ),
            segment("third", 184_000, "I will add the test today."),
        ],
        summary: Some(
            "Reverse paging keeps its cursor. A boundary test comes before the review.".into(),
        ),
        plan: None,
        findings: vec![
            finding("Keep the cursor in reverse order", "Decision", "second"),
            finding("Add the boundary test", "Action item", "third"),
        ],
        proposals: Vec::new(),
    });
    let recents = meeting_recents();
    state.meeting.selected_recent = recents.first().cloned();
    state.meeting.recents = recents;
    state.meeting.recent_notes = Some(notes.clone());
    state.meeting.notes = Some(notes);
}

fn child_context(state: &mut State) {
    let report = match &state.chat.context {
        Read::Ready(read) => read.value.clone(),
        _ => None,
    };
    if let Some(companion) = &mut state.companion {
        companion.activity = Read::Ready(crate::workspace::Activity {
            children: vec![crate::workspace::Child {
                session_id: "ses_child_build".into(),
                title: "Verify the bundle".into(),
                status: "running".into(),
                agent: Some("explore".into()),
                model: Some("fixture-model".into()),
                provider: Some("fixture-provider".into()),
                variant: None,
                profile: None,
                created: None,
                updated: None,
                progress: Some("Waiting for the bundler.".into()),
                question: None,
                background: false,
            }],
            shells: Vec::new(),
            total: 1,
            active_total: 1,
            subagent_next: None,
            unattributed_shell_count: 0,
        });
        companion.child_context = Some((
            "ses_child_build".into(),
            Read::Ready(crate::companion::ChildContext {
                report,
                cache: None,
                cost: None,
            }),
        ));
    }
}

fn failed_catalog(state: &mut State) {
    state.composer_source = Some(ui::ModelSource::Session(SESSION_ID.into()));
    state.composer = Read::Failed("The model catalog did not respond.".into());
}

fn editor_line_ring() -> Vec<crate::live_control::Point> {
    (0..=48u8)
        .map(|step| {
            let angle = f32::from(step) / 48. * std::f32::consts::TAU;
            crate::live_control::Point {
                x: 0.31 + 0.19 * angle.cos(),
                y: 0.367 + 0.025 * angle.sin(),
            }
        })
        .collect()
}

fn prepare(state: &mut State, id: usize) {
    if matches!(id, 73..=76 | 78..=80) {
        session_tool(state);
    }
    match id {
        10 | 12 => shells(state),
        19 => rollout(state),
        22 => review(state),
        23 => meeting_home(state),
        25 => paused_meeting(state),
        27 => recap(state),
        40 => child_context(state),
        44 => failed_catalog(state),
        45 => failed_update(state),
        47 => reconnecting_meeting(state),
        74 => side_chat(state),
        75 => pending(state),
        76 => goal(state),
        78 => prompts(state),
        79 => shell_call(state),
        80 => recalls(state),
        85 => project_settings(state),
        86 => project_board(state),
        97 => captured_files(state),
        98 => {
            captured_files(state);
            idle(state);
        }
        114 => ended_meeting(state),
        _ => {}
    }
}

fn decisions(state: &mut State) {
    use crate::companion::{GuardrailDecision, GuardrailDecisionMaker, GuardrailHistory};
    let Some(companion) = &mut state.companion else {
        return;
    };
    let Read::Ready(context) = &mut companion.context else {
        return;
    };
    let decision = |outcome, decided_by, rule: &str, age: u64| GuardrailDecision {
        created: Some(HOME_NOW - age),
        outcome,
        decided_by: Some(decided_by),
        rules: vec![rule.into()],
        session: Some(SESSION_ID.into()),
        request: Some(format!("req_{age}")),
        authority: Some("Sample owner".into()),
        confidence: None,
        source_message: None,
        tool_call: None,
        grades: Vec::new(),
    };
    context.guardrails = Ok(GuardrailHistory {
        root: Some(SESSION_ID.into()),
        decisions: Some(vec![
            decision(
                "Allowed once",
                GuardrailDecisionMaker::Manual,
                "protected-files",
                60_000,
            ),
            decision(
                "Denied",
                GuardrailDecisionMaker::DecisionModel,
                "destructive-shell",
                3_600_000,
            ),
        ]),
    });
}

fn glyph(letter: char) -> [u8; 7] {
    match letter {
        'S' => [15, 16, 16, 14, 1, 1, 30],
        'T' => [31, 4, 4, 4, 4, 4, 4],
        'A' => [14, 17, 17, 31, 17, 17, 17],
        'N' => [17, 25, 21, 19, 17, 17, 17],
        'D' => [30, 17, 17, 17, 17, 17, 30],
        'I' => [31, 4, 4, 4, 4, 4, 31],
        '-' => [0, 0, 0, 31, 0, 0, 0],
        _ => [0; 7],
    }
}

macro_rules! fill {
    ($image:expr, $left:expr, $top:expr, $width:expr, $height:expr, $color:expr) => {
        for y in $top..($top + $height).min($image.height()) {
            for x in $left..($left + $width).min($image.width()) {
                $image.get_pixel_mut(x, y).0 = $color;
            }
        }
    };
}

macro_rules! stamp {
    ($image:expr, $left:expr, $top:expr, $unit:expr) => {{
        let unit: u32 = $unit;
        let (left, top): (u32, u32) = ($left, $top);
        fill!($image, left, top, unit * 51, unit * 11, [214, 51, 132, 255]);
        for (index, letter) in "STAND-IN".chars().enumerate() {
            for (row, bits) in glyph(letter).into_iter().enumerate() {
                for column in 0..5u32 {
                    if bits & (16 >> column) != 0 {
                        let x = left + unit * (2 + index as u32 * 6 + column);
                        let y = top + unit * (2 + row as u32);
                        fill!($image, x, y, unit, unit, [255, 255, 255, 255]);
                    }
                }
            }
        }
    }};
}

macro_rules! over_desktop {
    ($with:expr, $without:expr) => {{
        let mut stage = $with.clone();
        let (width, height) = ($with.width(), $with.height());
        fill!(stage, 0, 0, width, height, [52, 84, 110, 255]);
        fill!(stage, 0, 0, width, height / 32, [226, 229, 233, 255]);
        fill!(
            stage,
            width / 10,
            height / 6,
            width / 2,
            height * 3 / 5,
            [238, 240, 243, 255]
        );
        fill!(
            stage,
            width / 10,
            height / 6,
            width / 2,
            height / 24,
            [203, 208, 215, 255]
        );
        for line in 0..6 {
            let top = height / 4 + line * height / 18;
            fill!(
                stage,
                width / 7,
                top,
                width / 3,
                height / 80,
                [176, 184, 194, 255]
            );
        }
        fill!(
            stage,
            width / 4,
            height * 15 / 16,
            width / 2,
            height / 20,
            [120, 140, 160, 255]
        );
        stamp!(stage, width / 7, height * 3 / 5, (width / 400).max(2));
        for (x, y, pixel) in stage.enumerate_pixels_mut() {
            let ours = $with.get_pixel(x, y);
            let page = $without.get_pixel(x, y);
            if (0..3).any(|channel| ours.0[channel].abs_diff(page.0[channel]) > 6) {
                *pixel = *ours;
            }
        }
        stage
    }};
}

fn state(id: usize) -> State {
    let mut state = match id {
        1..=3 => parity::relay(),
        18 | 45 => intelligent::bicycle(),
        19 => intelligent::workers(),
        _ => atelier_state(),
    };
    state.chat.requests = Read::Ready(ui::AtRevision {
        revision: 1,
        value: requests(id),
    });
    state.chat.context = Scene::ContextMeter.state().chat.context;
    let projects = pages::projects();
    state.projects = projects.projects;
    state.project_home = projects.project_home;
    state.workspace = projects.workspace;
    state.chat.directories = projects.chat.directories;
    state.sessions = pages::sessions().sessions;
    let dots = pages::dots();
    state.dot_threads = dots.dot_threads;
    state.pinned_dot_threads = dots.pinned_dot_threads;
    state.archived_dot_threads = dots.archived_dot_threads;
    let settings = pages::settings();
    state.settings = settings.settings;
    state.backend_settings = settings.backend_settings;
    state.usage = usage_report(&state.usage_query);
    files(&mut state);
    state.system = Read::Ready(ui::AtRevision {
        revision: 1,
        value: system(ui::ModelSource::Session(SESSION_ID.into())),
    });
    state.meeting = match id {
        23 | 42 => Scene::MeetingSetup.state().meeting,
        _ => Scene::MeetingLive.state().meeting,
    };
    if id == 114
        && let Some(notes) = &mut state.meeting.notes
    {
        let notes = Arc::make_mut(notes);
        notes.segments.clear();
        notes.summary = None;
        notes.findings.clear();
    }
    if id == 44 {
        state.models = Read::Failed("The model catalog did not respond.".into());
    }
    if matches!(id, 31..=33 | 43 | 48 | 116) {
        interaction(&mut state, id);
    }
    if matches!(id, 20 | 99) {
        artifacts(&mut state, id);
    }
    if id == 100 {
        mcp_app(&mut state);
    }
    if id == 94 {
        decisions(&mut state);
    }
    if id == 68 {
        state.connection.phase = ui::ConnectionPhase::Reconnecting;
        state.connection.cause = Some("The backend event stream disconnected.".into());
    }
    prepare(&mut state, id);
    state
}

fn provider_variant(state: &mut ui::State, variant: &str) {
    if variant == "none" {
        state.models = Read::Unavailable;
        return;
    }
    let Read::Ready(system) = &mut state.system else {
        return;
    };
    let Some(ui::DisplayValue::List(providers)) = system.value.sections.get_mut("Providers") else {
        return;
    };
    let text = |value: &str| ui::DisplayValue::Text(value.into());
    providers.push(ui::DisplayValue::Fields(
        [
            ("id".to_owned(), text("openrouter")),
            ("name".to_owned(), text("OpenRouter")),
            (
                "methods".to_owned(),
                ui::DisplayValue::List(vec![ui::DisplayValue::Fields(
                    [("type".to_owned(), text("key"))].into(),
                )]),
            ),
        ]
        .into(),
    ));
}

fn provider_actions(variant: &str) -> Vec<management_console::Action> {
    use management_console::{Action, ProviderFilter};
    match variant {
        "connected" => vec![
            Action::More,
            Action::ProviderFilter(ProviderFilter::Connected),
        ],
        "picked" => vec![Action::More, Action::SelectProvider("openrouter".into())],
        "none" => vec![Action::ProviderFilter(ProviderFilter::Available)],
        _ => Vec::new(),
    }
}

pub(super) fn capture(name: &str, output: PathBuf, viewport: Option<&str>) -> Result<(), String> {
    let (number, light) = name
        .strip_suffix("-daylight")
        .map_or((name, false), |number| (number, true));
    let (number, providers) = number
        .split_once('-')
        .map_or((number, None), |(number, variant)| (number, Some(variant)));
    let providers = providers.map(str::to_owned);
    let id: usize = number
        .parse()
        .ok()
        .filter(|id| (1..=135).contains(id))
        .ok_or_else(|| format!("unknown screen {name}; use screen-01 to screen-135"))?;
    let (width, height) = viewport
        .map(parse_viewport)
        .transpose()?
        .unwrap_or(REFERENCE);
    let window_size = size(px(f32::from(width)), px(f32::from(height)));
    let stem = format!("screen-{name}-{width}x{height}");
    fs::create_dir_all(&output).map_err(|error| error.to_string())?;
    let outcome = Rc::new(RefCell::new(Err(
        "visual fixture exited before capture".into()
    )));
    let result = outcome.clone();
    OVERLAY_HIDDEN.set(false);
    offscreen::run(outcome.clone(), move |cx| {
        GEOMETRY.with(|geometry| *geometry.borrow_mut() = Some(BTreeMap::new()));
        MIRROR_COMPOSER.set(true);
        cx.set_reduce_motion(true);
        motion::set_clock(Some(Duration::ZERO));
        super::seal();
        shell::fix_clock(HOME_HOUR, HOME_NOW);
        cx.set_quit_mode(QuitMode::Explicit);
        let mut initial = state(id);
        if let Some(variant) = &providers {
            provider_variant(&mut initial, variant);
        }
        let app = Rc::new(Screens(RefCell::new(Arc::new(initial))));
        let layout = output.join("fixture-preferences").join("layout.json");
        let init = result.clone();
        let window = match cx.open_window(
            scene_window(Bounds::centered(None, window_size, cx)),
            move |window, cx| {
                cx.new(|cx| {
                    window.resize(window_size);
                    let meeting = meeting::Screen::from_id(id)
                        .map(|_| meeting::Panel::new(Some(DIRECTORY_PATH.into())));
                    crate::fonts::register(cx.text_system()).expect("fixture fonts");
                    match Desktop::new_window(app.clone(), layout, meeting, window, cx) {
                        Ok(mut desktop) => {
                            desktop.appearance = presentation::Presentation {
                                theme: if light { "light" } else { "dark" },
                                animations: false,
                                ..Default::default()
                            };
                            desktop.companion.state.open = false;
                            desktop.companion.owner = model::Owner::current(&desktop.state);
                            desktop.apply_theme(cx);
                            Root(Some(desktop))
                        }
                        Err(error) => {
                            *init.borrow_mut() = Err(error);
                            Root(None)
                        }
                    }
                })
            },
        ) {
            Ok(window) => window,
            Err(error) => {
                *result.borrow_mut() = Err(format!("open fixture window: {error}"));
                cx.quit();
                return;
            }
        };
        cx.spawn(async move |cx| {
            let main: gpui::AnyWindowHandle = window.into();
            let shot = async {
                draw_scene(main, cx)?;
                window
                    .update(cx, |root, window, cx| {
                        if let Some(desktop) = root.0.as_mut() {
                            desktop.refresh(window, cx);
                            let destination = if id == 99 { 20 } else { id };
                            desktop.open_screen_destination(destination, window, cx);
                            if let Some(variant) = &providers {
                                for action in provider_actions(variant) {
                                    desktop.handle(Action::Management(action), window, cx);
                                }
                            }
                            if id == 40 {
                                desktop.companion.selected_source = Some("ses_child_build".into());
                            }
                            if id == 97 {
                                desktop.files_panel.diff_layout = crate::files::DiffLayout::Split;
                            }
                            cx.notify();
                        }
                    })
                    .map_err(|error| error.to_string())?;
                for _ in 0..4 {
                    cx.background_executor()
                        .timer(Duration::from_millis(250))
                        .await;
                    window
                        .update(cx, |root, window, cx| {
                            if let Some(desktop) = root.0.as_mut() {
                                desktop.refresh(window, cx);
                                cx.notify();
                            }
                        })
                        .map_err(|error| error.to_string())?;
                    draw_scene(main, cx)?;
                }
                if id == 18 {
                    window
                        .update(cx, |_, window, cx| {
                            let part = GEOMETRY.with(|geometry| {
                                geometry.borrow().as_ref().and_then(|rects| {
                                    rects
                                        .iter()
                                        .find(|(name, _)| {
                                            name.starts_with("part-")
                                                && !name.starts_with("part-detail-")
                                                && name.ends_with("-frame")
                                        })
                                        .map(|(_, rect)| *rect)
                                })
                            });
                            if let Some([x, y, width, height]) = part {
                                click_at(window, cx, x + width / 2., y + height / 2.);
                                cx.notify();
                            }
                        })
                        .map_err(|error| error.to_string())?;
                    draw_scene(main, cx)?;
                }
                if id == 33 {
                    window
                        .update(cx, |root, _, cx| {
                            if let Some(desktop) = root.0.as_mut() {
                                desktop.live.ink.strokes = vec![editor_line_ring()];
                                cx.notify();
                            }
                        })
                        .map_err(|error| error.to_string())?;
                    draw_scene(main, cx)?;
                }
                let opened = cx.update(|cx| {
                    cx.windows()
                        .into_iter()
                        .find(|handle| handle.window_id() != main.window_id())
                });
                let target = opened.unwrap_or(main);
                if target.window_id() != main.window_id() {
                    cx.update_window(target, |_, window, _| window.resize(window_size))
                        .map_err(|error| error.to_string())?;
                    cx.background_executor()
                        .timer(Duration::from_millis(500))
                        .await;
                }
                draw_scene(target, cx)?;
                if id == 46 {
                    window
                        .update(cx, |root, _, cx| {
                            if let Some(host) =
                                root.0.as_mut().and_then(|desktop| desktop.voice.lab.as_mut())
                            {
                                host.lab.error = Some("End voice chat or Live control before playing a sample. Changes apply on the next connection.".into());
                                cx.notify();
                            }
                        })
                        .map_err(|error| error.to_string())?;
                    draw_scene(target, cx)?;
                }
                let notice = window
                    .update(cx, |root, _, _| {
                        root.0.as_ref().and_then(|desktop| desktop.notice.clone())
                    })
                    .map_err(|error| error.to_string())?;
                let image = cx
                    .update_window(target, |_, window, _| window.render_to_image())
                    .map_err(|error| error.to_string())?
                    .map_err(|error| error.to_string())?;
                let image = if matches!(id, 31..=33 | 43) {
                    OVERLAY_HIDDEN.set(true);
                    window
                        .update(cx, |_, _, cx| cx.notify())
                        .map_err(|error| error.to_string())?;
                    draw_scene(target, cx)?;
                    let page = cx
                        .update_window(target, |_, window, _| window.render_to_image())
                        .map_err(|error| error.to_string())?
                        .map_err(|error| error.to_string())?;
                    over_desktop!(image, page)
                } else {
                    image
                };
                image
                    .save(output.join(format!("{stem}.png")))
                    .map_err(|error| error.to_string())?;
                let manifest = serde_json::json!({
                    "screen": id,
                    "appearance": if light { "light" } else { "dark" },
                    "state": "simulated",
                    "secondaryWindow": target.window_id() != main.window_id(),
                    "notice": notice,
                    "requestedViewport": [width, height],
                    "rasterSize": [image.width(), image.height()],
                    "geometry": GEOMETRY.with(|geometry| geometry.borrow().clone()),
                });
                fs::write(output.join(format!("{stem}.json")), manifest.to_string())
                    .map_err(|error| error.to_string())
            }
            .await;
            *result.borrow_mut() = shot;
            cx.update(|cx| cx.quit());
        })
        .detach();
    });
    outcome.replace(Ok(()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decision_rows_carry_their_own_request_and_other_pages_carry_none() {
        let pending = |id| match state(id).chat.requests {
            Read::Ready(read) => read.value.len(),
            _ => usize::MAX,
        };
        assert_eq!([88, 89, 93, 61].map(pending), [5, 1, 1, 0]);
    }
}
