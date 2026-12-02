import assert from "node:assert/strict"
import { createHash } from "node:crypto"
import { readdir } from "node:fs/promises"
import { createRequire } from "node:module"
import { resolve } from "node:path"
import { test } from "bun:test"
import { createRemoteTransport } from "../../../../apps/web/src/remote/transport"
import {
  BulkEndSchema,
  BulkPieceSchema,
  BulkStartSchema,
  ContentKind,
  PeerRole,
  ResultSchema,
  create,
  encodeAssetMetadata,
  encodeLossless,
  encodeStrict,
  session_attachment_read_ResultSchema,
  session_list_ResultSchema,
} from "../../../../apps/shared/src/protocol/v5"
import { createD1AuthStore } from "../../src/auth/d1-store"
import { createAuthService } from "../../src/auth/service"
import type { WorkerEnv } from "../../src/env"
import { MoqPeer } from "./moq-peer"
import { browserHeaders, connectSocket, enrollProbe, socketURL } from "./versioned-relay-peers"
import { eventually, record } from "./versioned-relay-worker"

const scriptName = "ycoding-moq-attachment-wake"
const subprotocol = "qmux-01.moqt-16"
const sessionID = "ses_attachment_wake"
const data = Uint8Array.of(10, 11, 12)
const digest = createHash("sha256").update(data).digest("hex")
const agentTransferID = "wake-fixture"
const mime = "image/png"

test("idle hibernation restores v5 control sockets and fences the settled draft-16 attachment", async () => {
  const mf = await startWorker()
  try {
    const origin = (await mf.ready).origin
    const db = await mf.getD1Database("DB")
    const auth = createAuthService(createD1AuthStore(db))
    const owner = await auth.signIn({ provider: "google", subject: "wake-owner" })
    const headers = browserHeaders(origin, `yc_session=${owner.token}`)
    const device = await enrollProbe(origin, headers.cookie, "Attachment wake fixture")
    const relayName = `v5:${owner.userID}:${device.deviceID}`
    const agent = new MoqPeer(
      socketURL(origin, "v5"),
      { authorization: `Bearer ${device.accessToken}` },
      PeerRole.AGENT,
    )
    const sockets: WebSocket[] = []
    let moq: ReturnType<typeof retainAttachmentSocket> | undefined
    const transport = createRemoteTransport({
      url: socketURL(origin, "v5", device.deviceID),
      revision: () => device.deviceID,
      admit: () => true,
      createSocket(url, protocol) {
        assert.equal(protocol, subprotocol)
        const socket = connectSocket(url, { ...headers, "sec-websocket-protocol": subprotocol })
        sockets.push(socket)
        return socket
      },
      createAttachmentSocket(url, protocol) {
        assert.equal(protocol, subprotocol)
        assert.equal(moq, undefined, "The read should use one MoQ socket")
        moq = retainAttachmentSocket(url, headers)
        return moq.socket
      },
    })
    try {
      await bounded("v5 agent Ready", agent.ready)
      transport.connect()
      await eventually("v5 browser Ready", () => transport.status().kind === "open" || undefined, 5_000)
      const read = transport.request("session.attachment.read", {
        sessionID,
        input: { digest },
        moqAttachment: { deviceID: device.deviceID },
      })
      await declare(agent)
      const attachment = await eventually("draft-16 upgrade", () => moq, 5_000)
      await bounded("draft-16 upgrade accepted", attachment.opened)
      assert.equal(attachment.socket.protocol, subprotocol)
      assert.equal(
        attachment.url.pathname,
        `/api/remote/devices/${device.deviceID}/sessions/${sessionID}/attachments/${digest}`,
      )
      assert.deepEqual([...attachment.url.searchParams.keys()].sort(), ["connectionEpoch", "requestID", "transferID"])
      agent.send({
        case: "bulkPiece",
        value: create(BulkPieceSchema, { transferId: agentTransferID, index: 0, offset: 0n, data }),
      })
      agent.send({
        case: "bulkEnd",
        value: create(BulkEndSchema, {
          transferId: agentTransferID,
          byteCount: BigInt(data.length),
          outcome: { case: "success", value: {} },
        }),
      })
      const result = await bounded("settled attachment read", read)
      assert.equal(result.status, "ok")
      const asset = result.value
      assert.ok(record(asset) && typeof asset.release === "function")
      try {
        assert.equal(asset.mime, mime)
        assert.deepEqual(asset.data, data)
      } finally {
        asset.release()
      }
      await bounded("draft-16 reader EOF", attachment.retained)

      const before = await settledRelayState(origin, relayName)
      assert.deepEqual(before.arrival, { control: [], moq: [] })
      assert.equal(before.current.moq.length, 1)
      assert.equal(typeof before.current.moq[0], "string")
      const saved = before.current.control
      assert.deepEqual(
        saved.map((peer) => peer.role),
        ["agent", "client"],
      )
      for (const peer of saved) {
        assert.ok(peer.connectionID && peer.sourceEpoch && peer.generation && peer.carrier)
        assert.equal(peer.peerConnectionID, peer.connectionID)
      }
      const [savedAgent, savedBrowser] = saved
      assert.equal(savedAgent?.epoch, agent.connection.connectionEpoch)
      assert.equal(savedBrowser?.epoch, attachment.url.searchParams.get("connectionEpoch"))
      assert.equal(attachment.socket.readyState, WebSocket.OPEN)

      await bounded(
        "Workerd idle hibernation",
        mf.unsafeEvictDurableObject(scriptName, "DeviceRelay", {
          name: relayName,
          webSockets: "hibernate",
        }),
      )
      assert.equal(agent.socket.readyState, WebSocket.OPEN)
      assert.equal(attachment.socket.readyState, WebSocket.OPEN)

      const list = transport.request("session.list")
      const dispatch = await agent.next("dispatch")
      assert.equal(dispatch.operation.diagnosticName, "session.list")
      const request = agent.raw.find(
        (frame) => frame.body.case === "request" && frame.body.value.requestId === dispatch.requestID,
      )
      assert.equal(request?.connectionEpoch, savedAgent?.epoch)
      agent.result(
        dispatch,
        encodeStrict(
          session_list_ResultSchema,
          create(session_list_ResultSchema, {
            data: { data: { items: [] }, cursor: {} },
          }),
        ),
      )
      assert.equal((await bounded("session list on the original v5 sockets", list)).status, "ok")
      const close = await bounded("stale draft-16 socket fence", attachment.closed)
      assert.deepEqual({ code: close.code, reason: close.reason }, { code: 1012, reason: "EPOCH" })

      const after = await settledRelayState(origin, relayName)
      assert.notEqual(after.instance, before.instance)
      assert.deepEqual(after.arrival, before.current)
      assert.deepEqual(after.current.control.map(identity), saved.map(identity))
      assert.equal(agent.socket.readyState, WebSocket.OPEN)
      assert.equal(transport.status().kind, "open")
      assert.equal(sockets.length, 1)
      assert.equal(sockets[0]?.readyState, WebSocket.OPEN)

      const publicURL = new URL(attachment.url)
      publicURL.protocol = "http:"
      for (const upgrade of [false, true]) {
        const stale = await fetch(publicURL, {
          headers: upgrade ? { ...headers, upgrade: "websocket", "sec-websocket-protocol": subprotocol } : headers,
          signal: AbortSignal.timeout(5_000),
        })
        assert.equal(stale.status, 409, upgrade ? "stale MoQ upgrade" : "stale HTTP read")
        await stale.text()
      }
    } finally {
      moq?.close()
      transport.close()
      agent.stop()
    }
  } finally {
    await bounded("Miniflare disposal", mf.dispose())
  }
}, 40_000)

