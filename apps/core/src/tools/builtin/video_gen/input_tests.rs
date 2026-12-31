use super::input::{Request, decode};
use crate::tools::{builtin::native, code_mode::schema, registry::Failure};
use serde_json::{Value, json};
use ycoding_schema::{JsonValue, parse_json};

const JOB: &str = "vid_0123456789abcdef0123456789abcdef";
const FRAME: &str =
    "ycoding-attachment://sha256/0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const OMNI: &str = "omni_flash_1_2";
const VEO: &str = "veo_3_1_lite";

fn request(value: Value) -> Result<Request, Failure> {
    decode(&parse_json(&value.to_string()).unwrap())
}

fn rejected(result: Result<Request, Failure>, case: &str) -> String {
    let Err(Failure::Tool {
        message,
        error: None,
    }) = result
    else {
        panic!("{case}: expected a local, terminal input error");
    };
    assert!(!message.trim().is_empty(), "{case}");
    for private in ["private-marker", JOB, FRAME, "https://", "base64,"] {
        assert!(!message.contains(private), "{case}: leaked an input value");
    }
    message
}

fn generate() -> Value {
    json!({"operation":"generate", "prompt":"A red paper sailboat on a quiet pond"})
}

fn with_inputs(operation: &str, inputs: Value) -> Value {
    json!({"operation":operation, "prompt":"Gentle camera push", "inputs":inputs})
}

#[test]
fn text_generation_defaults_are_exact_and_do_not_invent_an_audio_preference() {
    let input = request(json!({
        "operation":"generate", "prompt":"  \n A paper sailboat\n  on a pond \t",
        "savePath":"assets/sailboat.mp4"
    }))
    .unwrap();
    assert_eq!(input.operation, "generate");
    assert_eq!(input.prompt, "A paper sailboat\n  on a pond");
    assert_eq!(input.save_path.as_deref(), Some("assets/sailboat.mp4"));
    assert_eq!(input.route, "auto");
    assert!(input.job_id.is_none() && input.inputs.is_empty());
    assert_eq!(
        input.settings,
        json!({"operation":"generate", "model":OMNI, "duration":6,
            "aspectRatio":"16:9", "resolution":"720p", "outputs":1})
    );
}

#[test]
fn animation_preserves_first_then_last_and_keeps_the_brief_out_of_settings() {
    let first = json!({"role":"first", "attachmentURI":FRAME});
    let last = json!({"role":"last", "path":"assets/final frame.png"});
    let single = request(with_inputs("animate", json!([first]))).unwrap();
    assert_eq!(single.inputs.len(), 1);
    assert_eq!(single.inputs[0].attachment_uri.as_deref(), Some(FRAME));
    let pair = request(json!({
        "operation":"animate", "route":"flow", "prompt":"private-marker camera push",
        "inputs":[first,last], "duration":15, "model":OMNI, "aspectRatio":"9:16",
        "resolution":"360p", "audio":false, "outputs":1
    }))
    .unwrap();
    assert_eq!(pair.route, "flow");
    assert!(pair.save_path.is_none() && pair.job_id.is_none());
    let [start, end] = pair.inputs.as_slice() else {
        panic!("expected both boundary frames");
    };
    assert_eq!(start.role, "first");
    assert_eq!(start.attachment_uri.as_deref(), Some(FRAME));
    assert!(start.path.is_none() && start.job_id.is_none());
    assert_eq!(end.role, "last");
    assert_eq!(end.path.as_deref(), Some("assets/final frame.png"));
    assert!(end.attachment_uri.is_none() && end.job_id.is_none());
    assert_eq!(
        pair.settings,
        json!({"operation":"animate", "model":OMNI, "duration":15,
            "aspectRatio":"9:16", "resolution":"360p", "audio":false, "outputs":1})
    );
}

