use super::*;
use crate::client::{Cancellation, Client, ClientError, ClientEvent, ClientFuture};
use std::sync::Mutex;
use ycoding_protocol::{
    OPERATIONS,
    domain_json::{self, Domain},
    v5,
};

const SESSION: &str = "ses_12345678-1234-4abc-8def-123456789abc";
const GENERATION: &str = "cf3aa01e-85ca-42fd-af3a-dd706075cb34";
const OTHER: &str = "04a77723-36c4-4cbf-9a5a-9b83f665c123";
const PIXEL: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+ip1sAAAAASUVORK5CYII=";

fn owner() -> Owner {
    Owner {
        revision: 7,
        session: Session {
            id: SESSION.into(),
            directory: "/synthetic".into(),
            workspace_id: None,
            parent_id: None,
            btw: false,
            standalone: false,
        },
    }
}

fn pending() -> Status {
    Status::Pending {
        platform: Platform::Macos,
        generation: Generation(GENERATION.into()),
    }
}

fn active(generation: Generation) -> Status {
    Status::Active {
        platform: Platform::Macos,
        generation,
        label: "Synthetic target".into(),
    }
}

fn domain(value: Value) -> Domain {
    ycoding_client::from_json(parse_json(&value.to_string()).unwrap())
}

fn assert_status(call: Option<Call>) -> Call {
    let Some(call @ Call::Status) = call else {
        panic!("expected status read")
    };
    call
}

#[test]
fn pending_grants_can_be_revoked_without_reading_preview() {
    let mut flow = Flow::new(owner(), true);
    assert!(!flow.view.visible());
    let call = assert_status(flow.next());
    flow.finish(call, Output::Status(Ok((Status::Unavailable, None))));
    assert!(flow.view.can_request());
    assert!(!flow.view.visible());
    flow.command(Command::Request(Request::Macos));
    assert!(flow.view.visible());
    let call = flow.next().unwrap();
    assert!(matches!(
        call,
        Call::Mutation(Command::Request(Request::Macos))
    ));
    flow.finish(call, Output::Mutation(Ok(())));
    let call = assert_status(flow.next());
    flow.finish(call, Output::Status(Ok((pending(), None))));

    let generation = Generation(GENERATION.into());
    flow.command(Command::Reveal(generation.clone()));
    flow.command(Command::Resume(generation.clone()));
    flow.command(Command::Stop(Generation(OTHER.into())));
    assert!(flow.next().is_none());
    flow.command(Command::Stop(generation.clone()));
    flow.command(Command::Stop(generation.clone()));
    let call = flow.next().unwrap();
    assert!(matches!(&call, Call::Mutation(Command::Stop(sent)) if *sent == generation));
    flow.finish(
        call,
        Output::Mutation(Err("Stop was not confirmed. Check the reported status.")),
    );
    assert!(
        flow.view
            .notice
            .unwrap()
            .starts_with("Stop was not confirmed")
    );
    let call = assert_status(flow.next());
    flow.finish(
        call,
        Output::Status(Err(WorkspaceError::Read("Unavailable"))),
    );
    assert!(flow.view.visible());
    flow.command(Command::Refresh);
    assert!(!flow.view.visible());
    assert_status(flow.next());
}

#[test]
fn preview_requires_explicit_reveal_and_discards_stale_event_generations() {
    let generation = Generation(GENERATION.into());
    let mut flow = Flow::new(owner(), true);
    let call = assert_status(flow.next());
    flow.finish(call, Output::Status(Ok((active(generation.clone()), None))));
    assert!(flow.next().is_none());
    flow.command(Command::Reveal(generation.clone()));
    let preview = flow.next().unwrap();
    assert!(matches!(&preview, Call::Preview(sent) if *sent == generation));

    let event = |session, generation| json!({"type":"session.interaction.changed","data":{"sessionID":session,"generation":generation}});
    assert!(owner().changed(Some(&event("ses_other", OTHER))).is_none());
    assert!(owner().changed(Some(&event(SESSION, "invalid"))).is_none());
    let newer = owner()
        .changed(Some(&event(SESSION, OTHER)))
        .flatten()
        .unwrap();
    flow.changed(Some(&newer));
    let pixels = image(
        decode(&json!({"mimeType":"image/png","base64":PIXEL,"width":1,"height":1})).unwrap(),
    )
    .unwrap();
    flow.finish(preview, Output::Preview(Some(Arc::new(pixels))));
    assert!(flow.view.revealed.is_none());
    assert!(matches!(flow.view.preview, Read::Unavailable));
    let call = assert_status(flow.next());
    flow.finish(call, Output::Status(Ok((active(newer.clone()), None))));
    assert!(flow.next().is_none());
    flow.command(Command::Reveal(newer.clone()));
    let preview = flow.next().unwrap();
    flow.command(Command::Hide(newer));
    flow.finish(preview, Output::Preview(None));
    assert!(matches!(flow.view.preview, Read::Unavailable));
    assert!(flow.next().is_none());
}

