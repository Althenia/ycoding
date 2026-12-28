import { strict } from "node:assert"
import { mkdtemp, rm } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join, resolve } from "node:path"
import type { ServerWebSocket, WebSocketOptions } from "bun"
import { create, encodeStrict, FrameSchema, LedgerClass, PeerRole, PublicEventSchema } from "../../../../apps/shared/src/protocol/v5"
import { MOQ_SUBPROTOCOL } from "../../../../apps/shared/src/protocol/v5/moq"
import { remotePayloadCodecs } from "../../../../apps/shared/src/remote/index"
import { writeWireMessage } from "../../../../apps/shared/src/remote/wire"
import { withRecoveryChrome } from "../../../../apps/web/verify/recovery-chrome"
import { runRecovery } from "../../../../apps/web/verify/remote-recovery-client"
import { minimumMajor } from "../../../../script/chrome-for-testing"
import { randomToken, sha256Hex } from "../../src/auth/crypto"
import { createLocalWorker, migrateLocal, queryLocal, reservePort, startLocalWorker } from "../support/local-worker"
import { MoqPeer } from "./moq-peer"

const executable = process.argv[3] === "--bun" ? "Bun" : process.env.YCODING_WEB_CHROME
const cycles = Number(process.argv[2] ?? 100)
strict(executable && Number.isSafeInteger(cycles) && cycles > 0 && cycles <= 1000)
const repository = resolve(import.meta.dir, "../../../..")
const sessionID = "ses_recovery"
const sourceEpoch = "source-recovery"
const root = await mkdtemp(join(tmpdir(), "ycoding-recovery-"))
const Socket = WebSocket as typeof WebSocket & { new (url: string, options: WebSocketOptions): WebSocket }
type Link = { upstream: WebSocket; silent: boolean; queued: Uint8Array<ArrayBuffer>[] }
type Sample = { cycle: number; detected: number; dial: number; ready: number; read: number; live: number; rtt: number; retries: number; browser: string; delivered: number }
const at = () => performance.timeOrigin + performance.now()
const faults = ["drop", "silent", "outage"]
const timeout = 20_000 + cycles * 10_000
const measured: { read: number; live: number }[] = []
let stage = "worker setup"

function isSample(value: unknown): value is Sample {
  return value !== null && typeof value === "object" && typeof Reflect.get(value, "browser") === "string" &&
    ["cycle", "delivered", "retries", "detected", "dial", "ready", "read", "live", "rtt"].every((key) => Number.isFinite(Reflect.get(value, key)))
}

