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
  at: '2027-01-01T07:18:50+00:00'
verified: []
---


## Components

After the upgraded store opens and announces readiness, cleanup verifies manifest ownership, store generation and file identity before removing rollback copies.[^arch-doc]

YCoding runs one authoritative runtime, `ycoding-runtime`, which owns Sessions, storage, model requests, tool execution and every decision, while clients and the relay hold no canonical state.[^arch-doc]

The YCoding workspace is Rust crates under `apps/` and the pinned YEcho sources under `vendor/yecho-v2/`, with TypeScript for the web client, the shared browser library, the relay and the extensions.[^arch-doc] YCoding runs on `compio` with zero direct `tokio` runtime usage: `CorePool` (`apps/core/src/exec.rs`) runs one `compio::runtime::Runtime` per core over a shared `ProactorBuilder` (`io-uring` + `polling` fusion on Linux, `kqueue` on macOS, IOCP on Windows) with a bounded `AsyncifyPool`, bounded cross-core dispatch (`CORE_JOB_QUEUE_CAPACITY`), and `DriverType` diagnostics, pins each Session deterministically by FNV-1a Session-ID hash (`core_for_session` / `spawn_pinned`), pins local per-Session mutation lanes by Session ID and rotates local reads across pool cores, skipping the target Session’s execution core when possible, while the main thread keeps accept, transport I/O and `/api/health`, offloads blocking filesystem, Git, SQLite, Tantivy, ONNX and store calls via `exec::spawn_blocking`, a dedicated queueing blocking pool that a core reactor never waits on, or owned-buffer `exec::fs`, answers `503` from health when a reactor or worker liveness probe reports a stall at the 15-second bound, stops a managed service only past a 60-second bound that host load stretches to at most 300 seconds, and coordinates across cores with runtime-neutral sync primitives (`async-channel`, `futures-channel`, `see::sync`, `maitake-sync`, `async-broadcast`, `async-lock`).[^arch-doc] On macOS Desktop, `CompioHandle` (`apps/desktop/src/runtime.rs`) bridges the `compio` controller runtime to GPUI.[^arch-doc] The `ycoding` executable is the terminal client built from `apps/tui`, and it finds or starts `ycoding-runtime` next to itself.[^arch-doc] The browser and the relay own no repository, shell, tool, model or Session execution authority.[^product-dir]

YCoding keeps four records with four owners: Session history for what happened (`apps/core/src/session`, `apps/store/src/session`), OKF memory for what was learned (`apps/core/src/resources/memory`), Recall for what belongs in one request (`apps/core/src/session/recall.rs`, `apps/core/src/resources/recall`), and Harness² for what guidance should improve (`apps/core/src/harness`).[^arch-doc] Each record has its own owner and storage, and none writes into another.[^readme]

## Editions and Version

The YCoding workspace builds one edition, the Rust edition, and the legacy Bun runtime is a separate edition whose source is not in this workspace and whose store is separate.[^arch-doc]
The product guides describe `main`; versioned release notes describe tagged builds.[^arch-doc]

## Ownership

Each YCoding component has one source anchor: Schema `apps/schema/src/session_event.rs`, Protocol `protocol/ycoding/v5/foundation.proto`, Store `apps/store/src/engine.rs`, AI `apps/ai/src/route.rs`, the Core runner `apps/core/src/session/runner/mod.rs`, Core permissions `apps/core/src/tools/policy/permissions.rs`, Core guardrails `apps/core/src/process/guardrails/service.rs`, Core subagents `apps/core/src/session/orchestration/service.rs`, Core Projects `apps/core/src/coordination/service.rs`, Runtime dispatch `apps/runtime/src/handlers.rs` and the Relay `infra/cloudflare/src/router.ts`.[^arch-doc]
YCoding gives every decision one owner: Core admission decides whether an input is admitted, the run coordinator and runner decide which inputs are promoted, the Core model route chooses the provider route except that the runner selects the Antigravity ACP route, permissions and then guardrails decide whether a tool call proceeds, orchestration sets a child's ceiling, Recall decides which references enter a request, the `memory` tool's permission and guardrail checks decide whether knowledge is written, the Harness² ceiling decides whether a guidance edit is probed and adopted, and startup reconciliation settles what a restart leaves interrupted.[^arch-doc]

## Dependency Direction