#[test]
fn references_are_not_boundary_frames_and_keep_selection_order_including_repeats() {
    let a = json!({"role":"reference", "path":"assets/boat.jpg"});
    let b = json!({"role":"reference", "attachmentURI":FRAME});
    let input = request(with_inputs("reference", json!([a, b, a]))).unwrap();
    assert_eq!(input.settings["operation"], "reference");
    assert_eq!(input.settings["duration"], 6);
    assert_eq!(input.inputs.len(), 3);
    assert!(input.inputs.iter().all(|item| item.role == "reference"));
    assert_eq!(input.inputs[0].path.as_deref(), Some("assets/boat.jpg"));
    assert_eq!(input.inputs[1].attachment_uri.as_deref(), Some(FRAME));
    assert_eq!(input.inputs[2].path.as_deref(), Some("assets/boat.jpg"));
    rejected(
        request(with_inputs("reference", json!([a, b, a, b]))),
        "four references",
    );
}

#[test]
fn edit_or_extend_selects_one_source_with_up_to_three_following_images() {
    let source = json!({"role":"source", "jobID":JOB});
    let a = json!({"role":"reference", "path":"color.webp"});
    let b = json!({"role":"reference", "attachmentURI":FRAME});
    for operation in ["edit", "extend"] {
        for inputs in [json!([source]), json!([source, a, b, a])] {
            let mut value = with_inputs(operation, inputs.clone());
            if operation == "extend" {
                value["extendBy"] = json!(3);
            }
            let result = request(value).unwrap();
            assert!(result.job_id.is_none(), "the source is not the new job");
            assert_eq!(result.inputs.len(), inputs.as_array().unwrap().len());
            let parent = &result.inputs[0];
            assert_eq!(parent.role, "source");
            assert_eq!(parent.job_id.as_deref(), Some(JOB));
            assert!(parent.path.is_none() && parent.attachment_uri.is_none());
            if result.inputs.len() == 4 {
                assert_eq!(result.inputs[1].path.as_deref(), Some("color.webp"));
                assert_eq!(result.inputs[2].attachment_uri.as_deref(), Some(FRAME));
                assert_eq!(result.inputs[3].path.as_deref(), Some("color.webp"));
            }
        }
    }
    for selector in [json!({"path":"source.mp4"}), json!({"attachmentURI":FRAME})] {
        let mut input = selector;
        input["role"] = json!("source");
        let result = request(with_inputs("edit", json!([input]))).unwrap();
        assert_eq!(result.inputs.len(), 1);
        assert!(result.inputs[0].job_id.is_none());
    }
}

#[test]
fn omni_duration_and_extension_are_distinct_inclusive_integer_ranges() {
    for operation in ["generate", "edit"] {
        let base = if operation == "generate" {
            generate()
        } else {
            with_inputs("edit", json!([{"role":"source", "jobID":JOB}]))
        };
        for duration in 3..=15 {
            let mut value = base.clone();
            value["duration"] = json!(duration);
            let decoded = request(value).unwrap();
            assert_eq!(decoded.settings["duration"], duration);
            assert_eq!(decoded.settings["model"], OMNI);
        }
        for duration in [json!(2), json!(16), json!(3.5), json!("6"), Value::Null] {
            let mut value = base.clone();
            value["duration"] = duration;
            rejected(request(value), "invalid Omni duration");
        }
    }
    let source = json!([{"role":"source", "jobID":JOB}]);
    let mut value = with_inputs("extend", source);
    rejected(request(value.clone()), "missing extension delta");
    for invalid in [json!(2), json!(11), json!(3.5), json!("3"), Value::Null] {
        value["extendBy"] = invalid;
        rejected(request(value.clone()), "invalid extension delta");
    }
    for seconds in 3..=10 {
        value["extendBy"] = json!(seconds);
        value["audio"] = json!(true);
        assert_eq!(
            request(value.clone()).unwrap().settings,
            json!({"operation":"extend", "model":OMNI, "duration":seconds,
                "aspectRatio":"16:9", "resolution":"720p", "audio":true, "outputs":1})
        );
    }
    value["duration"] = json!(6);
    rejected(request(value.clone()), "duration and delta together");
    value.as_object_mut().unwrap().remove("extendBy");
    rejected(request(value), "duration is not an extension delta");
}

