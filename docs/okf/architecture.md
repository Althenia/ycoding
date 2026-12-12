---
type: Architecture
title: Component Architecture and Ownership
description: YCoding runs one authoritative Rust runtime that owns Sessions, storage,
  tools and decisions, with presentation-only clients that reach it through the v5
  protocol.
tags:
- component-ownership
- dependency-direction
- transport
- recovery
- state-scope
- four-records
sources:
- id: arch-doc
  resource: repo:///docs/architecture.md
- id: readme
  resource: repo:///README.md
- id: product-dir
  resource: repo:///docs/product-direction.md
- id: agents
  resource: repo:///AGENTS.md
- id: contrib
  resource: repo:///CONTRIBUTING.md
- id: glossary
  resource: repo:///docs/glossary.md
- id: runtime-doc
  resource: repo:///docs/runtime.md#runtime-liveness
- id: monitoring-doc
  resource: repo:///docs/runtime.md#operational-monitoring
- id: monitoring-spec
  resource: repo:///specs/operational-monitoring.md
generated:
  by: agent:ycoding
  at: '2026-12-12T04:31:46Z'
verified: []
---

## Components

YCoding runs one authoritative runtime, `ycoding-runtime`, which owns Sessions, storage, model requests, tool execution and every decision, while clients and the relay hold no canonical state.[^arch-doc]

The YCoding workspace is Rust crates under `apps/`, with TypeScript for the web client, the shared browser library, the relay and the extensions.[^arch-doc] Every Rust crate runs on `compio` with zero direct `tokio` runtime usage: `CorePool` (`apps/core/src/exec.rs`) runs one `compio::runtime::Runtime` per core over a shared `ProactorBuilder` (`io-uring` + `polling` fusion on Linux, `kqueue` on macOS, IOCP on Windows) with a bounded `AsyncifyPool`, bounded cross-core dispatch (`CORE_JOB_QUEUE_CAPACITY`), and `DriverType` diagnostics, pins each Session deterministically by FNV-1a Session-ID hash (`core_for_session` / `spawn_pinned`), pins local per-Session mutation lanes by Session ID and rotates local reads across pool cores, skipping the target Session’s execution core when possible, while the main thread keeps accept, transport I/O and `/api/health`, offloads blocking filesystem, Git, SQLite, Tantivy, ONNX and store calls via `exec::spawn_blocking`, a dedicated queueing blocking pool that a core reactor never waits on, or owned-buffer `exec::fs`, answers `503` from health when a reactor or worker liveness probe reports a stall at the 15-second bound, and coordinates across cores with runtime-neutral sync primitives (`async-channel`, `futures-channel`, `see::sync`, `maitake-sync`, `async-broadcast`, `async-lock`).[^arch-doc] On macOS Desktop, `CompioHandle` (`apps/desktop/src/runtime.rs`) bridges the `compio` controller runtime to GPUI.[^arch-doc] The `ycoding` executable is the terminal client built from `apps/tui`, and it finds or starts `ycoding-runtime` next to itself.[^arch-doc] The browser and the relay own no repository, shell, tool, model or Session execution authority.[^product-dir]

YCoding keeps four records with four owners: Session history for what happened (`apps/core/src/session`, `apps/store/src/session`), OKF memory for what was learned (`apps/core/src/resources/memory`), Recall for what belongs in one request (`apps/core/src/session/recall.rs`, `apps/core/src/resources/recall`), and Harness² for what guidance should improve (`apps/core/src/harness`).[^arch-doc] Each record has its own owner and storage, and none writes into another.[^readme]

## Editions and Version

The YCoding workspace builds one edition, the Rust edition, and the Bun runtime of the 0.12 release line is a separate edition whose source is not in this workspace and whose store is separate.[^arch-doc]
The YCoding product guides specify the source on `main` at commit `0305860eb`, which is the `v0.14.0` release tag plus seven commits, and the `ycoding-tui` crate version at that commit is 0.14.1, so behavior added after `v0.14.0` is described but absent from the `v0.14.0` release binaries.[^arch-doc]

## Ownership

