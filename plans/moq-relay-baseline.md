# Verify the Remote attachment transports

The Web app reads Session attachments over MoQ draft-16 on QMux WebSocket. The authenticated v5 control sockets still carry requests, declarations, consumption credit, and terminal settlement. The agent still supplies the original pieces over its v5 socket. Existing HTTP body callers and v4 peers keep their routes.

## Relay contract

- The browser requests `session.attachment.read` with a Session ID and attachment digest over `/ws/v5/client`. The relay forwards the read to the owning device's agent on `/ws/v5/agent`. The agent declares the attachment MIME type and byte count and supplies the bytes and terminal result. The read does not modify the attachment or Session.
- After receiving the bulk declaration, the browser upgrades the same-origin attachment URL with `qmux-01.moqt-16` and exactly one each of `connectionEpoch`, `requestID`, and `transferID`. The relay binds the read to the live browser connection, authorized owner and device, Session, digest, and declared transfer. The Web app exposes the image only after the group finishes cleanly, the byte count matches, and the v5 transfer settles successfully. A separate HTTP caller can instead bind the same declaration once and receive `200` with the original bytes and the declared MIME type and length. A valid-looking transfer associated with a different owner gets `409` at the v5 core boundary, without attachment bytes.
- Keep the `/ws/v4/client` and `/ws/v4/agent` JSON sockets and the `/ws/v5/client` and `/ws/v5/agent` protobuf sockets unchanged. The browser needs a same-origin session and access to the device; the agent needs a valid device bearer credential. The versions use separate relay objects and never pair or translate peers. On the attachment URL, no transfer selectors means the existing v4 read; incomplete or invalid selectors fail instead of falling back to v4.

The [Remote contract](../packages/remote/CONTRACT.md#3-relay-transport) defines authentication, admission, and settlement.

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

Miniflare evicts the idle object with `webSockets: "hibernate"`. The test keeps the settled attachment socket open so it can observe the stale socket after wake. It checks that the constructor runs again and recovers the serialized v5 connection IDs and epochs, that `session.list` completes on the original control sockets, and that the stale attachment socket closes with `1012 EPOCH`. The old selectors return `409` for both HTTP and WebSocket. This case tests an idle relay after settlement; an active transfer is covered by the forced reset test.
