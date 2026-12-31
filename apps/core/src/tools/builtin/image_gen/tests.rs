use super::*;
use ::image::{ExtendedColorType, ImageFormat, write_buffer_with_format};
use serde_json::{Value, json};
use std::io::Cursor;
use ycoding_schema::parse_json;

const ORIGINAL: &str =
    "ycoding-attachment://sha256/0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const STYLE: &str =
    "ycoding-attachment://sha256/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

fn request(input: Value) -> Result<Request, Failure> {
    decode(&parse_json(&input.to_string()).unwrap())
}

fn rejected<T>(result: Result<T, Failure>, case: &str) {
    let Err(Failure::Tool { message, .. }) = result else {
        panic!("{case}: expected a local input or eligibility failure");
    };
    assert!(!message.trim().is_empty(), "{case}");
    assert!(!message.contains("private-marker"), "{case}");
}

fn edit() -> Value {
    json!({
        "operation":"edit", "prompt":"Change the crane to orange",
        "references":[
            {"role":"reference", "attachmentURI":STYLE},
            {"role":"target", "attachmentURI":ORIGINAL},
            {"role":"reference", "path":"assets/pose.webp"}
        ]
    })
}

#[test]
fn generation_and_edit_decode_the_public_spelling_and_trim_only_the_prompt_edges() {
    let minimal =
        request(json!({"operation":"generate","prompt":" \n A cobalt\n  paper crane \t"})).unwrap();
    assert!(matches!(minimal.operation, Operation::Generate));
    assert_eq!(minimal.prompt, "A cobalt\n  paper crane");
    assert!(minimal.provider.is_none());
    assert!(minimal.references.is_empty());
    assert!(minimal.background.is_none());
    assert!(minimal.save_path.is_none());

    let mut input = edit();
    input["provider"] = json!("gpt_image");
    input["background"] = json!("transparent");
    input["savePath"] = json!("assets/crane-orange.png");
    let edited = request(input).unwrap();
    assert!(matches!(edited.operation, Operation::Edit));
    assert!(matches!(edited.provider, Some(Provider::GptImage)));
    assert!(matches!(edited.background, Some(Background::Transparent)));
    assert_eq!(edited.save_path.as_deref(), Some("assets/crane-orange.png"));
    assert_eq!(edited.references.len(), 3);

    let guided = request(json!({
        "operation":"generate", "provider":"nano_banana", "prompt":"Warm editorial illustration, transparent if possible",
        "references":[{"role":"reference","attachmentURI":STYLE},{"role":"reference","path":"tea.jpg"}]
    })).unwrap();
    assert!(matches!(guided.provider, Some(Provider::NanoBanana)));
    assert!(guided.background.is_none());
    assert_eq!(guided.references.len(), 2);

    let local = request(json!({"operation":"edit","prompt":"Change the color",
        "references":[{"role":"target","path":"assets/crane.png"}]
    }))
    .unwrap();
    assert!(matches!(local.operation, Operation::Edit));
    assert_eq!(local.references.len(), 1);
}

#[test]
fn utf8_prompt_and_reference_limits_are_inclusive() {
    let at_limit = "🫖".repeat(4096);
    assert_eq!(at_limit.len(), 16 * 1024);
    let references: Vec<_> = (0..6)
        .map(|index| json!({"role":"reference","path":format!("ref-{index}.png")}))
        .collect();
    let input = json!({"operation":"generate","prompt":at_limit,"references":&references[..5]});
    let decoded = request(input.clone()).unwrap();
    assert_eq!(decoded.references.len(), 5);
    assert_eq!(decoded.prompt, at_limit);
    let mut excess = input.clone();
    excess["prompt"] = json!(format!("{at_limit}x"));
    rejected(request(excess), "one UTF-8 byte over 16 KiB");
    let mut excess = input;
    excess["references"] = json!(references);
    rejected(request(excess), "six references");
}

