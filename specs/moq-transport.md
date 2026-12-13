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

Native Rust peers implement both carriers in-repo under `apps/moq`: WebTransport (`apps/moq/src/compio_webtransport.rs`) uses `compio-quic` (`feature = "sync"`) with `web-transport-proto` synchronous HTTP/3 codecs, and QMux over WebSocket (`apps/moq/src/compio_qmux.rs`) uses `compio-ws` and `cyper-axum`, matching the TypeScript carrier in `apps/shared/src/protocol/v5/moq.ts`.

A WebSocket upgrade must offer exactly `qmux-01.moqt-16` and the `101` response must select exactly that token; otherwise the peer closes without sending a Frame. The raw-protobuf v5 WebSocket routes `/ws/v5/local`, `/ws/v5/agent` and `/ws/v5/client` do not exist. The v4 JSON relay sockets (`/ws/v4/client`, `/ws/v4/agent`) and the attachment reader are separate contracts.

## Session mapping

Two carrier mappings carry the same v5 revision and operations, versioned by MoQ namespace:

- Multi-track mapping: namespace `["ycoding", "v5", "tracks"]` (path `ycoding/v5/tracks`). One bidirectional `control` track carries connection-wide control traffic alongside dynamically subscribed tracks and subgroups per concern.
- Legacy single-subgroup mapping: namespace `["ycoding", "v5"]` (path `ycoding/v5`). Each peer publishes one track named by its side (`initiator` or `responder`) over a single subgroup stream.

### Namespace negotiation

- On incoming bidirectional `SUBSCRIBE_NAMESPACE` (`0x11`), a responder with tracks enabled advertises both `["ycoding", "v5", "tracks"]` and `["ycoding", "v5"]` for any matching prefix (`[]`, `["ycoding"]`, `["ycoding", "v5"]`, `["ycoding", "v5", "tracks"]`), answering `REQUEST_OK` (`0x07`) followed by one `NAMESPACE` (`0x08`) per matching suffix and keeping that stream open. A legacy-only responder advertises only `["ycoding", "v5"]`. Non-matching prefixes receive `REQUEST_ERROR` `DOES_NOT_EXIST` (`0x10`).
- After `SERVER_SETUP`, an initiator with tracks enabled opens a bidirectional stream and sends `SUBSCRIBE_NAMESPACE` (`request_id = 0`, prefix `["ycoding", "v5", "tracks"]`, `options = 1`, `params = 0`).
  - `REQUEST_OK` selects `ycoding/v5/tracks`: the initiator sends `SUBSCRIBE` (`request_id = 2`, namespace `["ycoding", "v5", "tracks"]`, track `control`).
  - `REQUEST_ERROR` selects `ycoding/v5`: the initiator sends `SUBSCRIBE` (`request_id = 2`, namespace `["ycoding", "v5"]`, track `responder`).
- A legacy-only initiator skips `SUBSCRIBE_NAMESPACE` and sends `SUBSCRIBE` (`request_id = 0`, namespace `["ycoding", "v5"]`, track `responder`).
- The responder locks its mapping from the initiator's first accepted base `SUBSCRIBE`: `control` in `ycoding/v5/tracks` (when tracks are enabled) or `responder` in `ycoding/v5`. It replies `SUBSCRIBE_OK` (`alias = 0`) and sends its own `SUBSCRIBE` (`request_id = 1`) for the matching peer base track (`control` in `ycoding/v5/tracks`, or `initiator` in `ycoding/v5`).
- A peer that receives `PUBLISH_NAMESPACE` (`0x06`) for a supported namespace answers `REQUEST_OK`; other namespaces receive `DOES_NOT_EXIST` (`0x10`). Unknown control messages close a moq-net session, so peers send only the messages listed here. `FETCH`, datagrams, joining fetch and `PUBLISH` are not used; a peer rejects them with `NOT_SUPPORTED` (`0x3`).

### Tracks and subgroups (`ycoding/v5/tracks`)

Over WebTransport each subgroup maps to its own QUIC unidirectional stream with independent ordering, flow control, priority and reset. Over QMux each subgroup maps to its own QMux unidirectional stream: faults stay isolated while bytes share one TCP connection.