#[test]
fn veo_lite_allows_only_720p_4_6_or_8_seconds_and_requires_8_for_references() {
    for mut base in [
        generate(),
        with_inputs("animate", json!([{"role":"first", "attachmentURI":FRAME}])),
        with_inputs(
            "animate",
            json!([{"role":"first", "path":"a.jpg"},{"role":"last", "path":"b.jpg"}]),
        ),
        with_inputs("reference", json!([{"role":"reference", "path":"a.png"}])),
    ] {
        base["model"] = json!(VEO);
        let reference = base["operation"] == "reference";
        let default = request(base.clone()).unwrap();
        assert_eq!(default.settings["duration"], if reference { 8 } else { 6 });
        assert_eq!(default.settings["resolution"], "720p");
        assert_eq!(default.settings["model"], VEO);
        for duration in [3, 4, 5, 6, 7, 8, 9, 15] {
            let mut value = base.clone();
            value["duration"] = json!(duration);
            if duration == 8 || !reference && matches!(duration, 4 | 6) {
                assert_eq!(request(value).unwrap().settings["duration"], duration);
            } else {
                rejected(request(value), "unsupported Veo duration");
            }
        }
        base["resolution"] = json!("360p");
        rejected(request(base), "unsupported Veo resolution");
    }
    for operation in ["edit", "extend"] {
        let mut value = with_inputs(operation, json!([{"role":"source", "jobID":JOB}]));
        value["model"] = json!(VEO);
        if operation == "extend" {
            value["extendBy"] = json!(4);
        }
        rejected(request(value), "Veo cannot edit or extend a video");
    }
}

#[test]
fn role_mismatches_do_not_reorder_promote_or_drop_inputs() {
    let first = json!({"role":"first", "path":"one.png"});
    let last = json!({"role":"last", "path":"two.png"});
    let reference = json!({"role":"reference", "path":"r.png"});
    let source = json!({"role":"source", "jobID":JOB});
    for operation in ["animate", "reference", "edit", "extend"] {
        let mut input = with_inputs(operation, json!([]));
        if operation == "extend" {
            input["extendBy"] = json!(3);
        }
        rejected(request(input.clone()), "empty inputs");
        input.as_object_mut().unwrap().remove("inputs");
        rejected(request(input), "missing inputs");
    }
    for (operation, inputs) in [
        ("generate", json!([reference])),
        ("generate", json!([first])),
        ("animate", json!([last])),
        ("animate", json!([last, first])),
        ("animate", json!([first, first])),
        ("animate", json!([first, last, last])),
        ("animate", json!([first, reference])),
        ("animate", json!([source])),
        ("reference", json!([first])),
        ("reference", json!([reference, source])),
        ("edit", json!([reference])),
        ("edit", json!([reference, source])),
        ("edit", json!([source, source])),
        ("edit", json!([source, last])),
        ("extend", json!([source, first])),
        ("extend", json!([reference, source])),
        (
            "extend",
            json!([source, reference, reference, reference, reference]),
        ),
    ] {
        let mut input = with_inputs(operation, inputs);
        if operation == "extend" {
            input["extendBy"] = json!(3);
        }
        rejected(request(input), operation);
    }
}