#[test]
fn unsupported_or_malformed_controls_are_rejected_instead_of_silently_dropped() {
    for (case, input) in [
        ("non-object", json!([])),
        ("missing operation", json!({"prompt":"draw"})),
        (
            "unknown operation",
            json!({"operation":"variations","prompt":"draw"}),
        ),
        ("missing prompt", json!({"operation":"generate"})),
        ("empty prompt", json!({"operation":"generate","prompt":""})),
        (
            "blank prompt",
            json!({"operation":"edit","prompt":"\n\t\u{2002}","references":[{"role":"target","attachmentURI":ORIGINAL}]}),
        ),
        ("wrong type", json!({"operation":"generate","prompt":1})),
        (
            "unknown provider",
            json!({"operation":"generate","prompt":"draw","provider":"google"}),
        ),
        (
            "unsupported background",
            json!({"operation":"generate","prompt":"draw","background":"auto"}),
        ),
        (
            "invalid reference list",
            json!({"operation":"generate","prompt":"draw","references":{}}),
        ),
    ] {
        rejected(request(input), case);
    }
    for (key, value) in [
        ("url", json!("https://example.invalid/private-marker")),
        ("headers", json!({"x-fixture":"private-marker"})),
        ("apiKey", json!("private-marker")),
        ("profile", json!("private-marker")),
        ("accountID", json!("private-marker")),
        ("model", json!("gpt-image-2")),
        ("quality", json!("high")),
        ("n", json!(2)),
        ("aspectRatio", json!("1:1")),
        ("resolution", json!("2K")),
        ("size", json!("auto")),
        ("save_path", json!("wrong.png")),
    ] {
        let mut input = edit();
        input[key] = value;
        rejected(request(input), key);
    }
}

#[test]
fn only_edits_take_exactly_one_target_and_each_reference_has_one_explicit_source() {
    for (case, input) in [
        (
            "missing source",
            json!({"operation":"edit","prompt":"change"}),
        ),
        (
            "empty list",
            json!({"operation":"edit","prompt":"change","references":[]}),
        ),
        (
            "no target",
            json!({"operation":"edit","prompt":"change","references":[{"role":"reference","path":"style.png"}]}),
        ),
        (
            "two targets",
            json!({"operation":"edit","prompt":"change","references":[{"role":"target","attachmentURI":ORIGINAL},{"role":"target","path":"next.png"}]}),
        ),
        (
            "generated target",
            json!({"operation":"generate","prompt":"draw","references":[{"role":"target","path":"target.jpg"}]}),
        ),
    ] {
        rejected(request(input), case);
    }
    for (case, reference) in [
        ("no role", json!({"path":"a.png"})),
        ("unsupported role", json!({"role":"mask","path":"a.png"})),
        (
            "wrong URI spelling",
            json!({"role":"reference","attachmentUri":STYLE}),
        ),
        ("neither source", json!({"role":"reference"})),
        (
            "both sources",
            json!({"role":"reference","path":"a.png","attachmentURI":STYLE}),
        ),
        (
            "extra field",
            json!({"role":"reference","path":"a.png","prompt":"private-marker"}),
        ),
        (
            "raw bytes",
            json!({"role":"reference","data":"private-marker"}),
        ),
        (
            "inline data",
            json!({"role":"reference","attachmentURI":"data:image/png;base64,AAAA"}),
        ),
        (
            "remote URL",
            json!({"role":"reference","attachmentURI":"https://example.invalid/file.png"}),
        ),
        (
            "noncanonical digest case",
            json!({"role":"reference","attachmentURI":format!("ycoding-attachment://sha256/{}", "A".repeat(64))}),
        ),
        (
            "short digest",
            json!({"role":"reference","attachmentURI":&ORIGINAL[..ORIGINAL.len()-1]}),
        ),
        (
            "long digest",
            json!({"role":"reference","attachmentURI":format!("{STYLE}a")}),
        ),
        (
            "nonhex digest",
            json!({"role":"reference","attachmentURI":format!("ycoding-attachment://sha256/{}", "z".repeat(64))}),
        ),
        (
            "query",
            json!({"role":"reference","attachmentURI":format!("{ORIGINAL}?private-marker")}),
        ),
    ] {
        let mut input = edit();
        input["references"][0] = reference;
        rejected(request(input), case);
    }
}

