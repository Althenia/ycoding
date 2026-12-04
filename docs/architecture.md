# Architecture

This document specifies the current crate boundaries and runtime flow. Public shapes are owned by `apps/schema` and `apps/protocol`.

## Workspace boundary

The native workspace is defined by `Cargo.toml`: schema, JSONC, protocol, store, AI, core, runtime, client, MoQ, TUI and desktop crates. The web client is in `apps/web`; extensions and relay infrastructure have their own directories.

The terminal application and the SolidJS browser client share one local execution runtime. Console, statistics, hosted-agent execution, and legacy SDK packages are outside the product boundary.

`infra/cloudflare/` owns edge authentication, device metadata, and the relay transport. It has no model, shell, repository, or tool execution authority.

## Dependency direction

```text
schema → core and protocol → runtime
protocol and MoQ → client → TUI, desktop and native-executor
```

Rules:

- Schema owns browser-safe and durable contract values.
- Protocol owns the Effect `HttpApi`, transport schemas, and middleware declarations.
- Core owns persistence and runtime behavior.
- Server maps Protocol operations to Core services and owns process lifecycle.
- Client consumes the assembled Protocol and provides generated and composed APIs.
- CLI owns the executable, local-service discovery, build, packaging, and TUI startup.
- TUI owns presentation and interaction, never canonical durable state.
- Desktop owns the native macOS application and consumes Client for runtime access.
- Remote owns the closed relay envelopes and device-authentication request shapes shared by the CLI, browser, and edge relay. It does not redefine local Session semantics.
- Web owns the responsive browser presentation and curated public content. It must not import Core or Server implementation code. The remote browser store is a TanStack Store that owns event-sourced Session state, selection, subscriptions, notices, Team state, and mutations; connection-scoped read resources (provider usage, keep-awake, workspace lists) are TanStack Query resources keyed by device and connection generation, and one Query client discards them when the connection ends. Views read those resources through a non-suspending observer (`apps/web/src/remote/query.ts`) because a Solid Query resource read reaches the router's Suspense boundary and would detach the shell; route loaders preload selected resources on link intent, and the shell warms keep-awake and workspace reads once after the selected Session settles. Usage starts its dashboard read when the destination opens, not on link intent. Browser-persisted notification preferences are a TanStack Store persisted through browser storage.

Client, TUI, and Web code must not import Core or Server implementation modules to mutate durable state.

### Remote presentation boundary

The native runtime connects outbound to the relay and handles a fixed operation set. An enrolled machine's authenticated owner can access every Session in that backend. The runtime derives each Location from the backend inventory; a browser cannot supply an arbitrary local URL, HTTP method, filesystem path, or Location header.

The browser relay carries a closed operation set. Native Dots task and decision traffic uses a private Core Host injected into the server-process callback; it does not pass through the relay or a public HTTP adapter. Generic preview infrastructure retains its isolated-origin wire helpers and is disabled in checked-in deployment configuration.

The Dots CCA connection carries a private MCP endpoint inside its authenticated `http/request` operation. Its reserved URL selects an in-process handler; it is not a public listener and never reaches DNS or an external HTTP client. The connection's pinned Dots authority authorizes discovery and explicit Session targets. Runtime owns wire validation and adapts the shared operation catalog; Core owns tool materialization, policy, durable external invocation, cancellation, and uncertain outcomes. Relay and Dots transports retain independent authorization. Cloud thread metadata does not supply Session authority.

The browser batches fixed, content-free latency samples through this same authenticated device connection. The relay forwards them without persistence. The connector writes through a machine-global authenticated operation into the runtime's bounded local store. The browser reads only the selected machine's saved samples. Reads skip stored requests for retired operations before applying the page limit. Account and relay events do not count as machine latency.

The edge authenticates browser users and enrolled devices separately, checks device/account ownership, and routes bounded frames. Each device Durable Object reports current authenticated agent presence to the owner-only device-list API; enrollment and `lastSeenAt` do not imply online status. D1 owns authentication and device metadata, not presence, conversation history, or streamed tool/model output. Durable Session facts remain in the local runtime.

The web Office presentation is a Phaser scene loaded only while Office is shown. It reads the same browser store through a read-only adapter and emits only local selection and camera intents; prompts, replies, interruption, and settings stay in Solid components. It adds no transport, relay operation, or execution authority.

The public build includes only curated `apps/web` content and the installer/configuration downloads exported by `script/build-web-assets.ts`. The engineering `docs` directory is not a public-site input.

## Package ownership

### `apps/schema`