#[test]
fn each_role_takes_exactly_one_authorized_kind_of_selector() {
    for item in [
        Value::Null,
        json!({"path":"one.png"}),
        json!({"role":"first"}),
        json!({"role":"first", "jobID":JOB}),
        json!({"role":"first", "path":"one.png", "attachmentURI":FRAME}),
        json!({"role":"first", "path":"one.png", "jobID":JOB}),
        json!({"role":"first", "path":"one.png", "attachmentURI":null}),
        json!({"role":"first", "path":"one.png", "sessionID":"private-marker"}),
        json!({"role":"first", "attachmentUri":FRAME}),
        json!({"role":"first", "url":"https://private-marker.invalid"}),
        json!({"role":"first", "data":"data:image/png;base64,private-marker"}),
        json!({"role":"target", "path":"one.png"}),
        json!({"role":5, "path":"one.png"}),
    ] {
        rejected(
            request(with_inputs("animate", json!([item]))),
            "bad image selector",
        );
    }
    for item in [
        json!({"role":"source"}),
        json!({"role":"source", "jobID":JOB, "path":"clip.mp4"}),
        json!({"role":"source", "jobID":JOB, "attachmentURI":FRAME}),
        json!({"role":"source", "jobID":JOB, "project":"private-marker"}),
        json!({"role":"source", "attachmentURI":FRAME, "path":"clip.mp4"}),
    ] {
        rejected(
            request(with_inputs("edit", json!([item]))),
            "bad video selector",
        );
    }
    for uri in [
        format!("{FRAME}?private-marker"),
        FRAME[..FRAME.len() - 1].to_owned(),
        format!("{FRAME}a"),
        format!("ycoding-attachment://sha256/{}", "A".repeat(64)),
        format!("ycoding-attachment://sha256/{}", "g".repeat(64)),
        format!("video:{JOB}:original"),
        "data:image/png;base64,private-marker".to_owned(),
        "https://private-marker.invalid".to_owned(),
    ] {
        rejected(
            request(with_inputs(
                "animate",
                json!([{"role":"first", "attachmentURI":uri}]),
            )),
            "noncanonical managed URI",
        );
    }
}

#[test]
fn controls_are_job_only_and_never_construct_generation_settings() {
    for operation in ["status", "cancel", "resume", "save"] {
        let mut value = json!({"operation":operation, "jobID":JOB});
        if operation == "save" {
            rejected(request(value.clone()), "save without destination");
            value["savePath"] = json!("exports/recovered.mp4");
        }
        let result = request(value.clone()).unwrap();
        assert_eq!(result.operation, operation);
        assert_eq!(result.job_id.as_deref(), Some(JOB));
        assert_eq!(result.route, "auto");
        assert!(result.prompt.is_empty() && result.inputs.is_empty());
        assert_eq!(result.settings, Value::Null);
        assert_eq!(result.save_path.as_deref(), value["savePath"].as_str());
        for (key, extra) in [
            ("prompt", json!("private-marker")),
            ("route", json!("flow")),
            ("model", json!(OMNI)),
            ("inputs", json!([])),
            ("duration", json!(6)),
            ("extendBy", json!(3)),
            ("resolution", json!("720p")),
            ("aspectRatio", json!("16:9")),
            ("audio", json!(false)),
            ("outputs", json!(1)),
        ] {
            let mut wrong = value.clone();
            wrong[key] = extra;
            rejected(request(wrong), key);
        }
        if operation != "save" {
            let mut wrong = value.clone();
            wrong["savePath"] = json!("copy.mp4");
            rejected(request(wrong), "unexpected savePath");
        }
        value.as_object_mut().unwrap().remove("jobID");
        rejected(request(value), "control without jobID");
    }
}

#[test]
fn source_and_control_job_ids_are_local_opaque_and_canonical() {
    for invalid in [
        Value::Null,
        json!(42),
        json!(""),
        json!("private-marker"),
        json!(format!("job_{}", &JOB[4..])),
        json!(&JOB[..JOB.len() - 1]),
        json!(format!("{JOB}0")),
        json!(format!("{JOB}\n")),
        json!(format!("vid_{}", "A".repeat(32))),
        json!(format!("vid_{}", "z".repeat(32))),
        json!(format!("video:{JOB}:original")),
    ] {
        rejected(
            request(json!({"operation":"status", "jobID":invalid})),
            "control ID",
        );
        rejected(
            request(with_inputs(
                "edit",
                json!([{"role":"source", "jobID":invalid}]),
            )),
            "source ID",
        );
    }
}

