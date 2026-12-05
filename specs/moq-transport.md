# MoQ v5 transport

Revision-5 connections between the TUI, Desktop, CLI, browser, relay and runtime travel over Media over QUIC (MoQ). The v5 `Connection` state machine keeps every existing contract: Hello/Ready, ledgers, credits, settlement, subscriptions, close codes and limits. MoQ replaces only the carrier that moves complete v5 Frames.

## Version and carriers

All peers speak MoQ Transport draft-16 (ALPN token `moqt-16`). No other MoQ version is offered or accepted.

| Leg | Initiator → responder | Carrier | Path |
| --- | --- | --- | --- |
| Native local | TUI, Desktop (`ycoding-client`) → runtime | WebTransport over HTTP/3 (QUIC, UDP) | `https://<host>:<moq.port>/moq/v5/local` |
| Script local | TypeScript clients (the `apps/runtime/tests/support/events-ts-client.ts` test client) → runtime | QMux over WebSocket, subprotocol `qmux-01.moqt-16` | `ws(s)://<host>:<port>/moq/v5/local` |
| Remote agent | runtime connector → relay Worker | QMux over WebSocket, subprotocol `qmux-01.moqt-16` | `wss://<relay>/moq/v5/agent` |
| Remote client | browser → relay Worker | QMux over WebSocket, subprotocol `qmux-01.moqt-16` | `wss://<relay>/moq/v5/client` |

Cloudflare Workers cannot terminate QUIC, so both relay legs use QMux over WebSocket. The relay terminates MoQ on each leg, applies its existing v5 authorization and forwarding, and re-encodes onto the other leg. It never forwards MoQ objects opaquely.

A WebSocket upgrade must offer exactly `qmux-01.moqt-16` and the `101` response must select exactly that token; otherwise the peer closes without sending a Frame. The raw-protobuf v5 WebSocket routes `/ws/v5/local`, `/ws/v5/agent` and `/ws/v5/client` do not exist. The v4 JSON relay sockets (`/ws/v4/client`, `/ws/v4/agent`) and the attachment reader are separate contracts.

## Session mapping

- Namespace: the two-element tuple `["ycoding", "v5"]` (moq-net path `ycoding/v5`).
- Each peer publishes exactly one track in that namespace, named by its side: the initiator publishes `initiator`, the responder publishes `responder`.
- Each peer subscribes to the other side's track with SUBSCRIBE carrying only `FORWARD = 1`. Publishers serve the live group from object 0 and ignore subscription filters; SUBSCRIBE_OK carries no parameters and no largest location, so no joining FETCH starts. A peer accepts SUBSCRIBE only for its own track name in namespace `ycoding/v5` and rejects any other namespace or track with REQUEST_ERROR `DOES_NOT_EXIST` (0x10) without closing the session; `FORWARD = 0` receives `NOT_SUPPORTED` (0x3).
- moq-net subscribes only after namespace discovery: it opens SUBSCRIBE_NAMESPACE (empty prefix) on a bidirectional stream. Both peers answer a SUBSCRIBE_NAMESPACE whose prefix is `ycoding/v5` or a prefix of it with REQUEST_OK plus NAMESPACE for the remaining suffix and keep that stream open; a peer that receives PUBLISH_NAMESPACE for `ycoding/v5` answers REQUEST_OK. Other namespace requests receive `DOES_NOT_EXIST` (0x10). Unknown control messages and parameters close a moq-net session, so peers send only the messages listed here. FETCH, datagrams, joining fetch and PUBLISH are not used; a peer rejects them with `NOT_SUPPORTED` (0x3) request errors.
- Each direction carries its v5 Frames as objects of one subgroup stream: group `0`, subgroup `0`, object IDs `0, 1, 2, …` with no gaps, publisher priority `0`. One object holds exactly one complete encoded v5 Frame (`decode_strict::<v5::Frame>` / `decodeStrict(FrameSchema, …)` input). Senders written for this contract send no object extensions; moq-net senders attach a timestamp property on every object, so receivers skip extension blocks of at most 64 KiB. Empty objects are a protocol failure.
- The subgroup stream opens after the peer's SUBSCRIBE is accepted and stays open for the connection's lifetime. Frames produced before the subscription is accepted are queued in order by the carrier, bounded by the v5 Connection's own queue reservations; the carrier adds no second queue limit and never reorders, coalesces, drops or replays a Frame.
- The native local connection driver wakes for carrier input, dispatch completion, feed notifications, shutdown, and the next v5 scheduling deadline. Durable replay schedules its next full page even when every entry in a page is filtered.
- Native publishers can write several already-queued objects in one subgroup stream write. Each object retains its own header and position in handoff order. The publisher takes at most 16 ready objects at a time, targets 16 KiB of buffered data, and passes a payload that exceeds the remaining space directly to the stream. It flushes as soon as the queue is empty. Native QMux dialers and the runtime TCP listener use `TCP_NODELAY` for interactive writes.
- Native peers keep their track producer alive for the whole connection; dropping it ends the subscription and is a carrier failure on the other side. A native publisher must not wait for the peer's group before publishing its own track, because the receiving side yields the group only after its first object arrives.
- Receivers stream objects off the subgroup stream and release them after handing them to the v5 Connection; no peer retains the live group. A library that caches the live group cannot carry a v5 connection: moq-net 0.3.24 aborts a live group after 8,192 objects or 32 MiB, so YCoding peers implement this draft-16 subset directly and use moq-net only as an interoperability check for short sessions.
- The group is never finished while the connection lives. A clean FIN of the subgroup stream, a stream reset, a missing object ID, or a second group/subgroup is a carrier failure and closes the connection with the v5 application-protocol close for its lifecycle state (1008 before establishment, 1002 after).

