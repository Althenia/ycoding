# Connector guide

The connector is the runtime's single outbound connection to the relay Worker. It carries v5 requests and events for an enrolled device and nothing else. It must never give the relay, or a browser behind it, authority the runtime would not give a local client.

## Layout

| Path | Responsibility |
| --- | --- |
| `transport.rs` | Connector thread, backoff, the single QMux WebSocket to `/moq/v5/agent`, the v5 `Connection` as initiator, remote dispatch, and dynamic MoQ track admission in `Mapping::Tracks` mode |
| `wake.rs` | Route notifications, macOS power events, clock discontinuities and jitter for reconnect supervision |
| `credentials.rs`, `lifecycle.rs`, `lock.rs` | Enrolled device and credential checks, enable preference file and `Control` state, the `remote-connector.lock` guard |
| `operations.rs` | The `remote.get`, `remote.enroll` and `remote.set` handlers and the `authorize` hook for remote requests |
| `events.rs` | Session subscriptions derived from the relay's interest snapshots, shared feed observer, remote `session.log` pages |
| `feeds.rs` | Backoff and resubscription for the connector's own event subscriptions, and the fixed `cause` labels for local faults |
| `notifications.rs`, `quota.rs` | Status and completion controls, quota-pace claims |
| `mcp.rs`, `mcp/` | The `ycoding_app` MCP catalog behind `POST /mcp` and the Dots executor; `mcp_events_authorization.rs` holds event leases |

## Rules