#[test]
fn paths_are_exact_local_file_names_not_uris_directories_or_traversal() {
    for path in [
        "",
        "  ",
        ".",
        "..",
        "../clip",
        "folder/../../clip",
        "folder/../clip.mp4",
        r"folder\..\clip",
        "folder/",
        "folder/.",
        "//host/private-marker",
        r"\\host\share\private-marker",
        r"/\host\share\file",
        r"\/host/share/file",
        "bad\0name",
        "bad\nname",
        "bad\rname",
        "file:///private-marker",
        "https://private-marker.invalid/clip.mp4",
        "data:video/mp4;base64,AAAA",
        FRAME,
    ] {
        rejected(
            request(with_inputs(
                "animate",
                json!([{"role":"first", "path":path}]),
            )),
            "invalid input path",
        );
        rejected(
            request(json!({"operation":"save", "jobID":JOB, "savePath":path})),
            "invalid export path",
        );
        let mut value = generate();
        value["savePath"] = json!(path);
        rejected(request(value), "invalid optional export");
    }
}

#[test]
fn prompts_are_bounded_in_utf8_bytes_without_truncation_or_replacement() {
    let prompt = "⛵".repeat(5461) + "!";
    assert_eq!(prompt.len(), 16 * 1024);
    let accepted =
        request(json!({"operation":"generate", "prompt":format!(" \t{prompt}\n")})).unwrap();
    assert_eq!(accepted.prompt, prompt);
    for invalid in [
        json!(format!("{prompt}x")),
        json!(""),
        json!("\t \n\u{2002}"),
        json!("\u{feff} \u{feff}"),
        json!("private-marker\0"),
        json!("private-marker\u{000b}x"),
        json!("private-marker\u{001b}x"),
        json!("private-marker\u{007f}x"),
        Value::Null,
        json!(false),
    ] {
        rejected(
            request(json!({"operation":"generate", "prompt":invalid})),
            "prompt",
        );
    }
    let JsonValue::Object(mut fields) = parse_json(&generate().to_string()).unwrap() else {
        unreachable!()
    };
    fields.insert(
        "prompt".into(),
        JsonValue::String(ycoding_schema::LosslessString::from_utf16(vec![0xd800])),
    );
    rejected(decode(&JsonValue::Object(fields)), "unpaired surrogate");
}

#[test]
fn explicit_acp_is_unavailable_and_never_falls_back_to_flow() {
    let mut value = generate();
    for route in ["auto", "flow"] {
        value["route"] = json!(route);
        assert_eq!(request(value.clone()).unwrap().route, route);
    }
    value["route"] = json!("acp");
    let error = rejected(request(value), "unverified native route").to_ascii_lowercase();
    assert!(error.contains("acp") && error.contains("unavailable"));
}

#[test]
fn malformed_settings_and_untrusted_extra_fields_fail_closed() {
    for value in [
        json!([]),
        Value::Null,
        json!({}),
        json!({"operation":"generate"}),
        json!({"prompt":"private-marker"}),
        json!({"operation":"video", "prompt":"make it"}),
    ] {
        rejected(request(value), "missing or invalid request");
    }
    for (key, bad) in [
        ("operation", Value::Null),
        ("jobID", json!(JOB)),
        ("route", json!("gemini")),
        ("route", Value::Null),
        ("model", json!("veo")),
        ("model", Value::Null),
        ("extendBy", json!(3)),
        ("outputs", json!(0)),
        ("outputs", json!(2)),
        ("outputs", json!(1.5)),
        ("outputs", json!("1")),
        ("outputs", Value::Null),
        ("audio", json!(0)),
        ("audio", json!("false")),
        ("audio", Value::Null),
        ("aspectRatio", json!("1:1")),
        ("resolution", json!("1080p")),
        ("inputs", json!({})),
        ("inputs", Value::Null),
        ("savePath", Value::Null),
        ("save_path", json!("copy.mp4")),
        ("settings", json!({"outputs":1})),
        ("provider", json!("private-marker")),
        ("apiKey", json!("private-marker")),
        ("url", json!("https://private-marker.invalid")),
        ("sessionID", json!("private-marker")),
        ("account", json!("private-marker")),
        ("project", json!("private-marker")),
        ("script", json!("private-marker")),
        ("paid", json!(false)),
        ("useG1Credits", json!(true)),
    ] {
        let mut value = generate();
        value[key] = bad;
        rejected(request(value), key);
    }
}

