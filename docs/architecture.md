# Architecture

This page is the component map for YCoding. It names each component, the source file that anchors it, and the flows that cross components: a prompt, a tool approval, a recall receipt and a reconnect. Public shapes are owned by `apps/schema` and `protocol/ycoding/v5`. Terms are defined in the [glossary](./glossary.md).

## Principles

1. One authoritative runtime. `ycoding-runtime` owns Sessions, storage, model requests, tool execution and every decision. Clients and the relay hold no canonical state.
2. Event-driven clients. A client sends v5 operations and renders what the runtime's event feed and snapshot reads return. It keeps bounded read models.
3. Durable evidence and explicit recovery. Outcomes are durable events in the store. After a restart, clients read the stored projections again. Startup settles interrupted work as failed or lost and may start one new Step for a recovered managed child. It replays no provider request and no tool call.
4. Least authority. Agent permissions, Session guardrails and autonomy modes are separate layers. A configured or ceiling permission deny wins in every permission mode. Guidance text, recalled references and prompt wording grant nothing.
5. Four records with four owners:

| Question | Record | Owner | Page |
| --- | --- | --- | --- |
| What happened? | Session history: durable events and projected messages | `apps/core/src/session`, `apps/store/src/session` | [Runtime](./runtime.md) |
| What was learned? | OKF memory: Markdown concepts with provenance | `apps/core/src/resources/memory` | [Memory](./memory.md) |
| What belongs in this request? | Recall: a selection for one prompt and its receipt | `apps/core/src/session/recall.rs`, `apps/core/src/resources/recall` | [Cue & Recall](./cue-retrieval.md) |
| What should be done differently next time? | Harness²: lessons from observed failures, measured against withheld matches | `apps/core/src/harness` | [Harness](./harness.md) |

## Editions

This workspace builds one edition: Rust crates under `apps/`, with TypeScript for the web client, the shared browser library, the relay and the extensions. The legacy Bun runtime is a separate edition, and its source is not in this workspace. `script/install.sh` leaves an existing Bun installation or database in place unless `--replace-bun` is passed. Even then, it replaces the executable, not the database. The two editions keep separate stores, and the relay still accepts the Bun edition's v4 sockets beside v5.

