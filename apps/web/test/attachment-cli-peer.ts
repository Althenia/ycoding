// Socket adapter for the CLI subprocess. Both the v5 peer and QMux publisher
// run in memory so the subprocess cannot connect to a real relay.
import assert from "node:assert/strict"
import { MOQ_SUBPROTOCOL, RemoteWebSocketPath } from "@ycoding-ai/remote"
import { BinarySocket } from "./wire-peer"
import { createMoqAttachmentWire, moqAttachmentProtocol } from "../../../infra/cloudflare/src/relay/moq-attachment-wire"

const origin = "https://relay.example.test"
const data = Uint8Array.from({ length: 65_537 }, (_, index) => index % 251)
let control: BinarySocket

class RelaySocket {
  constructor(href: string, options: { headers: Record<string, string>; protocols: string[] }) {
    const url = new URL(href)
    assert.equal(url.origin, "wss://relay.example.test")
    assert.deepEqual(options.headers, { Origin: origin, Cookie: "yc_session=" + "a".repeat(43) })
    if (url.pathname === RemoteWebSocketPath.client) {
      assert.deepEqual(options.protocols, [MOQ_SUBPROTOCOL])
      control = new BinarySocket(Date.now, (request, dispatch, socket) => {
        assert.equal(request.operation, "session.attachment.read")
        assert.equal(request.sessionID, "ses_fixture")
        socket.asset(dispatch, data, "image/png", true)
      })
      queueMicrotask(() => control.open())
      return control
    }
    assert.deepEqual(options.protocols, [moqAttachmentProtocol])
    const protocol = moqAttachmentProtocol
    let closed = false
    const peer = Object.assign(new EventTarget(), {
      protocol,
      close() {
        if (closed) return
        closed = true
        wire.close()
        peer.dispatchEvent(new Event("close"))
      },
      send(bytes: Uint8Array) {
        queueMicrotask(() => wire.receive(bytes.slice().buffer))
      },
    })
    const wire = createMoqAttachmentWire({
      namespace: "ycoding/attachment",
      track: url.searchParams.get("transferID")!,
      open: async () => {
        const body = control.readHttp(url)
        assert.equal(body.status, 200)
        return body.body!
      },
      socket: {
        send(message) {
          if (!(message instanceof Uint8Array)) throw new TypeError("Expected binary QMux record")
          const bytes = Uint8Array.from(message as Uint8Array).buffer
          queueMicrotask(() => {
            if (closed) return
            // Cut a multi-record group before FIN or publisher termination.
            if (process.env.YCODING_FIXTURE_RESET && message.length > 16000) peer.close()
            else peer.dispatchEvent(new MessageEvent("message", { data: bytes }))
          })
        },
        close() { queueMicrotask(() => peer.close()) },
      },
    })
    queueMicrotask(() => {
      peer.dispatchEvent(new Event("open"))
      wire.start()
    })
    return peer
  }
}
Object.defineProperty(globalThis, "WebSocket", { value: RelaySocket })