#[test]
fn native_and_code_mode_schemas_expose_only_the_public_job_and_media_fields() {
    let definition = native::definition("video_gen", include_str!("../video_gen.tool.json"));
    let discovered = crate::tools::code_mode::ToolDescription::from_schemas(
        definition.name.clone(),
        definition.description.to_utf8().unwrap(),
        &definition.input_schema,
        definition.output_schema.as_ref(),
    );
    assert!(discovered.signature.starts_with("tools.video_gen(input:"));
    assert!(discovered.signature.contains("Promise<"));
    assert!(discovered.signature.contains("video:"));
    assert!(discovered.signature.contains("artifactID:"));
    assert!(!discovered.signature.contains("unknown"));
    let signature = schema::to_typescript(&definition.input_schema, false);
    let input = native::to_serde(&definition.input_schema).unwrap();
    assert_eq!(input["additionalProperties"], false);
    assert_eq!(input["required"], json!(["operation"]));
    let fields = &input["properties"];
    for key in [
        "operation",
        "prompt",
        "inputs",
        "jobID",
        "route",
        "model",
        "duration",
        "extendBy",
        "aspectRatio",
        "resolution",
        "audio",
        "outputs",
        "savePath",
    ] {
        assert!(fields[key].is_object(), "missing {key}");
        assert!(signature.contains(key), "Code Mode lost {key}");
    }
    assert_eq!(fields.as_object().unwrap().len(), 13);
    assert_eq!(
        fields["operation"]["enum"],
        json!([
            "generate",
            "animate",
            "reference",
            "edit",
            "extend",
            "status",
            "cancel",
            "resume",
            "save"
        ])
    );
    assert_eq!(fields["route"]["enum"], json!(["auto", "flow", "acp"]));
    assert_eq!(fields["model"]["enum"], json!([OMNI, VEO]));
    assert_eq!(fields["inputs"]["maxItems"], 4);
    assert_eq!(fields["inputs"]["items"]["additionalProperties"], false);
    for key in ["role", "attachmentURI", "jobID", "path"] {
        assert!(signature.contains(key), "Code Mode selector lost {key}");
    }
    assert!(!signature.contains("unknown"));
    let output = native::to_serde(&definition.output_schema.unwrap()).unwrap();
    let video = &output["properties"]["video"]["properties"];
    for key in [
        "jobID",
        "stage",
        "operation",
        "model",
        "revision",
        "original",
        "poster",
    ] {
        assert!(video[key].is_object(), "missing receipt field {key}");
    }
    for key in [
        "prompt", "account", "project", "path", "url", "inputs", "data",
    ] {
        assert!(video.get(key).is_none(), "unsafe receipt field {key}");
    }
    let validator = jsonschema::validator_for(&output).unwrap();
    let mut result = json!({"video":{
        "jobID":JOB, "revision":1, "operation":"generate", "route":"flow", "model":OMNI,
        "aspectRatio":"16:9", "resolution":"720p", "duration":6, "stage":"queued"
    }});
    assert!(validator.is_valid(&result));
    result["video"]["original"] = json!({
        "artifactID":format!("video:{JOB}:original"), "mime":"video/mp4", "bytes":134_217_728,
        "width":1280, "height":720, "durationMs":6000, "audio":true, "digest":"a".repeat(64)
    });
    result["video"]["poster"] = json!({
        "artifactID":format!("video:{JOB}:poster"), "mime":"image/jpeg", "bytes":1_048_576,
        "digest":"b".repeat(64)
    });
    assert!(
        !validator.is_valid(&result),
        "queued jobs cannot expose media"
    );
    result["video"]["stage"] = json!("completed");
    assert!(validator.is_valid(&result));
    for (part, key, value) in [
        ("original", "bytes", json!(134_217_729)),
        ("poster", "bytes", json!(1_048_577)),
        ("poster", "mime", json!("image/gif")),
        ("original", "path", json!("private-marker")),
        ("poster", "data", json!("private-marker")),
    ] {
        let mut invalid = result.clone();
        invalid["video"][part][key] = value;
        assert!(!validator.is_valid(&invalid), "unsafe {part}.{key}");
    }
}

