use super::*;

#[test]
fn ordinary_executor_requests_do_not_gain_session_control() {
    owned(|context| {
        Box::pin(async move {
            let fixture = Fixture::new(&context).await;
            let admissions = fixture.host.admission_counts();
            assert_eq!(admissions, (0, 0));
            let (root, _) = fixture.locations.session(&fixture.host.root).unwrap();
            let mut served = Served::ordinary(&fixture).await;
            let discovery = served.read_environment_config(&fixture.home).await;
            let servers = projected_mcp_servers(&discovery);
            assert!(!servers.contains_key("ycoding_app"));
            assert!(!servers.contains_key("ycoding"));
            let target =
                url::Url::parse(crate::dots::carrier::executor_rpc::core_adapter::DIRECT_MCP_URL)
                    .unwrap();
            let prompt = ObjectEncoder::new()
                .field("sessionID", &fixture.host.root)
                .field("requestID", "ordinary-request")
                .field("text", "Check status")
                .finish();
            for (method, params) in [
                (
                    "tools/list",
                    ObjectEncoder::new().field("_meta", &mcp_meta()).finish(),
                ),
                (
                    "tools/call",
                    ObjectEncoder::new()
                        .field("name", "session_list")
                        .field("arguments", &ObjectEncoder::new().finish())
                        .field("_meta", &mcp_meta())
                        .finish(),
                ),
                (
                    "tools/call",
                    ObjectEncoder::new()
                        .field("name", "session_prompt")
                        .field("arguments", &prompt)
                        .field("_meta", &mcp_meta())
                        .finish(),
                ),
            ] {
                let body = ObjectEncoder::new()
                    .field("jsonrpc", "2.0")
                    .field("id", &1.0)
                    .field("method", method)
                    .field("params", &params)
                    .finish();
                let reply = served.mcp_request(&target, body).await;
                let (current, _) = fixture.locations.session(&root.id).unwrap();
                assert_eq!(current, root);
                assert_eq!(fixture.host.admission_counts(), admissions);
                let error = serving_field(&reply, "error");
                assert_eq!(
                    serving_field(error, "code"),
                    &JsonValue::Number(-32001.0),
                    "ordinary executor {method}: {}",
                    stringify_json(error)
                );
                assert_eq!(serving_text(error, "message"), "Direct MCP is unavailable");
            }
            served.close().await;
            assert_eq!(fixture.host.admission_counts(), admissions);
        })
    });
}
