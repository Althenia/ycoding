# Decision guide

The helper-model judgment service behind the `decision` tool and the YOLO evaluators: it sends a bounded JSON state and named questions to a hidden agent and returns validated typed answers. It must never grant authority. A judgment is advisory evidence; permissions, guardrails, answers and goals decide what to do with it, and a denied or ceilinged action stays denied.

## Owns

- `Service::evaluate`: model selection, strict-schema attempts with repair and recovery, timeouts, cancellation, de-duplicated in-flight calls and usage attribution.
- `judgment.rs`: the request and result types (predicate, choice, graded choice, score, text), byte and text limits, validation of model output.
- `toon.rs`: the TOON encoding of validated results.
- `Purpose`: the hidden evaluator agent per category (`yolo-permission`, `yolo-guardrail`, `yolo-answer`); the ordinary `decision` agent handles explicit calls.

Not here: the tool wrapper and its permission (`apps/core/src/tools/builtin/decision.rs`), the YOLO and Auto policy (`apps/core/src/tools/policy`, `apps/core/src/process/guardrails`, `apps/core/src/session/autonomy`), and agent prompts (`../agent/agents/*.md`).

## Layout

| Path | Responsibility |
| --- | --- |
| `mod.rs` | `Service`, `Invocation`, `Purpose`, `Error`, attempt chain, timeouts, `Flights`, settled-result cache |
| `judgment.rs` | `Kind`, request decoding, `BYTE_LIMIT` and `TEXT_LIMIT`, output validation and grading rules |
| `toon.rs` | `encode` and `decode` for the TOON result form |

## Rules

- Judgments never count as approval, a user answer or proof of completion ([root guide](../../../../../AGENTS.md#invariants)). Nothing in this folder may call a permission, guardrail or question reply API.
- Output is untrusted. It is accepted only if it validates against the request's schema; a refusal, truncation, invalid or unsupported output is a typed `Error`, never a guessed answer. Confidence and abstention rules for option answers are in the [decisions spec](../../../../../specs/decisions.md#decision-agent-inputs).
- Strict structured output is requested only on the routes listed in `STRICT_ROUTES`; others rely on the JSON repair attempt. Keep attempt counts and timeouts (`MAX_ATTEMPTS`, `ATTEMPT_TIMEOUT`, `TOTAL_TIMEOUT`) in `mod.rs`, and make every wait cancellable through `Invocation::cancellation`.
- The hidden evaluator agents have every tool denied, and their model comes from `agents.decision.model`, then `efficiency.helper_models.decision`, then the owner Session or default model ([configuration § Decisions](../../../../../docs/configuration.md#decisions)). Never route an evaluator through a tool-enabled agent.
- Send only the evidence the caller supplies. The [decisions spec](../../../../../specs/decisions.md#decision-agent-inputs) requires redacting known credentials from choice values before dispatch and mapping validated results back; keep that when changing request building.
- Dependencies: `crate::coordination::decision_context`, `crate::session::{store, prompt_cache, usage_attribution}`, `crate::tools::{code_mode::Cancellation, policy::helper}`, `crate::process::guardrails`, `../agent`, `ycoding-ai`. Do not import runner internals beyond the `Clock` trait.

## Changing it

1. Write the failing test first in `apps/core/tests/`: request and validation behavior in `decision_admission.rs` and `decision_agent.rs`; context in `decision_context.rs`; grading in `graded_decision.rs`; category use in `permission_decision_modes.rs`, `guardrail_decision.rs`, `guardrail_service_decisions.rs`, `question_assessment.rs`, `form_assessment.rs`, `goal_decisions.rs`, `sleeping_answer_decisions.rs`, `autonomy_decision_modes.rs`. Shared fakes are in `tests/decision_support/`.
2. Changing the request or result shape of the tool is a contract change: update `specs/decisions.md`, [`docs/configuration.md`](../../../../../docs/configuration.md#decisions) and [`docs/runtime.md`](../../../../../docs/runtime.md#explicit-decision-judgments), and the prompt fixtures `tests/fixtures/decision-json-prompt.md` and `yolo-answer-json-prompt.md` that `builtin_agents.rs` compares.

## Checks

- `cargo test --locked -p ycoding-core --test decision_admission --test decision_agent --test decision_context --test graded_decision --test permission_decision_modes --test guardrail_decision --test question_assessment --test form_assessment --test goal_decisions --test builtin_agents`
- `cargo fmt --all -- --check` and `cargo clippy --locked -p ycoding-core --all-targets -- -D warnings`.