#[test]
fn references_and_save_paths_reject_ambient_urls_or_traversal() {
    for path in [
        "",
        "  ",
        "../outside.png",
        "assets/../../escape.png",
        "file:///unrelated.png",
        "https://example.invalid/private-marker.png",
        "data:image/png;base64,AAAA",
        "bad\0name.png",
    ] {
        let mut source = edit();
        source["references"][2]["path"] = json!(path);
        rejected(request(source), "unsafe input path");
        let mut destination = edit();
        destination["savePath"] = json!(path);
        rejected(request(destination), "unsafe save path");
    }
}

#[test]
fn saving_an_existing_attachment_has_no_generation_or_local_copy_parameters() {
    let input = json!({"operation":"save","savePath":"assets/recovered.png","references":[{"role":"target","attachmentURI":ORIGINAL}]});
    let save = request(input.clone()).unwrap();
    assert!(matches!(save.operation, Operation::Save));
    assert!(save.prompt.is_empty() && save.provider.is_none() && save.background.is_none());
    assert_eq!(save.references.len(), 1);
    assert_eq!(save.save_path.as_deref(), Some("assets/recovered.png"));
    for key in ["savePath", "references"] {
        let mut invalid = input.clone();
        invalid.as_object_mut().unwrap().remove(key);
        rejected(request(invalid), key);
    }
    for (key, value) in [
        ("provider", json!("gpt_image")),
        ("prompt", json!("regenerate")),
        ("background", json!("opaque")),
        ("savePath", json!("../escape.png")),
        ("references", json!([])),
        ("references", json!([{"role":"target","path":"source.png"}])),
        (
            "references",
            json!([{"role":"reference","attachmentURI":ORIGINAL}]),
        ),
        (
            "references",
            json!([{"role":"target","attachmentURI":ORIGINAL},{"role":"reference","attachmentURI":STYLE}]),
        ),
    ] {
        let mut invalid = input.clone();
        invalid[key] = value;
        rejected(request(invalid), key);
    }
}

#[test]
fn new_images_prefer_an_eligible_session_then_the_sole_route_or_a_single_choice() {
    use Provider::{GptImage, NanoBanana};
    let new = request(json!({"operation":"generate","prompt":"draw"})).unwrap();
    for (session, gpt, nano, expected) in [
        (Some(GptImage), true, true, Some(GptImage)),
        (Some(NanoBanana), true, true, Some(NanoBanana)),
        (Some(GptImage), false, true, Some(NanoBanana)),
        (Some(NanoBanana), true, false, Some(GptImage)),
        (None, true, false, Some(GptImage)),
        (None, false, true, Some(NanoBanana)),
        (None, true, true, None),
    ] {
        assert_eq!(select(&new, &[], session, gpt, nano).unwrap(), expected);
    }
    rejected(select(&new, &[], None, false, false), "no subscription");
}

#[test]
fn explicit_selection_is_authoritative_but_never_substitutes_an_ineligible_route() {
    use Provider::{GptImage, NanoBanana};
    for (name, selected, other, gpt, nano) in [
        ("gpt_image", GptImage, NanoBanana, false, true),
        ("nano_banana", NanoBanana, GptImage, true, false),
    ] {
        let new = request(json!({"operation":"generate","prompt":"draw","provider":name})).unwrap();
        assert_eq!(
            select(&new, &[], Some(other), true, true).unwrap(),
            Some(selected)
        );
        rejected(
            select(&new, &[], Some(other), gpt, nano),
            "unavailable explicit generation",
        );
        let mut input = edit();
        input["provider"] = json!(name);
        let edited = request(input).unwrap();
        let origins = [Some(other), Some(other), None];
        assert_eq!(
            select(&edited, &origins, Some(other), true, true).unwrap(),
            Some(selected)
        );
        rejected(
            select(&edited, &origins, Some(other), gpt, nano),
            "unavailable explicit route",
        );
    }
}

