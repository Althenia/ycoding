import assert from "node:assert/strict"
import { createHash } from "node:crypto"
import { readdir, writeFile, rm } from "node:fs/promises"
import { BackendController } from "../../../../packages/desktop/src/backend-controller"
import { syntheticBundle, launch, peer } from "../../../../packages/desktop/test/synthetic-backend"
import { createRequire } from "node:module"
import { isAbsolute, resolve } from "node:path"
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
  decodeLossless,
  decodeStrict,
  encodeAssetMetadata,
  encodeLossless,
  session_attachment_read_RequestSchema,
  session_attachment_read_ResultSchema,
} from "../../../../apps/shared/src/protocol/v5"
import { createD1AuthStore } from "../../src/auth/d1-store"
import { createAuthService } from "../../src/auth/service"
import type { WorkerEnv } from "../../src/env"
import { MoqPeer } from "./moq-peer"
import { browserHeaders, connectSocket, enrollProbe, socketURL } from "./versioned-relay-peers"
import { eventually, record } from "./versioned-relay-worker"

const sessionID = "ses_draft16_attachment"
const bytes = Uint8Array.from({ length: 65_537 }, (_, i) => i % 251)
const digest = createHash("sha256").update(bytes).digest("hex")
const subprotocol = "qmux-01.moqt-16"

test("the Worker accepts one authenticated draft-16 upgrade and fences it after a forced reset", async () => {
  const worker = await startWorker()
  try {
    const { origin } = worker
    const owner = await worker.signIn("owner")
    const other = await worker.signIn("other")
    const device = await enrollProbe(origin, owner, "Draft-16 fixture")
    const profile: unknown = await (await fetch(`${origin}/api/me`, { headers: { cookie: owner } })).json()
    assert.ok(record(profile) && record(profile.user) && typeof profile.user.id === "string")
    const relayName = `v5:${profile.user.id}:${device.deviceID}`
    const agent = new MoqPeer(
      socketURL(origin, "v5"),
      { authorization: `Bearer ${device.accessToken}` },
      PeerRole.AGENT,
    )
    const transport = createRemoteTransport({
      url: socketURL(origin, "v5", device.deviceID),
      revision: () => device.deviceID,
      admit: () => true,
      createSocket: (url, protocol) => connectSocket(url, { ...browserHeaders(origin, owner), "sec-websocket-protocol": protocol }),
    })
    try {
      await agent.ready
      transport.connect()
      await eventually("Web Ready", () => transport.status().kind === "open" || undefined)
      const path = Promise.withResolvers<URL>()
      const read = transport.request("session.attachment.read", {
        sessionID,
        input: { digest },
        httpBulk: {
          deviceID: device.deviceID,
          fetch(input, init) {
            path.resolve(new URL(input, origin))
            return new Promise((_, reject) =>
              init?.signal?.addEventListener("abort", () => reject(init.signal!.reason), { once: true }),
            )
          },
        },
      })
      await declare(agent, "attachment")
      const url = await path.promise
      assert.equal(await upgradeStatus(url, origin, other), 403)
      assert.equal(await upgradeStatus(url, origin, owner, "qmux-02.moqt-16"), 400)
      const socket = connectSocket(url.href.replace(/^http:/, "ws:"), {
        ...browserHeaders(origin, owner),
        "sec-websocket-protocol": subprotocol,
      })
      try {
        const opened = Promise.withResolvers<void>()
        const closed = Promise.withResolvers<CloseEvent>()
        socket.addEventListener("open", () => opened.resolve(), { once: true })
        socket.addEventListener("error", () => opened.reject(new Error("Attachment WebSocket upgrade failed")), {
          once: true,
        })
        socket.addEventListener("close", (event) => closed.resolve(event), { once: true })
        await opened.promise
        assert.equal(socket.protocol, subprotocol)
        assert.equal(await upgradeStatus(url, origin, owner), 409)
        const duplicateBody = await fetch(url, { headers: browserHeaders(origin, owner) })
        assert.equal(duplicateBody.status, 409)
        await duplicateBody.text()
        await worker.reset(relayName)
        assert.equal(await upgradeStatus(url, origin, owner), 409)
        assert.notEqual((await closed.promise).code, 1000)
        assert.notEqual((await read).status, "ok")
      } finally {
        socket.close()
      }
    } finally {
      transport.close()
      agent.stop()
    }
  } finally {
    await worker.close()
  }
}, 30_000)

