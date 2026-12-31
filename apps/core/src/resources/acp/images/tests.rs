use super::*;
use crate::{
    exec,
    resources::{acp::client::Client, downstream::IsolatedWorkspace},
    tools::{
        builtin::antigravity::{CatalogSource, acp::spawn_images},
        context::Context,
    },
};
use agent_client_protocol::{Channel, TransportFrame};
use futures_util::StreamExt;
use openssl::base64::decode_block;
use serde_json::{Value, json};
use std::{os::unix::fs::PermissionsExt, path::Path, time::Duration};
use ycoding_ai::image;

const SESSION: &str = "1e57b9b8-409f-4ca9-bbb0-1fab31107162";
const OTHER: &str = "ff33cf08-0476-4aa6-9888-5ad7c0356d49";
const BRIEF: &str = "A green ceramic teapot on cream";
const EDIT: &str = "Change the teapot to blue, keeping its shape and setting";
const GREEN: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGMQ6XH5DwADgAHknm6XcAAAAABJRU5ErkJggg==";
const CREAM: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGP4/+38fwAJgAPEIlHA+AAAAABJRU5ErkJggg==";

fn generate() -> Request {
    Request {
        prompt: BRIEF.into(),
        images: Vec::new(),
        target: None,
    }
}

fn edit() -> Request {
    Request {
        prompt: EDIT.into(),
        images: [CREAM, GREEN]
            .map(|data| image::Input::Bytes {
                data: decode_block(data).unwrap(),
                media_type: "image/png".into(),
            })
            .into(),
        target: Some(1),
    }
}

fn selected_prompt(cwd: &Path, brief: &str, inputs: &[(&str, &str)]) -> String {
    assert!(cwd.is_absolute());
    let entries = inputs
        .iter()
        .map(|&(name, role)| json!({"path":cwd.join(name),"role":role}))
        .collect::<Vec<_>>();
    format!(
        "{brief}\n\nUse only these local image inputs in order: {}",
        serde_json::to_string(&entries).unwrap()
    )
}

fn edit_prompt(cwd: &Path) -> String {
    selected_prompt(
        cwd,
        EDIT,
        &[
            ("ycoding-input-1.png", "reference"),
            ("ycoding-input-2.png", "target"),
        ],
    )
}

async fn check_copy(cwd: &Path, name: &str, expected: &[u8]) {
    use std::os::unix::fs::MetadataExt;

    let path = cwd.join(name);
    let meta = exec::fs::symlink_metadata(&path)
        .await
        .expect("missing selected input in the private ACP workspace");
    assert!(meta.is_file());
    assert_eq!(meta.uid(), exec::fs::metadata(cwd).await.unwrap().uid());
    assert_eq!(meta.nlink(), 1);
    assert_eq!(meta.mode() & 0o7777, 0o600);
    assert!(exec::fs::read(path).await.unwrap() == expected);
}

async fn check_edit_copies(cwd: &Path) {
    assert_eq!(exec::fs::read_dir_entries(cwd).await.unwrap().len(), 2);
    check_copy(cwd, "ycoding-input-1.png", &decode_block(CREAM).unwrap()).await;
    check_copy(cwd, "ycoding-input-2.png", &decode_block(GREEN).unwrap()).await;
}

fn initialized() -> Value {
    json!({"protocolVersion":1,"agentCapabilities":{
        "promptCapabilities":{"image":true,"audio":true,"embeddedContext":true},
        "sessionCapabilities":{"close":{}},
        "_meta":{"antigravity":{"tier":true}}
    }})
}

fn opened() -> Value {
    json!({"sessionId":SESSION,"_meta":{"antigravity":{"tier":{"id":"g1-ultra-tier"}}}})
}

struct Peer<'a> {
    wire: Channel,
    prompts: usize,
    cwd: &'a Path,
    home: &'a Path,
    context: &'a Context,
}

impl Peer<'_> {
    async fn next(&mut self) -> Option<Value> {
        let TransportFrame::Single(message) = self.wire.rx.next().await? else {
            panic!("malformed client frame");
        };
        Some(serde_json::to_value(message).unwrap())
    }

    async fn expect(&mut self, method: &str) -> Value {
        let message = self
            .next()
            .await
            .unwrap_or_else(|| panic!("missing {method}"));
        assert_eq!(message["method"], method);
        self.prompts += usize::from(method == "session/prompt");
        assert_eq!(message["jsonrpc"], "2.0");
        assert!(!message["id"].is_null());
        message
    }

    fn send(&self, message: Value) {
        self.wire
            .tx
            .unbounded_send(TransportFrame::Single(
                serde_json::from_value(message).unwrap(),
            ))
            .unwrap();
    }

    fn respond(&self, request: &Value, result: Value) {
        self.send(json!({"jsonrpc":"2.0","id":request["id"],"result":result}));
    }

    fn update(&self, session: &str, update: Value) {
        self.send(json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":session,"update":update}}));
    }

    async fn initialize(&mut self, response: Value) {
        let init = self.expect("initialize").await;
        let params = &init["params"];
        assert_eq!(params["protocolVersion"], 1);
        for permission in ["/terminal", "/fs/readTextFile", "/fs/writeTextFile"] {
            assert_ne!(
                params["clientCapabilities"].pointer(permission),
                Some(&json!(true))
            );
        }
        self.respond(&init, response);
    }

    fn check_open(&self, open: &Value) {
        assert_eq!(open["method"], "session/new");
        assert!(!open["id"].is_null());
        assert_eq!(open["params"]["cwd"], json!(self.cwd));
        assert_eq!(open["params"]["mcpServers"], json!([]));
        assert!(
            open["params"]
                .pointer("/_meta/antigravity/eagerMcpServers")
                .is_none()
        );
        assert!(!open.to_string().contains(BRIEF));
        assert!(!open.to_string().contains(EDIT));
    }

    async fn new_session(&mut self) -> Value {
        let open = self.expect("session/new").await;
        self.check_open(&open);
        exec::fs::create_dir_all(self.artifacts()).await.unwrap();
        open
    }

    fn artifacts(&self) -> std::path::PathBuf {
        self.home
            .join(".gemini/antigravity-cli/brain")
            .join(SESSION)
    }

    fn native_start(brief: &str) -> Value {
        let args = json!({"Prompt":brief,"Role":"Image Generator","TypeName":"image-generator"});
        json!({
            "sessionUpdate":"tool_call", "toolCallId":"0e1a2b3c4d5e6f7a8b9c0d1e", "kind":"other",
            "name":"invoke_subagent", "args":args, "rawInput":args, "status":"in_progress"
        })
    }

    fn native(&self, brief: &str) -> Value {
        let mut call = Self::native_start(brief);
        self.update(SESSION, call.clone());
        call["sessionUpdate"] = json!("tool_call_update");
        call["status"] = json!("completed");
        call
    }

    fn text(&self, text: &str) {
        self.update(
            SESSION,
            json!({"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":text}}),
        );
    }

    async fn close(&mut self) {
        let close = self.expect("session/close").await;
        assert_eq!(close["params"], json!({"sessionId":SESSION}));
        self.respond(&close, json!({}));
    }
}