In the YCoding workspace `ycoding-schema`, `ycoding-protocol`, `ycoding-crash` and `ycoding-moq` depend on no other workspace crate in a normal build, although `ycoding-moq` uses `ycoding-protocol` in tests, and `ycoding-core` depends on `ycoding-ai`, `ycoding-crash`, `ycoding-jsonc`, `ycoding-schema`, `ycoding-store` and `yecho-sdk`. Only the SDK depends directly on `yecho-core`. Both Meet and Discord features are enabled.[^arch-doc] `ycoding-runtime` depends on `ycoding-core`, `ycoding-moq` and `ycoding-protocol` and uses `ycoding-client` only in tests.[^arch-doc] `ycoding-client` depends on `ycoding-moq`, `ycoding-protocol` and `ycoding-schema`, `ycoding-tui` and `ycoding-desktop` depend on `ycoding-client`, `ycoding-crash`, `ycoding-jsonc`, `ycoding-protocol` and `ycoding-schema`, and `native-executor` depends on `ycoding-client`, `ycoding-crash` and `ycoding-schema`.[^arch-doc] None of those client crates depends on Core or Runtime in a normal build, `native-executor` uses `ycoding-core` and `ycoding-runtime` only in tests, and they meet the runtime only through the v5 protocol.[^arch-doc] `python3 script/rust-workspace-check.py` fails when Schema, Protocol, Crash, Store, AI, Core or Runtime gains or loses a workspace dependency, or when any workspace crate under `apps/` declares a direct (normal, dev, or build) dependency on `tokio`, `tokio-util`, `tokio-rustls`, `tokio-openssl`, `tokio-tungstenite`, `reqwest`, `rmcp`, `qmux`, `web-transport-moq`, `web-transport-trait` or `moq-noq` (`tokio` is permitted only transitively in `Cargo.lock` for `hyper`, `h2` and `axum` I/O traits).[^arch-doc][^contrib] Browser code under `apps/web` and `apps/shared` imports no Rust crate and uses bindings generated from the same protocol files.[^arch-doc]

## Transport

YCoding stacks three transport layers: v5 is the application protocol of protobuf Frames and operations, MoQ draft-16 is the carrier, and WebTransport over QUIC (`apps/moq/src/compio_webtransport.rs` using `compio-quic` with `feature = "sync"` and `web-transport-proto` synchronous HTTP/3 codecs, mapping close codes `c <-> c + 64`) or QMux over one WebSocket (`apps/moq/src/compio_qmux.rs` using `compio-ws` and `cyper-axum`, matching `apps/shared/src/protocol/v5/moq.ts`) is the byte transport.[^arch-doc] Outbound HTTP uses thread-local per-core `cyper` clients (`HttpClient` in `apps/core/src/exec.rs`, `Executor::default_http()` in `apps/ai/src/route.rs`), inbound HTTP/WebSocket routes serve `axum` routers through `cyper-axum`, TLS uses `compio-tls`, and MCP (`apps/core/src/resources/mcp/`) implements JSON-RPC, sessions, Streamable HTTP/SSE, stdio and OAuth directly in-repo.[^arch-doc] A local YCoding client reads an authenticated health reply, pins the certificate digest it reports, and dials WebTransport to the runtime.[^arch-doc] The YCoding runtime's connector dials the relay outbound, the relay admits only operations whose descriptor lists the `REMOTE_CLIENT` role, the relay and the runtime each refuse a request payload carrying a reserved field number (such as a forged relay context) with `unknown_operation` before forwarding or dispatch, and a remote request cannot name a Location.[^arch-doc] The YCoding relay Worker terminates MoQ on each leg and forwards decoded v5 Frames through its own connection state machines, and it never forwards MoQ objects opaquely.[^arch-doc] The YCoding runtime serves eight HTTP routes, and every other operation is a v5 operation.[^arch-doc]

Local clients can send 32 normal frames immediately, then pace further handoffs within the same 120-frame, 12.5-second send window. The caller’s timeout includes waiting for transmission.[^arch-doc]

