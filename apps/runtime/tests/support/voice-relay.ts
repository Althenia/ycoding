import { Database } from "bun:sqlite"
import { strict as assert } from "node:assert"
import { createRemoteTransport } from "../../../shared/src/remote/transport"
import { startVoice, VoiceStartError } from "../../../shared/src/remote/voice"
import { MOQ_SUBPROTOCOL } from "../../../shared/src/protocol/v5/moq"
import { BinaryRelayAdapter } from "../../../../infra/cloudflare/src/relay/binary-adapter"
import { createNoticeStore } from "../../../../infra/cloudflare/src/relay/notice-store"
import { createNoticeStorage } from "../../../../infra/cloudflare/test/notice-storage"

const db = new Database(":memory:")
const sockets = new Map<WebSocket, string[]>()
const owner = { ok: true, value: { userID: "owner" } }
const adapter = new BinaryRelayAdapter(
  {
    setWebSocketAutoResponse() {},
    acceptWebSocket: (socket: WebSocket, tags: string[]) => sockets.set(socket, tags),
    getWebSockets: (tag?: string) =>
      [...sockets].filter((entry) => !tag || entry[1].includes(tag)).map((entry) => entry[0]),
    storage: { getAlarm: async () => null, setAlarm: async () => {}, deleteAlarm: async () => {} },
  } as never,
  {
    idFromName: (name: string) => ({ equals: () => name === "v5:owner:device" }),
  } as never,
  {
    authorizeAgentCommand: async (device: string) => {
      assert.equal(device, "device")
      return owner
    },
    authorizeClientCommand: async (browser: string, device: string) => {
      assert.equal(browser, "browser")
      assert.equal(device, "device")
      return owner
    },
  } as never,
  {
    notices: createNoticeStore(createNoticeStorage(db)),
    loadOfflineCheck: async () => undefined,
    saveOfflineCheck: async () => undefined,
  },
)

type Link = { role: "client" | "agent"; socket: WebSocket; ready: Promise<void> }
let next: WebSocket
Object.assign(globalThis, {
  WebSocketPair: class {
    0 = next
    1 = next
  },
})
const agent = Promise.withResolvers<void>()
const server = Bun.serve<Link>({
  port: 0,
  hostname: "127.0.0.1",
  fetch(request, server) {
    const url = new URL(request.url)
    const role = url.pathname === "/moq/v5/agent" ? "agent" : "client"
    assert.equal(url.pathname, `/moq/v5/${role}`)
    assert.equal(url.search, "")
    assert.equal(request.method, "GET")
    assert.equal(request.headers.get("sec-websocket-protocol"), MOQ_SUBPROTOCOL)
    assert.equal(request.headers.get("authorization"), role === "agent" ? "Bearer fixture" : null)
    if (!server.upgrade(request, { data: { role } as Link, headers: { "sec-websocket-protocol": MOQ_SUBPROTOCOL } }))
      throw new Error("upgrade failed")
  },
  websocket: {
    open(ws) {
      let attachment: unknown
      const role = ws.data.role
      const socket = {
        get readyState() {
          return ws.readyState
        },
        send: (bytes: Uint8Array) => ws.sendBinary(bytes),
        close: (code: number, reason: string) => ws.close(code, reason),
        serializeAttachment: (value: unknown) => {
          attachment = structuredClone(value)
        },
        deserializeAttachment: () => structuredClone(attachment),
      } as unknown as WebSocket
      next = socket
      ws.data.socket = socket
      ws.data.ready = adapter
        .fetch(
          new Request(`http://localhost/moq/v5/${role}`, {
            headers: {
              upgrade: "websocket",
              "sec-websocket-protocol": MOQ_SUBPROTOCOL,
              "x-ycoding-protocol": "5",
              "x-ycoding-role": role,
              "x-ycoding-owner": "owner",
              "x-ycoding-device": "device",
              "x-ycoding-browser-session": role === "agent" ? "device" : "browser",
              "x-ycoding-credential-expires-at": String(Date.now() + 60_000),
            },
          }),
        )
        .then((response) => {
          assert.equal(response.status, 101)
        })
    },
    message(ws, message) {
      assert.notEqual(typeof message, "string")
      const data = Uint8Array.from(message as Uint8Array).buffer
      ws.data.ready = ws.data.ready
        .then(() => adapter.webSocketMessage(ws.data.socket, data))
        .then(() => {
          if (ws.data.role === "agent") agent.resolve()
        })
    },
    close(ws, code) {
      sockets.delete(ws.data.socket)
      void adapter.webSocketClose(ws.data.socket, code)
    },
  },
})
console.log(JSON.stringify({ phase: "listening", port: String(server.port) }))
await agent.promise
const opened = Promise.withResolvers<void>()
const client = createRemoteTransport({
  url: `ws://127.0.0.1:${server.port}/moq/v5/client`,
  revision: () => 0,
  admit: () => false,
  handlers: {
    onStatus: (status) => {
      if (status.kind === "open") opened.resolve()
    },
  },
})
client.connect()
await opened.promise
const sessionID = "ses_voice_remote"
const sibling = async () => assert.equal((await client.request("session.todo.list", { sessionID })).status, "ok")
await sibling()
for (const index of [0, 1, 2]) {
  await assert.rejects(
    startVoice(client, { sessionID: "ses_voice_unplaced", clientEpoch: `denied_${index}`, provider: "geminiLive" }),
    (error) => error instanceof VoiceStartError && error.code === "denied",
  )
  await sibling()
  const stream = await startVoice(client, { sessionID, provider: "openaiRealtime", clientEpoch: `remote_${index}` })
  const events = stream[Symbol.asyncIterator]()
  stream.sendAudio(new Uint8Array(960).fill(37))
  const audio = (await events.next()).value
  assert(
    audio.type === "audio" &&
      audio.outputID === "item" &&
      audio.pcm.length === 960 &&
      audio.pcm.every((byte: number) => byte === 37),
  )
  assert.deepEqual((await events.next()).value, { type: "status", status: "interrupted" })
  stream.interrupt(audio.outputID, 233)
  assert.deepEqual((await events.next()).value, { type: "status", status: "listening" })
  for (const value of [38, 39]) {
    const pcm = new Uint8Array(960).fill(value)
    stream.sendAudio(pcm)
    assert.deepEqual((await events.next()).value, { type: "audio", outputID: "next", pcm })
    stream.interrupt(audio.outputID, 0)
  }
  stream.interrupt("next", 961)
  stream.interrupt("next", 713)
  assert.deepEqual((await events.next()).value, { type: "status", status: "listening" })
  await sibling()
  stream.stop()
}
await sibling()
client.close()
console.log(JSON.stringify({ phase: "done" }))
