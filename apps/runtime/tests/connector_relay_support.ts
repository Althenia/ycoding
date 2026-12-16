import type { Subprocess, WebSocketOptions } from "bun"
import { rm } from "node:fs/promises"
import path from "node:path"
import {
  create,
  encodeStrict,
  decodeStrict,
  encodeLossless,
  decodeLossless,
  ScopeSchema,
  PeerRole,
  EmptySchema,
  event_subscribe_RequestSchema,
  event_subscribe_ResultSchema,
  event_unsubscribe_RequestSchema,
  session_todo_list_RequestSchema,
  session_todo_list_ResultSchema,
  session_snapshot_RequestSchema,
  session_snapshot_ResultSchema,
  session_log_RequestSchema,
  session_log_ResultSchema,
  SessionLogItemSchema,
  session_capturedChanges_list_RequestSchema,
  session_capturedChanges_list_ResultSchema,
  session_message_RequestSchema,
  session_message_ResultSchema,
  PublicEventSchema,
  Connector_ErrorSchema,
  Connector_Error_code,
  FrameSchema,
  toBinary,
  clearField,
} from "../../../apps/shared/src/protocol/v5"
import type { Frame } from "../../../apps/shared/src/protocol/v5"
import { MOQ_SUBPROTOCOL, MoqCarrier } from "../../../apps/shared/src/protocol/v5/moq"
import { MoqPeer } from "../../../infra/cloudflare/test/integration/moq-peer"
import {
  decodeRemoteResult,
  deviceSignaturePayload,
  httpBulkQuery,
  readHttpBulk,
  RelayLimits,
  WireLimit,
  remotePayloadCodecs,
} from "../../../apps/shared/src/remote/index"
import { prepareRemoteRequest, readWireMessage } from "../../../apps/shared/src/remote/wire"
import { sha256Hex, randomToken, base64UrlEncode } from "../../../infra/cloudflare/src/auth/crypto"
import { generateVapidKeys } from "../../../infra/cloudflare/script/vapid-keys"
import { deriveWebPushKeys } from "../../../infra/cloudflare/src/push/crypto"
import { createLocalWorker, migrateLocal, queryLocal, startLocalWorker, type LocalWorker } from "../../../infra/cloudflare/test/support/local-worker"

const root = path.resolve(import.meta.dir, "../../..")
const scratch = process.argv[2]!
const peers: MoqPeer[] = []
const NativeSocket = WebSocket as typeof WebSocket & { new (url: string, options: WebSocketOptions): WebSocket }
let worker: Subprocess | undefined
let local: LocalWorker | undefined
const standin = Bun.serve({ port: 0, hostname: "127.0.0.1", fetch: () => Response.json({ keys: [] }) })
const reservation = Bun.serve({ port: 0, hostname: "127.0.0.1", fetch: () => new Response("reserved") })
const receiver = await crypto.subtle.generateKey({ name: "ECDH", namedCurve: "P-256" }, true, ["deriveBits"])
const pushAuth = crypto.getRandomValues(new Uint8Array(16))
const pushReceiver = new Uint8Array(await crypto.subtle.exportKey("raw", receiver.publicKey))
const pushes: { category: string; sessionID: string }[] = []
const offlinePushes: string[] = []
const pushStub = Bun.serve({
  port: 0,
  hostname: "127.0.0.1",
  fetch: async (request) => {
    if (new URL(request.url).pathname !== "/push") return new Response(null, { status: 204 })
    expect(request.headers.get("content-encoding") === "aes128gcm", "Push is not encrypted")
    const body = new Uint8Array(await request.arrayBuffer())
    expect(body.length > 86, "Encrypted push record is incomplete")
    const sender = body.slice(21, 86)
    const publicSender = await crypto.subtle.importKey("raw", sender, { name: "ECDH", namedCurve: "P-256" }, false, [])
    const shared = new Uint8Array(
      await crypto.subtle.deriveBits({ name: "ECDH", public: publicSender }, receiver.privateKey, 256),
    )
    const { cek, nonce } = await deriveWebPushKeys(shared, pushAuth, pushReceiver, sender, body.slice(0, 16))
    const key = await crypto.subtle.importKey("raw", cek, "AES-GCM", false, ["decrypt"])
    const clear = new Uint8Array(await crypto.subtle.decrypt({ name: "AES-GCM", iv: nonce }, key, body.slice(86)))
    expect(clear.at(-1) === 2, "Push record is not final")
    const payload: unknown = JSON.parse(new TextDecoder().decode(clear.slice(0, -1)))
    expect(
      typeof payload === "object" && payload !== null && "category" in payload && typeof payload.category === "string",
      "Push payload has no category",
    )
    if (payload.category === "machine-offline") {
      expect(
        "deviceID" in payload &&
          typeof payload.deviceID === "string" &&
          "offlineAt" in payload &&
          typeof payload.offlineAt === "number",
        "Machine offline push is incomplete",
      )
      offlinePushes.push(payload.deviceID)
      return new Response(null, { status: 201 })
    }
    expect("sessionID" in payload && typeof payload.sessionID === "string", "Push payload is not a Session notification")
    pushes.push({ category: payload.category, sessionID: payload.sessionID })
    return new Response(null, { status: 201 })
  },
})
const vapid = await generateVapidKeys()
async function untilPush(category: string) {
  const deadline = Date.now() + 30_000
  while (!pushes.some((push) => push.category === category && push.sessionID === "ses_real_connector")) {
    if (Date.now() > deadline) throw new Error(`Missing decrypted ${category} push`)
    await Bun.sleep(25)
  }
}
const origin = `http://127.0.0.1:${reservation.port}`
reservation.stop(true)
const cookie = randomToken(32)
const input = (async function* () {
  let pending = ""
  for await (const bytes of Bun.stdin.stream()) {
    pending += new TextDecoder().decode(bytes)
    while (pending.includes("\n")) {
      const end = pending.indexOf("\n")
      yield JSON.parse(pending.slice(0, end))
      pending = pending.slice(end + 1)
    }
  }
})()
const deadline = setTimeout(() => {
  worker?.kill()
  throw new Error("Rust connector real-relay deadline exceeded")
}, 300_000)

