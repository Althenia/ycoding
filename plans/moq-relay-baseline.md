# Verify the Remote attachment transports

The v5 relay control sockets and the Web attachment reader both use MoQ draft-16 on QMux WebSocket (`qmux-01.moqt-16`). The authenticated v5 control sockets carry requests, declarations, consumption credit, and terminal settlement as one v5 Frame per MoQ object. The agent supplies the original pieces over its v5 control socket. Existing HTTP body callers and v4 peers keep their routes.

## Relay contract

- The browser requests `session.attachment.read` with a Session ID and attachment digest over `/moq/v5/client`. The relay forwards the read to the owning device's agent on `/moq/v5/agent`. The agent declares the attachment MIME type and byte count and supplies the bytes and terminal result. The read does not modify the attachment or Session.
- After receiving the bulk declaration, the browser upgrades the same-origin attachment URL with `qmux-01.moqt-16` and exactly one each of `connectionEpoch`, `requestID`, and `transferID`. The relay binds the read to the live browser connection, authorized owner and device, Session, digest, and declared transfer. The Web app exposes the image only after the group finishes cleanly, the byte count matches, and the v5 transfer settles successfully. A separate HTTP caller can instead bind the same declaration once and receive `200` with the original bytes and the declared MIME type and length. A valid-looking transfer associated with a different owner gets `409` at the v5 core boundary, without attachment bytes.
- The `/ws/v4/client` and `/ws/v4/agent` sockets carry JSON. The `/moq/v5/client` and `/moq/v5/agent` sockets require an upgrade offering exactly `qmux-01.moqt-16` and select it in the `101` response; any other offer returns `400` without a socket, and `/ws/v5/*` returns `404`. The relay is the MoQ responder on both v5 legs, decodes each object into a v5 Frame for the relay core and encodes each outgoing Frame through the other leg's carrier. The browser needs a same-origin session and access to the device; the agent needs a valid device bearer credential. The versions use separate relay objects and never pair or translate peers. On the attachment URL, no transfer selectors means the existing v4 read; incomplete or invalid selectors fail instead of falling back to v4.

The [MoQ transport contract](../specs/moq-transport.md#establishment-and-authentication) defines authentication, admission, and settlement.

## MoQ control legs

Run `bun test test/relay-moq.test.ts test/relay-request-budget.test.ts` from `infra/cloudflare`. These cases run the production Durable Object with in-memory storage, fake timers and synthetic sockets. Each peer is a v5 Connection wrapped in an initiator MoQ carrier; the relay terminates its own responder carrier per socket. They cover:

- an upgrade without exactly `qmux-01.moqt-16` (absent, empty, another draft, or a list) returns `400` and creates no socket;
- `session.list`, `event.subscribe` and an event batch cross both MoQ legs;
- `dots.get` round-trips agent and browser, `dots.set`, `dots.attach`, `dots.detach` and `dots.remove` reach the agent unchanged, and a browser that claims `dots.threads` or `dots.resume` is closed with `1002` before the agent sees it;
- two reconstructions of the object restore both carriers and complete `session.list` on the original sockets;
- a partially received object keeps the object awake with a retry timer and no restorable snapshot until the rest arrives, and a wake that finds it closes the device's sockets with `1012`;
- a relay snapshot that does not fit the attachment limit beside the carrier state leaves identity and carrier state only, and the wake closes with `1012`;
- a text message or an undecodable QMux record sends the QMux close for `1008` before establishment and `1002` after, and the WebSocket closes with that code 250 ms later; a peer's QMux close is handled as its WebSocket close;
- an idle agent and browser send one WebSocket message each per 20 s ping interval after the handshake.

## HTTP acceptance

| Case      | Synthetic input                                                                                                                                                                   | Expected observation                                                  |
| --------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | --------------------------------------------------------------------- |
| Transfer  | Live v5 browser and agent for the same owner and device. The agent declares 65,537 bytes and sends two pieces of 65,536 and 1 byte, all `0xd9`, then a successful terminal frame. | `200`, length 65,537, and completed bytes exactly equal to the input. |
| Isolation | A fresh fixture declares a one-byte transfer. Keep the transfer and target identifiers but substitute a different owner in the internal request.                                  | `409`; no successful attachment read.                                 |

Use the two named cases in [the existing fixture](../infra/cloudflare/test/relay-http.test.ts) from a checkout with its Bun workspace packages already resolved. Run from `infra/cloudflare`:

```sh
bun --no-install test ./test/relay-http.test.ts --test-name-pattern '^(HTTP bulk forwards real protocol pieces only after binding and retains the canonical terminal settlement|HTTP lookup rejects a different owner without adopting an unowned read)$'
```

The fixture runs the production v5 relay core, protobuf peers, and HTTP bulk reader. Its clock, authority responses, frame delivery, and SQLite storage are in-process fixtures. It passes a synthetic `Request` directly to the core and consumes a `Response` stream; it opens no listener. These cases do not exercise the public Worker router, WebSocket upgrades, or v4 traffic. Route coexistence is verified from source.

## Web reader and Worker publisher

Run `bun test test/relay-web-attachment.test.ts` from `infra/cloudflare`. This pairs the Web transport with the Worker wire publisher and relay core. It interrupts a partial read, checks that the old selectors fail and the sent write is not replayed, and checks that clean MoQ EOF does not settle a fresh read before the v5 terminal frame arrives.

## Worker draft-16 verification

The loopback tests use the shipping router and Durable Object with synthetic sessions and enrollment. A test-only forced reset calls `ctx.abort()`, closes the sockets, and preserves D1 authorization. This verifies reconnect behavior, not WebSocket hibernation.

Run the Worker upgrade and forced reset test from `infra/cloudflare`:

```sh
bun test test/integration/moq-attachment.integration.test.ts --test-name-pattern '^the Worker accepts one authenticated draft-16 upgrade and fences it after a forced reset$'
```

For independent Rust interoperability, first build the pinned probe through an authorized Cargo target. From the repository root:

```sh
cargo test --offline --locked --manifest-path infra/cloudflare/test/experiments/moq-draft16/Cargo.toml --test worker_attachment --no-run
```

Set `YCODING_MOQ_ATTACHMENT_PEER` to the absolute test executable path reported by Cargo. Then run from `infra/cloudflare`:

```sh
bun test test/integration/moq-attachment.integration.test.ts --test-name-pattern '^draft-16 attachment completes once after a forced relay reset and never replays a write$'
```

The integration test starts the probe twice. It interrupts the first read after 65,536 bytes, rejects the old selectors, reconnects, and completes a fresh 65,537-byte read. The original write must reach the agent only once and must not appear on the replacement connection. The probe reads MoQ objects over the loopback WebSocket; the Web transfer assembly still settles on the v5 control connection.

## Durable Object hibernation

From `infra/cloudflare`, run:

```sh
bun test test/integration/moq-attachment-wake.test.ts --test-name-pattern '^idle hibernation restores v5 control sockets and fences the settled draft-16 attachment$'
```

Miniflare evicts the idle object with `webSockets: "hibernate"`. The agent and the Web transport connect over MoQ on `/moq/v5/*`. The test keeps the settled attachment socket open so it can observe the stale socket after wake. It checks that the constructor runs again and recovers the serialized v5 connection IDs, epochs and carrier state, that `session.list` completes on the original control sockets, and that the stale attachment socket closes with `1012 EPOCH`. The old selectors return `409` for both HTTP and WebSocket. This case tests an idle relay after settlement; an active transfer is covered by the forced reset test.