Each YCoding component has one source anchor: Schema `apps/schema/src/session_event.rs`, Protocol `protocol/ycoding/v5/foundation.proto`, Store `apps/store/src/engine.rs`, AI `apps/ai/src/route.rs`, the Core runner `apps/core/src/session/runner/mod.rs`, Core permissions `apps/core/src/tools/policy/permissions.rs`, Core guardrails `apps/core/src/process/guardrails/service.rs`, Core subagents `apps/core/src/session/orchestration/service.rs`, Core Projects `apps/core/src/coordination/service.rs`, Runtime dispatch `apps/runtime/src/handlers.rs` and the Relay `infra/cloudflare/src/router.ts`.[^arch-doc]
YCoding gives every decision one owner: Core admission decides whether an input is admitted, the run coordinator and runner decide which inputs are promoted, the Core model route chooses the provider route except that the runner selects the Antigravity ACP route, permissions and then guardrails decide whether a tool call proceeds, orchestration sets a child's ceiling, Recall decides which references enter a request, the `memory` tool's permission and guardrail checks decide whether knowledge is written, the Harness² ceiling decides whether a guidance edit is probed and adopted, and startup reconciliation settles what a restart leaves interrupted.[^arch-doc]

## Dependency Direction

In the YCoding workspace `ycoding-schema`, `ycoding-protocol`, `ycoding-crash` and `ycoding-moq` depend on no other workspace crate in a normal build, although `ycoding-moq` uses `ycoding-protocol` in tests, and `ycoding-core` depends on `ycoding-ai`, `ycoding-crash`, `ycoding-jsonc`, `ycoding-schema` and `ycoding-store`.[^arch-doc] `ycoding-runtime` depends on `ycoding-core`, `ycoding-moq` and `ycoding-protocol` and uses `ycoding-client` only in tests.[^arch-doc] `ycoding-client` depends on `ycoding-moq`, `ycoding-protocol` and `ycoding-schema`, `ycoding-tui` and `ycoding-desktop` depend on `ycoding-client`, `ycoding-crash`, `ycoding-jsonc`, `ycoding-protocol` and `ycoding-schema`, and `native-executor` depends on `ycoding-client`, `ycoding-crash` and `ycoding-schema`.[^arch-doc] None of those client crates depends on Core or Runtime in a normal build, `native-executor` uses `ycoding-core` and `ycoding-runtime` only in tests, and they meet the runtime only through the v5 protocol.[^arch-doc] `python3 script/rust-workspace-check.py` fails when Schema, Protocol, Crash, Store, AI, Core or Runtime gains or loses a workspace dependency, or when any workspace crate under `apps/` declares a direct (normal, dev, or build) dependency on `tokio`, `tokio-util`, `tokio-rustls`, `tokio-openssl`, `tokio-tungstenite`, `reqwest`, `rmcp`, `qmux`, `web-transport-moq`, `web-transport-trait` or `moq-noq` (`tokio` is permitted only transitively in `Cargo.lock` for `hyper`, `h2` and `axum` I/O traits).[^arch-doc][^contrib] Browser code under `apps/web` and `apps/shared` imports no Rust crate and uses bindings generated from the same protocol files.[^arch-doc]

## Transport

YCoding stacks three transport layers: v5 is the application protocol of protobuf Frames and operations, MoQ draft-16 is the carrier, and WebTransport over QUIC (`apps/moq/src/compio_webtransport.rs` using `compio-quic` with `feature = "sync"` and `web-transport-proto` synchronous HTTP/3 codecs, mapping close codes `c <-> c + 64`) or QMux over one WebSocket (`apps/moq/src/compio_qmux.rs` using `compio-ws` and `cyper-axum`, matching `apps/shared/src/protocol/v5/moq.ts`) is the byte transport.[^arch-doc] Outbound HTTP uses thread-local per-core `cyper` clients (`HttpClient` in `apps/core/src/exec.rs`, `Executor::default_http()` in `apps/ai/src/route.rs`), inbound HTTP/WebSocket routes serve `axum` routers through `cyper-axum`, TLS uses `compio-tls`, and MCP (`apps/core/src/resources/mcp/`) implements JSON-RPC, sessions, Streamable HTTP/SSE, stdio and OAuth directly in-repo.[^arch-doc] A local YCoding client reads an authenticated health reply, pins the certificate digest it reports, and dials WebTransport to the runtime.[^arch-doc] The YCoding runtime's connector dials the relay outbound, the relay admits only operations whose descriptor lists the `REMOTE_CLIENT` role, the relay and the runtime each refuse a request payload carrying a reserved field number (such as a forged relay context) with `unknown_operation` before forwarding or dispatch, and a remote request cannot name a Location.[^arch-doc] The YCoding relay Worker terminates MoQ on each leg and forwards decoded v5 Frames through its own connection state machines, and it never forwards MoQ objects opaquely.[^arch-doc] The YCoding runtime serves eight HTTP routes, and every other operation is a v5 operation.[^arch-doc]