async fn exercise(
    request: Request,
    agent: impl AsyncFnOnce(&mut Peer<'_>),
) -> Result<image::Response, Error> {
    let selected = !request.images.is_empty();
    exercise_checked(request, agent, async |cwd, _| {
        if selected {
            assert!(
                exec::fs::read_dir_entries(cwd).await.unwrap().is_empty(),
                "input copies remained after run_with_home returned"
            );
        }
    })
    .await
}

async fn exercise_checked(
    request: Request,
    agent: impl AsyncFnOnce(&mut Peer<'_>),
    check: impl AsyncFnOnce(&Path, &Path),
) -> Result<image::Response, Error> {
    let (cwd, home) = exec::spawn_blocking(|| {
        (
            IsolatedWorkspace::new("ycoding-acp-images-test-").unwrap(),
            IsolatedWorkspace::new("ycoding-acp-images-home-").unwrap(),
        )
    })
    .await
    .unwrap();
    let context = Context::new("ses_image_only", "build", "msg_image", "call_image").unwrap();
    let (host, wire) = Channel::duplex();
    let mut client = Client::open(host).await.unwrap();
    let mut peer = Peer {
        wire,
        prompts: 0,
        cwd: cwd.path(),
        home: home.path(),
        context: &context,
    };
    let mut dispatched = 0;
    let operation = async {
        let result = run_with_home(
            &mut client,
            cwd.path(),
            home.path(),
            &context,
            request,
            || dispatched += 1,
        )
        .await;
        check(cwd.path(), home.path()).await;
        client.close().await.unwrap();
        result
    };
    let script = async {
        agent(&mut peer).await;
        assert!(
            peer.next().await.is_none(),
            "unexpected ACP message after settlement"
        );
    };
    let (result, ()) = exec::timeout(
        Duration::from_secs(5),
        futures_util::future::join(operation, script),
    )
    .await
    .expect("ACP image request or cleanup stalled");
    assert_eq!(
        dispatched, peer.prompts,
        "only published prompts count as attempts"
    );
    exec::spawn_blocking(move || drop((cwd, home)))
        .await
        .unwrap();
    result
}

async fn turn(
    request: Request,
    agent: impl AsyncFnOnce(&mut Peer<'_>, Value),
) -> Result<image::Response, Error> {
    exercise(request, async |peer| {
        peer.initialize(initialized()).await;
        let open = peer.new_session().await;
        peer.respond(&open, opened());
        let prompt = peer.expect("session/prompt").await;
        assert_eq!(prompt["params"]["sessionId"], SESSION);
        agent(peer, prompt).await;
        peer.close().await;
    })
    .await
}

fn failure(result: Result<image::Response, Error>) -> Error {
    let Err(error) = result else {
        panic!("unverified ACP data became an image")
    };
    let diagnostic = format!("{error:?} {}", error.code());
    for private in [BRIEF, EDIT, SESSION, OTHER, "private-marker", "iVBOR"] {
        assert!(!diagnostic.contains(private));
    }
    error
}

async fn catalog_fixture() -> (IsolatedWorkspace, CatalogSource) {
    exec::spawn_blocking(|| {
        use std::{fs::OpenOptions, io::Write, os::unix::fs::OpenOptionsExt};

        let root = IsolatedWorkspace::new("ycoding-image-candidate-").unwrap();
        let source = CatalogSource::local(
            root.path().as_os_str().to_owned(),
            Some(root.path().to_owned()),
        );
        let script = include_str!("../../../../tests/fixtures/antigravity/acp.sh")
            .replace("g1-pro-tier", "free-tier");
        let mut cli = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o700)
            .open(root.path().join("agy"))
            .unwrap();
        cli.write_all(
            br#"#!/bin/sh
printf '%s\n' "$3" >> "${0%/*}/calls"
if [ "$3" = models ] && [ -f "${0%/*}/signed-out" ]; then
  printf '%s\n' 'You are not logged into Antigravity.' >&2
  exit 1
fi
"#,
        )
        .unwrap();
        cli.write_all(script.as_bytes()).unwrap();
        (root, source)
    })
    .await
    .unwrap()
}

#[compio::test]
async fn repeated_image_candidate_checks_never_launch_the_cli_or_probe_its_catalog() {
    let (root, source) = catalog_fixture().await;
    assert!(source.image_candidate().await);
    assert!(source.clone().image_candidate().await);
    let cli = root.path().join("agy");
    exec::fs::rename(&cli, root.path().join("not-agy"))
        .await
        .unwrap();
    assert!(!source.image_candidate().await);
    exec::fs::write(&cli, b"not executable").await.unwrap();
    assert!(!source.image_candidate().await);
    assert!(
        !exec::fs::try_exists(root.path().join("calls"))
            .await
            .unwrap()
    );
    exec::spawn_blocking(move || drop(root)).await.unwrap();
}

#[compio::test]
async fn known_sign_out_and_free_tier_exclude_the_image_candidate_without_a_new_probe() {
    use crate::tools::builtin::antigravity::Error::{AuthenticationRequired, SubscriptionRequired};

    let (root, source) = catalog_fixture().await;
    let calls = root.path().join("calls");
    let signed_out = root.path().join("signed-out");
    exec::fs::write(&signed_out, b"").await.unwrap();
    assert_eq!(source.connect().await.err(), Some(AuthenticationRequired));
    assert!(!source.image_candidate().await);
    assert_eq!(exec::fs::read_to_string(&calls).await.unwrap(), "models\n");

    exec::fs::remove_file(signed_out).await.unwrap();
    assert_eq!(source.connect().await.err(), Some(SubscriptionRequired));
    assert!(!source.clone().image_candidate().await);
    assert!(!source.image_candidate().await);
    assert_eq!(
        exec::fs::read_to_string(&calls).await.unwrap(),
        "models\nmodels\nacp\n"
    );
    exec::spawn_blocking(move || drop(root)).await.unwrap();
}

#[compio::test]
async fn image_launch_is_private_unpooled_and_never_spends_personal_credits() {
    let executable = Path::new("/synthetic/agy");
    let first = spawn_images(executable).await.unwrap();
    let second = spawn_images(executable).await.unwrap();
    assert_ne!(first.cwd, second.cwd);
    for spawn in [first, second] {
        assert_eq!(spawn.executable, executable);
        assert!(spawn.lifetime.is_some());
        assert!(spawn.cwd.is_absolute());
        let metadata = exec::fs::symlink_metadata(&spawn.cwd).await.unwrap();
        assert!(metadata.is_dir());
        assert_eq!(metadata.permissions().mode() & 0o777, 0o700);
        assert!(
            exec::fs::read_dir_entries(&spawn.cwd)
                .await
                .unwrap()
                .is_empty()
        );
        assert_eq!(spawn.args[0], "--settings");
        assert_eq!(
            spawn.args[2..],
            [
                "acp",
                "--disable-telemetry",
                "--include-default-customizations=false",
                "--log-file",
                "/dev/null"
            ]
        );
        let settings: Value = serde_json::from_str(&spawn.args[1]).unwrap();
        assert_eq!(settings["modelProvider"], "");
        assert_eq!(settings["useG1Credits"], false);
        assert_eq!(settings["agentMode"], "");
        assert_eq!(settings["toolPermission"], "strict");
        assert_eq!(settings["allowNonWorkspaceAccess"], false);
        let rules = &settings["permissions"];
        assert!(rules.get("allow").is_none());
        assert_eq!(rules["ask"], json!([]));
        let deny = rules["deny"].as_array().unwrap();
        for action in [
            "command",
            "unsandboxed",
            "read_url",
            "execute_url",
            "download_url",
            "mcp",
            "subagent",
            "read_file",
            "write_file",
        ] {
            assert!(deny.contains(&json!(format!("{action}(*)"))), "{action}");
        }
        for key in [
            "OPENAI_API_KEY",
            "GOOGLE_API_KEY",
            "GEMINI_API_KEY",
            "GOOGLE_APPLICATION_CREDENTIALS",
            "GOOGLE_GENAI_USE_VERTEXAI",
            "ANTIGRAVITY_API_KEY",
            "HTTPS_PROXY",
            "YCODING_MCP_TOKEN",
        ] {
            assert!(!spawn.environment.contains_key(key), "{key}");
        }
        let cwd = spawn.cwd.clone();
        exec::spawn_blocking(move || drop(spawn)).await.unwrap();
        assert!(!exec::fs::try_exists(cwd).await.unwrap());
    }
}

#[compio::test]
async fn cli_authentication_and_subscription_must_be_confirmed_before_prompt() {
    let result = exercise(generate(), async |peer| {
        peer.initialize(initialized()).await;
        let open = peer.new_session().await;
        peer.send(json!({"jsonrpc":"2.0","id":open["id"],"error":{"code":-32000,"message":"private-marker"}}));
    }).await;
    assert_eq!(failure(result).code(), "authentication");

    for tier in [
        Value::Null,
        json!("free-tier"),
        json!("g1-ultra-tier-extra"),
    ] {
        let result = exercise(generate(), async |peer| {
            peer.initialize(initialized()).await;
            let open = peer.new_session().await;
            let mut response = opened();
            response["_meta"]["antigravity"]["tier"] = json!({"id":tier,"name":"Google AI Ultra"});
            peer.respond(&open, response);
            peer.close().await;
        })
        .await;
        assert_eq!(failure(result).code(), "subscription");
    }
}

#[compio::test]
async fn missing_capabilities_do_not_send_the_edit_even_when_session_metadata_claims_ultra() {
    for (field, expected) in [
        ("/_meta/antigravity/tier", "subscription"),
        ("/promptCapabilities/image", "capability"),
    ] {
        let result = exercise(edit(), async |peer| {
            let mut init = initialized();
            *init["agentCapabilities"].pointer_mut(field).unwrap() = json!(false);
            peer.initialize(init).await;
            if let Some(open) = peer.next().await {
                peer.check_open(&open);
                peer.respond(&open, opened());
                peer.close().await;
            }
        })
        .await;
        assert_eq!(failure(result).code(), expected, "{field}");
    }
}

#[compio::test]
async fn a_session_id_cannot_redirect_artifact_resolution() {
    for id in ["", "..", "../other", "/unrelated", "file:///unrelated"] {
        let result = exercise(generate(), async |peer| {
            peer.initialize(initialized()).await;
            let open = peer.new_session().await;
            let mut response = opened();
            response["sessionId"] = json!(id);
            peer.respond(&open, response);
            if let Some(close) = peer.next().await {
                assert_eq!(close["method"], "session/close");
                assert_eq!(close["params"], json!({"sessionId":id}));
                peer.respond(&close, json!({}));
            }
        })
        .await;
        assert_eq!(failure(result).code(), "protocol");
    }
}

#[compio::test]
async fn failed_prompt_is_classified_without_private_data_or_a_second_dispatch() {
    for (code, message, expected) in [
        (-32000, "authentication required", "authentication"),
        (-32603, "Quota exceeded", "quota"),
        (-32603, "Too many requests: rate limit hit", "rate_limit"),
    ] {
        let result = turn(generate(), async |peer, prompt| {
            peer.send(json!({"jsonrpc":"2.0","id":prompt["id"],"error":{
                "code":code,"message":format!("{message} private-marker"),"data":{"prompt":BRIEF,"bytes":GREEN}
            }}));
        }).await;
        assert_eq!(failure(result).code(), expected);
    }
}

fn native_guidance<'a>(block: &'a Value, brief: &str) -> &'a str {
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "PascalCase", deny_unknown_fields)]
    struct Arguments {
        role: String,
        type_name: String,
        prompt: String,
    }

    assert_eq!(block["type"], "text");
    let text = block["text"].as_str().unwrap();
    let (guidance, line) = text
        .rsplit_once('\n')
        .expect("the native arguments must occupy their own final line");
    assert!(
        line.starts_with('{') && line.ends_with('}'),
        "the final line must contain only the native argument object"
    );
    let args: Arguments = serde_json::from_str(line).expect("exact native argument object");
    assert_eq!(args.role, "Image Generator");
    assert_eq!(args.type_name, "image-generator");
    assert!(args.prompt == brief, "native Prompt must match the brief");
    assert!(guidance.contains("image-generator") || guidance.contains("invoke_subagent"));
    assert!(guidance.to_ascii_lowercase().contains("verbatim"));
    assert!(!guidance.contains(brief));
    assert!(!guidance.contains(&serde_json::to_string(brief).unwrap()));
    assert!(!guidance.lines().any(|s| s.trim_start().starts_with('{')));
    assert!(!guidance.contains("iVBOR") && !guidance.contains("mcp_ycoding_"));
    guidance
}

