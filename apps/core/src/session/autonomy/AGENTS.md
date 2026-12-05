# Autonomy guide

`autonomy` holds one Session's decision modes, its Goal and defer state, and the continuation that follows a settled drain. It must never turn a mode, a Goal or a model judgment into permission, guardrail or review authority. The rules are in [Autonomy](../../../../../docs/runtime.md#autonomy) and the [root authority invariants](../../../../../AGENTS.md#authority).

## Owns

- Category modes for `permissions`, `guardrails` and `answers`, their inheritance and the saved defaults (`autonomy.defaults`).
- Goal state, the no-progress budget (default 3, minimum 1), phases `waiting`, `rework` and `stalled`, and failure and recovery records.
- Defer, Goal continuation, and the required checks extracted from a Goal objective (`verification.rs`).

It does not own permission or guardrail decisions (`../../tools/policy`, `../../process`), the Goal helper call (`../goal.rs`), the decision loop for routine requests (`../goal_decisions.rs`, `../goal_decisions/`) or the review box (`../review.rs`, `../review_fold.rs`).

## Layout

| Path | Responsibility |
| --- | --- |
| `state.rs` | `State`, `Goal`, `GoalStatus`, `DecisionMode`, effective-mode helpers (`can_yolo_permission`, `can_auto_guardrail`, ...). |
| `service.rs` | Durable read and write of autonomy state, revisions, generations, inheritance. |
| `goal_state.rs` | Phases, waits, rework, failure and recovery records. |
| `continuation.rs` | `continue_goal`, `prepare_continuation`, `prepare_failure`, the `Steer` trait. |
| `defaults.rs`, `defer.rs`, `verification.rs` | Saved defaults and YOLO acceptance, defer state, required-check extraction. |

## Rules

- Continuation runs when an execution drain settles and waits while a child task, an open family review or an active shell exists. Nothing resumes a Goal at startup.
- The `goal` tool cannot create or replace a Goal; `/goal` and the goal dialog do.
- Guardrails Auto applies only while defer is off.
- A saved YOLO default counts only when `autonomy.defaults.yolo_accepted_at.<category>` records acceptance. Defaults come from global configuration only.
- A Project member takes the Master's modes at join time; Goal and defer state are not copied ([Local coordination](../../../../../docs/runtime.md#local-coordination)).

## Changing it

1. Reproduce in `tests/session_autonomy.rs`, `session_goal.rs` or `autonomy_*.rs` (helpers in `tests/autonomy_support/`).
2. A state field or mode change starts in `apps/schema` and `protocol/ycoding/v5` with the TypeScript bindings, then stored-state decoding here so older records still decode.
3. Update [Session guardrails](../../../../../docs/runtime.md#session-guardrails) and [specs/session-guardrails.md](../../../../../specs/session-guardrails.md) with it.

## Checks

```sh
cargo test --locked -p ycoding-core --test session_autonomy --test session_goal --test autonomy_defaults --test autonomy_decision_modes
cargo test --locked -p ycoding-core --test autonomy_flags --test autonomy_toggle_migration --test goal_runner --test goal_decisions --test session_review
cargo fmt --all -- --check
cargo clippy --locked -p ycoding-core --all-targets -- -D warnings
```