On an agent reconnect, the relay continues processing results while it admits parked requests to the replacement leg. Failed downstream sends retire only their socket, and an unexpected live source-epoch change resynchronizes only the affected Session.[^arch-doc]

## Events and Storage

YCoding separates writes, live fan-out, durable downstream projection and prepared reads.[^arch-doc] Each write commits durable events, write-model rows and monotonic `usage_fact` entries in an atomic redb transaction (`apps/store/src/engine.rs`, `apps/store/src/analytics/facts.rs`) with interactive/background priority queues (8:1 fairness) and group-commit `Durability::Immediate` flushing before publication, updates the lock-free `SessionIndex` (`apps/core/src/session/index.rs`, `ArcSwapOption<SessionIndexSnapshot>`) synchronously post-commit before the write receipt settles for O(log N + limit) `session.list` and O(1) status/decision/root lookups, drives the event-driven background `ReadPipeline` (`apps/core/src/session/read_pipeline.rs`) for staged `session.snapshot`, `pending`, `todo`, `review`, `subagent`, `workspace`, and `project` projections, with a prepared activity partition that also republishes when process-local live sources (active drains, shell jobs, pending requests) change (a degraded index reports the typed `projection_recovering` error instead of its last snapshot until `ViewConsumers`, woken by the degradation, rebuilds it and re-applies commits made during the rebuild, and an index whose store is closed or fenced fails every read with that store error rather than reporting a Session absent), and publishes committed durable events and live-only items over per-subscriber item- and byte-bounded (32 MiB) queues in `apps/core/src/event_feed.rs` without blocking publishers.[^arch-doc] Downstream consumers (`usage_cells` and `workspace_view` under `ViewConsumers` in `apps/runtime/src/production/view_consumers.rs`, plus `mcp_events`, `GoalDecisions`, `coordination`, subagent `notifier` and the DuckDB analytics mirror) persist durable positions in `consumer_cursor` or durable outboxes woken by the feed or store commits (with periodic wakes every 64 `usage_fact` commits for type-filtered consumers so `facts::retire_batch` never stalls), and edge read endpoints (`usage_dashboard.rs`, `usage_view.rs`, `session/usage_read.rs`, `quota::Service::read_prepared`) return prepared staged rows with stale-while-revalidate `last_good` retention without scanning source requests, rebuilding projections, or refreshing providers on read. Own-Session usage summaries use incremental all-time cells instead of presentation cache slots.[^arch-doc] The YCoding core store is one redb file in the data directory, named `core.redb` on the `latest` and `prod` channels, `ycoding.redb` on `beta` and `ycoding-<channel>.redb` on any other channel, with a runtime lock file that follows the channel, every write transaction committing with immediate durability, later writes reusing pages freed by deletes, no compaction while the store is open (compaction would take the database exclusively and stall every Session read), and `Client::storage_metrics()` and `Client::active_snapshots()` measuring growth.[^arch-doc] YCoding memory bundles and Harness² versions are authoritative files, the recall index and the vector cache are rebuildable caches, and the embedding model is installed only on request.[^arch-doc] A `session.snapshot` read returns a window of projected messages with a watermark, and a client that detects a gap reads a fresh snapshot because `event.subscribe` replays nothing.[^arch-doc]

The redb message transaction maintains ordered transcript descriptors, content revisions and display bodies. A cold open reads the prepared presentation; decoded-row eviction does not remove the durable projection. Model input, display history and archive retention have separate boundaries. DuckDB records operational measurements, not transcript content.[^arch-doc][^monitoring-spec]

Operational history uses bounded anonymous samples and prepared DuckDB reports. A report's publication time, the last retained observation in each cohort, and generation-wide capture drops describe different things. Detail and hourly rollups support comparisons between matched workloads; a comparison is a regression hypothesis, not a diagnosis. `monitoring.get` returns the prepared report without an analytical query, a Location boot, or a provider refresh. Provider, client-render and managed-task observations do not decide live health, execution, or Session state.[^monitoring-doc][^monitoring-spec]

Reads dispatch through the dedicated `ReadPool` (1–2 cores) and `ycoding-read-blocking` pool with idle-aware heartbeats rather than competing with Session drains and writes on the bounded `CorePool` (2–6 cores) or heavy `ycoding-blocking` pool. A read can move before execution if its worker stalls, but a started read is never replayed.[^arch-doc]