async function exercise(browser: string, origin: string, cookie: string, agent: MoqPeer, bundle: Blob) {
  const done = Promise.withResolvers<void>()
  const state = { failedAt: 0, restored: 0, blocked: 0, mutations: 0, fault: "initial" }
  let current: Pick<ServerWebSocket<Link>, "data" | "terminate"> | undefined
  let indexTrack: number | undefined
  let track: number | undefined
  let ordinal = 0n
  let watchdog: ReturnType<typeof setTimeout>
  const arm = () => {
    clearTimeout(watchdog)
    watchdog = setTimeout(() => done.reject(new Error(`Timeout at ${stage}`)), 15_000)
  }
  const server = Bun.serve<Link>({
    hostname: "127.0.0.1", port: 0,
    async fetch(request, self) {
      const url = new URL(request.url)
      if (url.pathname === "/") {
        stage = "browser document"
        return new Response('<!doctype html><script>onerror=()=>fetch("/failed",{method:"POST"})</script><script type="module" src="/client.js"></script>', { headers: { "content-type": "text/html" } })
      }
      if (url.pathname === "/client.js") {
        stage = "browser bundle"
        return new Response(bundle, { headers: { "content-type": "text/javascript" } })
      }
      if (request.headers.get("origin") !== self.url.origin) return new Response(null, { status: 403 })
      if (url.pathname === "/moq/v5/client" && url.search === "?device=dev_recovery" && request.headers.get("sec-websocket-protocol") === MOQ_SUBPROTOCOL) {
        if (state.blocked > 0) {
          if (--state.blocked === 0) state.restored = at()
          return new Response(null, { status: 503 })
        }
        const upstream = new Socket(`${origin.replace("http:", "ws:")}${url.pathname}${url.search}`, {
          headers: { origin, cookie, "sec-fetch-site": "same-origin", "sec-websocket-protocol": MOQ_SUBPROTOCOL },
        })
        upstream.binaryType = "arraybuffer"
        if (self.upgrade(request, { data: { upstream, silent: false, queued: [] }, headers: { "sec-websocket-protocol": MOQ_SUBPROTOCOL } })) return undefined
        upstream.close()
        done.reject(new Error("Loopback upgrade refused"))
      }
      if (request.method !== "POST") return new Response(null, { status: 404 })
      if (url.pathname === "/failed") {
        const error: unknown = await request.json().catch(() => undefined)
        const reason = error && typeof error === "object" && "reason" in error && typeof error.reason === "string" && /^[a-zA-Z ]{1,40}$/.test(error.reason) ? error.reason : "exception"
        done.reject(new Error(`Client failed at ${stage}: ${reason}`))
      }
      if (url.pathname === "/sample") {
        const sample: unknown = await request.json()
        strict(isSample(sample), "Invalid recovery timing sample")
        strict.equal(sample.cycle, state.mutations)
        strict.equal(sample.delivered, (sample.cycle + 1) * 2)
        strict(browser === "Bun" ? sample.browser === "Bun" : Number(sample.browser) >= minimumMajor)
        strict(sample.rtt >= 0)
        if (sample.cycle > 0) {
          strict.equal(sample.cycle, measured.length + 1)
          strict.equal(sample.retries, state.fault === "outage" ? 4 : 1)
          const timing = { detection: sample.detected - state.failedAt, backoff: sample.dial - sample.detected,
            handshake: sample.ready - sample.dial, read: sample.read - state.restored, live: sample.live - state.restored, rtt: sample.rtt }
          strict(Object.values(timing).every((ms) => Number.isFinite(ms) && ms >= 0))
          measured.push(timing)
          console.log(JSON.stringify({ cycle: sample.cycle, fault: state.fault, retries: sample.retries, ...timing }))
        } else console.log(JSON.stringify({ client: browser === "Bun" ? "Bun" : `Chrome ${sample.browser}`, cycles, transport: "QMux", mapping: "tracks" }))
        arm()
      }
      if (url.pathname === "/complete") done.resolve()
      return new Response(null, { status: 204 })
    },
    error(error) {
      done.reject(error)
      return new Response(null, { status: 500 })
    },
    websocket: {
      open(socket) {
        if (current) done.reject(new Error("Overlapping browser owners"))
        stage = "browser socket"
        current = socket
        const upstream = socket.data.upstream
        upstream.onopen = () => {
          stage = "worker socket"
          for (const bytes of socket.data.queued.splice(0)) upstream.send(bytes)
        }
        upstream.onmessage = (event) => {
          if (current === socket && !socket.data.silent) socket.sendBinary(new Uint8Array(event.data))
        }
        upstream.onerror = () => done.reject(new Error("Worker WebSocket failed"))
        upstream.onclose = () => { if (current === socket) socket.close() }
      },
      message(socket, bytes) {
        if (socket.data.silent) return
        if (typeof bytes === "string" || socket.data.queued.length >= 16) {
          done.reject(new Error("Unexpected proxy traffic"))
          return
        }
        if (socket.data.upstream.readyState === 0) socket.data.queued.push(Uint8Array.from(bytes))
        if (socket.data.upstream.readyState === 1) socket.data.upstream.send(bytes)
      },
      close(socket) {
        if (current === socket) current = undefined
        socket.data.upstream.close()
      },
    },
  })
  const send = (messages: readonly Uint8Array<ArrayBuffer>[]) => { for (const bytes of messages) agent.socket.send(bytes) }
  agent.onTrack = (event) => {
    if (event.type === "unsubscribe" && track === event.requestID) track = undefined
    if (event.type === "unsubscribe" && indexTrack === event.requestID) indexTrack = undefined
    if (event.type !== "subscribe") return
    strict.equal(event.receiptID, `delivery:${event.requestID}`)
    if (event.track === "index") {
      strict.notEqual(event.requestID, track)
      indexTrack = event.requestID
      send(agent.carrier.acceptSubscribe(indexTrack, 1))
      return
    }
    strict.notEqual(event.requestID, indexTrack)
    strict.equal(event.track, `session/${sessionID}/live`)
    track = event.requestID
    ordinal = 0n
    send(agent.carrier.acceptSubscribe(track, 1))
  }
  const dispatch = async (name: string) => {
    if (stage !== "browser launch") stage = name
    const next = await agent.next("dispatch")
    strict.equal(next.operation.diagnosticName, name)
    strict.equal(next.request.scope?.target.value, sessionID)
    return next
  }
  const respond = async (name: string, data: object) => {
    const request = await dispatch(name)
    const result = remotePayloadCodecs.get(name)!.result
    agent.result(request, result.encode(writeWireMessage(result.schema, { data })))
  }
  const serve = async () => {
    for (let cycle = 0; cycle <= cycles; cycle++) {
      const seq = cycle * 3
      const session = { id: sessionID, title: `revision-${seq}`, projectID: "prj_fixture", scope: "bound", location: { directory: "/synthetic" },
        time: { created: 1, updated: 1 }, tokens: { input: 0, output: 0, reasoning: 0, cache: { read: 0, write: 0 } }, cost: 0 }
      await respond("session.get", session)
      await respond("session.snapshot", { sourceEpoch, session, messages: [], watermark: { type: "log.synced", aggregateID: sessionID, seq } })
      strict(indexTrack !== undefined, "Missing index subscription")
      strict(track !== undefined)
      for (const position of [seq + 1, seq + 2]) {
        const id = `evt_${position}`
        const event = { id, type: "session.renamed", created: 1, sourceEpoch, durable: { aggregateID: sessionID, seq: position, version: 1 },
          data: { sessionID, title: `revision-${position}` } }
        const payload = encodeStrict(PublicEventSchema, writeWireMessage(PublicEventSchema, event))
        const bytes = encodeStrict(FrameSchema, create(FrameSchema, {
          revision: 5, ledger: LedgerClass.EVENT, connectionEpoch: agent.connection.connectionEpoch, deliveryOrdinal: ++ordinal,
          body: { case: "eventBatch", value: { sourceEpoch, subscriptionId: `delivery:${track}`, scope: { target: { case: "session", value: sessionID } },
            events: [{ eventId: id, createdMs: 1n, durable: { aggregateId: sessionID, sequence: BigInt(position), version: 1 },
              event: { typeName: PublicEventSchema.typeName, payload } }] } },
        }))
        send(agent.carrier.sendOnTrack(track, bytes, { subgroup: 0, priority: 1 }))
      }
      if (cycle === cycles) break
      await dispatch("session.interrupt")
      strict(current)
      state.mutations++
      state.fault = faults[cycle % faults.length]!
      state.failedAt = at()
      if (state.fault === "silent") current.data.silent = true
      else current.terminate()
      if (state.fault === "outage") state.blocked = 3
      state.restored = at()
      strict(!agent.queue.some((item) => item.decision.type === "dispatch"))
      agent.queue.length = 0
    }
    await done.promise
    strict.equal(state.mutations, cycles)
    strict.equal(measured.length, cycles)
    strict.equal(agent.failures.length, 0)
    strict.equal(agent.queue.filter((item) => item.decision.type === "dispatch").length, 0)
  }
  const controller = new AbortController()
  try {
    arm()
    const url = new URL(`/?cycles=${cycles}`, server.url)
    const completed = Promise.all([serve(), done.promise]).then(() => undefined)
    if (browser === "Bun") {
      const client = runRecovery(url, (target, protocol) => new Socket(target, { headers: {
        origin: url.origin, "sec-websocket-protocol": protocol,
      } }), controller.signal)
      await Promise.all([completed, client])
    } else await withRecoveryChrome(browser, url, completed, timeout)
  } finally {
    controller.abort()
    clearTimeout(watchdog!)
    await server.stop(true)
  }
}