#[compio::test]
async fn stop_does_not_wait_for_an_in_flight_resume() {
    let generation = Generation(GENERATION.into());
    let mut flow = Flow::new(owner(), true);
    let call = assert_status(flow.next());
    flow.finish(
        call,
        Output::Status(Ok((
            Status::Paused {
                platform: Platform::Macos,
                generation: generation.clone(),
                label: "Fixture".into(),
                reason: PauseReason::Dialog,
            },
            None,
        ))),
    );
    flow.command(Command::Resume(generation.clone()));
    let resume = crate::runtime::spawn(std::future::pending::<()>());
    flow.flight = Some((1, flow.next().unwrap(), resume.abort_handle()));
    flow.command(Command::Stop(generation.clone()));
    assert!(!resume.is_finished());
    assert!(
        matches!(flow.next(), Some(Call::Mutation(Command::Stop(current))) if current == generation)
    );
    resume.abort();
}

struct ClientFixture {
    endpoint: Url,
    calls: Mutex<Vec<v5::Request>>,
}

impl Client for ClientFixture {
    fn origin(&self) -> Option<&Url> {
        Some(&self.endpoint)
    }

    fn read_attachment<'a>(
        &'a self,
        _: &'a str,
        _: &'a str,
        _: Cancellation,
    ) -> ClientFuture<'a, Result<crate::client::AttachmentAsset, ClientError>> {
        panic!("unexpected attachment request")
    }

    fn request(
        &self,
        request: v5::Request,
        _: Cancellation,
    ) -> ClientFuture<'_, Result<v5::Result, ClientError>> {
        self.calls.lock().unwrap().push(request.clone());
        let op = OPERATIONS
            .iter()
            .find(|op| op.operation_id == request.operation_id)
            .unwrap();
        let data = match op.diagnostic_name.as_str() {
            "session.interaction.status" => json!({"state":"unavailable"}),
            "session.interaction.request" => {
                json!({"state":"pending","platform":"macos","generation":GENERATION})
            }
            "session.interaction.preview" => {
                json!({"state":"ready","generation":GENERATION,"frame":{"mimeType":"image/png","base64":PIXEL,"width":1,"height":1}})
            }
            "session.interaction.resume" => {
                json!({"state":"active","platform":"macos","generation":GENERATION,"label":"Fixture"})
            }
            "session.interaction.control" => {
                json!({"state":"active","platform":"macos","generation":GENERATION,"label":"Fixture","control":"attended","task":{"intent":3,"pendingDecisions":0}})
            }
            "session.interaction.capabilities" => {
                json!({"capabilities":{"accessibility":"granted","screenRecording":"missing","helperAttended":"granted","extensionAttended":"unsupported"},"destinations":{"planner":{"kind":"local","name":"llama-server"},"visual":{"kind":"off"}},"machine":"Synthetic Mac"})
            }
            "session.interaction.stop" => {
                json!({"state":"stopped","platform":"macos","generation":GENERATION,"reason":"stopped","cleanup":"failed"})
            }
            other => panic!("unexpected {other}"),
        };
        let payload =
            domain_json::encode(&op.result_type, &domain(json!({"data":data})), 1024 * 1024)
                .unwrap();
        Box::pin(async move {
            Ok(v5::Result {
                request_id: request.request_id,
                operation_id: op.operation_id,
                settlement: op.settlement,
                outcome: Some(v5::result::Outcome::Success(v5::TypedPayload {
                    type_name: op.result_type.clone(),
                    payload,
                })),
            })
        })
    }

    fn next_event(
        &self,
        _: Cancellation,
    ) -> ClientFuture<'_, Result<Option<ClientEvent>, ClientError>> {
        panic!("unexpected subscription")
    }
    fn close(&self) -> ClientFuture<'_, Result<(), ClientError>> {
        Box::pin(async { Ok(()) })
    }
}