#[test]
fn edit_origin_follows_the_target_position_not_the_first_reference_or_coding_session() {
    use Provider::{GptImage, NanoBanana};
    let edited = request(edit()).unwrap();
    for (source, session, gpt, nano) in [
        (GptImage, NanoBanana, false, true),
        (NanoBanana, GptImage, true, false),
    ] {
        let origins = [None, Some(source), None];
        assert_eq!(
            select(&edited, &origins, Some(session), true, true).unwrap(),
            Some(source)
        );
        rejected(
            select(&edited, &origins, Some(session), gpt, nano),
            "unavailable inherited route",
        );
        rejected(
            select(
                &edited,
                &[Some(session), Some(source), None],
                Some(session),
                true,
                true,
            ),
            "mixed origins",
        );
        assert_eq!(
            select(&edited, &[None; 3], Some(session), true, true).unwrap(),
            Some(session)
        );
    }
    assert_eq!(select(&edited, &[None; 3], None, true, true).unwrap(), None);
}

#[test]
fn neither_session_matching_nor_sole_eligibility_transfers_prior_images_by_inference() {
    use Provider::{GptImage, NanoBanana};
    let guided = request(json!({"operation":"generate","prompt":"draw","references":[
        {"role":"reference","path":"local.png"},{"role":"reference","attachmentURI":STYLE}
    ]}))
    .unwrap();
    let origins = [None, Some(NanoBanana)];
    rejected(
        select(&guided, &origins, Some(GptImage), true, true),
        "session crosses origin",
    );
    rejected(
        select(&guided, &origins, None, true, false),
        "sole route crosses origin",
    );
    assert_eq!(
        select(&guided, &origins, Some(NanoBanana), true, true).unwrap(),
        Some(NanoBanana)
    );
}

#[test]
fn enforced_background_is_gpt_only_even_when_nano_was_inherited() {
    use Provider::{GptImage, NanoBanana};
    for background in ["opaque", "transparent"] {
        let mut input = edit();
        input["background"] = json!(background);
        let auto = request(input.clone()).unwrap();
        rejected(
            select(
                &auto,
                &[None, Some(NanoBanana), None],
                Some(GptImage),
                true,
                true,
            ),
            "Nano target",
        );
        rejected(
            select(&auto, &[None; 3], Some(NanoBanana), false, true),
            "Nano only",
        );
        input["provider"] = json!("nano_banana");
        rejected(request(input.clone()), "explicit Nano background");
        input["provider"] = json!("gpt_image");
        let explicit = request(input).unwrap();
        assert_eq!(
            select(&explicit, &[None; 3], Some(NanoBanana), true, true).unwrap(),
            Some(GptImage)
        );
        assert!(matches!(
            (background, explicit.background),
            ("opaque", Some(Background::Opaque)) | ("transparent", Some(Background::Transparent))
        ));
    }
}

fn encoded(format: ImageFormat, color: ExtendedColorType, pixels: &[u8]) -> Vec<u8> {
    let mut output = Cursor::new(Vec::new());
    write_buffer_with_format(&mut output, pixels, 2, 1, color, format).unwrap();
    output.into_inner()
}

#[test]
fn decoded_mime_and_dimensions_are_checked_against_the_bytes_not_the_declaration() {
    for (format, mime, wrong) in [
        (ImageFormat::Png, "image/png", "image/jpeg"),
        (ImageFormat::Jpeg, "image/jpeg", "image/webp"),
        (ImageFormat::WebP, "image/webp", "image/png"),
    ] {
        let bytes = encoded(format, ExtendedColorType::Rgb8, &[0, 50, 200, 240, 80, 10]);
        for declared in [None, Some(mime)] {
            let picture = inspect(&bytes, declared, false).unwrap();
            assert_eq!(picture.mime, mime);
            assert_eq!((picture.width, picture.height), (2, 1));
            assert!(!picture.transparent);
        }
        rejected(
            inspect(&bytes, Some(wrong), false),
            "declared MIME mismatch",
        );
        rejected(inspect(&bytes, Some(mime), true), "alpha required for RGB");
    }
}