function expect(value: unknown, message: string): asserts value {
  if (!value) throw new Error(message)
}
async function command<T = { deviceID: string; sourceEpoch: string; artifactRanges: boolean }>() {
  const next = await input.next()
  if (next.done) throw new Error("Rust connector owner closed stdin")
  return next.value as T
}
const session = create(ScopeSchema, { target: { case: "session", value: "ses_real_connector" } })
function peerRequest(peer: MoqPeer, operation: string, scope: typeof session, payload: Uint8Array) {
  const codec = remotePayloadCodecs.get(operation)
  if (!codec) throw new Error(`Unknown operation ${operation}`)
  const admitted = peer.connection.request(codec.operation.operationId, scope, payload, payload.byteLength + 512, performance.now())
  if (!admitted.requestID) throw new Error(`Request rejected: ${operation}`)
  peer.queue.push(...admitted.decisions.map((decision) => ({ decision })))
  peer.flush()
  return admitted.requestID
}
async function checkEvidenceFolder(peer: MoqPeer) {
  const sessionID = "ses_real_connector"
  const artifactID = `task:${sessionID}:run4`
  const send = async (operation: string, input: Record<string, unknown>, owner = sessionID) => {
    const request = prepareRemoteRequest(operation, { sessionID: owner, input })
    const id = peerRequest(peer, operation, request.scope, request.payload)
    const reply = await peerSettled(peer, id)
    if (owner !== sessionID) {
      expect(reply.status === "rejected", "An unrelated Session must not read the artifact")
      return
    }
    expect(reply.status === "success" && reply.payload, `${operation} did not return evidence`)
    const bulk = peer.queue.findIndex(({ decision }) => decision.type === "bulkComplete" && decision.start.requestId === id)
    if (bulk >= 0) {
      const transfer = peer.queue.splice(bulk, 1)[0]!.decision
      if (transfer.type === "bulkComplete") peer.connection.releaseBulk(transfer.transferID)
    }
    const result = readWireMessage(request.codec.result.schema, decodeRemoteResult(operation, reply.payload))
    expect(typeof result === "object" && result !== null, "Missing artifact response")
    return result
  }
  const resolved = await send("session.artifact.resolve", { path: `~/.ycoding/data/tasks/${sessionID}/evidence-run4/` })
  expect(resolved && "artifactID" in resolved && resolved.artifactID === artifactID, "Resolved a different evidence run")
  const names = new Set<string>()
  let cursor: string | undefined
  for (let page = 0; page < 4; page++) {
    const result = await send("session.artifact.list", { artifactID, limit: 100, ...(cursor && { cursor }) })
    expect(result && "items" in result && Array.isArray(result.items) && result.items.length === (page === 3 ? 12 : 100), "Wrong evidence page size")
    for (const item of result.items) {
      expect(typeof item.name === "string" && !names.has(item.name), "Duplicate artifact entry")
      names.add(item.name)
    }
    cursor = "nextCursor" in result && typeof result.nextCursor === "string" ? result.nextCursor : undefined
    expect(Boolean(cursor) === (page < 3), "Incorrect evidence cursor")
  }
  for (const [suffix, count] of [["mp4", 28], ["zip", 28], ["png", 256]] as const)
    for (let i = 0; i < count; i++) expect(names.has(`${String(i).padStart(3, "0")}.${suffix}`), "Missing evidence item")
  const read = { artifactID, path: "255.png", offset: 0, length: 64 }
  const file = await send("session.artifact.read", read)
  expect(file && "data" in file && file.data instanceof Uint8Array && new TextDecoder().decode(file.data) === read.path, "Incorrect original bytes")
  await send("session.artifact.read", read, "ses_real_other")
  if (!process.env.YCODING_TEST_EVIDENCE_CLIP) return
  const allowed = "http://127.0.0.1:4877"
  const path = `/evidence-${crypto.randomUUID()}`
  const endpoint = Bun.serve({
    hostname: "127.0.0.1", port: 0, maxRequestBodySize: 16384,
    async fetch(request) {
      const url = new URL(request.url)
      if (request.headers.get("origin") !== allowed || request.method !== "POST" || url.pathname !== path) return new Response(null, { status: 403 })
      const operation = url.searchParams.get("operation")
      if (!operation || !["session.artifact.resolve", "session.artifact.list", "session.artifact.read"].includes(operation)) return new Response(null, { status: 400 })
      const input = await request.json() as Record<string, unknown>
      if (operation === "session.artifact.resolve" ? input.path !== `~/.ycoding/data/tasks/${sessionID}/evidence-run4/` && input.path !== `~/.ycoding/data/tasks/${sessionID}/evidence-run4` : input.artifactID !== artifactID) return new Response(null, {status: 403})
      const value = await send(operation, input)
      const headers = {"Access-Control-Allow-Origin": allowed, "Cache-Control": "no-store"}
      if (value && "data" in value && value.data instanceof Uint8Array) {
        const metadata = JSON.stringify({ ...value, data: undefined })
        return new Response(value.data.slice(), { headers: { ...headers, "X-Evidence": metadata, "Access-Control-Expose-Headers": "X-Evidence" } })
      }
      return Response.json(value, { headers })
    },
  })
  const probe = Bun.spawn(["bun", "test", "--cwd", "apps/web", "./verify/transcript-interactions.integration.test.ts", "-t", "runtime evidence through the real connector"], {
    env: { ...process.env, YCODING_TEST_EVIDENCE_ENDPOINT: `http://127.0.0.1:${endpoint.port}${path}` }, stdout: "inherit", stderr: "inherit",
  })
  const status = await probe.exited
  endpoint.stop(true)
  expect(status === 0, "Chrome runtime evidence check failed")
}
async function roundTrip(peer: MoqPeer) {
  const socket = peer.socket as WebSocket & { ping(data: string): void }
  const started = performance.now()
  const controller = new AbortController()
  const timeout = setTimeout(() => controller.abort(), 5000)
  return new Promise<number>((resolve, reject) => {
    controller.signal.addEventListener("abort", () => reject(new Error("Relay WebSocket ping timed out")), { once: true })
    socket.addEventListener("pong", () => resolve(performance.now() - started), { once: true, signal: controller.signal })
    socket.ping("rtt")
  }).finally(() => clearTimeout(timeout))
}
async function peerSettled(peer: MoqPeer, requestID: string, timeout?: number) {
  await peer.wait(
    () => peer.queue.some(({ decision }) => decision.type === "settled" && decision.requestID === requestID),
    timeout,
  )
  const index = peer.queue.findIndex(({ decision }) => decision.type === "settled" && decision.requestID === requestID)
  const decision = peer.queue.splice(index, 1)[0]!.decision
  if (decision.type !== "settled") throw new Error("Expected settlement")
  return decision
}
async function subscribe(client: MoqPeer, sourceEpoch: string, scope = session) {
  const id = peerRequest(client,
    "event.subscribe",
    scope,
    encodeStrict(event_subscribe_RequestSchema, create(event_subscribe_RequestSchema, { scope })),
  )
  const settled = await peerSettled(client, id)
  if (settled.status === "unknown") console.error("Subscriber closed", await client.closed)
  expect(
    settled.status === "success",
    `Rust backend rejected subscription: ${settled.status}${settled.payload?.typeName === Connector_ErrorSchema.typeName ? ` code=${decodeStrict(Connector_ErrorSchema, settled.payload.payload).code}` : ""}`,
  )
  const answer = decodeStrict(event_subscribe_ResultSchema, settled.payload!.payload)
  const accepted = decodeLossless(answer.subscriptionId!)
  expect(
    client.connection.acceptSubscription(id, accepted, scope, performance.now(), "receive", sourceEpoch).length === 0,
    "Client rejected backend identity",
  )
  return accepted
}
async function events(client: MoqPeer, count: number, sourceEpoch: string, subscriptionID: string) {
  const values = []
  while (values.length < count) {
    const entry = await client.next("events")
    expect(
      entry.batch.subscriptionId === subscriptionID && entry.batch.sourceEpoch === sourceEpoch,
      "Event identity or canonical epoch changed",
    )
    values.push(...entry.batch.events.map((event) => decodeStrict(PublicEventSchema, event.event!.payload)))
    client.consumeEvents(entry)
  }
  expect(values.length === count, "Unexpected extra events")
  return values
}
async function release(client: MoqPeer, subscriptionID: string) {
  const id = peerRequest(client,
    "event.unsubscribe",
    session,
    encodeStrict(
      event_unsubscribe_RequestSchema,
      create(event_unsubscribe_RequestSchema, { subscriptionId: subscriptionID }),
    ),
  )
  expect((await peerSettled(client, id)).status === "success", "Relay release failed")
  client.connection.releaseSubscription(subscriptionID, performance.now())
}
async function relayBoundaryMatrix() {
  const json = async (route: string, body?: unknown, browser = false) => {
    const response = await fetch(`${origin}${route}`, {
      method: "POST",
      headers: { "content-type": "application/json", ...(browser ? { cookie: `yc_session=${cookie}`, origin } : {}) },
      body: body === undefined ? undefined : JSON.stringify(body),
    })
    expect(response.ok, `Boundary fixture setup failed: ${route} ${response.status}`)
    return response.json()
  }
  const key = await crypto.subtle.generateKey({ name: "ECDSA", namedCurve: "P-256" }, true, ["sign", "verify"])
  const publicKey = await crypto.subtle.exportKey("jwk", key.publicKey)
  const enrollment = (await json("/api/devices/enrollments", undefined, true)) as { enrollmentID: string; code: string }
  const device = (await json("/api/devices/enroll", {
    enrollmentID: enrollment.enrollmentID,
    code: enrollment.code,
    publicKey: { kty: "EC", crv: "P-256", x: publicKey.x, y: publicKey.y },
    name: "Wire boundary fixture",
  })) as {
    deviceID: string
  }
  const challenge = (await json("/api/devices/challenge", { deviceID: device.deviceID })) as {
    challengeID: string
    nonce: string
  }
  const signature = base64UrlEncode(
    new Uint8Array(
      await crypto.subtle.sign(
        { name: "ECDSA", hash: "SHA-256" },
        key.privateKey,
        new TextEncoder().encode(deviceSignaturePayload(challenge.challengeID, challenge.nonce)),
      ),
    ),
  )
  const credential = (await json("/api/devices/token", {
    deviceID: device.deviceID,
    challengeID: challenge.challengeID,
    signature,
  })) as { accessToken: string }
  const vectors = (await Bun.file(path.join(root, "protocol/ycoding/v5/testdata/manifest.tsv")).text())
    .trim()
    .split("\n")
    .map((line) => line.split("\t"))
    .filter((row) => row[1] === "ycoding.v5.Frame" && row[2] === "valid")
  const fixtures = vectors.map((row) => ({
    name: row[0]!,
    frame: decodeStrict(FrameSchema, Buffer.from(row[4]!, "hex")),
  }))
  for (const role of [PeerRole.REMOTE_CLIENT, PeerRole.AGENT] as const) {
    const url = `${origin.replace("http", "ws")}/moq/v5/${role === PeerRole.AGENT ? "agent" : `client?device=${device.deviceID}`}`
    const headers: Record<string, string> =
      role === PeerRole.AGENT
        ? { authorization: `Bearer ${credential.accessToken}` }
        : { cookie: `yc_session=${cookie}`, origin }
    const invalidHello: { name: string; change: (frame: Frame) => Frame }[] = [
      ...[4, 6].map((revision) => ({
        name: `revision-${revision}`,
        change(frame: Frame) {
          frame.revision = revision
          if (frame.body.case === "hello") frame.body.value.revision = revision
          return frame
        },
      })),
      {
        name: "role",
        change(frame) {
          if (frame.body.case === "hello") frame.body.value.role = PeerRole.LOCAL_CLIENT
          return frame
        },
      },
      {
        name: "fabricated-epoch",
        change(frame) {
          frame.connectionEpoch = "fabricated"
          return frame
        },
      },
      {
        name: "pre-ready-request",
        change() {
          return fixtures.find((entry) => entry.name === "request")!.frame
        },
      },
    ]
    for (const item of invalidHello) {
      const peer = new MoqPeer(url, headers, role, undefined, item.change)
      try {
        const closed = await peer.closed
        expect(closed.code === 1008, `${role} ${item.name}: ${JSON.stringify(closed)}`)
        if (item.name.startsWith("revision-"))
          expect(closed.reason === `Contract version mismatch: local v5, peer v${item.name.slice(-1)}`, JSON.stringify(closed))
        expect(
          !peer.raw.some((frame) => frame.body.case === "ready" || frame.body.case === "result"),
          `${role} ${item.name} delivered application state`,
        )
      } finally {
        peer.stop()
      }
    }
    const skew = new MoqPeer(url, headers, role, undefined, (frame) => {
      if (frame.body.case !== "hello") throw new Error("Expected Hello")
      frame.body.value.contractDigest[0]! ^= 1
      return frame
    })
    try {
      await skew.ready
    } finally {
      skew.stop()
    }
    const classes = new Set<string>()
    for (const fixture of fixtures.filter((entry) => !["hello", "ready"].includes(entry.frame.body.case ?? ""))) {
      classes.add(fixture.frame.body.case!)
      for (const epoch of [undefined, "stale-epoch"]) {
        const peer = new MoqPeer(url, headers, role)
        try {
          await peer.ready
          const before = peer.raw.length
          const invalid = create(FrameSchema, fixture.frame)
          if (epoch === undefined) clearField(invalid, FrameSchema.field.connectionEpoch)
          if (epoch !== undefined) invalid.connectionEpoch = epoch
          for (const data of peer.carrier.send(toBinary(FrameSchema, invalid))) peer.socket.send(data)
          const closed = await peer.closed
          expect(closed.code === 1002, `${role} ${fixture.name} ${epoch}: ${JSON.stringify(closed)}`)
          expect(
            !peer.raw
              .slice(before)
              .some((frame) =>
                ["request", "result", "eventBatch", "bulkStart", "bulkPiece", "bulkEnd", "streamEnd"].includes(
                  frame.body.case ?? "",
                ),
              ),
            `${role} stale frame produced application delivery`,
          )
        } finally {
          peer.stop()
        }
      }
    }
    expect(classes.size === 8, `Missing established envelope class for role ${role}: ${[...classes].join(",")}`)
    const peer = new MoqPeer(url, headers, role)
    try {
      await peer.ready
      const size = (role === PeerRole.AGENT ? WireLimit.SERVER_FRAME_BYTES : WireLimit.CLIENT_FRAME_BYTES) + 1
      expect(size < RelayLimits.nativeReceiveBytes, "Application-overlimit case must remain below native receipt cap")
      for (const data of peer.carrier.send(new Uint8Array(size))) peer.socket.send(data)
      const closed = await peer.closed
      expect(
        closed.code === 1002 && closed.reason === "LIMIT:carrier",
        `${role} application-overlimit native receipt: ${JSON.stringify(closed)}`,
      )
      expect(
        !peer.raw.some((frame) => frame.body.case === "result" || frame.body.case === "bulkStart"),
        "Overlimit frame reached application dispatch",
      )
    } finally {
      peer.stop()
    }
    for (const phase of ["hello", "confirmation", "concatenated"]) {
      const socket = new NativeSocket(url, { headers, protocols: [MOQ_SUBPROTOCOL] })
      const carrier = MoqCarrier.create({
        side: "initiator",
        maxIncomingFrameBytes: role === PeerRole.AGENT ? WireLimit.CLIENT_FRAME_BYTES : WireLimit.SERVER_FRAME_BYTES,
      })
      const deadline = setTimeout(() => socket.close(1000, "fixture-deadline"), 10_000)
      const received: Frame[] = []
      let moqClose: { code?: number } | undefined
      let started = false
      socket.binaryType = "arraybuffer"
      const transmit = (messages: readonly Uint8Array[]) => messages.forEach((message) => socket.send(message))
      socket.addEventListener("open", () => transmit(carrier.start()))
      socket.addEventListener("message", (event) => {
        const result = carrier.receive(new Uint8Array(event.data as ArrayBuffer))
        transmit(result.send)
        if (result.close) moqClose = result.close
        for (const bytes of result.frames) received.push(decodeStrict(FrameSchema, bytes))
        if (!result.ready || started) return
        started = true
        if (phase === "hello") return
        const hello = fixtures.find((entry) => entry.name === "hello")!.frame
        expect(hello.body.case === "hello", "Missing independent Hello")
        const bytes = toBinary(FrameSchema, { ...hello, body: { case: "hello", value: { ...hello.body.value, role } } })
        const ping =
          phase === "concatenated"
            ? toBinary(FrameSchema, fixtures.find((entry) => entry.name === "ping")!.frame)
            : new Uint8Array()
        transmit(carrier.send(new Uint8Array([...bytes, ...ping])))
      })
      try {
        const closed = await new Promise<CloseEvent>((resolve) =>
          socket.addEventListener("close", resolve, { once: true }),
        )
        const code = moqClose?.code ?? closed.code
        expect(code === 1008, `${role} ${phase} deadline: ${code} ${closed.reason}`)
        expect(
          received.filter((frame) => frame.body.case === "ready").length === (phase === "confirmation" ? 1 : 0),
          `${role} unexpected handshake delivery in ${phase}`,
        )
        expect(
          !received.some((frame) => frame.body.case === "request" || frame.body.case === "result"),
          "Timed-out handshake dispatched application work",
        )
      } finally {
        clearTimeout(deadline)
        socket.close()
      }
    }
  }
  const agentURL = `${origin.replace("http", "ws")}/moq/v5/agent`
  const clientURL = `${origin.replace("http", "ws")}/moq/v5/client?device=${device.deviceID}`
  const agentHeaders = { authorization: `Bearer ${credential.accessToken}` }
  const clientHeaders = { cookie: `yc_session=${cookie}`, origin }
  const predecessor = new MoqPeer(agentURL, agentHeaders, PeerRole.AGENT)
  const replacementPeers = [predecessor]
  const request = encodeStrict(
    session_todo_list_RequestSchema,
    create(session_todo_list_RequestSchema, { params: { sessionID: encodeLossless("ses_boundary") } }),
  )
  const scope = create(ScopeSchema, { target: { case: "session", value: "ses_boundary" } })
  try {
    await predecessor.ready
    const oldClient = new MoqPeer(clientURL, clientHeaders, PeerRole.REMOTE_CLIENT)
    replacementPeers.push(oldClient)
    await oldClient.ready
    const pending = peerRequest(oldClient, "session.todo.list", scope, request)
    const oldDispatch = await predecessor.next("dispatch")
    const conflicting = new MoqPeer(agentURL, agentHeaders, PeerRole.AGENT)
    replacementPeers.push(conflicting)
    expect((await conflicting.closed).code === 4409, "Concurrent live agent was not rejected")
    expect(
      predecessor.socket.readyState === 1 && oldClient.socket.readyState === 1,
      "Rejected contender displaced the live owner",
    )
    predecessor.stop()
    await predecessor.closed
    const lost = await peerSettled(oldClient, pending)
    expect(
      lost.status === "rejected" &&
        lost.payload?.typeName === Connector_ErrorSchema.typeName &&
        decodeStrict(Connector_ErrorSchema, lost.payload.payload).code ===
          Connector_Error_code.CONNECTOR_ERROR_CODE_AGENT_UNAVAILABLE,
      `Agent loss did not settle the forwarded read as agent_unavailable: ${lost.status}`,
    )
    expect(
      oldClient.socket.readyState === 1 && oldClient.connection.state === "established",
      "Agent loss closed the browser connection",
    )
    const successor = new MoqPeer(agentURL, agentHeaders, PeerRole.AGENT)
    replacementPeers.push(successor)
    await successor.ready
    const clients = [
      new MoqPeer(clientURL, clientHeaders, PeerRole.REMOTE_CLIENT),
      new MoqPeer(clientURL, clientHeaders, PeerRole.REMOTE_CLIENT),
    ]
    replacementPeers.push(...clients)
    await Promise.all(clients.map((peer) => peer.ready))
    const ids = clients.map((peer) => peerRequest(peer, "session.todo.list", scope, request))
    expect(
      ids[0] === pending && ids[1] === pending,
      "Fixture did not collide request identities across epochs and peers",
    )
    const dispatches = [await successor.next("dispatch"), await successor.next("dispatch")]
    expect(
      dispatches[0]!.requestID === oldDispatch.requestID && dispatches[0]!.requestID !== dispatches[1]!.requestID,
      "Successor correlation was not independently scoped",
    )
    for (const dispatch of dispatches)
      successor.result(
        dispatch,
        encodeStrict(session_todo_list_ResultSchema, create(session_todo_list_ResultSchema, { data: { items: [] } })),
      )
    const results = await Promise.all(clients.map((peer, index) => peerSettled(peer, ids[index]!)))
    expect(
      results.every((result) => result.status === "success"),
      "Successor result correlation failed after reconnect",
    )
    const resumed = peerRequest(oldClient, "session.todo.list", scope, request)
    successor.result(
      await successor.next("dispatch"),
      encodeStrict(session_todo_list_ResultSchema, create(session_todo_list_ResultSchema, { data: { items: [] } })),
    )
    expect(
      (await peerSettled(oldClient, resumed)).status === "success",
      "The browser that saw the agent leave did not continue on the replacement",
    )
    expect(!successor.queue.some((item) => item.decision.type === "dispatch"), "Replacement replayed predecessor work")
  } finally {
    for (const peer of replacementPeers) peer.stop()
  }
  await json(`/api/devices/${device.deviceID}/revoke`, undefined, true)
}
try {
  await Bun.write(path.join(scratch, "assets/index.html"), "<!doctype html><title>Connector relay fixture</title>")
  local = await createLocalWorker({
    name: "ycoding-connector-relay-local",
    entrypoint: path.join(root, "infra/cloudflare/test/integration/push-stub-worker.ts"),
    publicDir: path.join(scratch, "assets"),
    define: { PUSH_STUB_PORT: pushStub.port ?? 0 },
    vars: {
      GOOGLE_CLIENT_ID: "local-connector",
      GOOGLE_CLIENT_SECRET: "synthetic",
      GOOGLE_ALLOWED_EMAILS: "connector@example.invalid",
      GOOGLE_ISSUER: `http://127.0.0.1:${standin.port}`,
      GOOGLE_TOKEN_ENDPOINT: `http://127.0.0.1:${standin.port}/token`,
      GOOGLE_JWKS_URI: `http://127.0.0.1:${standin.port}/certs`,
      VAPID_PUBLIC_KEY: vapid.VAPID_PUBLIC_KEY,
      VAPID_PRIVATE_KEY: vapid.VAPID_PRIVATE_KEY,
      VAPID_SUBJECT: "mailto:local-test@example.invalid",
    },
  })
  await migrateLocal(local, path.join(root, "infra/cloudflare/migrations"))
  const now = Date.now()
  await queryLocal(
    local,
    `INSERT INTO "user" VALUES ('usr_connector', ${now}); INSERT INTO browser_session (id,user_id,created_at,expires_at) VALUES ('${await sha256Hex(cookie)}','usr_connector',${now},${now + 600_000});`,
  )
  worker = await startLocalWorker(local, Number(new URL(origin).port))
  await relayBoundaryMatrix()
  const enrollmentResponse = await fetch(`${origin}/api/devices/enrollments`, {
    method: "POST",
    headers: { cookie: `yc_session=${cookie}`, origin },
  })
  expect(enrollmentResponse.ok, "Local Worker does not serve enrollment routes")
  const enrollment = (await enrollmentResponse.json()) as { enrollmentID: string; code: string }
  console.log(JSON.stringify({ phase: "enrollment", origin, ...enrollment }))
  const owner = await command()
  const connectedDeadline = Date.now() + 30_000
  while (true) {
    const response = await fetch(`${origin}/api/devices?relay=5`, { headers: { cookie: `yc_session=${cookie}` } })
    expect(response.ok, "Worker device list failed")
    const listing = (await response.json()) as { devices: { id: string; online: boolean }[] }
    const device = listing.devices.find((device) => device.id === owner.deviceID)
    expect(device, "Rust enrollment was not persisted by the Worker")
    if (device.online) break
    if (Date.now() > connectedDeadline) throw new Error("Relay did not confirm the Rust connector handshake")
    await Bun.sleep(25)
  }
  const connecting = performance.now()
  for (let index = 0; index < 2; index++)
    peers.push(
      new MoqPeer(
        `${origin.replace("http", "ws")}/moq/v5/client?device=${owner.deviceID}`,
        { cookie: `yc_session=${cookie}`, origin },
        PeerRole.REMOTE_CLIENT,
      ),
    )
  await Promise.all(
    peers.map((peer) =>
      peer.ready.catch(async (cause: unknown) => {
        throw new Error(`REMOTE_CLIENT handshake closed: ${JSON.stringify(await peer.closed)}`, { cause })
      }),
    ),
  )
  const readyMs = performance.now() - connecting
  if (owner.artifactRanges) {
    await checkEvidenceFolder(peers[0]!)
    const operation = "session.artifact.read"
    const range = prepareRemoteRequest(operation, {
      sessionID: "ses_real_connector",
      input: { path: "report/index.html", resource: "recording.mp4", offset: 1, length: 1_048_576 },
    })
    const client = peers[0]!
    const requestID = peerRequest(client, operation, range.scope, range.payload)
    const result = await peerSettled(client, requestID)
    expect(result.status === "success" && result.payload, "Artifact range was rejected by the real relay")
    const bulkIndex = client.queue.findIndex(({ decision }) => decision.type === "bulkComplete" && decision.start.requestId === requestID)
    expect(bulkIndex >= 0, "The maximum artifact range was not delivered as typed bulk")
    const bulk = client.queue.splice(bulkIndex, 1)[0]!.decision
    if (bulk.type !== "bulkComplete") throw new Error("Expected artifact bulk completion")
    client.connection.releaseBulk(bulk.transferID)
    const value = readWireMessage(range.codec.result.schema, decodeRemoteResult(operation, result.payload))
    expect(
      typeof value === "object" && value !== null && "size" in value && value.size === 1_048_578 &&
        "data" in value && value.data instanceof Uint8Array && value.data.length === 1_048_576 &&
        value.data.every((byte) => byte === 0x5a),
      "The real relay changed the selected artifact bytes or full file size",
    )
  }
  const accepted = await subscribe(peers[0]!, owner.sourceEpoch)
  expect(
    (await subscribe(peers[1]!, owner.sourceEpoch)) === accepted,
    "Subscriptions do not share the backend observer identity",
  )
  const logID = peerRequest(peers[0]!,
    "session.log",
    session,
    encodeStrict(
      session_log_RequestSchema,
      create(session_log_RequestSchema, {
        params: { sessionID: encodeLossless("ses_real_connector") },
        query: { follow: false },
      }),
    ),
  )
  const logResult = await peerSettled(peers[0]!, logID)
  expect(logResult.status === "success", "Native watermark log was rejected by the real relay")
  const logSubscription = decodeLossless(
    decodeStrict(session_log_ResultSchema, logResult.payload!.payload).subscriptionId!,
  )
  peers[0]!.connection.acceptSubscription(
    logID,
    logSubscription,
    session,
    performance.now(),
    "receive",
    owner.sourceEpoch,
  )
  for (;;) {
    const batch = await peers[0]!.next("events")
    expect(
      batch.batch.subscriptionId === logSubscription && batch.batch.sourceEpoch === owner.sourceEpoch,
      "Native log identity changed",
    )
    const synchronized = batch.batch.events.some(
      (record) => decodeStrict(SessionLogItemSchema, record.event!.payload).kind.case === "value52",
    )
    peers[0]!.consumeEvents(batch, true)
    if (synchronized) break
  }
  for (let read = 0; read < 2; read++) {
    const id = peerRequest(peers[0]!,
      "session.capturedChanges.list",
      session,
      encodeStrict(
        session_capturedChanges_list_RequestSchema,
        create(session_capturedChanges_list_RequestSchema, { payload: {} }),
      ),
    )
    const result = await peerSettled(peers[0]!, id)
    if (result.status === "unknown") console.error("Captured reader closed", JSON.stringify(await peers[0]!.closed))
    expect(
      result.status === "success",
      `Native captured read failed through the real relay: status=${result.status}${result.payload?.typeName === Connector_ErrorSchema.typeName ? ` code=${decodeStrict(Connector_ErrorSchema, result.payload.payload).code}` : ""}`,
    )
    const captured = decodeStrict(session_capturedChanges_list_ResultSchema, result.payload!.payload)
    expect(
      captured.data?.items.length === 1 &&
        decodeLossless(captured.data.items[0]!.path!) === "relay.txt" &&
        captured.data.items[0]!.additions === 1n,
      "Native captured result changed across cold and warm real-relay reads",
    )
  }
  console.log(JSON.stringify({ phase: "subscribed" }))
  await command()
  for (const peer of peers) {
    const received = await events(peer, 3, owner.sourceEpoch, accepted)
    expect(
      received.every(
        (event, index) =>
          event.kind.case === "sessionTextDelta" &&
          event.kind.value.data?.ordinal === BigInt(index) &&
          decodeLossless(event.kind.value.data.delta!) === `live-${index}`,
      ),
      "Live events changed order or payload",
    )
  }
  console.log(JSON.stringify({ phase: "live-delivered" }))
  await command()
  for (const peer of peers) {
    const [event] = await events(peer, 1, owner.sourceEpoch, accepted)
    expect(
      event!.kind.case === "sessionRenamed" && decodeLossless(event!.kind.value.data!.title!) === "Relay renamed",
      "Durable event did not cross the Rust connector",
    )
  }
  await release(peers[0]!, accepted)
  console.log(JSON.stringify({ phase: "released-one" }))
  await command()
  const [remaining] = await events(peers[1]!, 1, owner.sourceEpoch, accepted)
  expect(
    remaining!.kind.case === "sessionTextDelta" && remaining!.kind.value.data!.ordinal === 3n,
    "Remaining subscriber lost shared interest",
  )
  expect(!peers[0]!.queue.some((item) => item.decision.type === "events"), "Released subscriber received new events")
  await release(peers[1]!, accepted)
  const fence = peerRequest(peers[1]!,
    "session.todo.list",
    session,
    encodeStrict(
      session_todo_list_RequestSchema,
      create(session_todo_list_RequestSchema, { params: { sessionID: encodeLossless("ses_real_connector") } }),
    ),
  )
  expect((await peerSettled(peers[1]!, fence)).status === "success", "Release fence failed")
  console.log(JSON.stringify({ phase: "released-all" }))
  await command()
  const pushKeys = {
    p256dh: base64UrlEncode(pushReceiver),
    auth: base64UrlEncode(pushAuth),
  }
  const registration = await fetch(`${origin}/api/push/subscriptions`, {
    method: "POST",
    headers: { cookie: `yc_session=${cookie}`, origin, "content-type": "application/json" },
    body: JSON.stringify({
      endpoint: "https://fcm.googleapis.com/fcm/send/flow-local-only",
      keys: pushKeys,
      categories: { "agent-completed": true, "approval-requested": true, "machine-offline": true, "quota-pace": true },
    }),
  })
  expect(registration.status === 200, "Push subscription was not registered")
  const noticeID = peerRequest(peers[1]!,
    "notice.subscribe",
    create(ScopeSchema, { target: { case: "machine", value: {} } }),
    encodeStrict(EmptySchema, create(EmptySchema)),
  )
  expect((await peerSettled(peers[1]!, noticeID)).status === "success", "Notice subscription failed")
  const noticed = (category: number) =>
    peers[1]!.raw.some(
      (frame) =>
        frame.body.case === "control" &&
        frame.body.value.kind.case === "notice" &&
        frame.body.value.kind.value.kind.case === "added" &&
        frame.body.value.kind.value.kind.value.notices.some(
          (notice) => notice.sessionId === "ses_real_connector" && notice.category === category,
        ),
    )
  console.log(JSON.stringify({ phase: "notifications-ready" }))
  await command()
  await peers[1]!.wait(() => noticed(1), 30_000)
  await untilPush("approval-requested")
  console.log(JSON.stringify({ phase: "attention-notified" }))
  await command()
  await peers[1]!.wait(() => noticed(2), 30_000)
  await untilPush("agent-completed")
  console.log(JSON.stringify({ phase: "completion-pushed" }))
  await command()
  const affected = await subscribe(peers[0]!, owner.sourceEpoch)
  const otherScope = create(ScopeSchema, { target: { case: "session", value: "ses_real_other" } })
  const healthy = await subscribe(peers[1]!, owner.sourceEpoch, otherScope)
  const epochs = peers.map((peer) => peer.connection.connectionEpoch)
  const healthyResyncs = peers[1]!.raw.filter(
    (frame) => frame.body.case === "control" && frame.body.value.kind.case === "resyncRequired",
  ).length
  console.log(JSON.stringify({ phase: "oversize-ready" }))
  const { groupID } = await command<{ groupID: string }>()
  const invalidations = await events(peers[0]!, 2, owner.sourceEpoch, affected)
  expect(invalidations.every((event) => event.kind.case === "coordinationUpdated" &&
    decodeLossless(event.kind.value.data!.groupID!) === groupID &&
    event.kind.value.data!.revision === 0n &&
    decodeLossless(event.kind.value.data!.sessionID!) === "ses_real_connector"),
    "Same-revision Project invalidations did not reach the Master subscription")
  const [unrelated] = await events(peers[1]!, 1, owner.sourceEpoch, healthy)
  expect(unrelated!.kind.case === "sessionTextDelta" && unrelated!.kind.value.data!.ordinal === 6n,
    "An unrelated Session subscription received a Project invalidation")
  console.log(JSON.stringify({ phase: "board-invalidations-delivered" }))
  await command()
  await events(peers[0]!, 2, owner.sourceEpoch, affected)
  const resync = await peers[0]!.next("resync")
  expect(
    resync.scope.target.case === "session" &&
      resync.scope.target.value === "ses_real_connector" &&
      resync.sourceEpoch === owner.sourceEpoch,
    "Oversize resync changed scope or source epoch",
  )
  const [unaffected] = await events(peers[1]!, 1, owner.sourceEpoch, healthy)
  expect(
    unaffected!.kind.case === "sessionTextDelta" && unaffected!.kind.value.data!.ordinal === 4n,
    "Oversize blocked an unrelated Session",
  )
  peers[0]!.connection.beginHydration(affected)
  const snapshotID = peerRequest(peers[0]!,
    "session.snapshot",
    session,
    encodeStrict(
      session_snapshot_RequestSchema,
      create(session_snapshot_RequestSchema, {
        params: { sessionID: encodeLossless("ses_real_connector") },
        query: {},
      }),
    ),
  )
  const settled = await peerSettled(peers[0]!, snapshotID)
  expect(settled.status === "success", `Oversize canonical snapshot failed: ${settled.status}`)
  const snapshot = decodeStrict(session_snapshot_ResultSchema, settled.payload!.payload).data!
  const message = snapshot.messages!.items.find(
    (message) => message.kind.case === "value8" && decodeLossless(message.kind.value.id!) === "msg_real_oversized",
  )
  expect(message?.kind.case === "value8", "Oversized assistant is not in the canonical snapshot")
  const text = message.kind.value.content!.items.find((part) => part.kind.case === "value1")
  expect(
    text?.kind.case === "value1" && decodeLossless(text.kind.value.text!) === "x".repeat(2_320_000),
    "Canonical bulk recovery lost assistant text",
  )
  expect(
    peers[0]!.raw.some(
      (frame) =>
        frame.body.case === "bulkStart" &&
        frame.body.value.operationId === 4063 &&
        frame.body.value.byteCount > 2_320_000n,
    ),
    "Canonical recovery did not use typed bulk",
  )
  expect(decodeLossless(snapshot.sourceEpoch!) === owner.sourceEpoch, "Canonical snapshot changed backend epoch")
  const httpRequest = peerRequest(peers[0]!,
    "session.message",
    session,
    encodeStrict(
      session_message_RequestSchema,
      create(session_message_RequestSchema, {
        params: { sessionID: encodeLossless("ses_real_connector"), messageID: encodeLossless("msg_real_oversized") },
      }),
    ),
  )
  peers[0]!.connection.expectHttpBulk(httpRequest)
  const declaration = await peers[0]!.next("httpBulkStart").catch((cause: unknown) => {
    throw new Error("Missing typed HTTP message bulk declaration after snapshot recovery", { cause })
  })
  const response = await fetch(
    `${origin}/api/remote/devices/${owner.deviceID}/sessions/ses_real_connector/messages/msg_real_oversized?${httpBulkQuery(peers[0]!.connection, declaration).toString()}`,
    { headers: { cookie: `yc_session=${cookie}`, origin }, signal: AbortSignal.timeout(30_000) },
  )
  expect(response.status === 200, "Typed HTTP message route did not return 200")
  const consumed = await readHttpBulk(peers[0]!.connection, declaration, response, {
    now: () => performance.now(),
    apply(decisions) {
      peers[0]!.queue.push(...decisions.map((decision) => ({ decision })))
      peers[0]!.flush()
    },
  })
  expect(consumed.bytes === declaration.start.byteCount, "Typed HTTP message body was truncated")
  expect((await peerSettled(peers[0]!, httpRequest)).status === "success", "Typed HTTP message did not settle")
  await peers[0]!.wait(() =>
    peers[0]!.queue.some(
      (item) => item.decision.type === "bulkComplete" && item.decision.transferID === declaration.start.transferId,
    ),
  )
  const completed = peers[0]!.queue.flatMap((item) =>
    item.decision.type === "bulkComplete" && item.decision.transferID === declaration.start.transferId
      ? [item.decision]
      : [],
  )
  expect(completed.length === 1, "Typed HTTP message completion was not exactly once")
  const fetched = decodeStrict(session_message_ResultSchema, completed[0]!.data).data!
  expect(fetched.kind.case === "value8", "Typed HTTP message is not an assistant")
  expect(
    fetched.kind.value.content!.items.some(
      (part) => part.kind.case === "value1" && decodeLossless(part.kind.value.text!) === "x".repeat(2_320_000),
    ),
    "Typed HTTP message did not preserve the full assistant reply",
  )
  expect(
    peers[0]!.raw.filter(
      (frame) => frame.body.case === "bulkEnd" && frame.body.value.transferId === declaration.start.transferId,
    ).length === 1,
    "Typed HTTP message did not receive exactly one canonical owning-socket BulkEnd",
  )
  expect(
    !peers[1]!.raw.some(
      (frame) => frame.body.case === "bulkEnd" && frame.body.value.transferId === declaration.start.transferId,
    ),
    "Typed HTTP message terminal reached another browser",
  )
  peers[0]!.connection.releaseBulk(declaration.start.transferId)
  expect(
    peers[0]!.connection.completeHydration(affected, owner.sourceEpoch, performance.now()).length === 0,
    "Canonical snapshot did not finish hydration",
  )
  console.log(JSON.stringify({ phase: "oversize-resynced" }))
  await command()
  const [recovered] = await events(peers[0]!, 1, owner.sourceEpoch, affected)
  expect(
    recovered!.kind.case === "sessionTextDelta" && recovered!.kind.value.data!.ordinal === 4n,
    "Resynced subscription no longer delivers events",
  )
  await events(peers[1]!, 1, owner.sourceEpoch, healthy)
  expect(
    peers.every(
      (peer, index) => peer.connection.state === "established" && peer.connection.connectionEpoch === epochs[index],
    ),
    "Oversize recycled a browser connection",
  )
  expect(
    peers[1]!.raw.filter((frame) => frame.body.case === "control" && frame.body.value.kind.case === "resyncRequired")
      .length === healthyResyncs,
    "Oversize invalidated an unrelated subscription",
  )
  console.log(JSON.stringify({ phase: "oversize-recovered" }))
  await command()
  const closes: { code: number; reason: string }[] = []
  peers.forEach((peer, index) => void peer.closed.then((closed) => (closes[index] = closed)))
  const stable = () =>
    peers.every(
      (peer, index) =>
        peer.socket.readyState === 1 &&
        peer.connection.state === "established" &&
        peer.connection.connectionEpoch === epochs[index],
    )
  const unstable = () =>
    JSON.stringify(
      peers.map((peer, index) => ({
        socket: peer.socket.readyState,
        state: peer.connection.state,
        epoch: peer.connection.connectionEpoch === epochs[index],
        closed: closes[index],
        moq: peer.moqCloses,
      })),
    )
  const todo = encodeStrict(
    session_todo_list_RequestSchema,
    create(session_todo_list_RequestSchema, { params: { sessionID: encodeLossless("ses_real_connector") } }),
  )
  const isSettled = (peer: MoqPeer, requestID: string) =>
    peer.queue.some(({ decision }) => decision.type === "settled" && decision.requestID === requestID)
  const waitForAgentDeparture = async (peer: MoqPeer, subscriptionID: string) => {
    const ended = () => peer.queue.findIndex(({ decision, frame }) =>
      frame?.body.case === "streamEnd" && frame.body.value.subscriptionId === subscriptionID &&
      decision.type === "streamEnded" && decision.subscriptionID === subscriptionID,
    )
    await peer.wait(() => ended() >= 0).catch((cause: unknown) => {
      throw new Error("The relay did not end the browser subscription after agent departure", { cause })
    })
    peer.queue.splice(ended(), 1)
  }
  const elapsed: number[] = []
  const rtts: number[] = []
  const overhead: number[] = []
  const clientWork: number[] = []
  for (let index = 0; index < 40; index++) {
    const peer = peers[index % 2]!
    const rtt = await roundTrip(peer)
    const started = performance.now()
    const request = peerRequest(peer, "session.todo.list", session, todo)
    const sent = performance.now()
    const result = await peerSettled(peer, request)
    const arrived = performance.now()
    expect(result.status === "success", `Warm remote read: ${result.status}`)
    expect(decodeStrict(session_todo_list_ResultSchema, result.payload!.payload).data !== undefined, "Missing todo result")
    const finished = performance.now()
    elapsed.push(finished - started)
    rtts.push(rtt)
    overhead.push(finished - started - rtt)
    clientWork.push(sent - started + finished - arrived)
  }
  const percentile = (samples: number[], p: number) => samples.toSorted((a, b) => a - b)[Math.ceil(p * samples.length) - 1]
  console.log(JSON.stringify({
    phase: "restart-ready", readyMs, reads: elapsed.length,
    p50: percentile(elapsed, 0.5), p95: percentile(elapsed, 0.95), p99: percentile(elapsed, 0.99), max: Math.max(...elapsed),
    rtt50: percentile(rtts, 0.5), rtt95: percentile(rtts, 0.95), client95: percentile(clientWork, 0.95),
    overhead50: percentile(overhead, 0.5), overhead95: percentile(overhead, 0.95), overhead99: percentile(overhead, 0.99),
    perSecond: elapsed.length * 1000 / elapsed.reduce((sum, duration) => sum + duration, 0),
  }))
  await command()
  await Promise.all([waitForAgentDeparture(peers[0]!, affected), waitForAgentDeparture(peers[1]!, healthy)])
  const burst = peers.flatMap((peer) =>
    Array.from({ length: 8 }, () => ({ peer, id: peerRequest(peer, "session.todo.list", session, todo) })),
  )
  await Bun.sleep(500)
  expect(!burst.some(({ peer, id }) => isSettled(peer, id)), "A request settled while the agent was away")
  console.log(JSON.stringify({ phase: "burst-held", held: burst.length }))
  await command()
  const returned = performance.now()
  const burstResults = await Promise.all(burst.map(({ peer, id }) => peerSettled(peer, id, 30_000)))
  const burstMs = Math.round(performance.now() - returned)
  expect(
    burstResults.every((result) => result.status === "success"),
    `A held request did not complete on the replacement agent: ${burstResults.map((result) => result.status).join(",")}`,
  )
  expect(stable(), `An agent restart closed a browser connection: ${unstable()}`)
  const restored = await subscribe(peers[0]!, owner.sourceEpoch)
  const outageSubscription = await subscribe(peers[1]!, owner.sourceEpoch, otherScope)
  console.log(JSON.stringify({ phase: "restart-recovered", burst: burst.length, burstMs }))
  await command()
  await Promise.all([waitForAgentDeparture(peers[0]!, restored), waitForAgentDeparture(peers[1]!, outageSubscription)])
  const outageStarted = performance.now()
  const stranded = peerRequest(peers[0]!, "session.todo.list", session, todo)
  const outage = await peerSettled(peers[0]!, stranded, 75_000)
  const outageMs = Math.round(performance.now() - outageStarted)
  const outageError =
    outage.payload?.typeName === Connector_ErrorSchema.typeName
      ? decodeStrict(Connector_ErrorSchema, outage.payload.payload)
      : undefined
  expect(
    outage.status === "rejected" &&
      outageError?.code === Connector_Error_code.CONNECTOR_ERROR_CODE_AGENT_UNAVAILABLE &&
      decodeLossless(outageError.message!).startsWith("agent-unavailable:"),
    `A request during a confirmed outage did not settle agent_unavailable: ${outage.status}`,
  )
  expect(
    peers[0]!.raw.some(
      (frame) =>
        frame.body.case === "control" &&
        frame.body.value.kind.case === "notice" &&
        frame.body.value.kind.value.kind.case === "offline",
    ),
    "The confirmed outage sent no offline notice",
  )
  const offlineDeadline = Date.now() + 30_000
  while (!offlinePushes.includes(owner.deviceID)) {
    expect(Date.now() < offlineDeadline, "The confirmed outage sent no decrypted machine-offline push")
    await Bun.sleep(25)
  }
  expect(stable(), `A confirmed outage closed a browser connection: ${unstable()}`)
  console.log(JSON.stringify({ phase: "outage-settled", outageMs }))
  await command()
  const reads = await Promise.all(
    peers.map(async (peer) => (await peerSettled(peer, peerRequest(peer, "session.todo.list", session, todo), 30_000)).status),
  )
  expect(reads.every((status) => status === "success"), `Reads after the outage failed: ${reads.join(",")}`)
  const resubscribed = await subscribe(peers[0]!, owner.sourceEpoch)
  expect(stable(), `Recovery recycled a browser connection: ${unstable()}`)
  console.log(JSON.stringify({ phase: "outage-recovered" }))
  await command()
  const [after] = await events(peers[0]!, 1, owner.sourceEpoch, resubscribed)
  expect(
    after!.kind.case === "sessionTextDelta" && after!.kind.value.data!.ordinal === 9n,
    "The resubscribed Session did not deliver events after the outage",
  )
  console.log(JSON.stringify({ phase: "resubscribed-delivered" }))
  await command()
  expect(
    peers.every((peer) => peer.failures.length === 0),
    "Remote client protocol failure",
  )
  console.error(
    "PASS: real workerd enrollment, Rust AGENT connect, snapshot union, canonical epoch, ordered live/durable EVENTS, shared release, decrypted attention/completion pushes, oversized scoped resync, exact typed-bulk and HTTP recovery with one owning-socket terminal, held requests across an agent restart, typed agent_unavailable and a machine-offline push after a confirmed outage, and stable peer epochs",
  )
} finally {
  clearTimeout(deadline)
  peers.forEach((peer) => peer.stop())
  worker?.kill()
  if (worker) await worker.exited
  if (local) await rm(local.root, { recursive: true, force: true })
  standin.stop(true)
  pushStub.stop(true)
}