| Track | Direction | Subgroups | Delivery | MoQ priority |
| --- | --- | --- | --- | --- |
| `control` | both | `0` | Reliable and ordered: Hello, Ready, Request, Result, StreamEnd, and Control | `0` |
| `index` | runtime → client | `0` | Reliable and ordered small notices for visible Sessions and runtime-scoped changes | `1` |
| `session/<sessionID>/live` | runtime → client | `0` (`durable`) | Reliable and ordered durable events of that Session | `1` |
| | | allocated varint `>= 1` | Text/reasoning deltas and tool-input deltas/progress, droppable | `2` |
| `session/<sessionID>/log/<subscriptionID>` | runtime → client | `0` | One `session.log` replay or follow cursor; never shared | `1` |
| `bulk/<transferID>` | both | `0` | BulkStart, BulkPiece, BulkEnd | `3` |

For a Location Form, a local `IndexNotice` carries the event's directory and optional workspace ID so clients invalidate only that Location. Remote notices do not carry that Location placement. For `session.task.updated.1`, the task notice reports the bounded `change.type` and whether the task ended. It does not include progress text or the task result excerpt.

### Subgroup headers, priorities and object framing

- Subscriptions carry `FORWARD = 1`. A consumer of dynamic events can additionally offer the YCoding delivery parameter (integer key `0x594302`, value `1`) on that `SUBSCRIBE` only. Base subscriptions and the namespace probe never carry this parameter. Publishers serve group `0` from object `0` and ignore subscription filters; `SUBSCRIBE_OK` carries no parameters and no largest location, so no joining FETCH starts. `FORWARD = 0` receives `REQUEST_ERROR` `NOT_SUPPORTED` (`0x3`).
- A publisher accepting that offer sets `EventBatch.subscription_id` on reliable objects to `delivery:<requestID>` (decimal MoQ subscription request ID on this connection). This value also identifies the subscription in `Credit.track_id`; it is not the Session name, alias, or a durable replay position. The reliable ordinal starts at 1 per subscription. A consumer checks the echoed ID, connection epoch, scope, and consecutive ordinals before returning cumulative credit. Each relay leg has its own identity and ordinals. Receivers that did not offer the parameter, and publishers that ignore it, retain the existing track-name receipt mapping. Neither the contract digest nor negotiation of the tracks namespace implies support.
- `SUBGROUP_HEADER` encodes group `0` and MoQ publisher priority `p` in `0..=3` (lower is higher priority):
  - Subgroup `0`: type `0x10`, `alias`, `group = 0`, `priority` (`u8`).
  - Subgroup `>= 1`: type `0x14`, `alias`, `group = 0`, `subgroup` (varint), `priority` (`u8`).
- Transport `sendOrder` (WebTransport and QMux `SendStream::set_priority`) uses higher values for higher priority, so senders set `sendOrder = 255 - min(p, 3)` while encoding `p` on the wire. Native QMux rotates eligible streams independently within each priority. Serving control traffic does not reset the rotation among sibling streams.
- Each object holds one complete encoded v5 Frame (`decode_strict::<v5::Frame>` / `decodeStrict(FrameSchema, …)` input) with object ID delta `0` (`0, 1, 2, …` with no gaps). Senders written for this contract send no object extensions; moq-net senders attach a timestamp property on every object, so receivers skip extension blocks of at most 64 KiB. Empty objects are a protocol failure.
- Receivers buffer unidirectional streams whose `SUBGROUP_HEADER` overtakes `SUBSCRIBE_OK` on control stream `0` in a bounded pending-alias buffer (64 streams) and route them as soon as the matching `SUBSCRIBE_OK` arrives.
- The base track (`control` in `ycoding/v5/tracks`, `initiator`/`responder` in `ycoding/v5`) opens after the peer's `SUBSCRIBE` is accepted and stays open for the connection's lifetime. The native sender checks the bounded base queue before handing off a v5 Frame. When that queue fills, the sender retains ownership in v5 until the carrier signals capacity; inbound traffic and deadlines still run. The carrier preserves accepted object order and never replays a Frame.
- Native publishers can write several already-queued objects in one subgroup stream write. Each object retains its own header and position in handoff order. The publisher takes at most 16 ready objects at a time, targets 16 KiB of buffered data, and passes a payload that exceeds the remaining space directly to the stream. It flushes as soon as the queue is empty. Native QMux dialers and the runtime TCP listener use `TCP_NODELAY` for interactive writes.
- Native peers keep their base track producer alive for the whole connection; dropping it ends the subscription and is a carrier failure on the other side. A native publisher must not wait for the peer's group before publishing its own track, because the receiving side yields the group only after its first object arrives.
- Receivers stream objects off each subgroup stream and release them after handing them to the v5 Connection; no peer retains the live group. A library that caches the live group cannot carry a v5 connection: moq-net 0.3.24 aborts a live group after 8,192 objects or 32 MiB, so YCoding peers implement this draft-16 subset directly and use moq-net only as an interoperability check for short sessions.