#[test]
fn gemini_coding_models_also_receive_numeric_video_controls_without_dispatch() {
    use ycoding_ai::{gemini::Gemini, google, llm, route::Protocol};

    let model = google::route(google::Config::default()).model("fixture");
    let mut call = llm::Request::new(model);
    call.tools.push(native::definition(
        "video_gen",
        include_str!("../video_gen.tool.json"),
    ));
    for compatibility in [None, Some(llm::ToolSchemaCompatibility::Gemini)] {
        call.model.tool_schema = compatibility;
        let body = native::to_serde(&Gemini.lower(&call).unwrap()).unwrap();
        let declaration = &body["tools"][0]["functionDeclarations"][0];
        assert_eq!(declaration["name"], "video_gen");
        let fields = &declaration["parameters"]["properties"];
        for key in ["outputs", "duration", "extendBy"] {
            assert_eq!(
                fields[key]["type"], "integer",
                "{key} must not become a string"
            );
        }
        assert_eq!(fields["audio"]["type"], "boolean");
        assert_eq!(
            fields["inputs"]["items"]["properties"]["role"]["enum"],
            json!(["first", "last", "reference", "source"])
        );
    }
}

#[test]
fn the_advertised_schema_and_decoder_agree_on_operations_roles_and_output_count() {
    let definition: Value = serde_json::from_str(include_str!("../video_gen.tool.json")).unwrap();
    let schema = jsonschema::validator_for(&definition["inputSchema"]).unwrap();
    let first = json!({"role":"first", "attachmentURI":FRAME});
    let last = json!({"role":"last", "path":"sunset.png"});
    let reference = json!({"role":"reference", "path":"subject.webp"});
    let source = json!({"role":"source", "jobID":JOB});
    for good in [
        generate(),
        json!({"operation":"generate", "prompt":"A bird", "outputs":1, "inputs":[]}),
        with_inputs("animate", json!([first, last])),
        with_inputs("reference", json!([reference])),
        with_inputs("edit", json!([source, reference])),
        json!({"operation":"extend", "prompt":"Continue", "inputs":[source], "extendBy":3}),
        json!({"operation":"status", "jobID":JOB}),
        json!({"operation":"cancel", "jobID":JOB}),
        json!({"operation":"resume", "jobID":JOB}),
        json!({"operation":"save", "jobID":JOB, "savePath":"sailboat.mp4"}),
    ] {
        assert!(
            schema.is_valid(&good),
            "operation not advertised: {}",
            good["operation"]
        );
        assert!(request(good).is_ok());
    }
    for bad in [
        json!({"operation":"generate", "prompt":"A bird", "outputs":0}),
        json!({"operation":"generate", "prompt":"A bird", "outputs":2}),
        json!({"operation":"generate", "prompt":"A bird", "outputs":"1"}),
        with_inputs("animate", json!([last, first])),
        with_inputs("reference", json!([source])),
        with_inputs("edit", json!([reference, source])),
        json!({"operation":"edit", "prompt":"Blue", "model":VEO, "inputs":[source]}),
        json!({"operation":"extend", "prompt":"Continue", "inputs":[source], "duration":3}),
        json!({"operation":"status", "jobID":JOB, "prompt":"No"}),
        json!({"operation":"save", "jobID":JOB}),
    ] {
        assert!(
            !schema.is_valid(&bad),
            "invalid {} request advertised",
            bad["operation"]
        );
        rejected(request(bad), "schema/decoder mismatch");
    }
}
