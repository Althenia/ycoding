#[path = "support/launcher.rs"]
mod launcher;
mod support;

use std::time::Duration;
use support::{wire::*, *};
use v5::form_field::Kind;
use ycoding_protocol::v5;

async fn bounded<F: std::future::Future>(future: F) -> F::Output {
    ycoding_core::exec::timeout(Duration::from_secs(60), future)
        .await
        .expect("test exceeded its time bound")
}

fn option(value: &str) -> v5::FormOption {
    v5::FormOption {
        value: text(value),
        label: text(&value.to_uppercase()),
        description: None,
    }
}

fn fields() -> Vec<v5::FormField> {
    let field = |kind| v5::FormField { kind: Some(kind) };
    vec![
        field(Kind::Value1(v5::FormStringField {
            key: text("name"),
            title: Some(text("Name")),
            description: Some(text("Who")),
            required: Some(true),
            when: None,
            r#type: 1,
            format: Some(1),
            min_length: Some(1),
            max_length: Some(40),
            pattern: None,
            placeholder: Some(text("Ada")),
            default: None,
            options: None,
            custom: None,
        })),
        field(Kind::Value2(v5::FormNumberField {
            key: text("ratio"),
            title: None,
            description: None,
            required: None,
            when: None,
            r#type: 1,
            minimum: Some(0.0),
            maximum: Some(1.0),
            default: Some(0.5),
        })),
        field(Kind::Value3(v5::FormIntegerField {
            key: text("age"),
            title: None,
            description: None,
            required: None,
            when: Some(v5::FormIntegerFieldWhen {
                items: vec![v5::FormWhen {
                    key: text("name"),
                    op: 2,
                    value: v5::FormWhenValue {
                        kind: Some(v5::form_when_value::Kind::Value1(text("nobody"))),
                    },
                }],
            }),
            r#type: 1,
            minimum: Some(0.0),
            maximum: Some(150.0),
            default: None,
        })),
        field(Kind::Value4(v5::FormBooleanField {
            key: text("ok"),
            title: None,
            description: None,
            required: None,
            when: None,
            r#type: 1,
            default: Some(true),
        })),
        field(Kind::Value5(v5::FormMultiselectField {
            key: text("tags"),
            title: None,
            description: None,
            required: None,
            when: None,
            r#type: 1,
            options: v5::FormMultiselectFieldOptions {
                items: vec![option("a"), option("b")],
            },
            min_items: Some(0),
            max_items: Some(2),
            custom: Some(false),
            default: Some(v5::FormMultiselectFieldDefault {
                items: vec![text("a")],
            }),
        })),
        field(Kind::Value6(v5::FormExternalField {
            key: text("docs"),
            r#type: 1,
            url: text("https://example.test/docs"),
            title: Some(text("Docs")),
            description: None,
        })),
    ]
}

fn payload(id: Option<&str>, fields: Vec<v5::FormField>) -> v5::FormCreatePayload {
    v5::FormCreatePayload {
        id: id.map(text),
        title: text("Profile"),
        metadata: Some(v5::FormMetadata {
            entries: vec![v5::FormMetadataEntry {
                key: text("origin"),
                value: v5::Value {
                    kind: Some(v5::value::Kind::String(text("test"))),
                },
            }],
        }),
        fields: v5::FormFields { items: fields },
    }
}

fn create(session: &str, payload: v5::FormCreatePayload) -> v5::SessionFormCreateRequest {
    v5::SessionFormCreateRequest {
        params: v5::SessionFormCreateRequestParams {
            session_id: text(session),
        },
        payload,
    }
}

fn target(session: &str, form: &str) -> v5::SessionFormGetRequestParams {
    v5::SessionFormGetRequestParams {
        session_id: text(session),
        form_id: text(form),
    }
}

fn state_target(session: &str, form: &str) -> v5::SessionFormStateRequestParams {
    v5::SessionFormStateRequestParams {
        session_id: text(session),
        form_id: text(form),
    }
}