Native clients probe every 300 ms, the local server every second and the remote agent every ten seconds, beside a free WebSocket ping every second. Local ends wait five seconds for the Pong and the relay connector 15 seconds. Ordinary connector retries start at 250 ms and cap at two seconds. The browser also caps ordinary reconnect delays at two seconds. It parks reconnects while offline. A visible page sends a Ping every five seconds when idle. It probes immediately when sending a request on a link quiet for a second, or after a second of silence while a sent request remains unanswered. A hidden page sends a Ping every 20 seconds and suspends the short response timer. The v5 data handoff and QMux stream schedulers each rotate reliable, delta and bulk priorities in a 4:2:1 ratio without bypassing credit. Control traffic does not reset the rotation. Conflict delays are separate. The first paced QMux record goes out immediately after the handshake. The connector queues bulk pieces in rotation until a full pass makes no progress. The relay shares event-track ownership checks only within one incoming record and rechecks both legs at delivery. It replies immediately to a decoded peer close.[^arch-doc] On an agent reconnect, the relay continues processing results while it admits parked requests to the replacement leg. Failed downstream sends retire only their socket, and an unexpected live source-epoch change resynchronizes only the affected Session.[^arch-doc]

## Events and Storage

Catalog 14 stores prepared Usage cache coverage transactionally with the corresponding rows while retaining the 0.4.6 physical layout. Conversion preserves the original primary file and any affected pre-prune snapshot.[^arch-doc]

Each group flush makes redb facts and write-model changes durable before observer publication and receipt settlement. Readers can share the preceding committed view while the group is flushing.[^arch-doc] Core publishes Session order, family reviews, activity, running-child order by parent, parent task pages, repository inventory and Board history through `SessionIndex`. When the index degrades, it returns `projection_recovering` until the recovery worker rebuilds and catches up. The recovery worker drains the derived-change journal in bounded slices, at most one 128-fact ingest page and 128 entries shared evenly across pending partitions, and refreshes its liveness heartbeat between slices and after each journal write; a partition whose entry fails keeps its checkpoint, and a slice that stops progressing still trips the stall bound. A closed or fenced store is not a missing Session.[^arch-doc]

Core catalog 14 maintains ordered compaction history, totals, skill winners, control rows, request reset markers and provider account reference counts, and retains the Project work archive and unique task index from catalog 11. It stores indexed collection overflow, attachment descriptors and incident summaries, and maintains diagnostic projections, pending and todo pages, attachment references and indexes for captured messages and integration credentials, including during upgrade.[^arch-doc] `ReadPipeline` coalesces asynchronous misses per owner for pending, todo, diagnostic and account views with independent slot and byte budgets. Directory probes run in the background, with at most eight outstanding and one slot reserved for independent paths under concentrated load. Repository inventory treats missing observations and observations older than 30 seconds as unavailable. Both native `project.inventory` (`Project_InventoryEntry.branch` field `9`, `LOCAL_CLIENT`-only) and `workspace.list` (`Connector_Workspace.branch` field `6`) use the same Core `DirectoryProbes` staged directory availability and branch observation with no read-time VCS calls and no new roles; missing, stale, unobserved, detached, or unavailable branches and `workspace.list` `sessionsOnly: true` omit `branch`. Changes replace affected owner slots. Large provider account views use a digest-prefix seek. Team and question reads use the published task and review revision; restart losses are indexed by parent. Workspace queries can use the committed view and readiness without waiting for staging. Projection and shutdown observers unregister on handle drop. Ordinary Store callbacks run independently of receipt settlement, with one serialized mailbox per observer and workers shared within each dispatcher. Event subscribers have independent item and byte limits, shared payload budgets and asynchronous wakes. A mailbox gap invalidates live replay; durable recovery reads through a fixed sequence without pinning a snapshot between pages. `ViewConsumers` separates workspace projection, usage projection, index recovery and journal retirement. A bounded projection pool runs background work independently of interactive reads. Failed work holds its checkpoint without preventing another projection from advancing. A Session rename can refresh report labels without rebuilding unchanged Usage aggregates. Usage and quota reads use prepared data; own-Session summaries use incremental all-time cells. A provider request can invalidate Session Usage before its report is ready. Publication wakes readers separately through the local index or remote inventory. Extension reload workers run on the core pool without retaining the composition owner.[^arch-doc] Commit-to-receipt time, dispatch time, mailbox lag, publication, queue pressure, delivery lag, commit overlap and cache weight have fixed machine-wide measurements. Process gauges distinguish physical footprint from RSS and socket descriptors from established connections.[^monitoring-spec]

Store shutdown drains the writer and background projection reads under a shared five-second deadline. Caller-owned snapshots can keep the database locked after shutdown.[^arch-doc]