async function run(browser: string) {
  const build = await Bun.build({ entrypoints: [join(repository, "apps/web/verify/remote-recovery-client.ts")], target: "browser", minify: true })
  const bundle = build.outputs[0]
  strict(build.success && build.outputs.length === 1 && bundle, "Recovery client bundle failed")
  const assets = join(root, "assets")
  await Bun.write(join(assets, "index.html"), "<!doctype html><title>Loopback</title>")
  const local = await createLocalWorker({ name: "recovery-local", scratchRoot: root, publicDir: assets,
    vars: { GOOGLE_CLIENT_ID: "synthetic", GOOGLE_CLIENT_SECRET: "synthetic", GOOGLE_ALLOWED_EMAILS: "fixture@example.invalid" } })
  await migrateLocal(local, join(repository, "infra/cloudflare/migrations"))
  const now = Date.now()
  const expires = now + timeout + 60_000
  const cookie = randomToken()
  const credential = randomToken()
  const key = await crypto.subtle.generateKey({ name: "ECDSA", namedCurve: "P-256" }, true, ["sign", "verify"])
  const jwk = await crypto.subtle.exportKey("jwk", key.publicKey)
  const publicKey = JSON.stringify({ kty: jwk.kty, crv: jwk.crv, x: jwk.x, y: jwk.y })
  await queryLocal(local, [
    `INSERT INTO "user" (id, created_at) VALUES ('usr_fixture', ${now});`,
    `INSERT INTO browser_session (id,user_id,created_at,expires_at) VALUES ('${await sha256Hex(cookie)}','usr_fixture',${now},${expires});`,
    `INSERT INTO device (id,user_id,name,public_key_jwk,key_algorithm,created_at) VALUES ('dev_recovery','usr_fixture','Loopback','${publicKey}','ES256',${now});`,
    `INSERT INTO device_credential (id,device_id,kind,created_at,expires_at) VALUES ('${await sha256Hex(credential)}','dev_recovery','access',${now},${expires});`,
  ].join("\n"))
  const port = await reservePort()
  const worker = await startLocalWorker(local, port)
  try {
    stage = "worker database"
    const inventory = await fetch(`http://127.0.0.1:${port}/api/devices?relay=5`, { headers: { cookie: `yc_session=${cookie}` }, signal: AbortSignal.timeout(5_000) })
    strict.equal(inventory.status, 200, "Local Worker database not available")
    const devices: unknown = await inventory.json()
    strict(devices && typeof devices === "object" && "devices" in devices && Array.isArray(devices.devices) && devices.devices.length === 1)
    stage = "agent handshake"
    const agent = new MoqPeer(`ws://127.0.0.1:${port}/moq/v5/agent`, { authorization: `Bearer ${credential}` }, PeerRole.AGENT)
    try {
      await Promise.race([agent.ready, agent.wait(() => agent.connection.state === "established")])
      stage = "browser launch"
      await exercise(browser, `http://127.0.0.1:${port}`, `yc_session=${cookie}`, agent, bundle)
    } finally { agent.stop() }
  } finally {
    worker.kill()
    const force = setTimeout(() => worker.kill(9), 5_000)
    await worker.exited.finally(() => clearTimeout(force))
  }
}

try {
  await run(executable)
  const summary = (metric: "read" | "live") => {
    const times = measured.map((sample) => sample[metric]).sort((a, b) => a - b)
    const percentile = (p: number) => times.at(Math.ceil(p * times.length) - 1) ?? Infinity
    return { p50: percentile(0.5), p95: percentile(0.95), p99: percentile(0.99), max: percentile(1) }
  }
  const read = summary("read")
  const live = summary("live")
  console.log(JSON.stringify({ completed: measured.length, read, live, failures: 0, timeouts: 0 }))
  for (const metric of [read, live]) strict(metric.p95 <= 3_000 && metric.p99 <= 5_000, "Recovery latency exceeded")
} catch (error) {
  console.error(JSON.stringify({ stage, completed: measured.length, failures: 1, timeouts: Number(/timeout|timed out|watchdog/i.test(String(error))), unrun: Math.max(0, cycles - measured.length - 1) }))
  throw error
} finally {
  await rm(root, { recursive: true, force: true })
}
