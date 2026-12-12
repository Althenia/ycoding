import { expect, test } from "bun:test"
import { MOQ_SUBPROTOCOL } from "@ycoding-ai/remote"
import { createRemoteTransport } from "../src/remote/transport"
import { noResend } from "./transport-fence"
import { waitFor } from "./relay-double"
import { BinarySocket } from "./wire-peer"

class Visibility extends EventTarget {
  hidden = false
  change(hidden: boolean) { this.hidden = hidden; this.dispatchEvent(new Event("visibilitychange")) }
}

/** A real WebSocket server whose every connection is answered by the v5 relay fixture over MoQ/QMux. */
function relay() {
  const peers: BinarySocket[] = []
  const server = Bun.serve<{ peer: BinarySocket }>({
    hostname: "127.0.0.1", port: 0,
    fetch(request, server) {
      const peer = new BinarySocket(() => performance.now())
      const upgraded = server.upgrade(request, {
        data: { peer },
        headers: { "Sec-WebSocket-Protocol": MOQ_SUBPROTOCOL },
      })
      if (!upgraded) return new Response(null, { status: 400 })
      peers.push(peer)
      return undefined
    },
    websocket: {
      open(socket) {
        socket.data.peer.addEventListener("message", (event) => {
          if (socket.readyState === 1) socket.send((event as MessageEvent<ArrayBuffer>).data)
        })
        socket.data.peer.open()
      },
      message(socket, raw) {
        const bytes = typeof raw === "string" ? new TextEncoder().encode(raw) : raw
        socket.data.peer.accept(bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.byteLength) as ArrayBuffer)
      },
      close(socket) { socket.data.peer.close() },
    },
  })
  return { peers, server, url: `ws://127.0.0.1:${server.port}/moq/v5/client` }
}

const probes = (peer: BinarySocket) =>
  peer.sent.filter((frame) => frame.body.case === "control" && frame.body.value.kind.case === "ping").length

test("real WebSocket recovery retires a silent relay connection without replaying a mutation", async () => {
  const fixture = relay()
  let reconnects = 0
  const transport = createRemoteTransport({ ...noResend,
    url: fixture.url, pingIntervalMs: 20, pongTimeoutMs: 20, resetDelayMs: 5,
    handlers: { onReconnect: () => { reconnects += 1 } },
  })
  try {
    transport.connect()
    await waitFor(() => transport.status().kind === "open")
    const first = fixture.peers[0]!
    first.holdMessages = true
    const outcome = transport.request("session.interrupt", { sessionID: "ses_a", timeoutMs: 0 })
    await waitFor(() => reconnects === 1)
    expect(await outcome).toMatchObject({ status: "unknown", error: { code: "outcome_unknown" } })
    await waitFor(() => transport.status().kind === "open")
    await Bun.sleep(80)
    expect(transport.status().kind).toBe("open")
    expect(fixture.peers).toHaveLength(2)
    expect(reconnects).toBe(1)
    expect(first.requests().map((request) => request.operation)).toEqual(["session.interrupt"])
    expect(fixture.peers[1]!.requests()).toEqual([])
  } finally { transport.close(); await fixture.server.stop(true) }
})

test("real relay activity keeps a resumed browser transport healthy after foreground and online probes", async () => {
  const document = new Visibility()
  document.hidden = true
  const window = new EventTarget()
  const fixture = relay()
  const transport = createRemoteTransport({ ...noResend,
    url: fixture.url, document, window,
    pingIntervalMs: 1000, pongTimeoutMs: 200, resetDelayMs: 5,
  })
  try {
    transport.connect()
    await waitFor(() => transport.status().kind === "open")
    const peer = fixture.peers[0]!
    await Bun.sleep(60)
    const baseline = probes(peer)
    await Bun.sleep(60)
    expect(probes(peer)).toBe(baseline)
    document.change(false)
    window.dispatchEvent(new Event("online"))
    await waitFor(() => probes(peer) === baseline + 1)
    await Bun.sleep(40)
    expect(transport.status().kind).toBe("open")
    window.dispatchEvent(new Event("online"))
    await waitFor(() => probes(peer) === baseline + 2)
    await Bun.sleep(240)
    expect(transport.status().kind).toBe("open")
    expect(fixture.peers).toHaveLength(1)
  } finally { transport.close(); await fixture.server.stop(true) }
})