#[compio::test]
async fn native_interaction_calls_carry_the_exact_session_revision_and_generation() {
    let client = Arc::new(ClientFixture {
        endpoint: "http://127.0.0.1:1234".parse().unwrap(),
        calls: Mutex::new(vec![]),
    });
    let workspace = Workspace::default();
    workspace.connect(7, client.clone()).unwrap();
    let owner = owner();
    let generation = Generation(GENERATION.into());
    assert!(matches!(
        execute(&workspace, &owner, Call::Status).await,
        Output::Status(Ok((Status::Unavailable, Some(_))))
    ));
    let proposals = [
        (Request::Macos, json!({"platform":"macos"})),
        (
            Request::ChromeTab {
                explicit_mode: true,
            },
            json!({"platform":"chrome","mode":"tab"}),
        ),
        (
            Request::ChromeOwned {
                mode: OwnedMode::Owned,
                url: "https://owned.example.test".into(),
            },
            json!({"platform":"chrome","mode":"owned","url":"https://owned.example.test/"}),
        ),
    ];
    assert!(matches!(
        execute(
            &workspace,
            &owner,
            Call::Mutation(Command::Request(Request::ChromeOwned {
                mode: OwnedMode::Isolated,
                url: "https://isolated.example.test/target".into(),
            }))
        )
        .await,
        Output::Mutation(Err(_))
    ));
    for (proposal, _) in &proposals {
        assert!(matches!(
            execute(
                &workspace,
                &owner,
                Call::Mutation(Command::Request(proposal.clone()))
            )
            .await,
            Output::Mutation(Ok(()))
        ));
    }
    assert!(matches!(
        execute(&workspace, &owner, Call::Preview(generation.clone())).await,
        Output::Preview(Some(_))
    ));
    assert!(matches!(
        execute(&workspace, &owner, Call::Preview(Generation(OTHER.into()))).await,
        Output::Preview(None)
    ));
    assert!(matches!(
        execute(
            &workspace,
            &owner,
            Call::Mutation(Command::Resume(generation.clone()))
        )
        .await,
        Output::Mutation(Ok(()))
    ));
    assert!(matches!(
        execute(
            &workspace,
            &owner,
            Call::Mutation(Command::Stop(generation))
        )
        .await,
        Output::Mutation(Ok(()))
    ));
    assert!(matches!(
        execute(
            &workspace,
            &owner,
            Call::Mutation(Command::Stop(Generation(OTHER.into())))
        )
        .await,
        Output::Mutation(Err(_))
    ));
    assert!(matches!(
        execute(
            &workspace,
            &owner,
            Call::Mutation(Command::Request(Request::ChromeOwned {
                mode: OwnedMode::Owned,
                url: "https://user@synthetic.test".into()
            }))
        )
        .await,
        Output::Mutation(Err(_))
    ));
    let offsite = Arc::new(ClientFixture {
        endpoint: "https://synthetic.invalid".parse().unwrap(),
        calls: Mutex::new(vec![]),
    });
    workspace.connect(8, offsite.clone()).unwrap();
    assert!(matches!(
        execute(&workspace, &owner, Call::Status).await,
        Output::Status(Err(_))
    ));
    assert!(matches!(
        execute(
            &workspace,
            &Owner {
                revision: 8,
                ..owner
            },
            Call::Mutation(Command::Request(Request::Macos))
        )
        .await,
        Output::Mutation(Err(_))
    ));
    assert!(offsite.calls.lock().unwrap().is_empty());

    let fence = |id| json!({"generation":id});
    let expected = [
        ("status", json!({})),
        ("request", json!({"payload":proposals[0].1})),
        ("request", json!({"payload":proposals[1].1})),
        ("request", json!({"payload":proposals[2].1})),
        ("preview", json!({"query":fence(GENERATION)})),
        ("preview", json!({"query":fence(OTHER)})),
        ("resume", json!({"payload":fence(GENERATION)})),
        ("stop", json!({"payload":fence(GENERATION)})),
        ("stop", json!({"payload":fence(OTHER)})),
    ];
    let calls = client.calls.lock().unwrap();
    assert_eq!(calls.len(), expected.len());
    for (call, (name, mut expected)) in calls.iter().zip(expected) {
        assert!(call.request_id.starts_with("desktop-7-"));
        assert_eq!(call.scope.target, Some(session_scope(SESSION)));
        let op = OPERATIONS
            .iter()
            .find(|op| op.operation_id == call.operation_id)
            .unwrap();
        assert_eq!(op.diagnostic_name, format!("session.interaction.{name}"));
        expected["params"] = json!({"sessionID":SESSION});
        let expected_payload =
            domain_json::encode(&op.request_type, &domain(expected), 1024 * 1024).unwrap();
        assert_eq!(call.payload, expected_payload, "{name} request payload");
    }
}

#[test]
fn interaction_owner_excludes_archived_standalone_and_team_views() {
    let owner = owner();
    let mut state = State {
        page: Page::Chat,
        ..State::default()
    };
    state.connection.phase = crate::ui::ConnectionPhase::Ready {
        revision: owner.revision,
        version: "test".into(),
        pid: 1,
    };
    state.chat.tool_session = Some(owner.session.clone());
    state.chat.session = Some(crate::ui::SessionRow {
        id: SESSION.into(),
        title: "Fixture".into(),
        directory: Some("/synthetic".into()),
        parent_id: None,
        origin: None,
        activity: 0,
        archived: false,
        removed: false,
        pinned: false,
        ordinary: true,
        status_known: true,
        running: false,
        waiting: false,
    });
    assert_eq!(Owner::current(&state), Some(owner));
    state.chat.session.as_mut().unwrap().archived = true;
    assert!(Owner::current(&state).is_none());
    state.chat.session.as_mut().unwrap().archived = false;
    state.chat.tool_session.as_mut().unwrap().standalone = true;
    assert!(Owner::current(&state).is_none());
    state.chat.tool_session.as_mut().unwrap().standalone = false;
    state.page = Page::Team;
    assert!(Owner::current(&state).is_none());
}

fn ready(status: Status) -> Flow {
    let mut flow = Flow::new(owner(), true);
    let call = assert_status(flow.next());
    flow.finish(call, Output::Status(Ok((status, None))));
    flow
}

fn steer(generation: &Generation, text: &str) -> Command {
    Command::Steer {
        generation: generation.clone(),
        text: text.into(),
        spoken: false,
    }
}

