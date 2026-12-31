# Session guide

`src/session` is the durable Session engine: admission, the run coordinator, projection of events into rows, history, compaction, review items, retention and the runner. It must never run model work for an input that is not durably admitted, and never resume interrupted work on its own, except the single goal continuation the managed service admits at startup for a root Session with an active Goal ([goal restart continuation](../../../../docs/runtime.md#goal-restart-continuation)). The invariants for admission, Steps, recovery and pruning are in the [root guide](../../../../AGENTS.md#sessions-and-events); this guide adds the folder layout.

## Owns

- Admission, pending inputs, promotion, the drain loop around the runner, and startup settlement of interrupted runs.
- Projection of durable events into `ycoding-store` session tables, history reads and live state.
- Compaction, revert, fork, removal, retention and history pruning; autonomy, subagent orchestration and Step request assembly (instructions, system prompt, Recall).

It does not own tool execution or permission decisions (`../tools`), guardrail classification (`../process`), Project ownership (`../coordination`), provider wire formats (`apps/ai`) or event shapes (`apps/schema`).

## Layout

| Path | Responsibility |
| --- | --- |
| `pending.rs` | One-transaction admission (`admit_in`), pending rows, steer and queue delivery. |
| `voice.rs` | Bound root or active Project Master eligibility, transactional role and pause checks, synthetic voice work admission by trusted utterance identity, exact-turn steering and interruption, pending withdrawal and wake-failure reconciliation. |
| `run_coordinator.rs`, `execution.rs`, `execution/interrupted.rs` | One drain per Session, wakes, the process-global `Execution`, settlement of interrupted runs. |
| `runner/` | The only prompt loop ([guide](./runner/AGENTS.md)). |
| `history/` | Model-facing exact lookup, request and page budgets, validated receipt reuse and bounded progress. |
| `refinement.rs`, `refinement/`, `harness_config.rs` | Operator trial policy, committed task checks, proposals and execution, shared budget, retained evidence without automatic promotion, recovery and rollback ([Harness²](../../../../docs/harness.md#bounded-experiments)). |
| `projector.rs`, `store.rs`, `index.rs`, `history.rs`, `live_state.rs` | Event to row projection, the store `Service`, lock-free `SessionIndex` (`ArcSwapOption<SessionIndexSnapshot>`), history reads. |
| `draft.rs` | Contiguous visible text checkpoints, interruption recovery and transactional retirement, separate from context compaction. |
| `store/projection/journal.rs` | Partitioned derived changes, bounded retention, gap markers and recovery checkpoints. |
| `store/projection.rs` | Shared keyed projection lifecycle for skill lineage and model incident reads. `skill_status/load.rs` applies the published control boundary to ordered winner rows. Compaction history reads committed totals and the latest 100 indexed rows in one snapshot. |
| `read_pipeline.rs`, `read_pipeline/schedule.rs` | Owner-scoped pending, todo and skill caches, workspace publications and transcript maintenance scheduling. |
| `activity.rs` | Live sources (`Source`, `Tracked`) that publish process-local running, owed and waiting Session sets into the index's prepared activity. |
| `lifecycle.rs`, `completion.rs`, `snapshot.rs`, `revert.rs`, `fork.rs` | Archive, pin and rename changes, work completion, Git file snapshots, revert, fork. |
| `compaction*.rs`, `context_*.rs`, `prompt_cache.rs` | Checkpoints, summaries, admission estimates, prompt-cache identity. |
| `autonomy/`, `goal*.rs`, `review*.rs` | Autonomy, Goal, decision loop and its startup restart pass (`goal_decisions/restart.rs`), review box ([autonomy guide](./autonomy/AGENTS.md)). |
| `orchestration/` | Subagent launch, ceilings, notifications, child recovery ([guide](./orchestration/AGENTS.md)). |
| `retention.rs`, `history_pruning*`, `removal.rs`, `cleanups.rs`, `data_housekeeping.rs` | Retention sweep, pruning, retired attachment blob sweep, deletion, data-directory housekeeping. |
| `recall.rs`, `skill*.rs`, `instruction_*.rs`, `system_prompt/` | Recall selection, skill activation, instruction entries, model-family prompt text. |
| `standalone.rs` | Standalone scope state; only `question`, `todowrite`, `goal` and `task_complete` are registered. |

## Rules

- The projector inserts the message row and removes the pending row in the same write that records promotion.
- `SessionIndex` (`index.rs`) attaches to `store::Client` via `observe_projections` (leak-free `WeakClient` + `Weak<SessionIndex>`) and updates synchronously before the write `Receipt` resolves so `session.list`, `session.status`, `session.completions` (through its prepared receipt set), `decision.list`, native Dots root and family selection, and root/review lookups see strict read-your-writes in O(log N + limit) or O(1) without full-inventory scans. Active-order revisions are scoped per project and directory so unrelated workspace activity does not invalidate cursors. Live work (active drains, shell jobs, pending permission, question, guardrail and Form requests) reaches the index only through `activity::Source`; producers publish while holding their own lock, and `SessionIndex::set_live` takes only the index's leaf `live` lock and never reads the store, so no read path aggregates live state and no lock order inverts.
- Prepare complete transcript display rows in the canonical redb mutation transaction, including same-watermark revisions. Read newest, older and export rows through the same checkpoint and instruction epoch. Page size, decoded-row residency and client presence must not determine whether a row is prepared. Do not use DuckDB or replay retained events as a transcript source.
- Publish task pages, folded reviews, Board history and repository inventory (`project.rs`) with `SessionIndex`. Do not schedule a global staging pass for a cache miss.
- Coupled store reads (`autonomy/service.rs`, `usage_read.rs`) share one `Snapshot`; never open multiple snapshots per read or mutate expiry state during reads (`tools/policy/forms.rs`). Conversely, never hold a single `Snapshot` across write loops or backup waits: `Cleanups::projections` drops discovery snapshots before `backup_ready()` and uses per-batch snapshots dropped before commit, `Cleanups::sweep` also expires terminal `external_invocation` rows, and `history_pruning/settled.rs` + `retention.rs` pre-probe on a `Snapshot` before opening any `WriteTransaction`.
- Every `session.created.2` emitter writes `"scope"` explicitly. Duplicate `inputID` retries return the first admission without committing a staged revert, without waking an already-consumed Session, and without failing a deactivated explicit skill activation.
- History assembly appends: tool results, skill messages, TeamView observations and new prompts never rewrite earlier provider input on the same model, account and instruction epoch. Changes to `model_history.rs`, `instruction_assembly*` or `system_prompt/` extend `apps/core/tests/prompt_prefix_stability.rs` with the real transition ([provider rules](../../../../AGENTS.md#providers-and-usage)).
- `session_control` reads current Session metadata, suspension, staged revert, effective modes, pending input, open review count and todos. Compare the title or pin state in the lifecycle transaction before changing it. Never accept a target Session ID. Goal creation and completion use the [autonomy rules](./autonomy/AGENTS.md#rules).
- Keep Session history, OKF memory, Recall receipts and Harness² guidance separate; compaction summaries are never written to memory.

## Changing it

1. Reproduce in `tests/session_<area>.rs` first; fixtures are `tests/session_support/`, `session_flow_support/` and `session_orchestration/`.
2. A new durable event needs its type in `apps/schema` (`event_manifest.rs` or `durable_event_manifest.rs`), a projector arm in `projector.rs` and the read-model change in the same commit.
3. Update [Durable admission, Steps and provider attempts, Restart safety](../../../../docs/runtime.md#durable-admission) and [failure and recovery](../../../../docs/architecture.md#failure-and-recovery).

## Checks

```sh
cargo test --locked -p ycoding-core --test session_admission --test session_execution --test session_step_lifecycle --test session_restart
cargo test --locked -p ycoding-core --test session_voice --test session_coordinator --test session_app_turn
cargo test --locked -p ycoding-core --test session_projector --test session_retention --test prompt_prefix_stability
cargo fmt --all -- --check
cargo clippy --locked -p ycoding-core --all-targets -- -D warnings
```

Other targets by area: `session_compaction_runner`, `session_history_pruning`, `attachment_retirement_gc`, `session_revert`, `session_snapshot`, `session_goal`, `session_orchestration`, `session_cleanups`, `data_housekeeping`.