#[test]
fn transparency_needs_nonopaque_pixels_and_visible_art_not_just_an_alpha_channel() {
    for format in [ImageFormat::Png, ImageFormat::WebP] {
        let rgba = |a, b| {
            encoded(
                format,
                ExtendedColorType::Rgba8,
                &[0, 40, 200, a, 0, 90, 30, b],
            )
        };
        let opaque = rgba(255, 255);
        assert!(!inspect(&opaque, None, false).unwrap().transparent);
        rejected(inspect(&opaque, None, true), "all alpha values opaque");
        rejected(inspect(&rgba(0, 0), None, true), "invisible result");
        for bytes in [rgba(0, 255), rgba(255, 254), rgba(0, 1)] {
            assert!(inspect(&bytes, None, true).unwrap().transparent);
            assert!(inspect(&bytes, None, false).unwrap().transparent);
        }
    }
}

#[test]
fn valid_headers_are_not_enough_to_accept_corrupt_or_unsupported_media() {
    let png = encoded(ImageFormat::Png, ExtendedColorType::Rgb8, &[0; 6]);
    let gif =
        openssl::base64::decode_block("R0lGODlhAQABAIAAAAAAAP///ywAAAAAAQABAAACAkQBADs=").unwrap();
    for bytes in [b"".as_slice(), b"not an image", &png[..33], &gif] {
        rejected(inspect(bytes, None, false), "invalid or unsupported media");
    }
    let mut corrupt = png;
    let idat = corrupt.windows(4).position(|word| word == b"IDAT").unwrap();
    corrupt[idat + 4] ^= 0xff;
    rejected(
        inspect(&corrupt, Some("image/png"), false),
        "corrupt pixel data",
    );
}

#[test]
fn encoded_size_and_decompressed_dimensions_have_independent_inclusive_limits() {
    use ::image::{
        ImageEncoder,
        codecs::png::{CompressionType, FilterType, PngEncoder},
    };
    for (width, height, allowed) in [
        (8192, 1, true),
        (1, 8192, true),
        (8193, 1, false),
        (1, 8193, false),
        (4096, 4096, true),
        (4096, 4097, false),
    ] {
        let mut png = Vec::new();
        PngEncoder::new_with_quality(&mut png, CompressionType::Fast, FilterType::NoFilter)
            .write_image(
                &vec![42; (width * height) as usize],
                width,
                height,
                ExtendedColorType::L8,
            )
            .unwrap();
        assert!(png.len() < 20 * 1024 * 1024);
        let result = inspect(&png, None, false);
        if allowed {
            let picture = result.unwrap();
            assert_eq!((picture.width, picture.height), (width, height));
        } else {
            rejected(result, "decompression limits");
        }
    }
}

fn png_with_ancillary_data(size: usize) -> Vec<u8> {
    let mut png = encoded(ImageFormat::Png, ExtendedColorType::Rgb8, &[0; 6]);
    let padding = size - png.len() - 12;
    let remainder = png.split_off(33);
    png.reserve_exact(size - png.len());
    png.extend_from_slice(&(padding as u32).to_be_bytes());
    let start = png.len();
    png.extend_from_slice(b"teSt");
    png.resize(png.len() + padding, 0);
    let mut crc = flate2::Crc::new();
    crc.update(&png[start..]);
    png.extend_from_slice(&crc.sum().to_be_bytes());
    png.extend_from_slice(&remainder);
    assert_eq!(png.len(), size);
    png
}

#[test]
fn twenty_mib_counts_the_complete_original_not_only_decoded_pixels() {
    let limit = 20 * 1024 * 1024;
    let picture = inspect(&png_with_ancillary_data(limit), None, false).unwrap();
    assert_eq!((picture.width, picture.height), (2, 1));
    rejected(
        inspect(&png_with_ancillary_data(limit + 1), None, false),
        "one byte over 20 MiB",
    );
}