Native client admission separates reads, idle waits and commands, limiting each Session within each class. A temporary Session lookup failure rejects the affected track with `INTERNAL_ERROR` and allows resubscription on the same connection. Queued blocking work releases its captured data on cancellation. Warm Session queries check owner-specific projection generations; a relevant commit fences reads until staged, while unrelated work does not impose a global barrier. Background transcript maintenance does not wait on the writer in the staging loop. During recovery, staging coordinates its database snapshot with index rebuild and catch-up.[^arch-doc][^runtime-doc]

Local and remote connections bound read and write handler permits and completion channels independently of wire request slots so write saturation never starves reads. A canceled mutation retains its write permit until the worker skips it or returns; overload settles only the new request in that lane as unavailable.[^runtime-doc]

## Failure and Recovery

At startup the YCoding runtime settles interrupted work as history: it records an open Step and its execution as failed, records a dispatched tool without a result as aborted with an unknown effect, and replays no provider request and no tool call.[^arch-doc] A pending permission, guardrail or question wait in YCoding is an in-memory entry that is lost with the process, while deferred review items are durable.[^arch-doc] Only the YCoding managed service recovers managed child Sessions, and a child with uncertain dispatched tools is held behind a durable `recovery` review item.[^arch-doc]

## Recall, Harness² and Memory

YCoding's runner meets Recall, Harness² and memory at fixed points: it selects skills at input promotion, recalls repository memories while it assembles each request, and appends enabled Harness² guidance as system text.[^arch-doc]
A Harness² revision is guidance text that grants no tool access and activates no script or plugin, and revisions are keyed by the Git common directory so that every worktree of a repository shares them.[^arch-doc]
Recall injects references or abstains and records a `session.recall.recorded` receipt, and clients render the receipt and never rank.[^arch-doc]
Only the repository memory bundle is eligible for automatic recall, and knowledge enters memory only through explicit, permission-checked writes and Harness² reflection into its own experience collection.[^arch-doc]
Compaction and the provider prompt cache are neither memory nor Recall.[^arch-doc]
[Harness² Guidance Revisions](./harness.md), [Cue and Recall](./cue-recall.md) and [Repository Memory and OKF](./memory.md) specify each part.

## Execution Ownership and Routes

A YCoding Session is `bound` to a Location with its agent's full tool set, and a managed child is a bound Session with a `parentID`, or it is `standalone` on a reduced runner with only `question`, `todowrite`, `goal` and `task_complete`, which `session.create` refuses to create.[^arch-doc]
[Provider Integration and Cache](./provider-integration.md) states which side performs inference and runs tools on each provider route, and [Durable Background Subagents](./subagents.md) states ownership of child Sessions and Projects.[^arch-doc]

## Current Behavior and Proposals

Unmerged branches, working-tree changes, plans, and proposals are not current behavior.[^arch-doc]
YCoding runs shell commands in root-family `sandboxed` mode by default via the OS sandbox backend (macOS Seatbelt, Linux `bwrap`) with no silent fallback, or unconfined in `full_access` mode.[^arch-doc]
YCoding stores permission `always` and guardrail `always` grants durably on the root Session tagged with the execution mode at grant time, with POSIX shell token-prefix splitting (`<token> *`), enforces only configuration-loaded guardrail rules, and continues active root Goals after a restart from durable events.[^arch-doc]

## Authority Order

When YCoding sources disagree, executable behavior and targeted tests win, then `apps/schema`, then `protocol/ycoding/v5`, then the runtime crates, then `docs/` and `specs/`, then package-level `AGENTS.md` and `DESIGN.md`, and plans and proposals never override them.[^agents] The YCoding glossary gives one definition per term with the page that specifies it.[^glossary]

## Related Concepts

- [Session Execution and Autonomy](./session.md)
- [Session Guardrails](./session-guardrails.md)
- [Durable Background Subagents](./subagents.md)
- [Session Operations and Durable Events](./session-protocol.md)
- [Provider Integration and Cache](./provider-integration.md)
- [Configuration Surfaces](./configuration.md)
- [Harness² Guidance Revisions](./harness.md)
- [Cue and Recall](./cue-recall.md)
- [Repository Memory and OKF](./memory.md)

[^arch-doc]: repo:///docs/architecture.md
[^product-dir]: repo:///docs/product-direction.md
[^readme]: repo:///README.md
[^contrib]: repo:///CONTRIBUTING.md
[^monitoring-spec]: repo:///specs/operational-monitoring.md
[^monitoring-doc]: repo:///docs/runtime.md#operational-monitoring
[^runtime-doc]: repo:///docs/runtime.md#runtime-liveness
[^agents]: repo:///AGENTS.md
[^glossary]: repo:///docs/glossary.md