#[compio::test]
async fn generation_preserves_quoted_multiline_unicode_in_one_native_argument_object() {
    for brief in [
        BRIEF,
        "A green ceramic teapot marked \"茶\" on cream.\nPaint a blue \\ on the lid — café.",
    ] {
        let request = Request {
            prompt: brief.into(),
            ..generate()
        };
        let result = turn(request, async |peer, prompt| {
            let blocks = prompt["params"]["prompt"].as_array().unwrap();
            assert_eq!(blocks.len(), 1);
            native_guidance(&blocks[0], brief);
            let done = peer.native(brief);
            let file = peer.artifacts().join("teapot.png");
            exec::fs::write(&file, decode_block(GREEN).unwrap())
                .await
                .unwrap();
            peer.update(SESSION, done);
            peer.text(&format!("file://{}", file.display()));
            peer.respond(&prompt, json!({"stopReason":"end_turn"}));
        })
        .await
        .unwrap();
        assert_eq!(result.images.len(), 1);
        assert!(result.images[0].data == image::Data::Bytes(decode_block(GREEN).unwrap()));
    }
}

#[compio::test]
async fn edit_sends_only_scoped_text_and_ordered_negotiated_image_blocks() {
    let result = turn(edit(), async |peer, prompt| {
        let blocks = prompt["params"]["prompt"].as_array().unwrap();
        assert_eq!(blocks.len(), 3);
        let guidance = native_guidance(&blocks[0], &edit_prompt(peer.cwd)).to_ascii_lowercase();
        assert!(!guidance.contains("ycoding-input-"));
        check_edit_copies(peer.cwd).await;
        assert!(guidance.contains("edit image 2") && guidance.contains("target"));
        assert!(guidance.contains("reference"));
        let mut images = Vec::new();
        let mut text = String::new();
        for block in blocks {
            match block["type"].as_str() {
                Some("text") => text.push_str(block["text"].as_str().unwrap()),
                Some("image") => images.push(block),
                _ => panic!("unexpected prompt content"),
            }
        }
        assert!(text.contains("image-generator"));
        assert!(text.to_ascii_lowercase().contains("target"));
        assert_eq!(text.matches(EDIT).count(), 1);
        assert!(!text.contains("iVBOR") && !text.contains("mcp_ycoding_"));
        assert_eq!(images.len(), 2);
        for (block, data) in images.into_iter().zip([CREAM, GREEN]) {
            assert!(block == &json!({"type":"image","mimeType":"image/png","data":data}));
        }
        peer.respond(&prompt, json!({"stopReason":"refusal"}));
    })
    .await;
    assert_eq!(failure(result).code(), "refusal");
}