fn reply_target(session: &str, form: &str) -> v5::SessionFormReplyRequestParams {
    v5::SessionFormReplyRequestParams {
        session_id: text(session),
        form_id: text(form),
    }
}

fn cancel_target(session: &str, form: &str) -> v5::SessionFormCancelRequestParams {
    v5::SessionFormCancelRequestParams {
        session_id: text(session),
        form_id: text(form),
    }
}

fn answer(entries: Vec<(&str, v5::form_value::Kind)>) -> v5::FormAnswer {
    v5::FormAnswer {
        entries: entries
            .into_iter()
            .map(|(key, kind)| v5::FormAnswerEntry {
                key: text(key),
                value: v5::FormValue { kind: Some(kind) },
            })
            .collect(),
    }
}

fn status(state: &v5::FormState) -> &'static str {
    match state.kind.as_ref().unwrap() {
        v5::form_state::Kind::Value1(_) => "pending",
        v5::form_state::Kind::Value2(_) => "answered",
        v5::form_state::Kind::Value3(_) => "cancelled",
        v5::form_state::Kind::Value4(_) => "timed_out",
        v5::form_state::Kind::Value5(_) => "deferred",
    }
}

#[compio::test]
async fn clean_restart_restores_pending_session_forms_without_reviving_settled_forms() {
    restart_session_forms(None).await;
}

#[compio::test]
async fn clean_restart_restores_pending_forms_without_booting_location() {
    bounded(async {
        let fixture = launcher::Directory::new();
        let project = fixture.0.join("project");
        std::fs::create_dir(&project).unwrap();
        let directory = project.to_str().unwrap();
        let password = "fixture-form-noboot-password";
        let database = fixture.0.join("fixture.redb");
        let log_path = fixture.0.join("data/ycoding/log/ycoding.log");
        let launch = || {
            let mut command = fixture.command("0.1.0", "dev");
            command
                .current_dir(&project)
                .env("YCODING_PASSWORD", password)
                .env("YCODING_DB", &database);
            launcher::Runtime::spawn(command, &["serve", "--stdio", "--port", "0"])
        };
        let connect = |runtime: &launcher::Runtime| {
            let value = ycoding_core::ycoding_schema::parse_json(&runtime.ready()).unwrap();
            let url = launcher::string(&value, "url");
            let address = url.strip_prefix("http://").unwrap().parse().unwrap();
            let auth = basic(password);
            async move {
                Client::open(address, &[("Authorization", auth)])
                    .await
                    .unwrap()
            }
        };
        let log_lines = || {
            std::fs::read_to_string(&log_path)
                .unwrap_or_default()
                .lines()
                .map(str::to_owned)
                .collect::<Vec<_>>()
        };

        let mut runtime = launch();
        let mut client = connect(&runtime).await;
        let created: v5::SessionCreateResult = ask(
            &mut client,
            "session.create",
            location_scope(directory),
            v5::SessionCreateRequest {
                payload: v5::SessionCreateRequestPayload {
                    location: Some(v5::LocationRef {
                        directory: text(directory),
                        workspace_id: None,
                    }),
                    ..Default::default()
                },
            },
        )
        .await;
        let session = units(&created.data.id);
        let scope = form_scope(&session);
        let pending: v5::SessionFormCreateResult = ask(
            &mut client,
            "session.form.create",
            scope.clone(),
            create(&session, payload(None, vec![fields().remove(0)])),
        )
        .await;
        let id = units(&pending.data.id);
        drop(client);
        drop(runtime.child.stdin.take());
        assert!(runtime.wait().success());

        let before_second = log_lines().len();
        let mut runtime = launch();
        let mut client = connect(&runtime).await;
        let listed: v5::FormRequestListResult = ask(
            &mut client,
            "form.request.list",
            location_scope(directory),
            v5::FormRequestListRequest {
                query: query(directory, None),
            },
        )
        .await;
        assert_eq!(listed.data.items, vec![pending.data.clone()]);
        drop(client);
        drop(runtime.child.stdin.take());
        assert!(runtime.wait().success());

        let second_lines = log_lines();
        let second_run = &second_lines[before_second..];
        assert!(
            second_run.iter().any(|line| {
                line.split_ascii_whitespace()
                    .any(|field| field == "stage=ready")
            }),
            "missing stage=ready in second run log"
        );
        assert!(
            !second_run
                .iter()
                .any(|line| line.contains("location services booted")),
            "restart with pending form and form.request.list must not boot Location:\n{}",
            second_run.join("\n")
        );

        let before_third = second_lines.len();
        let mut runtime = launch();
        let mut client = connect(&runtime).await;
        let listed_again: v5::FormRequestListResult = ask(
            &mut client,
            "form.request.list",
            location_scope(directory),
            v5::FormRequestListRequest {
                query: query(directory, None),
            },
        )
        .await;
        assert_eq!(listed_again.data.items, vec![pending.data]);
        let _: v5::SessionFormReplyResult = ask(
            &mut client,
            "session.form.reply",
            scope.clone(),
            v5::SessionFormReplyRequest {
                params: reply_target(&session, &id),
                payload: v5::FormReply {
                    answer: answer(vec![(
                        "name",
                        v5::form_value::Kind::Value1(text("ada@example.test")),
                    )]),
                },
            },
        )
        .await;
        let answered: v5::SessionFormStateResult = ask(
            &mut client,
            "session.form.state",
            scope,
            v5::SessionFormStateRequest {
                params: state_target(&session, &id),
            },
        )
        .await;
        assert_eq!(status(&answered.data), "answered");
        drop(client);
        drop(runtime.child.stdin.take());
        assert!(runtime.wait().success());

        let third_lines = log_lines();
        let third_run = &third_lines[before_third..];
        let ready = third_run
            .iter()
            .position(|line| {
                line.split_ascii_whitespace()
                    .any(|field| field == "stage=ready")
            })
            .expect("missing stage=ready in third run log");
        assert!(
            !third_run[..ready]
                .iter()
                .any(|line| line.contains("location services booted")),
            "third run must not boot Location before ready:\n{}",
            third_run.join("\n")
        );
    })
    .await;
}