#[compio::test]
async fn corrections_replace_unsent_ones_and_stop_control_cancels_them_without_waiting() {
    let generation = Generation(GENERATION.into());
    let mut flow = ready(active(generation.clone()));
    flow.command(steer(&generation, "Find the build settings"));
    let first = flow.next().unwrap();
    assert!(
        matches!(&first, Call::Steer(Correction { text, .. }) if text == "Find the build settings")
    );
    let sending = crate::runtime::spawn(std::future::pending::<()>());
    flow.flight = Some((1, first, sending.abort_handle()));
    flow.command(steer(&generation, "Actually, show me"));
    flow.command(steer(&generation, "Actually, just show me where it is"));
    assert!(flow.next().is_none(), "one mutation in flight per target");
    flow.command(Command::Stop(generation.clone()));
    assert!(
        matches!(flow.next(), Some(Call::Mutation(Command::Stop(sent))) if sent == generation),
        "Stop control is dispatched while a correction is still in flight"
    );
    flow.finish(
        Call::Mutation(Command::Stop(generation.clone())),
        Output::Mutation(Ok(())),
    );
    assert_status(flow.next());
    assert!(
        flow.next().is_none(),
        "queued corrections never outlive Stop"
    );
    sending.abort();
}

#[test]
fn only_the_latest_unsent_correction_is_sent_after_the_current_one() {
    let generation = Generation(GENERATION.into());
    let mut flow = ready(active(generation.clone()));
    flow.command(steer(&generation, "first"));
    let first = flow.next().unwrap();
    flow.command(steer(&generation, "second"));
    flow.command(steer(&generation, "third"));
    flow.command(steer(&Generation(OTHER.into()), "stale target"));
    flow.finish(first, Output::Mutation(Ok(())));
    let next = flow.next().unwrap();
    assert!(
        matches!(&next, Call::Steer(Correction { text, .. }) if text == "third"),
        "{:?}",
        matches!(next, Call::Status)
    );
}

#[compio::test]
async fn stop_action_bypasses_a_correction_and_takeover_needs_an_explicit_resume() {
    let generation = Generation(GENERATION.into());
    let mut flow = ready(active(generation.clone()));
    flow.command(Command::Resume(generation.clone()));
    assert!(flow.next().is_none(), "an active task cannot be resumed");
    flow.command(Command::Pause(generation.clone()));
    let pause = flow.next().unwrap();
    assert!(matches!(&pause, Call::Mutation(Command::Pause(sent)) if *sent == generation));
    assert_eq!(flow.view.busy, Some(Mutation::Pause));
    flow.finish(pause, Output::Mutation(Ok(())));
    let call = assert_status(flow.next());
    flow.finish(
        call,
        Output::Status(Ok((
            Status::Paused {
                platform: Platform::Macos,
                generation: generation.clone(),
                label: "Fixture".into(),
                reason: PauseReason::UserTakeover,
            },
            None,
        ))),
    );
    flow.command(steer(&generation, "Keep going"));
    let correction = flow.next().unwrap();
    let sending = crate::runtime::spawn(std::future::pending::<()>());
    flow.flight = Some((2, correction, sending.abort_handle()));
    flow.command(Command::StopAction(generation.clone()));
    assert!(
        matches!(flow.next(), Some(Call::Mutation(Command::StopAction(sent))) if sent == generation)
    );
    assert_eq!(flow.view.busy, Some(Mutation::StopAction));
    sending.abort();
}

#[test]
fn live_control_starts_only_from_an_idle_local_status() {
    let generation = Generation(GENERATION.into());
    let mut flow = ready(active(generation.clone()));
    flow.command(Command::Live(
        Request::Macos,
        crate::live_control::Mode::WorkWithMe,
    ));
    assert!(flow.next().is_none());
    let mut flow = ready(Status::Unavailable);
    flow.command(Command::Live(
        Request::Macos,
        crate::live_control::Mode::ShowMe,
    ));
    assert!(matches!(
        flow.next(),
        Some(Call::Mutation(Command::Live(
            Request::Macos,
            crate::live_control::Mode::ShowMe
        )))
    ));
    let mut remote = Flow::new(owner(), false);
    let call = assert_status(remote.next());
    remote.finish(call, Output::Status(Ok((Status::Unavailable, None))));
    remote.command(Command::Live(
        Request::Macos,
        crate::live_control::Mode::WorkWithMe,
    ));
    assert!(
        remote.next().is_none(),
        "a remote backend cannot start a grant"
    );
}

