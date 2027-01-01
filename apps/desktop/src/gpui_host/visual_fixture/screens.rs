use super::*;

const DIRECTORY_PATH: &str = "/workspace/ycoding";

struct Screens {
    state: RefCell<Arc<State>>,
    unexpected: std::cell::Cell<bool>,
}

impl Screens {
    fn new(state: State) -> Self {
        Self {
            state: RefCell::new(Arc::new(state)),
            unexpected: std::cell::Cell::new(false),
        }
    }
}

impl Application for Screens {
    fn submit(&self, intent: Intent) -> Result<(), &'static str> {
        let mut snapshot = self.state.borrow_mut();
        match intent {
            Intent::Send(_)
            | Intent::RetrySend(_)
            | Intent::Stop { .. }
            | Intent::SwitchModel { .. }
            | Intent::AutoModel { .. }
            | Intent::SelectSession { .. }
            | Intent::Answer(_) => self.unexpected.set(true),
            Intent::Show(page) => {
                let state = Arc::make_mut(&mut snapshot);
                if page == Page::Projects {
                    state.project_home.show_overview();
                }
                state.page = page;
            }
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
        self.state.borrow().clone()
    }
    fn drain_attention(&self) -> (ui::Connection, Vec<serde_json::Value>) {
        (self.state.borrow().connection.clone(), Vec::new())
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
                ("deviceID", text("dev_sample")),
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
        32 | 33 | 46 => Status::Active {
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

fn context_window(state: &mut State) {
    use serde_json::json;
    let response = |step: u64, used: u64| {
        json!({
            "type": "assistant", "id": format!("response-{step}"),
            "model": {"providerID":"fixture-provider", "id":"fixture-model"},
            "time": {"created": step * 1000, "completed": step * 1000 + 900},
            "diagnostics": {"contextUsed": used, "contextLimit": 500_000}
        })
    };
    let mut latest = response(12, 275_000);
    latest["diagnostics"]["contextBreakdown"] = json!({
        "system": 19_000, "tools": 25_000, "user": 36_000, "assistant": 62_000,
        "reasoning": 13_000, "toolCalls": 74_000, "other": 46_000
    });
    let messages = [
        response(1, 61_000),
        response(2, 86_000),
        response(3, 118_000),
        response(4, 124_000),
        response(5, 153_000),
        response(6, 210_000),
        response(7, 239_000),
        json!({"type":"compaction", "jobID":"compact-8", "status":"completed",
            "time":{"completed":8_000}, "metrics":{"inputTokens":239_000,"retainedTokens":135_000}}),
        response(9, 158_000),
        response(10, 187_000),
        response(11, 232_000),
        latest,
    ];
    state.chat.context = Read::Ready(ui::AtRevision {
        revision: 1,
        value: model::context_report(&messages).expect("valid context history"),
    });
}

fn child_context(state: &mut State) {
    let report = match &state.chat.context {
        Read::Ready(read) => read.value.clone(),
        _ => None,
    };
    if let Some(companion) = &mut state.companion {
        companion.activity = Read::Ready(crate::workspace::Activity {
            children: vec![crate::workspace::Child {
                run: None,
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
        14 | 15 | 41 => context_window(state),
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
        28..=30 => pages::connected(Page::Settings),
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
        23 | 28..=30 | 42 | 46 | 112 => Scene::MeetingSetup.state().meeting,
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
    if matches!(id, 31..=33 | 43 | 46 | 48 | 116) {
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

async fn press_more_control(
    window: gpui::WindowHandle<Root>,
    cx: &mut gpui::AsyncApp,
    id: &str,
) -> Result<(), String> {
    let [x, y, w, h] = probe(id).ok_or_else(|| format!("Missing {id}"))?;
    cx.update_window(window.into(), |_, window, cx| {
        let size = window.viewport_size();
        if w < 24.
            || h < 24.
            || x < 0.
            || y < 0.
            || px(x + w) > size.width
            || px(y + h) > size.height
        {
            return Err(format!("{id} outside the window: {x},{y} {w}x{h}"));
        }
        click_at(window, cx, x + w / 2., y + h / 2.);
        Ok(())
    })
    .map_err(|e| e.to_string())??;
    real_backend::settle_frames(window, cx, 2).await;
    draw_scene(window.into(), cx)
}

async fn idle_running_journey(
    window: gpui::WindowHandle<Root>,
    cx: &mut gpui::AsyncApp,
    source: &Screens,
    output: &std::path::Path,
) -> Result<Geometry, String> {
    press_more_control(window, cx, "composer-destination-13").await?;
    let check = |cx: &mut gpui::AsyncApp| {
        window
            .update(cx, |root, window, _| {
                let d = root.0.as_ref().ok_or("Missing Desktop")?;
                if window.is_window_active()
                    || activation_requests() != 0
                    || source.unexpected.get()
                    || d.state.chat.selected_session.as_deref() != Some(SESSION_ID)
                    || d.state
                        .chat
                        .session
                        .as_ref()
                        .is_none_or(|s| s.running || s.waiting)
                    || d.screen_index.review_at.is_some()
                    || d.state.page != Page::Chat
                {
                    return Err(
                        "Idle Running changed the owner, review state or sent a command".to_owned(),
                    );
                }
                Ok(d.visible_companion_tab())
            })
            .map_err(|e| e.to_string())?
    };
    let tab = check(cx)?;
    if tab != model::Tab::Running
        || probe("companion-running-team").is_none()
        || probe("companion-running-projects").is_none()
        || probe("activity-recent").is_some()
    {
        return Err(format!(
            "More → Running in an idle Session opened {tab:?} instead of the empty Running dock"
        ));
    }
    press_more_control(window, cx, "composer-more").await?;
    let menu = GEOMETRY
        .with(|g| g.borrow().clone())
        .ok_or("Missing idle Running layout")?;
    window
        .update(cx, |_, window, _| window.render_to_image())
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())?
        .save(output)
        .map_err(|e| e.to_string())?;
    real_backend::script_key("escape", window, cx).await?;
    if check(cx)? != model::Tab::Running
        || probe("composer-menu").is_some()
        || probe("companion-running-team").is_none()
    {
        return Err("Script Escape must dismiss only More over the idle Running dock".into());
    }
    press_more_control(window, cx, "composer-more").await?;
    if probe("composer-menu").is_none() {
        return Err("More did not reopen after Escape".into());
    }
    press_more_control(window, cx, "composer-more").await?;
    press_more_control(window, cx, "companion-close").await?;
    press_more_control(window, cx, "composer-more").await?;
    press_more_control(window, cx, "composer-destination-5").await?;
    if check(cx)? != model::Tab::Activity
        || probe("activity-recent").is_none()
        || probe("companion-tab-Running").is_some()
        || probe("companion-running-team").is_some()
    {
        return Err("Empty Running leaked into ordinary Activity".into());
    }
    Ok(menu)
}

async fn more_journey(
    window: gpui::WindowHandle<Root>,
    cx: &mut gpui::AsyncApp,
    source: &Screens,
    output: &std::path::Path,
) -> Result<Vec<serde_json::Value>, String> {
    use crate::atelier::View;
    use gpui::{KeyDownEvent, KeyUpEvent, Keystroke, PlatformInput};
    const TEXT: &str = "Keep this draft · ร่างงาน 🪶";
    fs::create_dir(output).map_err(|e| e.to_string())?;
    let capture = |cx: &mut gpui::AsyncApp, name: &str| {
        window
            .update(cx, |_, window, _| window.render_to_image())
            .map_err(|e| e.to_string())?
            .map_err(|e| e.to_string())?
            .save(output.join(format!("{name}.png")))
            .map_err(|e| e.to_string())?;
        GEOMETRY
            .with(|g| g.borrow().clone())
            .ok_or_else(|| format!("Missing {name} layout"))
    };
    let dismiss = |cx: &mut gpui::AsyncApp| {
        cx.update_window(window.into(), |_, window, cx| {
            let keystroke = Keystroke::parse("escape").unwrap();
            window.dispatch_event(
                PlatformInput::KeyDown(KeyDownEvent {
                    keystroke: keystroke.clone(),
                    is_held: false,
                    prefer_character_input: false,
                }),
                cx,
            );
            window.dispatch_event(PlatformInput::KeyUp(KeyUpEvent { keystroke }), cx);
        })
        .map_err(|e| e.to_string())
    };
    let check = |cx: &mut gpui::AsyncApp, focus: bool| {
        window.update(cx, |root, window, cx| {
            let d = root.0.as_ref().ok_or("Missing Desktop")?;
            if window.is_window_active() || activation_requests() != 0 || source.unexpected.get()
                || d.state.chat.selected_session.as_deref() != Some(SESSION_ID)
                || d.composer.text() != TEXT || d.draft.text() != TEXT
                || d.composer.selection() != (5, 4)
                || (focus && (!d.composer.focus_handle(cx).is_focused(window) || !d.composer.is_native_first_responder())) {
                return Err(format!("More changed the owner, draft, selection, focus or sent a command: {:?} on {:?}, selection {:?}, editor focus {}, first responder {}, unexpected {}", d.state.page, d.atelier_view, d.composer.selection(), d.composer.focus_handle(cx).is_focused(window), d.composer.is_native_first_responder(), source.unexpected.get()));
            }
            Ok((d.atelier_view.label(), d.state.page))
        }).map_err(|e| e.to_string())?
    };
    dismiss(cx)?;
    real_backend::settle_frames(window, cx, 2).await;
    window
        .update(cx, |root, window, cx| {
            let d = root.0.as_mut().ok_or("Missing Desktop")?;
            if d.composer_menu.is_some() || probe("composer-menu").is_some() {
                return Err("Escape did not dismiss the indexed More menu");
            }
            window.focus(&d.composer.focus_handle(cx), cx);
            if !d.composer.set_text(TEXT) || !d.composer.set_selection(5, 4) {
                return Err("Could not select part of the native draft");
            }
            d.read_composer();
            Ok(())
        })
        .map_err(|e| e.to_string())??;
    real_backend::settle_frames(window, cx, 2).await;
    check(cx, true)?;
    let mut results = Vec::new();
    for view in View::ALL {
        let tab = format!("atelier-view-{}", view.label());
        for (id, target) in [
            (4, "quick-panel-sessions"),
            (7, "projects-new"),
            (5, "activity-recent"),
            (13, "companion-running-projects"),
            (22, "screen-22-file-review"),
            (21, "companion-changes-view"),
            (14, "companion-context-footer"),
            (16, "usage-dock-context-link"),
            (6, "quick-panel-settings"),
            (20, "inline-artifact-viewer"),
        ] {
            press_more_control(window, cx, &tab).await?;
            if check(cx, false)? != (view.label(), Page::Chat) {
                return Err(format!("{tab} did not select the requested workspace"));
            }
            press_more_control(window, cx, "composer-more").await?;
            if !window
                .update(cx, |root, window, _| {
                    root.0
                        .as_ref()
                        .is_some_and(|d| d.composer_menu_focus.is_focused(window))
                })
                .map_err(|e| e.to_string())?
            {
                return Err(format!(
                    "{tab}: the first More action did not receive focus"
                ));
            }
            press_more_control(window, cx, &format!("composer-destination-{id}")).await?;
            let (opened, page) = check(cx, false)?;
            if probe("composer-menu").is_some()
                || probe(target).is_none()
                || (page == Page::Projects) != (id == 7)
                || probe("workbench-inspector").is_some() != (id != 7)
            {
                return Err(format!(
                    "{tab} → {id}: expected {target} alone, got {page:?} / {opened}"
                ));
            }
            if id == 7 && probe("composer-dock").is_some() {
                return Err("Projects left the Chat composer mounted".into());
            }
            let frame = format!("{}-{id:02}", view.label());
            let geometry = capture(cx, &frame)?;
            let checked = if id == 7 {
                press_more_control(window, cx, &tab).await?;
                None
            } else {
                press_more_control(window, cx, "composer-more").await?;
                if probe("composer-menu").is_none() {
                    return Err(format!("{tab} → {id}: could not reopen More"));
                }
                let marked = capture(cx, &format!("{frame}-menu"))?;
                dismiss(cx)?;
                real_backend::settle_frames(window, cx, 2).await;
                check(cx, true)?;
                if probe("composer-menu").is_some() || probe(target).is_none() {
                    return Err(format!("{tab} → {id}: Escape did not dismiss just More"));
                }
                let close = if matches!(id, 4 | 6) {
                    "workbench-inspector-close"
                } else {
                    "companion-close"
                };
                press_more_control(window, cx, close).await?;
                Some(marked)
            };
            let (back, page) = check(cx, false)?;
            if page != Page::Chat
                || probe(target).is_some()
                || probe("workbench-inspector").is_some()
                || probe("composer-dock").is_none()
            {
                return Err(format!(
                    "{tab} → {id}: destination did not close back to chat"
                ));
            }
            results.push(
                serde_json::json!({"from":view.label(),"screen":id,"opened":opened,"back":back,
                    "frame":frame,"geometry":geometry,"menuGeometry":checked}),
            );
        }
    }
    for (id, target) in [
        (4, "quick-panel-sessions"),
        (20, "inline-artifact-viewer"),
        (22, "screen-22-file-review"),
    ] {
        press_more_control(window, cx, "atelier-view-Timeline").await?;
        if check(cx, false)? != ("Timeline", Page::Chat) {
            return Err(format!(
                "Timeline not selected before index jump to #{id:02}"
            ));
        }
        window
            .update(cx, |root, window, cx| {
                let d = root.0.as_mut().ok_or("Missing Desktop")?;
                d.handle(
                    Action::ScreenIndex(screen_index::Action::Step(id)),
                    window,
                    cx,
                );
                Ok::<_, String>(())
            })
            .map_err(|e| e.to_string())??;
        real_backend::settle_frames(window, cx, 2).await;
        if check(cx, false)? != ("Focus", Page::Chat)
            || probe(target).is_none()
            || probe("review-open-index").is_none()
        {
            return Err(format!(
                "Explicit Screen index jump did not open #{id:02} in Focus"
            ));
        }
    }
    Ok(results)
}

pub(super) fn capture(name: &str, output: PathBuf, viewport: Option<&str>) -> Result<(), String> {
    let (number, light) = name
        .strip_suffix("-daylight")
        .map_or((name, false), |number| (number, true));
    let journey = number == "38-journey";
    let idle_running = number == "38-idle";
    let number = if journey || idle_running {
        "38"
    } else {
        number
    };
    let (number, from_projects) = number
        .strip_suffix("-from-projects")
        .map_or((number, false), |number| (number, true));
    let (number, review) = number
        .strip_suffix("-review")
        .map_or((number, from_projects), |number| (number, true));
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
        MIRROR_COMPOSER.set(!journey && !idle_running);
        cx.set_reduce_motion(true);
        motion::set_clock(Some(Duration::ZERO));
        super::seal();
        shell::fix_clock(HOME_HOUR, HOME_NOW);
        cx.set_quit_mode(QuitMode::Explicit);
        let mut initial = state(id);
        if from_projects {
            initial.page = Page::Projects;
        }
        if review && id == 83 {
            initial.projects = Read::Ready(ui::AtRevision {
                revision: 1,
                value: Vec::new(),
            });
            initial.project_home = Default::default();
        }
        if idle_running {
            idle(&mut initial);
            if let Read::Ready(rail) = &mut initial.sessions {
                for row in &mut rail.value.items {
                    row.running = false;
                    row.waiting = false;
                }
            }
            let panel = initial.companion.as_mut().expect("fixture companion");
            panel.activity = Read::Ready(workspace::Activity {
                children: Vec::new(),
                shells: Vec::new(),
                total: 0,
                active_total: 0,
                subagent_next: None,
                unattributed_shell_count: 0,
            });
        }
        if let Some(variant) = &providers {
            provider_variant(&mut initial, variant);
        }
        let source = Rc::new(Screens::new(initial));
        let app = source.clone();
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
                let closed = if id == 38 {
                    real_backend::settle_frames(window, cx, 3).await;
                    draw_scene(main, cx)?;
                    GEOMETRY.with(|geometry| geometry.borrow().clone())
                } else {
                    None
                };
                window
                    .update(cx, |root, window, cx| {
                        if let Some(desktop) = root.0.as_mut() {
                            desktop.refresh(window, cx);
                            if review {
                                desktop.handle(
                                    Action::ScreenIndex(screen_index::Action::Step(id)),
                                    window,
                                    cx,
                                );
                            } else {
                                desktop.open_screen_destination(id, window, cx);
                            }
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
                if review && id == 83 {
                    for next in 84..=86 {
                        if probe("projects-empty-back").is_none() {
                            return Err(format!("Lost the empty project page before #{next}"));
                        }
                        let epoch = source.snapshot().project_home.overview_epoch;
                        window
                            .update(cx, |root, window, cx| {
                                let desktop = root.0.as_mut().unwrap();
                                desktop.handle(
                                    Action::ScreenIndex(screen_index::Action::Step(next)),
                                    window,
                                    cx,
                                );
                            })
                            .map_err(|e| e.to_string())?;
                        draw_scene(main, cx)?;
                        real_backend::settle_frames(window, cx, 2).await;
                        if probe("projects-empty-back").is_none()
                            || probe(&format!("session-library-rail-page-{next}")).is_none()
                            || source.snapshot().project_home.overview_epoch != epoch
                        {
                            return Err(format!("#{next} navigated back to the Projects overview"));
                        }
                    }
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
                        .update(cx, |root, window, cx| {
                            let desktop = root.0.as_mut().ok_or("Missing Voice window")?;
                            if !desktop.live_holds_voice() {
                                return Err("Voice contention requires an active owner");
                            }
                            desktop.voice_action(
                                voice::Action::Lab(voice_lab::Action::Preview),
                                window,
                                cx,
                            );
                            let host = desktop.voice.lab.as_ref().ok_or("Voice recovery closed")?;
                            if !host.lab.has_retryable_audition()
                                || host.lab.error_kind != Some(crate::voice_audio::ErrorKind::Busy)
                                || host.lab.playing().is_some()
                            {
                                return Err("The active owner did not block the preview");
                            }
                            cx.notify();
                            Ok(())
                        })
                        .map_err(|error| error.to_string())??;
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
                let mut manifest = serde_json::json!({
                    "screen": id,
                    "appearance": if light { "light" } else { "dark" },
                    "state": "simulated",
                    "secondaryWindow": target.window_id() != main.window_id(),
                    "notice": notice,
                    "requestedViewport": [width, height],
                    "rasterSize": [image.width(), image.height()],
                    "geometry": GEOMETRY.with(|geometry| geometry.borrow().clone()),
                });
                if let Some(closed) = closed {
                    manifest["closedGeometry"] = serde_json::json!(closed);
                }
                if idle_running {
                    let file = output.join(format!("{stem}-running.png"));
                    manifest["runningGeometry"] =
                        serde_json::json!(idle_running_journey(window, cx, &source, &file).await?);
                }
                if journey {
                    let frames = format!("{stem}-routes");
                    manifest["routes"] = serde_json::json!(
                        more_journey(window, cx, &source, &output.join(&frames)).await?
                    );
                    manifest["routeDirectory"] = frames.into();
                }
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
    fn numbered_usage_breakdowns_keep_their_group_and_source_identity() {
        use crate::usage::{Control, View};
        let screens = Screens::new(state(117));
        for (id, label, session) in [
            (118, "openai/gpt-5.4-codex", None),
            (119, "2027-01-09", None),
            (120, "2027-01-15T06:00 UTC", None),
            (121, "2026-11", None),
            (122, "Harden relay reconnect backoff", Some("ses_relay")),
            (123, "Release train", None),
            (124, "01-09", None),
            (125, "build", None),
            (126, "Prompt 1", Some("ses_relay")),
            (127, "ses_relay", Some("ses_relay")),
        ] {
            let view = View::for_screen(id).unwrap();
            screens
                .submit(Intent::Usage(Control::Select(view)))
                .unwrap();
            let snapshot = screens.snapshot();
            assert_eq!(snapshot.usage_query.view, view);
            let Read::Ready(report) = &snapshot.usage else {
                panic!("{id}: no fixture report");
            };
            let bar = &report.value.bars[0];
            assert_eq!(bar.label, label, "{id}: bar");
            assert_eq!(bar.session_id.as_deref(), session, "{id}: source");
            if view == View::Tasks {
                assert_eq!(report.value.rows[0].label, "Total (inclusive)");
                assert_eq!(report.value.rows[1].label, "ses_relay (inclusive)");
                assert_eq!(report.value.task_links[0].session, "ses_relay");
            } else if view != View::Stats {
                assert_eq!(report.value.rows[1].label, label, "{id}: row");
            }
            if view == View::Projects {
                assert_eq!(bar.key.as_deref(), Some("cgrp_release"));
            }
        }
        screens
            .submit(Intent::Usage(Control::Select(View::Models)))
            .unwrap();
        screens.submit(Intent::Usage(Control::CycleGroup)).unwrap();
        let snapshot = screens.snapshot();
        assert_eq!(snapshot.usage_query.group_key(), Some("provider"));
        let Read::Ready(report) = &snapshot.usage else {
            panic!("missing provider grouping");
        };
        assert_eq!(report.value.bars[0].label, "openai");
    }

    #[test]
    fn numbered_file_previews_exercise_the_split_and_unified_renderer() {
        for screen in [97, 98] {
            let Read::Ready(files) = state(screen).chat.files else {
                panic!("{screen}: no captured changes")
            };
            assert_eq!(files.value.len(), 2);
            for file in files.value {
                let patch = model::patch::parse(&file.patch)
                    .unwrap_or_else(|| panic!("{screen}: raw patch fallback for {}", file.path));
                assert!(!patch.split.is_empty() && !patch.unified.is_empty());
                if file.deletions > 0 && file.additions > 0 {
                    assert!(patch.split.len() < patch.unified.len());
                }
            }
        }
    }

    #[test]
    fn numbered_contexts_share_one_recorded_marker_with_adjacent_responses() {
        for screen in [14, 15, 41] {
            let Read::Ready(read) = state(screen).chat.context else {
                panic!("missing context")
            };
            let report = read.value.expect("context report");
            assert_eq!(report.history.len(), 12);
            let point = &report.history[7];
            assert!(point.is_compaction());
            assert_eq!(point.job_id.as_deref(), Some("compact-8"));
            assert_eq!(point.compaction_tokens, Some((239_000, 135_000)));
            assert_eq!(report.history[6].used, Some(239_000));
            assert_eq!(report.history[8].used, Some(158_000));
            assert_eq!(report.history[11].used, Some(report.used));
            assert!(!report.history[11].is_compaction());
        }
    }

    #[test]
    fn numbered_voice_setup_does_not_require_a_session_or_meeting() {
        for screen in [28, 29, 30] {
            let state = state(screen);
            assert!(state.chat.selected_session.is_none() && state.chat.session.is_none());
            assert!(state.meeting.room.is_none());
            assert_eq!(state.page, Page::Settings);
        }
    }

    #[test]
    fn decision_rows_carry_their_own_request_and_other_pages_carry_none() {
        let pending = |id| match state(id).chat.requests {
            Read::Ready(read) => read.value.len(),
            _ => usize::MAX,
        };
        assert_eq!([88, 89, 93, 61].map(pending), [5, 1, 1, 0]);
    }
}
