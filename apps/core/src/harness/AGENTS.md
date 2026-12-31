# Harness guide

The Harness² engine: it keeps lessons from failures the runtime saw, offers them to Cue & Recall, and measures whether that helped. It must never become a path that grants tool access, edits permissions or configuration, or activates a script or plugin.

## Owns

- Contrast detection over a run's records (`signal.rs`).
- The lesson store: states, the withheld draw, returned failures, capacity, archive, import and status (`ledger.rs`).
- The reflection step and the `Lessons` implementation that Cue & Recall calls (`engine.rs`).
- Operator approval records and, on Linux, canonical-resource transactions.
- Retention of comparison reports written by earlier versions.

Not here: the Session hook that starts learning (`apps/core/src/session/runner/harness_hooks.rs`), the helper-model reflector (`apps/core/src/session/harness_reflector.rs`), its configuration decoder (`apps/core/src/session/harness_config.rs`), the durable event mapping (`apps/core/src/session/harness_events.rs`), event and matching types (`apps/core/src/resources/recall/event.rs`, owned by Cue & Recall), and the operator commands (`apps/runtime/src/launch.rs`, `apps/runtime/src/bin/ycoding-runtime.rs`).

## Layout

| Path | Responsibility |
| --- | --- |
| `signal.rs` | `detect`: the first contrast in a run's messages, with bounded and redacted excerpts |
| `ledger.rs` | `Ledger`: `record`, `offer`, `delivered`, `import`, `restore`, `status` |
| `restore.rs` | Copies archived lesson files back through held directory handles, without following links or replacing a file |
| `engine.rs` | `Engine`: `learn`, the `Lessons` implementation, the `Reflector` and `Events` traits and `Error` |
| `approvals.rs` | Reader for `<state>/harness/approvals.json` |
| `resources.rs` | Linux-only canonical-resource transactions (`#[cfg(target_os = "linux")]`) |
| `comparison.rs` | Read validation and managed retention of earlier comparison reports |

## Rules

- Require explicit opt-in. Repeating a save or matching a cue cannot promote a candidate or revive a retired lesson. Only previously active lessons qualify for delivery.
- Reflection runs only after an authorized contrast. A clean run may contribute consented check evidence; it makes no reflection request. Keep lifecycle events separate from evidence of delivery or benefit.
- A lesson is text that Cue & Recall may show after a tool result. Never read one to decide permission, guardrail, tool exposure or configuration.
- Error keys come only from `NormalizedError::of` and `Event::from_tool`.
- A reflection request never carries the value of an environment assignment.
- Serialize lesson and evaluation changes under the shared file lock. `Ledger::update` atomically replaces the book; assignment, transport and follow-up use the revision-bound trial ledger. Capacity archives the lowest ranked lesson before saving.
- Nothing deletes a lesson or an earlier lesson file.
- The approvals file is read-only here. `resources.rs` and `approvals.rs` must keep the ownership and mode checks (`operator_owned`).
- Dependencies: `crate::resources`, `crate::process::guardrails` (redaction) and `crate::platform`. No dependency on `crate::session`; the session layer implements the traits in `engine.rs`.

## Changing it

1. Write the regression test first in `apps/core/tests/harness_lessons.rs` (store, detection through a run, reflection) or `harness_lifecycle.rs` (lifecycle events). Configuration behavior belongs in `session_harness_config.rs`, operator commands in `apps/runtime/tests/harness_operator.rs`.
2. A new durable event or field is a public-contract change: update `apps/schema`, `specs/session.md`, and the checked-in TypeScript bindings in the same change.
3. Update [`docs/harness.md`](../../../../docs/harness.md) and, for operator commands, [`docs/configuration.md`](../../../../docs/configuration.md).

## Checks

- `cargo test --locked -p ycoding-core --test harness_lessons --test harness_lifecycle --test session_harness_config`
- `cargo test --locked -p ycoding-core --lib harness::` for the unit tests in `approvals.rs`, `resources.rs`, `restore.rs` and `comparison.rs`.
- `cargo test --locked -p ycoding-runtime --test harness_operator --test daily_workflows`
- `cargo fmt --all -- --check` and `cargo clippy --locked -p ycoding-core --all-targets -- -D warnings`.