- The connector dials out only, at the path derived from the enrolled origin. Credentials come from `Credentials` on every attempt, so enrollment after startup needs no restart. `Device` owns one in-flight credential renewal per enrollment and origin: network-only reconnects reuse an eligible, still-valid in-memory access credential before its renewal window without persisting access tokens, concurrent callers share the in-flight outcome after rechecking binding, epoch and expiry, and disable/stop, `4401`/`4403`/revocation, or enrollment/origin changes invalidate the cache. Rate-limit/quota (`429`/`503`) and persistent upstream renewal failures enter a bounded jittered shared cooldown (honoring explicit `Retry-After` up to 86400 seconds with positive jitter so daily quota resets are never retried early) that suppresses futile retries and surfaces rate-limited status; in-place renewal uses bounded jittered backoff on transient failures while keeping a healthy connection open. A relay refusal of a fresh credential stops the connector until the next enable (while a `4401` on a reused or established credential invalidates and retries once with a fresh credential).
- Admit a request only when the descriptor lists both `RELAY` and `REMOTE_CLIENT`, and only for an authorized `Peer`. The peer's Session must resolve through `remote_derived::target::verify`; a remote request never selects a Location. `session.file.read` reads a path inside that Session's directory, or an absolute outside path only after the Session's `external_directory` permission check. `session.file.open` starts the Session machine's native opener only for an explicitly requested regular HTML file and is a mutation.
- Each new Session interest runs its `event.subscribe` through `spawn_work` and advertises the runtime source epoch with `ResyncRequired` before any successful remote `event.subscribe` or `session.log` result for that Session, which waits for the interest to settle. Those results settle `unavailable` when the Session has no accepted interest, since the relay accepts an EVENTS result only after the Session's source epoch; a failed interest never closes the connection and is retried when a later snapshot names the Session. Events stay ordered and wait for subscription settlement without artificial inter-frame sleeps; legacy pending overflow retires only the stalled Session subscription (`StreamEnd`) instead of dropping the whole connector, and a local feed overflow ends only the tracks that feed filled (`TooFarBehind`, or `StreamEnd` on a legacy stream) before resubscribing with backoff; it never ends the connection.
- An event with no wire shape ends only its Session subscription (`retire_interest` sends `StreamEnd`) and logs `remote event stream ended because an event has no wire shape`. Never map it to `Error::Incompatible`: that error is terminal and stops the connector until the user turns Remote on again.
- The connector thread drives only the carrier, the v5 machine, its heartbeat and credits. Request handlers and track publishers start through `spawn_work` on the global `CorePool` (on the connector thread only when no pool is installed), and nothing on the connector thread may block or boot a Location: a stalled thread starves the heartbeat and the relay retires the agent as stale. Legacy subscription and log-feed checks use the storage-only `remote_derived::target::verify_recorded`.
- Handler work is bounded by `PENDING_REQUESTS` permits. The relay frees a request slot when it cancels, while a cancelled mutation that already started keeps its permit until it finishes. A request that finds no permit settles alone without closing the connection. Reads that declare `ConnectorError` use `internal_error` for backend capacity and service failures, not `agent_unavailable`. Session decisions classified by `dispatch::session_decision` serialize separately from ordinary writes to that Session, using the same permits and authorization. Other mutations serialize by Session, form or workspace; machine and global scopes serialize by operation within that scope. `native.mcp.call` runs independently. A cancelled request still waiting for its mutation lane releases its permit at once.
- A completed result that fits an empty normal queue waits for space without blocking smaller sibling results. Cancellation removes a retained result. Asset data stays behind its metadata, and an event subscription starts delivering only after its accepted result crosses the handoff boundary.
- A handshake that does not reach Ready before its deadline is `ConnectionFailure::HandshakeTimedOut` (cause `handshake_timeout`) and is retried with backoff; only a close the peer sends, or a protocol fault in its frames, may become `Error::Incompatible`.
- The [voice pair](../../../../specs/moq-transport.md#conversational-voice) requires an established authorized Peer and verified root Session placement. Never share, resume or persist the pair.
- In `Mapping::Tracks` mode, incoming relay `TrackRequest`s for `session/<id>/live` and `session/<id>/log/<subID>` verify Session placement (and parent placement for children) via `remote_derived::target::verify_recorded_async` before accepting, reject backend failures with `REQUEST_ERROR_INTERNAL_ERROR` and invalid or unauthorized requests with their own codes without closing the connection, and re-verify on `session.moved.1` (ending only that track with `PUBLISH_DONE UNAUTHORIZED` on owner drift). `index` emits compact `IndexNotice` records with no transcript text or raw local directory paths. `Decision::TrackStalled` resets only the stalled track via `reset_track` and never closes the connection.
- Supervision logs each attempt at INFO with its `attempt`, fixed `cause` label, `established_ms`, backoff `delay_ms` and `recovered_after_ms`, so a reconnect loop is visible without debug logging.
- Status and completion publication reads fresh runtime state and replays no mutation on reconnect. Use `outstanding::roots` on one published Session index revision for pushed status and `session.status`; never list the Session inventory or load a Location to resolve a pending need. Notifications carry Session IDs, need categories and sanitized root titles, never message text or tool output.
- One local server owns the connection per data directory (`remote-connector.lock`). `lock.rs` enforces both the OS file lock and a same-process held-path set so a second connector in the same process cannot bypass the lock. Never remove or bypass the lock.
- The connector disables the QMux idle timeout and RTT probing; the v5 heartbeat owns liveness.

## Changing it

1. Add the failing case first in `apps/runtime/tests/connector.rs`, `connector_events.rs`, `connector_status.rs`, `connector_view_push.rs` or `connector_liveness.rs` (its own process, because it installs the global `CorePool`); they run against the local relay stub in `tests/connector_support`. Use `connector_relay.rs` only for a behavior that needs the real Worker.
2. Change the module. If an operation becomes remote-callable, change its roles in `protocol/ycoding/v5` and review it as a change of remote authority.
3. Update `infra/cloudflare` when the relay contract moves, [Remote deployment](../../../../docs/remote-deployment.md) for operator-visible limits, and the connector sections of the runtime [README](../../README.md).

## Checks

```sh
cargo test --locked -p ycoding-runtime --test connector --test connector_events --test connector_status --test connector_view_push --test connector_liveness --test remote_enroll --test remote_placement --test retired_remote_operations --test remote_request_capacity --test moq_tracks
cargo test --locked -p ycoding-runtime --test connector_relay
bun test --cwd infra/cloudflare ./test/relay-core.test.ts ./test/relay-moq.test.ts
cargo fmt --all -- --check
cargo clippy --locked -p ycoding-runtime --all-targets -- -D warnings
```

`connector_relay` starts a disposable local Worker through Bun and needs the dependencies from `bun install --frozen-lockfile`.
