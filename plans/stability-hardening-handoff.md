# Stability and transport hardening handoff

Branch `claude/sweet-thompson-c4am7r`, based on `main` at `a837ec03`. Nothing is merged, tagged or published. This note is temporary. When the work lands, move the behavior into `docs/` and `specs/` and delete this file.

## Local setup

- Export `ORT_LIB_LOCATION` (the onnxruntime library directory), `ORT_PREFER_DYNAMIC_LINK=1` and `CARGO_INCREMENTAL=0`. The runtime exits before readiness when the dynamic loader cannot find `libonnxruntime.so.1`.
- On Linux, sandboxed shell tests (`remote_placement`) need `bwrap` (bubblewrap).
- Build test binaries once with `cargo test --locked -p <crate> --test <file> --no-run`, then run the printed executables by test name. They don't hold the Cargo lock while they run.

## What the branch changes

Each item names the root cause, then the fix.

- **Request handlers ran on the runtime's I/O thread.** The connection accept loop, QUIC/WebSocket I/O and `/api/health` share that thread with every handler. `offload` in `apps/runtime/src/connection.rs` now runs handlers and lanes on the `CorePool`, pinned by Session. Live-track admission goes through the same path.
- **Navigation reads ran synchronous store reads inline.** `session_pending_list`, `todo_list`, `session.subagent.list` and the autonomy view now use `exec::spawn_blocking`. `session.active` skips the Location gate (`dispatch.rs`).
- **Gap between snapshot and live stream.** A live-track subscribe returned before the server registered its feed subscriber. The client now awaits SUBSCRIBE_OK (`apps/moq/src/session.rs`, `apps/client/src/driver.rs`). The server subscribes to the feed before it accepts (`apps/runtime/src/tracks.rs`). A full delta-subgroup command queue now drops only that delta.
- **`session.permission.approved.1` had no wire shape**, so it ended live tracks. Fixed in `apps/runtime/src/log.rs`.
- **A degraded SessionIndex served stale snapshots.** Reads now get a typed `projection_recovering` error. Commits made during recovery go to a backlog and are re-applied (`apps/core/src/session/index.rs`, `session_list.rs`, `decision.rs`).
- **The remote connector starved its thread, and a handshake timeout was terminal.** Covered in `apps/runtime/src/connector/` and the new `tests/connector_liveness.rs`.
- **The provider MCP bridge served one relay connection at a time.** It now serves them concurrently (`apps/core/src/resources/provider_mcp.rs`).
- **Antigravity catalog discovery and the capacity probe ran on the caller's thread.** Both now run on the pool (`tools/builtin/antigravity.rs`, `antigravity/acp.rs`).
- **Startup.**
  - A stale-registration race and a respawn loop. Registration is now withdrawn before the listener closes, and a contending launch yields with exit 0.
  - A `compio::signal` SIGABRT, replaced by the pipe-based `unix_signals` (`apps/runtime/src/launch.rs`). The TUI launcher waits on a held registration lock.
- **TUI.**
  - `reset()` blanked the view. There is now a recent-view cache of 8 Sessions.
  - One track failure lost the whole feed. Tracks now retry individually with 100 ms to 5 s backoff (`apps/tui/src/session.rs`, `transcript.rs`, `feed.rs`).
- **Desktop.** Transient reconnects now retry, the connection must stay up 30 s before it counts as stable, and Reconnecting shows its cause (`apps/desktop/src/connection.rs`, `client.rs`).
- **Signing.** There was no unified contract and the designated requirement was implicit. Now one contract lives in `script/macos-signing.sh`, used by `release.yml` and the build scripts.
- **Usage reads.** Retention settings are prepared state, and the read-time `PricingCache` is removed (`production.rs`, `usage.rs`, `provider_usage.rs`).

## Verified in the cloud session

All results below were run in the cloud session, at or before this branch's last commit. Rerun them locally before relying on them.

| Suite | Result |
| --- | --- |
| client lib | 8/8 |
| core lib | 95 |
| moq carrier | 19 |
| runtime `connector` | 29 |
| runtime `moq_tracks` | 9 |
| runtime `remote_session_list` | 11 |
| runtime `session_read_latency` | 6/6 |
| runtime `connector_liveness` | 1/1 |
| runtime `launcher` | 67 passed, 1 ignored |
| runtime `remote_placement` | 8 |
| TUI | 295 |
| Desktop `native_events` | 5/5 |