test("draft-16 attachment completes once after a forced relay reset and never replays a write", async () => {
  const executable = Bun.env.YCODING_MOQ_ATTACHMENT_PEER
  assert.ok(executable && isAbsolute(executable), "Set YCODING_MOQ_ATTACHMENT_PEER to the standalone Rust probe")
  const probes: ReturnType<typeof startNativeRead>[] = []
  const agents: MoqPeer[] = []
  const worker = await startWorker()
  try {
    const { origin } = worker
    const owner = await worker.signIn("owner")
    const other = await worker.signIn("other")
    const device = await enrollProbe(origin, owner, "Draft-16 fixture")
    const profile: unknown = await (await fetch(`${origin}/api/me`, { headers: { cookie: owner } })).json()
    assert.ok(record(profile) && record(profile.user) && typeof profile.user.id === "string")
    const relayName = `v5:${profile.user.id}:${device.deviceID}`
    const startAgent = () => {
      const agent = new MoqPeer(
        socketURL(origin, "v5"),
        { authorization: `Bearer ${device.accessToken}` },
        PeerRole.AGENT,
      )
      agents.push(agent)
      return agent
    }
    const sockets: WebSocket[] = []
    const transport = createRemoteTransport({
      url: socketURL(origin, "v5", device.deviceID),
      revision: () => device.deviceID,
      admit: () => true,
      createSocket(url, protocol) {
        const socket = connectSocket(url, { ...browserHeaders(origin, owner), "sec-websocket-protocol": protocol })
        sockets.push(socket)
        return socket
      },
    })
    try {
      let agent = startAgent()
      await agent.ready
      transport.connect()
      await eventually("first Web Ready", () => transport.status().kind === "open" || undefined)

      const read = (mode: "interrupted" | "complete") =>
        transport.request("session.attachment.read", {
          sessionID,
          input: { digest },
          httpBulk: {
            deviceID: device.deviceID,
            async fetch(path) {
              const url = new URL(path, origin)
              assert.equal(
                url.pathname,
                `/api/remote/devices/${device.deviceID}/sessions/${sessionID}/attachments/${digest}`,
              )
              assert.deepEqual([...url.searchParams.keys()].sort(), ["connectionEpoch", "requestID", "transferID"])
              if (mode === "interrupted") {
                assert.equal(await upgradeStatus(url, origin, other), 403)
                assert.equal(await upgradeStatus(url, origin, owner, "qmux-02.moqt-16"), 400)
                const wrongDigest = new URL(url)
                wrongDigest.pathname = wrongDigest.pathname.replace(digest, "0".repeat(64))
                assert.equal(await upgradeStatus(wrongDigest, origin, owner), 400)
              }
              const probe = startNativeRead(executable, url, owner, mode)
              probes.push(probe)
              await probe.connected
              return new Response(probe.body, {
                headers: {
                  "content-length": String(bytes.length),
                  "content-type": "image/png",
                  "x-ycoding-connection-epoch": url.searchParams.get("connectionEpoch")!,
                  "x-ycoding-transfer-id": url.searchParams.get("transferID")!,
                },
              })
            },
          },
        })

      const interrupted = read("interrupted")
      await declare(agent, "first")
      const first = await eventually("first native subscriber", () => probes[0])
      await first.connected
      piece(agent, "first", 0)
      await first.firstPiece
      const write = transport.request("session.interrupt", { sessionID })
      const unsettled = await agent.next("dispatch")
      assert.equal(unsettled.operation.diagnosticName, "session.interrupt")

      await worker.reset(relayName)
      assert.equal(await upgradeStatus(first.url, origin, owner), 409, "Forced reset reopened the old admission")
      assert.equal((await interrupted).status, "unknown")
      assert.equal((await write).status, "unknown")
      await first.checked

      await agent.closed
      agent = startAgent()
      await agent.ready
      await eventually(
        "fresh Web Ready",
        () => (sockets.length === 2 && transport.status().kind === "open") || undefined,
      )
      const retried = read("complete")
      await declare(agent, "fresh")
      const fresh = await eventually("replacement native subscriber", () => probes[1])
      assert.notEqual(fresh.url.searchParams.get("connectionEpoch"), first.url.searchParams.get("connectionEpoch"))
      assert.notEqual(fresh.url.searchParams.get("transferID"), first.url.searchParams.get("transferID"))
      assert.equal(await upgradeStatus(first.url, origin, owner), 409, "Reconnect reopened the old admission")
      await fresh.connected
      piece(agent, "fresh", 0)
      piece(agent, "fresh", 1)
      agent.send({
        case: "bulkEnd",
        value: create(BulkEndSchema, {
          transferId: "fresh",
          byteCount: BigInt(bytes.length),
          outcome: { case: "success", value: {} },
        }),
      })
      await fresh.checked
      const outcome = await retried
      assert.equal(outcome.status, "ok", outcome.status === "ok" ? undefined : JSON.stringify(outcome))
      const asset = outcome.value
      assert.ok(record(asset) && typeof asset.release === "function")
      try {
        assert.equal(asset.mime, "image/png")
        assert.deepEqual(asset.data, bytes)
      } finally {
        asset.release()
      }
      assert.equal(agent.raw.filter((frame) => frame.body.case === "request").length, 1)
      assert.equal(probes.length, 2)
    } finally {
      transport.close()
      for (const agent of agents) agent.stop()
      for (const probe of probes) probe.stop()
      await Promise.allSettled(probes.map(({ checked }) => checked))
    }
  } finally {
    await worker.close()
  }
}, 120_000)