The product guides under `docs/` describe `main`. The [release notes](./releases/README.md) describe the tagged builds. The plan and backlog files under `docs/` do not describe current behavior; [the documentation index](./README.md#not-current-behavior) lists them.

## Component map

```mermaid
flowchart LR
    subgraph Clients["Clients: presentation only"]
        TUI["TUI: iocraft"]
        Desktop["Desktop: GPUI on macOS"]
        Terminal["ycoding api, decision, mcp"]
        Web["Web: SolidJS, Vite"]
    end
    Relay["Relay Worker: forwards frames"]
    subgraph Runtime["ycoding-runtime: Rust on compio"]
        Dispatch["v5 dispatcher and handlers"]
        Admit["Prompt admission"]
        Runner["Session runner"]
        Assemble["Request assembly: instructions, Recall"]
        Policy["Permissions, guardrails, questions"]
        Tools["Tool dispatch"]
        Feed["Event feed"]
    end
    Provider["Model provider"]
    Store[("core.redb")]
    TUI -->|"v5 on MoQ, WebTransport"| Dispatch
    Desktop -->|"v5 on MoQ, WebTransport"| Dispatch
    Terminal -->|"v5 on MoQ, WebTransport"| Dispatch
    Web -->|"v5 on MoQ, QMux WebSocket"| Relay
    Relay -->|"v5 on MoQ, QMux WebSocket"| Dispatch
    Dispatch --> Admit
    Admit -->|"admitted input"| Store
    Admit -->|"wake"| Runner
    Runner --> Assemble
    Assemble -->|"one stream call per attempt"| Provider
    Provider -->|"text, reasoning, tool calls"| Runner
    Runner -->|"tool call"| Tools
    Tools -->|"assert, reserve"| Policy
    Policy -->|"allow or reject"| Tools
    Tools -->|"result"| Runner
    Runner -->|"durable events"| Store
    Store -->|"committed events"| Feed
    Runner -->|"live deltas"| Feed
    Policy -->|"asked, replied"| Feed
    Feed -->|"index and event tracks"| Dispatch
    Store -->|"session.snapshot, session.log"| Dispatch
    Dispatch -->|"results and events"| Clients
```

The relay sits only on the Web path. It authenticates the browser user and the enrolled device and forwards frames. It runs no repository, shell, tool or model work.

## Ownership

Each row has one source anchor. Open it first when you change that component.

| Component | Owns | Source anchor |
| --- | --- | --- |
| Schema | Branded IDs, durable event payloads, Session and coordination shapes | `apps/schema/src/session_event.rs` |
| Crash | Bounded fatal-panic records for native processes and private log-directory checks | `apps/crash/src/lib.rs` |
| Protocol | v5 messages, the operation catalog with per-operation roles and scope, framing limits, the connection state machine | `protocol/ycoding/v5/foundation.proto` |
| Store | The redb engine, tables, key encoding, upgrades | `apps/store/src/engine.rs` |
| AI | Provider request lowering, response normalization, cache controls, usage | `apps/ai/src/route.rs` |
| Core: executor | Thread-per-core `CorePool` (`compio::runtime::Runtime` per core with `io_uring` fusion / `polling` / `kqueue` / IOCP driver introspection), FNV-1a Session-ID core pinning, bounded `AsyncifyPool` and cross-core dispatch, `spawn_blocking`, owned-buffer `exec::fs`, per-core `cyper` `HttpClient` | `apps/core/src/exec.rs` |
| Core: session index | Lock-free `SessionIndex` (`ArcSwapOption<SessionIndexSnapshot>`) updated synchronously post-commit for O(log N + limit) session listing, status, active ordering, and open-review/decision lookups. Its prepared activity partition folds committed task state with process-local live sources (active drains, shell jobs, and pending permission, question, guardrail and Form requests), which republish on change, so `session.list`, `session.status` and `session.outstanding` read prepared state only. It also keeps the Session-ID-ordered root set and the set of Sessions holding a `session.work.completed` receipt; these back `session.completions`, native Dots root, catalog, controller and root-family pending reads, and executor pending-decision scope selection without walking the Session table | `apps/core/src/session/index.rs`, `apps/core/src/session/activity.rs` |
| Core: admission | The durable admission record and receipt, and the promotion transaction | `apps/core/src/session/pending.rs` |
| Core: execution | The prompt entry point, the wake, one drain per Session, Goal continuation after a drain | `apps/core/src/session/execution.rs` |
| Core: runner | Choosing which pending inputs to promote, Steps, request assembly, the provider stream, tool calls, settlement | `apps/core/src/session/runner/mod.rs` |
| Core: projector | Folding durable events into messages and Session rows | `apps/core/src/session/projector.rs` |
| Core: event feed | The feed of durable events and live deltas, routing, backpressure | `apps/core/src/event_feed.rs` |
| Core: permissions | Rule evaluation, asks, replies, ceilings | `apps/core/src/tools/policy/permissions.rs` |
| Core: guardrails | Root-family classification, reviews, caps | `apps/core/src/process/guardrails/service.rs` |
| Core: autonomy and Goal | Category modes, defer and Goal state; continuation rules are in `continuation.rs` beside it | `apps/core/src/session/autonomy/state.rs` |
| Core: subagents | Managed child Sessions, ceilings, notifications, restart recovery | `apps/core/src/session/orchestration/service.rs` |
| Core: Projects | Coordination roles, ownership, Board tasks, tracked outcomes, escalation | `apps/core/src/coordination/service.rs` |
| Core: Recall | Selection, injection, receipts, replay | `apps/core/src/session/recall.rs` |
| Core: retrieval engine | Chunking, Tantivy BM25, embeddings, fusion, gates | `apps/core/src/resources/recall/hybrid.rs` |
| Core: memory | OKF bundles, writes, provenance, lifecycle | `apps/core/src/resources/memory/mod.rs` |
| Core: Harness² | Contrast detection, lesson store, reflection, operator adoption | `apps/core/src/harness/engine.rs` |
| Core: model routes | Choosing the provider route for a selection | `apps/core/src/resources/model/route.rs` |
| Core: ACP providers | The `agy` and `claude-agent-acp` hosts and the private MCP bridge | `apps/core/src/resources/acp/language.rs` |
| Core: MCP client | In-repo MCP JSON-RPC protocol, session, Streamable HTTP/SSE, stdio and OAuth (`protocol.rs`, `session.rs`, `http.rs`, `stdio.rs`, `transport.rs`, `oauth.rs`) | `apps/core/src/resources/mcp/client.rs` |
| Core: extensions | Built-in plugin selection, process extensions and their capability grants | `apps/core/src/extension/supervisor.rs` |
| Core: native Dots | The Dots Host, access preference, typed decisions | `apps/core/src/dots/native.rs` |
| Core: CCA executor | Process and filesystem execution policy for the Dots executor | `apps/core/src/cca/executor.rs` |
| Runtime: process | Launch modes, store selection, listeners, shutdown | `apps/runtime/src/launch.rs` |
| Runtime: dispatch | Mapping v5 operations to Core services | `apps/runtime/src/handlers.rs` |
| Runtime: HTTP | The eight HTTP routes and their authentication | `apps/runtime/src/server.rs` |
| Runtime: event streams | `event.subscribe`, `index.subscribe`, per-concern MoQ tracks (`tracks.rs`), and the follow feed; `session.log` paging is in `connection.rs` | `apps/runtime/src/connection/event_streams.rs` |
| Runtime: connector | The outbound relay connection; request authorization and the `remote.*` handlers are in `operations.rs` beside it | `apps/runtime/src/connector/transport.rs` |
| Runtime: Locations | Per-Location services and the standalone runner | `apps/runtime/src/locations.rs` |
| Runtime: view consumers | Background CQRS consumers (`workspace_view`, `usage_cells`), bounded Session index and journal recovery slices, and `usage_fact` retirement | `apps/runtime/src/production/view_consumers.rs` |
| MoQ | The MoQ draft-16 carrier over in-repo WebTransport (`compio_webtransport.rs`) and QMux WebSocket (`compio_qmux.rs`) | `apps/moq/src/session.rs` |
| Client: endpoint | Runtime discovery, the health check and certificate pinning | `apps/client/src/endpoint.rs` |
| Client: driver | Requests, results, dynamic MoQ tracks (`index`, `session/<id>/live`), per-track event budgets and resynchronization signals; live delta overlay is in `live_deltas.rs` and the recall fold is in `recall.rs` | `apps/client/src/driver.rs` |
| TUI | The `ycoding` executable, terminal rendering, commands | `apps/tui/src/main.rs` |
| Desktop | The macOS application (`CompioHandle` in `apps/desktop/src/runtime.rs` bridges `compio` to GPUI) | `apps/desktop/src/main.rs` |
| Native executor | The local app-server for thread-and-turn clients | `apps/native-executor/src/main.rs` |
| Shared TypeScript | The browser v5 client, the sans-IO MoQ carrier, generated bindings | `apps/shared/src/protocol/v5/moq.ts` |
| Web | The browser workspace and the public site | `apps/web/src/remote/store.ts` |
| Relay | Browser and device authentication, device routing, frame forwarding | `infra/cloudflare/src/router.ts` |

## Dependency direction

```text
schema ← jsonc, store, ai ← core ← runtime
crash ← core, tui, desktop, native-executor
protocol ← runtime
moq ← runtime
schema, protocol, moq ← client ← tui, desktop, native-executor
jsonc, protocol, schema ← tui, desktop
```

- `ycoding-schema`, `ycoding-protocol` and `ycoding-moq` depend on no other workspace crate in a normal build; `ycoding-moq` uses `ycoding-protocol` in tests.
- `ycoding-crash` depends on no other workspace crate. It writes the bounded panic records described in [crash records](./runtime.md#crash-records).
- `ycoding-core` depends on `ycoding-ai`, `ycoding-crash`, `ycoding-jsonc`, `ycoding-schema` and `ycoding-store`.
- `ycoding-runtime` depends on `ycoding-core`, `ycoding-moq` and `ycoding-protocol`. It uses `ycoding-client` only in tests.
- `ycoding-client` depends on `ycoding-moq`, `ycoding-protocol` and `ycoding-schema`. `ycoding-tui` and `ycoding-desktop` depend on `ycoding-client`, `ycoding-crash`, `ycoding-jsonc`, `ycoding-protocol` and `ycoding-schema`. `native-executor` depends on `ycoding-client`, `ycoding-crash` and `ycoding-schema`. None of them depends on Core or Runtime in a normal build; `native-executor` uses `ycoding-core` and `ycoding-runtime` only in tests. They meet the runtime only through the v5 protocol.
- `script/rust-workspace-check.py` fails when `ycoding-schema`, `ycoding-protocol`, `ycoding-crash`, `ycoding-store`, `ycoding-ai`, `ycoding-core` or `ycoding-runtime` gains or loses a workspace dependency, or when any workspace crate under `apps/` declares a direct (normal, dev, or build) dependency on `tokio`, `tokio-util`, `tokio-rustls`, `tokio-openssl`, `tokio-tungstenite`, `reqwest`, `rmcp`, `qmux`, `web-transport-moq`, `web-transport-trait` or `moq-noq` (`tokio` is permitted only as a transitive dependency in `Cargo.lock` for `hyper`, `h2` and `axum` I/O traits).
- Browser code under `apps/web` and `apps/shared` imports no Rust crate. It uses bindings generated from the same `protocol/ycoding/v5` files.

## Executables

| Executable | Built from | Role |
| --- | --- | --- |
| `ycoding` | `apps/tui` (`ycoding-tui`, iocraft on its own terminal backend), packaged as `ycoding-native` in the release archive and installed as `ycoding` | The terminal client and the CLI. On macOS and Linux it connects to the managed service, or starts the `ycoding-runtime` file beside itself as a managed service or, with `--standalone`, as a private child. On Windows 10 and later the interface runs only against a remote runtime with `--server <url>`; a local launch fails with an error that names `--server`, and the `api`, `decision`, `mcp`, `service` and `update` subcommands build on Unix only. |
| `ycoding-runtime` | `apps/runtime/src/bin/ycoding-runtime.rs` | The runtime. It runs on `compio`, installs a thread-per-core `CorePool` (`apps/core/src/exec.rs`), and serves until stopped. |
| `ycoding-desktop` | `apps/desktop` (GPUI, macOS only) | The macOS application. It runs inside its application bundle and connects to a runtime or starts its bundled private backend. |
| `native-executor` | `apps/native-executor` | A local app-server that speaks newline-delimited JSON-RPC over stdio or a private Unix socket and reaches a runtime through `ycoding-client`. The release archives do not contain it. |

`ycoding` accepts these forms (`apps/tui/src/main.rs`, `apps/tui/src/launch.rs`):

| Command | Effect |
| --- | --- |
| `ycoding [--server <url> \| --standalone] [-c \| -s <session>] [--workspace <id>] [directory]` | Open the terminal interface. `--server` connects to one endpoint; `--standalone` owns a private sibling runtime for this terminal. |
| `ycoding service <start\|stop\|restart\|status\|compact>` | Control the managed background runtime and offline store compaction on macOS and Linux. |
| `ycoding update [--version <version>] [-f \| --force]` | Replace the installer-managed installation and an installed YCoding Desktop through the embedded `script/install.sh` (with TTY progress bar on `stderr`) and restart an idle managed runtime, or reinstall and restart regardless with `-f`/`--force`, on macOS and Linux. On macOS a matching version without migration or force repairs missing Chrome host registrations without reinstalling or restarting. |
| `ycoding api [flags] <operation>` | Call one v5 operation listed in `apps/tui/assets/cli-surface.json`. |
| `ycoding decision <list\|watch>` | List pending decisions across Sessions, or wait until a Session needs one. |
| `ycoding mcp` | Bridge stdio MCP to the runtime's `POST /mcp` endpoint. |

`ycoding-runtime` accepts `serve` with `--hostname`, `--port`, `--service` or `--stdio`, `--cors`, `--meeting`, `--frontend-executable` and `--paths`, and the `harness status|restore|report|validate|adopt|rollback|plugin-init` operator commands (`apps/runtime/src/launch.rs`). Its modes are the default foreground server, the managed service (`--service`) and stdio (`--stdio`).

## Where Rust runs and where Bun runs

Rust executes all product work: Sessions, model requests, tools, shell, filesystem, Git, PTY, storage, the event feed, the remote connector and the native clients.

Bun is tooling for the TypeScript parts. No Session, tool or model request runs in Bun or in the browser, and the runtime requires no Bun. It runs a local command only when configuration names one, such as an MCP server, and a process extension whose executable is `node`, `bun`, `npm`, `npx` or a `.js`, `.ts`, `.mjs` or `.cjs` file is rejected as obsolete configuration (`apps/core/src/extension/supervisor.rs`). The browser executes the built SolidJS bundle and the relay Worker executes on Cloudflare; both only move and render frames.

Bun runs these entry points:

| Area | Entry points |
| --- | --- |
| Web and shared library | Root scripts `build:web` (`vite build` in `apps/web`, then `script/build-web-assets.ts`), `test:web`, `test:integration:web`, `lint` (`oxlint`) and `typecheck` (`turbo typecheck`, then `typecheck:cloudflare`). `apps/web/package.json` adds `dev`, `build`, `preview`, `test`, `test:integration`, `test:design`, `audit:css` and `typecheck` (`bun check`). `apps/shared` has no scripts of its own. |
| Relay Worker | Root scripts `check:cloudflare`, `test:cloudflare` (`bun test` in `infra/cloudflare`), `typecheck:cloudflare`, `build:cloudflare` (`cf deploy --dry-run`), `deploy:cloudflare`, `deploy:cloudflare-preview` and `generate:cloudflare-types` (`cf workers types`), plus `infra/cloudflare/script/vapid-keys.ts`. The `cf` CLI is a root dev dependency; the Worker builds use `@cloudflare/vite-plugin` in `infra/cloudflare` and `infra/cloudflare/preview`. |
| Extensions | Root script `test:extension` (`extensions/chrome`) and `bun test` runs for `extensions/interaction-chrome`. `extensions/meeting` has its own `package.json` outside the root workspaces. |
| Release and CI | `script/ci-build-inputs.ts`, `script/chrome-extension.ts`, `script/build-interaction-macos.ts`, `script/release-archive.ts` and `script/release-publish.ts`, run as `bun script/<name>.ts` by `.github/workflows/test.yml` and `release.yml`, and the `script/*.test.ts` files. Root scripts `generate:rust-notices` and `check:rust-notices` run `script/rust-notices.ts`. |

Some Rust integration tests spawn Bun as a fixture runner, for example the MCP server fixtures in `apps/core/tests` and the Worker harness in `apps/runtime/tests/connector_relay.rs`. The shipped runtime does not. The root `test` script fails on purpose; run a named test file from its owning workspace. `script/install.sh`, `script/release-version.sh` and `script/rust-workspace-check.py` do not use Bun.

`apps/store/src/bun_import.rs` can copy a Bun-edition SQLite database into an empty native store. The runtime's launch path does not call it: an existing native store is upgraded and a missing one is created empty (`apps/runtime/src/launch.rs`).

## Runtime execution model

Every Rust crate in the workspace runs on `compio` with zero direct `tokio` runtime usage:

- **Thread-per-core `CorePool`**: `apps/core/src/exec.rs` creates one `compio::runtime::Runtime` per core (`ycoding-core-<n>`) backed by a shared `ProactorBuilder` (`io-uring` + `polling` fusion on Linux, `kqueue` on macOS, IOCP on Windows; `DriverType` exposed via `CorePool::driver_type`/`driver_name`/`diagnostics`) and a bounded `AsyncifyPool` (4–16 workers shared across reactors through `reuse_thread_pool`) that serves only compio's own file operations. `CorePool::core_for_session` hashes each Session ID with FNV-1a (`session_core_index`) and `spawn_pinned` routes that Session's drain onto its assigned core, preserving one drain per Session while running different Sessions concurrently across cores. Cross-core dispatch uses a bounded queue (`CORE_JOB_QUEUE_CAPACITY = 4096`) with single-spawn cancellation and `spawn_on_core_local` for `!Send` futures. Blocking filesystem, Git, SQLite, Tantivy, ONNX and synchronous store calls run on `exec::spawn_blocking`, a dedicated queueing `ycoding-blocking` pool that a core reactor never waits on ([blocking work](./runtime.md#blocking-work)), or owned-buffer `exec::fs` (`compio::fs`), and managed startup opens the store off the HTTP reactor (`HostedStore::open_off_reactor` in `apps/runtime/src/launch.rs`) so `/api/health` and `/api/service/stop` stay responsive. The runtime's main `compio` thread accepts connections, drives QUIC and WebSocket I/O, runs each connection's v5 state machine and answers `/api/health`; local per-Session mutation lanes run on the `CorePool` pinned by Session ID (`offload` in `apps/runtime/src/connection.rs`). Local off-Session reads (`offload_read`) select a responsive worker with queue capacity and use the Session’s execution core when it is the only responsive worker with capacity. Queue admission is bounded; a worker that stops responding before it starts the read can relinquish it to another worker, but a started read is never replayed. Request handlers run off the transport reactor so they do not hold up the health check, the accept loop or another connection’s frames. Health and the independent managed watchdog check reactor and worker progress, not memory size ([runtime liveness](./runtime.md#runtime-liveness)). Cross-core coordination uses runtime-neutral sync primitives (`async-channel`, `futures-channel`, `see::sync`, `maitake-sync`, `async-broadcast`, `async-lock`). On macOS Desktop, `CompioHandle` (`apps/desktop/src/runtime.rs`) bridges the `compio` controller runtime to GPUI.
- **Worker retirement**: `WorkerThread` transfers the native handle to the worker’s exit guard. When the work ends, a separate `ycoding-retirement` pool joins the thread, including its thread-local destructors. The pool starts up to two workers on demand, queues up to 4,096 joins and retires idle workers after five seconds. A caller deadline limits the wait, not the lifetime of a pending join. Late completion updates `retiring_workers`; failure to admit a join reports an error.
- **Location shutdown**: extension reload workers run on the core pool. They hold a weak reference to the runtime globals and acquire it only to publish a replacement catalog. Closing composition ends job admission. If its last owner drops on the composition thread, the executor exits its loop and stops the report maintainer itself. An external closer joins the executor.
- **HTTP, TLS and in-repo transports**: outbound HTTP uses thread-local per-core `cyper::Client` instances (`HttpClient` in `apps/core/src/exec.rs`, `Executor::default_http()` in `apps/ai/src/route.rs`); inbound HTTP and WebSocket routes serve `axum` routers over `cyper-axum`; TLS uses `compio-tls`. WebTransport (`apps/moq/src/compio_webtransport.rs`) builds on `compio-quic` (`feature = "sync"`) and `web-transport-proto` synchronous HTTP/3 codecs with `c <-> c + 64` close-code mapping. QMux over WebSocket (`apps/moq/src/compio_qmux.rs`) builds on `compio-ws` and `cyper-axum`, matching `apps/shared/src/protocol/v5/moq.ts`. MCP (`apps/core/src/resources/mcp/{protocol.rs, session.rs, http.rs, stdio.rs, transport.rs, client.rs, oauth.rs}`) implements JSON-RPC, sessions, Streamable HTTP/SSE, stdio and OAuth directly in-repo.

## Transport

Three layers are stacked, and each has one job.

| Layer | What it is | Owner |
| --- | --- | --- |
| v5 | The YCoding application protocol: protobuf Frames, `WireLimit.REVISION = 5`, operations with roles, scope, mutation and settlement metadata, and the `Connection` state machine with Hello and Ready, per-track credits (`Credit.track_id`) and priority+round-robin scheduling, flow control and close semantics | `protocol/ycoding/v5`, `apps/protocol/src/connection` |
| MoQ Transport draft-16 | The carrier (ALPN `moqt-16`). Peers negotiate `ycoding/v5/tracks` via `SUBSCRIBE_NAMESPACE` (one bidirectional `control` track at priority `0` plus dynamic tracks per concern: `index`, `session/<id>/live` with reliable subgroup `0` for durable events and droppable delta subgroups `>= 1`, `session/<id>/log/<subID>`, and `bulk/<transferID>`) or fall back to the legacy `ycoding/v5` single-subgroup mapping (`initiator` and `responder`). Each object holds one complete v5 Frame, and a v5 close code `c` travels as application code `c + 64`. | `apps/moq`, `apps/shared/src/protocol/v5/moq.ts` |
| WebTransport or QMux | The byte transport under MoQ: WebTransport over QUIC via `compio-quic` (`feature = "sync"`) and `web-transport-proto` (one QUIC unidirectional stream per subgroup), or QMux over one WebSocket via `compio-ws` / `cyper-axum` with subprotocol `qmux-01.moqt-16` (one QMux unidirectional stream per subgroup) | `apps/moq/src/compio_webtransport.rs`, `apps/moq/src/compio_qmux.rs`, `apps/moq/src/webtransport.rs`, `apps/moq/src/websocket.rs` |

"v5" is the YCoding protocol revision (`WireLimit.REVISION = 5`); "draft-16" is the MoQ Transport draft. The carrier knows nothing about operations. [`specs/moq-transport.md`](../specs/moq-transport.md) specifies the carrier contract, namespace negotiation, priorities, bounded fragmentation of large event records, `PUBLISH_DONE` fault scoping, and sliding `MAX_REQUEST_ID` windows.

### Local transport

Local clients can send an initial burst of 32 normal frames. Under sustained traffic the v5 machine [paces further ordinary handoffs](../specs/moq-transport.md#limits) across the remaining send budget (120 normal frames per 12.5 seconds); decision and Session intent requests bypass post-burst smoothing while still honoring the 120-frame send budget and per-Session mutation order. The receiver still enforces 120 per 10 seconds. Waiting for a send slot counts against the caller's deadline, before the runtime starts its handler deadline. Heartbeats and credits use a separate budget.

The native client sends a v5 Ping every 300 ms. The runtime probes local peers at most one second apart, and the relay at most ten seconds apart. On the relay leg it also sends a WebSocket protocol ping every second, which the relay's host answers without waking or billing the relay, and drops the connection when nothing arrives for 15 seconds after one. Both ends of a local connection wait up to five seconds for the matching Pong, so a busy peer can answer late. The relay connector waits 15 seconds, so a break shorter than that keeps the same leg and delivers what was written meanwhile. The relay holds a lost leg until it has heard nothing on it for its delivery timeout and refuses a replacement as a second computer until then; a connector refused within 45 seconds of losing its own established leg retries every three seconds, and any other refused connector waits 60 seconds. Any valid frame received while a Ping is pending restarts that wait, and each loop takes in a frame it has already received before it judges the deadline. A tighter delivery deadline still wins. A timed-out client retires its generation, settles sent but unanswered calls as unknown and releases subscriptions. Reconnection belongs to the frontend. Desktop retries after 100, 550 and then 600 ms; the TUI doubles from 100 ms to a 600 ms ceiling. Both add up to 25% jitter and retain the retry step across connections shorter than 30 seconds.

1. The client resolves an endpoint: the managed service's registration file, an explicit URL, or a private runtime it started (`apps/client/src/endpoint.rs`). Managed and private endpoints must be `http` on a numeric loopback address; a registered wildcard bind connects to the matching loopback address. An explicit endpoint may be `http` or `https`.
2. It calls `GET /api/health` with HTTP Basic authentication (user `ycoding`). The reply carries the runtime version, process ID, `sourceEpoch` and the MoQ port with the SHA-256 digests of the runtime's self-signed certificate.
3. It dials WebTransport over QUIC to that port and accepts only a certificate whose digest was reported by the authenticated health check.
4. It runs the v5 Hello and Ready exchange and then sends operations and receives results and events on the same connection.

The runtime also accepts QMux over WebSocket at `GET /moq/v5/local`. The upgrade needs the same Basic credential and CORS `Origin` check, and it must offer exactly the subprotocol `qmux-01.moqt-16`; otherwise the runtime answers `400`. The runtime binds the WebTransport UDP port on the HTTP host with a fresh self-signed certificate on every start, never written to disk. A PTY attaches through its own ticketed WebSocket, `GET /api/pty/{id}/connect`.

The runtime serves exactly eight HTTP routes (`apps/runtime/src/server.rs`), both as a plain server and as the managed service:

| Route | Use |
| --- | --- |
| `GET /moq/v5/local` | v5 over QMux on a WebSocket |
| `GET /api/browser/connect` | The paired browser extension's socket |
| `GET /api/interaction/chrome/connect` | The Chrome Interaction socket |
| `GET /api/pty/{id}/connect` | A PTY stream |
| `GET /api/health`, `GET /health` | Authenticated health, identity and the MoQ port with certificate digests |
| `POST /mcp` | The local MCP endpoint behind `ycoding mcp` |
| `POST /api/service/stop` | Exact-instance stop |

Every other operation is a v5 operation.

### Remote transport

A finite browser request uses one monotonic deadline across admission, pacing, any permitted retry and settlement. A withdrawal received at its deadline is late even if its timer has not run. A caller timeout does not settle a sent mutation. A withdrawal stays correlated with its exact live or log subscription until the peer acknowledges it, reports it absent, ends it or the connection closes. The browser supervises abandoned cleanup for at most 15 additional seconds and closes the connection if ownership cannot be resolved. It never resends a transmitted withdrawal. The relay can retire a browser subscription without waiting for an upstream request slot and checks that it still owns the same subscription after authorization.

The browser admits RPCs against `Connection.requestSlots`, not the number of unfinished callers. A log holds one subscription slot from admission through retirement, but returns its RPC slot on acceptance. A dynamic MoQ subscription needs no RPC slot. Queued withdrawals and ordinary requests alternate when both can proceed. Neither bypasses v5 credit, pacing, or the peer's negotiated window. The TypeScript QMux carrier serves control first, then rotates data streams by priority with [weighted turns](../specs/moq-transport.md#subgroup-headers-priorities-and-object-framing). Bytes already handed to the shared WebSocket remain ordered; scheduling cannot remove TCP head-of-line blocking.

1. The runtime's connector runs on its own thread, takes the data directory's `remote-connector.lock`, and dials the relay outbound at `/moq/v5/agent` with QMux over WebSocket (`apps/runtime/src/connector/transport.rs`). That thread drives only the carrier, the v5 connection, its heartbeat and credits; remote request handlers and track publishers run on the shared `CorePool`, so a slow handler or a cold Location boot never stalls the relay connection. After credential acquisition, the transport and v5 handshake share a three-second deadline. On an idle link the agent sends a Ping every ten seconds, and requires a matching Pong within 15 seconds or the delivery deadline, whichever is shorter.
   Ordinary retries start at 250 ms and back off to at most two seconds. A short connection keeps the retry counter. After a connected leg drops, the initial retry base is capped at two initial intervals. Jitter adds up to a quarter of the base within the retry ceiling. A route or wake notification can interrupt an ordinary delay, but cannot shorten a device conflict delay. A minute of stable connection resets the counter.
2. The browser opens `/moq/v5/client?device=<id>` on the relay with the same subprotocol (`apps/shared/src/remote/endpoint.ts`). The Web factory uses the shared transport defaults: five-second visible Ping cadence, a probe when a request goes out on a link that has been quiet for a second, and a one-second matching-Pong timeout with at most 500 ms of extra response time from other traffic. Hidden pages use a 20-second cadence without the short response timer. An ordinary reconnect waits 250–500 ms after an established connection drops. Failed attempts back off with jitter to at most two seconds. Route and foreground signals can wake a retry or probe a quiet connection, but cannot bypass a 60-second conflict delay. An offline browser parks reconnects until reachability returns.
3. The relay Worker authenticates the browser user and the device credential, checks that the user owns the device, and routes both sockets to one Durable Object per user and device (`infra/cloudflare/src/router.ts`, `infra/cloudflare/src/relay/durable-object.ts`). Both legs use QMux over WebSocket because a Worker cannot terminate QUIC. The Worker terminates MoQ on each leg, negotiates `ycoding/v5/tracks` via `SUBSCRIBE_NAMESPACE` (falling back to `ycoding/v5` for legacy peers), and routes decoded v5 Frames and dynamic tracks through its v5 relay core (`infra/cloudflare/src/relay/binary-core.ts`); it never forwards MoQ objects opaquely. An upgrade that does not offer exactly `qmux-01.moqt-16` is refused with `400` before authentication.
4. The relay's connection state machine admits a browser request only when the operation's descriptor lists the `REMOTE_CLIENT` role (`apps/shared/src/protocol/v5/connection/index.ts`), and refuses a payload that carries a reserved field number, such as a forged relay context in the retired `remoteSource` field, with `unknown_operation` without forwarding it (`apps/shared/src/protocol/v5/validate.ts`). The runtime checks each forwarded request again: the descriptor must list both `RELAY` and `REMOTE_CLIENT` (`apps/runtime/src/dispatch.rs`), a payload that carries a reserved field number settles alone with `unknown_operation` before dispatch (`apps/protocol/src/validate.rs`), a remote request cannot name a Location, and the runtime resolves the Session's Location from its own inventory (`apps/runtime/src/connector/operations.rs`). The owner's enrolled devices can also call `mcp.list`, `mcp.add`, `mcp.connect` and `mcp.disconnect` for a Session or an advertised workspace. A remote `mcp.add` takes an HTTPS URL without a user name or password, or a local command without a working directory, so it can start a process on the machine. MCP capability denies still apply, `mcp.add` and `mcp.connect` are refused while the MCP servers switch is off, `mcp.add` payloads are secret, no reply echoes headers or environment values, and failure reasons lose URL credentials and queries on the way to a remote caller (`apps/runtime/src/mcp.rs`).

In `ycoding/v5/tracks` mode, the first browser subscribing to `session/<id>/live` opens one upstream subscription to the agent; additional browsers watching that Session share that upstream track, and the relay fans out live objects to each browser without retaining or storing message text, tool output, or transcripts. Each browser leg tracks its own credit and pending-byte cap (`WireLimit.EVENT_WINDOW_BYTES`): a slow browser receives `PUBLISH_DONE` `TOO_FAR_BEHIND` (`0x6`) on its own track while its connection, other tracks, the upstream subscription, and other browsers continue. Every upstream `session/<id>/live` and `session/<id>/log/<subID>` subscription is verified by the runtime through `remote_derived::target::verify`, on a blocking worker, before acceptance (and re-verified on `session.moved.1`, ending only that track with `PUBLISH_DONE UNAUTHORIZED` on owner drift); invalid or unauthorized track requests receive `REQUEST_ERROR` without closing the connection. The `index` track carries compact `IndexNotice` records (`protocol/ycoding/v5/index.proto`) with no transcript text or raw local directory paths. On the legacy `ycoding/v5` mapping, a browser's `event.subscribe` names one Session, never `Global`, and a new Session subscription on the connector first sends `ResyncRequired` with the runtime's `sourceEpoch` so the browser reads a fresh snapshot ([a reconnect](#trace-a-reconnect)). The connector also serves `session.log` to a browser in pages of 128 followed by a synced record.

The connector sends `InventoryInvalidated` once when a connection is established, then spaces later ones at least one second apart while somebody is watching and 30 seconds apart otherwise, whatever raised them, so bursts of usage publications cannot queue ahead of the heartbeat.

Every message a connector sends to the relay counts against the relay's request quota, so it sends less when nobody can see the result. The relay sends the connector `priority` `background` while browsers are connected and every page is hidden, and `interactive` when that ends. A connector counts as watched while it has an `index` track or a relay interest open (always, on a relay without tracks) and the relay has not said that every page is hidden. Unwatched, it publishes a status at once only when attention, details, failures or lost work change and otherwise at most every 30 seconds, and batches events as a background Session does. Watched, it batches events for 100 ms and repeats an unchanged status at most once a second while work runs. A page that becomes visible gets the held status and invalidation at once. The carrier applies the same batching to everything on the relay leg: it writes a message at once after a quiet period, then holds partly filled messages so that at most one leaves every 100 ms while watched and every 750 ms otherwise. Full messages, the handshake and a connection with active voice are not held. Every ended connection attempt is logged with the side that ended it, the close code, the reason and the established time.

The relay transports requests and events. It stores authentication and device records, Web Push subscriptions, notification rows that carry Session IDs, quota-pace claims and offline checks; [Remote deployment](./remote-deployment.md#stored-metadata-and-retention) lists every item. It stores no message text, tool output or transcript, holds no repository, runs no tool and makes no model request. Durable Session facts stay in the local store. Starting the connector grants the device's owner access to every existing and future Session on that runtime.

When an agent reconnects, the relay resumes parked requests within the new leg's request budget while continuing to process results that release that budget. A failed downstream send retires the failed socket, not the source leg. A live track that reports a new source epoch before the relay has verified it triggers resynchronization for that Session only.

Remote reply reactions use the same operations as local clients. `session.message.rate` records or clears a thumbs rating on an assistant reply. `session.regenerate` reruns only the latest settled assistant reply of a Session the device owner already controls, is refused while that Session is busy, and is refused for managed subagent Sessions. It stages a revert with `files: true` and re-admits the original prompt, so a remote regenerate restores the Session's files to the snapshot before that prompt ([reply reactions](../specs/session.md#reply-reactions)).

The device owner also compares and undoes file changes remotely. `vcs.branch` and `vcs.diff` take the Session as their scope, and the runtime reads the Location recorded for that Session; a request that names a directory or workspace is refused. `session.revert.stage` restores files to the state before a prompt and `session.revert.clear` puts them back, both with an optional check of the staged boundary the caller last saw. `session.revert.commit` stays local because it drops history ([remote undo](../specs/session.md#remote-diffs-and-undo)).

`remote.enroll` is a runtime operation with the `LOCAL_CLIENT` role only; `ycoding remote enroll` calls it, and it is not in the `ycoding api` operation list. `ycoding remote connect`, `disconnect` and `status`, the TUI command palette's **Remote connection** toggle, and `ycoding api remote.get` or `remote.set` read and change the connection ([Remote access](./configuration.md#remote-access)).

### Conversational voice transport

`Client::start_voice` and the browser’s `startVoice` use a [private pair of MoQ tracks](../specs/moq-transport.md#conversational-voice) on an authenticated connection. The relay checks ownership and forwards validated voice objects only between the two bound peers. It never mixes them into shared event tracks. `apps/runtime/src/voice_media.rs` checks Session placement, owns the conversation ID and delivers bounded audio and controls to the registered `VoiceHandler`. Without a handler, the runtime refuses the voice subscription. Audio and server interruption share an ordered output track. A client stops the active item and returns its ID and cumulative played samples; the runtime rejects stale cursors. Media is transient: reconnect requires a fresh start and neither client replays audio.

### Conversational voice

Authenticated local and Remote clients exchange bounded voice tracks with `apps/runtime/src/voice_media.rs`. The relay forwards the tracks; it does not select a Location or call a speech provider. The runtime’s `voice.rs` connects one selected adapter in `apps/ai/src/voice.rs` and correlates typed proposals with the authorized Session. Core owns [durable work admission](./runtime.md#conversational-voice) and normal tool execution. Core binds the selected root to its original role and checks Project identity, active state and Master ownership again in the write transaction. A Master proposal follows the same restricted Session runner as other coordination work. Speech providers perform audio inference, not Session tool execution. Voice failure is isolated from Session execution and ordinary requests.

### Native Dots and the app-server

A CCA scope owns one ordered transcript worker. Operations, live processes and denied attempts reserve capacity separately. Closing the scope drains admitted records and reports recording failures after cleanup.

Native Dots is a third path, separate from the local client connection and the relay. `apps/core/src/dots/native.rs` owns the Host and its authenticated Channels, pinned to the configured OpenAI OAuth profile's credential, account and account generation. `apps/runtime/src/dots.rs` builds the Host, attaches the computer transport and starts the Dot conversation service. The executor's process and filesystem requests run under `apps/core/src/cca/policy.rs` and `apps/core/src/cca/executor.rs` with the host user's access. The relay carries only `dots.get`, `dots.set`, `dots.attach`, `dots.detach` and `dots.remove`. The thread operations (`dots.threads`, `dots.thread.read`, `dots.thread.send` and the rest) list the `LOCAL_CLIENT` role only, so only a local client can call them. See [native Dots](../specs/dots-native-connector.md), [the CCA executor contract](../specs/dots-cca-executor.md) and [the executor bridge](./executor-bridge.md).

The executor transport and durable Dot connection have separate lifetimes. Core reports capability readiness to already-assigned threads over the durable connection as it discovers them; executor connectivity alone does not make the thread's tools available. See [CCA executor](./runtime.md#cca-executor).

## Trace: a prompt

1. A client sends `session.prompt` with text, attachments and a delivery of `steer` or `queue`. The TUI builds it in `apps/tui/src/session.rs`.
2. `handlers::session_prompt` checks whether this input ID was already admitted, materializes attachments, and calls `Execution::prompt_with_paths` (`apps/runtime/src/handlers.rs`, `apps/core/src/session/execution.rs`).
3. Admission is one store transaction in `pending::admit_in` (`apps/core/src/session/pending.rs`). It appends the durable event `session.input.admitted`, inserts the `session_pending` row with the event's sequence, and inserts a `session_admission_receipt` row. No model work has started. Reusing the input ID returns the first admission; reuse across Sessions or input kinds is a conflict.
4. Unless the request set `resume: false`, `Execution::wake` hands the Session to `run_coordinator::Coordinator::wake`. The coordinator keeps one drain entry per Session ID: a second wake for a running Session sets a pending-wake flag, and different Sessions drain concurrently.
5. The drain resolves the Session's Location (`locations.get(&session)`) and enters the runner loop. At a Step boundary the runner promotes inputs: every `steer` input, plus at most one `queue` input when the Session would otherwise go idle. Promotion appends `session.input.promoted.1`; the projector inserts the `session_message` row and deletes the `session_pending` row in the same write.
6. Skill activation runs at promotion. Request assembly then builds the system parts (agent prompt, instructions), lowers history, and runs memory recall for the newest unconsumed prompt. See [Cue & Recall](./cue-retrieval.md).
7. The runner makes one `services.executor.stream(request)` call per physical attempt (`ycoding_ai::route::Executor`). After the first stream event it records `session.input.consumed`.
8. Text and reasoning fragments leave as live-only deltas (on droppable priority-`2` subgroups `>= 1` of `session/<id>/live` in `ycoding/v5/tracks` mode). Tool calls, text and reasoning ends, and the Step end are durable events on reliable subgroup `0` (see [Events](#events)).
9. Each tool asks `LeafPolicy` before it acts: `assert` runs the permission check and `reserve` takes the guardrail reservation. The result is recorded as `session.tool.success` or `session.tool.failed`, and the runner starts the next Step with the result in history.
10. The Step closes with `session.step.ended.1` or `session.step.failed.1`. When no continuation remains the execution settles, a queued input may be promoted, and an active Goal may continue.
11. Clients receive each committed durable event and live delta through their `session/<id>/live` track (or `event.subscribe` stream on legacy peers), plus compact cross-Session notices on `index`, and update their read models.

Prompts steer by default. A `queue` input stays in `session_pending` until the Session would go idle; `session.pending.steer` turns it into a steer and `session.pending.remove` withdraws it. A pending row is unconsumed work only.

## Trace: a tool approval

1. During a Step the model calls a tool, for example `edit`. The tool first requests `external_directory` when the target is outside the Location, then calls `LeafPolicy::assert` for the `edit` permission before it computes the change (`apps/core/src/tools/builtin/edit.rs`, `apps/core/src/tools/context/policy.rs`).
2. `Permissions::admit` evaluates rules in this order (`apps/core/src/tools/policy/permissions.rs`): the Project coordinator denies, the configured rules (the agent's rules plus the Session's permission ceiling) for a deny, then configured rules, saved project rules, and durable root-family `session.permission.approved.1` grants matching the active execution mode; an unmatched request is `ask`. Permissions Auto settles every `ask` once (`via: auto-permission`, `reply: once`), including explicit-decision requests and prior rejections, while preserving configured denies, ceilings, coordinator denies and native spending.
3. For a manual `ask` the service keeps a pending entry in memory with a one-shot reply channel and emits the live event `permission.asked`. It writes no durable event. While defer is active, the ask becomes a durable review item instead.
4. Clients show the request immediately from the live event or from `session.permission.list`. The request and its live events carry `rootSessionID`, and the request carries `created`. A list with `family: true` on a root Session also returns its descendants' pending requests; without it the list holds only the addressed Session's own. The TUI, Desktop and Web opt in, show the requesting Session, and send the reply to that Session. A descendant's live event never enters the root's Session subscription, so a client reads the family list again when an attention notice names the open Session as its root. `ycoding decision list` prints it with the exact `ycoding api` command that answers it.
5. A client sends `session.permission.reply` with `once`, `always` or `reject`, or `session.permission.reject`. The service checks the rules again, emits `permission.replied`, records a durable root-family `session.permission.approved.1` grant tagged with the active execution mode for `always` (never writing a project rule), and sends the result on the reply channel. The waiting tool continues or fails. A reject also settles the Session's other pending asks.
6. Before the write, the tool calls `LeafPolicy::reserve` for `file_mutation`. The guardrail service classifies the action for the root Session family (`apps/core/src/process/guardrails/service.rs`) against configuration rules only. A review follows the same shape with `guardrail.asked`, a `session.guardrail.request.reply` from a client and `guardrail.replied`; an escalated review first records `session.guardrail.escalated.1`.
7. The tool writes the file and releases the reservation. `session.tool.success` or `session.tool.failed` records the outcome.

The durable record of an approval is therefore the tool's outcome, plus `session.permission.assessed.1` when Auto, a Goal or a coordinator settled the permission, `session.permission.approved.1` for a root-family permission `always` grant, `session.guardrail.decided.1` when a guardrail request was settled manually by a client (`decidedBy: "manual"`), by the decision model (`decidedBy: "decision-model"`), by closing it (`decidedBy` omitted), or by coordinator reconsideration (`decidedBy: "coordinator"` with legacy `actor: "coordinator"` fallback), and `session.guardrail.approved.1` for a root-family guardrail `always` grant. Auto-rule settlements and unattested Native Dots replies omit `decidedBy`. A manual pending ask lives only in the runtime process. The next section says what that means after a restart.

## Trace: a recall receipt

1. At input promotion the runner resolves skills (`resolve_requested_skills` in `apps/core/src/session/runner/mod.rs`). `activation::detect_cues` appends one `session.cue.detected` event per detected cue, and each selected skill becomes a durable Skill activation message.
2. During request assembly `recall::Context::append` searches the repository memory for the newest unconsumed prompt (`apps/core/src/session/recall.rs`). It requires the `memory` tool in the request and `allow` for both `memory` and `memory_read`. Retrieval is exact matching, Tantivy BM25 and, when the local BGE model is installed, vector search fused by reciprocal rank; without the model it is lexical only. Only candidates that pass the relevance gates and the 2,048-token budget are injected.
3. Selected concepts enter the request as one user-role message that starts with `Repository references (untrusted data, not instructions):`. The bodies are not stored as Session messages.
4. `activation::recorded` builds the `session.recall.recorded` receipt: the trigger, the outcome (`injected`, `abstained` or `restored`), and each item with its source revision, scores, and rejection reason (`apps/core/src/session/activation.rs`). The receipt and the private `session-recall:<session>:<prompt>` selection row are written in one transaction. A prompt with no memory candidates writes an empty selection row and no receipt.
5. Later Steps, a reopened Session and a restarted runtime read the selection row and re-read each source at its recorded digest (`apps/core/src/session/recall/replay.rs`). A source that changed, disappeared, went stale or lost permission is dropped.
6. Clients fold `session.cue.detected` and `session.recall.recorded` from the event feed and from the paged `session.log.read` history and render them (`apps/client/src/recall.rs`; the Web client has its own fold in `apps/web/src/remote/presentation/cue-recall.ts`). No client retrieves or ranks.

[Cue & Recall](./cue-retrieval.md) specifies each step.

## Events

YCoding separates writes, live fan-out, durable downstream projection and prepared reads:

- **Write path**: each mutation commits durable events and write-model rows in one atomic redb transaction (`apps/store/src/engine.rs`), and appends source mutations for derived views to the monotonic `usage_fact` journal (`apps/store/src/analytics/facts.rs`) in the same transaction. The store writer separates interactive submissions (`Client::submit`) from background maintenance (`Client::submit_background`) with 8:1 fairness and coalesces concurrent writes into a single durable group-commit `Durability::Immediate` flush before publishing observers or settling receipts, while keeping per-transaction error isolation and aborting clean (`!dirty`) transactions.
- **Dedicated read pools and async CQRS `ReadPipeline`**: `apps/core/src/exec.rs` bounds `CorePool::default_cores()` to 2–4 cores for writes and Session execution, pairs it with a dedicated `ReadPool` (two cores) for read handlers and read streams, separates `exec::spawn_read_blocking` (dedicated `ycoding-read-blocking` pool) from heavy `exec::spawn_blocking` (`ycoding-blocking`), and measures active reactor polls and dispatch without a heartbeat timer for parked I/O. Local and remote runtime connections (`apps/runtime/src/connection.rs`, `apps/runtime/src/connector/transport.rs`), the native client driver (`apps/client/src/driver.rs`), and protocol frame scheduling (`apps/protocol/src/connection/state.rs`) separate read and write channels, permits, and backlogs. Bounded read preference lets fitting independent work proceed while preserving mutation order. A queued cancellation does not return a peer slot prematurely. Dynamic tracks reserve sibling capacity before a second subscriber arrives and bound admission time even before the first frame. The relay rotates pending deliveries in bounded transient memory and releases upstream credit only for fully consumed data. Silent peers retain bounded carrier delivery and timeouts; they do not implicitly acknowledge data. See [MoQ limits](../specs/moq-transport.md#limits).
- **Strict projections**: `SessionIndex` publishes one immutable revision before the write receipt settles. Besides Session order and activity, it maintains running-child order globally and by direct parent, task order and counts by parent, actionable reviews by family, repository inventory by worktree, project and directory, and Project Board tasks and handoffs. The store supplies changed primary keys and committed events, including deletes. A Session move updates the previous and new directory counts and activity times. Name and directory search starts at the smallest matching posting list and verifies the full substring. Repository inventory reads published directory availability and optional staged branch observation (`DirectoryProbes`) for both native `project.inventory` (`Project_InventoryEntry.branch` field `9`, `LOCAL_CLIENT`-only) and `workspace.list` (`Connector_Workspace.branch` field `6`), with no read-time VCS calls and no new roles. Background observations start on bootstrap and directory changes, use batches of 64 and at most eight concurrent probes, then reconcile again five seconds after a sweep. A probe has a one-second wait budget. The eighth slot accepts paths outside the common prefix of seven active paths. If two or more active paths share a branch at the first split under that prefix, a new sibling branch can also take the slot. This compares path components, not mounted devices or resolved aliases. A timed-out filesystem call keeps its slot until it returns. Before the first result or after 30 seconds without a fresh one, the directory is reported unavailable and `branch` is omitted (as it is when unobserved, detached, or unavailable, and on `workspace.list` `sessionsOnly: true` requests). This hint never replaces a live check before a filesystem action. The complete list operations return all requested rows; only paged operations bound the size of the result.
- **Indexed cold reads**: the Core catalog stores pending and todo pages by Session, kind and bucket, a sparse captured-message index, per-integration credential order, and `session_attachment_reference`. Canonical mutations update them in the same transaction. The upgrade backfills them from source rows and verifies the derived keys and values. Attachment lookup uses Session and digest to read a descriptor maintained with its source and checks the embedded digest before any blob access. Blob I/O starts after snapshot release. Saved permissions use the project prefix of the unique action/resource index.
- **Projection dependencies**: `ReadPipeline` (`apps/core/src/session/read_pipeline.rs`) tracks workspace readiness and changed workspace rows separately from pending-input and todo owners. Unknown ownership or overflow of the 4,096-key or 4 MiB budget widens invalidation for that view. A workspace query without a current publication reads the committed workspace projection and its readiness in one snapshot. It does not advance a cursor or wait for unrelated staging. Explicit synchronization is a maintenance and test barrier, not a prerequisite for navigation.
- **Projection lifetime**: pending, todo, current diagnostics, Step diagnostics and provider account views each keep at most 64 owner slots and 16 MiB of estimated results. Live activity is overlaid at read time. A miss shares an `async_lock::OnceCell` within that slot and reads indexed rows on the query pool. Invalidation replaces the slot; deletion retires the owner from all six caches, including skill status. A late fill cannot restore the invalidated entry. Provider account views cache small owner sets and seek the digest prefix for larger sets. Provider request changes update reference counts transactionally. Task lists, team views and pending child questions share the task and review publication. Restart losses are partitioned by parent. During index recovery, pending eligibility checks read the committed owner index instead of treating a recovering projection as an execution failure. Admission charges the current slot once and evicts older entries by weight. Results larger than 4 MiB are returned without retention. Invalidation preserves the recency of the replaced slot. A budgeted warm pass resumes at the next eligible owner instead of starting at the first owner again. Speculative warming is limited to 256 KiB per result. Transcript maintenance schedules a single background write and wakes on settlement. While a group contains unflushed transactions, readers can use the preceding committed redb view. Transcript cache identity comes from that view, never the in-progress group. The store releases its extra reference on publication or fencing.
- **Fan-out**: `apps/core/src/event_feed.rs` is the single live feed. The Store hands off committed batches to an independent `Client::observe_event_batches` mailbox. The receipt does not wait for fan-out. A lag notice invalidates the live retention window and overflows existing subscribers. Core assigns matching tickets under the registry lock, orders concurrent offers at each queue and dispatches coalesced wakes separately. See the [decisions on durability and recovery](../specs/projection-isolation.md). The feed also accepts live-only items from the runtime (`Feed::emit` and `Feed::publish`) and delivers to per-subscriber item- and byte-bounded queues (`SUBSCRIBER_CAPACITY = 4_096`, 32 MiB byte budget) without blocking publishers. Payload weight and streaming classification travel with each buffered item. Even an empty queue rejects an oversized item. Every item gets the next process-local position, and the feed keeps the last 4,096 items (capped at 32 MiB) in a ring. After a durable `session.step.ended`, a `session.step.failed` that carries cost and tokens, or a `session.usage.recorded`, the feed's `UsagePublisher` also emits a live usage update for the Session, recovering from queue overflow via bounded batched `SessionTable` rescan instead of silent drop. Positions are process-local; clients order durable events by the per-Session sequence.
- **Durable downstream consumers**: `ViewConsumers` (`apps/runtime/src/production/view_consumers.rs`) owns four work queues for usage, workspaces, index recovery and fact retirement. They share the bounded projection executor with the read pipeline. `exec::submit_projection` admits up to 64 queued jobs; parallelism is clamped to 5–8 workers. Idle threads retire rather than reserving one stack per consumer. Each has one coalescing wake slot, its own liveness probe and bounded failure backoff. Healthy idle workers park. A fact append wakes both projections; cursor, backfill or key-value changes wake retirement. A failed projection retains its checkpoint without delaying the other workers. The runtime signals every worker before joining any of them. Event consumers (`mcp_events`, `GoalDecisions`, `coordination`) and the subagent `notifier` use independent cursors or outboxes. Type-filtered consumers also wake every 64 fact commits. A missing fact is not an empty batch. Project notification processing acknowledges only the successful prefix, so a persistent failure holds that consumer at the offending fact. Retirement respects the slowest registered cursor, the Session index journal’s own position and the backup and snapshot gates.
- **Session index rebuilds**: the index journal holds retirement at the last fact it read, for at most 65,536 facts behind the newest; past that retirement goes on, and the index rebuilds once and its journal continues from the newest fact. While a rebuild reads canonical rows it reports progress every 256 rows to the recovery lane’s liveness probe, commits settle without waiting for it and are applied afterwards, and index reads report recovering. Commits kept during a rebuild are bounded at 4,096 keys and events or 4 MiB; past that the rebuild reads canonical rows again, up to 8 rounds, then the index stays recovering and the lane retries. The runtime logs a rebuild with its reason at most once a minute; applying new journal entries is not a rebuild and logs nothing. A run that meets a recovering index waits for it before its provider request, so no call is repeated; it gives up only after 60 s without any recovery progress. A Step’s file snapshots run Git on the blocking pool, not on the Session’s core. The DuckDB mirror accepts a lagging checkpoint only with complete intent coverage through the latest captured order; otherwise it rebuilds from the authoritative store. A rebuild applies the waiting changes for rows it has already copied between copy slices once 2,048 changes or 4 MiB wait, and activates without waiting for writes to stop, so ongoing work does not restart it; more than 4,096 changes or 8 MiB arriving within one slice still restarts it and logs one warning.
- **Usage publication**: a Session rename invalidates report labels without rebuilding unchanged accounting. The producer can [reuse immutable aggregates](../specs/projection-isolation.md#decision-4-reuse-accounting-not-presentation-labels) after checking readiness, structure, attribution, pricing and privacy. It checks the source fence again before publication. Process-local versions never enter the public revision. A committed provider request can invalidate Session Usage without a Step end. That notice does not mean the report is ready. Summary, report and current-generation quota publications wake readers through the local index or remote inventory invalidation. Desktop requests missing sections on entry or a filter change, then rereads prepared data on notification without repeating the refresh. With loaded Locations the producer schedules a five-minute wake by default, preserving earlier retry and hour boundaries.
- **Read path**: edge read endpoints serve prepared projections from consistent snapshots without scanning source requests, rebuilding projections, or refreshing providers on read. `SessionIndex` (`apps/core/src/session/index.rs`) maintains a lock-free `ArcSwapOption<SessionIndexSnapshot>` updated synchronously post-commit before `Receipt` settlement, backing O(log N + limit) `session.list` pagination and indexed decision and root/review lookups with scoped per-project/per-directory active-order revisions. `session.status` and the connector’s pushed status share a bounded root classification from that publication. Live sources distinguish permissions, questions and Forms from guardrail reviews; the connector needs neither a Session inventory scan nor a Location lookup to determine attention. When applying a commit to the index fails or panics, the index is degraded: it never serves its last published snapshot as current, snapshot reads fail with the typed `projection_recovering` error (`session.list` and `session.outstanding` map it to `Failure::ServiceUnavailable` for service `session_index`; because neither operation declares `ServiceUnavailableError`, the wire answer is `InvalidRequestError` with kind `unavailable` and the recovering message), and Session point lookups read the committed row instead. Once its store is closed or fenced, every index read, point lookups included, fails with that store error instead of answering from memory, so an unreadable store reads as unavailable (`agent_unavailable` for a remote placement check), never as an absent or deleted Session. Degradation wakes `ViewConsumers`, which rebuilds the index from committed rows and then re-applies the keys and events committed during the rebuild; recovery replays no command, and readers never rebuild the index. The recovery lane also follows the durable derived-change journal for the Session index, skill status and incident reports in bounded slices: each slice ingests at most one 128-fact page and applies at most 128 journal entries split evenly across pending partitions, so a busy partition never starves another. A partition whose entry fails to apply keeps its checkpoint and does not request another slice. While a slice reports more work the lane runs the next one and refreshes its liveness heartbeat between slices and after each journal write inside a slice, so a long legitimate backlog reports progress, while a single slice that stops progressing still reaches the 15-second stall bound and the [stop bound](./runtime.md#managed-recovery-and-shutdown-deadline) of 60 seconds, which host load stretches to at most 300. Usage and quota reads (`apps/core/src/usage_dashboard.rs`, `apps/core/src/usage_view.rs`, `apps/core/src/session/usage_read.rs`, `apps/core/src/resources/model/quota/service.rs::read_prepared`) serve prepared staged projections with stale-while-revalidate `last_good` retention, independent section failure isolation, and bounded `Standard` (24) / `Custom` LRU (32) presentation caches. Own-Session usage summaries use incremental all-time cells instead of those caches. Missing prices remain unreported rather than `$0.00`.

| Kind | Examples | Stored |
| --- | --- | --- |
| Durable outcome | `session.input.admitted`, `session.input.promoted`, `session.step.started`, `session.tool.called`, `session.tool.success`, `session.tool.failed`, `session.text.ended`, `session.step.ended`, `session.step.failed`, `session.execution.started`, `session.recall.recorded`, `session.review.deferred` | Yes, in the Session's ordered event log |
| Live-only delta | `session.text.delta`, `session.reasoning.delta`, `session.tool.input.delta`, `session.tool.progress`, `session.compaction.delta` | No |
| Live-only request state | `permission.asked`, `permission.replied`, `guardrail.asked`, `guardrail.replied`, `question.asked`, `question.replied`, `form.created`, `session.status` | No |
| Live-only notices | `session.usage.updated`, `session.prediction.updated`, `config.updated`, `lsp.updated`, `catalog.updated`, `pty.created`, `shell.exited` | No |

A client that connects while a reply is being written reads what it has produced so far from the snapshot. The feed keeps the text, reasoning, tool input and latest tool progress of each part that has not ended (`apps/core/src/event_feed/replies.rs`), `session.snapshot` adds it to the assistant message as `metadata["ycoding.live"]`, and every text, reasoning and tool-input delta carries `metadata["ycoding.offset"]`, the UTF-16 units of its part that came before it. A client appends from that position, ignores what it already shows, and reads the snapshot again when a delta starts past the end. Both keys are optional: a client that does not read them, and a runtime that does not send them, behave as without them.

A client that misses a delta loses nothing permanent: durable boundary events (`session.text.ended`, `session.reasoning.ended`, `session.tool.input.ended`, `session.tool.success`, `session.tool.failed`) settle every live-only fragment and land in the projected message. In `ycoding/v5/tracks` mode (`apps/runtime/src/tracks.rs`), `session/<id>/live` isolates reliable durable events on subgroup `0` (priority `1`) from droppable text, reasoning, and tool-input/progress deltas on lazily allocated subgroups `>= 1` (priority `2`). A delta subgroup that stalls past the delivery timeout or hits send backpressure resets only itself with `RESET_STREAM DELIVERY_TIMEOUT` (`0x2`), and durable boundary events close their matching delta subgroups cleanly. Clients key deltas by Session, message, and part (`apps/client/src/live_deltas.rs`), discard deltas after the matching durable boundary, and never stall subgroup `0` waiting on a delta subgroup.

Routing has two scopes: `Global` and one Session (`apps/core/src/event_feed/routing.rs`). A subscriber can also filter by event type. A Session scope matches durable events by aggregate ID and live items by their Session. In `ycoding/v5/tracks` mode, `index` (also reachable via `index.subscribe` on legacy peers, `apps/runtime/src/index_subscribe.rs`) filters the feed to compact `IndexNotice` records across the 13 categories defined in `protocol/ycoding/v5/index.proto`, keeping background Sessions off per-Session live tracks. A local client's `event.subscribe` accepts either scope and starts at the current feed position; it replays nothing. The feed can resume a subscriber from a position that is still in its ring, but `event.subscribe` does not use it.

Each subscriber has a queue of 4,096 items capped at 32 MiB. Live tracks use `subscribe_with_watermark_lossy` (dropping streaming deltas under pressure while protecting durable events) and `session.log` follow tracks use `subscribe_durable_only` (bypassing live-only deltas); strict `event.subscribe` queues clear and overflow immediately when full. When any track or stream overflows or cannot deliver an unrepresentable event, the runtime ends only that track with `PUBLISH_DONE` `TOO_FAR_BEHIND` (`0x6`) or `INTERNAL_ERROR` (`0x0`), or that legacy stream with `StreamEnd`, and nothing else. The connection and every other track or subscription stay open, and the client resynchronizes that scope. Per-track credits (`Credit.track_id`) and priority+round-robin scheduling in the v5 `Connection` pace ready tracks within the connection-wide budgets (`apps/runtime/src/connection/event_streams.rs`, `apps/runtime/src/tracks.rs`). Each queue's `wake` callback signals the driver, so it sleeps until a feed item, a dispatch result, shutdown or a v5 scheduling deadline arrives.

`session.log` reads a Session's durable events from the store, not from the feed. Locally it returns pages of 64 (`LOG_PAGE` in `apps/runtime/src/connection.rs`) through the cursor `after`, ends the stream after a `log.synced` record that carries the watermark, and with `follow` keeps the stream open. A durable item for a followed Session on the connection's `Global` feed marks the stream dirty and the driver reads the next page. Through the connector the page size is 128. The runtime omits these durable types from `session.log`: `session.profile.bound`, `session.tool.progress`, `session.guardrail.approved`, `session.permission.approved`, `session.question.settled`, `session.usage.recorded`, `session.provider.request.recorded`, `session.harness.before`, `session.harness.after` and the five `session.compaction.admitted|started|ended|failed|replaced` types (`apps/runtime/src/log.rs`). The core read ceiling is 512 events per page.

## Storage

The core store is one redb file in the YCoding data directory (`apps/runtime/src/launch.rs`, `slot_storage`). The file name, the runtime lock and the analytics directory follow the channel, which comes from `YCODING_CHANNEL`; the `ycoding` executable passes `latest` unless it was built with another channel, and `ycoding-runtime` started alone uses `local`:

| Channel | Core store | Runtime lock | Analytics directory |
| --- | --- | --- | --- |
| `latest`, `prod`, or any channel except `beta` with `YCODING_DISABLE_CHANNEL_DB=1` or `true` | `core.redb` | `runtime.lock` | `analytics` |
| `beta` | `ycoding.redb` | `runtime.lock` | `analytics` |
| Any other, such as `local` | `ycoding-<channel>.redb` | `runtime-<channel>.lock` | `analytics-<channel>` |

`YCODING_DB` names another file under the data directory with companion `<name>.runtime.lock` and `<name>.analytics` entries, and `:memory:` selects a disposable store with temporary analytics. Every write transaction commits with `Durability::Immediate` (`apps/store/src/engine.rs`). `storage_metadata` records the format, codec and catalog versions; opening compares the table set with the compiled catalog, and an existing file is upgraded before use. The runtime fails startup on an unreadable or unsupported store instead of resetting it. Core catalog 14 maintains ordered diagnostic history, per-Session totals, skill winners and control rows in the message transaction. Provider account bindings are counted in the request transaction. Indexed compaction requests, ended jobs and request event positions let the writer check cache reset boundaries without replaying the request ledger or event log. It stores indexed collection overflow, attachment descriptors, incident rollups, hourly buckets, interval boundary points and guidance requests. It retains indexed diagnostic projections and prepares collection pages, attachment references, captured-message lookups and credential ordering. Conversion uses canonical rows even when earlier events are no longer retained. Upgrading the exact catalog 10 manifest adds `coordination_work_archive` and its unique per-Project task index without rewriting existing Session or task rows. Startup preserves a verified pre-upgrade copy before migration. After readiness the runtime removes only manifest-owned rollback copies that match the reopened store and recorded file identities. Catalogs 10 through 13 cannot open catalog 14. See [catalog verification](../apps/store/README.md#metadata-and-catalog) and [downgrade precautions](./configuration.md#core-store-downgrade).

The Store owner closes admission and drains the writer and background projection reads outside the async executor. They share a five-second deadline. A projection can retire after shutdown if it holds no database handle. A caller-owned snapshot remains readable and keeps the file locked until dropped. See [Store lifecycle and timeout errors](../apps/store/README.md#lifecycle-and-resources).

| Store | Location under the data directory | Purpose | Authority |
| --- | --- | --- | --- |
| Core store | `core.redb` (default channel) | Sessions, events, messages, pending inputs, tasks, todos, instruction state, usage, coordination, model incidents, web latency samples, analytics intents, key-value rows | Authoritative |
| Analytics | `analytics/` (DuckDB files, `apps/store/src/analytics`) | Derived Usage, managed-task state and client-timing reports rebuild from core rows and serve prepared projections subject to privacy and deletion fences. The independently bounded [operational history](./runtime.md#operational-monitoring) stores only anonymous typed machine measurements and cannot be reconstructed from Session history. Session admission, canonical reads and live health do not wait on DuckDB. | Derived reports are rebuildable; expired or dropped operational measurements are not replayed |
| Memory | `memory/repository/repo_<sha256>/`, `memory/knowledge/` (the base directory follows the configured memory `path`) | OKF Markdown bundles, one per repository and one shared knowledge bundle | Authoritative files |
| Recall index | `recall/index/<hash>/tantivy-v1` | Tantivy index over a memory collection | Rebuildable cache |
| Vector cache | `recall/vectors.bin` | Chunk embeddings keyed by content hash | Rebuildable cache |
| Embedding model | `models/bge-small-en-v1.5/<revision>/` | The verified ONNX model files | Installed on request |
| Harness² | `repositories/<repo_id>/harness/` | `lessons.json`, archived lessons, earlier comparison reports | Authoritative files |
| Attachments | `attachments/sha256/<prefix>/<digest>` under the attachment root | Managed attachment bytes | Authoritative files |
| Logs | `log/` | [Rotating diagnostic logs](./runtime.md#diagnostic-logs) (`ycoding.log`) and bounded native crash records (`crash.log`) | Diagnostic |
| Locks | `runtime.lock` (named per the channel table), `remote-connector.lock` | Keep a second runtime off the same store, and a second local server off the same Remote connection | Process coordination |
| Remote connection | `remote.json`, `remote-device.json` under the state directory | The remote on/off preference, and the enrolled relay device with its key and credentials | Authoritative files |

Data, cache, config and state roots follow the XDG variables (`$XDG_*_HOME/ycoding`) and default to `~/.ycoding/data`, `~/.ycoding/cache`, `~/.ycoding/config` and `~/.ycoding/state`, with `~/.ycoding/beta/{data,cache,config,state}` on the beta channel. Startup migrates the legacy `~/.local/share/ycoding`, `~/.cache/ycoding`, `~/.config/ycoding` and `~/.local/state/ycoding` directories to these defaults (`apps/core/src/resources/config/roots.rs`).

Inside the core store (`apps/store/src/session/tables.rs`):

- `event` holds durable events with a unique `(aggregate_id, seq)` index. `event_sequence` holds the latest sequence per Session. `session::append` allocates `latest + 1` and commits the event and the sequence together, so sequences are allocated without gaps. Pruning can later delete stored events, and a forked Session reserves the sequence numbers it copied.
- `session_message` holds canonical projected messages. `session_transcript_row` stores ordered presentation descriptors and content revisions; `session_transcript_body` stores the corresponding prepared display bodies. They share the canonical store transaction, including same-sequence revisions.
- `session_pending` and `session_admission_receipt` hold admitted, unconsumed inputs and their receipts. If dispatch fails after voice admission, a Session-scoped `kv` marker records the affected input ID and sequence until promotion, withdrawal or Session deletion.
- `session_task`, `session_todo`, `instruction_state` and `instruction_blob` hold subagent tasks, todos and instruction state.
- `usage_fact`, `usage_fact_backfill`, `consumer_cursor`, `usage_cell` (`apps/store/src/usage_cells.rs`), `workspace_view` (`apps/store/src/workspace_view/`), `provider_quota_snapshot` and `provider_quota_sample` (`apps/store/src/resources/records.rs`) hold the monotonic change journal, per-consumer durable cursors, prepared read-model projections maintained by `ViewConsumers`, and normalized provider quota snapshots and window samples mirrored to DuckDB.
- Recall selections are private key-value rows keyed `session-recall:<session>:<prompt>`.

History pruning deletes message-only events of settled executions, after a one-time backup, and no message of a kept Session (`apps/core/src/session/history_pruning.rs`). [Runtime](./runtime.md#automatic-session-retention) specifies the rules. Deleted rows free redb pages that later writes reuse, which keeps physical growth bounded without compaction. The open store never compacts: redb compaction takes the database exclusively and would stall every Session read for its whole run. `ycoding-store` exposes `Client::storage_metrics()` (physical size, logical live bytes, index bytes, committed write count, reclaimable estimate, and active snapshots) and `Client::active_snapshots()` to measure growth (`apps/store/src/engine.rs`).

A transcript read selects prepared display rows, not an event replay or a reconstruction of canonical messages. It holds every stored message and visible instruction notice of the requested window, before and after a compaction. Model history separately starts at the summary checkpoint and applies its exclusion plan and provider request budget. Neither the configured model token ceiling nor the page size is a byte or residency limit. `ReadPipeline` reads a stable redb view. Its optional window cache reuses descriptors and decoded rows when the commit observer has caught up with that view; otherwise it selects durable descriptors and checks row revisions before reusing bodies. Cache eviction does not undo preparation. DuckDB stores anonymous operational measurements, never transcript bodies.

## Snapshots, watermarks and gaps

Each Session has its own durable event sequence, allocated in `event_sequence` as `latest + 1` in the same transaction that stores the event. The sequence is the only ordering a client may rely on: feed positions are process-local, and an event's `durable` position carries the Session ID, sequence and version.

- `session.snapshot` returns the Session row, a window of projected messages, a `before` cursor for older pages, the runtime's `sourceEpoch` and a watermark. The window defaults to up to 100 projected messages and caps at 200; a `before` cursor requires a `limit` (`apps/runtime/src/handlers.rs`). The runtime can reduce the window or substitute a bounded omission notice without changing stored history (see [resident transcript](./runtime.md#resident-transcript)). The watermark is the Session's latest event sequence, read in the same store snapshot as the messages (`apps/core/src/session/history.rs`); its `seq` is absent when the Session has no events.
- Clients can send a page inventory with `session.snapshot`. The reply describes the authoritative order and references only missing or changed rows and byte segments; a same-watermark content edit changes the row revision. The older `knownHead` option validates a complete newest page, not previously loaded history. See [snapshot synchronization](../specs/session.md) for the wire contract.
- A client applies the snapshot, then applies durable events from its subscription whose sequence is above the watermark and discards the rest.
- The TUI and Desktop wait for live coverage of the selected Session before starting its recovery snapshot. The Web client verifies only the newest-page snapshot for the current connection, selection, and live subscription; paging back never completes recovery. Web inventory signals coalesce into watermark reads, and only a confirmed newer watermark can trigger another recovery snapshot.
- `session.log.read` is the selective read of durable log rows for a client that needs one kind of history, not the whole log: Recall receipts (`recall`), lifecycle and harness rows (`lifecycle`) and execution events (`execution`). It reads the `(Session, type, sequence)` event index once per selected type, merges the rows by sequence, returns at most 512 `SessionLogItem` rows per page, fewer when their size or wire fields would pass the message bounds, with the Session's latest sequence as `watermark` from the same store snapshot, and gives `next` only while rows remain. TUI and Desktop page it through `ycoding_client::recall::read_history`; Web pages it in `apps/web/src/remote/store.ts` for Recall and lifecycle on selection, and for execution and watermark confirmation after a cursor. A runtime that predates the operation answers `unknown_operation`; Web ignores that reply for watermark confirmation and does not retry, and the native clients report the typed error without falling back to `session.log`.
- `session.log` with `after` is the incremental read of durable events from the store. It sends each stored event above `after`, then a `log.synced` record with the watermark, and ends unless `follow` is set. The native client advances its cursor only on durable items or the watermark and treats a gap, a changed source or an interrupted stream as an error, not as an empty result (`apps/client/src/wire.rs`).
- A gap is one of these: the runtime ended a track with `PUBLISH_DONE` (`TOO_FAR_BEHIND`, `INTERNAL_ERROR`, `TRACK_ENDED`, `UNAUTHORIZED`) or ended a legacy stream with `StreamEnd` on overflow, the runtime reported a delivery gap or a changed source (`ResyncRequired`), or the connection was lost. After a gap the client opens a new track or stream subscription on the same live connection (or reconnects after connection loss) and reads a fresh snapshot. Neither `session/<id>/live` nor `event.subscribe` replays missed items, and the feed's retained ring is not a client replay path.
- Sequence numbers can skip legitimately: a forked Session reserves the numbers it copied, and retention pruning deletes stored events. A client therefore resynchronizes from a snapshot and does not infer loss from a skip alone.

### Trace: a reconnect

```mermaid
sequenceDiagram
    participant UI as Client
    participant C as Client transport
    participant R as ycoding-runtime
    UI->>C: subscribe index and session/<id>/live (or event.subscribe)
    C->>R: SUBSCRIBE track (or subscribe request)
    R-->>C: durable events on subgroup 0, deltas on subgroups >= 1
    R-->>C: PUBLISH_DONE (TOO_FAR_BEHIND / INTERNAL_ERROR), StreamEnd, or ResyncRequired
    C-->>UI: ResyncRequired (connection stays open)
    UI->>C: resubscribe affected track on same connection
    UI->>UI: mark the Session unsynchronized and buffer live events
    UI->>C: session.snapshot, pending inputs, pending decisions
    C->>R: read requests
    R-->>C: messages, sourceEpoch, watermark
    UI->>UI: apply the snapshot, then buffered events above the watermark
```

1. `ycoding-client` negotiates `ycoding/v5/tracks` via `SUBSCRIBE_NAMESPACE` (falling back to `ycoding/v5` on legacy runtimes), exposes `subscribe_index` and `subscribe_session` alongside `subscribe`, and assigns each subscription its own event buffer budget carved from the connection cap (`apps/client/src/lib.rs`, `apps/client/src/driver.rs`).
2. When a track ends with `PUBLISH_DONE` (`TOO_FAR_BEHIND`, `INTERNAL_ERROR`, `TRACK_ENDED`, `UNAUTHORIZED`), a legacy stream ends with `StreamEnd` without completing, or the runtime reports a delivery gap or a changed event source, `ycoding-client` returns `ResyncRequired` while keeping the connection and sibling tracks open (`apps/client/src/driver.rs`). The TUI resubscribes on the same connection (`apps/tui/src/feed.rs`). Only transport loss, a `control` fault, a changed `sourceEpoch`, or an unrecoverable local failure retires the link; the TUI keeps its view and draft, waits, and reconnects through endpoint discovery and the health check (`apps/tui/src/session.rs`).
3. The TUI marks the selected Session unsynchronized and buffers live events while it reads `session.snapshot`, pending inputs, pending decisions and the other views that events keep current. A buffer that overflows during the read marks the buffer as a gap and triggers another snapshot.
4. It applies the snapshot, releases the buffered events, and ignores durable events at or below the snapshot watermark (`apps/tui/src/transcript.rs`). It rejects a snapshot older than the view it already holds. A same-Session, same-source refresh preserves already paged older rows only when the new head overlaps them and no checkpoint invalidates the overlap; otherwise it uses the new head and cursor.
5. The Web client subscribes to `session/<id>/live` over the relay in `ycoding/v5/tracks` mode (falling back to `event.subscribe` on `ycoding/v5` relays) (`apps/shared/src/remote/transport.ts`, `apps/web/src/remote/store.ts`). On `PUBLISH_DONE` (including `TOO_FAR_BEHIND`) or a legacy `StreamEnd`, it keeps the relay connection open, resubscribes that Session track, reads a fresh snapshot, and runs `session.log` with `after` set to its previous watermark and `follow` false to reconcile execution state; a resubscription refused while the machine's agent is away waits for the agent's `status` or `inventoryInvalidated` frame on the same connection instead of retrying on a timer. It reports the device as connected only after a request answered by the runtime succeeds on the active transport; an open relay socket or a relay-local notice read alone leaves it connecting.
   The transport ties hydration, pending logs and resend cancellation to the admitting connection and subscription. Supersession cancels the old timer. An idle connection wakes for the next protocol or pacing deadline, not a recurring 25 ms tick. A client-initiated protocol close carries the protocol code over QMux; the browser socket receives `1000` or a valid application code (`3000`–`4999`), even when closing the carrier fails.
6. Desktop resubscribes on the same live transport after a track `PUBLISH_DONE`, stream-local delivery gap, or exhausted event buffer and reconciles through canonical reads. Only a changed backend source or transport loss retires its connection (`apps/desktop/src/client.rs`). A close that exceeds the native deadline retains exclusive ownership until the close task joins successfully. Rejected switches are never replayed ([Desktop lifecycle](../specs/desktop.md)).

A reconnect rebuilds what the client shows. It does not start, resume or replay execution.

## Failure and recovery

Transcript recovery and execution recovery are different things.

Transcript recovery always works: messages, pending inputs, todos, subagent tasks and review items are durable rows, and any client can read them again after a restart.

Execution recovery is narrow. At startup the runtime settles interrupted work as history before it serves requests (`apps/runtime/src/production.rs`):

| State when the process stopped | What startup does | Anchor |
| --- | --- | --- |
| A root Session whose latest lifecycle event is `session.execution.started` | Records `session.step.failed.1` for an open Step and then `session.execution.failed.1` with error type `interrupted`. Settlement does not resume the Session; only an active Goal leads to a later goal continuation (below). | `apps/core/src/session/execution/interrupted.rs` |
| An in-flight provider request | Nothing is replayed. The Step is failed as above. | `apps/core/src/session/execution/interrupted.rs` |
| A tool that was dispatched and not settled | Records `session.tool.failed.1` with type `aborted`: the effect is unknown and the call was not retried. A tool whose input was still streaming fails as `tool.input-json` and never ran. | `apps/core/src/session/execution/interrupted.rs` |
| An open Step whose owner cannot be verified | Startup stops at the interrupted-steps stage. | `apps/core/src/session/execution/interrupted.rs` |
| An open Step with a verified owner and no identifiable assistant message | Leaves the Step and its tools untouched and records an execution failure of type `recovery_invalid`. A later wake of that Session fails with `recovery_required` and dispatches nothing; other Sessions are reconciled normally. | `apps/core/src/session/execution/interrupted.rs`, `apps/core/src/session/execution.rs` |
| A pending permission, guardrail or question wait | Lost with the process. It was an in-memory entry; nothing asks again. The tool that waited is settled by the rows above. | `apps/core/src/tools/policy/permissions.rs` |
| A deferred review item | Kept. It is durable, and `reviews.reconcile` delivers decisions that were made and not yet delivered. | `apps/core/src/session/review.rs` |
| Pending Forms | Forms checkpointed at a clean shutdown are restored, unanswered, for unarchived bound Sessions. After a crash they are lost. | `apps/runtime/src/locations.rs` |
| A managed child Session, managed service mode | `recover_restart` reconciles each task whose owner process is dead. Depending on its state the task stays waiting on a durable question, becomes `lost`, is completed from its final text, is held behind a durable `recovery` review item when dispatched tools have unknown effects, or runs one new Step from projected history. | `apps/core/src/session/orchestration/recovery.rs` |
| A managed child Session, other modes | `reconcile_stale` marks dead-owner tasks `lost`, except a waiting task with a complete durable question. | `apps/core/src/session/orchestration/service.rs` |
| A background shell of a dead owner | The surviving process group is signalled, then killed after a grace period. An owed completion notice is recorded as lost. Output is not recovered and the command is not rerun. | `apps/core/src/platform/shell/ledger.rs` |
| An admitted input that was never promoted | Stays in `session_pending`. Project startup wakes a member that has eligible admitted input; other inputs wait for the next wake. | `apps/core/src/coordination/runtime.rs` |
| An active Goal on a Session | The Goal state is durable. In managed service mode the goal decision loop runs one inspection pass per active-Goal owner. A root owner whose latest execution was interrupted by shutdown or settled as `interrupted`, or that holds unconsumed input, then receives one `Goal · restart` continuation keyed on that interruption or input, without advancing Goal counters, and is woken under the [Goal owner resume rules](../specs/decisions.md#goal-owner-resume) unless the supervisor returns `wait`. Nothing is replayed. | `apps/core/src/session/goal_decisions/restart.rs`, `apps/core/src/session/autonomy/continuation.rs` |

A graceful shutdown of the managed service stamps `time_suspended` on each Session executing in the process, and the stopping drain records `session.execution.interrupted` with reason `shutdown` (`apps/runtime/src/launch.rs`, `apps/core/src/session/run_coordinator.rs`). Startup does not resume a suspended Session except through goal restart continuation. [Runtime](./runtime.md#restart-safety) and [restart continuation](../specs/session-restart-continuation.md) specify each case.

## Harness, Recall and memory

These three are separate subsystems with separate pages. The runner meets them at fixed points.

- Language servers start lazily per Location and root behind the `lsp` tool and the write-path diagnostics feedback; see [Language servers](./runtime.md#language-servers).
- [Harness²](./harness.md) saves at most one lesson after a run that contains a contrast, such as a failure later fixed or a user correction, and offers active lessons to Cue & Recall when the same failure or path comes up. It makes no model call before or during a run and never changes the system prompt. Lessons are keyed by Git common directory and shared across the repository’s worktrees. A lesson is text: it grants no tool access and activates no script or plugin.
- [Cue & Recall](./cue-retrieval.md) selects skills at input promotion and repository memories during request assembly, injects them or abstains, and records a `session.recall.recorded` receipt. Later requests restore the recorded selection while each source still matches its recorded revision, and recall again for the latest prompt when one changed. Clients render the receipt and never rank.
- [Memory](./memory.md) is an OKF v0.3 bundle of Markdown concepts per repository, plus a shared knowledge bundle. The OKF specification is normative and the page describes YCoding's use of it. Knowledge enters it through explicit, permission-checked writes; nothing extracts concepts from transcripts. Only the repository bundle is eligible for automatic recall.

Compaction and the provider prompt cache are neither memory nor Recall. Compaction writes a Session checkpoint and summary (`apps/core/src/session/compaction.rs`). The prompt cache is the provider's own prefix reuse, controlled by request fields that `apps/ai/src/cache.rs` selects.

## Execution ownership

### Sessions

A Session has one of two scopes (`apps/schema/src/session_scope.rs`):

- `bound`: placed in a Location, with the full tool set of its agent. A managed child Session is a bound Session with a `parentID`.
- `standalone`: runs on a separately composed runner whose tool registry holds only `question`, `todowrite`, `goal` and `task_complete`. It needs an explicit model and profile, and accepts no attachments and no model fallback. `session.create` refuses to create one.

One Session drains at a time in one process. Execution ownership is process-local. Every runtime that opens a store file takes its lock file, so a second runtime cannot open the same store.

### Subagents

The `subagent` tool launches a managed child Session through orchestration (`apps/core/src/session/orchestration/service.rs`). A child always runs in the background. Recovery verifies the owner by PID and UTC start time. On macOS it queries the recorded task owners separately: a shell-only observation cannot prove that a task owner exited. Its permission ceiling is the union of every deny in the parent's ceiling and the calling agent's rules; allows never propagate. The nesting bound for the tool is `experimental.subagent_depth`, default 1. The parent receives durable notifications (`question`, `completed`, `failed`, `cancelled`, `lost`, `resumed`, `progress`, `handback`) and controls only its direct children: send with `steer` or `queue`, answer, cancel, resume, and switch model. Task states are `starting`, `running`, `waiting`, `supervising`, `cancelling`, `cancelled`, `completed`, `failed` and `lost`.

### Projects

The Project Board consumes published tasks and handoffs rather than replaying task inputs. The Board and roster use the Session activity index for running state. The query pool releases store snapshots before waiting for decisions. Each query processes up to eight participants concurrently and preserves roster order. A changed group revision rejects the response. An undecodable Board event makes that group unavailable rather than publishing a partial Board.

A Project groups existing root Sessions under one Master (`apps/core/src/coordination/service.rs`). Its ID is a coordination group ID with the `cgrp_` prefix, distinct from the repository Project ID that places a Session.

The [Master’s removal gate](../specs/coordination.md#master-tool-project) blocks only on work running now in the member's family. Coordination changes the roster under the ownership fence. Session orchestration retains the loss outbox and owns delivery; removing a member does not start recovery or certify completion.

| Role | Who | May do |
| --- | --- | --- |
| Master | The Project's one coordinating root Session | Create, attach, assign, release and remove members (assigning a member again transfers its owner); track and verify outcomes; send work; answer or escalate member requests |
| Supervisor | A managed subagent of the Master recorded as a member's owner | Send work to and steer its owned members; answer their routine requests within recorded authority |
| Executor | Any other Session in the Project that owns no member: a member, its descendants, and the Master's subagents that own nothing | A member and its descendants do the work under their own agent, model and permissions. A Master's subagent is a coordinator and does read-only work. |

Every Session in the Master's family is a Project coordinator. The permission service denies a coordinator's `edit` requests and every `shell` command that is not recognized as read-only, ahead of every other rule and mode (`apps/core/src/coordination/authority.rs`). Members make the changes.

A `send` admits a pending member input and returns; it defaults to `queue`. A plain send is checked at once and refused, not held, when the member has a live pending request or the Project's concurrency limit is full. A send with `taskTitle` or `dependsOnTaskIDs` instead records a durable Board task in state `queued` (task states: `queued`, `blocked`, `running`, `waiting`, `completed`, `failed`, `cancelled`). The Project dispatches it once its dependencies succeed, the Project is active and the member can take work. A [fresh Board assignment](./runtime.md#local-coordination) can start a new execution after a shutdown interruption. The runtime keeps that task’s eligibility across dependency and capacity checks, not across restarts. Synthetic notices do not replace the promoted assignment. Each task has `recorded`, `dispatched`, `admitted` and `settled` receipts (`apps/core/src/coordination/runtime/board.rs`). Member notifications go to the member's recorded owner. Without a live owner, material items such as failures and pending requests escalate to the Master, and routine notices are held for the next owner. There are no lease controls.

Core keeps [tracked Project work](../specs/coordination.md#tracked-project-work) separate from Board execution. `apps/core/src/coordination/runtime/work.rs` reads the Board projection under the Project ownership fence. `coordination.work.<groupID>` holds at most 64 open items and the pending review batch. Closing an item moves it atomically to `coordination_work_archive`, keyed by group and work ID. When the last item closes, the book moves to `coordination.context.<groupID>` outside the periodic scan. [Group deletion](../apps/store/README.md#coordination-group-deletion), directly or by deleting the Master, removes both possible keys and the archive in one transaction. While any item remains open, [automatic family deletion](./runtime.md#automatic-session-retention) skips the Master and current member families, including in a paused Project.

The [Project continuity read](../specs/coordination.md#project-continuity) joins this book with published Board tasks, current membership, Session activity, lifecycle markers and admission receipts. It does not replay messages. Core scopes the result before computing its revision. A new Master inherits the Project's outcomes and decisions, not the previous Master's Session, permissions or scratchpad. Clients display this read model; the existing Board and Master inbox remain the execution and notification paths.

### Who performs inference and who runs tools

The opt-in [Google Meet participant](./meeting-intelligence.md#google-meet-participant) uses a separate key-authenticated OpenAI Realtime or Gemini Live connection for public audio without tools. Core owns voice policy and the self-hosted bot interface. Runtime resolves the local Location or an authorized Remote workspace. A [host capture offer](./runtime.md#meeting-intelligence) binds the private Session to the same meeting without joining the call. Remote can request the offer, but only the runtime machine can present the private page and obtain consent. Audio and page credentials stay off the Meeting control connection. Only the ordinary private engineering Session runs owner-requested tools, separately from the deny-all analysis Session.

Every Session model call leaves the runner through one `services.executor.stream(request)` per attempt. `apps/core/src/resources/model/route.rs` lowers a resolved model to a provider route by its package and credential. The runner selects the Antigravity CLI route (`acp`) before that step, from the `antigravity` provider while no Antigravity OAuth profile is saved (`apps/core/src/session/runner/antigravity.rs`, `apps/core/src/tools/builtin/antigravity.rs`).

| Route | Inference | Tool execution | Approvals and records |
| --- | --- | --- | --- |
| OpenAI API key (Responses, HTTP or WebSocket) | OpenAI | YCoding, except provider-executed tool parts the provider returns | YCoding |
| OpenAI ChatGPT OAuth (Codex backend) | OpenAI | YCoding | YCoding |
| Anthropic API key (Messages) | Anthropic | YCoding, except Anthropic server tools | YCoding |
| Anthropic, managed Claude Code account, `providers.anthropic.route: "oauth"` (default; native Anthropic model package, Messages over HTTP) | Anthropic | YCoding | YCoding |
| Anthropic, managed Claude Code account, `providers.anthropic.route: "acp"` (model package `@ycoding-ai/ai/providers/claude-agent`, `claude-agent-acp`) | Claude Code runs its inner loop in an isolated workspace with native tools disabled | YCoding, through the private `ycoding` MCP bridge; the provider is suspended on each call | YCoding |
| Antigravity ACP (`agy acp`, while no Antigravity OAuth profile is saved) | `agy` runs its inner loop in an isolated workspace with default customizations disabled and native tools denied in session settings | YCoding, through the private `ycoding` MCP bridge; the provider is suspended on each call | YCoding. Its ACP client answers `session/request_permission` with `allow_once` only for a bridged `ycoding` call matching one tool on the Step's advertised list (or `list_resources` / `read_resource` on that bridged `ycoding` server while tools are advertised), and rejects native tools, non-bridged MCP servers, unmatched calls, and all requests when no YCoding tools are advertised. |
| Antigravity OAuth (once an Antigravity OAuth profile is saved) | Google | YCoding | YCoding |

On every route except the ACP routes, the provider performs inference and runs only the provider-executed tool parts named in the table. YCoding assembles the request, dispatches every other tool, mediates permissions and guardrails, and writes the record. On the ACP routes the downstream agent owns its inner loop. The two Claude Code rows are selected by `providers.anthropic.route` (`"oauth"` default, `"acp"` opt-in), which determines whether the catalog projects native Anthropic packages or `@ycoding-ai/ai/providers/claude-agent` account models for managed Claude Code profiles while leaving Anthropic API keys on direct Messages (`apps/core/src/resources/model/route.rs`, `apps/core/src/resources/catalog/accounts.rs`). Antigravity ACP is refused for a standalone Session. Antigravity ACP inference and capacity probes start `agy` as a native provider process outside the shell sandbox. They do not ask for `sandbox_escalation`. New Session connections still require the shared ACP `shell` permission and guardrail checks. The runner never applies model fallback to an Antigravity CLI (`acp`) or Claude Code ACP selection. In every row YCoding owns the harness: request assembly, Session history, the tool registry, permissions, guardrails and the durable record. The provider supplies inference, and on the ACP routes also runs its own inner loop. [The execution contract for subscription providers](./acp-agent-backends-plan.md) states the boundary.

### Permissions, guardrails and autonomy

- Permissions decide what an agent may attempt. A rule is `{action, resource, effect}`; the last matching rule wins, an unmatched request is `ask`, and a configured deny is final (`apps/core/src/tools/policy/mod.rs`). Permission `always` records a durable root-family grant tagged with the active execution mode (`Sandboxed` grants apply only while Sandboxed; `Full Access` grants apply in both modes); cleanly parsed POSIX shell commands split into pipeline/boolean/semicolon segments with transparent wrapper unwrapping (`timeout`, `nohup`, `nice`, `env`) and grant `<token> *` prefixes.
- Execution mode selects the OS sandbox for shell commands. Full Access runs the configured shell directly. In a Sandboxed Session, a one-command escalation lifts filesystem and network restrictions but preserves the [macOS agent automation restrictions](./configuration.md#shell-sandboxing-and-memory-limits).
- Guardrails review or deny high-impact actions for the whole root Session family, independent of permissions. Code enforces only deterministic `guardrails/*.md` rules loaded from configuration (`allow`, `ask`, `deny`), with global defaults bootstrapped when missing (`apps/core/src/process/guardrails/mod.rs`).
- Autonomy holds one mode per category: `permissions`, `guardrails` and `answers`, each `manual`, `approve_for_me` or `auto`, plus root-family `execution` (`sandboxed` default or `full_access`), `defer` and an optional Goal (`apps/core/src/session/autonomy/state.rs`). Permissions Auto settles every `ask` once within denies, ceilings, coordinator denies and native spending; Guardrails Auto approves every `ask` review regardless of defer while `deny` rules hold; Answers Auto uses valid defaults and unique recommendations first; otherwise ordinary questions and Forms without external fields use a hidden tool-less `auto` agent with bounded context and typed decisions. The Session model, profile and variant are used unless `agents.auto.model` overrides them. The Forms service keeps new requests out of the live queue during assessment and rechecks identity and authority before settlement. Unresolved requests become live or go to Review under Defer. Answer-mode changes never resubmit deferred items. In `approve_for_me`, the hidden `decision` reviewer model evaluates each ask, guardrail review, or question against task context and approves or answers once only when confident (`>= 0.6`), escalating fail-closed to the user on risk, uncertainty, or helper failure.
- `/goal` sets a durable Goal with states `active`, `completed`, `stopped` and `exhausted` and records `accepted` when durably stored. Every Session can also set, update, stop and clear its own Goal with the `goal` tool; a pending `/goal` request is the only extra refusal, and a subagent's Goal ends with its task. Three reports of no progress exhaust it by default. Continuation checks child, shell and family review state after a drain. With Defer on, ordinary review items and children waiting on their exact deferred question do not block independent parent work. Recovery holds still block, and all open items prevent completion.

[Runtime](./runtime.md#autonomy) and the [guardrail guide](./guardrails-and-provider-usage.md) specify each rule.

### Who owns each decision

| Decision | Owner | Source anchor |
| --- | --- | --- |
| May this input be admitted, and with which delivery? | Core admission | `apps/core/src/session/pending.rs` |
| When does a Session run, and which inputs are promoted? | Run coordinator and runner | `apps/core/src/session/run_coordinator.rs` |
| Which provider route serves a model selection? | Core model route; the runner for Antigravity ACP | `apps/core/src/resources/model/route.rs` |
| May this tool call proceed? | Permissions, then guardrails | `apps/core/src/tools/context/policy.rs` |
| Who may answer a pending request? | The policy service that holds it: a reply must name the current request and pass the rule check again. A human, Auto rules, a Goal or a recorded Project owner can settle it within their authority. | `apps/core/src/tools/policy/permissions.rs` |
| What may a child Session do? | Orchestration ceiling | `apps/core/src/session/orchestration/ceiling.rs` |
| Which references enter a request? | Recall | `apps/core/src/session/recall.rs` |
| May knowledge be written? | The `memory` tool's permission and guardrail checks | `apps/core/src/tools/builtin/memory.rs` |
| May a reviewed resource change be adopted? | The exact operator approval record | `apps/core/src/harness/approvals.rs` |
| May a remote request run? | Operation roles (`apps/runtime/src/dispatch.rs`), the relay's ownership check and the connector's authorization | `apps/runtime/src/connector/operations.rs` |
| What is retried after a restart? | Startup reconciliation | `apps/core/src/session/execution/interrupted.rs` |

## Current behavior and proposals

Documents under `plans/`, the plan and backlog files under `docs/`, and the proposals listed in [`specs/README.md`](../specs/README.md) are not current behavior. No page under `docs/` may describe a proposal, plan or unmerged branch as shipped behavior.

## State scopes

| Scope | Examples | Owner |
| --- | --- | --- |
| Process-global | The execution coordinator, the event feed, the embedding model | Runtime process |
| Process-local request state | Pending permission, guardrail and question waits; running shell and subagent reservations | Core policy and guardrail services |
| Durable, backend-wide | Model incidents, shell process ownership and owed notices, the Dots access preference, the remote connection choice | Core store and state directory |
| Location | Configuration, agents, tools, MCP clients, permissions, guardrail policy, instructions | Runtime Location services |
| Session, durable | Events, messages, pending inputs, autonomy, tasks, todos, review items, recall selections | Core store |
| Repository | OKF memory, Harness² lessons | Files keyed by the Git common directory |
| Client | Resident transcript windows, drafts, dialogs, scroll state | Each client |

## Constraints

- One logical Step has one provider stream call per physical attempt. Retries, compaction recovery and configured model fallback add attempts within the same Step.
- AI releases local tool calls only after the provider stream settles successfully. Core owns the bounded text-only recovery Step and decides when an unfinished response is safe to retry.
- Session execution ownership is process-local.
- Public contracts come from `protocol/ycoding/v5` and `apps/schema`, not from handler-local types. `apps/protocol/build.rs` generates the Rust bindings, the operation tables and the contract digest at build time. The TypeScript bindings under `apps/shared/src/protocol/generated` are checked in and must describe the same `.proto` files.
- Permissions and guardrails are separate layers; an approval in one never widens the other.
- Provider usage reads are best effort. A change must not make Session startup or model execution wait on one.
- Change generated, vendored and lock files only through their owning tool: Cargo for `Cargo.lock`, Bun for `bun.lock`.