type Snapshot = {
  role: "agent" | "client"
  connectionID: string
  peerConnectionID: string
  epoch: string
  sourceEpoch: string
  generation: number
  carrier: boolean
}

function snapshot(peer: unknown): peer is Snapshot {
  return (
    record(peer) &&
    (peer.role === "agent" || peer.role === "client") &&
    typeof peer.connectionID === "string" &&
    typeof peer.peerConnectionID === "string" &&
    typeof peer.epoch === "string" &&
    typeof peer.sourceEpoch === "string" &&
    typeof peer.generation === "number" &&
    typeof peer.carrier === "boolean"
  )
}

function identity(peer: Snapshot) {
  return [peer.role, peer.connectionID, peer.peerConnectionID, peer.epoch, peer.sourceEpoch]
}

function socketState(value: unknown): value is { control: unknown[]; moq: unknown[] } {
  return record(value) && Array.isArray(value.control) && Array.isArray(value.moq)
}

async function settledRelayState(origin: string, name: string) {
  const url = new URL("/__test/wake-state", origin)
  url.searchParams.set("name", name)
  return eventually(
    "settled v5 snapshots",
    async () => {
      const response = await fetch(url, { signal: AbortSignal.timeout(5_000) })
      assert.equal(response.status, 200)
      const value: unknown = await response.json()
      assert.ok(
        record(value) && typeof value.instance === "string" && socketState(value.arrival) && socketState(value.current),
      )
      const { control, moq } = value.current
      if (control.length !== 2 || !control.every(snapshot)) return undefined
      return { instance: value.instance, arrival: value.arrival, current: { control, moq } }
    },
    5_000,
  )
}

async function bounded<T>(label: string, promise: Promise<T>): Promise<T> {
  const timeout = Promise.withResolvers<never>()
  const timer = setTimeout(() => timeout.reject(new Error(`${label} timed out`)), 5_000)
  try {
    return await Promise.race([promise, timeout.promise])
  } finally {
    clearTimeout(timer)
  }
}

