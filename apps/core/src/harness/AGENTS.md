# Harness guide

The Harness² engine: it prepares one immutable guidance revision per run, publishes adopted edits, and records experiences. It must never become a path that grants tool access, edits permissions or configuration, or activates a script or plugin.

## Owns

- The task-level loop (baseline, propose, probe, compose, adopt) and the reflection step, in `engine.rs`.
- The content-addressed revision store and its authorization ceiling.
- Operator approval records and, on Linux, canonical-resource transactions.
- Experience storage on top of the OKF memory service.

Not here: the Session hooks that call the engine (`apps/core/src/session/runner/harness_hooks.rs`), its configuration decoder (`apps/core/src/session/harness_config.rs`), the helper-model proposer and probe (`apps/core/src/session/harness_proposer.rs`, `harness_probe.rs`), the durable event mapping (`apps/core/src/session/harness_events.rs`), and the operator commands (`apps/runtime/src/launch.rs`, `apps/runtime/src/bin/ycoding-runtime.rs`).

## Layout

| Path | Responsibility |
| --- | --- |
| `engine.rs` | `Engine`: `prepare`, `reflect`, `rollback`, screening, judging, budgets |
| `service.rs` | The `Controller`, `Proposer`, `Prober`, `Versions`, `Experiences`, `Events` traits and `Error` |
| `component.rs`, `version.rs` | The eight `Component`s, `Mode`, `Stage`; `Harness`, `Edit`, `Ceiling`, `Version` |
| `rules.rs` | Canonical form, version identity, `authorize` and `admit` |
| `store.rs` | `FileVersions`: one JSON file per version, the `current` pointer, the publish lock |
| `memory.rs`, `experience.rs` | `MemoryExperiences` over the memory service; the `Experience` shape |
| `evidence.rs` | Observation references built from settled tool calls and Goal status |
| `probe.rs`, `comparison.rs` | Evaluation types; repository-local paired measurements, read expiry and managed retention |
| `approvals.rs` | Reader for `<state>/harness/approvals.json` |
| `resources.rs` | Linux-only canonical-resource transactions (`#[cfg(target_os = "linux")]`) |
| `settings.rs`, `event.rs` | `Settings` defaults; `Event` and `Detail` |

## Rules

- A revision is guidance text. `harness_hooks::apply` only appends system parts. Never read a harness item to decide permission, guardrail, tool exposure or configuration, and never execute a `scripts` or `plugins` item.
- Version identity is `hv_` plus 32 hex characters over the parent id and the canonical harness (`rules::identify`). Changing the canonical form or the hash input changes every id; the store rejects a stored version that does not reproduce its id.
- Publishing is a compare-and-swap against the head read at the start of the run (`FileVersions::advance`). A conflict leaves the run on its starting harness; never overwrite `current` directly.
- `rules::authorize` is the only edit gate. A guardrail item can be added but never replaced or removed, every edit needs a rationale, and sized limits come from the `Ceiling`. Keep `screen` and `judge` in `engine.rs` calling it.
- Evidence comes from the runtime, not the model. `settled_citations` requires a matching settled fact; observation, Session or Step identity alone leaves an experience `Basis::Assumed` with confidence capped at 0.5.
- The approvals file is read-only here. Nothing in this folder writes it. `resources.rs` and `approvals.rs` must keep the ownership and mode checks (`operator_owned`).
- A native probe stays a dry run: the helper agent has every permission denied, no tool executes, and an advisory verdict never publishes a revision. Fixture publication uses an independently checked matched outcome in an isolated store.
- Comparison retention covers only owned native receipts under the managed repository tree. It must not require Session identifiers to purge old analytics or treat operator reports, repository knowledge or guidance revisions as disposable.
- Dependencies: `crate::resources` (memory service, config roots) and `crate::platform`. No dependency on `crate::session`; the session layer implements the traits in `service.rs`.
- Experiences are OKF concepts written through `resources::memory`; they follow its write rules ([memory guide](../resources/memory/AGENTS.md)).

## Changing it

1. Put engine and rule changes in the file that owns them (table above). Add a trait method in `service.rs` only when a session-side implementation needs it, and update `apps/core/src/session/harness_*.rs` in the same change.
2. Write the regression test first in `apps/core/tests/harness_engine.rs` (engine, rules, ceiling, experiences), `harness_store.rs` (versions and publishing), `harness_lifecycle.rs` or `harness_loop.rs` (runner integration). Hook and configuration behavior belongs in `session_harness_hooks.rs`, `session_harness_config.rs` and `session_harness_probe.rs`.
3. A new durable event or field is a public-contract change: update `apps/schema`, `specs/session.md`, and the checked-in TypeScript bindings in the same change.
4. Update [`docs/harness.md`](../../../../docs/harness.md) (flow, [authorization](../../../../docs/harness.md#authorization), [configuration](../../../../docs/harness.md#configuration), [events](../../../../docs/harness.md#events)) and, for operator commands, [`docs/configuration.md`](../../../../docs/configuration.md).

## Checks

- `cargo test --locked -p ycoding-core --test harness_engine --test harness_store --test harness_lifecycle --test harness_loop --test session_harness_hooks --test session_harness_config --test session_harness_probe`
- `cargo test --locked -p ycoding-core --lib harness::` for the unit tests in `approvals.rs` and `resources.rs`.
- `cargo fmt --all -- --check` and `cargo clippy --locked -p ycoding-core --all-targets -- -D warnings`.
- A new file under `apps/core/tests/` is picked up automatically (`ycoding-core` has no `autotests = false`); keep support code in a subdirectory such as `harness_loop_support/`. Run `python3 script/rust-workspace-check.py` when dependencies or test layout change.
