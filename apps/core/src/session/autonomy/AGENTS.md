# Autonomy guide

`autonomy` holds one Session's decision modes, its Goal and defer state, and the continuation that follows a settled drain. It must never turn a mode, a Goal or a model judgment into permission, guardrail or review authority. The rules are in [Autonomy](../../../../../docs/runtime.md#autonomy) and the [root authority invariants](../../../../../AGENTS.md#authority).

## Owns

- Category modes (`manual`, `approve_for_me`, `auto`) for `permissions`, `guardrails` and `answers`, root-family `execution` mode (`sandboxed` default or `full_access`), inheritance (`auto` > `approve_for_me` > `manual` for permissions and answers; root choice for guardrails) and saved defaults (`autonomy.defaults`).
- Goal state, the no-progress budget (default 3, minimum 1), phases `waiting`, `rework` and `stalled`, bounded `GoalSupervision` state (`InterventionKind`, focus, directive excerpt, condition digest, repeat count, suppression hold), and failure and recovery records.
- Defer, Goal continuation, and the required checks extracted from a Goal objective (`verification.rs`).

It does not own permission or guardrail decisions (`../../tools/policy`, `../../process`), the Goal helper call (`../goal.rs`), the decision loop for routine requests (`../goal_decisions.rs`, `../goal_decisions/`) or the review box (`../review.rs`, `../review_fold.rs`).

## Layout

| Path | Responsibility |
| --- | --- |
| `state.rs` | `State`, `Goal`, `GoalStatus`, `DecisionMode`, `ExecutionMode`, effective-mode helpers (`can_auto_permission`, `can_auto_guardrail`, `can_auto_answer`, `can_review_permission`, `can_review_guardrail`, `can_review_answer`). |
| `service.rs` | Durable read and write of autonomy state, revisions, generations, inheritance. |
| `goal_state.rs` | Phases, waits, rework, `GoalSupervision`, `InterventionKind`, failure and recovery records. |
| `continuation.rs` | `continue_goal`, `prepare_continuation`, `prepare_failure`, `continue_after_restart`, `SteerDecision`, progress-aware loop-prevention suppression, the `Steer` trait. |
| `defaults.rs`, `defer.rs`, `verification.rs` | Saved defaults, root-family defer and execution transitions, required-check extraction and the latest-edit verification gate. |

## Rules

- Continuation and owner resume use `review_fold::goal_wait`. Active shells, recovery holds and active children block. With family Defer on, skip ordinary reviews and only those waiting children whose exact question belongs to an open child-question review. Never wake that child as a side effect. Progress-aware loop prevention computes a condition digest from non-goal admissions, autonomy state, mutating tool completions, and normalized distinct read-only/shell tool outcomes: repeating an intervention against unchanged evidence escalates once and then suppresses redundant continuation admissions (`stalled` hold without advancing `iteration` or spending `no_progress`) until non-goal input, new tool evidence, or state changes; an explicit `wait` decision enters the same hold directly. At managed startup, `continue_after_restart` admits one `Goal · restart` continuation for an interrupted or input-holding active-Goal root, keyed on the interruption or input, without advancing the iteration or no-progress count ([goal restart continuation](../../../../../docs/runtime.md#goal-restart-continuation)).
- Goal state records `accepted` (epoch ms) on every committed set or resume; other updates keep it.
- Goal completion is rejected while a family review is open, an owner failure is unresolved, a rework unit is open, a required check is unmet, or the latest completed edit, write or patch in the owner family has no later passing `shell` run.
- Every Session may set, update, stop and clear its own Goal with the `goal` tool. Fence on the revision before authorization and refuse while a `/goal` request is in flight. Goals it sets or resumes carry `setBy: "session"` and settle nothing in a Manual category; rewriting a user goal keeps `userText`. Do not synthesize or wake; admit only the `Goal · <change>` notice for a replaced or cleared objective. `session.task.updated` publication stops the Goal of a task that reached a terminal state.
- Guardrails Auto approves guardrail `ask` reviews regardless of defer.
- Execution mode is stored on the root Session (`sandboxed` by default) and inherited by all family Sessions.
- Defaults come from global configuration only (`manual`, `approve_for_me` or `auto`).
- Project enrollment copies only the Master's permissions, guardrails and answers; attachment preserves them. New roots default to Sandboxed. No join copies execution, Goal or defer. Explicit Project execution writes publish family state without triggering decision reconciliation or Goal work ([Local coordination](../../../../../docs/runtime.md#local-coordination)).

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
