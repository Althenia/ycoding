# MoQ carrier guide

`ycoding-moq` carries complete v5 Frames between two peers over a MoQ Transport draft-16 subset, on WebTransport (QUIC) or QMux over WebSocket. It must never understand an operation, a role or a Session: it moves bytes in order and reports how the connection ended.

## Owns

- The `Carrier` handle (`send`, `recv`, `close`) and the `Incoming` outcomes: `Frame`, `Oversized`, `Failed`, `Closed`.
- The MoQ control and object codec, namespace `ycoding/v5`, the `initiator` and `responder` tracks, and the close-code mapping (v5 code `c` travels as application code `c + 64`).
- The WebTransport `Listener` with its per-process self-signed certificate, `dial_webtransport`, and the WebSocket `accept_websocket`, `dial_websocket` and `offers_subprotocol`.
- The constants `ALPN` (`moqt-16`), `SUBPROTOCOL` (`qmux-01.moqt-16`), `LOCAL_PATH` and `AGENT_PATH`.

It does not own authentication, health, routes or the v5 `Connection` (`apps/runtime`, `apps/client` and `apps/protocol` do), nor the relay side of the carrier (`infra/cloudflare`).

## Layout

| Path | Responsibility |
| --- | --- |
| `src/lib.rs` | `Carrier`, `Incoming`, `Error`, `Side`, path and protocol constants |
| `src/session.rs` | Session driver: setup, namespace discovery, subscribe, subgroup stream, write batching, close |
| `src/wire.rs` | Control message and object encoding, namespace parts, extension skipping |
| `src/webtransport.rs` | Listener, certificate and digest generation, `dial_webtransport` with certificate pinning |
| `src/websocket.rs` | QMux over WebSocket, subprotocol check, TCP_NODELAY dialing |
| `tests/carrier.rs`, `tests/carrier/latency.rs` | Loopback pairs over both carriers; `latency.rs` is a module of `carrier.rs` |
| `tests/typescript.rs`, `tests/fixture/typescript-peer.ts` | Interoperability with the TypeScript carrier, run through Bun |

The wire contract is [`specs/moq-transport.md`](../../specs/moq-transport.md); the transport section of [Architecture](../../docs/architecture.md#transport) places it among the other layers.

## Rules

- Dependencies are third-party only. The workspace crate `ycoding-protocol` is a dev-dependency for tests. Never depend on `client`, `core` or `runtime`.
- One object is exactly one complete encoded v5 Frame. Never reorder, coalesce, drop, replay or add a queue limit; v5 credits and reservations bound delivery.
- Reject any other MoQ version, namespace, track, control message or subscription filter exactly as the spec lists. An unknown control message or parameter closes a moq-net session, so send only the listed messages.
- A clean FIN, a stream reset, a missing object ID or a second group or subgroup is a carrier failure, not a normal end.
- The carrier gives no per-subscription isolation. Every v5 Frame shares one subgroup stream, so a carrier failure ends every stream and request on the connection. Never fail the carrier for a v5-level fault; isolation belongs to v5 subscriptions and requests ([Connections and streams](../../AGENTS.md#connections-and-streams)).
- The QMux session config disables the idle timeout and RTT probing (`websocket.rs`); the v5 heartbeat owns liveness.
- Do not retain the live group. The carrier streams objects off the subgroup and releases them after handoff; a library that caches the live group cannot carry a v5 connection.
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