- Live-track measurements:
  - Commit-to-client over 500 events: p50 3.94 ms, p95 4.91 ms, p99 5.35 ms, max 7.16 ms.
  - 2000 subscribe/unsubscribe cycles in 3.34 s; resident memory grew 2.3 MB; thread count stayed the same.
- Startup timings, debug build:

  | Path | Cold | Warm |
  | --- | --- | --- |
  | Managed runtime, health 200 | 853 ms | 210 ms |
  | TUI end to end | 963 ms | 77–79 ms |

## Open defects

1. **A live track can miss the first commit above the snapshot watermark.**
   - Test: `track_churn::session_live_track_hands_off_from_snapshot_watermark_without_gap`. It fails intermittently at round 0 (about 1 run in 8).
   - Instrumented evidence: the server accepts the track, and its first `subscriber.next()` returns `None`. The commit then lands at sequence 1 with watermark 0, yet the feed's wake callback never fires for that subscriber.
   - So the commit is never routed to the subscriber, which is a different failure from a lost wake.
   - Next: check whether the feed publish for that commit can run before `subscribe_inner` registers the entry, even though the client has seen SUBSCRIBE_OK. Compare publish order in `apps/core/src/event_feed.rs` against the admission in `connection.rs`.
2. **`session.snapshot` stalls after about 120 subscribe-plus-snapshot rounds on one connection.**
   - Same test. Every run times out with `Elapsed` at round 120.
   - Pure subscribe churn does not reproduce it: 2000 cycles pass.
   - Suspect a request or track budget that unsubscribed live tracks never release (`MAX_REQUEST_ID`, or per-track credits) when calls are interleaved.
3. **ACP tool calls through the provider MCP bridge never settle.** This also fails on `a837ec03`, so it predates the branch.
   - Failing `provider_acp` tests:
     - `native_acp_turn_gates_tools_and_replays_after_client_reattach`
     - `antigravity_subscription_tools_route_configured_children_through_the_session_runner`
     - `claude_subscription_tools_route_configured_children_through_the_session_runner`
   - What does work:
     - The relay authenticates, and the bridge answers `initialize` and `tools/list`.
     - The agent's `session/request_permission` gets `allow_once`.
   - Then `tools/call` never returns and no `session.tool.*` event is written.
   - Next: trace whether the ACP turn consumes the proposal (`bridge.next()` in `apps/core/src/resources/acp/language.rs`, around lines 2158 and 2247).
   - The new `navigating_an_antigravity_family_with_running_children_keeps_one_connection_and_health` test depends on this path and cannot produce navigation p50/p95/p99 until it is fixed.
4. **Other failures.**
   - Confirmed on the baseline build:
     - `usage_ops::quotas_are_location_owned_normalized_and_best_effort_with_stale_and_partial_failures`. It conflicts with the stale-while-revalidate contract; deciding which wins is a product call.
     - `production::tests::bootstrap_rejects_invalid_roots_and_unavailable_catalog_without_installing_execution`.
     - `production::tests::credentials_are_shared_profiles_are_strict_and_pricing_stays_unreported_when_unknown`.
   - Not checked on the baseline:
     - `production::tests::helper_model_priority_keeps_explicit_unavailable_selections_closed`.
     - Desktop `workspace_controller::approve_for_me_sets_all_three_categories_and_validates_confirmation`.

## Remaining scope

- Remove read-time `classify()` and `active_epoch()` from `apps/runtime/src/session_list.rs` (strict CQRS).
- Close the remaining usage read gaps that still aggregate or refresh at read time.
- Measure Session list, navigation and reconnect at 250, 1k, 10k and 100k Sessions, reporting p50, p95, p99 and max.
- Move the remaining blocking filesystem calls on the ACP path off `compio` workers.
- Replace the `compio::signal` pattern in the TUI and the native executor with the same pipe-based signal handling.
- Run the gates once:
  - `cargo clippy --locked -p <crate> --all-targets -- -D warnings` for every changed crate. Desktop clippy on Linux reports macOS-only `dead_code` that also exists on `main`.
  - `python3 script/rust-workspace-check.py`.
  - `bun run check:rust-notices`.
- Verify macOS signing on a Mac with the production identity. It was not run in the cloud session.