#[compio::test]
async fn live_control_calls_use_the_contract_operations_and_payloads() {
    let client = Arc::new(ClientFixture {
        endpoint: "http://127.0.0.1:1234".parse().unwrap(),
        calls: Mutex::new(vec![]),
    });
    let workspace = Workspace::default();
    workspace.connect(7, client.clone()).unwrap();
    let owner = owner();
    let generation = Generation(GENERATION.into());
    let mutate = |command| execute(&workspace, &owner, Call::Mutation(command));
    for command in [
        Command::Live(Request::Macos, crate::live_control::Mode::WorkWithMe),
        Command::Live(
            Request::ChromeTab {
                explicit_mode: true,
            },
            crate::live_control::Mode::ShowMe,
        ),
        Command::Steer {
            generation: generation.clone(),
            text: "Actually, just show me".into(),
            spoken: true,
        },
        Command::Pause(generation.clone()),
        Command::StopAction(generation.clone()),
    ] {
        let call = if matches!(command, Command::Steer { .. }) {
            let mut flow = ready(active(generation.clone()));
            flow.command(command);
            flow.next().unwrap()
        } else {
            Call::Mutation(command)
        };
        assert!(matches!(
            execute(&workspace, &owner, call).await,
            Output::Mutation(Ok(()))
        ));
    }
    assert!(matches!(
        mutate(Command::Pause(Generation(OTHER.into()))).await,
        Output::Mutation(Err("Pause was not confirmed. Check the reported status."))
    ));
    let capabilities = execute(&workspace, &owner, Call::Capabilities).await;
    assert!(matches!(
        execute(&workspace, &owner, Call::Inhibit(generation.clone())).await,
        Output::Mutation(Ok(()))
    ));
    let Output::Capabilities(Some(report)) = capabilities else {
        panic!("capabilities were not read")
    };
    assert_eq!(
        report.access(crate::live_control::Capability::ScreenRecording),
        crate::live_control::Access::Missing
    );
    assert_eq!(report.machine.as_deref(), Some("Synthetic Mac"));
    let control = |action: &str| json!({"generation":GENERATION,"action":action});
    let expected = [
        (
            "request",
            json!({"payload":{"platform":"macos","control":"attended"}}),
        ),
        (
            "request",
            json!({"payload":{"platform":"chrome","mode":"tab","control":"show_me"}}),
        ),
        (
            "control",
            json!({"payload":{"generation":GENERATION,"action":"steer","text":"Actually, just show me","source":"spoken"}}),
        ),
        ("control", json!({"payload":control("pause")})),
        ("control", json!({"payload":control("stop_action")})),
        (
            "control",
            json!({"payload":{"generation":OTHER,"action":"pause"}}),
        ),
        ("capabilities", json!({})),
        ("control", json!({"payload":control("inhibit")})),
    ];
    let calls = client.calls.lock().unwrap();
    assert_eq!(calls.len(), expected.len());
    for (call, (name, mut expected)) in calls.iter().zip(expected) {
        let op = OPERATIONS
            .iter()
            .find(|op| op.operation_id == call.operation_id)
            .unwrap();
        assert_eq!(op.diagnostic_name, format!("session.interaction.{name}"));
        expected["params"] = json!({"sessionID":SESSION});
        if expected["payload"]["action"] == "steer" {
            let sent: Value = serde_json::from_str(&ycoding_schema::stringify_json(
                &ycoding_client::to_json(
                    domain_json::decode(&op.request_type, &call.payload).unwrap(),
                )
                .unwrap(),
            ))
            .unwrap();
            let key = sent["payload"]["requestID"].as_str().unwrap();
            assert!(
                key.starts_with("steer_") && key.len() == 42,
                "each correction names itself"
            );
            expected["payload"]["requestID"] = json!(key);
        }
        let expected_payload =
            domain_json::encode(&op.request_type, &domain(expected), 1024 * 1024).unwrap();
        assert_eq!(call.payload, expected_payload, "{name} request payload");
    }
}

#[test]
fn speech_onset_inhibits_the_controlled_target_without_holding_back_its_correction() {
    let generation = Generation(GENERATION.into());
    let mut flow = ready(active(generation.clone()));
    flow.command(Command::Inhibit(Generation(OTHER.into())));
    assert!(flow.next().is_none(), "a stale target is never inhibited");
    flow.command(Command::Inhibit(generation.clone()));
    let inhibit = flow.next().unwrap();
    assert!(matches!(&inhibit, Call::Inhibit(sent) if *sent == generation));
    assert!(
        flow.view.busy.is_none(),
        "inhibit never disables the controls"
    );
    flow.command(steer(&generation, "Actually, the second one"));
    flow.finish(inhibit, Output::Mutation(Err("refused")));
    assert!(flow.view.notice.is_none(), "inhibit is advisory");
    assert!(
        matches!(flow.next(), Some(Call::Steer(Correction { text, .. })) if text == "Actually, the second one")
    );
}

#[test]
fn a_local_session_discovers_pill_support_before_an_explicit_reveal_without_capture() {
    let mut flow = ready(Status::Unavailable);
    assert!(matches!(flow.next(), Some(Call::Capabilities)));
    flow.finish(
        Call::Capabilities,
        Output::Capabilities(Some(crate::live_control::Report::parse(
            &json!({"pill":true}),
        ))),
    );
    assert!(flow.next().is_none());
    flow.command(Command::OpenPill(crate::live_control::Mode::ShowMe));
    assert!(matches!(
        flow.next(),
        Some(Call::Mutation(Command::OpenPill(
            crate::live_control::Mode::ShowMe
        )))
    ));
    assert!(flow.view.revealed.is_none());
}

#[test]
fn native_audio_updates_coalesce_without_grant_and_never_cross_remote_connections() {
    let mut flow = ready(Status::Unavailable);
    flow.finish(
        Call::Capabilities,
        Output::Capabilities(Some(crate::live_control::Report::parse(
            &json!({"pill":true}),
        ))),
    );
    for text in ["First", "Last"] {
        flow.command(Command::PillAudio {
            phase: "speaking".into(),
            text: text.into(),
            level: Some(0.3),
        });
    }
    assert!(
        matches!(flow.next(),Some(Call::Mutation(Command::PillAudio {text,..})) if text == "Last")
    );
    assert!(flow.view.revealed.is_none());
    assert!(flow.view.busy.is_none());
    let mut remote = Flow::new(owner(), false);
    let call = assert_status(remote.next());
    remote.finish(call, Output::Status(Ok((Status::Unavailable, None))));
    remote.command(Command::FirstSpoken("Show me".into()));
    remote.command(Command::PillAudio {
        phase: "listening".into(),
        text: "Hello".into(),
        level: None,
    });
    assert!(remote.next().is_none());
}

