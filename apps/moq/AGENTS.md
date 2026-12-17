# MoQ carrier guide

`ycoding-moq` carries complete v5 Frames between two peers over a MoQ Transport draft-16 subset, on WebTransport (QUIC) or QMux over WebSocket. It must never understand an operation, a role or a Session: it moves bytes in order across negotiated tracks and subgroups and reports how tracks or the connection ended.

## Owns

- The `Carrier` handle (`mapping`, `send`, `send_capacity`, `send_resumed`, `recv`, `subscribe_track`, `take_track_requests`, `accept_track`, `close`), the base-track `Incoming` outcomes (`Frame`, `Oversized`, `Failed`, `Closed`), and the multi-track handles (`TrackRequest`, `TrackPublisher`, `SubgroupPublisher`, `TrackReceiver`, `TrackEvent`).
- The MoQ control and object codec, namespace negotiation between `ycoding/v5/tracks` (`Mapping::Tracks`) and `ycoding/v5` (`Mapping::Legacy`), `Options`, `PublishDoneCode`/`PublishDoneStatus`, priority mapping (`0..=3`), sliding `MAX_REQUEST_ID`, and the close-code mapping (v5 code `c` travels as application code `c + 64`).
- The WebTransport `Listener` with its per-process self-signed certificate, `dial_webtransport`/`dial_webtransport_with_options`, `Request::accept`/`accept_with_options`, and the WebSocket `accept_websocket`/`accept_websocket_with_options`, `dial_websocket`/`dial_websocket_with_options`, and `offers_subprotocol`.
- The constants `ALPN` (`moqt-16`), `SUBPROTOCOL` (`qmux-01.moqt-16`), `LOCAL_PATH`, `AGENT_PATH`, `CONTROL_TRACK`, `RESET_DELIVERY_TIMEOUT`, `MAX_PRIORITY`, `REQUEST_ERROR_INTERNAL_ERROR`, `REQUEST_ERROR_UNAUTHORIZED`, `REQUEST_ERROR_NOT_SUPPORTED`, and `REQUEST_ERROR_DOES_NOT_EXIST`.

It does not own authentication, health, routes or the v5 `Connection` (`apps/runtime`, `apps/client` and `apps/protocol` do), nor the relay side of the carrier (`infra/cloudflare`).

## Layout

| Path | Responsibility |
| --- | --- |
| `src/lib.rs` | `Carrier`, `Mapping`, `Options`, `Incoming`, `TrackRequest`, `TrackPublisher`, `SubgroupPublisher`, `TrackReceiver`, `TrackEvent`, `PublishDoneCode`, `PublishDoneStatus`, `Error`, `Side`, path and protocol constants |
| `src/session.rs` | Session driver: setup, namespace negotiation, sliding `MAX_REQUEST_ID`, base and dynamic track/subgroup publishing and receiving, pending-alias buffering, write batching, fault isolation, close |
| `src/wire.rs` | Control message and object encoding/decoding (`SUBSCRIBE_NAMESPACE`, `SUBSCRIBE`, `SUBSCRIBE_OK`, `UNSUBSCRIBE`, `PUBLISH_DONE`, `MAX_REQUEST_ID`, `REQUESTS_BLOCKED`, subgroup `0` and explicit subgroup headers), namespace matching, extension skipping |
| `src/transport.rs` | Transport session and stream traits (`TransportSession`, `TransportSendStream`, `TransportRecvStream`, `TransportError`) |
| `src/compio_webtransport.rs` | In-repo Compio QUIC + HTTP/3 WebTransport implementation (`compio-quic` with `feature = "sync"` and `web-transport-proto` synchronous HTTP/3 codecs: `WtListener`, `WtIncoming`, `WtSession`, `dial_session`) |
| `src/compio_qmux.rs` | In-repo Compio QMux over WebSocket implementation (`compio-ws` and `cyper-axum`: `QmuxSession`, `dial_qmux`, `accept_qmux`, `from_cyper_websocket`) |
| `src/webtransport.rs` | `Listener`, `Request`, `dial_webtransport`/`dial_webtransport_with_options` over `compio_webtransport` |
| `src/websocket.rs` | `accept_websocket`/`accept_websocket_with_options`, `dial_websocket`/`dial_websocket_with_options`, `offers_subprotocol` over `compio_qmux` |
| `tests/carrier.rs`, `tests/carrier/latency.rs` | Loopback pairs over both carriers covering negotiation, multi-track/subgroup delivery, resets, sliding request windows, and fault isolation; `latency.rs` is a module of `carrier.rs` |
| `tests/typescript.rs`, `tests/qmux_typescript.rs`, `tests/fixture/typescript-peer.ts` | Interoperability with the TypeScript carrier, run through Bun |

