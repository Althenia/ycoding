use ycoding_ai::{
    auth::{Auth, Credential},
    image::{Config, Data, Input, Kind, Model, Request},
    image_providers,
    provider_error::Reason,
};
use ycoding_schema::parse_json;

fn request(kind: Kind) -> Request {
    Request::new(
        Model::new(
            "future-model",
            kind,
            Config::new(Auth::bearer(Credential::value("fixture"))),
        ),
        "Draw a circle",
    )
}

#[test]
fn native_aliases_http_overlays_and_wire_order() {
    let mut request = request(Kind::OpenAI);
    request.options=parse_json(r#"{"n":2,"size":"2048x2048","quality":"future-quality","outputFormat":"jpeg","output_format":"avif","outputCompression":30,"output_compression":40,"background":"opaque","future_option":true}"#).unwrap();
    request.http.body = Some(
        parse_json(r#"{"output_format":"webp","output_compression":50,"future_option":"http"}"#)
            .unwrap(),
    );
    let prepared = request.model.prepare(&request).unwrap();
    assert_eq!(
        String::from_utf8(prepared.body).unwrap(),
        r#"{"model":"future-model","prompt":"Draw a circle","output_format":"webp","output_compression":50,"n":2,"size":"2048x2048","quality":"future-quality","background":"opaque","future_option":"http"}"#
    );
    let response=request.model.parse(&request,&parse_json(r#"{"data":[{"b64_json":"AQID","url":"ignored","revised_prompt":"revised"},{"url":"https://example.test/image"}],"usage":{"input_tokens":0,"total_tokens":0}}"#).unwrap()).unwrap();
    assert_eq!(response.images[0].data, Data::Bytes(vec![1, 2, 3]));
    assert_eq!(response.images[0].media_type, "image/webp".into());
    assert_eq!(
        response.images[1].data,
        Data::Url("https://example.test/image".into())
    );
    assert_eq!(response.usage.as_ref().unwrap().input_tokens, Some(0.0));
    assert_eq!(response.usage.as_ref().unwrap().output_tokens, None);
    assert_eq!(response.usage.as_ref().unwrap().total_tokens, Some(0.0));
}

#[test]
fn base64_accepts_crlf_and_keeps_other_whitespace_invalid() {
    let request = request(Kind::OpenAI);
    let response = request
        .model
        .parse(
            &request,
            &parse_json(r#"{"data":[{"b64_json":"AQ\r\nID"}]}"#).unwrap(),
        )
        .unwrap();
    assert_eq!(response.images[0].data, Data::Bytes(vec![1, 2, 3]));
    assert_eq!(
        request
            .model
            .parse(
                &request,
                &parse_json(r#"{"data":[{"b64_json":"AQ ID"}]}"#).unwrap()
            )
            .unwrap_err()
            .reason,
        Reason::InvalidProviderOutput
    );
}

#[test]
fn lossless_image_references_and_data_url_mime_types_survive_lowering() {
    let mut request = request(Kind::OpenAI);
    request.images = vec![Input::Url(ycoding_schema::LosslessString::from_utf16(
        "https://example.test/"
            .encode_utf16()
            .chain([0xd800])
            .collect(),
    ))];
    let body = request.model.prepare(&request).unwrap().body;
    assert!(
        std::str::from_utf8(&body)
            .unwrap()
            .contains(r#"https://example.test/\ud800"#)
    );
    request.model.kind = Kind::Google;
    request.images = vec![Input::Url(ycoding_schema::LosslessString::from_utf16(
        "data:image/"
            .encode_utf16()
            .chain([0xd800])
            .chain(";base64,AQID".encode_utf16())
            .collect(),
    ))];
    let body = request.model.prepare(&request).unwrap().body;
    assert!(
        std::str::from_utf8(&body)
            .unwrap()
            .contains(r#""mimeType":"image/\ud800","data":"AQID""#)
    );
}

#[test]
fn configured_and_request_http_auth_overlays_have_baseline_precedence() {
    let mut request = request(Kind::OpenAI);
    request.model.config.base_url = Some("https://example.test/v1/".into());
    request
        .model
        .config
        .headers
        .insert("x-default".into(), "configured".into());
    request
        .model
        .config
        .http
        .headers
        .insert("x-default".into(), "http-default".into());
    request.model.config.http.body =
        Some(parse_json(r#"{"labels":{"a":1},"quality":"configured"}"#).unwrap());
    request
        .model
        .config
        .http
        .query
        .insert("api-version".into(), "v1".into());
    request.http.query.insert("trace".into(), "1".into());
    request.http.body = Some(
        parse_json(
            r#"{"labels":{"b":2},"quality":"request","model":"deployment","prompt":"overlaid"}"#,
        )
        .unwrap(),
    );
    request
        .http
        .headers
        .insert("x-default".into(), "request".into());
    request.options = parse_json(r#"{"quality":"high"}"#).unwrap();
    request.model.config.auth = Auth::custom(|mut input| {
        assert_eq!(input.method, "POST");
        assert!(input.body.contains(r#""quality":"request""#));
        input
            .headers
            .insert("x-custom-auth", http::HeaderValue::from_static("custom"));
        Ok(input.headers)
    });
    let prepared = request.model.prepare(&request).unwrap();
    assert_eq!(
        prepared.url.as_str(),
        "https://example.test/v1/images/generations?api-version=v1&trace=1"
    );
    assert_eq!(prepared.headers["x-default"], "request");
    assert_eq!(prepared.headers["x-custom-auth"], "custom");
    assert_eq!(
        std::str::from_utf8(&prepared.body).unwrap(),
        r#"{"model":"deployment","prompt":"overlaid","quality":"request","labels":{"a":1,"b":2}}"#
    );
}

#[test]
fn openai_json_edits_preserve_references_and_validate_masks() {
    let mut request = request(Kind::OpenAI);
    request.images = vec![
        Input::Url("https://example.test/source.png".into()),
        Input::FileId("file_123".into()),
    ];
    request.mask = Some(Input::FileId("file_mask".into()));
    let prepared = request.model.prepare(&request).unwrap();
    assert_eq!(prepared.url.path(), "/v1/images/edits");
    assert_eq!(
        std::str::from_utf8(&prepared.body).unwrap(),
        r#"{"model":"future-model","prompt":"Draw a circle","images":[{"image_url":"https://example.test/source.png"},{"file_id":"file_123"}],"mask":{"file_id":"file_mask"}}"#
    );
    request.images.clear();
    assert_eq!(
        request.model.prepare(&request).unwrap_err().message,
        "An OpenAI image mask requires at least one input image"
    );
    request.images = vec![Input::FileUri {
        uri: "uri".into(),
        media_type: "image/png".into(),
    }];
    request.mask = None;
    assert_eq!(
        request.model.prepare(&request).unwrap_err().reason,
        Reason::InvalidRequest
    );
    request.images = vec![Input::Bytes {
        data: vec![1, 2, 3],
        media_type: "image/png".into(),
    }];
    request.mask = Some(Input::FileUri {
        uri: "uri".into(),
        media_type: "image/png".into(),
    });
    assert_eq!(
        request.model.prepare(&request).unwrap_err().reason,
        Reason::InvalidRequest
    );
    request.mask = Some(Input::Url("data:image/png;base64,!bad".into()));
    assert_eq!(
        request.model.prepare(&request).unwrap_err().message,
        "Image data URL contains invalid base64 data"
    );
}

#[test]
fn google_edit_parts_preserve_order_bytes_data_urls_and_file_uris() {
    let mut request = request(Kind::Google);
    request.images = vec![
        Input::Bytes {
            data: vec![1, 2, 3],
            media_type: "image/png".into(),
        },
        Input::Url("data:image/jpeg;base64,BA\r\nUG".into()),
        Input::FileUri {
            uri: "https://generativelanguage.googleapis.com/v1beta/files/123".into(),
            media_type: "image/webp".into(),
        },
    ];
    assert_eq!(
        std::str::from_utf8(&request.model.prepare(&request).unwrap().body).unwrap(),
        r#"{"contents":[{"role":"user","parts":[{"text":"Draw a circle"},{"inlineData":{"mimeType":"image/png","data":"AQID"}},{"inlineData":{"mimeType":"image/jpeg","data":"BAUG"}},{"fileData":{"mimeType":"image/webp","fileUri":"https://generativelanguage.googleapis.com/v1beta/files/123"}}]}],"generationConfig":{"responseModalities":["IMAGE"]}}"#
    );
}

#[test]
fn google_image_model_paths_use_url_usv_string_conversion() {
    let mut request = request(Kind::Google);
    request.model.id = ycoding_schema::LosslessString::from_utf16(
        "model-".encode_utf16().chain([0xd800]).collect(),
    );
    assert_eq!(
        request.model.prepare(&request).unwrap().url.path(),
        "/v1beta/models/model-%EF%BF%BD:generateContent"
    );
}

#[test]
fn image_inputs_are_ordered_and_provider_specific() {
    let mut request = request(Kind::Google);
    request.images = vec![Input::Url("https://example.test/source".into())];
    assert_eq!(
        request.model.prepare(&request).unwrap_err().reason,
        Reason::InvalidRequest
    );
    request.images = vec![Input::FileId("file_1".into())];
    assert_eq!(
        request.model.prepare(&request).unwrap_err().reason,
        Reason::InvalidRequest
    );
}

#[test]
fn multipart_edits_preserve_binary_inputs_and_protect_owned_fields() {
    let mut request = request(Kind::OpenAI);
    request.images = vec![
        Input::Bytes {
            data: vec![0, 255, 1],
            media_type: "image/png".into(),
        },
        Input::Url("data:image/jpeg;base64,BAUG".into()),
    ];
    request.mask = Some(Input::Bytes {
        data: vec![7, 8, 9],
        media_type: "image/png".into(),
    });
    request.options = parse_json(r#"{"quality":"high","future_option":true}"#).unwrap();
    request.http.body=Some(parse_json(r#"{"quality":"low","model":"corrupt","prompt":"corrupt","image":"corrupt","image[]":"corrupt","images":"corrupt","mask":"corrupt"}"#).unwrap());
    request
        .http
        .headers
        .insert("content-type".into(), "application/json".into());
    let prepared = request.model.prepare(&request).unwrap();
    assert!(prepared.url.path().ends_with("/images/edits"));
    assert!(
        prepared.headers["content-type"]
            .to_str()
            .unwrap()
            .starts_with("multipart/form-data; boundary=")
    );
    let text = String::from_utf8_lossy(&prepared.body);
    assert_eq!(text.matches("name=\"image[]\"").count(), 2);
    assert!(text.contains("name=\"mask\"; filename=\"mask\""));
    assert!(text.contains("name=\"quality\"\r\n\r\nlow"));
    assert!(!text.contains("corrupt"));
    assert!(prepared.body.windows(3).any(|bytes| bytes == [0, 255, 1]));
}

#[test]
fn google_nested_options_final_images_metadata_and_inclusive_usage() {
    let mut request = request(Kind::Google);
    request.options=parse_json(r#"{"aspectRatio":"16:9","imageSize":"2K","seed":42,"thinkingLevel":"HIGH","includeThoughts":true,"imageConfig":{"aspectRatio":"4:3","native":true}}"#).unwrap();
    request.http.body=Some(parse_json(r#"{"generationConfig":{"imageConfig":{"aspectRatio":"3:2"},"thinkingConfig":{"includeThoughts":false}}}"#).unwrap());
    let prepared = request.model.prepare(&request).unwrap();
    assert_eq!(
        String::from_utf8(prepared.body).unwrap(),
        r#"{"contents":[{"role":"user","parts":[{"text":"Draw a circle"}]}],"generationConfig":{"responseModalities":["IMAGE"],"imageConfig":{"aspectRatio":"3:2","imageSize":"2K","native":true},"seed":42,"thinkingConfig":{"thinkingLevel":"HIGH","includeThoughts":false}}}"#
    );
    let response=request.model.parse(&request,&parse_json(r#"{"candidates":[{"index":7,"finishReason":"STOP","content":{"parts":[{"text":"planning","thought":true},{"inlineData":{"mimeType":"image/png","data":"BAD"},"thought":true},{"inlineData":{"mimeType":"image/jpeg","data":"AQID"},"thoughtSignature":"signature"}]}}],"usageMetadata":{"promptTokenCount":5,"candidatesTokenCount":7,"thoughtsTokenCount":3,"cachedContentTokenCount":8,"totalTokenCount":15,"serviceTier":"STANDARD"}}"#).unwrap()).unwrap();
    assert_eq!(response.images.len(), 1);
    assert_eq!(response.images[0].media_type, "image/jpeg".into());
    let usage = response.usage.unwrap();
    assert_eq!(usage.output_tokens, Some(10.0));
    assert_eq!(usage.cache_read_input_tokens, Some(8.0));
    assert_eq!(usage.non_cached_input_tokens, Some(0.0));
    assert_eq!(usage.total_tokens, Some(15.0));
    assert_eq!(response.images[0].provider_metadata,Some(parse_json(r#"{"google":{"candidateIndex":7,"partIndex":2,"finishReason":"STOP","thoughtSignature":"signature"}}"#).unwrap()));
    let error=request.model.parse(&request,&parse_json(r#"{"candidates":[{"finishReason":"IMAGE_SAFETY","content":{"parts":[{"text":"blocked"}]}}],"promptFeedback":{"blockReason":"SAFETY"}}"#).unwrap()).unwrap_err();
    assert_eq!(error.reason, Reason::InvalidProviderOutput);
    assert!(error.message.contains("finish reasons: IMAGE_SAFETY"));
    assert!(error.provider_metadata.is_some());
}

#[test]
fn response_schema_errors_and_unknown_usage_are_not_success_or_zero() {
    for kind in [Kind::OpenAI, Kind::Google] {
        let request = request(kind);
        for payload in [r#"{}"#, r#"{"data":[]}"#, r#"{"data":[{"url":1}]}"#] {
            assert_eq!(
                request
                    .model
                    .parse(&request, &parse_json(payload).unwrap())
                    .unwrap_err()
                    .reason,
                Reason::InvalidProviderOutput
            );
        }
    }
    let request = request(Kind::OpenAI);
    for payload in [
        r#"{"data":[{"b64_json":"!bad"}]}"#,
        r#"{"data":[{}]}"#,
        r#"{"data":[{"url":null}]}"#,
        r#"{"data":[{"url":"x"}],"usage":{"input_tokens":null}}"#,
    ] {
        assert_eq!(
            request
                .model
                .parse(&request, &parse_json(payload).unwrap())
                .unwrap_err()
                .reason,
            Reason::InvalidProviderOutput
        );
    }
}

#[test]
fn resolved_provider_facades_preserve_auth_endpoint_and_http() {
    let config = Config::new(Auth::bearer(Credential::value("fixture")));
    let openai = image_providers::openai("model", config.clone());
    assert_eq!(openai.kind, Kind::OpenAI);
    assert_eq!(openai.provider.0.as_str(), Some("openai"));
    let request = Request::new(openai, "test");
    assert_eq!(
        request.model.prepare(&request).unwrap().url.as_str(),
        "https://api.openai.com/v1/images/generations"
    );
    let google = image_providers::google("model", config);
    assert_eq!(google.kind, Kind::Google);
    assert_eq!(google.provider.0.as_str(), Some("google"));
}

mod codex_images {
    use super::{Credential, Data, Input, Kind};
    use serde_json::{Value, json};
    use ycoding_ai::{
        codex_images::{Error, Request, parse},
        image::{Generated, Response},
        llm::Usage,
        openai_codex,
    };

    const GENERATIONS: &str = "https://chatgpt.com/backend-api/codex/images/generations";
    const EDITS: &str = "https://chatgpt.com/backend-api/codex/images/edits";
    const MAX_IMAGE: usize = 20 * 1024 * 1024;
    const PNG: &[u8] = &[
        137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 6,
        0, 0, 0, 31, 21, 196, 137, 0, 0, 0, 13, 73, 68, 65, 84, 8, 215, 99, 96, 48, 222, 221, 0, 0,
        2, 148, 1, 111, 75, 182, 230, 235, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
    ];
    const PNG_B64: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVQI12NgMN7dAAAClAFvS7bm6wAAAABJRU5ErkJggg==";
    const WEBP: &[u8] = &[
        82, 73, 70, 70, 28, 0, 0, 0, 87, 69, 66, 80, 86, 80, 56, 76, 16, 0, 0, 0, 47, 0, 0, 0, 0,
        7, 80, 179, 254, 71, 255, 3, 17, 209, 255, 0,
    ];
    const WEBP_B64: &str = "UklGRhwAAABXRUJQVlA4TBAAAAAvAAAAAAdQs/5H/wMR0f8A";

    fn bytes(media_type: &str, data: &[u8]) -> Input {
        Input::Bytes {
            data: data.to_vec(),
            media_type: media_type.into(),
        }
    }

    fn request() -> Request {
        Request {
            credential: Credential::value("fixture-CANARY"),
            account_id: "account-CANARY".into(),
            turn_id: "parent-turn-1".into(),
            prompt: "Fold a \"cobalt\" crane.\n青い鳥 CANARY".into(),
            transparent: false,
            images: Vec::new(),
        }
    }

    fn wire(request: &Request, endpoint: &str) -> Value {
        let prepared = request.prepare().unwrap();
        assert_eq!(prepared.url.as_str(), endpoint);
        let headers = &prepared.headers;
        assert_eq!(headers["content-type"], "application/json");
        assert!(headers["authorization"] == "Bearer fixture-CANARY");
        assert!(headers["chatgpt-account-id"] == request.account_id.as_str());
        assert_eq!(headers["x-codex-image-turn-id"], request.turn_id.as_str());
        for (key, value) in openai_codex::headers() {
            assert_eq!(headers[key], value.as_str());
        }
        assert_eq!(headers.len(), openai_codex::headers().len() + 4);
        assert!(!format!("{prepared:?} {headers:?}").contains("CANARY"));
        serde_json::from_slice(&prepared.body).unwrap()
    }

    #[test]
    fn generations_send_only_the_brief_and_native_options() {
        let mut request = request();
        for (transparent, background) in [(false, "opaque"), (true, "transparent")] {
            request.transparent = transparent;
            assert_eq!(
                wire(&request, GENERATIONS),
                json!({
                    "model": "gpt-image-2", "prompt": request.prompt,
                    "quality": "auto", "size": "auto", "background": background
                })
            );
        }
    }

    #[test]
    fn edits_and_guided_creation_preserve_order_in_inline_json() {
        let mut request = request();
        request.prompt = "Change the crane to orange".into();
        request.transparent = true;
        request.images = vec![bytes("image/png", PNG)];
        let target = json!({"image_url": format!("data:image/png;base64,{PNG_B64}")});
        assert_eq!(
            wire(&request, EDITS),
            json!({
                "model": "gpt-image-2", "prompt": "Change the crane to orange",
                "quality": "auto", "size": "auto", "background": "transparent",
                "images": [target]
            })
        );
        request.turn_id = "parent-turn-2".into();
        request.account_id = "other-account-CANARY".into();
        request.transparent = false;
        request.prompt = "Combine the references".into();
        request.images.insert(0, bytes("image/webp", WEBP));
        let reference = json!({"image_url": format!("data:image/webp;base64,{WEBP_B64}")});
        assert_eq!(
            wire(&request, EDITS),
            json!({
                "model": "gpt-image-2", "prompt": "Combine the references",
                "quality": "auto", "size": "auto", "background": "opaque",
                "images": [reference, target]
            })
        );
    }

    #[test]
    fn changing_only_the_public_base_keeps_byte_edits_multipart() {
        let mut public = super::request(Kind::OpenAI);
        public.model.id = "gpt-image-2".into();
        public.images = vec![bytes("image/png", PNG)];
        for (base, endpoint) in [
            (None, "https://api.openai.com/v1/images/edits"),
            (Some(openai_codex::BASE_URL.into()), EDITS),
        ] {
            public.model.config.base_url = base;
            let prepared = public.model.prepare(&public).unwrap();
            assert_eq!(prepared.url.as_str(), endpoint);
            assert!(
                prepared.headers["content-type"]
                    .to_str()
                    .unwrap()
                    .starts_with("multipart/form-data; boundary=")
            );
            assert!(prepared.body.windows(PNG.len()).any(|part| part == PNG));
            assert!(!prepared.headers.contains_key("x-codex-image-turn-id"));
            assert!(!prepared.headers.contains_key("chatgpt-account-id"));
        }
        let mut native = request();
        native.images = public.images;
        native.prompt = public.prompt.to_utf8().unwrap();
        assert_eq!(
            wire(&native, EDITS)["images"],
            json!([{"image_url": format!("data:image/png;base64,{PNG_B64}")}])
        );
    }

    fn safe_error(error: Error) {
        assert!(!error.code().is_empty());
        assert!(!format!("{error:?} {error} {}", error.code()).contains("CANARY"));
    }

    #[test]
    fn rejects_missing_or_unsafe_bindings_before_dispatch() {
        for credential in ["", "CANARY\r\nx-bad: true"] {
            let mut request = request();
            request.credential = Credential::value(credential);
            safe_error(request.prepare().unwrap_err());
        }
        for invalid in [
            "",
            " ",
            "a b",
            "CANARY\r\nx-bad: true",
            "é",
            "\u{7f}",
            &"x".repeat(257),
        ] {
            let mut account = request();
            account.account_id = invalid.into();
            safe_error(account.prepare().unwrap_err());
            let mut turn = request();
            turn.turn_id = invalid.into();
            safe_error(turn.prepare().unwrap_err());
        }
        let mut valid = request();
        valid.account_id = "a".repeat(256);
        valid.turn_id = "t".repeat(256);
        assert_eq!(wire(&valid, GENERATIONS)["prompt"], valid.prompt);
    }

    #[test]
    fn prompt_limit_counts_utf8_bytes_and_blank_briefs_fail() {
        let mut request = request();
        for prompt in ["", " \t\n"] {
            request.prompt = prompt.into();
            safe_error(request.prepare().unwrap_err());
        }
        request.prompt = "é".repeat(8192);
        assert!(wire(&request, GENERATIONS)["prompt"] == request.prompt);
        request.prompt.push('!');
        safe_error(request.prepare().unwrap_err());
    }

    #[test]
    fn rejects_external_handles_bad_mime_and_mismatched_signatures() {
        for invalid in [
            Input::Url("https://example.test/CANARY".into()),
            Input::Url(format!("data:image/png;base64,{PNG_B64}").into()),
            Input::FileId("file_CANARY".into()),
            Input::FileUri {
                uri: "file:///CANARY".into(),
                media_type: "image/png".into(),
            },
            bytes("image/png", &[]),
            bytes("image/png", b"CANARY"),
            bytes("image/png", WEBP),
            bytes("image/webp", PNG),
            bytes("image/jpeg", PNG),
            bytes("image/gif", b"GIF89a"),
            bytes("image/png;CANARY", PNG),
        ] {
            let mut request = request();
            request.images = vec![bytes("image/png", PNG), invalid];
            safe_error(request.prepare().unwrap_err());
        }
    }

    #[test]
    fn accepts_five_references_including_jpeg_but_not_six() {
        let mut request = request();
        request.images = vec![bytes("image/png", PNG); 4];
        request.images.push(bytes(
            "image/jpeg",
            include_bytes!("fixtures/images/edit-source.jpg"),
        ));
        let body = wire(&request, EDITS);
        let images = body["images"].as_array().unwrap();
        assert_eq!(images.len(), 5);
        assert!(
            images[4]["image_url"]
                .as_str()
                .unwrap()
                .starts_with("data:image/jpeg;base64,/9j/")
        );
        request.images.push(bytes("image/webp", WEBP));
        safe_error(request.prepare().unwrap_err());
    }

    #[test]
    fn reference_byte_limits_apply_individually_and_together() {
        let sized = |len| {
            let mut data = PNG.to_vec();
            data.resize(len, 0);
            Input::Bytes {
                data,
                media_type: "image/png".into(),
            }
        };
        let mut request = request();
        request.images = vec![sized(MAX_IMAGE + 1)];
        assert_eq!(request.prepare().unwrap_err().code(), "limit");
        request.images = vec![
            sized(MAX_IMAGE),
            sized(MAX_IMAGE + 1 - PNG.len()),
            bytes("image/png", PNG),
        ];
        assert_eq!(request.prepare().unwrap_err().code(), "limit");
        let Input::Bytes { data, .. } = &mut request.images[1] else {
            unreachable!()
        };
        data.pop();
        assert_eq!(request.prepare().unwrap().url.as_str(), EDITS);
    }

    #[test]
    fn decodes_one_exact_png_and_only_reported_usage() {
        let mut payload = json!({
            "data": [{"b64_json": PNG_B64, "revised_prompt": "CANARY"}],
            "output_format": "png", "id": "CANARY"
        });
        let mut expected = Response {
            images: vec![Generated {
                data: Data::Bytes(PNG.to_vec()),
                media_type: "image/png".into(),
                provider_metadata: None,
            }],
            usage: None,
            provider_metadata: None,
        };
        assert_eq!(
            parse(&serde_json::to_vec(&payload).unwrap()).unwrap(),
            expected
        );
        payload["usage"] = json!({
            "input_tokens": 0, "output_tokens": 17, "total_tokens": 17,
            "input_tokens_details": {"note": "CANARY"}
        });
        expected.usage = Some(Usage {
            input_tokens: Some(0.0),
            output_tokens: Some(17.0),
            total_tokens: Some(17.0),
            ..Usage::default()
        });
        assert_eq!(
            parse(&serde_json::to_vec(&payload).unwrap()).unwrap(),
            expected
        );
        payload["usage"] = json!({"input_tokens": 3});
        expected.usage = Some(Usage {
            input_tokens: Some(3.0),
            ..Usage::default()
        });
        assert_eq!(
            parse(&serde_json::to_vec(&payload).unwrap()).unwrap(),
            expected
        );
    }

    #[test]
    fn malformed_and_provider_error_bodies_never_escape() {
        for payload in [
            b"".as_slice(),
            b"\xffCANARY",
            br#"{"data":[{"b64_json":"CANARY""#,
        ] {
            let error = parse(payload).unwrap_err();
            assert_eq!(error.code(), "malformed_response");
            safe_error(error);
        }
        safe_error(parse(br#"{"error":{"message":"CANARY"}}"#).unwrap_err());
    }

    #[test]
    fn rejects_urls_corrupt_bytes_and_ambiguous_results() {
        for payload in [
            json!({}),
            json!({"data": []}),
            json!({"data": {"b64_json": PNG_B64}}),
            json!({"data": [{}]}),
            json!({"data": [{"url": "https://example.test/CANARY"}]}),
            json!({"data": [{"url": format!("data:image/png;base64,{PNG_B64}")}]}),
            json!({"data": [{"b64_json": format!("data:image/png;base64,{PNG_B64}")}]}),
            json!({"data": [{"b64_json": null}]}),
            json!({"data": [{"b64_json": ""}]}),
            json!({"data": [{"b64_json": "!CANARY!"}]}),
            json!({"data": [{"b64_json": "Q0FOQVJZ"}]}),
            json!({"data": [{"b64_json": PNG_B64}], "output_format": "jpeg"}),
            json!({"data": [{"b64_json": PNG_B64}, {"b64_json": PNG_B64}]}),
            json!({"data": [{"b64_json": PNG_B64}, {"url": "https://example.test/CANARY"}]}),
        ] {
            safe_error(parse(&serde_json::to_vec(&payload).unwrap()).unwrap_err());
        }
    }

    #[test]
    fn decoded_result_one_byte_over_the_limit_cannot_hide_in_base64_padding() {
        let mut payload = br#"{"data":[{"b64_json":""#.to_vec();
        let encoded_len = MAX_IMAGE.div_ceil(3) * 4;
        let end = payload.len() + encoded_len;
        payload.extend_from_slice(PNG_B64.trim_end_matches('=').as_bytes());
        payload.resize(end, b'A');
        payload.extend_from_slice(br#""}]}"#);
        let Err(error) = parse(&payload) else {
            panic!("accepted a decoded image over 20 MiB");
        };
        assert_eq!(error.code(), "limit");
    }
}