#[test]
fn a_local_active_pill_accepts_only_current_actions_and_stale_status_cannot_start_listening() {
    let mut flow = ready(active(Generation(GENERATION.into())));
    flow.finish(
        Call::Capabilities,
        Output::Capabilities(Some(crate::live_control::Report::parse(
            &json!({"pill":true}),
        ))),
    );
    flow.pill_event(&Generation(OTHER.into()), "listen");
    flow.pill_event(&Generation(GENERATION.into()), "steer");
    assert_eq!(flow.view.pill_action, None);
    flow.pill_event(&Generation(GENERATION.into()), "settings");
    assert_eq!(flow.view.pill_action, Some((1, "settings".to_owned())));
    assert!(flow.next().is_none());
}

fn stalled_correction(
    flow: &mut Flow,
    generation: &Generation,
    text: &str,
) -> crate::runtime::TaskHandle<()> {
    flow.command(steer(generation, text));
    let call = flow.next().unwrap();
    assert!(matches!(&call, Call::Steer(_)));
    let stall = crate::runtime::spawn(std::future::pending::<()>());
    flow.flight = Some((1, call, stall.abort_handle()));
    stall
}

#[compio::test]
async fn pause_and_stop_action_reach_the_input_barrier_while_a_correction_is_in_flight() {
    let generation = Generation(GENERATION.into());
    for interrupt in [
        Command::Pause(generation.clone()),
        Command::StopAction(generation.clone()),
    ] {
        let mut flow = ready(active(generation.clone()));
        let stall = stalled_correction(&mut flow, &generation, "Find the build settings");
        flow.command(interrupt.clone());
        assert_eq!(
            flow.next()
                .map(|call| matches!(call, Call::Mutation(sent) if sent == interrupt)),
            Some(true),
            "the interrupt is dispatched before the stalled correction is released"
        );
        stall.abort();
    }
}

#[test]
fn an_interrupt_replaces_a_queued_correction_and_blocks_later_ones_until_it_settles() {
    let generation = Generation(GENERATION.into());
    let mut flow = ready(active(generation.clone()));
    flow.command(steer(&generation, "queued before admission"));
    flow.command(Command::Pause(generation.clone()));
    let call = flow.next().unwrap();
    assert!(matches!(&call, Call::Mutation(Command::Pause(_))));
    assert_eq!(flow.view.busy, Some(Mutation::Pause));
    flow.command(steer(&generation, "after the interrupt"));
    assert_eq!(
        flow.view.busy,
        Some(Mutation::Pause),
        "a correction cannot undo the interrupt"
    );
    flow.finish(call, Output::Mutation(Ok(())));
    assert!(flow.view.busy.is_none());
    assert!(matches!(flow.next(), Some(Call::Status)));
    assert!(
        flow.next().is_none(),
        "no correction survives the interrupt"
    );
}

async fn sent_request_ids(client: &ClientFixture) -> Vec<String> {
    client
        .calls
        .lock()
        .unwrap()
        .iter()
        .map(|call| {
            let op = OPERATIONS
                .iter()
                .find(|op| op.operation_id == call.operation_id)
                .unwrap();
            let sent: Value = serde_json::from_str(&ycoding_schema::stringify_json(
                &ycoding_client::to_json(
                    domain_json::decode(&op.request_type, &call.payload).unwrap(),
                )
                .unwrap(),
            ))
            .unwrap();
            sent["payload"]["requestID"].as_str().unwrap().to_owned()
        })
        .collect()
}

#[compio::test]
async fn a_correction_retried_after_a_lost_reply_keeps_one_request_id_until_it_settles() {
    let client = Arc::new(ClientFixture {
        endpoint: "http://127.0.0.1:1234".parse().unwrap(),
        calls: Mutex::new(vec![]),
    });
    let workspace = Workspace::default();
    workspace.connect(7, client.clone()).unwrap();
    let generation = Generation(GENERATION.into());
    let mut flow = ready(active(generation.clone()));
    let mut submit = async |text: &str, reply: Result<(), &'static str>| {
        flow.command(steer(&generation, text));
        let call = flow.next().unwrap();
        let sent = execute(&workspace, &owner(), call.clone()).await;
        assert!(matches!(sent, Output::Mutation(Ok(()))));
        flow.finish(call, Output::Mutation(reply));
        let status = assert_status(flow.next());
        flow.finish(
            status,
            Output::Status(Ok((active(generation.clone()), None))),
        );
    };
    submit("Retry me exactly", Err(STEER_UNCONFIRMED)).await;
    submit("Retry me exactly", Err(STEER_UNCONFIRMED)).await;
    submit("A different instruction", Err(STEER_UNSENT)).await;
    submit("A different instruction", Ok(())).await;
    submit("A different instruction", Ok(())).await;
    let ids = sent_request_ids(&client).await;
    assert_eq!(
        ids[0], ids[1],
        "a retry of the pending submission reuses its ID"
    );
    assert_ne!(ids[1], ids[2], "a changed payload names a new request");
    assert_ne!(ids[2], ids[3], "a rejected submission is not reused");
    assert_ne!(
        ids[3], ids[4],
        "an intentional repeat after success is a new command"
    );
}

