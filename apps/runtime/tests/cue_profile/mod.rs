use super::support::{
    Client, Socket, basic, insert_session, machine, operation, rejected, services, session_scope,
    start, units,
};
use prost::{Message, Name};
use std::sync::Arc;
use ycoding_core::ycoding_schema::{ObjectEncoder, parse_json};
use ycoding_protocol::{OPERATIONS, connection::ProtocolError, domain_json, limits, v5};
use ycoding_runtime::{Environment, LocalAuth, Settled, standard};

const OP: &str = "cue.profile";
const STATUS: &str = r#"{"action":"status","scope":"knowledge"}"#;

fn encode(id: &str, payload: &str) -> Result<Vec<u8>, domain_json::Error> {
    let value = ObjectEncoder::new()
        .field(
            "params",
            &ObjectEncoder::new().field("sessionID", id).finish(),
        )
        .field("payload", &parse_json(payload).unwrap())
        .finish();
    let request = ycoding_client::from_json(value);
    let name = operation(OP).request_type;
    let bytes = domain_json::encode(&name, &request, limits::INLINE_BODY_BYTES as usize)?;
    assert_eq!(domain_json::decode(&name, &bytes).unwrap(), request);
    Ok(bytes)
}

#[test]
fn only_the_local_session_has_typed_profile_controls() {
    let op = OPERATIONS
        .iter()
        .find(|op| op.diagnostic_name == OP)
        .expect("cue.profile must be available to authenticated local Session clients");
    assert_eq!(op.operation_id, 4136);
    assert_eq!(op.roles, [v5::PeerRole::LocalClient as i32]);
    assert!(op.role_scopes.is_empty());
    assert_eq!(op.scope, v5::ScopeKind::Session as i32);
    assert_eq!(op.mutation, v5::MutationClass::Mutation as i32);
    assert_eq!(op.settlement, v5::Settlement::Completed as i32);
    assert_eq!(op.paging, v5::Paging::Unpaged as i32);
    assert_eq!(op.streaming, v5::Streaming::TypedBulk as i32);
    assert_eq!(op.sensitivity, v5::Sensitivity::Private as i32);
    let id = "ses_cue_operator";
    encode(id, STATUS).unwrap();
    encode(id, r#"{"action":"status"}"#).unwrap();
    let digest = "a".repeat(64);
    for action in [
        "install", "pause", "resume", "retry", "reindex", "switch", "rollback",
    ] {
        let mut fields = format!(
            r#""action":"model-{action}","scope":"repository","profile":"intfloat/multilingual-e5-small","authorized":true"#
        );
        if action != "install" {
            fields.push_str(&format!(r#", "expectedDigest":"{digest}""#));
        }
        if action == "switch" {
            fields.push_str(&format!(
                r#", "baselineDigest":"{}","candidateDigest":"{}""#,
                "b".repeat(64),
                "c".repeat(64)
            ));
        }
        encode(id, &format!("{{{fields}}}")).unwrap();
    }
    for invalid in [
        r#"{}"#,
        r#"{"action":"write"}"#,
        r#"{"action":"status","scope":"machine"}"#,
        r#"{"action":"status","path":"outside"}"#,
        r#"{"action":"status","agent":"build"}"#,
        r#"{"action":"status","permission":"allow"}"#,
        r#"{"action":"model-pause","authorized":"true"}"#,
        r#"{"action":"model-switch","expectedDigest":"abc"}"#,
        r#"{"action":"model-switch","threshold":0}"#,
        r#"{"action":"model-switch","content":"untrusted"}"#,
    ] {
        assert!(
            encode(id, invalid).is_err(),
            "unexpectedly accepted {invalid}"
        );
    }
}

#[compio::test]
async fn authentication_and_session_scope_precede_location_work() {
    let owner = "ses_cue_placement";
    let missing = "ses_cue_absent";
    insert_session(owner, "/project", None).await;
    let server = start(
        services(LocalAuth::with_password("cue-local"), true),
        standard().unwrap(),
    )
    .await;
    assert_eq!(
        Socket::connect(server.address(), &[]).await.err(),
        Some(401)
    );
    let mut client = Client::open(server.address(), &[("Authorization", basic("cue-local"))])
        .await
        .unwrap();
    let request = encode(missing, STATUS).unwrap();
    assert!(matches!(
        client.call_result(OP, machine(), request.clone()).await,
        Err(ProtocolError::Direction)
    ));
    let mismatch = rejected(client.call(OP, session_scope(owner), request.clone()).await);
    assert_eq!(mismatch.type_name, v5::InvalidRequestError::full_name());
    let absent = rejected(client.call(OP, session_scope(missing), request).await);
    assert_eq!(absent.type_name, v5::SessionNotFoundError::full_name());
    assert_eq!(
        units(
            &v5::SessionNotFoundError::decode(absent.payload.as_slice())
                .unwrap()
                .session_id
        ),
        missing
    );
    drop(client);
    server.shutdown().await.unwrap();
}

#[compio::test]
async fn mismatched_local_contract_cannot_enter_profile_management() {
    let id = "ses_cue_old";
    insert_session(id, "/project", None).await;
    let dispatcher = standard().unwrap();
    assert!(dispatcher.greeted("older", &[0; 32]));
    let environment = Arc::new(Environment {
        services: services(LocalAuth::disabled(), true),
        urls: vec![],
        subscriptions: Default::default(),
        uploads: Default::default(),
    });
    let request = v5::Request {
        request_id: "1".into(),
        operation_id: operation(OP).operation_id,
        scope: session_scope(id),
        payload: encode(id, STATUS).unwrap(),
    };
    let Some(Settled::Result(result)) = dispatcher
        .invoke(environment, "older".into(), request)
        .await
    else {
        panic!("expected typed local refusal")
    };
    let Some(v5::result::Outcome::Error(error)) = result.outcome else {
        panic!("mismatched client entered profile management")
    };
    assert_eq!(error.type_name, v5::ForbiddenError::full_name());
}
