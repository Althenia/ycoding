import { strict } from "node:assert"
import { createInterface } from "node:readline"
import { rm } from "node:fs/promises"
import path from "node:path"
import type { WebSocketOptions } from "bun"
import { createRemoteTransport } from "../../../shared/src/remote/transport"
import { randomToken, sha256Hex } from "../../../../infra/cloudflare/src/auth/crypto"
import { createLocalWorker, migrateLocal, queryLocal, reservePort, startLocalWorker } from "../../../../infra/cloudflare/test/support/local-worker"

const root = path.resolve(import.meta.dir, "../../../..")
const sessionID = process.env.YCODING_TEST_SESSIONS?.split(",")[2]
strict(sessionID && process.env.TMPDIR)
const assets = path.join(process.env.TMPDIR, "assets")
await Bun.write(path.join(assets, "index.html"), "<!doctype html><title>Loopback</title>")
const local = await createLocalWorker({
  name: "ycoding-mixed-loopback",
  scratchRoot: process.env.TMPDIR,
  publicDir: assets,
  vars: {
    GOOGLE_CLIENT_ID: "synthetic",
    GOOGLE_CLIENT_SECRET: "synthetic",
    GOOGLE_ALLOWED_EMAILS: "mixed@example.invalid",
    GOOGLE_ISSUER: "http://127.0.0.1:1",
    GOOGLE_TOKEN_ENDPOINT: "http://127.0.0.1:1/token",
    GOOGLE_JWKS_URI: "http://127.0.0.1:1/certs",
  },
})
const cookie = randomToken(32)
const lines = createInterface({ input: process.stdin })[Symbol.asyncIterator]()
const Socket = WebSocket as typeof WebSocket & { new (url: string, options: WebSocketOptions): WebSocket }
const port = await reservePort()
const origin = `http://127.0.0.1:${port}`
const headers = { cookie: `yc_session=${cookie}`, origin }

function field(value: unknown, key: string): unknown {
  strict(value && typeof value === "object" && key in value, `missing ${key}`)
  return Reflect.get(value, key)
}

async function run() {
  const response = await fetch(`${origin}/api/devices/enrollments`, { method: "POST", headers })
  strict(response.ok, "loopback enrollment failed")
  const enrollment = await response.json()
  console.log(JSON.stringify({ relayOrigin: origin, enrollmentID: field(enrollment, "enrollmentID"), code: field(enrollment, "code") }))
  const first = await lines.next()
  strict(!first.done, "missing enrolled device")
  const id: unknown = JSON.parse(first.value)
  strict(typeof id === "string" && id.length > 0)
  const deadline = performance.now() + 30_000
  async function online(): Promise<void> {
    const listing = await fetch(`${origin}/api/devices?relay=5`, { headers })
    strict(listing.ok)
    const devices = field(await listing.json(), "devices")
    strict(Array.isArray(devices))
    if (devices.some((device) => field(device, "id") === id && field(device, "online") === true)) return
    strict(performance.now() < deadline, "Rust connector did not register")
    await Bun.sleep(100)
    return online()
  }
  await online()
  const state = {
    opened: Promise.withResolvers<void>(),
    live: Promise.withResolvers<void>(),
    socket: undefined as WebSocket | undefined,
    title: "soak-2",
    delivered: 0,
    dial: 0,
    disconnected: 0,
    ready: 0,
  }
  const transport = createRemoteTransport({
    url: `ws://127.0.0.1:${port}/moq/v5/client?device=${encodeURIComponent(id)}`,
    revision: () => id,
    admit: () => false,
    createSocket(url, protocol) {
      state.dial = performance.now()
      state.socket = new Socket(url, { headers: { ...headers, "sec-websocket-protocol": protocol } })
      return state.socket
    },
    handlers: {
      onStatus(status) {
        if (status.kind === "closed") state.disconnected = performance.now()
        if (status.kind !== "open") return
        state.ready = performance.now()
        state.opened.resolve()
      },
      onEvents(session, events) {
        strict.equal(session, sessionID)
        for (const event of events) {
          if (field(event, "type") !== "session.renamed") continue
          strict.equal(field(field(event, "data"), "title"), state.title)
          state.delivered += 1
          state.live.resolve()
        }
      },
    },
  })
  transport.connect()
  try {
    await state.opened.promise
    console.log("ready")
    for await (const line of lines) {
      const cycle = Number(line)
      strict.equal(cycle, state.delivered)
      state.opened = Promise.withResolvers<void>()
      state.live = Promise.withResolvers<void>()
      const socket = state.socket
      strict(socket)
      const start = performance.now()
      socket.close(1000, "replace loopback connection")
      await state.opened.promise
      strict.notEqual(state.socket, socket)
      const read = await transport.request("session.get", { sessionID })
      strict(read.status === "ok", `remote read: ${read.status}`)
      const data = field(read.value, "data")
      strict.equal(field(data, "id"), sessionID)
      strict.equal(field(data, "title"), state.title)
      const firstRead = performance.now() - start
      strict.equal((await transport.request("event.subscribe", { sessionID })).status, "ok")
      const snapshot = await transport.request("session.snapshot", { sessionID })
      strict(snapshot.status === "ok")
      strict.equal(field(field(field(snapshot.value, "data"), "session"), "title"), state.title)
      state.title = `remote-${cycle}`
      console.log(`subscribed ${cycle}`)
      await state.live.promise
      const firstLive = performance.now() - start
      strict.equal(state.delivered, cycle + 1)
      const replacement = state.socket
      strict(replacement && "ping" in replacement && typeof replacement.ping === "function")
      const ping = performance.now()
      const pong = Promise.withResolvers<void>()
      replacement.addEventListener("pong", () => pong.resolve(), { once: true })
      replacement.ping("loopback")
      await pong.promise
      console.log(JSON.stringify({
        title: state.title, rtt: performance.now() - ping, detect: state.disconnected - start,
        backoff: state.dial - state.disconnected, handshake: state.ready - state.dial, read: firstRead, live: firstLive,
      }))
    }
  } finally {
    transport.close()
  }
}

try {
  await migrateLocal(local, path.join(root, "infra/cloudflare/migrations"))
  const now = Date.now()
  const expires = now + (Number(process.env.YCODING_TEST_MIXED_SECONDS) + 600) * 1000
  await queryLocal(local, `INSERT INTO "user" VALUES ('usr_mixed', ${now}); INSERT INTO browser_session (id,user_id,created_at,expires_at) VALUES ('${await sha256Hex(cookie)}','usr_mixed',${now},${expires});`)
  const worker = await startLocalWorker(local, port)
  try {
    await run()
  } finally {
    worker.kill()
    const force = setTimeout(() => worker.kill(9), 5_000)
    await worker.exited.finally(() => clearTimeout(force))
  }
} finally {
  await rm(local.root, { recursive: true, force: true })
}