Owns branded IDs, public domain records, durable event payloads, session and orchestration shapes, and validation shared across process boundaries.

A Schema change is a public-contract change unless proven otherwise.

### `apps/core`

Owns:

- session creation, prompt admission, execution, history, compaction, and restart continuation;
- instructions, permissions, forms, questions, shell execution and durable shell process ownership, PTY, and filesystem behavior;
- models, providers, credentials, and configuration;
- durable subagent orchestration and autonomy;
- skill discovery, activation, and session status;
- Location-scoped on-demand Markdown knowledge storage and derived offline graph export;
- machine-scoped, seven-day Web latency sample retention in local SQLite;
- database schema, migrations, event history, and projections;
- process-global and location-scoped runtime services.

Core remains independent of any specific UI.

`Memory.Service` derives repository identity from the canonical Git common directory so linked worktrees share one collection, reads current configuration lazily, and owns concept validation, bounded retrieval, compare-and-swap writes, and derived files. Shared knowledge uses a separate collection under the same configured base. The built-in `memory` tool applies permissions and Session file-mutation guardrails before calling that service. It exposes no separate HTTP group or hosted application. See [workspace memory](./memory.md).

### `apps/protocol`

Owns v5 protocol messages, operation contracts, framing and generated protocol bindings. Durable `domain_obligations` include source identifiers at contract issuance; the schema digest covers those identifiers, and historical labels do not identify required source paths at build or run time. Do not alter wire labels or hashes to follow a source move.

### `apps/runtime`

Owns concrete handlers, middleware implementations, CORS and authentication policy, service status, event feeds, and managed-process lifecycle. Server does not redefine public shapes independently of Protocol and Schema.

Core owns Session Interaction grants and the Location-scoped model tool. Server mounts the signed local adapters and exposes typed request, status, preview and Stop through Protocol. The relay forwards only status, preview and Stop for the verified Session and device. No HTTP client or relay peer can approve a native grant. The Browser and IsolatedBrowser groups are independent public contracts.

### `apps/client`

Owns the native client transport, runtime discovery, request handling and event streams.

### `apps/ai`

Owns provider request lowering and response normalization, including OpenAI, Anthropic, compatible-provider protocols, reasoning, tool calls, media, prompt-cache controls, and normalized usage telemetry.

Core chooses policy and context. AI translates that decision into provider wire formats.

### Plugins and extensions

Plugins and extensions use declared runtime surfaces and do not bypass durable services through undocumented side channels.

Extension protocol revision 6 identifies each tool invocation as assistant-sourced or external. External sources contain an invocation ID, not a fabricated assistant-message ID or private account and credential fields. Runtime consumers use the same source contract for tool execution, policy requests, and subagent launch. Historical durable records retain their original attribution.

Effect and Promise plugins can inspect/call the existing Location-scoped MCP registry through `context.mcp`; this is a trusted runtime plugin interface, not an agent permission grant. `extensions/meeting` consumes it and tool-free Session generation. Its capture bridge and separate SQLite store outlive TUI components. The bridge serves `/view`; that authenticated live page owns audio capture and sends strict messages to `/view/capture` under the per-bridge view key. Native control has separate authority, and capture heartbeats preserve the runtime's disconnect watchdog. The CLI's `ycoding meeting` and `serve --meeting` select native Meeting composition; the frontend does not import the extension to create a JavaScript server. Core and Server do not import the extension. See [meeting intelligence](./meeting-intelligence.md).

### Native terminal entry point

Owns:

- the `ycoding` executable;
- command parsing and non-interactive execution;
- local managed-service discovery and restart;
- TUI startup dependency construction;
- native terminal and command execution;
- installer and updater integration;
- artifact and runtime smoke tests.

The terminal executable launches the native runtime for `serve`, the managed background service, and scoped private servers. The runtime owns authentication, registration, storage, Location services, and Session execution.

`desktop-bridge --stdio` rejects before endpoint resolution: a service endpoint carries connection credentials, not an authenticated execution context, native actor, or permission ceiling. No stdio invocation is admitted, and a renderer's caller or approval claims cannot establish authority. The internal transport fixture retains bounded strict v5 framing and EOF tests; it is not a public CLI package export or an alternative admission path. Protocol owns shared framing, and Client owns handshake, operation, event, delivery, and disconnect settlement. See [desktop client transport](./configuration.md#desktop-client-transport) for the unsupported-caller limitation.

### `apps/tui`

Owns:

- the YCoding wordmark, terminal title, startup and exit presentation;
- transcript rendering and windowed resident transcript loading;
- prompt, autocomplete, commands, keymaps, dialogs, themes, and notifications;
- session, subagent, shell, permission, form, and skill interaction;
- cache and context diagnostics;
- plugin slots and feature plugins.