#[compio::test]
async fn simultaneous_flows_and_changed_correction_sources_do_not_share_request_ids() {
    let client = Arc::new(ClientFixture {
        endpoint: "http://127.0.0.1:1234".parse().unwrap(),
        calls: Mutex::new(vec![]),
    });
    let workspace = Workspace::default();
    workspace.connect(7, client.clone()).unwrap();
    let generation = Generation(GENERATION.into());
    let mut first = ready(active(generation.clone()));
    let mut second = ready(active(generation.clone()));
    let text = "Switch input";
    first.command(steer(&generation, text));
    let original = first.next().unwrap();
    second.command(steer(&generation, text));
    for call in [original.clone(), second.next().unwrap()] {
        assert!(matches!(
            execute(&workspace, &owner(), call).await,
            Output::Mutation(Ok(()))
        ));
    }
    first.finish(original, Output::Mutation(Err(STEER_UNCONFIRMED)));
    let status = assert_status(first.next());
    first.finish(
        status,
        Output::Status(Ok((active(generation.clone()), None))),
    );
    first.command(Command::Steer {
        generation,
        text: text.into(),
        spoken: true,
    });
    assert!(matches!(
        execute(&workspace, &owner(), first.next().unwrap()).await,
        Output::Mutation(Ok(()))
    ));
    let ids = sent_request_ids(&client).await;
    assert_ne!(ids[0], ids[1]);
    assert_ne!(ids[0], ids[2]);
}

#[compio::test]
async fn stop_reaches_active_generation_during_post_mutation_refresh() {
    let generation = Generation(GENERATION.into());
    let mut flow = ready(active(generation.clone()));
    flow.command(Command::Pause(generation.clone()));
    let pause = flow.next().unwrap();
    flow.finish(pause, Output::Mutation(Ok(())));
    let status_call = assert_status(flow.next());
    let pending = crate::runtime::spawn(std::future::pending::<()>());
    flow.flight = Some((1, status_call, pending.abort_handle()));
    assert!(matches!(flow.view.status, Read::Loading));
    flow.command(Command::Stop(generation.clone()));
    assert!(
        matches!(flow.next(), Some(Call::Mutation(Command::Stop(sent))) if sent == generation),
        "R01: Stop must reach active generation during refresh right after an action succeeds"
    );
    pending.abort();
}

#[test]
fn mac_takeover_with_revoked_access_rejects_resume_and_steering_but_keeps_stop() {
    let generation = Generation(GENERATION.into());
    let mut flow = Flow::new(owner(), true);
    let status = assert_status(flow.next());
    flow.finish(
        status,
        Output::Status(Ok((
            Status::Paused {
                platform: Platform::Macos,
                generation: generation.clone(),
                label: "Editor".into(),
                reason: PauseReason::UserTakeover,
            },
            None,
        ))),
    );
    flow.finish(
        Call::Capabilities,
        Output::Capabilities(Some(crate::live_control::Report::parse(
            &json!({"capabilities":{"accessibility":"missing"}}),
        ))),
    );
    flow.command(Command::Resume(generation.clone()));
    flow.command(Command::Steer {
        generation: generation.clone(),
        text: "Continue".into(),
        spoken: false,
    });
    assert!(flow.next().is_none());
    flow.command(Command::Stop(generation.clone()));
    assert!(matches!(flow.next(), Some(Call::Mutation(Command::Stop(sent))) if sent == generation));
}

fn mic_report() -> Output {
    Output::Capabilities(Some(crate::live_control::Report::parse(&json!({
        "pill":true, "speech":{"input":"system","output":"silent","language":"th-TH"},
        "capabilities":{"accessibility":"granted","screenRecording":"granted","helperAttended":"granted"}
    }))))
}

fn mic_paused() -> Status {
    Status::Paused {
        generation: Generation(GENERATION.into()),
        platform: Platform::Macos,
        label: "Build Settings".into(),
        reason: PauseReason::UserTakeover,
    }
}

fn mic_audio() -> Command {
    Command::PillAudio {
        phase: "listening".into(),
        text: "Ready".into(),
        level: Some(0.25),
    }
}