## Establishment and authentication

- Script and remote carriers authenticate on the HTTP upgrade: local Basic `Authorization` and CORS `Origin` checks; relay agent bearer device credential; relay browser same-origin session cookie and `Origin`. A refused upgrade returns `401`/`403` and no MoQ session starts.
- Native WebTransport carries the same `Authorization` header value (`Basic …`) as the MoQ draft-16 SETUP `AUTHORIZATION TOKEN` parameter (type `USE_VALUE`). The runtime rejects a missing or invalid token by closing the session with v5 close code `4401` before any track is served.
- After MoQ SETUP completes and both subscriptions are accepted, the v5 initiator calls `start(now)`. The responder starts its machine when the session is accepted. The v5 Hello and Ready exchange runs as specified by the protocol.

## Native local endpoint discovery

The runtime binds one UDP socket on the same host as its HTTP listener, at an OS-assigned port, and serves WebTransport with a freshly generated self-signed ECDSA P-256 certificate whose validity is at most 14 days. The certificate is regenerated on every process start and never written to disk.

Authenticated `/api/health` (and `/health`) responses add:

```json
{ "moq": { "port": 49152, "certificateSha256": ["<64 lowercase hex>"] } }
```

`port` is the UDP port; `certificateSha256` lists the SHA-256 digests of the DER certificates the runtime serves. `ycoding-client` connects to `https://<health host>:<moq.port>/moq/v5/local` and verifies the server certificate only by those digests (WebTransport `serverCertificateHashes` semantics). An absent or malformed `moq` object is `InvalidHealth`. Discovery is health-first; the registration file carries no MoQ fields.

## Close

A v5 close with code `c` and fixed ASCII reason maps to:

- MoQ session termination with application error `App(c)` (wire code `c + 64`) for MoQ-level close;
- WebTransport `CLOSE_WEBTRANSPORT_SESSION` code `c + 64` with the reason;
- QMux `CONNECTION_CLOSE` (application) error code `c + 64` with the reason, followed by WebSocket close code `c`.

The closing peer sends the application close before closing the WebSocket and lets the application close reach the peer first (qmux 0.5.4 reports a transport close without the code when the WebSocket close frame arrives immediately behind it). A receiver maps wire code `w ≥ 64` back to v5 code `w - 64`; any other termination is a close without a v5 code (`unknown`), which settles transmitted work as unknown exactly as a WebSocket close without a frame did. Close codes keep their existing meanings (`1002`, `1008`, `1012`, `4401`, `4403`, `4409`).

## Limits

- Call the v5 `admit_incoming(byte_length)` / `admitIncoming` before buffering a complete object beyond the directional frame cap (`CLIENT_FRAME_BYTES`, `SERVER_FRAME_BYTES`). A carrier reads the object length prefix first and fails the connection with the v5 limit close when the length exceeds the cap, without allocating the payload.
- QMux records are at most 16,382 bytes; an object may span records and streams frames may span WebSocket messages.
- MoQ and QUIC flow control are transport backpressure only. v5 credits remain the only delivery-consumption authority; native handoff to the carrier is not consumption.
- Senders pace normal and tiny frames—including flow-control credits—within a widened send window (1.25× the peer rate window) and expose the next release time through `next_deadline` / `nextDeadline`, so request bursts and bulk deliveries stay inside peer rate limits without closing the connection.

## Durable relay state

The relay Durable Object serializes, per socket, the complete carrier state needed to continue after hibernation: QMux stream IDs and offsets, sent and received flow-control limits, MoQ request IDs and `MAX_REQUEST_ID`, subscription state for both tracks, the next outgoing object ID and the next expected incoming object ID. The serialized carrier state fits in the WebSocket attachment together with the existing relay fields (the platform's 16,384-byte serialized limit in total, measured before storing; a relay snapshot that does not fit is dropped and the next wake closes with `1012`). Partial input, output blocked by flow control, and Frames queued before the peer's subscription are not serialized; the state records only that such work was pending. The relay keeps a socket with pending carrier work out of the hibernation-eligible state, and a wake that finds pending carrier work or inconsistent state closes the socket with `1012`.