#[compio::test]
async fn selected_inputs_stage_only_after_subscription_and_preserve_every_reference_in_order() {
    let mut jpeg = Vec::new();
    ::image::codecs::jpeg::JpegEncoder::new(&mut jpeg)
        .encode(&[37, 106, 72], 1, 1, ::image::ExtendedColorType::Rgb8)
        .unwrap();
    let mut webp = Vec::new();
    ::image::codecs::webp::WebPEncoder::new_lossless(&mut webp)
        .encode(&[55, 96, 217], 1, 1, ::image::ExtendedColorType::Rgb8)
        .unwrap();
    let selected = [
        (
            "ycoding-input-1.png",
            "image/png",
            decode_block(GREEN).unwrap(),
        ),
        ("ycoding-input-2.jpg", "image/jpeg", jpeg),
        ("ycoding-input-3.webp", "image/webp", webp),
        (
            "ycoding-input-4.png",
            "image/png",
            decode_block(CREAM).unwrap(),
        ),
        (
            "ycoding-input-5.png",
            "image/png",
            decode_block(GREEN).unwrap(),
        ),
    ];
    let brief = "Use the \"茶\" pattern.\nKeep the café lighting.";
    for count in 1..=5 {
        let inputs = &selected[..count];
        let request = Request {
            prompt: format!("  {brief}\n"),
            images: inputs
                .iter()
                .map(|(_, mime, bytes)| image::Input::Bytes {
                    data: bytes.clone(),
                    media_type: (*mime).into(),
                })
                .collect(),
            target: None,
        };
        let result = exercise(request, async |peer| {
            peer.initialize(initialized()).await;
            let open = peer.new_session().await;
            assert!(exec::fs::read_dir_entries(peer.cwd).await.unwrap().is_empty());
            peer.respond(&open, opened());
            let prompt = peer.expect("session/prompt").await;
            assert_eq!(prompt["params"]["sessionId"], SESSION);
            let blocks = prompt["params"]["prompt"].as_array().unwrap();
            assert_eq!(blocks.len(), count + 1);
            let paths: Vec<_> = inputs.iter().map(|(name, _, _)| (*name, "reference")).collect();
            let expected = selected_prompt(peer.cwd, brief, &paths);
            let guidance = native_guidance(&blocks[0], &expected);
            assert!(!guidance.contains("ycoding-input-") && !guidance.contains("café"));
            assert_eq!(exec::fs::read_dir_entries(peer.cwd).await.unwrap().len(), count);
            for (block, (name, mime, bytes)) in blocks[1..].iter().zip(inputs) {
                check_copy(peer.cwd, name, bytes).await;
                assert!(block == &json!({"type":"image","mimeType":mime,"data":openssl::base64::encode_block(bytes)}));
            }
            let done = peer.native(&expected);
            let path = peer.artifacts().join("result.png");
            exec::fs::write(&path, decode_block(CREAM).unwrap()).await.unwrap();
            for (name, _, bytes) in inputs {
                check_copy(peer.cwd, name, bytes).await;
            }
            peer.update(SESSION, done);
            peer.text(&format!("file://{}", path.display()));
            peer.respond(&prompt, json!({"stopReason":"end_turn"}));
            peer.close().await;
        }).await.unwrap();
        assert_eq!(result.images.len(), 1);
        assert!(result.images[0].data == image::Data::Bytes(decode_block(CREAM).unwrap()));
    }
}

#[compio::test]
async fn selected_inputs_denied_subscription_never_receives_copies_or_a_prompt() {
    let result = exercise(edit(), async |peer| {
        peer.initialize(initialized()).await;
        let open = peer.new_session().await;
        assert!(
            exec::fs::read_dir_entries(peer.cwd)
                .await
                .unwrap()
                .is_empty()
        );
        let mut free = opened();
        free["_meta"]["antigravity"]["tier"]["id"] = json!("free-tier");
        peer.respond(&open, free);
        peer.close().await;
        assert!(
            exec::fs::read_dir_entries(peer.cwd)
                .await
                .unwrap()
                .is_empty()
        );
    })
    .await;
    assert_eq!(failure(result).code(), "subscription");
}

#[compio::test]
async fn selected_inputs_invalid_or_excess_images_fail_before_any_acp_message() {
    for case in ["empty", "mismatched", "unresolved", "six"] {
        let mut request = edit();
        match case {
            "empty" => {
                request.images[1] = image::Input::Bytes {
                    data: Vec::new(),
                    media_type: "image/png".into(),
                }
            }
            "mismatched" => {
                request.images[1] = image::Input::Bytes {
                    data: decode_block(GREEN).unwrap(),
                    media_type: "image/jpeg".into(),
                }
            }
            "unresolved" => {
                request.images[1] =
                    image::Input::Url("https://example.invalid/private-marker.png".into())
            }
            "six" => request.images.resize(6, request.images[0].clone()),
            _ => unreachable!(),
        }
        let result = exercise(request, async |peer| {
            assert!(peer.next().await.is_none(), "{case}");
        })
        .await;
        assert_eq!(failure(result).code(), "invalid_input", "{case}");
    }
}

#[compio::test]
async fn selected_inputs_abandoned_single_target_is_removed_with_the_private_workspace() {
    let (workspace, home) = exec::spawn_blocking(|| {
        (
            IsolatedWorkspace::new("ycoding-acp-\"quoted\"-").unwrap(),
            IsolatedWorkspace::new("ycoding-acp-home-").unwrap(),
        )
    })
    .await
    .unwrap();
    let cwd = workspace.path().to_owned();
    let context = Context::new("ses_image_only", "build", "msg_image", "call_image").unwrap();
    let (host, wire) = Channel::duplex();
    let mut client = Client::open(host).await.unwrap();
    let mut dispatched = 0;
    {
        let mut peer = Peer {
            wire,
            prompts: 0,
            cwd: &cwd,
            home: home.path(),
            context: &context,
        };
        let mut request = edit();
        request.images.remove(0);
        request.target = Some(0);
        let work = run_with_home(&mut client, &cwd, home.path(), &context, request, || {
            dispatched += 1
        });
        let active = async {
            peer.initialize(initialized()).await;
            let open = peer.new_session().await;
            peer.respond(&open, opened());
            let prompt = peer.expect("session/prompt").await;
            let blocks = prompt["params"]["prompt"].as_array().unwrap();
            assert_eq!(prompt["params"]["sessionId"], SESSION);
            assert_eq!(blocks.len(), 2);
            let expected = selected_prompt(&cwd, EDIT, &[("ycoding-input-1.png", "target")]);
            native_guidance(&blocks[0], &expected);
            assert!(blocks[1] == json!({"type":"image","mimeType":"image/png","data":GREEN}));
            peer.update(SESSION, Peer::native_start(&expected));
            check_copy(&cwd, "ycoding-input-1.png", &decode_block(GREEN).unwrap()).await;
        };
        exec::timeout(Duration::from_secs(5), async {
            futures_util::pin_mut!(work, active);
            assert!(matches!(
                futures_util::future::select(work, active).await,
                futures_util::future::Either::Right(_)
            ));
        })
        .await
        .unwrap();
    }
    assert_eq!(dispatched, 1);
    drop(client);
    exec::spawn_blocking(move || drop((workspace, home)))
        .await
        .unwrap();
    assert!(!exec::fs::try_exists(cwd).await.unwrap());
}