The TUI keeps bounded read models. It does not own canonical Session state.

### `apps/desktop`

Owns the native macOS Desktop application and its Session interface. Own mode starts a private runtime from the verified application bundle; shared mode attaches to a selected compatible service without replacing it. The signed Apple silicon release is assembled by `script/build-desktop-release.sh` from a verified native launcher.

### Supporting crates

- `apps/jsonc` owns JSONC parsing and edits.
- `apps/store` owns persistent storage.
- `apps/moq` owns the native MoQ carrier.

### Remote ingress infrastructure

`infra/cloudflare` owns the `ycoding-cloud` Worker configuration, D1 binding, and SQLite-backed `DeviceRelay` declaration. A relay instance is addressed by `userId:deviceId` and serializes per-WebSocket role, connection metadata and MoQ carrier state so hibernation never depends on ordinary JavaScript memory. The Worker authenticates browser users and enrolled devices before forwarding closed relay operations.

The shared web code owns the v5 browser relay client transport, request encoding and managed attachment carrier. Web supplies browser visibility and network events. Native clients use the local backend connection for Session subscriptions, replay cursors and writes.

The native runtime owns the outbound remote connector and its device credentials. The CLI and TUI use authenticated revision-5 operations to enroll the backend, read its connection state, and change its remote access preference. The connector forwards the closed operation set to the local runtime, which resolves each Session's Location and enforces its authority. The TUI remains a client and does not own the remote connection's agent Session.

### v5 MoQ carrier

Every v5 connection travels over MoQ draft-16, as specified by the [MoQ transport contract](../specs/moq-transport.md). Each side publishes one track in namespace `ycoding/v5` and carries one complete v5 Frame per object; the v5 `Connection` state machine keeps ownership of flow control, settlement and close semantics.

- `apps/moq` owns the native carrier: WebTransport over QUIC for the runtime's local listener and `ycoding-client`, and QMux over WebSocket for the runtime's `/moq/v5/local` upgrade and the outbound connector. It does not depend on Protocol: callers pass the directional frame cap, and it carries no operation semantics.
- The native runtime links Core, Protocol, and the MoQ carrier. Its integration tests use `ycoding-client` as a development dependency. Core uses the native JSONC crate for configuration parsing.
- `apps/shared/src/protocol/v5/moq.ts` owns the sans-IO TypeScript carrier with serializable state. The browser Remote transport and relay Worker use it over QMux WebSocket.
- The TUI and Desktop reach the runtime through `ycoding-client` over WebTransport, pinning the certificate digests from authenticated health. The relay Worker uses QMux WebSocket on both legs because Workers cannot terminate QUIC.
- The native Session terminal inspectors share the ticketed PTY WebSocket transport and ordered replay decoder in `ycoding-client`. Each inspector owns its emulator, replay cursor, control actions, and attachment lifetime. The native clients also share local IDE discovery and selection decoding and the draft file used by the configured external editor.

## Runtime flow

```text
terminal input
  -> TUI Client request
  -> Protocol operation
  -> Server handler
  -> Location resolution
  -> Core service
  -> effective permission and Session guardrail mediation
  -> durable admission or state transition
  -> process-local execution wake
  -> provider request through AI
  -> durable events and projections
  -> event feed and canonical Client reads
  -> bounded TUI read model
  -> terminal render
```

Prompt admission and provider execution are separate. A prompt is admitted durably before the process-local coordinator wakes execution. One Session is serialized locally; different Sessions may run concurrently.

`CoordinationService` owns local Projects, their single Master and exclusive member roster, optimistic revisions, and process-local activation state. `CoordinationRuntime` admits member messages to the existing Session inbox, exposes live member state, and delivers synthetic member notifications through Session notification machinery. Protocol exposes authenticated global `coordination.settings|list|create|get|update|delete` operations with no caller-selected Location. Execution resolves each target's recorded Location. These local Projects retain `cgrp_` IDs and are independent of repository `Project.ID`.

`SessionContext` and request materialization expose `project` only to a Master and its subagent descendants, without restricting their ordinary tools. `CoordinationModel` reads the latest promoted member input's optional model override without changing Session defaults. `CoordinationDecisionRuntime` resolves native permission, form, and guardrail services from the member's recorded Location. Notifications route to the last sender while that Master subagent runs, otherwise to the Master. Restart pauses every Project; a user message in the Master chat activates it. Location-scoped consumers reuse their canonical Location map when calling these global services.