async function declare(agent: MoqPeer) {
  const dispatch = await agent.next("dispatch")
  assert.equal(dispatch.operation.diagnosticName, "session.attachment.read")
  agent.send({
    case: "result",
    value: create(ResultSchema, {
      requestId: dispatch.requestID,
      operationId: dispatch.operation.operationId,
      settlement: dispatch.operation.settlement,
      outcome: {
        case: "assetMetadata",
        value: encodeAssetMetadata(
          session_attachment_read_ResultSchema,
          create(session_attachment_read_ResultSchema, {
            data: { mime: encodeLossless(mime), bytes: BigInt(data.length) },
          }),
        ),
      },
    }),
  })
  agent.send({
    case: "bulkStart",
    value: create(BulkStartSchema, {
      requestId: dispatch.requestID,
      transferId: agentTransferID,
      operationId: dispatch.operation.operationId,
      typeName: dispatch.operation.resultType,
      contentKind: ContentKind.ASSET,
      byteCount: BigInt(data.length),
      chunkCount: 1,
    }),
  })
}

function retainAttachmentSocket(href: string, headers: Record<string, string>) {
  const socket = connectSocket(href, { ...headers, "sec-websocket-protocol": subprotocol })
  const opened = Promise.withResolvers<void>()
  void opened.promise.catch(() => undefined)
  const closed = Promise.withResolvers<CloseEvent>()
  const retained = Promise.withResolvers<void>()
  const close = socket.close.bind(socket)
  socket.close = () => retained.resolve()
  socket.addEventListener("open", () => opened.resolve(), { once: true })
  socket.addEventListener("error", () => opened.reject(new Error("Draft-16 WebSocket upgrade failed")), { once: true })
  socket.addEventListener(
    "close",
    (event) => {
      opened.reject(new Error(`Draft-16 WebSocket closed before upgrade: ${event.code}`))
      closed.resolve(event)
    },
    { once: true },
  )
  return {
    url: new URL(href),
    socket,
    close,
    opened: opened.promise,
    closed: closed.promise,
    retained: retained.promise,
  }
}

type MiniflareModule = {
  Miniflare: new (options: unknown) => {
    ready: Promise<URL>
    getD1Database(name: string): Promise<WorkerEnv["DB"]>
    unsafeEvictDurableObject(
      script: string,
      className: string,
      options: { name: string; webSockets: "hibernate" },
    ): Promise<void>
    dispose(): Promise<void>
  }
  convertV4MiniflareOptions: (options: unknown) => unknown
}

function isMiniflare(value: unknown): value is MiniflareModule {
  return record(value) && typeof value.Miniflare === "function" && typeof value.convertV4MiniflareOptions === "function"
}

async function startWorker() {
  const require = createRequire(import.meta.url)
  const runtime: unknown = createRequire(require.resolve("wrangler/package.json"))("miniflare")
  assert.ok(isMiniflare(runtime))
  const { Miniflare, convertV4MiniflareOptions } = runtime
  assert.equal(
    typeof Miniflare.prototype.unsafeEvictDurableObject,
    "function",
    "Installed Miniflare must support WebSocket hibernation",
  )
  const root = resolve(import.meta.dirname, "../..")
  const config: unknown = Bun.JSONC.parse(await Bun.file(resolve(root, "wrangler.jsonc")).text())
  assert.ok(record(config) && typeof config.compatibility_date === "string")
  const build = await Bun.build({
    entrypoints: [resolve(import.meta.dirname, "moq-attachment-wake-worker.ts")],
    external: ["cloudflare:workers"],
    target: "browser",
  })
  assert.equal(build.outputs.length, 1)
  const mf = new Miniflare(
    convertV4MiniflareOptions({
      name: scriptName,
      host: "127.0.0.1",
      modules: true,
      script: await build.outputs[0].text(),
      compatibilityDate: config.compatibility_date,
      compatibilityFlags: config.compatibility_flags,
      d1Databases: { DB: "moq-wake-test" },
      durableObjects: {
        DEVICE_RELAY: { className: "DeviceRelay", useSQLite: true },
        PREVIEW_DIRECTORY: "PreviewDirectory",
      },
    }),
  )
  try {
    const db = await mf.getD1Database("DB")
    const dir = resolve(root, "migrations")
    for (const file of (await readdir(dir)).filter((name) => name.endsWith(".sql")).sort()) {
      const sql = await Bun.file(resolve(dir, file)).text()
      const statements = sql
        .replace(/^\s*--.*$/gm, "")
        .split(";")
        .map((stmt) => stmt.trim())
        .filter(Boolean)
      await db.batch(statements.map((stmt) => db.prepare(stmt)))
    }
    return mf
  } catch (error) {
    await mf.dispose()
    throw error
  }
}
