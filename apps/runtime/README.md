# Local wire runtime

The [Interaction contract](../../specs/interaction.md) covers live steering, local speech settings and native control. The runtime checks the Session and connection before forwarding a presentation-only update to the helper. A voice audition is output-only and cannot submit work.

## Provider configuration boundary

`provider.configure` registers an OpenAI-compatible custom endpoint with explicit Chat/Responses selection, configured models or an optional OpenAI model-list source. Localhost endpoints use the same boundary. Credential connection follows successful configuration reload and integration registration; secrets stay out of the configuration RPC. `plugin.list` reports active capabilities from the Location generation, including native provider plugins for Anthropic, Google, OpenAI-compatible endpoints, OpenAI, and OpenRouter.

Dropped built-in provider declarations produce nonfatal config diagnostics and are excluded from the effective catalog while other document settings load. A dropped package on one model excludes that model without dropping kept siblings. Saved credentials remain stored; excluded accounts do not trigger model discovery. Unknown executable packages and unsafe configuration remain subject to the existing rejection rules.

## Conversational voice coordinator

Production registers `voice::Coordinator` on Core. It uses the runtime’s live Project service to bind ordinary root Sessions or active Masters; a voice proposal never activates a Project or targets a member. It resolves [voice credentials](../../docs/configuration.md#conversational-voice-providers) and accepts work proposals only through the [Session bridge](../../docs/runtime.md#conversational-voice). `cargo test --locked -p ycoding-runtime --lib voice::tests::` exercises the native client, authenticated tracks, both speech adapters and the Session runner with loopback peers and synthetic audio.

## Launcher and disposable readiness harness

The CLI passes `--frontend-executable <absolute path>` to identify the installed frontend owning native assets. The runtime resolves `YCoding Interaction.app` only beside that frontend executable, not beside its own path. A direct runtime launch without the flag keeps serving but helper-dependent computer operations return `helper_unavailable` with the missing flag named. No environment variable or executable-relative fallback supplies the asset owner.

`ycoding-runtime [serve] --service` composes the production Core and Store, installs Core observability, serves authenticated `/health`, the discovery endpoint `/api/health`, the exact-instance stop endpoint `/api/service/stop`, and the v5 MoQ carriers: QMux over WebSocket at `/moq/v5/local` (subprotocol `qmux-01.moqt-16`, with the same Basic `Authorization` and CORS `Origin` checks as other local routes) and WebTransport on a UDP port of the HTTP host. Authenticated health reports that port and the SHA-256 digests of a self-signed ECDSA P-256 certificate generated at startup, valid for at most 14 days and never written to disk. A WebTransport session must present the local `Authorization` value as its MoQ SETUP authorization token; otherwise the runtime closes it with `4401` before serving a track. See the [MoQ transport contract](../../specs/moq-transport.md). Its atomic private registration is the complete service-discovery contract for clients that already hold the credential. When the server binds `127.0.0.1`, the same transaction also writes `chrome-service.json` beside it with the loopback address, the channel and the process ID, and removes it with the registration; `src/bin/ycoding-chrome-host.rs` uses that file to answer `service.address` and issues a single-use pairing ID only for `profile.connect`. Service startup does not [register the host with Chrome](../../docs/browser-extension.md#service-address-discovery). The executable needs no files beside it. Release archives for 0.14 and later ship it as `ycoding-runtime` beside `ycoding-native`, and the terminal client starts that sibling file. `--stdio --port 0` publishes one JSON readiness line and exits when stdin closes. See [runtime configuration](../../docs/configuration.md#terminal-installation-and-commands) for flags, paths, authentication, contention, and shutdown. Health answers `503` when a probe reports a stall at the 15-second bound; a managed service requests a stop when a probe reports a wedge at the 60-second bound and exits with status `70` if shutdown overruns 60 seconds ([runtime liveness](../../docs/runtime.md#runtime-liveness)); `src/liveness.rs` tests the stop, the deadline, and late global-subscriber delivery.

Managed service launches also maintain a private (`0o600`) run marker at `<state_dir>/runtime-run-service-<channel>.json` (non-standard channels hashed with SHA-1) and a bounded append-only lifecycle log at `<roots.log>/runtime-lifecycle.log` (256 KiB cap, rotated to `runtime-lifecycle.log.1`, opened with `O_NOFOLLOW` on Unix, without secrets, URLs or directory paths). Starts record `run`, `pid`, `version`, `channel`, and `consecutive_abnormal` (plus `upgraded_from` on version change); an unclean prior `running` marker records `event=previous_unclean` with `category=unexpected_exit`, `stale_registration` (checked via `symlink_metadata`), `version_changed`, `pid_reused`, `consecutive_abnormal`, and `crash_loop` (at 3 consecutive abnormal exits). Stops record the first observed `StopReason` (`client_stop`, `signal_term`, `signal_int`, `signal_hup`, `signal_other`, `stdin_closed`, `stop_request`, `liveness_wedge`, `registration_missing`, `registration_unreadable`, `registration_malformed`, `registration_replaced`, `boot_failure`, or `shutdown_failure`), `exit_code`, `uptime_ms`, and `signal` when delivered via `ycoding_crash::signals::install_with_signal`. Transient `registration_malformed` reads retry once after 150 ms before stopping; `registration_replaced` leaves the replacement file intact. `Supervisor::start` leaves its thread-local tracing dispatch unset so logs emitted after global subscriber installation are delivered; unit tests inject a scoped subscriber through `Supervisor::start_with_dispatch`. Exercise these paths with `cargo test --locked -p ycoding-runtime --test runtime_reliability` and `--lib liveness::tests::`.

### Meeting service and review

`src/production/meeting.rs` attaches a Meeting handle to each production Location. `--meeting` starts the service at composition; otherwise the handle starts it on demand. A history read can transiently open an existing `meetings.redb` without starting capture. The service owns a directory, lock and loopback bridge, survives a Location reload and shuts down before Session execution. Failure to start Meeting during composition does not take the other Location services down.

`meeting_directory` preserves the canonical directory key for an unbound Location. With an explicit workspace ID it derives a separate key from that directory key and the JSON-encoded workspace ID. The [workspace isolation test](./src/production/meeting.rs) checks the unbound Location and two workspaces at the same real path. The YMinutes package store is independent of this key.

`src/meeting.rs` registers [13 private operations](../../specs/wire-operation-inventory.md#meeting-participant). The owner addresses a local Location or an authenticated, advertised Remote workspace. `src/meeting/review.rs` projects saved evidence through `meeting.review` and handles `meeting.revise` separately from Join and speech. Project file reads and YMinutes calls require current Session authority. The hidden `meeting-intelligence` agent runs on the shared Session executor without tools. A draft reserves a work link; only implementation admits work. Resolve uncertain outcomes by reading the meeting and linked Session before acting again.

Keep [frame and clip previews](../../specs/wire-operation-inventory.md#meeting-media-previews) out of the history read. Only `meeting.revise` actions `frame` and `clip` accept the optional `preview` field. A handle lookup is not a request for bytes. Use [bounded YMinutes resource reads](../../specs/plugin-mcp.md#bounded-yminutes-media) on the host and return one typed `MeetingChange`, not a series of MCP replies.

The `meeting` tool controls its own host capture. `meeting_history` reads retained records. Neither substitutes for [private engineering review](../../docs/meeting-intelligence.md#engineering-review). See the [local integration setup](../../docs/meeting-intelligence.md#ownership-and-checks) for the real YMinutes stdio dependency and the limits of replay evidence.

### Location services

Each production Location generation composes its configuration, catalogs, platform services, tools, runner, and process extensions together.

Catalog, agent, command, reference, skill and configuration event sources belong to one Location generation and publish into the shared Core feed with that Location reference. Shell and PTY event sources, process owners, tickets, filesystem/search services, project copies, native-control handles, MCP and its integration registry belong to the Location across generations. Configuration snapshots remain generation-owned. The global account-discovery cache retains catalog facts, not a Location's publisher; cache hits return a distinct Catalog event source. Global model-discovery events retain global scope. No source is rebound or shared across Locations.

- **Current-source reload:** configuration files, model-discovery publications, well-known updates and connection changes rebuild the current Location generation. Builds resolve authenticated well-known documents after project configuration and before inline content and compose current discovery/account data. Explicit refresh re-resolves configuration even for an unchanged manifest. Catalog and policy replacement precede success publication; failed builds keep the current generation. Each next runner step checks the current disk snapshot and acquires the current generation; an in-flight step keeps its lease through settlement.
- **References:** each generation supplies its reference catalog to instruction assembly. Acquisition and ordinary rebuilds use cached materialization; explicit resource refresh fetches through the shared repository-cache owner on a blocking worker. A failed fetch preserves the published generation.
- **Source ownership:** each generation retains its registry registration. Retired generations update and release only their own registration; closing a failed replacement restores the held predecessor, and closing a predecessor preserves the current snapshot.
- **MCP tools:** a watcher registers the configured MCP tool catalog and keeps it current. The manager and its server selector stay boot-owned across configuration reloads; changed configured definitions apply after other generation preparation. Failed replacements restore previous configured definitions and keep the old generation. Retiring a generation stops only its watcher, and external MCP holders pin at most one remaining generation. The last generation closes the shared manager and integrations. Background MCP calls run as Execution jobs and report completion to their Session.
- **Session tools:** the generation binds subagent launch/control/report, goal, question, decision, todos and verified completion to the shared execution and orchestration owners. Root Sessions do not advertise the managed-child report tool. The compaction Advisor observes assembled requests and settles rising-edge advisory work without exposing a model tool.
- **Browser and computer tools:** direct-only tools share the process-wide pairing/admission and native computer coordinators. Composition does not start Chrome or the native helper. One process-wide owner serializes durable lifecycle events and explicit cancellation. Session movement, deletion and agent switch interrupt active execution, release claims and cancel pending policy requests across held generations. Archive preserves the active drain while releasing browser and computer controls. Replies find their original pending owner after reload. Eviction cancels pending/native work without revoking an unrelated Location; native target locks survive until physical settlement and a late response cannot restore a cancelled claim. ID-less guardrail concurrency-cap waits outside active execution have no per-Session cancellation entrypoint. Execution settlement relinquishes paired control.
- **Process extensions:** configured extensions launch under configuration trust. A configured `extension.launch` or family-grant rule that denies or asks fails closed. The failure is logged and appears in `config.diagnostics` as a fail-closed `extensions` diagnostic. Active extension identities appear in `plugin.list`.
- **Runner inputs:** the runner receives the generation's configuration, image analyzer, Git snapshots, title service, reference guidance and extension handles. First-prompt root titles run automatically according to `efficiency.title`, without a separate wake/reopen call. Generic generation keeps explicit account selections strict. Provider attempts to process-supplied packages are authorized against the calling Session.
- **Instructions:** every Session boundary selects builtin, ambient, memory, skill and MCP guidance against current capabilities and effective agent/ceiling/nesting permissions. MCP skill metadata passes through the skill selector before publication. Disabled source keys remain observable as Removed, so existing Sessions receive durable removals and can re-enable the same keys.
- **Web search:** each call reads the Location's current resolved `capabilities.websearch_provider` before environment selection; credentials, transport and response limits remain provider-owned.
- **Project copies:** the first boot of a Location refreshes project copies in the background.
- **Location close:** eviction stops and joins configuration/repository/HEAD observers. Final generation closure cancels pending permission/question/Form/guardrail owners, joins extensions and MCP tool watchers, then closes its shared MCP, shell, PTY, browser, native and integration owners. Boot-copy refresh is joined rather than aborted.

Production construction uses `ProductionOwner::scope(&runtime, |owner| ...)` outside the outer runtime's `block_on` future. Pass `&owner` to `Core::production` or `launch::build_production_services`. The synchronous launcher retains Store and diagnostics until the scope drains its registered work and joins its driver. Registered bootstrap, native Library acquisition/open and resource cleanup keep progressing after their request waiters disappear. Library factories remain lazy. Runtime selects attachments from the actual Session Location's configured Store and retains that Location lease until native process cleanup and its worker join settle.

Production shutdown closes its bootstrap group's native admission, retires authority and drains admitted Library acquisition/open work and process cleanup before releasing Location dependencies. It then stops Meeting runtimes, Session execution, Jobs, maintenance, Locations, process owners and credentials, and joins the composition runtime from outside its hosting runtime. The control worker uses the runtime core pool rather than the composition thread. Closing its request queue wakes its worker, seals admission and drains accepted releases and flushes before the join. The caller closes diagnostics and Store after the owner driver joins. A bootstrap failure releases every owner it started and retains its original failure together with all cleanup and join failures. Startup settles interrupted Steps, the shell ledger and stale tasks and drains the subagent notification outbox before serving; it never replays a provider attempt. Later durable task updates drain the outbox again, and a failed drain is retried on the next update.

After store admission and upgrade checks, the launcher starts global configuration validation alongside opening the store. With no explicit model file and no model cache, it also loads the bundled catalog into the service that will serve requests. Existing caches and explicit files keep their normal precedence. Startup logs `launch_inputs` when it dispatches this work and `global_configuration` and `model_catalog` when the respective loads finish. These durations can overlap. The `session_index` stage recovers the Session index and checks that it can serve a snapshot before starting report consumers or publishing the listener. An unreadable journal fails startup rather than advertising readiness. Health cannot report ready until the store, configuration, catalog and recovery have all succeeded. A pending purge still blocks access to the old Usage data until the new generation is valid.

The retention worker runs whole-family cleanup followed by the bounded local compacted-history sweep at startup and hourly after settlement. Cleanup/configuration failures do not suppress history pruning; individual pruning failures are logged. Shutdown signals the worker, lets an active sweep settle, and joins it with the other cleanup owners before closing the Store. Remote manifests never qualify for pruning.

Production catalogs include the Location runner and transient Session generator. Destination resolution records the backend-resolved Project; invalidation retires the cached generation without revoking held calls. The executable owns the remote connector, starts it with the same Core owners and an independent connection-scoped subscription/upload environment, and joins it before Core and Store shutdown. Remote access remains off until the persisted machine preference enables it. Managed startup opens the store off the HTTP reactor (`HostedStore::open_off_reactor` in `launch.rs`) so `/api/health` (`503 Starting`) and `/api/service/stop` stay responsive while the store initializes. Core starts one analytics report Engine on the composition owner thread; telemetry and usage report reads share that Engine. Startup does not wait for the analytics purge/rebuild: a background maintainer runs them and retries failures with a diagnostic log, standard usage reads retain the last valid prepared projection during refresh (returning unavailable only when no valid projection exists or a purge/privacy fence is active), and Session admission and canonical redb reads never wait on DuckDB.

Session movement takes a directory lease before checking the destination, resolves its filesystem Project identity and records that Project. A conflicting removal makes the destination unavailable. Once the writer claims a move, the lease remains held through settlement even if the request is cancelled. An unchanged Location publishes nothing. A move to another Project retires the cached destination generation. Active execution is interrupted before `session.moved` publishes, and the selected agent is unchanged. Failures are reported to the request rather than replayed.

`YCODING_CHANNEL=beta ycoding-runtime --paths` prints the resolved global paths as JSON without creating files. Beta uses `ycoding-beta` roots. Every channel opens its native redb store or creates it empty at startup; each Meeting Location opens its native `meetings.redb` the same way when Meeting is enabled. Startup reads no SQLite file, import marker, or import journal, and creates none. SQLite files in the data roots stay unchanged. An unreadable or unsupported native store fails startup without reset or replacement.

`tests/support/launcher.rs` provides disposable temporary-XDG roots, real-binary spawning, bounded readiness, and child cleanup for Rust tests. `tests/support/launcher_service.rs` adds service registration reads and shutdown signals.

### Local lifecycle and mixed load

Build the release CLI with its sibling runtime and the two test executables. Set `base_cli` and `cli` to the absolute paths of the reviewed and candidate CLIs built with the same settings. Set `pressure` and `relay` to the exact candidate executables Cargo prints. Use one shared target, saving each build separately. Run serially on an otherwise quiet host with Python 3, `psutil`, Bun, the workspace dependencies and the macOS `heap` profiler. Use a fresh directory outside the checkout for `out`. Save each command's JSON lines and exit status separately. The fixtures use disposable profiles, synthetic inputs and a loopback Worker, never a deployed relay.

```sh
cargo build --locked --release -p ycoding-runtime --bin ycoding-runtime -p ycoding-tui --bin ycoding-tui
cargo test --locked --release -p ycoding-runtime --test combined_pressure --test connector_relay --no-run
python3 script/runtime-lifecycle-test.py "$base_cli" --calibrate "$out/noise.json"
python3 script/runtime-lifecycle-test.py "$cli" --noise "$out/noise.json" --fixed-cycles 1000
python3 script/runtime-lifecycle-test.py "$cli" --noise "$out/noise.json" --growth-cycles 1000
python3 script/runtime-lifecycle-test.py "$cli" --pressure-seconds 120 --pressure "$pressure" --artifacts "$out/pressure"
python3 script/runtime-lifecycle-test.py "$cli" --noise "$out/noise.json" --soak-minutes 60 --pressure "$pressure" --relay "$relay" --artifacts "$out/mixed"
python3 script/runtime-lifecycle-test.py "$cli" --noise "$out/noise.json" --soak-hours 8 --pressure "$pressure" --relay "$relay" --artifacts "$out/mixed-8h"
python3 script/runtime-lifecycle-test.py "$cli" --noise "$out/noise.json" --idle-hours 24 --artifacts "$out/idle-24h"
cargo test --locked --release -p ycoding-runtime --test session_read_latency -- --ignored --exact native_attachment_churn_releases_every_live_subscription --nocapture
cargo test --locked --release -p ycoding-runtime --test session_read_latency -- --ignored --exact remote_todo_dispatch_benchmark --nocapture
```

Long-run verification supports `--soak-hours <hours>` (such as `8` for the 8-hour continuous mixed soak), `--idle-hours <hours>` (such as `24` for the 24-hour idle stability run) or `--idle-minutes <minutes>`, `--settle-deadline-seconds <seconds>` (defaults to 65 seconds for short runs and 660 seconds for runs >= 1 hour so settling covers both the 65-second floor and the longest retirement deadline), `--sample-interval-seconds <seconds>`, `--max-idle-rss-mib <MiB>`, `--max-idle-threads <count>`, and `--vmmap` (optional macOS `vmmap -summary` region/stack sampling). Each run records binary identity (`sha256`, `size_bytes`, `realpath`) and writes structured JSON-line artifacts into `--artifacts`; exit `75` means the host window was contaminated and the command must be rerun on a quiet host into a fresh `--artifacts` directory rather than merged. The idle stability run checks cold, warm, idle-window (with flat-excessive RSS/physical/thread ceiling checks and sustained-drift checks across RSS, physical footprint, live heap bytes, live allocations, and idle CPU < 1% of one core), and final settled windows. The mixed soak additionally reports `cpu_seconds`, `total_ops`, and `cpu_ms_per_op` alongside latency percentiles and monitoring freshness.

Calibration records the largest within-run range from two warmed services, each with four 30-second idle windows, before measuring the candidate. The harness rejects a start above 20% host CPU, competing builds or workloads, changes to swap counters, or three consecutive intervals above 25% external CPU during measurement. Idle service names alone are not contention. On macOS use `vm_stat` Swapins and Swapouts, not page faults. Exit 75 means the window is unusable; never combine its samples with another run. Missing evidence does not establish a pass.

Fixed churn creates, snapshots and removes Sessions on one service and verifies an empty list. Growing history retains one rename per cycle, reports bytes per event, then removes the Session. Sample after 65 seconds of retirement. Measure idle CPU below 1% of one core **before** attaching `heap`; record profiler duration separately. Reject sustained growth when both end-to-end growth and the median pairwise slope scaled to the full window exceed the pre-recorded band for RSS, live bytes or live allocations. Each process must settle with no children, no increase in sockets and at most eight additional descriptors, four additional threads and 128 MiB of additional RSS. Separate pressure uses its first active sample, not the service baseline.

Allow at least 80 minutes of runner time for a one-hour soak, including setup and teardown. The independent crash/reopen and relay fixtures run before the measured interval. For the continuous workload, one registered runtime handles all four Sessions. Each overlapping round serves the synthetic streaming model, reads a file through a tool, compacts, writes, checks ordered live events and current Session state, queries Usage, holds an unread log and replaces local and remote connections. The driver checks the PID, source epoch and consecutive round boundaries against a single monotonic clock. A separate log records each call and recovery. OS samples precede monitoring reads; retained monitoring windows are not instantaneous task counts. Fixture tree RSS can double count shared mappings and is not the service's physical footprint.

The lifecycle harness checks each minute gauge against the live clock, not just the report's publication time. After warmup, active and queued Core and Read work, queued blocking work, event subscribers and active Store snapshots must each have a retained `lastObservedAtMs` no older than 75 seconds (60 seconds between samples, 10 seconds for publication and 5 seconds of scheduling margin). A 30-second mixed-load poll can see the same gauge twice. During mixed load, successive source observations must not move backward or skip more than 75 seconds. Polls must cover both ends and the intervening run with gaps of at most 45 seconds and advancing reports in one generation.

Cache and transcript bytes, projection lag, subscriber depth and lag, and Store observer lag are activity-driven. Each needs a sampled observation during mixed load, not on every poll. Warmup alone cannot supply it. Missing or stale evidence is `UNVERIFIED`. The JSON lines report `dropped` for the capture generation and `dropped_delta` since the preceding sampled report, or `null` without a baseline. [Operational monitoring](../../specs/operational-monitoring.md) is sampled and rate-limited. Drops indicate partial telemetry, not which metric was missed or whether any durable event was lost. Check delivery and ordering separately.

The mixed checks use nearest-rank milliseconds. Warm local reads must meet 10/25 at p95/p99, write acknowledgements 50 at p95, and write-to-observed freshness 100/500 at p95/p99. Local attachment through the first consistent snapshot has a p95 ceiling of 1,000. Remote read and event recovery each have ceilings of 3,000/5,000 at p95/p99. Keep detection, backoff, handshake and network RTT separate.

Warm relay timings use alternating reads from two clients. A WebSocket ping just before each read measures the client-to-relay round trip. Subtracting that one round trip leaves connector transit and relay, runtime and client processing. The separate dispatch benchmark times the same operation against a reused runtime dispatcher and authenticated fixture peer, outside the transport. Its percentiles are not subtracted from another run. Recovery starts when the connector is re-enabled, not when the first read is dispatched. The native benchmark checks 500 attachments, switches Sessions and interrupts every fifth subscription before normal disposal.

The automatic connector fixture uses a loopback QMux relay with production timers. It records detection, time to the successful dial (including rejected attempts), handshake, first correct Session read, restored subscription, first matching live event and Ping/Pong round trip separately. Read and live timings start when the proxy can accept a replacement or the relay resumes accepting upgrades. The managed pressure test runs against the registered release process and checks the PID, unconsumed live events, ordered replay, concurrent analytics and write acknowledgements.

```sh
cargo test --locked --release -p ycoding-runtime --test connector_events -- automatic_recovery_after_ --test-threads=1 --nocapture
cargo test --locked --release -p ycoding-runtime --test launcher -- --ignored --exact store_path::managed_recovery_pressure --nocapture
cargo test --locked --release -p ycoding-moq --test carrier -- --ignored mixed_bursts --test-threads=1 --nocapture
```

Use the [browser recovery driver](../../infra/cloudflare/AGENTS.md) for the other leg. Its loopback Worker uses a synthetic agent; it does not measure the Rust connector.

## Long replies

A [shortened reply](../../specs/session.md#durable-events-are-session-scoped) keeps the answer separate from tool summaries. Read the full public text in pages with `session.message`. Its offsets and search results exclude private reasoning. Use `record: true` only for the original structured record.

## Session file reads

`session.file.read` resolves the Session's recorded Location and reads up to 4 MiB from a regular file. Under its directory, on Unix, it opens each path component relative to the directory with no symlink following. An absolute path outside the directory is resolved and read only after the Session's `external_directory` permission check on both its requested and its symlink-resolved parent directory, so the Session's permission mode settles it and configured denies win; non-Unix hosts return an unavailable-file error. The request cannot name a Location. See [Web transcript file previews](../../docs/runtime.md#transcript-history) for how the browser uses this fallback.

`session.artifact.resolve`, `session.artifact.list` and `session.artifact.read` serve [artifact metadata, directories and ranges](../../specs/wire-operation-inventory.md#additive-frontend-boundary-operations). Runtime checks apply to each request, including static companions. No host opener or installed browser is needed to read evidence.

`session.file.open` resolves the Session's recorded Location and starts the macOS or Linux platform file opener for an explicitly requested regular HTML file, including outside the Session directory. The selected default application opens the original path with its companion files and normal authority. The result reports process start, not successful display; the request cannot select a Location.

## Location catalog services

Remote `catalog.get` resolves a Session or advertised workspace before reading the Location's catalog. The [command projection](../../specs/wire-operation-inventory.md#scoped-command-discovery) reads the composed command snapshot independently of other discovery. `tests/remote_derived.rs` checks this boundary through the connector.

`Core.catalogs` resolves `CatalogServices` from the canonical, backend-resolved `Location.Info`. Requests must have Location scope, and an explicit request directory must agree with that scope. The resolver supplies the same `Arc<model::Resolver>` and `Arc<agent::Service>` as the Location runner, the discovered command/reference/skill services, configuration diagnostics, and active built-in/process-extension IDs. It does not build a catalog during a request.

The standard dispatcher registers `provider.get`, `provider.integrations`, `provider.list`, `provider.refresh`, `model.default`, `model.list`, `agent.list`, `command.list`, `config.diagnostics`, `plugin.list`, `reference.list`, `skill.list`, and `generate.text` for the existing LOCAL_CLIENT descriptors. An absent resolver or an unavailable Location returns a declared typed failure.

`model.list` includes the permitted models and variants reported by an eligible local `agy` ACP session. A saved Antigravity credential does not supply models or change the route. A connected Grok account starts background discovery even when it is the only saved provider. If the initial snapshot has no Grok models, `model.list` waits up to five seconds for that discovery to publish a replacement, then reads the current snapshot. It does not initiate a refresh or invent models for an unavailable account.

`config.diagnostics` resolves current configuration on a blocking worker, not the connection reactor. It includes loaded plugin diagnostics only when the Location and configuration entries match.

Supply `ready` from Location initialization and `refresh` from its configuration reload and best-effort model-discovery lifecycle. Default-model and provider-integration reads wait at most five seconds for initialization and resolve the service snapshot again afterward. Other reads do not wait for refresh. Refresh must replace the runner and catalog snapshot coherently and publish the normal catalog update notification; discovery failures preserve usable prior state. Skill reads use the shared service's network memoization while rereading files on each list.

`skill.list` projects `Skill_Info.scope` with `skill::scope` from each skill's `location`: `PROJECT` when the Location's project directory contains it, otherwise `GLOBAL` when `<home>/.agents/skills`, `<home>/.claude/skills` or `<config>/skills` from `CatalogServices.roots` contains it, otherwise absent. Containment is lexical and component-wise, and a project directory that is not valid Unicode contains no skill. The shared `Location_Info` conversion omits `backendPaths`.

`CatalogServices.models` and `CatalogServices.generate.models` must be the same Arc; requests reject divergent services. Generation uses the runner's credential service, integration registry, and provider Executor. Its selection retains provider, catalog model, profile, and variant, while provider requests use the API model identity. It makes one stateless provider generation and stores no Session messages. Named-profile or variant failures do not switch models or accounts.

Wire conversion preserves complete model/default selection metadata, optional values, ordered permissions, and lossless strings. Local and remote model catalogs attach the same typed speed metadata without changing model IDs or provider request bodies. Secret-bearing configuration keys are excluded recursively from provider/model/agent request overlays; provider execution errors expose a fixed message and provider identity, not raw payloads or headers.

The replacement extension contract exposes loaded IDs through `plugin.list`; do not execute npm plugin entrypoints to populate it.

`session.status` uses a single published Session index revision and rejects a recovering index or an oversized status instead of returning a partial result.

```sh
cargo test --locked -p ycoding-runtime --test catalog_ops
cargo test --locked -p ycoding-core --test generate_text
```

## Backend configuration operations

The standard dispatcher serves `provider.configure` (2060), `mcp.configure`
(2061), and `frontendPackage.resolve` (2062). All require LOCAL_CLIENT and a
backend-resolved Location; remote-client and relay dispatch reject them.
`Core.platform` supplies the generation's configuration and cache roots,
`Core.catalogs.refresh` replaces its configuration/catalog generation, and
`Core.integrations` supplies the resulting real registration. Configuration
scope selects a backend global/project target independently of Location scope.

Production attaches `Configuration::with_mutation_policy(...)` while building
each generation and permits global writes, project writes and registry
presentation-package installation. Non-production constructions deny them until
an explicit mutation policy grants the corresponding operation. Location/path
validation and package validation still apply; a project-only grant never
authorizes a global write.

Provider configuration preserves JSONC, selects the native OpenAI-compatible
implementation, validates collisions, reloads and confirms real integration
registration without client polling. It neither writes credentials nor activates
a profile. Those actions remain on `integration.connect.key` and
`credential.activate`. MCP configuration preserves JSONC and persists the typed
definition before reload. Global nested `.ycoding` targets participate in global
discovery after the top-level global files. A configured replacement that reports
failed startup retains the previous usable generation and restores its configured
MCP definitions; authentication-required and intentionally disabled states remain
explicit. `mcp.add` remains live-only.

Pre-write failures return `ConfigurationWriteError`; a completed write followed
by failed reload or registration returns `ConfigurationPartialFailure` with its
target and stage. Results and errors contain no MCP environment, headers, OAuth
secret, raw error text or subprocess output. Cancellation/transport loss may
leave an uncertain mutation; do not automatically replay it.

Package resolution uses Core's `resources::frontend_package`, not the extension
supervisor. Installation requires `npm` on the backend PATH, uses its npm
configuration, installs dependencies with lifecycle scripts disabled, and returns
a verified backend-local descriptor with archive and entrypoint SHA-256 digests.
Cache reuse revalidates the archive and installed files. Assets are absent. A
same-host TUI may load that entrypoint; this grants neither remote asset transfer
nor backend JSX/plugin execution.

`tests/config_ops.rs` exercises all three operations through real production
composition, registration and MCP read models, plus closed partial failures,
scope policy and remote rejection. Its presentation fixture is packed and
installed locally with npm offline; no registry traffic is used.

```sh
cargo test --locked -p ycoding-runtime --test config_ops
```

## Location resources and debug reads

`fs.read` resolves the request Location through `Core.platform` and serves one file through `PlatformServices.filesystem` as an asset with its extension MIME type. Paths that escape the Location lexically or through a symlink, directories, missing files and a request directory that disagrees with the scope return `InvalidRequestError`.

`location.get` returns the backend-resolved Location and its Project with `backendPaths`: `home`, `state`, `config` and `worktree` (`<data>/worktree`) from the Location configuration roots. No other `Location_Info` projection carries `backendPaths`. When the Location directory is a directory, the read records it like TypeScript `Project.recordOpened`: one transaction inserts the Project row if absent and a `project_directory` row with no type or strategy if absent.

`session.attachment.read` acquires the Session's backend Location, roots the managed attachment Store at the configuration data root, and serves `session::attachment_read` as an asset. Invalid digests return `InvalidRequestError`, unknown Sessions `SessionNotFoundError`, unreferenced, foreign or failed-verification digests `AttachmentNotFoundError`, and references above 10 MiB `AttachmentTooLargeError`.

`debug.location` lists the cached Location keys. `debug.location.evict` removes the canonical key for the request Location scope; held leases keep their service set, the next acquisition builds a new one, and durable history is unchanged.

## Project member execution

`coordination.memberExecution` accepts a local operator request for the current Master and a revisioned Project roster. Core reports each root’s effective mode, change and error without sending input. The operation is absent from MCP and remote control. See [Project coordination](../../specs/coordination.md) and `tests/coordination_wire.rs`.

`coordination.detach` uses the same non-destructive [removal checks](../../specs/coordination.md#master-tool-project) as `project remove`. The Dots `project_member_delete` operation permanently deletes the Session, so it refuses removal while restart-loss notices remain undelivered.

## Project work reviews

`coordination.continuity` (6009) reads a single Project, including while it is paused. It uses the same private machine-scoped local and authorized remote dispatch as `coordination.board`, without accepting a caller-selected Location or adding an MCP tool. A missing or different `sinceRevision` returns the current bounded snapshot; the same revision returns metadata and empty outcome, worker and decision lists. `tests/coordination_wire.rs` covers both outcomes and the dispatch boundary.

The coordination worker in `src/coordination.rs` checks for due Project work at startup and every 30 seconds, independently of member events. Core decides whether to admit a [Master review notice](../../specs/coordination.md#master-review-notices) through the Session runner. The timer neither runs Board tasks nor grants authority. `tests/coordination_binding.rs` checks delivery for an overdue routine without a member event.

## Location Project identity

`Locations::location` resolves the Project with `platform::project_identity::resolve`, as TypeScript `Project.resolve` does, so a never-seen directory opens without a stored row. A recorded Project for the directory (a Session in it, a `project_directory` row, or a Project worktree) takes precedence only when its ID differs from the resolved ID; it then keeps that ID and its recorded worktree so Sessions and permissions already bound to it stay attached. When the IDs agree, the resolved worktree is the Project directory, so a linked worktree copy reports its own root. A root `session.create` inserts the Location's Project row if absent, without a directory row.

## Remote device enrollment and connector

`Control::open(state)` composes `Core.remote` from `<state>/remote.json` (the enable preference) and `ycoding_core::remote::Device` over `<state>/remote-device.json`, where `state` is `Roots.state`. Start the outbound connector with `Settings::new(Arc::new(control.device().clone()))`. `Device` implements `Credentials`; the connector resolves `enrolled()` and `access()` on every connection attempt, so an enrollment made after startup is used by the next `remote.set { enabled: true }` without a restart.

`remote.enroll` (LOCAL_CLIENT only) normalizes the relay origin, checks the enrollment-code format, rejects an existing enrollment unless `replace` is true, generates a P-256 device key, enrolls with the relay and stores the identity. Its result and `remote.get.device` are the redacted `RemoteDevice`; failures settle as `RemoteEnrollmentError` codes, or `RemoteEnrollmentPartialFailure` with the relay-assigned device when local persistence fails after the relay enrolled it. A missing machine name is `InvalidRequestError` on `payload.name`. Enrollment does not change the enable preference.

`Enrolled` binds the relay-assigned device ID and the pinned relay origin. `Credential::authenticate` rejects a credential for another device or minted at another origin as `Forbidden` and an expired credential as `Unauthorized`; the agent URL `ws(s)://<origin>/moq/v5/agent` derives from the enrolled origin. The connector is the v5 initiator over MoQ draft-16 on QMux over WebSocket (subprotocol `qmux-01.moqt-16`, bearer `Authorization` on the upgrade) and starts its machine after both MoQ subscriptions are accepted. It disables QMux RTT probing and the QMux idle timeout so the v5 heartbeat owns liveness. A relay close with v5 code `4401` before Ready stops the connector as `Unauthorized` (after Ready it renews the credential and reconnects), `4403` maps to `Forbidden`, and `4409` waits the conflict delay (60 seconds) before retrying. The device holds no account identity. The relay enforces account ownership by taking `ownerID` from the authenticated device credential and routing to the Durable Object named `v5:${ownerID}:${deviceID}` (`relayTarget` and the agent and client upgrade handlers in `infra/cloudflare/src/router.ts`).

A relay upgrade refusal maps HTTP 401 or 410 to `Unauthorized` and 403 to `Forbidden`, which stops the connector until the next enable; `remote.get` reports `credentialState` revoked for that device until a new enrollment. Store and enrollment-state failures map to `Setup`; other relay failures map to `Transport` and back off. After authentication, socket setup and protocol readiness share three seconds. The agent sends a Ping every second and waits up to one second for its matching Pong, subject to the delivery deadline. Ordinary retries start at 250 ms with jitter and cap at two seconds. An established connection requests a prompt probe on a route change or wake, without bypassing conflict backoff.

The binary v5 connector derives Session interest from relay-owned `SubscriptionSnapshot` controls. Each new interest runs its `event.subscribe`, which accepts the typed Session target through the backend and may boot its Location, as spawned work off the connector thread. When that work settles, the connector registers the subscription identity and queues `ResyncRequired` for the Session; a successful remote `event.subscribe` or `session.log` result for the Session waits until then, so the resync always precedes it. A failed interest leaves the connection running: remote `event.subscribe` and `session.log` requests for a Session without an accepted interest settle `InvalidRequestError` with kind `unavailable`, and the next snapshot that names the Session retries the interest. The connector shares one bounded global event observer across the union, and releases that observer when the last accepted interest leaves or the connection ends. Repeated clients use the same accepted identity without replacing its queued events. Remote `event.subscribe` requires identical Session targets in the outer scope and typed payload; unknown Sessions return a typed failure without registering interest.

Each new union interest advertises the backend process source epoch with `ResyncRequired` before its subscription Result. Successful Result handoff settles that RPC against the registered identity using the explicit canonical epoch. Public durable and ephemeral events use the same encoder as the local event stream; events wait for subscription settlement, remain ordered, and retain protocol delivery charges until relay consumption. Queue pressure retains one held feed item and stops draining the bounded observer; observer overflow ends the connection for reconciliation. Inventory invalidation has a separate filtered observer. A remote `session.log` runs through the connector in pages of 128 records and ends with a synced record unless `follow` is set; it requires the Session to resolve in the runtime's own inventory.

The connector retains completed RPC results under temporary normal-queue pressure and admits smaller results that fit. Cancelling the request drops its retained result. An oversized result settles with a typed refusal when the refusal fits. The [runtime read deadlines](../../docs/runtime.md#runtime-liveness) stop waiting for slow reads without replaying their handlers or classifying the machine as offline.

Local and connector dispatch both use `dispatch::session_decision` to serialize permission replies and rejections, guardrail replies, cancellations and retries, question replies and rejections, child answers, review decisions and interaction resume/stop separately from ordinary Session writes. A pending decision can therefore release a waiting write on the same connection. The handler budget remains 32: ordinary work can fill 24 slots; four more are available to Session intent and the last four to decisions. Priority does not grant permission or resolve a review. Form replies and cancellations retain their scope. Interrupt and remove do not wait for earlier ordinary Session writes. Handler pressure settles only the affected request; cancellation of a running mutation does not free its permit early. `tests/session_ingress.rs` covers the two transports with a suspended model switch and a following selection.

For the optional browser evidence journey, set `YCODING_WEB_CHROME` to a supported Chrome for Testing executable and `YCODING_TEST_EVIDENCE_CLIP` to a synthetic 24-second fast-start H.264 MP4 (10–64 MiB) before running `cargo test --locked -p ycoding-runtime --test connector_relay`. The Chrome transcript fixture on loopback port 4877 passes only artifact operations to the test's REMOTE_CLIENT peer. It opens the exact run, pages 312 distinct entries, plays the clip and seeks to 22 seconds. The browser does not need the runtime filesystem. Use the same fixture with Desktop's [offscreen player](../desktop/AGENTS.md).

`tests/connector_relay.rs` starts disposable workerd/D1 through the connector-specific Bun harness, enrolls the real Rust device through `/api/devices`, and verifies the Rust AGENT connection, shared subscriptions, canonical epochs, ordered live/durable delivery and release with REMOTE_CLIENT peers. Install tooling in this checkout with `bun install --frozen-lockfile`; the harness stops its Worker on exit and retains diagnostics in its worktree-owned scratch directory. It waits for the relay's `/api/devices` online state, which proves receipt confirmation beyond the initiator's local `State::On`.

```sh
cargo test --locked -p ycoding-runtime --test connector --test connector_events --test connector_relay --test remote_derived --test remote_enroll
```

### Connector notifications

Each connection publishes the v5 `Status` and `Completions` controls from fresh runtime state. Status uses the same bounded Session index projection as `session.status`, coalesces changes at 250 ms, and suppresses unchanged frames. The index retains the highest-priority pending need for each family through live sources and open reviews. A reconnect reads pending needs even for idle Sessions without resolving or loading their Locations. Request attention, failed roots and lost roots merge into the bounded attention set, with sanitized root titles and permission-before-question-before-review need precedence. Request and lost attention take precedence over the failed marker.

Completion synchronization replays root-only pages of at most 200 durable receipts in Session-ID order, with `more` marking continuation. A receipt observed during the baseline restarts replay; after baseline settlement, live `session.work.completed.1` receipts are forwarded individually. Read and enqueue failures defer retry on the same connection. Reconnect replays the baseline and current status without replaying mutations.

An oversized subscribed event emits a scoped `ResyncRequired` after the preceding scoped event receipts settle. The relay distinguishes this same-source-epoch invalidation from backend epoch replacement, forwards it only to accepted subscribers of that Session, and keeps its projection-free forwarding owner ready for later events. Each affected client owns canonical snapshot/bulk hydration; unrelated subscriptions and connection epochs stay intact. A genuinely changed backend epoch retains the existing replacement behavior. Status and inventory invalidations skip clients whose handshakes have not established; the latest cached status is delivered when a client establishes.

`tests/connector_status.rs` covers family aggregation, request precedence, failure attention and reconnect. `tests/connector_relay.rs` drives real request state and Core-validated completion receipts through the Rust connector and local workerd, verifies relay attention/completion notices, and decrypts intercepted Web Push records to assert both notification categories and their Session identity. The model/tool exchange is a durable-event fixture; the real Core completion validator owns receipt publication.

The real-workerd test also publishes a projected 2,320,000-character assistant text event, verifies scoped resync and exact canonical typed-bulk recovery, and proves that the affected stream resumes while another Session keeps delivering with unchanged browser connection epochs.

### Native event subscriptions

Each native `event.subscribe` stream reads a strict feed subscriber with a bounded queue (4,096 items). A subscriber whose queue overflows is dropped from the feed and its subscription ends with a plain `StreamEnd` after the batches already queued for it; that is the only frame the overflow produces. The connection stays open and every other subscription, including another on the same scope and socket, keeps delivering in order. No `ResyncRequired` is sent, because it would invalidate every subscription on the scope.

The native client resumes from its last durable `sequence` through `session.log` with `after`, which replays missed durable events without gaps or duplicates. `tests/events.rs` drives overflow with a late same-scope sibling through the wire. Clients that only need Recall, lifecycle, or execution history use the paged [`session.log.read`](../../specs/session.md#runtime-observations) operation instead.

A connector connection also sends `InventoryInvalidated` once it is established. When the derived views still lag at that moment, the connector keeps one invalidation pending and sends it on the first view-progress commit; when the views are current it sends nothing more. A local archive or restore also invalidates remote inventory once the views are current, even for a Session with no live subscription. Repeating the same change publishes no new lifecycle event. `tests/connector_view_push.rs` covers these cases.

An accounting publication wakes Usage readers, not the connector's inventory subscription. A quota publication for the current Location generation wakes both. Opening a custom report therefore does not reload a phone sheet by itself. The production composition test `preparing_real_usage_reports_does_not_signal_inventory` checks two report limits against an isolated analytics store.

## Dots conversations

The private executor's [`task_delegate`](../../docs/executor-bridge.md#delegate-work-from-a-dot) tool binds a new Session to its calling Dot for decision and outcome delivery. The runtime restores outstanding watches from the store when the executor reconnects. This tool is not a relay or local HTTP operation.

The Dots handlers expose thread inventory, task updates, transcript reads,
messages, interrupts, pending requests, answers, and runtime resume through the
existing v5 operations. Core owns REST reads, projection, and the durable
conversation connection. Runtime supplies its socket adapter and joins the
conversation owner during shutdown. The CLI uses the same v5 client.

Conversation requests bind the current attachment, access revision, profile,
credential, account, and account generation. A definitive HTTP 401 permits one
credential-owner refresh within the original deadline. Uncertain mutations are
not retried. Socket admission distinguishes expired queued work from admitted
work whose result is unknown; reconnect restores thread subscriptions only.

Access commits publish a Store-owned revision signal. Runtime retains a joined
watcher that refreshes the Host configuration after a commit even if the setter
caller was cancelled. Direct Core compositions must own that watcher themselves;
the synchronous Host listener alone runs only after the setter resumes.

## Voice media

`Core::register_voice_handler` installs one `VoiceHandler` shared by local connections and the outbound connector. The handler receives `VoiceContext`, `VoiceStart` and `VoiceDuplex`. Its future runs on the runtime pool and must release resources on cancellation; either a terminal event or the return value settles the stream. A handler must compare a provider interruption’s output ID with its active output before emitting `Interrupted`. For server-detected speech, emit that status in order after the associated audio and keep the item eligible for one played-sample cursor. The transport maps only typed, payload-free errors. See the [media contract](../../specs/moq-transport.md#conversational-voice) and `tests/voice_media.rs` for local WebTransport, QMux and browser-to-connector loopback coverage.

A start with `check = true` runs the handler's admission and credential resolution up to the provider connect and returns there, so a route check and a conversation start share one authoritative validation; `voice_media` answers a successful check with `Ready` then `End`, and a refusal with an unbound `Error`.

## Remote request placement

Remote dispatch resolves placement from backend state, independently of local
Location scopes. Session scopes use the recorded Session Location and reject
deleted or unavailable placements. Form scopes name the owning real Session,
not a Form ID or the local global sentinel. Advertised workspace scopes use the
current workspace inventory and revalidate its Project before dispatch.
Machine-scoped provider quota reads use the backend process working directory
with no workspace identity, matching the TypeScript server's default request
placement.

Provider quota handlers consume a prepared publication from the trusted
`ProviderUsageServices` binding, which supplies both the quota service and its
required Location generation. Production resolves the current loaded generation
without acquiring a new Location; handlers reject retired Location leases.
Unavailable accounting or quota publications return the declared unavailable
result instead of starting preparation from a read.
Quota publication runs independently of report preparation. When an accounting
summary becomes ready, it wakes the quota maintainer so a pending Location can
publish against that accounting revision without waiting for other reports.

Remote `fs.find`, `shell.output`, `providerUsage.list`, and `session.create`
reject caller-supplied Location fields, including empty Location wrappers.
Filesystem search accepts Session or advertised workspace scope and returns
relative paths with file URIs and no local Location result. Shell output accepts
only its recorded Session owner and omits the local Location result. Provider
quota reads retain the canonical resolved `Location_Info`. Session creation
requires a stable root ID and advertised workspace; reuse must match that
workspace's current placement. Local scopes, path selection, result Locations,
and filesystem entries remain unchanged.

`session.list` has one handler for local and remote callers: it reads the lock-free `SessionIndex` (`apps/core/src/session/index.rs`) in O(log N + limit) without scanning the full Session inventory or cold-booting Locations. It serves `asc`, `desc`, `pinned` and `active` order, status and summary search, limits of 1–200, and opaque cursors only where another page exists; each cursor carries its page's filters, so a request with only a cursor continues the original query. The dispatcher's remote-caller flag decides only what `workspace` names: a remote caller passes an advertised workspace token, resolved and placement-checked through `remote_derived::target`, and a local caller passes a workspace ID. `tests/remote_session_list.rs` covers both callers.

`tests/session_read_latency.rs` also exercises directory and child lists mixed with point reads across two [local send windows](../../docs/architecture.md#local-transport) on one native connection. It counts runtime invocations separately from caller deadlines and checks typed cursor rejection followed by a valid list.

`tests/remote_placement.rs` exercises these boundaries with the real Session
store, Location services, filesystem search, shell and quota services through
authenticated connector dispatch.

## Local Session controls

Two matching local-client operations share the [private Session boundary](../../specs/wire-operation-inventory.md#additive-frontend-boundary-operations). Neither is an MCP tool or a Remote operation.

- `session.subagent.removeFinished` checks the selected children again in the deletion transaction. To reconcile a missing reply, read the receipt with the original command and targets. `cargo test --locked -p ycoding-runtime --test remove` covers the operation and its separation from whole-family deletion.
- `cue.profile` resolves the Session's Location and enforces access to the requested [profile and collection](../../docs/cue-retrieval.md#profile-controls). Status does not install a model. Run `cargo test --locked -p ycoding-runtime --test session_local_operations cue_profile::` and the matching `terminal_workbench` cases in the TUI.

[Features and Learning](../../docs/runtime.md#features-and-learning) are optional sections of the prepared Usage view. `cargo test --locked -p ycoding-runtime --test usage_dashboard_staged --test harness_operator` checks staged publication and operator controls. A missing feature report does not invalidate the accounting summary.

## Session ingress

`session.create` and the `session_create_in_directory` MCP tool accept an
optional `title`: trimmed, nonblank, at most 120 characters, and free of control
and bidirectional-override characters. A request without one creates the Session
as `New session - <timestamp>`. An invalid title refuses the creation.

`session.autonomy.set` accepts exactly one control per request: `goal` (a
nonblank string, `true` to resume the retained goal, or `null` to stop it) with
an optional `maxNoProgress`, `defer` as a boolean, `execution` as `sandboxed`
or `full_access`, or a nonempty subset of `permissions`, `guardrails` and
`answers`, each `manual`, `approve_for_me` or `auto`. The connector and local
`ycoding_app` catalog use the same description and descriptor-derived options;
local mutations additionally require `requestID`. Only user-authorized settings
changes may be sent.

Client goal text enters the generation-fenced request path: acceptance precedes
synthesis and the initial synthetic steer. A failed or superseded calculation
does not replace the Goal. The Core `goal` tool instead lets the running Session
set, update, stop and clear its own Goal without a helper call or wake.

```sh
cargo test --locked -p ycoding-runtime --test team --test goal_autonomy
cargo test --locked -p ycoding-core --test session_goal
```

The standard dispatcher registers `session.command`, `session.shell`, `session.skill`, `session.skills`, `session.resolveSkillConflict`, `session.compact`, `session.generate`, `session.move`, `session.switchAgent`, `session.switchModel`, and `session.subagent.launch`. Each resolves the Session's backend Location, then `CatalogServices.session`:

- `runner`: the Location's `session::runner::Local`. Its Location and `models` Arc must equal the catalog's.
- `generate`: the Location's `session::generate::Service`, with the same Location.
- `destination`: optional `DestinationServices` for `session.move`, `resolve: Fn(location::Ref) -> Boxed<Result<location::Info, String>>` and `invalidate: Fn(location::Ref) -> Boxed<Result<(), String>>`. Production composition supplies both.

Absent or disagreeing owners return a declared typed unavailable failure.

The native `session.deleteMessage` mutation removes a direct user message only if it belongs to the requested Session and is still unread; the Store checks both conditions in the deletion transaction. Missing Sessions or messages return typed not-found errors, and consumed or non-owned messages return `MessageDeleteRefusedError` with `read` or `not_owned`.

- `session.command` admits one prompt per message ID under a per-ID lock. A reused ID returns the admitted record without evaluating again. The command agent wins over the requested agent; the model is the command model, then the command agent's model, then the requested model. Agent and model switch attempts complete before admission. A context-blocked model switch admits the evaluated command on the prior model without a switch-blocked notice; any attempted compaction retains its own lifecycle events. A model resolution failure is a `CommandEvaluationError` with the resolver's message and admits nothing. Commands absent from the catalog evaluate a matching sanitized `server:prompt` MCP prompt through the Location MCP service. Attachments materialize like `session.prompt` attachments before evaluation, and only when the message ID is not yet admitted.
- `session.shell` reserves the Session transition, waits for the drain to go idle, asserts the `shell` guardrail, runs the command in the Session directory, and publishes `session.shell.started.1` and `session.shell.ended.1` with up to 1 MiB of output. Optional-sandbox warnings are projected as `metadata.sandboxWarnings` on the Shell message. Live `event.subscribe` delivery enriches `session.shell.started` with this committed projection's metadata through the existing v5 event payload; stored event rows and `session.log` omit publication metadata. A required sandbox without a backend fails before any message. Execution wakes afterwards.
- `session.skill` refuses denied or unknown skills as `SkillNotFoundError`, publishes one activation per active skill, and resumes the Session in the background unless `resume` is `false`. `session.resolveSkillConflict` deactivates the loser of an active skill conflict with reason `conflict_resolved`.
- `session.compact` never interrupts the drain. Under the Session compaction gate it joins a pending job or admits a manual one, then runs it to settlement. Conflicts, including a missing completed boundary or an unresolvable model, return `ConflictError`.
- `session.switchModel` runs inside the Session transition. It resolves the target with a fresh profile binding and refuses a nonpositive input budget before interrupting work. It then interrupts, checks the fit against the target lowering, and compacts at most once with a mandatory job. It returns `ModelSwitchBlockedError` with the pre-compaction metrics when the history still does not fit. Selection publishes `session.model.selected.1` plus `session.profile.bound.1` when a profile is bound or cleared. Resolution and compaction failures return `UnknownError` with a reference; an unavailable profile returns `InvalidRequestError` on `model.profile`. Unavailable models, variants, and provider packages retain distinct `model-unavailable`, `variant-unavailable`, and `unsupported-provider` log categories and the TS server's corresponding user-facing messages. Validation failures leave active execution and durable rows unchanged.
- `session.move` resolves the requested directory against the current Location, leases and validates the destination, interrupts work, invalidates a destination in another Project, and publishes `session.moved.1`.
- `session.switchAgent` refuses the `decision` agent. `session.generate` makes one stateless generation. `session.subagent.launch` preflights and launches a background child with the configured `subagent_depth`.

```sh
cargo test --locked -p ycoding-runtime --test session_ingress
cargo test --locked -p ycoding-core --test session_ingress --test session_compaction_runner
```

## Prompt attachments and uploads

`session.prompt` and `session.command` materialize `files` through the Session's backend Location before admission with `session::attachment_admission`: the managed attachment Store is rooted at the Location configuration data root and image limits come from the Location configuration. A reused message ID returns the admitted record without resolving or importing attachments again. Attachment failures return `InvalidRequestError` on field `files` and admit nothing.

Local clients may attach any `file:`, `data:` or managed URI the backend can read. Remote peers may attach `file:` URIs whose resolved real path lies inside the Session Location, URIs equal to a non-hidden catalog reference or an MCP resource, and `ycoding-upload://` references; anything else returns `Attachment is outside the Session Location and current catalog`. An upload reference resolves only to a completed staged upload on the same connection and Session. An incomplete, expired, replaced or foreign reference returns `InvalidRequestError` on `files` before admission.

Local clients, remote clients, and relays use `session.attachment.upload` to stage bytes in memory. Pieces of one lowercase UUID v4 upload arrive once, in order, on the same connection and Session, with `index` 0–1023, 1–21000 raw bytes, and `offset` equal to the bytes received so far. An upload holds at most 20 MiB, and a connection retains at most 64 uploads and 40 MiB. Intermediate results return the byte count. The last result returns `ycoding-upload://<uploadID>` for prompt or command admission on the same connection and Session. Repeated, out-of-order and post-completion pieces are rejected. An upload expires 10 minutes after its last piece or resolution, and closing the connection clears its staged uploads. Errors are `Connector_Error` with code `invalid_message` or `message_too_large`.

Admission detects the staged file's content type, applies image limits, and stores the resulting bytes under `attachments/sha256/<first-two-hex-digits>/<digest>` in the data directory. The admission receipt carries the managed reference. The Unix abandoned-writer sweep checks only old private `.imports` files under the digest shard, skips active locked writers, and does not reap completed blobs or in-memory uploads.

The native dispatcher records a `prompt admission` event at INFO for each `session.prompt` it settles. Its outcome is `accepted`, `queued`, or `rejected`, with a fixed reason code and hashed references to the request, Session and admitted input when available. The event omits prompt content, attachment details and error text. Admission confirms durable storage; execution can still be pending.