test.each(["terminal", "interactive TUI", "desktop"] as const)(
  "Bun %s reads an attachment after an interrupted MoQ transfer",
  async (client) => {
    const resources = await syntheticBundle()
    const worker = await startWorker()
    using backend = peer([], () => 101)
    const profile = resolve(resources, "relay.json")
    const controller = new BackendController(resources, {
      launch,
      env: { ...process.env, YCODING_REMOTE_ATTACHMENT_PROFILE: profile },
    })
    try {
      const cookie = await worker.signIn("owner")
      const device = await enrollProbe(worker.origin, cookie, "Bun client")
      const me = await (await fetch(new URL("/api/me", worker.origin), { headers: { cookie } })).json()
      assert(record(me) && record(me.user) && typeof me.user.id === "string")
      const bindings = new URL("/__test/attachment-bindings", worker.origin)
      bindings.searchParams.set("name", `v5:${me.user.id}:${device.deviceID}`)
      await writeFile(
        profile,
        JSON.stringify({
          origin: worker.origin,
          deviceID: device.deviceID,
          sessionToken: cookie.slice("yc_session=".length),
          backendURL: backend.url.href,
        }),
        { mode: 0o600 },
      )
      const openAgent = () =>
        new MoqPeer(socketURL(worker.origin, "v5"), { authorization: `Bearer ${device.accessToken}` }, PeerRole.AGENT)
      let agent = openAgent()
      try {
        await agent.ready
        if (client === "desktop") await controller.connect({ mode: "shared", server: backend.url.href })
        const read = async () => {
          if (client === "desktop") {
            return controller.sessionAttachment({ sessionID, digest })
          }
          const tui = resolve(import.meta.dirname, "../../../../packages/tui")
          const args =
            client === "interactive TUI"
              ? ["--no-install", "test", "./test-integration/remote-attachment.test.ts"]
              : [resolve(tui, "../cli/src/tui.ts"), "remote", "attachment", "--profile", profile, sessionID, digest]
          const child = Bun.spawn([process.execPath, ...args], {
            cwd: tui,
            env: {
              ...process.env,
              XDG_DATA_HOME: resources,
              YCODING_MOQ_TEST_PROFILE: profile,
              YCODING_MOQ_TEST_SESSION: sessionID,
              YCODING_MOQ_TEST_DIGEST: digest,
            },
            stdout: "pipe",
            stderr: "pipe",
          })
          try {
            const [code, stdout, stderr] = await Promise.all([
              child.exited,
              new Response(child.stdout).text(),
              new Response(child.stderr).text(),
            ])
            assert.equal(code, 0, stderr)
            return client === "interactive TUI" ? undefined : JSON.parse(stdout)
          } finally {
            child.kill()
          }
        }
        async function waitForBinding(consumedPiece = false) {
          await eventually("one accepted MoQ upgrade", async () => {
            const response = await fetch(bindings, { method: "POST" })
            const state = await response.json()
            return (record(state) && state.bindings === 1 && state.consumedPiece === consumedPiece) || undefined
          })
        }
        await Promise.all([
          assert.rejects(read(), /Remote attachment read did not complete|The attachment could not be read/),
          (async () => {
            await agent.wait(() => agent.queue.some((item) => item.decision.type === "dispatch"), 30_000)
            await declare(agent, "interrupted")
            await waitForBinding()
            piece(agent, "interrupted", 0)
            await waitForBinding(true)
            await worker.reset(bindings.searchParams.get("name")!)
            await agent.closed
          })(),
        ])
        agent.stop()
        agent = openAgent()
        await agent.ready
        const [file] = await Promise.all([
          read(),
          (async () => {
            await agent.wait(() => agent.queue.some((item) => item.decision.type === "dispatch"), 30_000)
            await declare(agent, "bun-read")
            await waitForBinding()
            piece(agent, "bun-read", 0)
            piece(agent, "bun-read", 1)
            agent.send({
              case: "bulkEnd",
              value: create(BulkEndSchema, {
                transferId: "bun-read",
                byteCount: BigInt(bytes.length),
                outcome: { case: "success", value: {} },
              }),
            })
          })(),
        ])
        if (client !== "interactive TUI") {
          assert.equal(file.mime, "image/png")
          assert.equal(file.bytes, bytes.length)
          assert.equal(file.data, Buffer.from(bytes).toString("base64"))
        }
        assert.equal(agent.raw.filter((frame) => frame.body.case === "request").length, 1)
        if (client === "terminal") {
          const corrupted = bytes.slice()
          corrupted[0] = 255
          await Promise.all([
            assert.rejects(read(), /Remote attachment digest mismatch/),
            (async () => {
              await declare(agent, "corrupted")
              piece(agent, "corrupted", 0, corrupted)
              piece(agent, "corrupted", 1, corrupted)
              agent.send({
                case: "bulkEnd",
                value: create(BulkEndSchema, {
                  transferId: "corrupted",
                  byteCount: BigInt(bytes.length),
                  outcome: { case: "success", value: {} },
                }),
              })
            })(),
          ])
        }
      } finally {
        agent.stop()
      }
    } finally {
      await controller.disconnect()
      await worker.close()
      await rm(resources, { recursive: true, force: true })
    }
  },
  90_000,
)

