use serde_json::{Value, json};
use ycoding_schema::voice::{
    VoiceError, VoiceOptions, VoicePersona, VoiceProvider, preview_sample, route,
};

fn options(voice: &str, locale: &str, speed: u16) -> VoiceOptions {
    VoiceOptions {
        voice: Some(voice.into()),
        persona: Some(VoicePersona::Guide),
        locale: Some(locale.into()),
        speed_percent: Some(speed),
        ..Default::default()
    }
}

#[test]
fn explicit_voice_route_excludes_legacy_labels_and_malformed_revisions() {
    let mut options = VoiceOptions {
        route_token: Some("a1".repeat(32)),
        ..Default::default()
    };
    assert_eq!(options.check(VoiceProvider::GeminiLive), Ok(()));
    options.profile = Some("legacy".into());
    assert_eq!(
        options.check(VoiceProvider::GeminiLive),
        Err(VoiceError::Invalid)
    );
    options.profile = None;
    for token in [
        "x".repeat(64),
        "A".repeat(64),
        "0".repeat(63),
        "1".repeat(65),
    ] {
        options.route_token = Some(token);
        assert_eq!(
            options.check(VoiceProvider::OpenAIRealtime),
            Err(VoiceError::Invalid)
        );
    }
}

#[test]
fn default_options_keep_each_route_default_voice() {
    assert!(
        VoiceOptions::default()
            .check(VoiceProvider::GeminiLive)
            .is_ok()
    );
    assert!(
        VoiceOptions::default()
            .check(VoiceProvider::OpenAIRealtime)
            .is_ok()
    );
    assert_eq!(route(VoiceProvider::GeminiLive).default_voice, "Kore");
    assert_eq!(route(VoiceProvider::OpenAIRealtime).model, "gpt-live-1.1");
    assert_eq!(route(VoiceProvider::OpenAIRealtime).default_voice, "vesper");
}

#[test]
fn listed_voice_locale_and_speed_are_accepted_per_route() {
    for voice in [
        "vesper", "meridian", "gleam", "stone", "ripple", "halo", "marin", "cedar",
    ] {
        assert_eq!(
            options(voice, "th-TH", 125).check(VoiceProvider::OpenAIRealtime),
            Ok(())
        );
    }
    assert_eq!(
        options("Puck", "th-TH", 100).check(VoiceProvider::GeminiLive),
        Ok(())
    );
}

#[test]
fn choices_a_route_cannot_honor_are_unsupported() {
    for (provider, options) in [
        (VoiceProvider::GeminiLive, options("marin", "en-US", 100)),
        (VoiceProvider::OpenAIRealtime, options("Kore", "en-US", 100)),
        (VoiceProvider::GeminiLive, options("Kore", "en-US", 105)),
        (
            VoiceProvider::OpenAIRealtime,
            options("marin", "xx-YY", 100),
        ),
        (VoiceProvider::OpenAIRealtime, options("marin", "en-US", 70)),
        (
            VoiceProvider::OpenAIRealtime,
            options("marin", "en-US", 135),
        ),
        (
            VoiceProvider::OpenAIRealtime,
            options("marin", "en-US", 102),
        ),
    ] {
        assert_eq!(
            options.check(provider),
            Err(VoiceError::Unsupported),
            "{provider:?} {:?}",
            options.voice
        );
    }
}

#[test]
fn preview_samples_are_fixed_per_persona_and_localized() {
    let direct = preview_sample(Some(VoicePersona::Direct), Some("en-US"));
    let guide = preview_sample(Some(VoicePersona::Guide), Some("en-US"));
    let coach = preview_sample(Some(VoicePersona::Coach), Some("en-US"));
    assert!(direct != guide && guide != coach && direct != coach);
    assert_eq!(preview_sample(None, None), direct);
    assert_eq!(
        preview_sample(Some(VoicePersona::Guide), None),
        preview_sample(Some(VoicePersona::Guide), Some("en-US"))
    );
    let thai = preview_sample(Some(VoicePersona::Coach), Some("th-TH"));
    assert!(thai.chars().any(|c| ('\u{0E00}'..='\u{0E7F}').contains(&c)));
}

#[test]
fn typescript_voice_catalog_matches_the_rust_routes() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../shared/src/protocol/voice-catalog.json"
    );
    let shared: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let encode = |provider| {
        let route = route(provider);
        json!({
            "model": route.model,
            "defaultVoice": route.default_voice,
            "voices": route.voices.iter().map(|v| json!({"id": v.id, "description": v.description})).collect::<Vec<_>>(),
            "locales": route.locales,
            "speed": route.speed,
        })
    };
    assert_eq!(
        shared,
        json!({
            "geminiLive": encode(VoiceProvider::GeminiLive),
            "openAiRealtime": encode(VoiceProvider::OpenAIRealtime),
        })
    );
}

#[test]
fn live_summary_needs_both_fields_and_excludes_preview() {
    let generation = "10000000-0000-4000-8000-000000000001";
    let live = VoiceOptions {
        live_generation: Some(generation.into()),
        live_intent: Some(3),
        profile: Some("Voice key".into()),
        ..Default::default()
    };
    assert_eq!(live.check(VoiceProvider::OpenAIRealtime), Ok(()));
    assert!(live.live());
    for broken in [
        VoiceOptions {
            live_generation: Some(generation.into()),
            ..Default::default()
        },
        VoiceOptions {
            live_intent: Some(3),
            ..Default::default()
        },
        VoiceOptions {
            preview: true,
            ..live.clone()
        },
        VoiceOptions {
            live_intent: Some(0),
            ..live.clone()
        },
    ] {
        assert_eq!(
            broken.check(VoiceProvider::OpenAIRealtime),
            Err(VoiceError::Invalid)
        );
    }
    assert!(!VoiceOptions::default().live());
}

#[test]
fn a_route_check_is_plain_chat_only() {
    let generation = "10000000-0000-4000-8000-000000000001";
    let check = VoiceOptions {
        check: true,
        profile: Some("Voice key".into()),
        ..Default::default()
    };
    assert_eq!(check.check(VoiceProvider::GeminiLive), Ok(()));
    for broken in [
        VoiceOptions {
            preview: true,
            ..check.clone()
        },
        VoiceOptions {
            live_generation: Some(generation.into()),
            live_intent: Some(3),
            ..check.clone()
        },
    ] {
        assert_eq!(
            broken.check(VoiceProvider::GeminiLive),
            Err(VoiceError::Invalid)
        );
    }
}
