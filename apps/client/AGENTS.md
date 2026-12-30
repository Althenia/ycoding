# Client crate guide

`ycoding-client` is the native Rust connection to a local runtime: endpoint discovery and identity checks, the v5 request and event driver, and small helpers that TUI, Desktop and the native executor share. It must never hold canonical state, execute work, rank results or depend on Core or Runtime.

## Owns

- `Endpoint` resolution (`explicit`, `managed`, `registered`, `private`), the authenticated health check and certificate pinning.
- `Client::connect`, `call`, `subscribe`, `supports_tracks`, `subscribe_index`, `subscribe_session`, `subscribe_session_log`, `start_voice` and `shutdown`, the `Scope` and `Domain` types, `Error`, and cursor and resynchronization signals.
- Client-side read helpers: the lifecycle and recall folds, the subgroup-independent `live_deltas::LiveOverlay` delta overlay, the terminal (PTY) request helpers, editor drafts and editor selection, and the executor `Backend` with its native and Codex mappings.

It does not own protocol definitions (`apps/protocol`), the carrier (`apps/moq`), screens or key handling (`apps/tui`, `apps/desktop`), or anything a runtime decides.

## Layout

| Path | Responsibility |
| --- | --- |
| `src/lib.rs` | `Client`, `Error`, `Scope`, `Location`, `Subscription`, `subscribe_index`, `subscribe_session`, `subscribe_session_log` |
| `src/account.rs` | Relay account sign-in (loopback redirect with a verifier), session storage in the Keychain or a `0600` file, device list, rename, revoke and forget. `tests/account_relay.rs` runs it against the Worker router on loopback and needs `bun` |
| `src/endpoint.rs` | Endpoint kinds, registration identity checks, health parsing, digest pinning, MoQ dial |
| `src/driver.rs` | The connection task: sends, settles, per-subscription/per-track event budgets, dynamic MoQ tracks, and resynchronization |
| `src/voice.rs` | `Client::start_voice`, `VoiceStream`, paired voice tracks, packet sequencing and playback interruption |
| `src/meeting.rs` | Native [Meeting review](./README.md#meeting-review) cards, moments, citations, revision-bound requests and binary preview verification. Keep the returned meeting and finding identities; a provisional or missing moment cannot support a finding. Check `Preview::from_domain` before presenting media and release the bytes when the selection changes. |
| `src/interaction.rs` | `Client::subscribe_interaction`, `InteractionTrack`, `InteractionUpdate`: the local `session/<id>/interaction/<generation>` status and preview-frame track; `pill_claims`, `claim_pill`, `pill_claim` identify the opener. `claim_pill_voice` gives one eligible local listener the microphone for the exact Session and grant generation. |
| `src/invitation.rs` | Workspace invitation link parsing and the single `/api/auth/invite` request for the terminal and Desktop; link, token and key are never stored or printed |
| `src/wire.rs` | Operation lookup by descriptor name, request encoding, log, index and event stream plans |
| `src/executor.rs`, `src/executor/native.rs`, `src/executor/codex.rs` | `Backend`, `NativeExecutor`, and the decoder for the Codex app-server subset |
| `src/terminal.rs` | PTY info, ticket and control requests |
| `src/voice_device.rs`, `src/voice_device/` | Transient native conversational audio for Desktop and TUI, with macOS capture/playback and a synthetic device boundary |
| `src/voice_device/live.rs`, `src/voice_device/envelope.rs`, `src/voice_device/speech.rs`, `speech.m`, `speech.swift` | Local live-control speech (`LiveVoice`) at 48 kHz/10 ms: FFT speech envelope with adaptive noise floor, onset barge-in with `AudioClear`, partial versus stable transcripts, stop phrase and own-voice filtering over the shared microphone owner; sherpa-onnx (runtime-loaded, 2.0.x) and SpeechAnalyzer (`libycoding_speech.dylib`, macOS 26+, built by `build.rs`) recognizers and `AVSpeechSynthesizer` output |
| `src/monitoring.rs` | Shared TUI and Desktop text for prepared monitoring observations |
| `src/project.rs` | TUI and Desktop Project brief and inbox presentation, scoped to the selected group, Master, revision and active state |
| `src/quota.rs` | Match windows to forecast evidence within one Usage dashboard publication |
| `src/usage.rs` | Present token-reporting coverage for native Usage reports |
| `src/atelier.rs` | Bounded tool-result components, local calculation and revision checks for prompt evidence; re-exports Schema's assistant composition decoder |
| `src/lifecycle.rs`, `src/live_deltas.rs`, `src/recall.rs` | Folds of lifecycle and recall events and the subgroup-independent live delta overlay for rendering |
| `src/transcript.rs` | Bounded conditional snapshot cache, whole-row/segment validation and cursor-chain revalidation for native clients |
| `src/history.rs` | `history::read` retrieves a whole conversation for the terminal and Desktop in bounded pages, including shortened messages; a failed read must not produce a partial copy or export |
| `src/draft_editor.rs`, `src/editor.rs`, `src/editor_socket.rs` | Composer draft files and editor selection (`editor` and `editor_socket` build on Unix only) |
| `src/tests.rs`, `src/terminal/tests.rs` | In-crate unit tests with a fake peer |
| `tests/executor_contract.rs`, `tests/executor_native.rs`, `examples/executor_reference.rs` | Executor contract and a reference client |

[`README.md`](./README.md) specifies the connection and subscription API. The bridge for thread-and-turn clients is in [Native executor bridge](../../docs/executor-bridge.md).

## Rules

- Workspace dependencies are `ycoding-moq`, `ycoding-protocol` and `ycoding-schema` only. Never add `core`, `runtime`, `store` or `ai`; `apps/runtime` uses this crate only as a dev-dependency. Async I/O uses `compio`, `cyper` (for `/api/health` in `src/endpoint.rs`), and runtime-neutral sync primitives (`async-channel`, `futures-channel`, `maitake-sync`), with no direct `tokio` or `reqwest` dependencies.
- The library never retries or replays a call. `Error::Unsent` means the request never crossed the send boundary; `Error::Unknown` means it did without a known settlement. Callers reconcile through a canonical read.
- Trust the runtime only through the health identity and the pinned certificate digests. Do not follow redirects, send credentials through a proxy or accept an unpinned certificate.
- A gap, a changed source epoch or an interrupted stream is an error, never an empty success. The cursor advances only on durable items or the synchronization watermark ([gaps](../../docs/architecture.md#snapshots-watermarks-and-gaps)).
- A `StreamEnd` or transient `ResyncRequired` ends one stream, not the connection: callers resubscribe on the same connection (Desktop uses exponential backoff `100ms..5s` on transient failures). Terminal track endings are distinct: `PublishDoneCode::TrackEnded` drains buffered durable events and returns `Ok(None)`, while `PublishDoneCode::Unauthorized` and `TrackEvent::Rejected` (except transient `REQUEST_ERROR_INTERNAL_ERROR`) return an `Error` where `Error::track_terminal()` is `true`. On a dynamic track, a durable (subgroup `0`) batch waits for space in the track's 64-batch queue instead of failing, so a slow consumer stalls only that track's subgroup stream through transport backpressure while sibling tracks and `control` keep delivering; the track's byte slice (`SESSION_BUDGET_BYTES` or `INDEX_BUDGET_BYTES`) bounds local presentation storage and overflow ends that track with `ResyncRequired("event buffer is full")`, and delta batches stay lossy. Negotiated reliable frames must also fit the per-delivery and shared EVENT receive windows before assembly or presentation; overruns end only that delivery. `LiveOverlay::buffers` (`src/live_deltas.rs`) caps buffered delta bytes at 1 MiB per part and 8 MiB total. Only transport loss, a peer close or a changed source retires the connection ([Connections and streams](../../AGENTS.md#connections-and-streams)).
- Report the observed cause through `Error` (close category, settlement, refusal type and typed `message`, or stream end). `Error::Server`'s `Display` appends a nonempty payload `message` alongside `type_name`, except that service unavailability displays its diagnosis without an invalid-request label. `Error::service_unavailable` recognizes both declared `ServiceUnavailableError` and `InvalidRequestError.kind = "unavailable"`. `Debug` omits the payload. Callers display the concrete failure; never collapse it into a generic failure.
- Remove dead and unused code in the same change; keep `ycoding-client` clean under Clippy and `-D dead_code -D unused`.
- The recall and lifecycle folds render what events carry. They never retrieve, rank or persist.
- Treat composition as display data. Check selected evidence against the current Session and source before sending; never resolve model-supplied IDs as authority or substitute a different tool attempt.
- The conditional transcript cache charges both retained segments and decoded rows. A whole-row hit reuses the validated row without decoding its segments; a valid response that exceeds the resident cache budget is returned without retaining its page.
- Keep the connection generation rules: clones share one connection and `Client::shutdown` retires it for every clone.
- Voice uses only the negotiated tracks mapping. Accept a reverse input subscription only for the matching output subscription and send the start packet only after both are accepted. Keep media queues bounded and independent of v5 event credits. Do not log, persist or replay voice packets. An interrupted output must not resume from buffered audio.

## Changing it

1. Write the failing test first. Connection behavior goes in `src/tests.rs` (fake MoQ peer); executor mapping goes in `tests/executor_contract.rs` or `tests/executor_native.rs`; a new top-level `tests/*.rs` file is its own Cargo target.
2. Change `src/`. Operations are found by name in `OPERATIONS`, so a protocol change usually needs no client edit; a new helper belongs here only if more than one frontend uses it.
3. Update `README.md` for API changes and [`docs/executor-bridge.md`](../../docs/executor-bridge.md) for executor changes.
4. Check the consumers that compile against the API: `apps/tui`, `apps/desktop` and `apps/native-executor`.

## Checks

```sh
cargo test --locked -p ycoding-client --lib
cargo test --locked -p ycoding-client --lib voice_
cargo test --locked -p ycoding-client --lib voice_device::
cargo test --locked -p ycoding-client --lib meeting::
cargo test --locked -p ycoding-client --test executor_contract --test executor_native --example executor_reference
cargo test --locked -p ycoding-runtime --test native_client --test events --test subscriptions
cargo fmt --all -- --check
cargo clippy --locked -p ycoding-client --all-targets -- -D warnings
```

Run `python3 script/rust-workspace-check.py` when dependencies or the test layout change.

Live-control speech: `cargo test --locked -p ycoding-client --lib voice_device::` runs the envelope and listener with synthetic PCM. The real routes are ignored unless assets are supplied: set `YCODING_TEST_SHERPA_LIBRARY` (a sherpa-onnx 2.0.x `libsherpa-onnx-c-api.dylib`) and `YCODING_TEST_SHERPA_MODEL` (a streaming transducer folder), install the en-US SpeechTranscriber assets, then add `-- --include-ignored --test-threads=1`. Compile `src/voice_device/speech_test.m` the same way as `macos_test.m` below and add `-mmacosx-version-min=11.0`. It renders the system voice on the main run loop and times playback cut-off on a muted output-only engine; it never opens the microphone.

On macOS, compile `src/voice_device/macos_test.m` with `xcrun clang -fobjc-arc -framework Foundation -framework AVFoundation -framework AudioToolbox -framework CoreAudio` and run the resulting executable from the Session task area. It exercises fixed synthetic samples and completion cursors without opening a device or requesting microphone access.