#[compio::test]
async fn an_owned_malformed_form_checkpoint_does_not_block_other_sessions() {
    restart_session_forms(Some(CheckpointDamage::Definition)).await;
}

#[compio::test]
async fn duplicate_pending_forms_for_one_owner_do_not_block_other_sessions() {
    restart_session_forms(Some(CheckpointDamage::Duplicate)).await;
}

enum CheckpointDamage {
    Definition,
    Duplicate,
    Unowned,
}

#[compio::test]
async fn a_form_checkpoint_row_that_cannot_be_read_stops_no_start_and_is_kept() {
    restart_session_forms(Some(CheckpointDamage::Unowned)).await;
}

async fn restart_session_forms(damage: Option<CheckpointDamage>) {
    let unowned = matches!(damage, Some(CheckpointDamage::Unowned));
    bounded(async move {
        let fixture = launcher::Directory::new();
        let project = fixture.0.join("project");
        std::fs::create_dir(&project).unwrap();
        let directory = project.to_str().unwrap();
        let password = "fixture-form-restart-password";
        let database = fixture.0.join("fixture.redb");
        let launch = || {
            let mut command = fixture.command("0.1.0", "dev");
            command
                .current_dir(&project)
                .env("YCODING_PASSWORD", password)
                .env("YCODING_DB", &database);
            launcher::Runtime::spawn(command, &["serve", "--stdio", "--port", "0"])
        };
        let connect = |runtime: &launcher::Runtime| {
            let value = ycoding_core::ycoding_schema::parse_json(&runtime.ready()).unwrap();
            let url = launcher::string(&value, "url");
            let address = url.strip_prefix("http://").unwrap().parse().unwrap();
            let auth = basic(password);
            async move {
                Client::open(address, &[("Authorization", auth)])
                    .await
                    .unwrap()
            }
        };
        let mut runtime = launch();
        let mut client = connect(&runtime).await;
        let created: v5::SessionCreateResult = ask(
            &mut client,
            "session.create",
            location_scope(directory),
            v5::SessionCreateRequest {
                payload: v5::SessionCreateRequestPayload {
                    location: Some(v5::LocationRef {
                        directory: text(directory),
                        workspace_id: None,
                    }),
                    ..Default::default()
                },
            },
        )
        .await;
        let damaged = if damage.is_some() {
            let other: v5::SessionCreateResult = ask(
                &mut client,
                "session.create",
                location_scope(directory),
                v5::SessionCreateRequest {
                    payload: v5::SessionCreateRequestPayload {
                        location: Some(v5::LocationRef {
                            directory: text(directory),
                            workspace_id: None,
                        }),
                        ..Default::default()
                    },
                },
            )
            .await;
            Some(units(&other.data.id))
        } else {
            None
        };
        let session = units(&created.data.id);
        let scope = form_scope(&session);
        let list = || v5::SessionFormListRequest {
            params: v5::SessionFormListRequestParams {
                session_id: text(&session),
            },
        };
        let pending: v5::SessionFormCreateResult = ask(
            &mut client,
            "session.form.create",
            scope.clone(),
            create(&session, payload(None, vec![fields().remove(0)])),
        )
        .await;
        let id = units(&pending.data.id);
        let cancelled: v5::SessionFormCreateResult = ask(
            &mut client,
            "session.form.create",
            scope.clone(),
            create(&session, payload(None, vec![fields().remove(0)])),
        )
        .await;
        let _: v5::SessionFormCancelResult = ask(
            &mut client,
            "session.form.cancel",
            scope.clone(),
            v5::SessionFormCancelRequest {
                params: cancel_target(&session, &units(&cancelled.data.id)),
            },
        )
        .await;
        drop(client);
        drop(runtime.child.stdin.take());
        assert!(runtime.wait().success());
        if let (Some(owner), Some(damage)) = (&damaged, damage) {
            use ycoding_core::ycoding_schema::{JsonValue, ObjectEncoder};
            use ycoding_core::ycoding_store::{
                Options, Store, native, resources, session::Document,
            };
            let synthetic = ObjectEncoder::new()
                .field("id", "frm_damaged")
                .field("sessionID", owner.as_str())
                .field("title", "broken")
                .field("fields", &JsonValue::Null)
                .finish();
            let store = Store::open(
                &database,
                Options::core(),
                native::catalog(native::DatabaseKind::Core),
            )
            .unwrap();
            let key = "session/forms/clean-restart".into();
            let stored = resources::get_kv(&store.snapshot().unwrap(), &key)
                .unwrap()
                .unwrap();
            let JsonValue::Array(mut rows) = stored.value().clone() else {
                panic!()
            };
            match damage {
                CheckpointDamage::Unowned => {
                    rows.insert(0, ObjectEncoder::new().field("id", "frm_cut").finish())
                }
                CheckpointDamage::Definition => rows.insert(0, synthetic),
                CheckpointDamage::Duplicate => {
                    let mut duplicate = rows[0].clone();
                    let JsonValue::Object(form) = &mut duplicate else {
                        panic!()
                    };
                    form.insert("id".into(), JsonValue::String("frm_repeated".into()));
                    form.insert("sessionID".into(), JsonValue::String(owner.as_str().into()));
                    rows.extend([duplicate.clone(), duplicate]);
                }
            }
            let document = Document::new(JsonValue::Array(rows)).unwrap();
            store
                .submit(move |tx| resources::set_kv(tx, &key, &document, 1))
                .unwrap()
                .await
                .unwrap();
            store.shutdown().unwrap();
        }

        let mut runtime = launch();
        let mut client = connect(&runtime).await;
        let reopened: v5::SessionFormListResult =
            ask(&mut client, "session.form.list", scope.clone(), list()).await;
        assert_eq!(reopened.data.items, vec![pending.data]);
        let _: v5::SessionFormReplyResult = ask(
            &mut client,
            "session.form.reply",
            scope.clone(),
            v5::SessionFormReplyRequest {
                params: reply_target(&session, &id),
                payload: v5::FormReply {
                    answer: answer(vec![(
                        "name",
                        v5::form_value::Kind::Value1(text("ada@example.test")),
                    )]),
                },
            },
        )
        .await;
        let answered: v5::SessionFormStateResult = ask(
            &mut client,
            "session.form.state",
            scope.clone(),
            v5::SessionFormStateRequest {
                params: state_target(&session, &id),
            },
        )
        .await;
        assert_eq!(status(&answered.data), "answered");
        drop(client);
        drop(runtime.child.stdin.take());
        assert!(runtime.wait().success());

        let mut runtime = launch();
        let mut client = connect(&runtime).await;
        let reopened: v5::SessionFormListResult =
            ask(&mut client, "session.form.list", scope, list()).await;
        assert!(reopened.data.items.is_empty());
        if let Some(owner) = damaged.filter(|_| !unowned) {
            let failure: v5::InvalidRequestError = refuse(
                &mut client,
                "session.form.list",
                form_scope(&owner),
                v5::SessionFormListRequest {
                    params: v5::SessionFormListRequestParams {
                        session_id: text(&owner),
                    },
                },
            )
            .await;
            assert_eq!(
                units(&failure.message),
                "Pending Form checkpoint is invalid"
            );
        }

        drop(client);
        drop(runtime.child.stdin.take());
        assert!(runtime.wait().success());
        if unowned {
            use ycoding_core::ycoding_store::{Options, Store, native, resources};
            let store = Store::open(
                &database,
                Options::core(),
                native::catalog(native::DatabaseKind::Core),
            )
            .unwrap();
            let kept = resources::get_kv(
                &store.snapshot().unwrap(),
                &"session/forms/clean-restart".into(),
            )
            .unwrap()
            .expect("the unreadable row is still stored");
            let ycoding_core::ycoding_schema::JsonValue::Array(rows) = kept.value() else {
                panic!()
            };
            assert!(rows.iter().any(|row| matches!(
                row,
                ycoding_core::ycoding_schema::JsonValue::Object(form)
                    if form.get(&"id".into())
                        == Some(&ycoding_core::ycoding_schema::JsonValue::String("frm_cut".into()))
            )));
            store.shutdown().unwrap();
        }
    })
    .await;
}