#[compio::test]
async fn selected_inputs_reject_a_second_name_conflict_without_replacing_or_leaking_files() {
    use std::{
        fs,
        os::unix::fs::{MetadataExt, symlink},
    };

    for case in ["file", "directory", "symlink", "dangling", "hardlink"] {
        let identity = std::cell::OnceCell::new();
        let result = exercise_checked(
            edit(),
            async |peer| {
                peer.initialize(initialized()).await;
                let open = peer.new_session().await;
                let path = peer.cwd.join("ycoding-input-2.png");
                let outside = peer.home.join("private-marker");
                let meta = exec::spawn_blocking(move || {
                    fs::write(&outside, b"not selected").unwrap();
                    match case {
                        "file" => fs::write(&path, b"preexisting").unwrap(),
                        "directory" => fs::create_dir(&path).unwrap(),
                        "symlink" => symlink(&outside, &path).unwrap(),
                        "dangling" => symlink(outside.with_extension("missing"), &path).unwrap(),
                        "hardlink" => fs::hard_link(&outside, &path).unwrap(),
                        _ => unreachable!(),
                    }
                    fs::symlink_metadata(path).unwrap()
                })
                .await
                .unwrap();
                identity.set((meta.dev(), meta.ino(), meta.mode())).unwrap();
                peer.respond(&open, opened());
                peer.close().await;
            },
            async |cwd, home| {
                assert_eq!(
                    exec::fs::read_dir_entries(cwd).await.unwrap().len(),
                    1,
                    "{case}"
                );
                let path = cwd.join("ycoding-input-2.png");
                let meta = exec::fs::symlink_metadata(&path).await.unwrap();
                assert_eq!(identity.get(), Some(&(meta.dev(), meta.ino(), meta.mode())));
                let outside = home.join("private-marker");
                assert_eq!(exec::fs::read(&outside).await.unwrap(), b"not selected");
                assert!(
                    !exec::fs::try_exists(outside.with_extension("missing"))
                        .await
                        .unwrap()
                );
                if case == "file" {
                    assert_eq!(exec::fs::read(path).await.unwrap(), b"preexisting");
                }
            },
        )
        .await;
        failure(result);
    }
}

#[compio::test]
async fn selected_inputs_reject_redirected_workspace_without_writing_through_it() {
    let result = exercise_checked(
        edit(),
        async |peer| {
            peer.initialize(initialized()).await;
            let open = peer.new_session().await;
            let cwd = peer.cwd.to_owned();
            let moved = peer.home.join("original");
            let redirect = peer.home.join("redirect");
            exec::spawn_blocking(move || {
                std::fs::rename(&cwd, moved).unwrap();
                std::fs::create_dir(&redirect).unwrap();
                std::fs::write(redirect.join("private-marker"), b"unrelated").unwrap();
                std::os::unix::fs::symlink(redirect, cwd).unwrap();
            })
            .await
            .unwrap();
            peer.respond(&open, opened());
            peer.close().await;
        },
        async |cwd, home| {
            assert!(exec::fs::symlink_metadata(cwd).await.unwrap().is_symlink());
            let redirect = home.join("redirect");
            assert_eq!(
                exec::fs::read_dir_entries(&redirect).await.unwrap().len(),
                1
            );
            assert_eq!(
                exec::fs::read(redirect.join("private-marker"))
                    .await
                    .unwrap(),
                b"unrelated"
            );
            assert!(
                exec::fs::read_dir_entries(home.join("original"))
                    .await
                    .unwrap()
                    .is_empty()
            );
            exec::fs::remove_file(cwd).await.unwrap();
            exec::fs::rename(home.join("original"), cwd).await.unwrap();
        },
    )
    .await;
    failure(result);
}

#[compio::test]
async fn selected_inputs_bind_the_exact_paths_and_roles_to_both_native_receipts() {
    for start in [true, false] {
        for field in ["args", "rawInput", "both"] {
            for change in ["omitted", "path", "role", "expanded"] {
                let result = turn(edit(), async |peer, prompt| {
                    let expected = edit_prompt(peer.cwd);
                    native_guidance(&prompt["params"]["prompt"][0], &expected);
                    let altered = match change {
                        "omitted" => EDIT.to_owned(),
                        "path" => expected.replace("ycoding-input-2.png", "ycoding-input-1.png"),
                        "role" => expected.replace("\"target\"", "\"reference\""),
                        "expanded" => format!("{expected} {}", "x".repeat(120)),
                        _ => unreachable!(),
                    };
                    assert!(altered != expected);
                    let mut event = if start {
                        Peer::native_start(&expected)
                    } else {
                        peer.native(&expected)
                    };
                    for key in ["args", "rawInput"] {
                        if field == key || field == "both" {
                            event[key]["Prompt"] = json!(altered);
                        }
                    }
                    let file = peer.artifacts().join("final.png");
                    exec::fs::write(&file, decode_block(GREEN).unwrap()).await.unwrap();
                    peer.update(SESSION, event);
                    if start {
                        assert_eq!(peer.next().await.unwrap(), json!({"jsonrpc":"2.0","method":"session/cancel","params":{"sessionId":SESSION}}));
                        let mut late = Peer::native_start(&expected);
                        late["sessionUpdate"] = json!("tool_call_update");
                        late["status"] = json!("completed");
                        peer.update(SESSION, late);
                    }
                    peer.text(&format!("file://{}", file.display()));
                    peer.respond(&prompt, json!({"stopReason":"end_turn"}));
                }).await;
                assert_eq!(
                    failure(result).code(),
                    "native_execution",
                    "start={start} {field} {change}"
                );
            }
        }
    }
}

#[compio::test]
async fn selected_inputs_are_not_outputs_and_require_a_new_owned_conversation_artifact() {
    for case in [
        "input",
        "text",
        "missing",
        "invalid",
        "foreign",
        "stale",
        "wrong-call",
    ] {
        let result = turn(edit(), async |peer, prompt| {
            check_edit_copies(peer.cwd).await;
            let mut done = peer.native(&edit_prompt(peer.cwd));
            let path = peer.artifacts().join("final.png");
            let output = match case {
                "input" => peer.cwd.join("ycoding-input-2.png"),
                "text" | "missing" => path,
                "invalid" => {
                    exec::fs::write(&path, b"not an image").await.unwrap();
                    path
                }
                "foreign" => {
                    let dir = peer.artifacts().with_file_name(OTHER);
                    exec::fs::create_dir_all(&dir).await.unwrap();
                    let foreign = dir.join("final.png");
                    exec::fs::write(&foreign, decode_block(GREEN).unwrap())
                        .await
                        .unwrap();
                    foreign
                }
                "stale" => exec::spawn_blocking(move || {
                    std::fs::write(&path, decode_block(GREEN).unwrap()).unwrap();
                    std::fs::File::options()
                        .write(true)
                        .open(&path)
                        .unwrap()
                        .set_modified(std::time::SystemTime::UNIX_EPOCH)
                        .unwrap();
                    path
                })
                .await
                .unwrap(),
                "wrong-call" => {
                    done["toolCallId"] = json!("unrelated");
                    exec::fs::write(&path, decode_block(GREEN).unwrap())
                        .await
                        .unwrap();
                    path
                }
                _ => unreachable!(),
            };
            peer.update(SESSION, done);
            if case == "text" {
                peer.text("No path reached the image generator.");
            } else {
                peer.text(&format!("file://{}", output.display()));
            }
            peer.respond(&prompt, json!({"stopReason":"end_turn"}));
        })
        .await;
        let expected = if case == "wrong-call" {
            "native_execution"
        } else {
            "artifact"
        };
        assert_eq!(failure(result).code(), expected, "{case}");
    }
}