The YCoding core store is one redb file in the data directory, named `core.redb` on the `latest` and `prod` channels, `ycoding.redb` on `beta` and `ycoding-<channel>.redb` on any other channel, with a runtime lock file that follows the channel, every write transaction committing with immediate durability, later writes reusing pages freed by deletes, no compaction while the store is open (compaction would take the database exclusively and stall every Session read), and `Client::storage_metrics()` and `Client::active_snapshots()` measuring growth.[^arch-doc] YCoding memory bundles and Harness² versions are authoritative files, the recall index and the vector cache are rebuildable caches, and the embedding model is installed only on request.[^arch-doc] A `session.snapshot` read returns a window of projected messages with a watermark, and a client that detects a gap reads a fresh snapshot because `event.subscribe` replays nothing.[^arch-doc]

The redb message transaction maintains ordered transcript descriptors, content revisions and display bodies. A cold open reads the prepared presentation; decoded-row eviction does not remove the durable projection. Model input, display history and archive retention have separate boundaries. DuckDB records operational measurements, not transcript content.[^arch-doc][^monitoring-spec]

Operational history uses bounded anonymous samples and prepared DuckDB reports. A report's publication time, the last retained observation in each cohort, and generation-wide capture drops describe different things. Detail and hourly rollups support comparisons between matched workloads; a comparison is a regression hypothesis, not a diagnosis. `monitoring.get` returns the prepared report without an analytical query, a Location boot, or a provider refresh. Provider, client-render and managed-task observations do not decide live health, execution, or Session state.[^monitoring-doc][^monitoring-spec]

Reads dispatch through the dedicated `ReadPool` (two cores) and `ycoding-read-blocking` pool with active-poll liveness checks rather than competing with Session drains and writes on the bounded `CorePool` (2–4 cores) or heavy `ycoding-blocking` pool. A read can move before execution if its worker stalls, but a started read is never replayed. A bounded retirement pool handles native joins and tracks workers that outlast the caller’s deadline.[^arch-doc]

Native client admission separates reads, idle waits and commands, limiting each Session within each class. A temporary Session lookup failure rejects the affected track with `INTERNAL_ERROR` and allows resubscription on the same connection. Queued blocking work releases its captured data on cancellation. Warm Session queries check owner-specific projection generations; a relevant commit fences reads until staged, while unrelated work does not impose a global barrier. Background transcript maintenance does not wait on the writer in the staging loop. During recovery, staging coordinates its database snapshot with index rebuild and catch-up.[^arch-doc][^runtime-doc]

Local and remote connections bound read and write handler permits and completion channels independently of wire request slots so write saturation never starves reads. Canceling a queued local mutation releases its write permit without allowing a successor to overtake a running command. A started mutation retains its permit until it settles; overload settles only the new request in that lane as unavailable.[^runtime-doc]

Project continuity joins the work book with published Board tasks, Session state and receipts. Core filters it before computing the revision. The dormant book keeps bounded archive references and decisions outside the due-work scan. A read does not replay a transcript, dispatch work or change authority.[^arch-doc]

## Failure and Recovery

The managed service records shutdown separately from startup. A surviving run marker identifies an unclean exit, not its cause. Three consecutive unclean exits flag a possible crash loop.[^runtime-doc]

Startup verifies the recovered Session index before publishing the listener. Optional maintenance can start after readiness.[^arch-doc]

At startup the YCoding runtime settles interrupted work as history: it records an open Step and its execution as failed, records a dispatched tool without a result as aborted with an unknown effect, and replays no provider request and no tool call.[^arch-doc] A pending permission, guardrail or question wait in YCoding is an in-memory entry that is lost with the process, while deferred review items are durable.[^arch-doc] Only the YCoding managed service recovers managed child Sessions, and a child with uncertain dispatched tools is held behind a durable `recovery` review item.[^arch-doc]

## Recall, Harness² and Memory

YCoding's runner meets Recall, Harness² and memory at fixed points: it selects skills at input promotion, recalls repository memories while it assembles each request, and can append a separate block of matching Harness² guidance without changing the system prompt.[^arch-doc]
Learning requires explicit opt-in and repetition does not promote lessons. A Harness² lesson is text that grants no tool access and activates no script or plugin, and lessons are keyed by the Git common directory so that every worktree of a repository shares them.[^arch-doc]
Recall injects references or abstains and records a `session.recall.recorded` receipt, and clients render the receipt and never rank.[^arch-doc]
Only the repository memory bundle is eligible for automatic recall, and knowledge enters memory through explicit, permission-checked writes. Harness² keeps its lessons separately.[^arch-doc]
Compaction and the provider prompt cache are neither memory nor Recall.[^arch-doc]
[Harness² Lessons](./harness.md), [Cue and Recall](./cue-recall.md) and [Repository Memory and OKF](./memory.md) specify each part.

