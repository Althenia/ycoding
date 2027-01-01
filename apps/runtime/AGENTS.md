# Runtime guide

`ycoding-runtime` is the process that serves the v5 protocol: it opens the store, composes Core, listens on HTTP, WebSocket and WebTransport, maps each v5 operation to a Core service, and runs the outbound relay connector. It must never hold product rules that belong in Core, store anything outside Core's store, or let a remote peer choose its own authority.

## Owns

- Launch, channel and path selection, the service registration file, startup reconciliation and ordered shutdown (`launch.rs`, `production.rs`).
- The eight HTTP routes, local authentication and the MoQ listeners (`server.rs`, `auth.rs`), and the per-connection v5 driver (`connection.rs`).
- The operation `Dispatcher`, `Invocation`, `Failure` and every handler, plus the conversions between domain values and wire messages.
- Location service sets (`locations.rs`), the relay connector (`connector/`), native Dots hosting (`dots/`), and the local MCP endpoint behind `POST /mcp`.

It does not own Session behavior, tools, permissions, guardrails, recall or persistence (`apps/core`, `apps/store`), operation definitions (`protocol/ycoding/v5`), or the carrier (`apps/moq`).

## Layout

| Path | Responsibility |
| --- | --- |
| `src/launch.rs`, `src/bin/ycoding-runtime.rs` | Flags, channel and store selection, offline `compact` subcommand (`Store::compact`), `compio` runtime, `CorePool` and `ReadPool` startup, registration, signals, shutdown order |
| `src/launch/trials.rs`, `src/launch/trials/` | Private Harness² CLI, exclusive local store access, operator inspection, trial execution and cancellation. |
| `src/liveness.rs` | Plain-thread reactor and worker liveness supervisor: `/api/health` returns `503` past 15 s, stops the managed service after a 60 s wedge (longer under host load, at most 300 s), and arms the 60 s managed shutdown deadline ([runtime liveness](../../docs/runtime.md#runtime-liveness)) |
| `src/bin/ycoding-chrome-host.rs` | The Chrome Native Messaging host: answers `service.address` from `chrome-service.json` and issues a single-use pairing ID only for `profile.connect`. The installer owns browser registration. |
| `src/production.rs`, `src/production/` | Production composition: startup reconciliation, owner scopes, global services, tools, and `view_consumers.rs` (CQRS `workspace_view` and `usage_cells` consumers plus `usage_fact` retirement) |
| `src/server.rs` | `cyper-axum` router serving `axum` routes, health, WebSocket upgrade, WebTransport accept, stop |
| `src/connection.rs`, `src/connection/event_streams.rs`, `src/tracks.rs` | One v5 `Connection` per socket; `session.log`, `event.subscribe` and `index.subscribe` feeds; per-concern MoQ track publishers (`index`, `session/<id>/live`, `session/<id>/log/<subID>`, `session/<id>/interaction/<generation>`, `bulk/<transferID>`) when `Mapping::Tracks` is negotiated |
| `src/voice_media.rs` | Authenticated paired voice tracks, Session placement, handler registration and bounded duplex delivery (`tests/voice_media.rs`) |
| `src/dispatch.rs`, `src/handlers.rs` | `Dispatcher` with role and type checks; `standard()` registers every handler |
| `src/voice.rs`, `src/voice/` | Speech provider selection, conversational turn identity and scoped work; `--lib voice::tests::` exercises the authenticated path with synthetic peers. |
| `src/remote_derived/artifact.rs` | Authenticate managed evidence ownership and sharing, resolve references, page entries and serve revision-bound ranges on the producing machine. |
| `src/production/tools.rs`, `src/prompt_attachments.rs`, `src/remote_derived/file.rs` | Register subscription media with the default `subscription-media` feature. Test the feature-off registry with `cargo test --locked -p ycoding-runtime --no-default-features --lib default_session_excludes_subscription_media` and the enabled catalog with `cargo test --locked -p ycoding-runtime --features subscription-media --lib production::tools::interaction_tests::`. Verify same-Session image reuse and exclude private video storage from ordinary files. Serve video only through the [job artifact contract](../../specs/wire-operation-inventory.md#video-job-artifacts). |
| `src/transcript.rs` | Aligns projected row revisions with typed snapshot segments and omits claimed bytes without changing bulk pacing |
| `src/session_*.rs`, `src/permission.rs`, `src/question.rs`, `src/pty.rs`, `src/shell.rs` and similar | One module per operation group |
| `src/monitoring.rs`, `src/monitoring_provider.rs` | Machine-scoped read of live health and prepared operational, provider and consented client diagnostics |
| `src/*_convert.rs`, `src/convert.rs`, `src/log.rs` | Domain to wire conversion and the `session.log` item mapping |
| `src/coordination.rs` | Project operations, including the local user-only member execution control, member event delivery and periodic checks for due Master reviews. Core owns work state and wake eligibility. |
| `src/meeting.rs`, `src/production/meeting.rs` | Owner-only Meeting handlers, host-local capture consent requests, Location composition and participant shutdown. Never send bridge URLs, keys or live capture audio over the participant API. |
| `src/meeting/review.rs` | [Engineering review](../../specs/wire-operation-inventory.md#engineering-review) reads, evidence actions and Session handoff. Check Session placement and current authority before project reads or YMinutes dispatch. Start passive capture only locally. Stop against its original Session. History reads cannot fetch [preview bytes](../../specs/wire-operation-inventory.md#meeting-media-previews), start analysis or submit work. |
| `src/locations.rs` | Per-Location service sets and generation lifecycle |
| `src/connector/` | Outbound relay connection ([guide](./src/connector/AGENTS.md)) |
| `src/remote_derived/` | Operations derived from a Session or the workspace inventory (`workspace.list`, `catalog.get`, `session.status`, family and team reads) and `target::verify`, the placement check for remote callers |
| `src/dots.rs`, `src/dots/` | Dots host, executor carrier and conversation socket |
| `tests/combined_pressure.rs`, `tests/combined_pressure/` | Synthetic streaming provider, loopback tracks, browser projection, crash/reopen, standalone pressure and the managed mixed driver with a local Worker. See [release checks](README.md#local-lifecycle-and-mixed-load). |
| `tests/track_churn.rs`, `tests/support/native_link.rs` | Local native transport with controlled latency, loss, pacing and interruption. |
| `tests/*.rs`, `tests/support/` | One Cargo target per file; shared harness in `support/`; TypeScript helpers run through Bun |

[`README.md`](./README.md) records per-feature contracts and their tests. [Architecture: Transport](../../docs/architecture.md#transport) and [Runtime](../../docs/runtime.md) specify the behavior.

## Rules

- Keep workspace, usage, index recovery and journal retirement independently wakeable. Signal every lane before joining. Checkpoint only successfully handled facts.

- Normal workspace dependencies are `ycoding-core`, `ycoding-moq` and `ycoding-protocol`; `ycoding-client` is a dev-dependency. Reach schema, store and AI types through Core's re-exports (`ycoding_core::ycoding_schema`), not new edges. `script/rust-workspace-check.py` enforces this.
- Register a handler only through `Dispatcher::handle` with the descriptor's request and result types; a mismatch or duplicate fails registration. A handler gets a `Core` through `Invocation` and calls its services; it never opens storage itself.
- A remote request reaches a handler only when the descriptor lists both `RELAY` and `REMOTE_CLIENT`. Remote requests decode with the compatible decoder, which skips unknown fields but refuses reserved field numbers, cannot name a Location, and resolve it from the Session's stored placement ([remote transport](../../docs/architecture.md#remote-transport)).
- Each route has an explicit authentication rule: the local `Authorization` header (plus the CORS `Origin` check on the WebSocket upgrade), a one-use ticket for PTY sockets, and the extension origin and pairing handshake for the browser socket (`browser_stream.rs`). A new route needs its own rule and a line in the route list in Architecture.
- Startup settles interrupted history before serving and never resumes or replays work; `recover_restart` runs only in managed service mode ([failure and recovery](../../docs/architecture.md#failure-and-recovery)).
- Shutdown stops the connector, Meeting runtimes and Session execution before Core and the store close. Keep that order when adding an owner.
- `Locations` exposes non-blocking async acquisition (`location_async`, `session_async`, `session_services_async`, `info_async`) and `Invocation` exposes `location_async`, `location_key_async`, and `location_info_async`: warm cache hits return without a thread hop, while cold boots deduplicate per Location key via an async `maitake_sync::Mutex` and run synchronous initialization in `ycoding_core::exec::spawn_blocking` (the dedicated queueing `ycoding-blocking` pool) so `compio` core threads never block on cold boots. Async RPC handlers, `Dispatcher` authorization, `LocationRunner`, `project.forget`, `session_services`, and connector notification reads all use async acquisition or `exec::spawn_blocking`.
- Never hijack single-threaded `ycoding-composition` with Location-lifetime background tasks: spawn watchers and forwarders onto `CorePool` via `ycoding_core::exec::spawn_on_pool`. Every watch loop (`Factory::watch`) must guard closed subscription channels (`updates_open` -> `std::future::pending()`) so closed channels never busy-spin.
- `liveness::Supervisor` monitors reactor and worker progress on a plain OS thread. Health uses `STALL_BOUND` (15s); a probe reporting a wedge at the stop bound (`CRITICAL_STALL` 60s, multiplied by the one-minute load average per processor when that exceeds 1, never above `CRITICAL_STALL_CEILING` 300s) on two consecutive on-schedule samples (discarding any sample delayed by `STALL_BOUND` or more after a process-wide pause) stops the managed service and arms `Deadline::process()` (60s, exit status `70`) to release service leases. Progress is per component: the index recovery lane beats after each journal write it commits (`SessionIndex::recover_if_needed_observed`). A core that stops beating logs `core stopped beating` once per stall with its role, index, running and last work and the lifecycle lock holders.
- Offline database compaction runs only via `ycoding-runtime compact` on a closed store (`Store::compact` with `CompactionMode::Maximum`); never compact an open serving store.
- Pending in-memory request list handlers (`form.request.list`, `permission.request.list`, `question.request.list`, `session.form.list`, `session.permission.list`, `session.question.list`, `session.guardrail.request.list`) read loaded `policy_sets` / `form_sets` (`location_info_async`, `session_policy_sets`, `form_sets_for_location`, `session_form_sets`) without forcing a cold Location boot. `session.get`, `session.list`, `session.status`, `session.completions` (on `exec::spawn_blocking`, also for the connector's completion baseline), `decision.list`, and remote root/review resolution read the hot `SessionIndex` (`apps/core/src/session/index.rs`) in O(log N + limit) / O(1) without full-inventory scans or cold Location boots; `workspace.list` (`remote_derived::target::list`), `captured::read`, and managed startup store open (`HostedStore::open_off_reactor` in `launch.rs`) offload blocking work onto `exec::spawn_blocking` so HTTP `/api/health` and `/api/service/stop` stay responsive. `session.permission.list` with `query.family` also reads every loaded policy group and filters by `rootSessionID`, so a child in another Location is listed; request IDs are listed once.
- `Factory::compose` (`production.rs`) logs `location composition failed` with a safe `stage` label (never credentials, payloads, or Session content) on any Location boot error so runtime failures are diagnosable from logs. Remove dead and unused code in the same change and keep `ycoding-runtime` clean under `cargo rustc --locked -p ycoding-runtime --lib -- -D dead_code -D unused`.
- `event.subscribe` uses a strict feed queue: an overflowing stream ends alone and the client resynchronizes. Do not make it lossy or unbounded.
- In `Mapping::Tracks` mode, `tracks.rs` serves dynamic `index` (treating `"lost"` alongside `"completed" | "failed" | "cancelled" | "interrupted"` as terminal task states), `session/<id>/live` (using `subscribe_with_watermark_lossy`, subgroup `0` reliable durable events, lazy priority-2 subgroups `>= 1` for droppable deltas that finish at durable boundaries and reset with `DELIVERY_TIMEOUT` only on transport backpressure/stalls, never on producer idle time, a delta dropped (never a graceful `TRACK_ENDED`) when its subgroup cannot open on a full command queue, and `PUBLISH_DONE TOO_FAR_BEHIND` when `publisher.send` returns `false`), `session/<id>/log/<subID>` (using `subscribe_durable_only`, emitting `log.synced` once on initial hydration and ending with `PUBLISH_DONE INTERNAL_ERROR` if `follow` subscription or re-subscription fails), `session/<id>/interaction/<generation>` (local only: subgroup `0` carries `SessionInteractionStatusResult` objects, droppable subgroups `>= 1` carry at most two queued `SessionInteractionPreviewResult` frames sampled every 250 ms and reset with `DELIVERY_TIMEOUT` when refused; the track ends with `TRACK_ENDED` after the final status on Stop or replacement and never writes the store; `tests/interaction_tracks.rs`), and `bulk/<transferID>` tracks. Every per-track fault ends only that track (`PUBLISH_DONE` or `reset_track` on `Decision::TrackStalled`) and never closes the connection. Reliable dynamic tracks carry oversized records as bounded fragments; they do not advance a log cursor before all fragments are enqueued. Legacy single-subgroup log streams end before an event that does not fit, without a synced watermark.
- `connection.rs` retains completed RPC responses under temporary normal-queue pressure and admits later responses that fit. A response that cannot fit on an empty queue settles with a typed error when the error fits. `Lanes` shares the connection write permit budget. Each active key drains in order, drops cancelled queued jobs immediately and retires when empty. Streams unsubscribed before acceptance are cleaned up without emitting `StreamEnd`; finite `session.log` retries `emit_synced` and `StreamEnd` only while the connection is open.
- `log.rs` defaults missing `session.created.2` `scope` to `bound` (`1`), decodes both modern `source` (`tool` and `external`) and legacy `parentAssistantMessageID`/`toolCallID` fields on `session.task.updated.1` (`launched`), preserves `session.task.updated.2` for pause and unpause, handles `supervising`, and decodes `guardrail::Source` through `Source::decode`.
- `connection/event_streams.rs::event_record` and `log::record` return `Unrepresentable` for an item with no wire shape. The driver ends only that stream with `StreamEnd` and logs `event stream ended because an event has no wire shape`; it never closes the connection for it. `ProtocolError` closes are for the peer's frames and for state the whole connection shares ([Connections and streams](../../AGENTS.md#connections-and-streams)).
- A new or changed durable event payload in Core gets its `log.rs` mapping in the same change, tested with an event produced by the canonical domain encoder.
- Do not log or return credentials, passwords, raw provider payloads or headers.
- The `Parsed::Run` arm of `src/bin/ycoding-runtime.rs` installs the `ycoding-crash` panic hook (component `runtime`), and `launch.rs` passes the diagnostic run ID to `ycoding_crash::correlate` once the logger is installed. `tests/crash_records.rs` keeps `crash.log` beside `ycoding.log` for every channel ([crash records](../../docs/runtime.md#crash-records)).

## Changing it

1. For a new or changed operation, change `protocol/ycoding/v5` first (see its [guide](../../protocol/AGENTS.md)), then write the failing test in the group's `tests/*.rs` file or a new one.
2. Add the handler in the group module and register it from `standard()` (or the module's `register`). Add conversions next to it.
3. Update `specs/wire-operation-inventory.md`; `tests/coverage_manifest.rs` checks descriptor coverage and the connector allocations against it.
4. Update `README.md` for the feature, and the page under `docs/` that owns the behavior.
5. A new top-level `tests/<name>.rs` is its own Cargo target. Put shared helpers in `tests/support`, not in another test file.

## Checks

```sh
cargo test --locked -p ycoding-runtime --test combined_pressure -- --nocapture
cargo test --locked -p ycoding-runtime --test meeting_clients --test meeting_import --test meeting_participant
cargo test --locked -p ycoding-runtime --test meeting_engineering
cargo test --locked -p ycoding-runtime --test coverage_manifest --test wire_groups --test events --test session_log_events --test moq_tracks --test track_churn
cargo test --locked -p ycoding-runtime --test launcher --test connector --test remote_placement --test session_read_latency --test remote_session_list --test usage_dashboard_staged
cargo fmt --all -- --check
cargo clippy --locked -p ycoding-runtime --all-targets -- -D warnings
```

For `meeting_engineering`, use the [isolated YMinutes test setup](../../docs/meeting-intelligence.md#ownership-and-checks). This test starts the real local stdio server with synthetic media and a loopback model boundary. It does not establish live provider or device behavior.

Add the named test file for the group you changed (for example `session_ingress`, `config_ops`, `catalog_ops` or `session_review_wire`). Run `python3 script/rust-workspace-check.py` when dependencies or the test layout change. `connector_relay` and tests that use `events_ts_client` need Bun and, for the relay, a local Worker runtime.
