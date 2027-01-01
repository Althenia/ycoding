# Core crate guide

`ycoding-core` is the execution and policy engine: Sessions, the runner, tools, permissions, guardrails, coordination, recall and the platform effects tools reach. It must never learn about a client, a transport or a process launcher; `apps/runtime` composes it and `apps/client` talks to it through the Protocol.

## Owns

- Durable Session behavior over `ycoding-store`: admission, projection, runner, compaction, autonomy, subagents, review items, retention.
- The tool registry and built-in tools, Code Mode, permission and guardrail services, Project coordination.
- Location-scoped platform effects, process extensions, Dots and the CCA executor, resources, memory, Recall and Harness².

It does not own wire shapes (`apps/schema`, `protocol/ycoding/v5`), storage engines (`apps/store`), provider wire protocols (`apps/ai`), listening sockets, authentication or process identity (`apps/runtime`), or any client state. [Architecture](../../docs/architecture.md) and the [README](./README.md) describe the crate in depth.

## Layout

| Path | Responsibility |
| --- | --- |
| `src/exec/` | Process policy (`governor.rs`), memory and queue reservations (`budgets.rs`) and resource ownership counters (`lifecycle.rs`). |
| `src/exec.rs` | Bounded `CorePool` (2–4 cores) + dedicated `ReadPool` (two cores) over `compio` (`io-uring` + `polling` fusion on Linux, bounded `AsyncifyPool`, active-poll liveness and `stalled_cores`), separate `ycoding-blocking` (`spawn_blocking`), `ycoding-compose-blocking` (nested work from the composition thread) `ycoding-read-blocking` (`spawn_read_blocking`) and background projection (`submit_projection`) pools, bounded cross-core dispatch, `DriverType` diagnostics, explicit pool dispatch (`spawn_on_pool`, `try_spawn_on_pool`), FNV-1a Session-ID core pinning (`spawn_pinned`, `spawn_on_core_local`), owned-buffer `exec::fs`, and `Weak`-pruned thread-local per-core `cyper` `HttpClient`. |
| `src/session` | Admission, run coordinator, runner, lock-free `SessionIndex` (`index.rs`), async CQRS `ReadPipeline` (`read_pipeline.rs`), autonomy, orchestration, history, compaction ([guide](./src/session/AGENTS.md)). |
| `src/feature_value.rs`, `src/feature_value/`, `src/usage_dashboard.rs` | Project retained tool calls, action subsets, request costs and Learning into one bounded [Features report](../../docs/runtime.md#features-and-learning). Check `feature_evidence`, `usage_fact_recording` and `telemetry_parity`. Do not rebuild on a dashboard read. |
| `src/voice_usage.rs` | Record voice-provider usage independently of Session Steps. Check `--test voice_usage` and `--test session_voice`. |
| `src/tools` | Registry, built-in tools, Code Mode, policy services ([guide](./src/tools/AGENTS.md)). |
| `src/lsp` | Language server catalog, process service and protocol client behind the `lsp` tool ([guide](./src/lsp/AGENTS.md)). |
| `src/process` | Guardrail classification and review ([guide](./src/process/AGENTS.md)). |
| `src/coordination` | Local Projects: roles, ownership, Board, tracked work and Master review notices ([guide](./src/coordination/AGENTS.md)). |
| `src/platform` | Filesystem, shell, PTY, git, browser, computer ([guide](./src/platform/AGENTS.md)). |
| `src/extension` | Process-extension host and plugins ([guide](./src/extension/AGENTS.md)). |
| `src/event_feed` | In-process event fan-out ([guide](./src/event_feed/AGENTS.md)). |
| `src/dots`, `src/cca` | Native Dots host; CCA executor ([dots](./src/dots/AGENTS.md), [cca](./src/cca/AGENTS.md)). |
| `src/resources`, `src/harness`, `src/instructions` | Configuration, catalogs, credentials, in-repo MCP client (`src/resources/mcp/{protocol.rs, session.rs, http.rs, stdio.rs, transport.rs, client.rs, oauth.rs}`), agents, skills, memory, Harness² (own guides). |
| `src/meeting/` | Chat-started and same-room meeting capture (macOS system audio or a shared tab), host consent, analysis, per-Location participant controls, private Session binding and the isolated Attendee transport. Keep capture mutually exclusive with a live participant join. |
| `src/meeting/sources.rs`, `src/meeting/runtime/review.rs`, `src/meeting/intelligence.rs` | Authorized file ranges, the Location's YMinutes MCP binding, [scoped media metadata and access checks](../../specs/plugin-mcp.md#bounded-yminutes-media), retained review pages, corrections, inspection checkpoints and linked work. Match [Harness² guidance](../../docs/harness.md#delivery) only on inspected paths; the analysis Session has no tools or preview bytes. |
| `src/meeting/work.rs`, `src/session/analysis/erasure.rs` | Linked input evidence and removal of owned private analysis and Ask Sessions. Keep the original project and independent work. Check `meeting_session`, `meeting_service` and Runtime `meeting_engineering`. |
| `src/mcp_events`, `model_incident` (including `report.rs` and `report/` for incident rankings, time counters and window admission), `observability`, `telemetry`, `regexp`, `job.rs`, `remote.rs`, `usage_dashboard.rs`, `usage_view.rs` | Supporting services and prepared CQRS read views. |
| `tests/` | One integration target per file; `*_support/` directories hold shared helpers. |
| `tests/meeting_sdk.rs` | The linked YEcho v2 engine and the offline helper probe. For the opt-in test, copy the compiled test executable outside the checkout beside the verified `discord-voice/` directory and run it with `--ignored --exact installed_discord_helper_probes_without_an_account`. No room, account or audio device is needed. |
| `build.rs` | Compiles `protocol/ycoding/extension/v6/extension.proto` with `prost-build` (honors `PROTOC`); links the clang runtime and builds/links `src/meeting/macos_audio.m` on macOS. |

## Rules

- Workspace dependencies are `ycoding-ai`, `ycoding-crash`, `ycoding-jsonc`, `ycoding-schema`, `ycoding-store` and the pinned `yecho-sdk`. Keep the SDK behind Meetings. No Core source may name `apps/web/src` or `extensions/chrome`; `python3 script/rust-workspace-check.py` enforces workspace edges and rejects direct `tokio*`, `reqwest`, `rmcp`, `qmux`, `web-transport-moq`, `web-transport-trait`, and `moq-noq` dependencies. `src/lib.rs` re-exports `ycoding_ai`, `ycoding_crash`, `ycoding_schema` and `ycoding_store` so the runtime names them through Core.
- Async execution runs on thread-per-core `compio` (`src/exec.rs::CorePool` with `io-uring` + `polling` fusion on Linux, bounded `AsyncifyPool`, and bounded `CORE_JOB_QUEUE_CAPACITY` cross-core dispatch), using FNV-1a Session-ID core pinning (`spawn_pinned` / `spawn_on_core_local`), explicit pool dispatch (`spawn_on_pool` / `try_spawn_on_pool`), `exec::spawn_blocking` (the dedicated `ycoding-blocking` pool, never compio's shared asyncify pool) or owned-buffer `exec::fs` for blocking filesystem, Git, SQLite, Tantivy, ONNX and synchronous store work (never `Condvar::wait` or sync I/O on `compio` workers), runtime-neutral sync primitives (`async-channel`, `futures-channel`, `see::sync`, `maitake-sync`, `async-broadcast`, `async-lock`), `cyper`/`cyper-axum` HTTP, and `compio-tls`.
- Downstream consumers (`mcp_events`, `GoalDecisions`, `coordination`, subagent `notifier`) track durable positions or outboxes woken by `event_feed` or store commits (type-filtered consumers wake every 64 `usage_fact` commits so fact retirement never stalls); `session/index.rs` (`SessionIndex`) updates synchronously post-commit before `Receipt` settlement; and edge read views (`usage_dashboard.rs`, `usage_view.rs`, `session/usage_read.rs`, `session/workspace_view.rs`, `resources/model/quota/service.rs::read_prepared`) serve prepared staged data with stale-while-revalidate `last_good` retention without source-request scans, projection rebuilds, provider refreshes, or `$0.00` price fabrication. Own-Session usage summaries read incremental all-time cells without using a presentation slot.
- Never hold a redb `Snapshot` across write loops, backup checks, or DuckDB IPC: `usage_view.rs` drops every `Snapshot` before calling `handle.begin_usage`/`append_usage`/`publish_usage`/`abort_usage`, `Cleanups::projections` (`session/cleanups.rs`) drops its discovery snapshot before `backup_ready()` and uses per-batch short-lived snapshots dropped before commit/yield, and `Cleanups::sweep` prunes expired terminal `external_invocation` rows under `records_days`. History pruning (`session/history_pruning/settled.rs`) and retention (`session/retention.rs`) pre-probe eligibility on a short-lived `Snapshot` and never submit no-op write transactions.
- One prompt loop lives in `src/session/runner`; prediction and prompt generation reuse it.
- Every tool asks `LeafPolicy` (`src/tools/context/policy.rs`) before it acts: permission first, then the guardrail reservation.
- A new durable event needs its Schema type and manifest entry, a projector arm and its read-model change together.
- History assembly, tool definitions, instructions and provider encoding changes extend `tests/prompt_prefix_stability.rs` ([provider rules](../../AGENTS.md#providers-and-usage)).
- Removing or renaming a configuration key, built-in role, or provider must keep upgraded configs bootable (`extension::Configuration::reject_obsolete`, `resources/discovery/files.rs`, and full Location composition in `apps/runtime`). Remove dead and unused code in the same change and keep `ycoding-core` clean under `cargo rustc --locked -p ycoding-core --lib -- -D dead_code -D unused`.
- `src/regexp/corpus.json`, `src/regexp/case_data.rs`, `tests/regexp_corpus.rs`, `tests/regexp_oracle.rs` and `tests/regexp_case_oracle.rs` are generated by `src/regexp/generate.ts`, which imports `packages/codemode`. That directory is absent from this checkout, so the generator cannot run; do not hand-edit the generated files. The `tests/generate-*.ts` generators reference `packages/` the same way.
- `observability` shares `ycoding_crash::ensure_private_directory` for the log directory. A managed browser target crash logs one `target_crashed` WARN from `platform/browser/chrome_target.rs` ([crash records](../../docs/runtime.md#crash-records)).

## Changing it

1. Read the owning folder's `AGENTS.md`; keep each rule in one folder (policy in `tools/policy` and `process`, execution in `session`).
2. Write the failing test first: `tests/<area>_<behavior>.rs` for integration, a `#[cfg(test)]` module for units. Fake only external boundaries; the Store, runner and policy services stay real.
3. A new `tests/*.rs` is its own target (`autotests` is on) and needs no registration. Shared helpers go in `tests/<name>_support/` included with `#[path]`; `src/lib.rs` includes `tests/session_support/mod.rs` for unit tests.
4. A public-shape change updates `apps/schema`, `protocol/ycoding/v5`, the TypeScript bindings and the `specs/` page together; behavior changes update [runtime](../../docs/runtime.md), [configuration](../../docs/configuration.md) and the README.

## Checks

```sh
cargo test --locked -p ycoding-core --test <file> [<case> -- --exact]
cargo test --locked -p ycoding-core --lib <module>::
cargo test --locked -p ycoding-core --test 'meeting_*'
cargo test --locked -p ycoding-core --test prompt_prefix_stability meeting::
cargo fmt --all -- --check
cargo clippy --locked -p ycoding-core --all-targets -- -D warnings
python3 script/rust-workspace-check.py   # dependencies or test layout changed
```

For `meeting_passive`, use the [isolated YMinutes setup](../../docs/meeting-intelligence.md#ownership-and-checks). Keep the stdio server real and the device and provider synthetic. A metadata lookup does not verify the media transfer.

Representative targets: `session_lifecycle`, `session_execution`, `session_runner_integration`, `coordination_admission`, `guardrail_decision`, `policy_permissions`, `child_permission_inheritance`, `tool_registry`, `event_feed`, `prompt_prefix_stability`. Run named files only. The `history_concurrency` and `cue_recall` benchmarks are `harness = false` and run only on request.