The default `subscription-media` feature offers generation tools to eligible bound Sessions. A bound Session owns its recorded media. Core selects the allowed route and retains job state. A local save does not run generation. Private video content travels through a Session artifact operation, not a general file read.[^arch-doc]

## Execution Ownership and Routes

The native Meeting coordinator separates a public, tool-free voice channel, a deny-all analysis Session and the owner’s Location-bound engineering Session. The relay forwards requests for advertised workspaces, not arbitrary directories. Remote can request a capture offer for the same meeting, but consent, live capture audio and private page credentials stay off the Meeting control connection.[^arch-doc]

For [engineering review](./meeting-intelligence.md), Core checks selected file reads and accesses YMinutes through the Location MCP registry. The Meeting store retains evidence and findings. An explicit workspace binding separates Meeting history even at the same real path. YMinutes scopes its own packages to the working directory and package store. The host alone can request a scoped YMinutes resource. A media handle and a binary preview are distinct. The requesting client verifies a preview against the selected moment. The analysis Session receives no preview bytes. The linked Session owns execution, permissions and verification.[^arch-doc]

A YCoding Session is `bound` to a Location with its agent's full tool set, and a managed child is a bound Session with a `parentID`, or it is `standalone` on a reduced runner with only `question`, `todowrite`, `goal` and `task_complete`, which `session.create` refuses to create.[^arch-doc]
[Provider Integration and Cache](./provider-integration.md) states which side performs inference and runs tools on each provider route, and [Durable Background Subagents](./subagents.md) states ownership of child Sessions and Projects.[^arch-doc]

Core keeps up to 64 open items in `coordination.work.<groupID>` and atomically moves closed items into `coordination_work_archive`, separate from Board execution. Open work protects the Master and current member families from automatic deletion even while paused. Deleting the Project or its Master removes both open and archived work.[^arch-doc]

## Current Behavior and Proposals

Unmerged branches, working-tree changes, plans, and proposals are not current behavior.[^arch-doc]
YCoding runs shell commands in root-family `sandboxed` mode by default via the OS sandbox backend (macOS Seatbelt, Linux `bwrap`) with no silent fallback, or in `full_access` mode without a YCoding sandbox. On macOS, a one-command escalation in `sandboxed` mode lifts filesystem and network restrictions but retains Seatbelt automation restrictions. Recovery checks PID and UTC start time; on macOS a shell-only observation does not establish task-owner liveness.[^arch-doc]
Every Session can set, update, stop and clear its own Goal through `goal`; a subagent's Goal ends with its task and never changes its parent's. Ordinary deferred reviews leave independent Goal work eligible but never allow completion. A restart supervisor can return `wait` without issuing a directive.[^arch-doc]
YCoding stores permission `always` and guardrail `always` grants durably on the root Session tagged with the execution mode at grant time, with POSIX shell token-prefix splitting (`<token> *`). Permission reuse checks parsed keys. Guardrail reuse checks the configured rule IDs and command scope independently. Active root Goals continue after a restart from durable events.[^arch-doc]

## Authority Order

When YCoding sources disagree, executable behavior and targeted tests win, then `apps/schema`, then `protocol/ycoding/v5`, then the runtime crates, then `docs/` and `specs/`, then package-level `AGENTS.md` and `DESIGN.md`, and plans and proposals never override them.[^agents] The YCoding glossary gives one definition per term with the page that specifies it.[^glossary]

## Conversational Voice

Voice tracks carry bounded audio through the authenticated transport. Runtime connects one speech adapter; Core, not the speech provider or relay, executes admitted Session work.[^arch-doc]

Conversational voice negotiates two private MoQ tracks per attempt. The runtime checks Session ownership and placement before invoking the registered handler, and neither the relay nor clients retain audio for reconnect.[^arch-doc]

## Related Concepts

- [Session Execution and Autonomy](./session.md)
- [Session Guardrails](./session-guardrails.md)
- [Durable Background Subagents](./subagents.md)
- [Session Operations and Durable Events](./session-protocol.md)
- [Provider Integration and Cache](./provider-integration.md)
- [Configuration Surfaces](./configuration.md)
- [Harness² Lessons](./harness.md)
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