## Location scope

Models, providers, provider usage, tools, permissions, Session guardrails, instructions, filesystem access, plugins, and related services are resolved through a Location. Bound Session execution, shell operations, MCP reads and plugin-dependent handlers use the full Location graph. Location metadata resolves only `Location`; configuration diagnostics resolves `Location` and `Config`. Durable Session reads validate authentication and recorded placement before reading storage. Accounting reads resolve catalog slices only when pricing needs them; todo and instruction-entry lists build only their own service. These reads do not start MCP clients or execution services. Interrupted MCP startup closes its acquired client scope and clears its tools before settling startup readers. Standalone Sessions reject the full graph and execute through the reduced standalone runner; `Session.prompt` admits only text with `resume: false`, stored literally without resolving skill mentions; resumed prompts and prompts with files are rejected before any reused-ID lookup, and commands, shells, skills, moves and generation are rejected. Location-service cache keys normalize absolute-directory path segments and trailing separators before acquisition and invalidation, and separate explicit workspace identities and Session scopes.

`SessionGuardrail` is Location-scoped but evaluates by Session ID. It resolves the root Session through `SessionStore`, shares counters across that family, and mediates mutation immediately before side effects. `ProviderUsage` is Location-scoped and resolves credentials through the existing credential service; it returns normalized, cached snapshots without becoming part of model execution.

`ModelIncident` is a process-global service over the global database: its facts, report, recent reads, per-model guidance watermark, and retention are backend-wide. Only guidance capability (`model-guidance` in `capabilities.builtin_instructions`) resolves through a Location, so the guidance routes carry Location middleware and the report and recent routes do not. Remote guidance operations resolve their Location from the verified Session, never from browser input.

The Location-scoped Shell records process identity and owed completion notices in the global database. At managed startup, `SessionRestart` reconciles dead shell owners before Server readiness. Protocol reports lost Session notices separately from running and failed work; the CLI maps them to root-family attention without resuming a provider request.

The agent and skill catalogs resolve their normal sources independently of recursive harness adaptation. The native runtime installs Session adaptation hooks only for enabled Git Locations. Generated harness revisions and experiences use the repository key under the XDG data directory. See [recursive harness adaptation](./harness.md).

## Event flow

Durable events record facts. Projections and read models derive display state from ordered history. Public event streaming and local execution ownership remain separate concerns.

Ratatui applies the native event feed to its selected Session. Projects shares that subscription. Global Form changes invalidate the active Location's Form list, which is also read on connect, explicit refresh and recovery from a failed read. Coordination invalidations share one in-flight Project inventory read with a trailing refresh.

Desktop admits up to 64 event notices of at most 16 KiB each into its renderer queue. A stalled renderer applies backpressure to the native subscription while connection commands remain available. Text, reasoning and tool-input fragments refresh the selected transcript and its model information. Other Sessions' fragments leave the rail and selected page alone. An interrupted subscription reconciles through canonical reads.

The Web client projects the selected Session through its Solid store. It batches live updates for up to 24 ms while timers run, drains a full 64-entry batch synchronously and combines consecutive ephemeral text or reasoning fragments for the same part up to 65,536 UTF-16 units. Durable events remain ordered. If a snapshot read outlives its 64-event replay window, the client keeps the live view and requests fresh canonical history. Subscription and snapshot completions belong to the issuing connection and admission request.

## State scopes

| Scope                               | Examples                                                                                                   | Owner                                   |
| ----------------------------------- | ---------------------------------------------------------------------------------------------------------- | --------------------------------------- |
| Process-global                      | execution coordinator, application service nodes                                                           | Core process runtime                    |
| Process-global durable              | background shell process ownership and lost completion notices                                             | Core shell ledger in the local database |
| Process-global durable              | model incidents and per-model guidance clear watermarks                                                    | Core `ModelIncident` service            |
| Location                            | models, providers, provider usage, tools, plugins, permissions, guardrail policy, filesystem, instructions | Core Location services                  |
| Session durable                     | messages, pending prompts, autonomy, orchestration, compaction                                             | Core database and event history         |
| Process-local Session-family safety | pending guardrail reviews and running shell/subagent/review reservations                                   | Core `SessionGuardrail` service         |
| UI resident                         | complete projected messages for each resident Session, guardrail/provider snapshots, dialogs, scroll state | TUI only                                |

## Generated and tool-owned content

- Regenerate Client output after public Protocol changes.
- Update database migrations through the owning Core migration workflow.
- Update lockfiles only through Bun dependency operations.
- Update generated model catalogs through the owning CLI command.
- Do not edit generated files, vendor content, or tool-managed output directly.