type MiniflareModule = {
  Miniflare: new (options: unknown) => {
    ready: Promise<URL>
    getD1Database(name: string): Promise<WorkerEnv["DB"]>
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
  const root = resolve(import.meta.dirname, "../..")
  const config: unknown = Bun.JSONC.parse(await Bun.file(resolve(root, "wrangler.jsonc")).text())
  assert.ok(record(config) && typeof config.compatibility_date === "string")
  const build = await Bun.build({
    entrypoints: [resolve(import.meta.dirname, "moq-attachment-worker.ts")],
    external: ["cloudflare:workers"],
    target: "browser",
  })
  assert.equal(build.outputs.length, 1)
  const name = "ycoding-draft16-attachment-test"
  const mf = new runtime.Miniflare(
    runtime.convertV4MiniflareOptions({
      name,
      host: "127.0.0.1",
      modules: true,
      script: await build.outputs[0].text(),
      compatibilityDate: config.compatibility_date,
      compatibilityFlags: config.compatibility_flags,
      d1Databases: { DB: "moq-test" },
      durableObjects: {
        DEVICE_RELAY: { className: "DeviceRelay", useSQLite: true },
        PREVIEW_DIRECTORY: "PreviewDirectory",
      },
    }),
  )
  try {
    const [url, db] = await Promise.all([mf.ready, mf.getD1Database("DB")])
    const dir = resolve(root, "migrations")
    for (const migration of (await readdir(dir)).filter((name) => name.endsWith(".sql")).sort()) {
      const sql = await Bun.file(resolve(dir, migration)).text()
      const statements = sql
        .replace(/^\s*--.*$/gm, "")
        .split(";")
        .map((stmt) => stmt.trim())
        .filter(Boolean)
      await db.batch(statements.map((stmt) => db.prepare(stmt)))
    }
    const auth = createAuthService(createD1AuthStore(db))
    const origin = url.origin
    return {
      origin,
      signIn: async (subject: string) => `yc_session=${(await auth.signIn({ provider: "google", subject })).token}`,
      async reset(actor: string) {
        const url = new URL("/__test/reset-relay", origin)
        url.searchParams.set("name", actor)
        const response = await fetch(url, { method: "POST", signal: AbortSignal.timeout(5_000) })
        assert.equal(response.status, 500)
        await response.text()
      },
      close: () => mf.dispose(),
    }
  } catch (error) {
    await mf.dispose()
    throw error
  }
}

async function upgradeStatus(url: URL, origin: string, cookie: string, protocol = subprotocol) {
  const response = await fetch(url, {
    headers: { ...browserHeaders(origin, cookie), upgrade: "websocket", "sec-websocket-protocol": protocol },
    signal: AbortSignal.timeout(5_000),
  })
  await response.text()
  return response.status
}

async function declare(agent: MoqPeer, transferId: string) {
  const dispatch = await agent.next("dispatch")
  const { requestID, operation, request } = dispatch
  assert.equal(operation.diagnosticName, "session.attachment.read")
  assert.deepEqual(request.scope?.target, { case: "session", value: sessionID })
  const params = decodeStrict(session_attachment_read_RequestSchema, request.payload).params!
  assert.equal(decodeLossless(params.sessionID!), sessionID)
  assert.equal(decodeLossless(params.digest!), digest)
  agent.send({
    case: "result",
    value: create(ResultSchema, {
      requestId: requestID,
      operationId: operation.operationId,
      settlement: operation.settlement,
      outcome: {
        case: "assetMetadata",
        value: encodeAssetMetadata(
          session_attachment_read_ResultSchema,
          create(session_attachment_read_ResultSchema, {
            data: { mime: encodeLossless("image/png"), bytes: BigInt(bytes.length) },
          }),
        ),
      },
    }),
  })
  agent.send({
    case: "bulkStart",
    value: create(BulkStartSchema, {
      requestId: requestID,
      transferId,
      operationId: operation.operationId,
      typeName: operation.resultType,
      contentKind: ContentKind.ASSET,
      byteCount: BigInt(bytes.length),
      chunkCount: 2,
    }),
  })
}

function piece(agent: MoqPeer, transferId: string, index: number, content = bytes) {
  const offset = index * 65_536
  agent.send({
    case: "bulkPiece",
    value: create(BulkPieceSchema, {
      transferId,
      index,
      offset: BigInt(offset),
      data: content.subarray(offset, offset + 65_536),
    }),
  })
}

function startNativeRead(executable: string, url: URL, cookie: string, mode: "interrupted" | "complete") {
  const child = Bun.spawn([executable, "--exact", "worker_attachment_draft16", "--nocapture"], {
    env: {
      MOQ_ATTACHMENT_URL: url.href,
      MOQ_ATTACHMENT_COOKIE: cookie,
      MOQ_ATTACHMENT_ORIGIN: url.origin,
      MOQ_ATTACHMENT_MODE: mode,
    },
    stdout: "pipe",
    stderr: "pipe",
    stdin: "ignore",
  })
  const connected = Promise.withResolvers<void>()
  const first = Promise.withResolvers<void>()
  let expectedBytes = 0
  let active = true
  let controller!: ReadableStreamDefaultController<Uint8Array>
  const body = new ReadableStream<Uint8Array>({
    start(value) {
      controller = value
    },
    cancel() {
      active = false
    },
  })
  const stderr = new Response(child.stderr).text()
  const checked = (async () => {
    const stdout = child.stdout.pipeThrough(new TextDecoderStream()).getReader()
    let pending = ""
    for (;;) {
      const next = await stdout.read()
      if (next.done) break
      pending += next.value
      let newline: number
      while ((newline = pending.indexOf("\n")) !== -1) {
        const line = pending.slice(0, newline).trim()
        pending = pending.slice(newline + 1)
        if (line === "MOQ_ATTACHMENT_CONNECTED") connected.resolve()
        if (line.startsWith("MOQ_ATTACHMENT_OBJECT ")) {
          const hex = line.slice("MOQ_ATTACHMENT_OBJECT ".length)
          assert.match(hex, /^(?:[0-9a-f]{2})+$/)
          const payload = new Uint8Array(Buffer.from(hex, "hex"))
          expectedBytes += payload.length
          if (active) controller.enqueue(payload)
        }
        if (line === "MOQ_ATTACHMENT_FIRST_PIECE 65536") first.resolve()
      }
    }
    assert.equal(await child.exited, 0, await stderr)
    assert.equal(expectedBytes, mode === "complete" ? bytes.length : 65_536)
    if (active) {
      if (mode === "complete") controller.close()
      else controller.error(new Error("Draft-16 attachment was interrupted"))
    }
  })().catch((error: unknown) => {
    connected.reject(error)
    first.reject(error)
    if (active) controller.error(error)
    throw error
  })
  void connected.promise.catch(() => undefined)
  void first.promise.catch(() => undefined)
  void checked.catch(() => undefined)
  return { url, body, connected: connected.promise, firstPiece: first.promise, checked, stop: () => child.kill() }
}
