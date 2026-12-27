# Decision guide

The helper-model judgment service behind the `decision` tool: it sends a bounded JSON state and named questions to the hidden `decision` agent and returns validated typed answers. It must never grant authority. A judgment is advisory evidence; permissions, guardrails, answers and goals decide what to do with it, and a denied or ceilinged action stays denied.

## Owns

- `Service::evaluate` and `Service::evaluate_with_tools`: model selection, strict-schema attempts with repair and recovery, bounded read-only workspace inspection tools (`inspect_read`, `inspect_list`, `inspect_search`) for the `Approve for me` reviewer path, timeouts, cancellation, de-duplicated in-flight calls and usage attribution.
- `judgment.rs`: the request and result types (predicate, choice, graded choice, score, text), byte and text limits, validation of model output.
- `toon.rs`: the TOON encoding of validated results.
- Advisory calls use `decision`. Answers Auto uses the hidden, tool-less `auto` agent with `agents.auto.model` when set, otherwise the Session's selected model.

Not here: the tool wrapper and its permission (`apps/core/src/tools/builtin/decision.rs`), the Manual and Auto policy (`apps/core/src/tools/policy`, `apps/core/src/process/guardrails`, `apps/core/src/session/autonomy`), and agent prompts (`../agent/agents/*.md`).

## Layout

| Path | Responsibility |
| --- | --- |
| `mod.rs` | `Service`, `Invocation`, `EvalOptions`, `EvalResult`, `Error`, `Budget`, attempt chain with correction and backoff, `system2_candidate`, timeouts, runtime-wide `Limits`, per-service `Flights` and settled-result cache |
| `judgment.rs` | `Kind` (`Predicate`, `Choice`, `Grade`, `MultiSelect`, `Score`, `NumericScore`, `Ranking`, `Text`), request decoding, `BYTE_LIMIT` and `TEXT_LIMIT`, JSON Schema generation, strict validation |
| `engine.rs` | Typed `DecisionEngine` API, Stage 0 deterministic bypass, Stage 1/2 escalation with `escalation_failure`, `DECISION_DEPTH` recursion guard, read-only workspace sidecar, structured `tracing` telemetry |
| `inspect_tools.rs` | Workspace-jailed read-only inspection tools (`inspect_read`, `inspect_list`, `inspect_search`) for `evaluate_with_tools` |
| `operations.rs` | The ten typed operations (`classify`, `predict`, `select`, `rank`, `score`, `verify`, `compare`, `diagnose`, `recommend`, `critic`): each names its rule and builds one shared question kind |
| `workflows.rs` | Typed adapters that rank recalled memories, Harness² lessons and equal tool search results; each keeps the usual order on failure, doubt or a control Session. `classify_failure` names the cause of repeated failed commands `classify_request`, `lacks_evidence` and `next_for_stalled_goal` pick one listed answer that selects a fixed instruction; `rank_history` orders optional summary input; `watch_child_model` is recorded only and never changes the child. |
| `feedback.rs` | Bounded record of decisions and of both ranking groups, trial/on/off policy, report for `harness status` |
| `toon.rs` | `encode` and `decode` for the TOON result form |

## Rules

- Judgments never count as approval, a user answer or proof of completion ([root guide](../../../../../AGENTS.md#invariants)). Nothing in this folder may call a permission, guardrail or question reply API.
- `feedback.rs` changes only the order of already permitted items. Count an outcome only from an observed later need, never from silence, and store names and Session IDs only as salted digests ([runtime](../../../../../docs/runtime.md#decision-feedback)).
- Output is untrusted. It is accepted only if it validates against the request's schema; a refusal, truncation, invalid or unsupported output is a typed `Error`, never a guessed answer. Confidence and abstention rules for option answers are in the [decisions spec](../../../../../specs/decisions.md#decision-agent-inputs).
- Strict structured output requires both `STRICT_ROUTES` membership and protocol support for `json`. Unsupported routes fail before dispatch; a repair attempt is not a format fallback. Keep attempt counts and timeouts (`MAX_ATTEMPTS`, `ATTEMPT_TIMEOUT`, `TOTAL_TIMEOUT`) in `mod.rs`, and make every wait cancellable through `Invocation::cancellation`. One `Budget` (deadline, physical calls and reported usage) covers a whole decision; pass it on to every stage and never start a second one. Missing cache fields stay absent and incomplete totals cannot stand for complete usage. A correction is appended, marked `volatile`, and names path, code and expected shape only, never the rejected output.
- The hidden evaluator agents have every tool denied, and their model comes from `agents.decision.model`, then `efficiency.helper_models.decision`, then the owner Session or default model ([configuration § Decisions](../../../../../docs/configuration.md#decisions)). Never route an evaluator through a tool-enabled agent.
- Send only the evidence the caller supplies. The [decisions spec](../../../../../specs/decisions.md#decision-agent-inputs) requires redacting known credentials from choice values before dispatch and mapping validated results back; keep that when changing request building.
- Dependencies: `crate::coordination::decision_context`, `crate::session::{store, prompt_cache, usage_attribution}`, `crate::tools::{code_mode::Cancellation, policy::helper}`, `crate::process::guardrails`, `../agent`, `ycoding-ai`. Do not import runner internals beyond the `Clock` trait.

## Changing it

1. Write the failing test first in `apps/core/tests/`: request and validation behavior in `decision_admission.rs` and `decision_agent.rs`; context in `decision_context.rs`; grading in `graded_decision.rs`; category use in `permission_decision_modes.rs`, `guardrail_service_decisions.rs`, `question_assessment.rs`, `form_assessment.rs`, `goal_decisions.rs`, `autonomy_decision_modes.rs`. Shared fakes are in `tests/decision_support/`.
2. Changing the request or result shape of the tool is a contract change: update `specs/decisions.md`, [`docs/configuration.md`](../../../../../docs/configuration.md#decisions) and [`docs/runtime.md`](../../../../../docs/runtime.md#explicit-decision-judgments), and the prompt fixture `tests/fixtures/decision-json-prompt.md` that `builtin_agents.rs` compares.

## Checks

- `cargo test --locked -p ycoding-core --test decision_engine --test decision_engine_workflows --test decision_feedback --test decision_engine_bench --test approve_for_me --test decision_admission --test decision_agent --test decision_context --test graded_decision --test permission_decision_modes --test question_assessment --test form_assessment --test goal_decisions --test builtin_agents`
- `cargo fmt --all -- --check` and `cargo clippy --locked -p ycoding-core --all-targets -- -D warnings`.