The wire contract is [`specs/moq-transport.md`](../../specs/moq-transport.md); the transport section of [Architecture](../../docs/architecture.md#transport) places it among the other layers.

## Rules

- Dependencies are third-party only (`compio`, `compio-quic`, `compio-ws`, `cyper-axum`, `web-transport-proto`, and runtime-neutral sync primitives; no direct `tokio*`, `qmux`, `web-transport-moq`, `web-transport-trait`, or `moq-noq`). The workspace crate `ycoding-protocol` is a dev-dependency for tests. Never depend on `client`, `core` or `runtime`.
- One object is exactly one complete encoded v5 Frame or, on negotiated voice tracks, one VoicePacket, or on interaction tracks one interaction status or preview result. `TrackRequest::accept_bounded` lets short-lived publishers lower the command queue cap without changing other tracks, and `TrackPublisher::open_subgroup_bounded` lowers one droppable subgroup's queue (at most `64`) so a media publisher refuses stale frames early. Never reorder, coalesce, drop or replay durable frames; v5 credits and reservations bound durable delivery. Droppable delta subgroups (`SubgroupPublisher`) use a bounded publisher queue (`64` frames) so `send` returns `false` on backpressure for immediate `RESET_DELIVERY_TIMEOUT` reset, and `run_subgroup_publisher` resets stalled transport writes with `RESET_DELIVERY_TIMEOUT` after `30s`.
- Durable track stream opens, writes, and graceful finishes have the same delivery timeout. An expired operation ends the track with `TOO_FAR_BEHIND` and resets its stream if one was opened; it never reports a clean end.
- Emit `TrackEvent::SubgroupReset` for subgroup `0` as well as delta subgroups so durable resets trigger resync.
- When `PUBLISH_DONE` arrives with `TrackEnded`, wait for the advertised stream count to settle before reporting clean completion. An incomplete track fails after the delivery inactivity timeout; a subgroup `0` reader held by a full local `TrackReceiver` queue is active. On publish wait for finishing delta subgroups before recording `stream_count`.
- Reject any other MoQ version, namespace, track, control message or subscription filter exactly as the spec lists. An unknown control message or parameter closes a moq-net session, so send only the listed messages.
- Map MoQ priority `0..=3` (lower = higher) to `TransportSendStream::set_priority(u8::MAX - moq_priority.min(MAX_PRIORITY))` (higher = higher `sendOrder`), while encoding `moq_priority` in `SUBGROUP_HEADER`.
- Dropping a `TransportSendStream` implicitly sends FIN. Always call `stream.reset(code)` explicitly before dropping a reset subgroup or aborted track stream.
- Enforce strict fault isolation: on `Mapping::Tracks`, any FIN, `RESET_STREAM`, `Oversized`, malformed object, `PUBLISH_DONE`, `REQUEST_ERROR`, or `UNSUBSCRIBE` on a non-control track or subgroup affects only that subgroup or track and never closes the session or sibling tracks. Only a fault on `control`, control stream `0`, transport loss, or `Carrier::close` (or on the single subgroup in `Mapping::Legacy`) ends the session.
- Check `send_capacity` before handing off base frames. Wait for `send_resumed` alongside inbound traffic and deadlines. `send` returns true only when the carrier accepts the frame, never for a closed queue.
- Keep `MAX_REQUEST_ID` sliding as peer requests arrive and queue outgoing dynamic `SUBSCRIBE`s with `REQUESTS_BLOCKED` if the peer window is temporarily full.
- Buffer unidirectional streams whose `SUBGROUP_HEADER` overtakes `SUBSCRIBE_OK` in a bounded pending-alias queue (`64` streams) and ignore late streams for recently closed aliases.
- The QMux session config disables the idle timeout and RTT probing (`websocket.rs`); the v5 heartbeat owns liveness.
- Control and object framing in `wire.rs` uses 4 KiB read-ahead buffering and single-buffer message encoding (no 1-byte varint syscalls), `QmuxSendStream::write_buf` forwards shared `Bytes` without copying, and `compio_webtransport` bounds pending handshakes (64) with 10s handshake and demux timeouts.
- Do not retain the live group. The carrier streams objects off each subgroup and releases them after handoff; a library that caches the live group cannot carry a v5 connection.
- Keep the TypeScript carrier in `apps/shared/src/protocol/v5/moq.ts` and the relay's wire in `infra/cloudflare/src/relay/moq-attachment-wire.ts` in step with every wire change here.
- Authentication belongs to the caller: the WebSocket upgrade headers, or the SETUP authorization token on WebTransport. The carrier surfaces the token (`Request::token`) and never validates it.

## Changing it

1. Add a failing case to `tests/carrier.rs` (or `tests/typescript.rs` when the TypeScript peer must agree). Tests there bind loopback sockets, so keep them deterministic and bounded.
2. Change `src/`. Update `specs/moq-transport.md` in the same change, then the TypeScript carrier and the relay wire.
3. If limits, close codes or paths change, update the runtime (`apps/runtime/src/server.rs`), the client (`apps/client/src/endpoint.rs`) and the relay Worker with their tests.

## Checks

```sh
cargo test --locked -p ycoding-moq --test carrier
cargo test --locked -p ycoding-moq --test typescript
bun test --cwd infra/cloudflare ./test/relay-moq.test.ts ./test/moq-attachment-wire.test.ts
cargo fmt --all -- --check
cargo clippy --locked -p ycoding-moq --all-targets -- -D warnings
```