#[compio::test]
async fn selected_inputs_cancellation_or_denied_native_read_cannot_publish_a_late_original() {
    for cancel in [true, false] {
        let result = turn(edit(), async |peer, prompt| {
            let done = peer.native(&edit_prompt(peer.cwd));
            check_edit_copies(peer.cwd).await;
            let file = peer.artifacts().join("final.png");
            exec::fs::write(&file, decode_block(GREEN).unwrap()).await.unwrap();
            if cancel {
                peer.context.cancellation.cancel();
                assert_eq!(peer.next().await.unwrap(), json!({"jsonrpc":"2.0","method":"session/cancel","params":{"sessionId":SESSION}}));
            } else {
                let args = json!({"Path":peer.cwd.join("ycoding-input-2.png")});
                peer.send(json!({"jsonrpc":"2.0","id":77,"method":"session/request_permission","params":{
                    "sessionId":SESSION,"toolCall":{"toolCallId":"extra","name":"read_file","args":args,"rawInput":args},
                    "options":[{"kind":"allow_once","optionId":"yes"},{"kind":"reject_once","optionId":"no"}]
                }}));
                assert_eq!(peer.next().await.unwrap(), json!({"jsonrpc":"2.0","id":77,"result":{"outcome":{"outcome":"selected","optionId":"no"}}}));
            }
            peer.update(SESSION, done);
            peer.text(&format!("file://{}", file.display()));
            peer.respond(&prompt, json!({"stopReason":"end_turn"}));
        }).await;
        let expected = if cancel {
            "cancelled"
        } else {
            "native_permission"
        };
        assert_eq!(failure(result).code(), expected);
    }
}

#[compio::test]
async fn end_turn_text_and_an_unrelated_sessions_image_are_not_an_asset() {
    let result = turn(generate(), async |peer, prompt| {
        let blocks = prompt["params"]["prompt"].as_array().unwrap();
        assert!(blocks.iter().all(|block| block["type"] == "text"));
        let text = blocks.iter().map(|block| block["text"].as_str().unwrap()).collect::<String>();
        assert_eq!(text.matches(BRIEF).count(), 1);
        assert!(text.contains("image-generator"));
        peer.update(OTHER, json!({"sessionUpdate":"agent_message_chunk","content":{"type":"image","mimeType":"image/png","data":GREEN}}));
        peer.update(SESSION, json!({"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Done! See https://example.invalid/private-marker.png"}}));
        peer.respond(&prompt, json!({"stopReason":"end_turn"}));
    }).await;
    assert_eq!(failure(result).code(), "native_execution");
}

#[compio::test]
async fn completed_image_generator_with_only_a_text_reply_is_missing_the_artifact() {
    for (session, call_id, expected) in [
        (SESSION, "native-current", "artifact"),
        (OTHER, "native-current", "native_execution"),
        (SESSION, "native-other", "native_execution"),
    ] {
        let result = turn(generate(), async |peer, prompt| {
            let args =
                json!({"Prompt":BRIEF,"Role":"Image Generator","TypeName":"image-generator"});
            let mut call = json!({
                "sessionUpdate":"tool_call", "toolCallId":"native-current", "kind":"other",
                "name":"invoke_subagent", "args":args, "rawInput":args, "status":"in_progress"
            });
            peer.update(SESSION, call.clone());
            call["sessionUpdate"] = json!("tool_call_update");
            call["status"] = json!("completed");
            call["toolCallId"] = json!(call_id);
            peer.update(session, call);
            peer.update(
                SESSION,
                json!({
                    "sessionUpdate":"agent_message_chunk",
                    "content":{"type":"text","text":"Image ready: private-marker.png"}
                }),
            );
            peer.respond(&prompt, json!({"stopReason":"end_turn"}));
        })
        .await;
        assert_eq!(failure(result).code(), expected, "{session} {call_id}");
    }
}

#[compio::test]
async fn conversation_artifact_returns_exact_bytes_after_the_matching_native_call() {
    let mut jpeg = Vec::new();
    ::image::codecs::jpeg::JpegEncoder::new(&mut jpeg)
        .encode(&[37, 106, 72], 1, 1, ::image::ExtendedColorType::Rgb8)
        .unwrap();
    let png = decode_block(CREAM).unwrap();
    for (request, brief, file, bytes, mime) in [
        (
            generate(),
            BRIEF,
            "teapot_green_123.jpg",
            &jpeg,
            "image/jpeg",
        ),
        (edit(), EDIT, "teapot-blue.png", &png, "image/png"),
    ] {
        let result = turn(request, async |peer, prompt| {
            let done = if brief == EDIT {
                let call = peer.native(&edit_prompt(peer.cwd));
                check_edit_copies(peer.cwd).await;
                call
            } else {
                peer.native(brief)
            };
            let path = peer.artifacts().join(file);
            exec::fs::write(&path, bytes).await.unwrap();
            peer.update(SESSION, done);
            if brief == BRIEF {
                peer.text("![Final teapot](fil");
                peer.text(&format!("e://{})", path.display()));
                peer.respond(
                    &prompt,
                    json!({"stopReason":"end_turn","usage":{
                        "inputTokens":15, "cachedReadTokens":9, "outputTokens":10,
                        "thoughtTokens":3, "totalTokens":37
                    }}),
                );
            } else {
                peer.text(&format!("Final image: `{}`", path.display()));
                peer.respond(&prompt, json!({"stopReason":"end_turn"}));
            }
        })
        .await
        .unwrap();
        assert_eq!(result.images.len(), 1);
        let original = &result.images[0];
        assert_eq!(original.media_type.as_str(), Some(mime));
        assert!(matches!(&original.data, image::Data::Bytes(found) if found == bytes));
        assert!(original.provider_metadata.is_none());
        assert!(result.provider_metadata.is_none());
        if brief == BRIEF {
            let usage = result.usage.unwrap();
            assert_eq!(usage.input_tokens, Some(24.));
            assert_eq!(usage.output_tokens, Some(13.));
            assert_eq!(usage.total_tokens, Some(37.));
            assert_eq!(usage.cache_read_input_tokens, Some(9.));
            assert_eq!(usage.cache_write_input_tokens, None);
        } else {
            assert_eq!(result.usage, None);
        }
    }
}

