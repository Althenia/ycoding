use std::time::Duration;
use ycoding_core::{
    resources::memory::Scope,
    session::prediction::{self, Input},
};
use ycoding_schema::JsonValue;

#[path = "session_support/generation.rs"]
mod support;
use support::{Fixture, Memory, Options, Reply, drain, field, predictions, text};

const SUGGESTION: &str = "Run the focused tests";

async fn within<T>(future: impl std::future::Future<Output = T>) -> T {
    ycoding_core::exec::timeout(Duration::from_secs(30), future)
        .await
        .expect("operation did not finish within 30 seconds")
}

async fn ready(options: Options) -> Fixture {
    let fixture = Fixture::new(options).await;
    fixture.provider.reply(Reply::Text(SUGGESTION.into()));
    fixture
}

fn plain() -> Input {
    Input::default()
}

#[compio::test]
async fn auto_mode_generates_caches_deduplicates_and_clears_on_invalidation() {
    within(async {
        let f = ready(Options::default()).await;
        let service = f.prediction();
        let observer = f.observe();
        f.publish(
            "session.execution.succeeded.1",
            r#"{"sessionID":"ses_one"}"#,
        )
        .await;
        let mut received = Vec::new();
        for _ in 0..100 {
            received.extend(predictions(&drain(&observer)));
            if !received.is_empty() {
                break;
            }
            ycoding_core::exec::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(received.len(), 1);
        assert_eq!(text(&field(&received[0], "sessionID")), "ses_one");
        assert_eq!(
            text(&field(&received[0], "sourceMessageID")),
            "msg_assistant"
        );
        assert_eq!(text(&field(&received[0], "text")), SUGGESTION);
        let cached = service.current(&f.id).expect("cached prediction");
        assert_eq!(
            cached.source_message_id.as_lossless().as_str(),
            Some("msg_assistant")
        );
        assert_eq!(cached.text.as_str(), Some(SUGGESTION));

        f.publish(
            "session.execution.succeeded.1",
            r#"{"sessionID":"ses_one"}"#,
        )
        .await;
        ycoding_core::exec::sleep(Duration::from_millis(120)).await;
        assert_eq!(f.provider.seen().len(), 1);

        f.admit("Start the next task").await;
        let mut cleared = Vec::new();
        for _ in 0..100 {
            cleared.extend(predictions(&drain(&observer)));
            if !cleared.is_empty() {
                break;
            }
            ycoding_core::exec::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(cleared.len(), 1);
        assert_eq!(text(&field(&cleared[0], "sessionID")), "ses_one");
        assert_eq!(
            text(&field(&cleared[0], "sourceMessageID")),
            "msg_assistant"
        );
        assert_eq!(text(&field(&cleared[0], "text")), "");
        assert!(service.current(&f.id).is_none());
        service.shutdown();
    })
    .await;
}

#[compio::test]
async fn manual_and_off_modes_control_auto_and_manual_prediction() {
    within(async {
        let f = ready(Options::default()).await;
        let manual = prediction::Service::with_mode(
            f.dependencies.clone(),
            f.autonomy.clone(),
            ycoding_core::tools::policy::helper::PredictionMode::Manual,
        );
        let observer = f.observe();
        f.publish(
            "session.execution.succeeded.1",
            r#"{"sessionID":"ses_one"}"#,
        )
        .await;
        ycoding_core::exec::sleep(Duration::from_millis(150)).await;
        assert!(f.provider.seen().is_empty());
        assert!(predictions(&drain(&observer)).is_empty());

        assert_eq!(
            manual.request(&f.id, plain()).await.as_deref(),
            Some(SUGGESTION)
        );
        assert!(manual.current(&f.id).is_some());
        assert_eq!(predictions(&drain(&observer)).len(), 1);

        f.publish(
            "session.model.selected.1",
            r#"{"sessionID":"ses_one","model":{"providerID":"openai","id":"other"}}"#,
        )
        .await;
        let mut cleared = Vec::new();
        for _ in 0..100 {
            cleared.extend(predictions(&drain(&observer)));
            if !cleared.is_empty() {
                break;
            }
            ycoding_core::exec::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(cleared.len(), 1);
        assert_eq!(text(&field(&cleared[0], "text")), "");
        assert!(manual.current(&f.id).is_none());
        manual.shutdown();

        let off = prediction::Service::with_mode(
            f.dependencies.clone(),
            f.autonomy.clone(),
            ycoding_core::tools::policy::helper::PredictionMode::Off,
        );
        assert_eq!(off.request(&f.id, plain()).await, None);
        assert_eq!(f.provider.seen().len(), 1);
        off.shutdown();
    })
    .await;
}

#[compio::test]
async fn request_returns_the_suggestion_publishes_it_and_includes_a_trimmed_bounded_hint_only_when_set()
 {
    within(async {
        let f = ready(Options::default()).await;
        let service = f.prediction();
        let observer = f.observe();
        let hinted = service
            .request(
                &f.id,
                Input {
                    memory: vec![],
                    hint: Some("  cover the regression tests  ".into()),
                },
            )
            .await;
        assert_eq!(hinted.as_deref(), Some(SUGGESTION));
        let published = predictions(&drain(&observer));
        assert_eq!(published.len(), 1);
        assert_eq!(text(&field(&published[0], "sessionID")), "ses_one");
        assert_eq!(
            text(&field(&published[0], "sourceMessageID")),
            "msg_assistant"
        );
        assert_eq!(text(&field(&published[0], "text")), SUGGESTION);
        let message = f.helper_message(0);
        assert_eq!(text(&field(&message, "user")), "Fix the failing build");
        assert_eq!(text(&field(&message, "assistant")), "The build is fixed.");
        assert_eq!(field(&message, "memory"), JsonValue::Array(vec![]));
        assert_eq!(text(&field(&message, "hint")), "cover the regression tests");
        assert!(
            f.helper_system(0)
                .contains(ycoding_core::resources::agent::prompts::PREDICTION.trim())
        );

        let blank = service
            .request(
                &f.id,
                Input {
                    memory: vec![],
                    hint: Some("   ".into()),
                },
            )
            .await;
        assert_eq!(blank.as_deref(), Some(SUGGESTION));
        assert_eq!(field(&f.helper_message(1), "hint"), JsonValue::Null);

        assert!(service.request(&f.id, plain()).await.is_some());
        assert_eq!(field(&f.helper_message(2), "hint"), JsonValue::Null);

        let bounded = service
            .request(
                &f.id,
                Input {
                    memory: vec![],
                    hint: Some(format!(" {} ", "h".repeat(2500))),
                },
            )
            .await;
        assert!(bounded.is_some());
        assert_eq!(text(&field(&f.helper_message(3), "hint")), "h".repeat(2000));
        assert_eq!(predictions(&drain(&observer)).len(), 3);
    })
    .await;
}

#[compio::test]
async fn one_idle_settled_root_reply_produces_a_bounded_helper_request_and_prediction_ledger_usage()
{
    within(async {
        let f = ready(Options::default()).await;
        let result = f.prediction().request(&f.id, plain()).await;
        assert_eq!(result.as_deref(), Some(SUGGESTION));
        assert_eq!(f.provider.seen().len(), 1);
        let JsonValue::Object(body) = &f.provider.seen()[0] else {
            panic!("request body is an object")
        };
        assert!(
            body.get(&"tools".into())
                .is_none_or(|tools| tools == &JsonValue::Array(vec![]))
        );
        let ledger = f.ledger();
        assert_eq!(ledger.len(), 1);
        assert_eq!(ledger[0].0, "prediction");
        assert_eq!(field(&ledger[0].1, "input"), JsonValue::Number(10.0));
        assert_eq!(field(&ledger[0].1, "output"), JsonValue::Number(5.0));
        let messages = f.sessions_context();
        assert_eq!(messages, ["user", "assistant"]);
    })
    .await;
}

#[compio::test]
async fn memory_is_searched_only_for_selected_scopes_and_ask_counts_as_consent() {
    within(async {
        let f = ready(Options::default()).await;
        let service = f.prediction();
        assert!(
            service
                .request(
                    &f.id,
                    Input {
                        memory: vec![Scope::Repository],
                        hint: None
                    }
                )
                .await
                .is_some()
        );
        let memory = field(&f.helper_message(0), "memory");
        let JsonValue::Array(snippets) = &memory else {
            panic!("memory is an array")
        };
        assert_eq!(snippets.len(), 3);
        assert!(
            snippets
                .iter()
                .all(|snippet| text(&field(snippet, "scope")) == "repository")
        );

        *f.access.lock().unwrap() = "ask";
        assert!(
            service
                .request(
                    &f.id,
                    Input {
                        memory: vec![Scope::Knowledge],
                        hint: None
                    }
                )
                .await
                .is_some()
        );
        let JsonValue::Array(snippets) = field(&f.helper_message(1), "memory") else {
            panic!("memory is an array")
        };
        assert_eq!(snippets.len(), 3);
        assert!(
            snippets
                .iter()
                .all(|snippet| text(&field(snippet, "scope")) == "knowledge")
        );
        assert_eq!(text(&field(&snippets[0], "title")), "Test rule 0");
        assert!(
            snippets
                .iter()
                .all(|snippet| text(&field(snippet, "snippet")).encode_utf16().count() <= 600)
        );
        let sent = ycoding_schema::stringify_json(&f.helper_message(1));
        assert!(!sent.contains("Test rule 3") && !sent.contains(&"x".repeat(601)));
        assert!(!sent.contains("digest"));
        assert!(
            f.acting
                .lock()
                .unwrap()
                .iter()
                .all(|agent| agent.as_deref() == Some("build"))
        );

        *f.access.lock().unwrap() = "deny";
        assert!(
            service
                .request(
                    &f.id,
                    Input {
                        memory: vec![Scope::Repository, Scope::Knowledge],
                        hint: None
                    }
                )
                .await
                .is_some()
        );
        assert_eq!(
            field(&f.helper_message(2), "memory"),
            JsonValue::Array(vec![])
        );

        *f.access.lock().unwrap() = "allow";
        assert!(service.request(&f.id, plain()).await.is_some());
        assert_eq!(
            field(&f.helper_message(3), "memory"),
            JsonValue::Array(vec![])
        );
    })
    .await;
}

#[compio::test]
async fn ineligible_sessions_return_unavailable_without_a_request_search_or_event() {
    within(async {
        for options in [
            Options {
                running: true,
                ..Options::default()
            },
            Options {
                pending: true,
                ..Options::default()
            },
            Options {
                compaction_pending: true,
                ..Options::default()
            },
            Options {
                child: true,
                ..Options::default()
            },
            Options {
                no_reply: true,
                ..Options::default()
            },
            Options {
                goal: true,
                ..Options::default()
            },
        ] {
            let pending = options.pending;
            let f = ready(options).await;
            if pending {
                f.admit("Already next").await;
            }
            let observer = f.observe();
            let result = f
                .prediction()
                .request(
                    &f.id,
                    Input {
                        memory: vec![Scope::Repository, Scope::Knowledge],
                        hint: None,
                    },
                )
                .await;
            assert_eq!(result, None);
            assert!(f.provider.seen().is_empty());
            assert!(predictions(&drain(&observer)).is_empty());
        }
    })
    .await;
}

#[compio::test]
async fn rejected_helper_output_returns_unavailable_without_an_event_but_keeps_the_ledger_row() {
    within(async {
        let f = Fixture::new(Options::default()).await;
        f.provider
            .reply(Reply::Text("Suggestion: Run the tests".into()));
        let observer = f.observe();
        assert_eq!(f.prediction().request(&f.id, plain()).await, None);
        assert_eq!(f.provider.seen().len(), 1);
        assert!(predictions(&drain(&observer)).is_empty());
        assert_eq!(f.ledger()[0].0, "prediction");
    })
    .await;
}

#[compio::test]
async fn a_second_request_cancels_the_first_and_the_first_returns_unavailable() {
    within(async {
        let f = ready(Options::default()).await;
        let gate = f.provider.hold();
        let service = f.prediction();
        let observer = f.observe();
        let first = ycoding_core::exec::spawn({
            let (service, id) = (service.clone(), f.id.clone());
            async move { service.request(&id, Input::default()).await }
        });
        f.provider.started().await;
        let second = ycoding_core::exec::spawn({
            let (service, id) = (service.clone(), f.id.clone());
            async move { service.request(&id, Input::default()).await }
        });
        assert_eq!(first.await.unwrap(), None);
        assert!(predictions(&drain(&observer)).is_empty());
        f.provider.started().await;
        gate.wake();
        assert_eq!(second.await.unwrap().as_deref(), Some(SUGGESTION));
        assert_eq!(f.ledger().len(), 2);
        assert_eq!(predictions(&drain(&observer)).len(), 1);
        assert_eq!(f.provider.seen().len(), 2);
        f.provider.closed(1).await;
    })
    .await;
}

#[compio::test]
async fn input_admission_execution_start_agent_and_model_selection_interrupt_a_held_helper() {
    within(async {
        for (kind, data) in [
            ("input", ""),
            ("session.execution.started.1", r#"{"sessionID":"ses_one"}"#),
            (
                "session.agent.selected.1",
                r#"{"sessionID":"ses_one","agent":"review"}"#,
            ),
            (
                "session.model.selected.1",
                r#"{"sessionID":"ses_one","model":{"providerID":"openai","id":"other"}}"#,
            ),
        ] {
            let f = ready(Options::default()).await;
            f.provider.hold();
            let observer = f.observe();
            let running = ycoding_core::exec::spawn({
                let (service, id) = (f.prediction(), f.id.clone());
                async move { service.request(&id, Input::default()).await }
            });
            f.provider.started().await;
            if kind == "input" {
                f.admit("New instruction").await;
            } else {
                f.publish(kind, data).await;
            }
            assert_eq!(running.await.unwrap(), None, "{kind}");
            assert!(predictions(&drain(&observer)).is_empty(), "{kind}");
            assert_eq!(f.provider.seen().len(), 1, "{kind}");
            f.provider.closed(1).await;
            assert_eq!(f.ledger().len(), 1, "{kind}");
        }
    })
    .await;
}

#[compio::test]
async fn a_rejected_request_or_non_stop_finish_never_publishes_an_otherwise_valid_suggestion() {
    within(async {
        let f = Fixture::new(Options::default()).await;
        let observer = f.observe();
        f.provider.reply(Reply::Rejected);
        assert_eq!(f.prediction().request(&f.id, plain()).await, None);
        f.provider.reply(Reply::Finish(SUGGESTION.into(), "length"));
        assert_eq!(f.prediction().request(&f.id, plain()).await, None);
        assert_eq!(f.provider.seen().len(), 2);
        assert!(predictions(&drain(&observer)).is_empty());
    })
    .await;
}

#[compio::test]
async fn a_complete_follow_up_above_the_old_output_cap_is_published_without_transcript_insertion() {
    within(async {
        let f = Fixture::new(Options::default()).await;
        let output = "Please review the implementation and run the focused regression tests, then summarize the results, explain any remaining risks, and identify whether the current changes preserve the selected model, provider profile, permissions, and composer draft behavior.";
        assert_eq!(output.split_whitespace().count(), 35);
        f.provider.reply(Reply::Text(output.into()));
        assert_eq!(f.prediction().request(&f.id, plain()).await.as_deref(), Some(output));
        assert!(f.helper_system(0).contains("2–40 words and at most 400 characters"));
        assert_eq!(f.sessions_context(), ["user", "assistant"]);
    })
    .await;
}

#[compio::test]
async fn recent_text_is_truncated_to_the_documented_bounds() {
    within(async {
        let f = ready(Options {
            user: Some("U".repeat(2500)),
            assistant: Some("A".repeat(4500)),
            ..Options::default()
        })
        .await;
        f.prediction().request(&f.id, plain()).await;
        let message = f.helper_message(0);
        assert_eq!(text(&field(&message, "user")), "U".repeat(2000));
        assert_eq!(text(&field(&message, "assistant")), "A".repeat(4000));
    })
    .await;
}

#[compio::test]
async fn unavailable_memory_degrades_to_a_conversation_only_helper() {
    within(async {
        let f = ready(Options {
            memory: Memory::Unavailable,
            ..Options::default()
        })
        .await;
        let observer = f.observe();
        let result = f
            .prediction()
            .request(
                &f.id,
                Input {
                    memory: vec![Scope::Repository, Scope::Knowledge],
                    hint: None,
                },
            )
            .await;
        assert_eq!(result.as_deref(), Some(SUGGESTION));
        assert_eq!(
            field(&f.helper_message(0), "memory"),
            JsonValue::Array(vec![])
        );
        assert_eq!(predictions(&drain(&observer)).len(), 1);
    })
    .await;
}

#[compio::test]
async fn outside_git_prediction_searches_shared_knowledge_only() {
    within(async {
        let f = ready(Options {
            memory: Memory::OutsideGit,
            ..Options::default()
        })
        .await;
        let result = f
            .prediction()
            .request(
                &f.id,
                Input {
                    memory: vec![Scope::Repository, Scope::Knowledge],
                    hint: None,
                },
            )
            .await;
        assert!(result.is_some());
        let JsonValue::Array(snippets) = field(&f.helper_message(0), "memory") else {
            panic!("memory is an array")
        };
        assert_eq!(snippets.len(), 3);
        assert!(
            snippets
                .iter()
                .all(|snippet| text(&field(snippet, "scope")) == "knowledge")
        );
    })
    .await;
}

#[test]
fn helper_output_filter_accepts_only_single_line_suggestions_in_bounds() {
    let previous = "Fix the failing build";
    let long_words = format!("{}b", "a ".repeat(39));
    let long_words_over = format!("{}b", "a ".repeat(40));
    let edge = format!("{} yz", "x".repeat(397));
    let over = format!("{} yz", "x".repeat(398));
    for (value, accepted) in [
        ("Run the tests", true),
        (long_words.as_str(), true),
        ("Thanks", false),
        (long_words_over.as_str(), false),
        ("", false),
        ("No suggestion", false),
        ("nothing", false),
        ("Nothing else to suggest", false),
        ("Suggestion: Run the tests", false),
        ("\"Run the tests\"", false),
        ("Error: request failed", false),
        ("I cannot predict the next message", false),
        ("Run tests\nThen report", false),
        ("Fix the failing build", false),
        ("An error occurred", false),
        ("User might ask to run tests", false),
        ("Suggested prompt: Run tests", false),
        ("No useful suggestion", false),
        ("Run \u{1b}[31mthe tests", false),
        (edge.as_str(), true),
        (over.as_str(), false),
        ("Run \u{200e}the tests", false),
        ("Run \u{200f}the tests", false),
        ("Run \u{61c}the tests", false),
        ("Run the\u{2028}tests", false),
        ("Run the\u{2029}tests", false),
        (
            "計算した平均を棒グラフで可視化する方法を教えてください。",
            true,
        ),
        ("如何用柱状图可视化每列的平均值？", true),
        ("ありがとう", false),
        ("Run 🦀", false),
        ("Run...tests", true),
        ("-- ...", false),
        ("Run 🦀 tests", true),
    ] {
        assert_eq!(
            prediction::accept(value, previous).is_some(),
            accepted,
            "{value:?}"
        );
    }
}

#[compio::test]
async fn an_unresolvable_helper_model_answers_unavailable_before_any_memory_access() {
    within(async {
        let f = ready(Options {
            unresolvable_model: true,
            ..Options::default()
        })
        .await;
        let observer = f.observe();
        let result = f
            .prediction()
            .request(
                &f.id,
                Input {
                    memory: vec![Scope::Repository, Scope::Knowledge],
                    hint: None,
                },
            )
            .await;
        assert_eq!(result, None);
        assert!(f.acting.lock().unwrap().is_empty());
        assert!(f.provider.seen().is_empty());
        assert!(predictions(&drain(&observer)).is_empty());
    })
    .await;
}

#[compio::test]
async fn watcher_filters_unrelated_traffic_and_recovers_from_a_gap_without_repeating_inference() {
    use ycoding_core::event_feed::{Data, Feed};
    use ycoding_schema::{installation_event, session_status_event};
    let f = ready(Options::default()).await;
    let mut dependencies = f.dependencies.clone();
    let feed = Feed::attach_with(&f.store.client(), 1, 1);
    dependencies.feed = feed.clone();
    let service = prediction::Service::new(dependencies, f.autonomy.clone());
    let unrelated = Data::InstallationUpdated(Box::new(installation_event::VersionData {
        version: "test".into(),
    }));
    for _ in 0..8 {
        feed.emit(unrelated.clone(), None).unwrap();
    }
    assert_eq!(
        feed.subscribers(),
        1,
        "unrelated events saturated the watcher"
    );
    assert!(within(service.request(&f.id, plain())).await.is_some());
    let busy = Data::SessionStatus(Box::new(session_status_event::StatusData {
        session_id: f.id.clone(),
        status: session_status_event::Info::Busy,
    }));
    for _ in 0..2 {
        feed.emit(busy.clone(), None).unwrap();
    }
    assert_eq!(feed.subscribers(), 0);
    within(async {
        while feed.subscribers() != 1 || service.current(&f.id).is_some() {
            ycoding_core::exec::yield_now().await;
        }
    })
    .await;
    assert_eq!(f.provider.seen().len(), 1);
    service.shutdown();
}