## Constraints

- The product includes only current runtime paths.
- One logical model step has one explicit provider stream call per physical attempt; documented retries, compaction recovery, and configured model fallback add attempts within the same Step.
- Session execution ownership is process-local.
- Public HTTP contracts come from Protocol and Schema, not handler-local types.
- Durable state remains replayable, except message rows and message-only events below a valid local compaction checkpoint and message-only events of settled executions, which history pruning deletes; projected messages are the record for pruned history, and caches remain rebuildable.
- TUI Session eviction releases resident transcript windows; a newest-window snapshot read rebuilds them.
- Agent permissions and Session guardrails are separate mediation layers; neither approval widens the other layer.
- Provider usage failures remain isolated from Session startup and model execution.

## Account-hosted connector tools

Core owns account connector composition and ChatGPT discovery in `account-connectors.ts`, Claude account-list and fixed-proxy transport in `account-connectors/claude.ts`, and shared canonical tool construction in `account-connectors/tools.ts`. Configuration selects each provider independently. ChatGPT reuses Integration credential snapshots and refresh; Claude resolves its existing managed profile reference through the Claude credential source and refresh implementation. Both reuse the MCP client, Permission, and SessionGuardrail. Session model-request preparation supplies provider-specific profile bindings and request-local registrations to ToolRegistry; materialization captures executable bindings without changing Location-wide registrations. Schema owns the default ask rules for account connector actions. Permission owns mandatory human-only decisions for Claude organization controls. No native client process, desktop bridge, copied credential store, or browser execution participates.

## Native Dots

- **Core:** `apps/core/src/dots/native.rs` owns the Host and its authenticated streams. The `decisions`, `projection`, and `authority` modules define typed candidates, map them to native requests, and recheck their identity before settlement. The global `access` service stores the access preference and revision and reports readiness. It is shared by native streams and local API operations, independent of Location.
- **Runtime:** builds the Native Dots Host with the global services. It attaches the computer transport and starts the Dot conversation service, then releases the attachment and closes the services on shutdown. Core identity-fences the attachment and maps problem categories to safe guidance.
- **Schema:** owns access, native source receipts, and historical Dots event/attribution decoders.
- **Protocol, Client, Remote:** expose only sessionless `dots.get/set` for global Dots access and status `dots.attach`, which attaches this computer's Dots executor to the account's Dot, `dots.detach`, which detaches it, and `dots.remove`, which deletes this computer from the account and turns Dots access off. Server-only conversation operations `dots.threads`, `dots.task.updates`, `dots.thread.read`, `dots.thread.send`, `dots.thread.interrupt`, `dots.resume`, `dots.thread.requests` and `dots.thread.respond` read and drive the Dot's threads; the relay does not carry them. Server authentication and relay user/device ownership remain enforced. HTTP does not carry native task or settlement authority.
- **Promotion:** normal pending-input promotion rejects queued historical routine/delegated task authority with the existing durable rejection receipt, without rewriting stored history.

## CCA executor

The CCA executor is a separate process/filesystem JSON-RPC surface. Its wire transport is shared with neither Native Dots Session-prompt Channels nor the browser relay, and it carries no prompt or settlement authority from them.

- **Runtime:** `apps/runtime/src/dots.rs` starts the CCA executor supervisor when a Dots profile is configured. Runtime binds computer status, attachment, detachment, and removal to the Native Dots Host and shuts the supervisor down with the Dots services. It also binds the conversation service that handles thread reads, messages, interrupts, and approval answers. The standalone scripts `script/cca-executor-register-proof.ts`, `script/cca-executor-connect-proof.ts`, and `script/cca-executor-task-proof.ts` are diagnostics.
- **Core:** `apps/core/src/cca/policy.rs` validates paths, workspace containment, sandbox requests, environment, and command arguments. `cca/executor.rs` enforces operation authorization and owns process and filesystem execution, timeouts, and output retention. Native Dots supplies the Session scope for the executor's thread and records the executor's work in that Session. The Rust carrier dispatches operations through this boundary.

YCoding owns every part of execution on this surface; the bundled Codex binary never runs as an exec-server. See [the CCA executor contract](../specs/dots-cca-executor.md).

## Task MCP gateway

Core owns the opt-in task MCP transport, OAuth resource-server verification, and durable ownership/admission index. CLI owns the localhost listener and adapts existing generated Client operations to the gateway. The existing service owns Session execution and transcript persistence. The main HttpApi, remote relay, and generated Client surface are unchanged. See [task contract](../specs/task-mcp.md).