### Large event records

Runtime publishers check the entire encoded reliable frame against both `SERVER_FRAME_BYTES` and `EVENT_BATCH_BYTES` and, for a credit-controlled delivery, its send allowance. If a reliable event does not fit, subgroup `0` carries ordered `EventBatch` frames with one `TrackEventFragment` typed payload each. The wrapper repeats the event ID and timestamp and has no durable position of its own. Each fragment carries the total encoded `EventRecord` length and its byte offset. The bytes are nonempty contiguous pieces of up to `BULK_PIECE_BYTES`, bounded in total by `BULK_MESSAGE_BYTES`. Negotiated deliveries shorten pieces to fit the complete envelope, including the changing offset, ordinal and length prefixes. Unnegotiated deliveries retain fixed-size pieces except for the final piece. A piece that cannot be represented within the applicable bounds ends only that track with `INTERNAL_ERROR`. The next record does not interleave with a transfer on the same subgroup.

The relay measures each negotiated browser frame after substituting that leg's epoch, receipt ID and ordinal. It can split a batch into records, fragment an encoded record or subdivide an incoming fragment without assembling it. Subdivision preserves the original total and adds the local byte position to the incoming offset. A browser's cumulative receipt counts toward consumption of an upstream object only when it covers the **last** downstream piece of that object. An intermediate receipt releases downstream capacity only.

A shared subscription that joins or replaces a browser during an upstream record waits for the record boundary. Its first reliable object starts at ordinal 1, never at a nonzero fragment offset. Crediting a fragment does not conclude the record. The relay can retain the open-record flag across hibernation, not the payload. If the last participating browser leaves first, the relay retires the upstream subscription and reauthorizes waiting joins against a fresh subscription. Supersession or clean upstream completion with an incomplete record or unsent tail ends the affected browser delivery with `TOO_FAR_BEHIND`, not `TRACK_ENDED`.

Clients check the batch scope against the subscribed track and reserve the total size against a shared per-connection reassembly budget before accepting the first piece. They decode the original record only after the last piece and apply its original durable position; partial transfers never advance replay. Reset, unsubscribe, malformed data and connection closure discard partial transfers. Older clients that cannot decode this typed payload cannot complete the affected replay; other tracks and ordinary frames are unchanged. A persisted record larger than `BULK_MESSAGE_BYTES` ends the affected track with `PUBLISH_DONE INTERNAL_ERROR` and the fixed reason `event exceeds transfer bound`, without a synced watermark. Live clients can resubscribe and recover the projected view at a fresh snapshot watermark. Web reports that the event exceeded the transfer limit and that snapshot recovery does not replay it. Retrying full replay from before the same record does not recover it. Legacy single-subgroup log streams end before an event that requires a track transfer and do not report a synced watermark. Oversized droppable deltas reset only their own subgroup.

### Fault isolation, `PUBLISH_DONE` and sliding `MAX_REQUEST_ID`