#[compio::test]
async fn global_forms_are_created_listed_and_settled_in_the_selected_location_only() {
    bounded(async {
        insert_project("prj_global_one", "/global/forms/one").await;
        insert_project("prj_global_two", "/global/forms/two").await;
        let (server, mut client) = open().await;
        let published = world()
            .core
            .events
            .subscribe(ycoding_core::event_feed::Scope::Global, None, || {})
            .unwrap();
        let at = |directory: &str, workspace: Option<&str>| v5::Scope {
            target: Some(v5::scope::Target::GlobalForm(v5::GlobalFormScope {
                directory: text(directory),
                workspace_id: workspace.map(text),
            })),
        };
        let scope = |directory: &str| at(directory, None);
        let created: v5::SessionFormCreateResult = ask(
            &mut client,
            "session.form.create",
            scope("/global/forms/one"),
            create("global", payload(Some("frm_global_scope"), fields())),
        )
        .await;
        assert_eq!(units(&created.data.session_id), "global");
        for (directory, workspace, count) in [
            ("/global/forms/one", None, 1),
            ("/global/forms/two", None, 0),
            ("/global/forms/one", Some("wrk_other"), 0),
        ] {
            let list: v5::SessionFormListResult = ask(
                &mut client,
                "session.form.list",
                at(directory, workspace),
                v5::SessionFormListRequest {
                    params: v5::SessionFormListRequestParams {
                        session_id: text("global"),
                    },
                },
            )
            .await;
            assert_eq!(list.data.items.len(), count);
        }
        let invalid: v5::InvalidRequestError = refuse(
            &mut client,
            "session.form.list",
            scope("/global/forms/one"),
            v5::SessionFormListRequest {
                params: v5::SessionFormListRequestParams {
                    session_id: text("ses_form_a"),
                },
            },
        )
        .await;
        assert!(units(&invalid.message).contains("global"));
        let id = units(&created.data.id);
        let fetched: v5::SessionFormGetResult = ask(
            &mut client,
            "session.form.get",
            scope("/global/forms/one"),
            v5::SessionFormGetRequest {
                params: target("global", &id),
            },
        )
        .await;
        assert_eq!(fetched.data, created.data);
        let _: v5::FormNotFoundError = refuse(
            &mut client,
            "session.form.get",
            scope("/global/forms/two"),
            v5::SessionFormGetRequest {
                params: target("global", &id),
            },
        )
        .await;
        let pending: v5::SessionFormStateResult = ask(
            &mut client,
            "session.form.state",
            scope("/global/forms/one"),
            v5::SessionFormStateRequest {
                params: state_target("global", &id),
            },
        )
        .await;
        assert_eq!(status(&pending.data), "pending");
        let _: v5::SessionFormReplyResult = ask(
            &mut client,
            "session.form.reply",
            scope("/global/forms/one"),
            v5::SessionFormReplyRequest {
                params: reply_target("global", &id),
                payload: v5::FormReply {
                    answer: answer(vec![
                        (
                            "name",
                            v5::form_value::Kind::Value1(text("ada@example.test")),
                        ),
                        ("docs", v5::form_value::Kind::Value3(true)),
                    ]),
                },
            },
        )
        .await;
        let answered: v5::SessionFormStateResult = ask(
            &mut client,
            "session.form.state",
            scope("/global/forms/one"),
            v5::SessionFormStateRequest {
                params: state_target("global", &id),
            },
        )
        .await;
        assert_eq!(status(&answered.data), "answered");
        let cancelled: v5::SessionFormCreateResult = ask(
            &mut client,
            "session.form.create",
            scope("/global/forms/one"),
            create("global", payload(Some("frm_global_cancel_scope"), fields())),
        )
        .await;
        let _: v5::SessionFormCancelResult = ask(
            &mut client,
            "session.form.cancel",
            scope("/global/forms/one"),
            v5::SessionFormCancelRequest {
                params: v5::SessionFormCancelRequestParams {
                    session_id: text("global"),
                    form_id: cancelled.data.id.clone(),
                },
            },
        )
        .await;
        let list: v5::SessionFormListResult = ask(
            &mut client,
            "session.form.list",
            scope("/global/forms/one"),
            v5::SessionFormListRequest {
                params: v5::SessionFormListRequestParams {
                    session_id: text("global"),
                },
            },
        )
        .await;
        assert!(list.data.items.is_empty());
        let mut settlements = Vec::new();
        while let Some(item) = published.next().unwrap() {
            if let ycoding_core::event_feed::Payload::Ephemeral(event) = &item.payload
                && event.session.is_none()
                && matches!(event.data.name(), "form.replied" | "form.cancelled")
            {
                settlements.push(event.data.name());
            }
        }
        assert_eq!(settlements, ["form.replied", "form.cancelled"]);
        server.shutdown().await.unwrap();
    })
    .await;
}

