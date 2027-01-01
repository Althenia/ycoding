# Orchestration guide

`orchestration` owns managed child Sessions: launch, ceilings, tasks, notifications, model switches and restart recovery for subagents. It must never add a synchronous result path or let a child gain authority its parent lacks. See [Subagents](../../../../../docs/runtime.md#subagents) and [Managed child-task recovery](../../../../../docs/runtime.md#managed-child-task-recovery).

## Owns

- The task record of each managed child and its projection into store rows.
- Launch preflight: permission for the target agent, route and model checks, reservation against the family cap.
- The permission ceiling a child inherits, parent notifications from a durable outbox, and the question, answer, send, cancel, resume and switch-model operations.

It does not own the `subagent`, `subagent_control` and `subagent_report` tool definitions or the depth check (`../../tools/builtin/subagent*.rs`), Project ownership (`../../coordination`) or the runner that executes a child (`../runner`).

## Layout

| Path | Responsibility |
| --- | --- |
| `service.rs` | `Service`: launch, send, answer, cancel, resume, switch model, question reconsideration. Large; add concerns in siblings. |
| `control.rs` | [Local controls](../../../../../specs/session.md#controlling-a-child-run), selected-run and revision checks, Step-boundary pause and same-run resume. |
| `preflight.rs` | `authorize` (permission), `reserve` (guardrail reservation), route and model validation. |
| `ceiling.rs` | `inherit` (deny-only union) and `effective_denies`. |
| `identity.rs`, `projection.rs` | Deterministic launch and message IDs; applying changes to store rows. |
| `notifier.rs`, `page.rs`, `view.rs` | Notification outbox, indexed task and question reads, task paging and team view rendering. Restart dispatch selects losses by parent before loading outbox rows. |
| `recovery.rs` | Restart and stale-owner task recovery. |

## Rules

- Task states and notification types are defined in `apps/schema/src/session_orchestration.rs`; change them there first.
- Each notification is recorded once per task revision and delivered with a deterministic message ID, so redelivery after a restart adds no duplicate. Every live notification type delivered by the outbox (including `handback` and `progress`) wakes the parent; only restart-loss notifications (`lost` after restart) are admitted without a wake.
- Only the managed service recovers child tasks; other startups mark dead-owner tasks `lost`. A child with uncertain dispatched tools waits for a typed Continue or Stop on its `recovery` review item.
- A `paused` task is active but does not run. Neither ordinary wakes nor startup may advance its run or consume its pending inputs.
- A child that owns Project members settles to `supervising`, not `completed`; ownership rules live in `../../coordination`.
- Change `ceiling.rs` only with `child_permission_inheritance` passing.

## Changing it

1. Reproduce in `tests/session_orchestration.rs` (helpers in `tests/session_orchestration/`), `session_subagent_preflight.rs` or `orchestration_restart_recovery.rs`.
2. A new task field or notification type changes `apps/schema`, `protocol/ycoding/v5` and the TypeScript bindings first, then the projection here.
3. Update the runtime sections above and [Execution ownership](../../../../../docs/architecture.md#execution-ownership).

## Checks

```sh
cargo test --locked -p ycoding-core --test session_orchestration --test session_subagent_preflight --test orchestration_restart_recovery
cargo test --locked -p ycoding-core --test child_permission_inheritance --test session_task_recovery_projection --test review_orchestration
cargo fmt --all -- --check
cargo clippy --locked -p ycoding-core --all-targets -- -D warnings
```