- **Control and legacy base tracks**: a clean FIN, a stream reset, a missing object ID, an empty object, an oversized frame, a second subgroup or a second unidirectional stream on the base track, `REQUEST_ERROR`, `PUBLISH_DONE`, or `UNSUBSCRIBE` for the base track ends the connection with the v5 application-protocol close for its lifecycle state (`1008` before establishment, `1002` after).
- **Dynamic tracks (`ycoding/v5/tracks`)**: every fault is scoped strictly to its subgroup or track and never closes the connection or sibling tracks:
  - Droppable delta subgroup timeout: `RESET_STREAM` with `DELIVERY_TIMEOUT` (`0x2`) on that subgroup stream only. Dropping a WebTransport send stream implicitly sends FIN, so senders explicitly invoke `reset(code)` before drop.
  - Dynamic track termination: `PUBLISH_DONE` (`0x0b`, `[request_id, status_code, stream_count, reason]`) with status codes `INTERNAL_ERROR` (`0x0`), `UNAUTHORIZED` (`0x1`), `TRACK_ENDED` (`0x2`), `GOING_AWAY` (`0x4`), or `TOO_FAR_BEHIND` (`0x6`).
  - Dynamic subscription refusal: `REQUEST_ERROR` (`0x05`) with `INTERNAL_ERROR` (`0x0`), `UNAUTHORIZED` (`0x1`), `NOT_SUPPORTED` (`0x3`), or `DOES_NOT_EXIST` (`0x10`). A transient Session lookup failure uses `INTERNAL_ERROR` before acceptance. It permits resubscription without treating the Session as absent or granting access.
  - Dynamic unsubscription: `UNSUBSCRIBE` (`0x0a`, `[request_id]`) stops only that track. Dropping a native receiver cancels a queued subscription or schedules unsubscription independently of the bounded subscribe command queue. A full delta queue discards droppable objects without blocking stream reset or terminal delivery.
  - Malformed or oversized objects on a dynamic subgroup affect only that subgroup or track; the session and all sibling tracks keep running.
  - A receiver whose consumer has not taken earlier durable objects stops reading that track's subgroup `0` stream. The native publisher bounds stream open, writes, and graceful finish to 30 seconds each; on timeout it resets subgroup `0` if opened and ends only that track with `TOO_FAR_BEHIND`. The native receiver delivers clean `TRACK_ENDED` only after the advertised streams have settled and queued durable objects have drained. If streams are missing after 30 seconds without progress, it fails that track instead. A subgroup `0` held by receiver backpressure does not count as inactive.
- **Request ID window**: peers advertise an initial `MAX_REQUEST_ID` (64 in native peers) during SETUP and slide it forward with `MAX_REQUEST_ID` (`0x15`) once half the window is consumed or upon receiving `REQUESTS_BLOCKED` (`0x1a`). The namespace probe, base subscription and dynamic subscriptions wait for a strictly greater grant than their request ID. An exhausted peer sends one blocked notification per limit. Cancelling a queued dynamic subscription does not consume a wire ID. The TypeScript carrier keeps a stable local handle and records the wire ID separately if they differ. Native peers keep an unsent grant pending until the control writer can accept it; only an enqueued grant advances the advertised limit.

## Establishment and authentication

- Script and remote carriers authenticate on the HTTP upgrade: local Basic `Authorization` and CORS `Origin` checks; relay agent bearer device credential; relay browser same-origin session cookie and `Origin`. A refused upgrade returns `401`/`403` and no MoQ session starts.
- Native WebTransport carries the same `Authorization` header value (`Basic …`) as the MoQ draft-16 SETUP `AUTHORIZATION TOKEN` parameter (type `USE_VALUE`). The runtime rejects a missing or invalid token by closing the session with v5 close code `4401` before any track is served.
- After MoQ SETUP completes and both base subscriptions are accepted, the v5 initiator calls `start(now)`. The responder starts its machine when the session is accepted. The v5 Hello and Ready exchange runs as specified by the protocol.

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

The closing peer sends the application close before closing the WebSocket and lets the application close reach the peer first (sending a WebSocket close frame immediately behind the application close can race delivery and cause the peer to observe a transport close without the code). A receiver maps wire code `w ≥ 64` back to v5 code `w - 64`; any other termination is a close without a v5 code (`unknown`), which settles transmitted work as unknown exactly as a WebSocket close without a frame did. Close codes keep their existing meanings (`1002`, `1008`, `1012`, `4401`, `4403`, `4409`).

## Limits

