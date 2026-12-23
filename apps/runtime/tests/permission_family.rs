mod support;

use prost::Message;
use std::{
    fs,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use support::*;
use ycoding_core::tools::policy::{Effect, permissions::Admission};
use ycoding_core::ycoding_schema::{permission, session};
use ycoding_core::ycoding_store::session::SessionTable;
use ycoding_protocol::{connection::Outcome, v5};
use ycoding_runtime::{LocalAuth, Server, standard};

async fn bounded<F: std::future::Future>(future: F) -> F::Output {
    ycoding_core::exec::timeout(Duration::from_secs(60), future)
        .await
        .expect("test exceeded its time bound")
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

struct Family {
    root: String,
    child: String,
    grandchild: String,
    other: String,
}

async fn family(name: &str) -> Family {
    let directory = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("permission-family-{name}-{}", std::process::id()));
    fs::create_dir_all(&directory).unwrap();
    let directory = fs::canonicalize(directory).unwrap();
    let directory = directory.to_str().unwrap().to_owned();
    let family = Family {
        root: format!("ses_{name}_root"),
        child: format!("ses_{name}_child"),
        grandchild: format!("ses_{name}_grandchild"),
        other: format!("ses_{name}_other"),
    };
    let rows = [
        (family.root.clone(), None),
        (family.child.clone(), Some(family.root.clone())),
        (family.grandchild.clone(), Some(family.child.clone())),
        (family.other.clone(), None),
    ];
    world()
        .store
        .submit(move |tx| {
            for (id, parent) in &rows {
                let mut row = record(id);
                row.parent_id = parent.clone().map(Into::into);
                row.directory = directory.clone().into();
                SessionTable::insert(tx, &row)?;
            }
            Ok(())
        })
        .unwrap()
        .await
        .unwrap();
    family
}

fn sid(id: &str) -> session::Id {
    session::Id::new(id).unwrap()
}

async fn ask(session: &str, id: &str) -> Admission {
    let (_, location) = world()
        .core
        .locations
        .session_async(&sid(session))
        .await
        .unwrap();
    let admission = location
        .permissions
        .ask(
            permission::Request {
                id: permission::Id::new(id).unwrap(),
                session_id: sid(session),
                action: "external_directory".into(),
                resources: vec!["/outside/*".into()],
                save: None,
                metadata: None,
                source: None,
                escalation: None,
                coordination_escalation: None,
                root_session_id: None,
                created: None,
            },
            None,
        )
        .unwrap();
    assert!(admission.effect == Effect::Ask);
    admission
}

async fn read(client: &mut Client, session: &str, family: bool) -> Vec<v5::PermissionRequest> {
    let result: v5::SessionPermissionListResult = success(
        client
            .call(
                "session.permission.list",
                session_scope(session),
                v5::SessionPermissionListRequest {
                    params: v5::SessionPermissionListRequestParams {
                        session_id: text(session),
                    },
                    query: family
                        .then_some(v5::SessionPermissionListRequestQuery { family: Some(true) }),
                }
                .encode_to_vec(),
            )
            .await,
    );
    let mut items = result.data.items;
    items.sort_by_key(|item| units(&item.id));
    items
}

async fn listed(client: &mut Client, session: &str) -> Vec<v5::PermissionRequest> {
    read(client, session, true).await
}

fn ids(items: &[v5::PermissionRequest]) -> Vec<String> {
    items.iter().map(|item| units(&item.id)).collect()
}

fn reply(session: &str, id: &str) -> Vec<u8> {
    v5::SessionPermissionReplyRequest {
        params: v5::SessionPermissionReplyRequestParams {
            session_id: text(session),
            request_id: text(id),
        },
        payload: v5::SessionPermissionReplyRequestPayload {
            reply: v5::PermissionReply::Once as i32,
            message: None,
        },
    }
    .encode_to_vec()
}

fn publications(client: &Client, subscription: &str) -> Vec<v5::public_event::Kind> {
    client
        .batches
        .iter()
        .filter(|batch| batch.subscription_id == subscription)
        .flat_map(|batch| &batch.events)
        .filter(|record| record.durable.is_none())
        .filter_map(|record| {
            v5::PublicEvent::decode(record.event.payload.as_slice())
                .unwrap()
                .kind
        })
        .collect()
}

fn asked(client: &Client, subscription: &str) -> Vec<(String, String, Option<String>, bool)> {
    publications(client, subscription)
        .into_iter()
        .filter_map(|kind| match kind {
            v5::public_event::Kind::PermissionAsked(event) => Some((
                units(&event.data.id),
                units(&event.data.session_id),
                event.data.root_session_id.as_ref().map(units),
                event.data.created.is_some(),
            )),
            _ => None,
        })
        .collect()
}

fn replied(client: &Client, subscription: &str) -> Vec<(String, Option<String>)> {
    publications(client, subscription)
        .into_iter()
        .filter_map(|kind| match kind {
            v5::public_event::Kind::PermissionReplied(event) => Some((
                units(&event.data.request_id),
                event.data.root_session_id.as_ref().map(units),
            )),
            _ => None,
        })
        .collect()
}

fn refused(outcome: Outcome) -> String {
    rejected(outcome).type_name
}

async fn open() -> (Server, Client) {
    let server = start(services(LocalAuth::disabled(), true), standard().unwrap()).await;
    let client = Client::open(server.address(), &[]).await.unwrap();
    (server, client)
}

#[compio::test]
async fn a_root_lists_its_whole_family_and_a_child_only_itself_after_a_reconnect() {
    bounded(async {
        let family = family("listed").await;
        let before = now();
        let _waits = [
            ask(&family.root, "per_listed_1").await,
            ask(&family.child, "per_listed_2").await,
            ask(&family.grandchild, "per_listed_3").await,
            ask(&family.other, "per_listed_4").await,
        ];
        let after = now();
        for _ in 0..2 {
            let (server, mut client) = open().await;
            let root = listed(&mut client, &family.root).await;
            assert_eq!(ids(&root), ["per_listed_1", "per_listed_2", "per_listed_3"]);
            assert!(
                root.iter()
                    .all(|item| item.root_session_id.as_ref().map(units)
                        == Some(family.root.clone()))
            );
            assert!(root.iter().all(|item| {
                item.created
                    .is_some_and(|created| (before..=after).contains(&created))
            }));
            assert_eq!(units(&root[2].session_id), family.grandchild);
            assert_eq!(
                ids(&listed(&mut client, &family.child).await),
                ["per_listed_2"]
            );
            assert_eq!(
                ids(&listed(&mut client, &family.other).await),
                ["per_listed_4"]
            );
            drop(client);
            server.shutdown().await.unwrap();
        }
    })
    .await;
}

#[compio::test]
async fn an_old_shaped_request_returns_only_the_parents_own_requests() {
    bounded(async {
        let family = family("old_shape").await;
        let _waits = [
            ask(&family.root, "per_old_shape_1").await,
            ask(&family.child, "per_old_shape_2").await,
        ];
        let (server, mut client) = open().await;
        let own = read(&mut client, &family.root, false).await;
        assert_eq!(ids(&own), ["per_old_shape_1"]);
        assert!(
            own.iter()
                .all(|item| units(&item.session_id) == family.root)
        );
        server.shutdown().await.unwrap();
    })
    .await;
}

#[compio::test]
async fn a_live_session_view_never_receives_a_descendant_and_the_parent_answer_settles_it_once() {
    bounded(async {
        let family = family("live").await;
        let (server, mut client) = open().await;
        let session = session_scope(&family.root);
        let everything = v5::Scope {
            target: Some(v5::scope::Target::Global(v5::Empty {})),
        };
        let mut subscriptions = Vec::new();
        for scope in [session, everything.clone()] {
            let request = client
                .send(
                    "event.subscribe",
                    everything.clone(),
                    v5::EventSubscribeRequest {
                        scope: scope.clone(),
                    }
                    .encode_to_vec(),
                )
                .await;
            subscriptions.push(client.subscribe_events(&request, scope).await);
        }
        let [own, global] = [subscriptions[0].clone(), subscriptions[1].clone()];
        let wait = ask(&family.grandchild, "per_live_child")
            .await
            .wait
            .unwrap();
        while asked(&client, &global).is_empty() {
            client.step().await;
        }
        assert_eq!(
            asked(&client, &global),
            [(
                "per_live_child".to_owned(),
                family.grandchild.clone(),
                Some(family.root.clone()),
                true
            )]
        );

        let foreign = refused(
            client
                .call(
                    "session.permission.reply",
                    session_scope(&family.other),
                    reply(&family.other, "per_live_child"),
                )
                .await,
        );
        assert_eq!(foreign, "ycoding.v5.PermissionNotFoundError");

        let _: v5::SessionPermissionReplyResult = success(
            client
                .call(
                    "session.permission.reply",
                    session_scope(&family.grandchild),
                    reply(&family.grandchild, "per_live_child"),
                )
                .await,
        );
        wait.await.unwrap().unwrap();
        while replied(&client, &global).is_empty() {
            client.step().await;
        }
        assert_eq!(
            replied(&client, &global),
            [("per_live_child".to_owned(), Some(family.root.clone()))]
        );

        let repeated = refused(
            client
                .call(
                    "session.permission.reply",
                    session_scope(&family.grandchild),
                    reply(&family.grandchild, "per_live_child"),
                )
                .await,
        );
        assert_eq!(repeated, "ycoding.v5.PermissionNotFoundError");
        assert!(listed(&mut client, &family.root).await.is_empty());
        assert!(asked(&client, &own).is_empty());
        assert!(replied(&client, &own).is_empty());
        assert_eq!(replied(&client, &global).len(), 1);
        server.shutdown().await.unwrap();
    })
    .await;
}