#[compio::test]
async fn forms_round_trip_through_their_session_and_settle_once() {
    bounded(async {
        insert_session("ses_form_a", "/loc/form", None).await;
        insert_session("ses_form_b", "/loc/form", None).await;
        let (server, mut client) = open().await;
        let own = form_scope("ses_form_a");

        let created: v5::SessionFormCreateResult = ask(
            &mut client,
            "session.form.create",
            own.clone(),
            create("ses_form_a", payload(None, fields())),
        )
        .await;
        let id = units(&created.data.id);
        assert!(id.starts_with("frm_"), "{id}");
        assert_eq!(units(&created.data.session_id), "ses_form_a");
        assert_eq!(created.data.fields.items, fields());
        assert_eq!(created.data.metadata, payload(None, vec![]).metadata);

        let fetched: v5::SessionFormGetResult = ask(
            &mut client,
            "session.form.get",
            own.clone(),
            v5::SessionFormGetRequest {
                params: target("ses_form_a", &id),
            },
        )
        .await;
        assert_eq!(fetched.data, created.data);

        let listed: v5::SessionFormListResult = ask(
            &mut client,
            "session.form.list",
            own.clone(),
            v5::SessionFormListRequest {
                params: v5::SessionFormListRequestParams {
                    session_id: text("ses_form_a"),
                },
            },
        )
        .await;
        assert_eq!(listed.data.items, vec![created.data.clone()]);
        let sibling: v5::SessionFormListResult = ask(
            &mut client,
            "session.form.list",
            form_scope("ses_form_b"),
            v5::SessionFormListRequest {
                params: v5::SessionFormListRequestParams {
                    session_id: text("ses_form_b"),
                },
            },
        )
        .await;
        assert!(sibling.data.items.is_empty());
        let location: v5::FormRequestListResult = ask(
            &mut client,
            "form.request.list",
            location_scope("/loc/form"),
            v5::FormRequestListRequest {
                query: query("/loc/form", None),
            },
        )
        .await;
        assert_eq!(units(&location.location.project.id), "prj_one");
        assert_eq!(location.data.items, vec![created.data.clone()]);

        let foreign_get: v5::FormNotFoundError = refuse(
            &mut client,
            "session.form.get",
            form_scope("ses_form_b"),
            v5::SessionFormGetRequest {
                params: target("ses_form_b", &id),
            },
        )
        .await;
        assert_eq!(units(&foreign_get.id), id);
        let _: v5::FormNotFoundError = refuse(
            &mut client,
            "session.form.cancel",
            form_scope("ses_form_b"),
            v5::SessionFormCancelRequest {
                params: cancel_target("ses_form_b", &id),
            },
        )
        .await;

        let state_request = || v5::SessionFormStateRequest {
            params: state_target("ses_form_a", &id),
        };
        let pending: v5::SessionFormStateResult = ask(
            &mut client,
            "session.form.state",
            own.clone(),
            state_request(),
        )
        .await;
        assert_eq!(status(&pending.data), "pending");

        let reply = |entries| v5::SessionFormReplyRequest {
            params: reply_target("ses_form_a", &id),
            payload: v5::FormReply { answer: entries },
        };
        let invalid: v5::FormInvalidAnswerError = refuse(
            &mut client,
            "session.form.reply",
            own.clone(),
            reply(answer(vec![("name", v5::form_value::Kind::Value2(7.0))])),
        )
        .await;
        assert_eq!(units(&invalid.id), id);
        let given = answer(vec![
            (
                "name",
                v5::form_value::Kind::Value1(text("ada@example.test")),
            ),
            ("age", v5::form_value::Kind::Value2(36.0)),
            ("ok", v5::form_value::Kind::Value3(false)),
            ("docs", v5::form_value::Kind::Value3(true)),
            (
                "tags",
                v5::form_value::Kind::Value4(v5::FormValueValue4 {
                    items: vec![text("a"), text("b")],
                }),
            ),
        ]);
        let _: v5::SessionFormReplyResult = ask(
            &mut client,
            "session.form.reply",
            own.clone(),
            reply(given.clone()),
        )
        .await;
        let answered: v5::SessionFormStateResult = ask(
            &mut client,
            "session.form.state",
            own.clone(),
            state_request(),
        )
        .await;
        let Some(v5::form_state::Kind::Value2(settled)) = answered.data.kind else {
            panic!("the form is answered");
        };
        let mut expected = given.entries.clone();
        let mut actual = settled.answer.entries.clone();
        expected.sort_by_key(|entry| units(&entry.key));
        actual.sort_by_key(|entry| units(&entry.key));
        assert_eq!(actual, expected);
        let settled_again: v5::FormAlreadySettledError =
            refuse(&mut client, "session.form.reply", own.clone(), reply(given)).await;
        assert_eq!(units(&settled_again.id), id);
        let _: v5::FormAlreadySettledError = refuse(
            &mut client,
            "session.form.cancel",
            own.clone(),
            v5::SessionFormCancelRequest {
                params: cancel_target("ses_form_a", &id),
            },
        )
        .await;
        let drained: v5::SessionFormListResult = ask(
            &mut client,
            "session.form.list",
            own.clone(),
            v5::SessionFormListRequest {
                params: v5::SessionFormListRequestParams {
                    session_id: text("ses_form_a"),
                },
            },
        )
        .await;
        assert!(
            drained.data.items.is_empty(),
            "settled forms are no longer pending"
        );
        server.shutdown().await.unwrap();
    })
    .await;
}