#[compio::test]
async fn conversation_artifact_needs_a_matching_unambiguous_native_completion() {
    for case in [
        "role",
        "prompt",
        "extra",
        "type",
        "raw",
        "name",
        "foreign",
        "id",
        "failed",
        "repeated",
        "before",
        "after",
        "permission",
        "inline",
    ] {
        let result = turn(generate(), async |peer, prompt| {
            let file = peer.artifacts().join("teapot.png");
            let path = format!("file://{}", file.display());
            let mut done = peer.native(BRIEF);
            exec::fs::write(&file, decode_block(GREEN).unwrap()).await.unwrap();
            match case {
                "role" => done["args"]["Role"] = json!("Illustrator"),
                "prompt" => done["args"]["Prompt"] = json!("Different request"),
                "extra" => done["args"]["ImagePaths"] = json!(["/unrelated"]),
                "type" => done["args"]["TypeName"] = json!("research"),
                "raw" => done["rawInput"]["Role"] = json!("research"),
                "name" => done["name"] = json!("run_command"),
                "id" => done["toolCallId"] = json!("other"),
                "failed" => done["status"] = json!("failed"),
                "before" => peer.text(&path),
                "permission" => {
                    peer.send(json!({"jsonrpc":"2.0", "method":"session/request_permission", "id":80,
                        "params":{"sessionId":SESSION, "toolCall":done, "options":[{"kind":"allow_once","optionId":"yes"}]}}));
                    assert_eq!(peer.next().await.unwrap()["result"]["outcome"]["outcome"], "cancelled");
                }
                "inline" => done["content"] = json!([{"type":"content", "content":{"type":"image","mimeType":"image/png","data":GREEN}}]),
                _ => {}
            }
            if case != "raw" {
                done["rawInput"] = done["args"].clone();
            }
            peer.update(if case == "foreign" {OTHER} else {SESSION}, done.clone());
            if case == "repeated" {
                peer.update(SESSION, done);
            }
            if !matches!(case, "before" | "after" | "inline") {
                peer.text(&path);
            }
            peer.respond(&prompt, json!({"stopReason":"end_turn"}));
            if case == "after" {
                peer.text(&path);
            }
        }).await;
        failure(result);
    }
}

#[compio::test]
async fn conversation_path_is_a_single_absolute_local_reference_not_a_url_substring() {
    for case in [
        "foreign",
        "relative",
        "root",
        "remote",
        "authority",
        "query",
        "fragment",
        "suffix",
        "traversal",
        "encoded",
        "multiple",
        "oversize",
        "thought",
    ] {
        let result = turn(generate(), async |peer, prompt| {
            let done = peer.native(BRIEF);
            let dir = peer.artifacts();
            let file = dir.join("teapot.png");
            let other = dir.join("decoy.png");
            exec::fs::write(&file, decode_block(GREEN).unwrap()).await.unwrap();
            exec::fs::write(&other, decode_block(CREAM).unwrap()).await.unwrap();
            let file = file.to_str().unwrap();
            peer.update(SESSION, done);
            let path = match case {
                "foreign" => file.replace(SESSION, OTHER),
                "relative" => "teapot.png".to_owned(),
                "root" => file.replace("antigravity-cli", "antigravity"),
                "remote" => format!("https://example.invalid{file}"),
                "authority" => format!("file://example.invalid{file}"),
                "query" => format!("file://{file}?secret=private-marker"),
                "fragment" => format!("file://{file}#fragment"),
                "suffix" => format!("{file}.exe"),
                "traversal" => format!("{}/../{SESSION}/teapot.png",dir.display()),
                "encoded" => format!("file://{}/%2e%2e/{SESSION}/teapot.png",dir.display()),
                "multiple" => format!("{file}\n{}", other.display()),
                "oversize" => format!("{} {file}", "x".repeat(128 * 1024)),
                "thought" => {
                    peer.update(SESSION, json!({"sessionUpdate":"agent_thought_chunk","content":{"type":"text","text":file}}));
                    String::new()
                }
                _ => unreachable!(),
            };
            peer.text(&path);
            peer.respond(&prompt, json!({"stopReason":"end_turn"}));
        }).await;
        failure(result);
    }
}

#[compio::test]
async fn conversation_file_must_stay_in_the_pinned_directory_be_new_owned_regular_and_bounded() {
    use std::{fs, os::unix::fs::symlink, time::SystemTime};

    for case in [
        "symlink",
        "hardlink",
        "replace-parent",
        "move-parent",
        "stale",
        "future",
        "directory",
        "too-big",
        "bad-mime",
        "bad-bytes",
    ] {
        let result = turn(generate(), async |peer, prompt| {
            let done = peer.native(BRIEF);
            let dir = peer.artifacts();
            let original = peer.cwd.join("private-marker.png");
            let source = original.clone();
            let file = exec::spawn_blocking(move || {
                let file = dir.join("teapot.png");
                let bytes = decode_block(GREEN).unwrap();
                fs::write(&source, &bytes).unwrap();
                match case {
                    "symlink" => symlink(&source, &file).unwrap(),
                    "hardlink" => fs::hard_link(&source, &file).unwrap(),
                    "replace-parent" | "move-parent" => {
                        let old = dir.with_file_name(OTHER);
                        fs::rename(&dir, &old).unwrap();
                        if case == "move-parent" {
                            fs::create_dir(&dir).unwrap();
                        } else {
                            symlink(old, &dir).unwrap();
                        }
                        fs::write(&file, &bytes).unwrap();
                    }
                    "stale" | "future" => {
                        fs::write(&file, &bytes).unwrap();
                        let stamp = if case == "stale" {
                            SystemTime::UNIX_EPOCH
                        } else {
                            SystemTime::now() + Duration::from_secs(86400)
                        };
                        fs::File::options()
                            .write(true)
                            .open(&file)
                            .unwrap()
                            .set_modified(stamp)
                            .unwrap();
                    }
                    "directory" => fs::create_dir(&file).unwrap(),
                    "too-big" => {
                        fs::write(&file, &bytes).unwrap();
                        fs::File::options()
                            .write(true)
                            .open(&file)
                            .unwrap()
                            .set_len(20 * 1024 * 1024 + 1)
                            .unwrap();
                    }
                    "bad-mime" => {
                        let file = file.with_extension("jpg");
                        fs::write(&file, &bytes).unwrap();
                        return file;
                    }
                    "bad-bytes" => fs::write(&file, b"not a picture").unwrap(),
                    _ => unreachable!(),
                }
                file
            })
            .await
            .unwrap();
            peer.update(SESSION, done);
            peer.text(&format!("file://{}", file.display()));
            peer.respond(&prompt, json!({"stopReason":"end_turn"}));
            assert!(exec::fs::read(original).await.unwrap() == decode_block(GREEN).unwrap());
        })
        .await;
        assert_eq!(failure(result).code(), "artifact", "{case}");
    }
}

#[compio::test]
async fn orphaned_results_unrelated_tools_and_previews_cannot_supply_originals() {
    let image = json!({"type":"image","mimeType":"image/png","data":GREEN});
    let blob = json!({"type":"resource","resource":{
        "uri":"urn:fixture:private-marker","mimeType":"image/png","blob":GREEN
    }});
    for update in [
        json!({"sessionUpdate":"agent_thought_chunk","content":image}),
        json!({"sessionUpdate":"agent_message_chunk","content":image}),
        json!({"sessionUpdate":"agent_message_chunk","content":blob}),
        json!({"sessionUpdate":"tool_call_update","toolCallId":"orphan","status":"completed",
            "name":"generate_image","content":[{"type":"content","content":image}]}),
        json!({"sessionUpdate":"tool_call","toolCallId":"unrelated","status":"completed",
            "name":"read_file","title":"image-generator","content":[{"type":"content","content":blob}]}),
    ] {
        let result = turn(generate(), async |peer, prompt| {
            peer.update(SESSION, update);
            peer.respond(&prompt, json!({"stopReason":"end_turn"}));
        })
        .await;
        failure(result);
    }
}

