use ycoding_core::ycoding_schema::{JsonValue, LosslessString, parse_json};
use ycoding_runtime::connector::mcp::{self, Request};

struct DirectFixture;

impl mcp::DirectTools for DirectFixture {
    fn authorize(&self) -> mcp::DirectFuture<'_, bool> {
        Box::pin(async { true })
    }

    fn list(&self) -> mcp::DirectFuture<'_, Result<JsonValue, ()>> {
        Box::pin(async { Ok(JsonValue::Array(Vec::new())) })
    }

    fn call<'a>(
        &'a self,
        _: &'a JsonValue,
        _: &'a str,
        _: &'a JsonValue,
    ) -> mcp::DirectFuture<'a, (JsonValue, bool)> {
        Box::pin(async { (JsonValue::Null, false) })
    }

    fn cancel<'a>(&'a self, _: &'a JsonValue) -> mcp::DirectFuture<'a, ()> {
        Box::pin(async {})
    }

    fn event_capability(&self) -> mcp::DirectFuture<'_, bool> {
        Box::pin(async { true })
    }
}

fn meta() -> String {
    r#"{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientCapabilities":{},"io.modelcontextprotocol/clientInfo":{"name":"native-events-test","version":"1"}}"#.into()
}

fn headers(method: &str) -> Vec<(String, LosslessString)> {
    vec![
        ("content-type".into(), "application/json".into()),
        (
            "accept".into(),
            "application/json, text/event-stream".into(),
        ),
        ("mcp-protocol-version".into(), "2026-07-28".into()),
        ("mcp-method".into(), method.into()),
    ]
}

fn field<'a>(value: &'a JsonValue, path: &[&str]) -> Option<&'a JsonValue> {
    let mut current = value;
    for name in path {
        let JsonValue::Object(object) = current else {
            return None;
        };
        current = object.get(&(*name).into())?;
    }
    Some(current)
}

#[compio::test]
async fn direct_discovery_advertises_native_events_without_a_relay_context() {
    let method = "server/discover";
    let response = mcp::handle_direct(
        &DirectFixture,
        Request {
            body: format!(
                r#"{{"jsonrpc":"2.0","id":1,"method":"{method}","params":{{"_meta":{}}}}}"#,
                meta()
            )
            .into(),
            headers: headers(method),
        },
    )
    .await;
    assert_eq!(response.status, 200);
    let body = parse_json(&response.body).unwrap();
    assert_eq!(
        field(&body, &["result", "capabilities", "events"]),
        Some(&JsonValue::Object(Default::default()))
    );
}