#[test]
fn attached_mic_resolves_local_speech_once_on_active_or_paused_without_a_reveal() {
    let generation = Generation(GENERATION.into());
    for status in [active(generation.clone()), mic_paused()] {
        let mut flow = ready(status.clone());
        assert!(flow.next().is_none());
        assert!(flow.view.pill_action.is_none());
        flow.pill_event(&generation, "listen");
        flow.pill_event(&generation, "listen");
        assert!(
            flow.view.pill_action.is_none(),
            "do not open a listener before readiness"
        );
        let Some(call @ Call::Capabilities) = flow.next() else {
            panic!("a mic press with no cached report must resolve local speech");
        };
        assert!(flow.next().is_none());
        flow.finish(call, mic_report());
        assert_eq!(flow.view.status, Read::Ready(status));
        assert_eq!(flow.view.controlled(), Some(&generation));
        assert!(flow.view.revealed.is_none());
        assert_eq!(
            flow.view
                .report
                .as_ref()
                .unwrap()
                .speech()
                .unwrap()
                .language,
            "th-TH"
        );
        let action = flow
            .view
            .pill_action
            .clone()
            .expect("deliver the original press once");
        assert_eq!(action.1, "listen");
        flow.pill_event(&generation, "listen");
        assert_eq!(
            flow.view.pill_action.as_ref(),
            Some(&action),
            "duplicate listen"
        );
        assert!(
            flow.next().is_none(),
            "neither resume nor request another grant"
        );
        flow.pill_event(&generation, "end_voice");
        assert!(
            matches!(&flow.view.pill_action, Some((seq, name)) if *seq != action.0 && name == "end_voice")
        );
    }
}

#[test]
fn attached_mic_a_failed_audio_update_is_visible_and_never_resent() {
    let mut flow = ready(mic_paused());
    flow.finish(Call::Capabilities, mic_report());
    flow.command(mic_audio());
    let call = flow.next().unwrap();
    assert!(
        matches!(&call, Call::Mutation(Command::ActiveAudio(g, phase, text, Some(level))) if g.0.as_str() == Some(GENERATION) && phase == "listening" && text == "Ready" && *level == 0.25)
    );
    let error = "Live control is no longer available. Reopen the control.";
    flow.finish(call, Output::Mutation(Err(error)));
    assert_eq!(flow.view.notice, Some(error));
    assert!(flow.view.visible());
    assert_eq!(flow.view.status, Read::Ready(mic_paused()));
    assert!(flow.view.busy.is_none() && flow.next().is_none());
    flow.command(Command::Stop(Generation(GENERATION.into())));
    assert!(
        matches!(flow.next(), Some(Call::Mutation(Command::Stop(g))) if g.0.as_str() == Some(GENERATION))
    );
}

#[test]
fn attached_mic_stale_audio_failure_does_not_replace_a_new_grants_notice() {
    let mut flow = ready(mic_paused());
    flow.finish(Call::Capabilities, mic_report());
    flow.command(mic_audio());
    let audio = flow.next().unwrap();
    let other = Generation(OTHER.into());
    flow.changed(Some(&other));
    let status = assert_status(flow.next());
    flow.finish(status, Output::Status(Ok((active(other.clone()), None))));
    flow.command(Command::Pause(other));
    let pause = flow.next().unwrap();
    let current = "Pause was not confirmed. Check the reported status.";
    flow.finish(pause, Output::Mutation(Err(current)));
    flow.finish(audio, Output::Mutation(Err("Retired microphone")));
    assert_eq!(flow.view.notice, Some(current));
    assert_status(flow.next());
    assert!(flow.next().is_none());
}

#[test]
fn attached_mic_rejects_pending_expired_stale_loading_and_remote_notices() {
    let generation = Generation(GENERATION.into());
    for status in [
        pending(),
        Status::Stopped {
            generation: generation.clone(),
            platform: Platform::Macos,
            reason: StopReason::Expired,
            cleanup: Cleanup::Complete,
        },
    ] {
        let mut flow = ready(status);
        flow.finish(Call::Capabilities, mic_report());
        flow.pill_event(&generation, "listen");
        assert!(
            flow.view.pill_action.is_none(),
            "{:?} is not a grant",
            flow.view.status
        );
    }
    let mut flow = ready(mic_paused());
    flow.finish(Call::Capabilities, mic_report());
    let other = Generation(OTHER.into());
    flow.pill_event(&other, "listen");
    assert!(flow.view.pill_action.is_none());
    flow.changed(Some(&other));
    flow.pill_event(&generation, "listen");
    assert!(
        flow.view.pill_action.is_none(),
        "old press during replacement"
    );
    let status = assert_status(flow.next());
    flow.finish(status, Output::Status(Ok((active(other), None))));
    assert!(flow.view.pill_action.is_none() && flow.next().is_none());
    let mut remote = Flow::new(owner(), false);
    let status = assert_status(remote.next());
    remote.finish(status, Output::Status(Ok((mic_paused(), None))));
    remote.pill_event(&generation, "listen");
    assert!(remote.view.pill_action.is_none() && remote.next().is_none());
}

#[test]
fn attached_mic_replacement_drops_unsent_audio_and_spoken_instead_of_retargeting() {
    let other = Generation(OTHER.into());
    for command in [
        mic_audio(),
        Command::Steer {
            generation: Generation(GENERATION.into()),
            text: "Check the build".into(),
            spoken: true,
        },
    ] {
        let mut flow = ready(mic_paused());
        flow.finish(Call::Capabilities, mic_report());
        flow.command(command);
        flow.changed(Some(&other));
        let read = assert_status(flow.next());
        flow.finish(read, Output::Status(Ok((active(other.clone()), None))));
        assert_eq!(flow.view.controlled(), Some(&other));
        assert!(
            flow.next().is_none(),
            "old microphone data must not leave the client"
        );
    }
}