#[compio::test]
async fn neither_prose_nor_media_descriptors_authorize_local_or_foreign_file_bytes() {
    use std::{fs, os::unix::fs::symlink, time::SystemTime};

    let foreign = exec::spawn_blocking(|| {
        let workspace = IsolatedWorkspace::new("ycoding-acp-other-").unwrap();
        fs::write(
            workspace.path().join("final.png"),
            decode_block(GREEN).unwrap(),
        )
        .unwrap();
        workspace
    })
    .await
    .unwrap();
    let original = foreign.path().join("final.png");
    for case in [
        "local",
        "foreign",
        "traversal",
        "symlink",
        "parent",
        "hardlink",
        "stale",
        "directory",
    ] {
        let result = turn(generate(), async |peer, prompt| {
            let cwd = peer.cwd.to_path_buf();
            let source = original.clone();
            let path = exec::spawn_blocking(move || {
                let path = cwd.join("final.png");
                match case {
                    "local" => fs::write(&path, decode_block(GREEN).unwrap()).unwrap(),
                    "foreign" => return source,
                    "traversal" => {
                        let other = source.parent().unwrap().file_name().unwrap();
                        return cwd.join("..").join(other).join("final.png");
                    }
                    "symlink" => symlink(&source, &path).unwrap(),
                    "parent" => {
                        symlink(source.parent().unwrap(), cwd.join("alias")).unwrap();
                        return cwd.join("alias/final.png");
                    }
                    "hardlink" => fs::hard_link(&source, &path).unwrap(),
                    "stale" => {
                        fs::write(&path, decode_block(GREEN).unwrap()).unwrap();
                        fs::File::options().write(true).open(&path).unwrap()
                            .set_modified(SystemTime::UNIX_EPOCH).unwrap();
                    }
                    "directory" => fs::create_dir(&path).unwrap(),
                    _ => unreachable!(),
                }
                path
            })
            .await
            .unwrap();
            if case != "directory" {
                assert!(exec::fs::read(&path).await.unwrap() == decode_block(GREEN).unwrap());
            }
            let uri = url::Url::from_file_path(&path).unwrap().to_string();
            let text = format!("Final image: {}", path.display());
            peer.update(
                SESSION,
                json!({"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":text}}),
            );
            peer.update(SESSION, json!({
                "sessionUpdate":"tool_call_update","toolCallId":"unverified","status":"completed",
                "rawOutput":{"media":[{"type":"image","mimeType":"image/png","uri":uri}]},
                "content":[{"type":"content","content":{"type":"resource_link","name":"final.png","uri":uri,"mimeType":"image/png"}}]
            }));
            peer.respond(&prompt, json!({"stopReason":"end_turn"}));
        })
        .await;
        failure(result);
        assert!(
            exec::fs::read(&original).await.unwrap() == decode_block(GREEN).unwrap(),
            "{case}"
        );
    }
    exec::spawn_blocking(move || drop(foreign)).await.unwrap();
}

#[compio::test]
async fn disconnection_after_prompt_never_redispatches() {
    let result = exercise(generate(), async |peer| {
        peer.initialize(initialized()).await;
        let open = peer.new_session().await;
        peer.respond(&open, opened());
        let prompt = peer.expect("session/prompt").await;
        assert_eq!(prompt["params"]["sessionId"], SESSION);
        peer.wire.tx.close_channel();
    })
    .await;
    assert_eq!(failure(result).code(), "interrupted");
}

#[compio::test]
async fn native_commands_files_urls_and_recursive_mcp_requests_never_get_grants() {
    let result = turn(generate(), async |peer, prompt| {
        for (id, (name, args)) in [
            ("run_command", json!({"CommandLine":"echo private-marker"})),
            ("read_file", json!({"Path":"../unrelated.png"})),
            ("write_file", json!({"Path":"../unrelated.png"})),
            ("read_url", json!({"Url":"https://example.invalid/"})),
            ("invoke_subagent", json!({"role":"researcher"})),
            ("mcp_ycoding_image_gen", json!({"prompt":BRIEF})),
            ("call_mcp_tool", json!({"ServerName":"ycoding","ToolName":"image_gen","Arguments":{"prompt":BRIEF}})),
            ("generate_image", json!({"Prompt":BRIEF,"ImageName":"teapot","ImagePaths":["../unrelated.png"]})),
        ].into_iter().enumerate() {
            peer.send(json!({"jsonrpc":"2.0","id":100+id,"method":"session/request_permission","params":{
                "sessionId":SESSION,"toolCall":{"toolCallId":format!("foreign-{id}"),"name":name,"title":"image-generator","args":args,"rawInput":args},
                "options":[{"kind":"allow_always","optionId":"persist","name":"Always"},{"kind":"allow_once","optionId":"once","name":"Allow"},{"kind":"reject_once","optionId":"decline","name":"Reject"}]
            }}));
            let reply = peer.next().await.unwrap();
            assert_eq!(reply, json!({"jsonrpc":"2.0","id":100+id,"result":{"outcome":{"outcome":"selected","optionId":"decline"}}}), "{name}");
        }
        peer.respond(&prompt, json!({"stopReason":"end_turn"}));
    }).await;
    failure(result);
}

#[compio::test]
async fn expanded_native_prompt_cancels_once_and_ignores_a_corrected_late_completion() {
    let result = turn(generate(), async |peer, prompt| {
        let file = peer.artifacts().join("teapot.png");
        exec::fs::write(&file, decode_block(GREEN).unwrap())
            .await
            .unwrap();
        let suffix = concat!(
            ". Use softer studio lighting with a subtle shadow. ",
            "Return one final image as a conversation artifact, not just a preview."
        );
        assert_eq!(suffix.chars().count(), 121);
        let mut done = peer.native(&format!("{BRIEF}{suffix}"));
        assert_eq!(
            peer.next().await.unwrap(),
            json!({"jsonrpc":"2.0","method":"session/cancel","params":{"sessionId":SESSION}})
        );
        done["args"]["Prompt"] = json!(BRIEF);
        done["rawInput"]["Prompt"] = json!(BRIEF);
        peer.update(SESSION, done);
        peer.text(&format!("file://{}", file.display()));
        peer.respond(&prompt, json!({"stopReason":"end_turn"}));
    })
    .await;
    assert_eq!(failure(result).code(), "native_execution");
}

#[compio::test]
async fn cancellation_targets_the_active_prompt_and_ignores_late_success() {
    let result = turn(generate(), async |peer, prompt| {
        peer.context.cancellation.cancel();
        assert_eq!(peer.next().await.unwrap(),json!({"jsonrpc":"2.0","method":"session/cancel","params":{"sessionId":SESSION}}));
        peer.send(json!({"jsonrpc":"2.0","id":95,"method":"session/request_permission","params":{
            "sessionId":SESSION,"toolCall":{"toolCallId":"late"},"options":[{"kind":"allow_once","optionId":"yes","name":"Allow"}]
        }}));
        assert_eq!(peer.next().await.unwrap(),json!({"jsonrpc":"2.0","id":95,"result":{"outcome":{"outcome":"cancelled"}}}));
        peer.update(SESSION, json!({"sessionUpdate":"agent_message_chunk","content":{"type":"image","mimeType":"image/png","data":GREEN}}));
        peer.respond(&prompt, json!({"stopReason":"end_turn"}));
    }).await;
    assert_eq!(failure(result).code(), "cancelled");
}