#[compio::test]
async fn cancelled_forms_conflicts_invalid_definitions_and_scope_failures_are_typed() {
    bounded(async {
        insert_session("ses_form_c", "/loc/form-cancel", None).await;
        let (server, mut client) = open().await;
        let scope = form_scope("ses_form_c");
        let created: v5::SessionFormCreateResult = ask(
            &mut client,
            "session.form.create",
            scope.clone(),
            create("ses_form_c", payload(Some("frm_fixed"), fields())),
        )
        .await;
        assert_eq!(units(&created.data.id), "frm_fixed");
        let duplicate: v5::ConflictError = refuse(
            &mut client,
            "session.form.create",
            scope.clone(),
            create("ses_form_c", payload(Some("frm_fixed"), fields())),
        )
        .await;
        assert!(units(&duplicate.message).contains("exists"));
        let duplicated = fields()
            .into_iter()
            .chain(fields().into_iter().take(1))
            .collect();
        let invalid: v5::InvalidRequestError = refuse(
            &mut client,
            "session.form.create",
            scope.clone(),
            create("ses_form_c", payload(None, duplicated)),
        )
        .await;
        assert_eq!(units(invalid.field.as_ref().unwrap()), "fields");
        assert!(units(&invalid.message).contains("Duplicate form field key"));

        let _: v5::SessionFormCancelResult = ask(
            &mut client,
            "session.form.cancel",
            scope.clone(),
            v5::SessionFormCancelRequest {
                params: cancel_target("ses_form_c", "frm_fixed"),
            },
        )
        .await;
        let state: v5::SessionFormStateResult = ask(
            &mut client,
            "session.form.state",
            scope.clone(),
            v5::SessionFormStateRequest {
                params: state_target("ses_form_c", "frm_fixed"),
            },
        )
        .await;
        assert_eq!(status(&state.data), "cancelled");
        let _: v5::FormAlreadySettledError = refuse(
            &mut client,
            "session.form.cancel",
            scope.clone(),
            v5::SessionFormCancelRequest {
                params: cancel_target("ses_form_c", "frm_fixed"),
            },
        )
        .await;

        let global: v5::InvalidRequestError = refuse(
            &mut client,
            "session.form.list",
            form_scope("global"),
            v5::SessionFormListRequest {
                params: v5::SessionFormListRequestParams {
                    session_id: text("global"),
                },
            },
        )
        .await;
        assert!(units(&global.message).contains("Session"));
        let disagree: v5::InvalidRequestError = refuse(
            &mut client,
            "session.form.list",
            form_scope("ses_form_c"),
            v5::SessionFormListRequest {
                params: v5::SessionFormListRequestParams {
                    session_id: text("ses_form_other"),
                },
            },
        )
        .await;
        assert!(units(&disagree.message).contains("disagree"));
        let unknown: v5::SessionNotFoundError = refuse(
            &mut client,
            "session.form.list",
            form_scope("ses_form_missing"),
            v5::SessionFormListRequest {
                params: v5::SessionFormListRequestParams {
                    session_id: text("ses_form_missing"),
                },
            },
        )
        .await;
        assert_eq!(units(&unknown.session_id), "ses_form_missing");
        server.shutdown().await.unwrap();
    })
    .await;
}