- Call the v5 `admit_incoming(byte_length)` / `admitIncoming` before buffering a complete object beyond the directional frame cap (`CLIENT_FRAME_BYTES`, `SERVER_FRAME_BYTES`). A carrier reads the object length prefix first and rejects oversized objects without allocating the payload (closing the connection on the base track or reporting an oversized subgroup on a dynamic track).
- QMux records are at most 16,382 bytes; an object may span records and streams frames may span WebSocket messages.
- Discarding unread bytes on a QMux receive stream returns their connection-level flow-control credit, including when the stream already received FIN. The receiver sends STOP_SENDING only when the stream still needs to stop.
- MoQ and QUIC flow control are transport backpressure only. v5 credits remain the only delivery-consumption authority; native handoff to the carrier is not consumption.
- On `index`, Session live and Session log tracks, receivers return cumulative `Credit.track_id` on `control` only for a contiguous reliable prefix processed or accepted into bounded ownership, including reserved fragment assembly. Droppable subgroups do not earn durable credit. A negotiated publisher charges the first and every subsequent reliable frame against its track window and the connection EVENT window shared with ordinary v5 deliveries. Consumption releases local ownership; only a handed-off credit grants the peer more capacity. Duplicate, retired, future or ambiguous dynamic receipts release nothing. Unsubscribe and teardown release only the affected obligations. A delivery deadline ends the affected track with `TOO_FAR_BEHIND`.
- For `delivery:<requestID>`, the runtime (local and connector) and relay each cap one subscription's outstanding bytes at the smaller of its track limit and half the negotiated EVENT window, rounded down. This sender policy leaves room for a sibling even before it subscribes. It neither changes the advertised receive limits nor reserves bytes for idle subscriptions. The runtime serves the oldest eligible waiter whose frame fits; a publisher blocked on its own credit cannot take another publisher's turn. The first blocked send has a deadline even without any outstanding ordinal. Unrelated wakeups do not extend it. An idle producer without pending or outstanding data has no credit deadline.
- On a browser leg, credit that releases EVENT capacity wakes queued subscriptions in rotation. The relay rechecks both peers' authority before forwarding. A receipt that releases nothing does not start those checks. The track byte limit, browser event queue count and relay application budget bound queued and outstanding source objects. The stall deadline measures the oldest uncredited piece or the current blocked send, not the age of an entire source object. Sending a piece ends that send's wait; unrelated traffic and duplicate receipts do not extend it. Queued bytes are transient, never part of a hibernation snapshot. Cancelling a sole paused subscription, including replacement under the same name, retires the upstream subscription rather than acknowledging its incomplete transfer.
- A receiver admits each negotiated reliable object, including every fragment, against both the subscription window and the connection EVENT window shared with ordinary frames before assembly or presentation. The charge is the entire encoded frame. Enqueuing, preparing or aborting a credit does not release it. Handoff releases only that identity’s cumulative prefix. An overrun ends only the offending delivery; retirement cancels its queued or prepared credit and releases its remaining charges. Presentation and assembly storage limits are independent of these wire windows.
- Neither Hello nor Ready advertises a dynamic-credit capability. Without an accepted per-subscription offer, the runtime requires no receipt until one matches a unique, first-use track name. It remembers at most `SUBSCRIPTIONS` such names per connection and does not activate name-based credit on reuse or when the history is full. Bounded carrier queues and stream deadlines protect silent peers. Transport writes never stand in for receipts.
- A cancellation of a transmitted request occupies a pending-request slot until the ordered Cancel handoff. A queued request that never reached the carrier can be removed without sending Cancel. Cancellation does not promise rollback. Bulk senders limit simultaneous declarations by both `BULK_TRANSFERS` and the aggregate `BULK_MESSAGE_BYTES` assembly budget. Cancellation or reset releases the affected transfer and incomplete assembly, not sibling transfers.
- Senders pace normal and tiny frames—including flow-control credits—within a widened send window (1.25× the peer rate window) and expose the next release time through `next_deadline` / `nextDeadline`, so request bursts and bulk deliveries stay inside peer rate limits without closing the connection.
- Tiny frames leave room for heartbeat probes and replies within the existing queue bounds. Only a handed-off Ping starts a heartbeat deadline, and only its matching Pong satisfies that deadline. In tracks mode, senders put cumulative Tiny receipts on the ordered control track. Receivers ignore older cumulative receipts from reordered frames but reject receipts for unsent ordinals.

## Durable relay state

The relay Durable Object serializes, per socket, the complete carrier state needed to continue after hibernation: QMux stream IDs and offsets, sent and received flow-control limits, MoQ request IDs and `MAX_REQUEST_ID`, subscription state for both tracks, the next outgoing object ID and the next expected incoming object ID. The serialized carrier state fits in the WebSocket attachment together with the existing relay fields (the platform's 16,384-byte serialized limit in total, measured before storing; a relay snapshot that does not fit is dropped and the next wake closes with `1012` and reason `EPOCH:relay-restarted`; a carrier state that does not fit even without it closes the socket at once with `1012` and reason `LIMIT:carrier-state`). Partial input, output blocked by flow control, and Frames queued before the peer's subscription are not serialized; the state records only that such work was pending. The relay keeps a socket with pending carrier work out of the hibernation-eligible state, and a wake that finds pending carrier work or inconsistent state closes the socket with `1012` and reason `EPOCH:carrier-restore-failed`.
