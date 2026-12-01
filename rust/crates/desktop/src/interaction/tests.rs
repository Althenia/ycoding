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
    flow.finish(call, Output::Status(Ok(Status::Unavailable)));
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
    flow.finish(call, Output::Status(Ok(pending())));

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
    flow.finish(call, Output::Status(Ok(active(generation.clone()))));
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
    flow.finish(call, Output::Status(Ok(active(newer.clone()))));
    assert!(flow.next().is_none());
    flow.command(Command::Reveal(newer.clone()));
    let preview = flow.next().unwrap();
    flow.command(Command::Hide(newer));
    flow.finish(preview, Output::Preview(None));
    assert!(matches!(flow.view.preview, Read::Unavailable));
    assert!(flow.next().is_none());
}

#[tokio::test]
async fn stop_does_not_wait_for_an_in_flight_resume() {
    let generation = Generation(GENERATION.into());
    let mut flow = Flow::new(owner(), true);
    let call = assert_status(flow.next());
    flow.finish(
        call,
        Output::Status(Ok(Status::Paused {
            platform: Platform::Macos,
            generation: generation.clone(),
            label: "Fixture".into(),
            reason: PauseReason::Dialog,
        })),
    );
    flow.command(Command::Resume(generation.clone()));
    let resume = tokio::spawn(std::future::pending::<()>());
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

#[tokio::test]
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
        Output::Status(Ok(Status::Unavailable))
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
        (
            Request::ChromeOwned {
                mode: OwnedMode::Isolated,
                url: "https://isolated.example.test/target".into(),
            },
            json!({"platform":"chrome","mode":"isolated","url":"https://isolated.example.test/target"}),
        ),
    ];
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
        ("request", json!({"payload":proposals[3].1})),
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
        let Domain::Object(received) =
            domain_json::decode(&op.request_type, &call.payload).unwrap()
        else {
            panic!("expected object")
        };
        for (key, received) in received {
            assert_eq!(
                received,
                domain(expected[String::from_utf16(&key).unwrap()].clone())
            );
        }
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
        activity: 0,
        archived: false,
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
