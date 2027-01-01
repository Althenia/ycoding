import { strict } from "node:assert"
import { createHash } from "node:crypto"
import {
  Connector_ErrorSchema,
  decodeRemoteEvent,
  decodeRemoteResult,
  decodeStrict,
  FrameSchema,
  MoqCarrier,
  MutationClass,
  PeerRole,
  PublicEventSchema,
  remoteDescriptors,
  remotePayloadCodecs,
  ScopeKind,
  SessionLogItemSchema,
  Settlement,
  WireLimit,
  type BulkEnd,
  type BulkStart,
  type Frame,
} from "@ycoding-ai/remote"
import { remoteWebSocketURL } from "@ycoding-ai/remote/endpoint"
import { readWireMessage } from "@ycoding-ai/remote/wire"
import { decodeArray, decodeCDPMessage, decodeNumber, decodeRecord, decodeString, type Page } from "./cdp"
import { editor, element, idle, tap } from "./phone-connected-actions"
import type { PhoneRuntime } from "./phone-connected-runtime"

export type PhoneObserver = Awaited<ReturnType<typeof observePhone>>
type Phase = "before" | "during" | "after"
type Mode = "idle" | "active"
type Log = Record<string, unknown>[]
const tick = () => performance.now()
const digest = (base64: string) => createHash("sha256").update(Buffer.from(base64, "base64")).digest("hex")

type Body = Frame["body"]
type Request = Extract<Body, { case: "request" }>["value"]
type Result = Extract<Body, { case: "result" }>["value"]

function requestInfo(req: Request) {
  const descriptor = remoteDescriptors.find((op) => op.operationId === req.operationId)
  strict(descriptor, "Undeclared Remote operation")
  const operation = descriptor.diagnosticName
  const target = req.scope?.target
  strict(target?.case, "Missing Remote scope")
  const flags = () => {
    if (!["workspace.list", "session.list", "catalog.get", "fs.browse", "usage.dashboard", "providerUsage.list"].includes(operation)) return {}
    const codec = remotePayloadCodecs.get(operation)!.request
    const input = decodeRecord(readWireMessage(codec.schema, codec.decode(req.payload)))
    if (operation === "session.list") return {
      workspaceID: decodeRecord(input.query).workspace,
      queryHash: createHash("sha256").update(req.payload).digest("hex"),
    }
    if (operation === "catalog.get") return { commandsOnly: input.commandsOnly === true }
    if (operation === "providerUsage.list") return { refresh: decodeRecord(input.query ?? {}).refresh === true }
    const content = decodeRecord(input.payload)
    if (operation === "workspace.list") return { sessionsOnly: content.sessionsOnly === true }
    if (operation === "fs.browse") return { includeFiles: content.includeFiles !== false }
    return { refresh: content.refresh === true }
  }
  return {
    request: req.requestId, operation, scope: target.case,
    sessionID: target.case === "session" || target.case === "form" ? target.value : undefined,
    workspaceID: target.case === "workspace" ? target.value : undefined,
    ...flags(),
  }
}

function errorFacts(operation: string, outcome: Result["outcome"] | BulkEnd["outcome"]) {
  if (outcome.case !== "error") return {}
  const payload = outcome.value
  const schema = payload.typeName === Connector_ErrorSchema.typeName
    ? Connector_ErrorSchema
    : remotePayloadCodecs.get(operation)?.errors.get(payload.typeName)?.schema
  strict(schema, "Unexpected error type")
  const field = schema.fields.find(field => field.name === "code" || field.name === "_tag")
  strict(field?.fieldKind === "enum", "Missing bounded error code")
  const error = decodeRecord(readWireMessage(schema, decodeRemoteResult(operation, payload)))
  const facts = { errorType: schema.typeName, errorCode: decodeString(error[field.name]) }
  if (operation !== "session.usageReport" || schema.typeName !== "ycoding.v5.InvalidRequestError") return facts
  const usageFailure = error.kind === "unavailable" ? "unavailable" : error.kind === undefined ? "unspecified" : "other"
  return { ...facts, usageFailure }
}

function resultInfo(result: Result, directory: string) {
  const descriptor = remoteDescriptors.find((op) => op.operationId === result.operationId)
  strict(descriptor && result.settlement === descriptor.settlement, "Unexpected operation or settlement")
  const operation = descriptor.diagnosticName
  const outcome = result.outcome.case
  const entry = { operation, request: result.requestId, outcome, settlement: Settlement[result.settlement], ...errorFacts(operation, result.outcome) }
  if (result.outcome.case !== "success" || (operation !== "workspace.list" && operation !== "session.list")) return entry
  const codec = remotePayloadCodecs.get(operation)!.result
  strict.equal(result.outcome.value.typeName, codec.schema.typeName)
  const data = decodeRecord(readWireMessage(codec.schema, codec.decode(result.outcome.value.payload))).data
  if (operation === "session.list") {
    const stale = decodeRecord(data).stale
    strict(stale === undefined || typeof stale === "boolean", "Malformed Session page freshness")
    return { ...entry, stale: stale === true }
  }
  const workspaces = decodeArray(decodeRecord)(data)
  return { ...entry, workspaces: workspaces.map(row => ({ id: decodeString(row.id), local: row.directory === directory })) }
}

export function checkReads(
  id: string,
  target: { deviceID: string; workspaceID: string; sessionID: string | null },
  network: Log,
  active: string[],
) {
  const expected = target.sessionID ? ["index", `session/${target.sessionID}/live`] : ["index"]
  const connections = network.filter(row => row.event === "open")
  strict.deepEqual(connections.map(row => row.deviceID), [target.deviceID], "Wrong enrolled peer or duplicate socket")
  strict.deepEqual(active, expected, "Unexpected active subscriptions")
  const subscriptions = new Map<number, string>()
  const acquired = new Set<number>()
  const generation = connections[0]!.generation
  const requests = new Map<string, Record<string, unknown>>()
  const outcomes = new Map<string, Record<string, unknown>>()
  for (const row of network) {
    if (row.event === "http") {
      strict(["GET", "HEAD", "OPTIONS"].includes(decodeString(row.method)), "HTTP write on entry")
      continue
    }
    strict.equal(row.generation, generation, "Connection changed during the visit")
    strict(row.event !== "cancel", "A cancelled read cannot establish a passive visit")
    strict(!["close", "carrierClose", "socketError", "unsubscribe", "publishDone", "subscribeError", "trackFailed"].includes(decodeString(row.event)), "Unexpected disconnect or lost subscription")
    if (row.event === "subscribe" || row.event === "subscribeOk") {
      const request = decodeNumber(row.requestID)
      const track = decodeString(row.track)
      if (row.event === "subscribe") {
        strict(!subscriptions.has(request) && expected.includes(track), "Unexpected subscription request")
        subscriptions.set(request, track)
        continue
      }
      strict(subscriptions.get(request) === track && !acquired.has(request), "Unexpected subscription confirmation")
      acquired.add(request)
      continue
    }
    if (row.event !== "request" && row.event !== "result") continue
    const key = decodeString(row.request)
    if (row.event === "result") {
      strict(requests.has(key) && !outcomes.has(key) && requests.get(key)?.operation === row.operation, "Unmatched result")
      strict(row.outcome === "success" || row.outcome === "error", "Unsettled read")
      strict.equal(row.settlement, "COMPLETED")
      outcomes.set(key, row)
      continue
    }
    strict(!requests.has(key), "Repeated request ID")
    const op = remoteDescriptors.find(entry => entry.diagnosticName === row.operation)
    strict(op && op.roles.includes(PeerRole.REMOTE_CLIENT) && (op.mutation === MutationClass.READ || row.operation === "notice.subscribe"), "Unexpected Remote operation on entry")
    const allowed = op.roleScopes.find(rule => rule.role === PeerRole.REMOTE_CLIENT)?.scopes ?? [op.scope]
    strict(allowed.some(kind => ScopeKind[kind].toLowerCase() === row.scope), `Unexpected scope for ${op.diagnosticName}`)
    if (row.scope === "session" || row.scope === "form") strict(target.sessionID && row.sessionID === target.sessionID)
    if (row.scope === "workspace" || row.workspaceID !== undefined) strict.equal(row.workspaceID, target.workspaceID)
    if (row.operation === "usage.dashboard" || row.operation === "providerUsage.list") strict.equal(row.refresh, false, "Entry must not refresh providers")
    requests.set(key, row)
  }
  strict.deepEqual(Array.from(subscriptions.values()).sort(), expected)
  strict.equal(acquired.size, expected.length, "Missing subscription confirmation")
  const reads = Array.from(requests.values())
  strict.deepEqual(reads.filter(row => !outcomes.has(decodeString(row.request))).map(row => row.operation), [], "Reads did not settle")
  const received = (operation: string, match: (row: Record<string, unknown>) => boolean = () => true) => {
    const read = reads.findLast(row => row.operation === operation && match(row))
    const result = read && outcomes.get(decodeString(read.request))
    strict(result?.outcome === "success", `Missing successful ${operation} before observation`)
    return result
  }
  strict.equal(reads.filter(row => row.operation === "notice.subscribe").length, 1)
  received("notice.subscribe")
  received("telemetry.consent.get")
  const inventory = received("workspace.list", row => row.sessionsOnly === true)
  strict.deepEqual(inventory.workspaces, [{ id: target.workspaceID, local: true }], "Wrong Location in workspace.list")
  received("session.list", row => row.workspaceID === target.workspaceID)
  if (id === "focus") received("session.snapshot", row => row.sessionID === target.sessionID)
  if (id === "directory") received("fs.browse", row => row.includeFiles === false)
  if (id === "mention") received("catalog.get", row => row.commandsOnly === false && row.workspaceID === target.workspaceID)
  if (["projects", "project", "newproject", "projectsettings", "members", "remove"].includes(id)) received("coordination.list")
  if (["usage", "cost", "quota"].includes(id)) received("usage.dashboard")
  if (["monitor", "system"].includes(id)) received("monitoring.get")
  if (["system", "update", "setapp"].includes(id)) received("update.get")
  if (["incident", "incidents"].includes(id)) received("incident.report")
  if (id === "dots") received("dots.get")
  if (id === "setworkspace") received("autonomyDefaults.get")
  if (id === "status") received("keepAwake.get")
  if (id === "setintegrations" || id === "mcp") received("integration.switches.get")
  if (["models", "setmodels", "profile", "variants", "providers", "connect", "agents", "setagents", "skills", "skill", "sessionSkills", "plugins", "mcp", "search"].includes(id))
    received("catalog.get", row => row.commandsOnly === false && row.workspaceID === target.workspaceID)
  if (["meet", "recaps", "link", "source", "setmeet", "setvoice", "voice"].includes(id)) received("meeting.capabilities")
  if (id === "meet" || id === "recaps") {
    const history = reads.findLast(row => row.operation === "meeting.review" || row.operation === "meeting.list")
    strict(history, "No history result")
    const result = outcomes.get(decodeString(history.request))
    strict(result?.outcome === "success" || result?.outcome === "error", "Unsettled meeting history")
    return { history: result.outcome }
  }
  return {}
}

const closeReasons = new Set([
  "MALFORMED", "INCOMPATIBLE", "LIMIT", "DIRECTION", "EPOCH", "CLEANUP_TIMEOUT",
  "disposed", "disconnected", "switching device", "Relay heartbeat timed out", "The relay did not select the MoQ subprotocol",
  "INCOMPATIBLE:handshake-timeout", "LIMIT:heartbeat-timeout", "LIMIT:delivery-timeout",
  "MALFORMED:connection", "INCOMPATIBLE:connection", "LIMIT:connection", "DIRECTION:connection", "EPOCH:connection",
  "MALFORMED:carrier", "LIMIT:carrier", "LIMIT:carrier-state", "LIMIT:slow-recipient",
  "LIMIT:budget-forward", "LIMIT:budget-subscription", "LIMIT:budget-copy", "LIMIT:budget-materialize",
  "LIMIT:budget-notice", "LIMIT:budget-epoch", "LIMIT:budget-quota", "LIMIT:budget-status",
  "LIMIT:dispatch-refused", "LIMIT:interest-limit", "MALFORMED:quota-malformed",
  "DIRECTION:credential-expired", "DIRECTION:agent-credential-expired", "DIRECTION:session-revoked",
  "DIRECTION:device-closed", "DIRECTION:agent-conflict", "DIRECTION:subscription-scope", "DIRECTION:role-mismatch",
  "EPOCH:agent-lost-transfer", "EPOCH:computer-contract", "EPOCH:peer-closed", "EPOCH:agent-replaced", "EPOCH:agent-stale",
  "EPOCH:attach-failed", "EPOCH:message-failed", "EPOCH:carrier-restore-failed", "EPOCH:relay-restarted",
])

function wire(log: Log, generation: number, delivered: Set<string>, directory: string) {
  const client = MoqCarrier.create({ side: "initiator", maxIncomingFrameBytes: WireLimit.SERVER_FRAME_BYTES })
  const relay = MoqCarrier.create({ side: "responder", maxIncomingFrameBytes: WireLimit.CLIENT_FRAME_BYTES })
  client.start()
  relay.start()
  const active = new Map<number, string>()
  const pending = new Map<string, string>()
  const cancelled = new Map<string, string>()
  const transfers = new Map<string, { start: BulkStart; bytes: bigint; chunks: number }>()
  const entry = (event: string, facts: Record<string, unknown>) =>
    log.push({ atMs: tick(), generation, event, ...facts })
  const result = (row: { request: string; operation: string; outcome: Result["outcome"]["case"]; settlement: string; bytes?: number; chunks?: number }) => {
    if (cancelled.get(row.request) === row.operation) {
      entry("lateResult", { request: row.request, operation: row.operation })
      return
    }
    strict(pending.get(row.request) === row.operation, "Unmatched result")
    if (row.outcome !== "assetMetadata") pending.delete(row.request)
    entry("result", row)
  }
  const frame = (outgoing: boolean, bytes: Uint8Array) => {
    const body = decodeStrict(FrameSchema, bytes).body
    if (outgoing && body.case === "request") {
      const info = requestInfo(body.value)
      strict(/^[1-9][0-9]{0,19}$/.test(info.request) && BigInt(info.request) < (1n << 64n), "Invalid request ordinal")
      strict(!pending.has(info.request) && !cancelled.has(info.request), "Repeated pending request")
      pending.set(info.request, info.operation)
      entry("request", info)
    }
    if (!outgoing && body.case === "control" && body.value.kind.case === "inventoryInvalidated") entry("inventoryInvalidated", { outgoing })
    if (body.case === "control" && body.value.kind.case === "cancel") {
      const cancel = body.value.kind.value.target
      strict(cancel.case, "Missing cancellation target")
      const target = cancel.case === "requestId" ? "request" : "transfer"
      const request = cancel.case === "requestId" ? cancel.value : transfers.get(cancel.value)?.start.requestId
      const operation = outgoing && request ? pending.get(request) : undefined
      const facts = { target, outgoing, matched: operation !== undefined }
      if (request && operation) {
        pending.delete(request)
        cancelled.set(request, operation)
      }
      entry("cancel", operation ? { ...facts, request, operation } : facts)
    }
    if (!outgoing && body.case === "result") result(resultInfo(body.value, directory))
    if (!outgoing && body.case === "bulkStart") {
      const start = body.value
      strict(!transfers.has(start.transferId))
      const operation = pending.get(start.requestId) ?? cancelled.get(start.requestId)
      strict(operation && remotePayloadCodecs.get(operation)?.operation.operationId === start.operationId, "Unmatched bulk response")
      transfers.set(start.transferId, { start, bytes: 0n, chunks: 0 })
    }
    if (!outgoing && body.case === "bulkPiece") {
      const transfer = transfers.get(body.value.transferId)
      strict(transfer && transfer.chunks === body.value.index && transfer.bytes === body.value.offset, "Mismatched bulk piece")
      transfer.chunks++
      transfer.bytes += BigInt(body.value.data.byteLength)
    }
    if (!outgoing && body.case === "bulkEnd") {
      const transfer = transfers.get(body.value.transferId)
      strict(transfer && transfer.bytes === body.value.byteCount, "Incomplete bulk response")
      const start = transfer.start
      const descriptor = remoteDescriptors.find(op => op.operationId === start.operationId)
      strict(descriptor, "Unknown bulk response")
      const outcome = body.value.outcome.case
      if (outcome === "success") strict(transfer.bytes === start.byteCount && transfer.chunks === start.chunkCount)
      result({ request: start.requestId, operation: descriptor.diagnosticName, outcome,
        ...errorFacts(descriptor.diagnosticName, body.value.outcome),
        settlement: Settlement[descriptor.settlement], bytes: Number(transfer.bytes), chunks: transfer.chunks })
      transfers.delete(start.transferId)
    }
  }
  const observe = (outgoing: boolean, payload: Record<string, unknown>) => {
    strict.equal(payload.opcode, 2, "Non-binary relay traffic")
    const packet = Buffer.from(decodeString(payload.payloadData), "base64")
    const batch = (outgoing ? relay : client).receive(Uint8Array.from(packet))
    strict.equal(batch.failure, undefined, "Cannot decode observed MoQ records")
    for (const event of batch.events) {
      const requestID = event.requestID
      const track = event.track
      const failure = event.type === "publishDone" || event.type === "subscribeError"
        ? { code: event.code, reason: event.reason === "agent-lost" || event.reason === "agent-unavailable" ? event.reason : "other" }
        : {}
      entry(event.type, { requestID, track, ...failure })
      if (event.type === "subscribe" && outgoing) {
        const observed = client.subscribe(track, event.receiptID !== undefined)
        strict.equal(observed.requestID, requestID, "Observed MoQ request IDs must agree")
      }
      if (event.type === "subscribeOk" && !outgoing) {
        relay.acceptSubscribe(requestID)
        active.set(requestID, track)
      }
      if (event.type === "unsubscribe" && outgoing) client.unsubscribe(requestID)
      if (["unsubscribe", "subscribeError", "publishDone", "trackFailed"].includes(event.type)) active.delete(requestID)
    }
    for (const bytes of batch.frames) frame(outgoing, bytes)
    for (const data of batch.trackFrames) {
      if (data.track.startsWith("bulk/")) frame(outgoing, data.bytes)
      if (!data.track.startsWith("session/")) continue
      const body = decodeStrict(FrameSchema, data.bytes).body
      if (body.case !== "eventBatch") continue
      for (const record of body.value.events) {
        if (
          !record.event ||
          (record.event.typeName !== PublicEventSchema.typeName &&
            record.event.typeName !== SessionLogItemSchema.typeName)
        )
          continue
        const decoded = decodeRemoteEvent(record.event)
        const fact = decodeRecord(
          readWireMessage(
            decoded.$typeName === PublicEventSchema.typeName ? PublicEventSchema : SessionLogItemSchema,
            decoded,
          ),
        )
        const detail = fact.type === "session.input.admitted" ? decodeRecord(fact.data) : undefined
        const input = detail?.inputID
        if (typeof input === "string" && data.track === `session/${decodeString(detail?.sessionID)}/live`)
          delivered.add(input)
        entry("fact", {
          track: data.track,
          requestID: data.requestID,
          kind: fact.type,
          seq: record.durable?.sequence.toString(),
          id: record.eventId,
          input,
        })
      }
    }
    if (batch.close) {
      const reason = batch.close.reason
      entry("carrierClose", { code: batch.close.code ?? null, outgoing, reason: closeReasons.has(reason) ? reason : "other" })
      active.clear()
    }
  }
  return { active, observe, generation }
}

export function phoneNetwork(run: Pick<PhoneRuntime, "origin" | "deviceID" | "cwd">) {
  const trace: Log = []
  const seen = new Set<string>()
  const streams = new Map<string, ReturnType<typeof wire>>()
  const duplicates: string[][] = []
  let epoch = 0
  const active = () => Array.from(streams.values()).flatMap(link => [...link.active.values()]).sort()
  const observe = (method: string, data: Record<string, unknown>) => {
    const key = decodeString(data.requestId)
    if (method === "Network.webSocketCreated") {
      const endpoint = new URL(decodeString(data.url))
      const expected = remoteWebSocketURL(run.origin, run.deviceID)
      if (endpoint.pathname !== new URL(expected).pathname) return
      strict(data.url === expected, "Unexpected relay or device")
      strict(!streams.has(key), "Reused live socket identifier")
      streams.set(key, wire(trace, ++epoch, seen, run.cwd))
      trace.push({ event: "open", generation: epoch, atMs: tick(), deviceID: endpoint.searchParams.get("device") })
      return
    }
    const stream = streams.get(key)
    if (!stream) return
    if (method === "Network.webSocketFrameError") {
      trace.push({ event: "socketError", generation: stream.generation, atMs: tick(), socketError: true })
      return
    }
    if (method === "Network.webSocketClosed") {
      streams.delete(key)
      trace.push({ event: "close", generation: stream.generation, atMs: tick() })
      return
    }
    if (method === "Network.webSocketFrameSent" || method === "Network.webSocketFrameReceived") {
      stream.observe(method.endsWith("Sent"), decodeRecord(data.response))
      const names = active()
      if (new Set(names).size !== names.length) duplicates.push(names)
    }
  }
  return {
    trace, observe, active,
    sockets: () => streams.size,
    delivered: (id: string) => seen.has(id),
    duplicates: () => duplicates,
    generation: () => epoch,
  }
}

export async function blankTargets(port: string) {
  const listing = await fetch(`http://127.0.0.1:${port}/json/list`, {
    redirect: "error",
    signal: AbortSignal.timeout(5000),
  })
  strict.equal(listing.status, 200)
  return decodeArray(decodeRecord)(await listing.json())
    .filter((item) => item.type === "page")
    .map((item) => decodeString(item.id))
}

export async function observePhone(page: Page, run: Pick<PhoneRuntime, "debugPort" | "origin" | "deviceID" | "cwd">, initialTargets: string[]) {
  const port = run.debugPort
  const marker = await page.evaluate("performance.timeOrigin", decodeNumber)
  const url = `http://127.0.0.1:${port}`
  const listing = await fetch(`${url}/json/list`, { redirect: "error", signal: AbortSignal.timeout(5000) })
  strict.equal(listing.status, 200)
  const targets = decodeArray(decodeRecord)(await listing.json()).filter(
    (p) => p.type === "page" && p.url === "about:blank" && !initialTargets.includes(decodeString(p.id)),
  )
  strict.equal(targets.length, 1, "The private test tab must have an unambiguous target")
  const endpoint = decodeString(targets[0]?.webSocketDebuggerUrl)
  strict.equal(endpoint, `ws://127.0.0.1:${port}/devtools/page/${decodeString(targets[0]?.id)}`)
  const socket = new WebSocket(endpoint)
  const waiters = new Map<number, { resolve: (body: unknown) => void; reject: (error: Error) => void }>()
  const network = phoneNetwork(run)
  let next = 0
  let failure: Error | undefined
  const fail = (error: Error) => {
    failure ??= error
    for (const pending of waiters.values()) pending.reject(error)
    waiters.clear()
  }
  const active = () => {
    if (failure) throw failure
    return network.active()
  }
  const observe = (message: unknown) => {
    const reply = decodeCDPMessage(message)
    if (reply) {
      const pending = waiters.get(reply.id)
      waiters.delete(reply.id)
      if (reply.error !== undefined) return pending?.reject(new Error(reply.error))
      return pending?.resolve(reply.result)
    }
    const notification = decodeRecord(message)
    const method = decodeString(notification.method)
    if (method === "Network.requestWillBeSent") {
      const request = decodeRecord(decodeRecord(notification.params).request)
      const url = new URL(decodeString(request.url))
      if (url.origin === run.origin && url.pathname.startsWith("/api/"))
        network.trace.push({ event: "http", method: decodeString(request.method), atMs: tick() })
    }
    if (method.startsWith("Network.webSocket")) network.observe(method, decodeRecord(notification.params))
  }
  socket.addEventListener("message", (event) => {
    try {
      observe(JSON.parse(String(event.data)))
    } catch (error) {
      fail(error instanceof Error ? error : new Error("Invalid CDP observation", { cause: error }))
    }
  })
  socket.addEventListener("close", () => fail(new Error("Private diagnostics socket closed")), { once: true })
  const call = (method: string, params: Record<string, unknown> = {}) =>
    new Promise<unknown>((resolve, reject) => {
      if (failure) return reject(failure)
      const id = ++next
      const timer = setTimeout(() => {
        waiters.delete(id)
        reject(new Error(`No ${method} reply`))
      }, 10_000)
      waiters.set(id, {
        resolve: (value) => {
          clearTimeout(timer)
          resolve(value)
        },
        reject: (error) => {
          clearTimeout(timer)
          reject(error)
        },
      })
      socket.send(JSON.stringify({ id, method, params }))
    })
  const close = async () => {
    if (socket.readyState === WebSocket.CLOSED) return
    const closed = new Promise<void>((resolve) => socket.addEventListener("close", () => resolve(), { once: true }))
    socket.close()
    await closed
  }
  const begin = async () => {
    await new Promise<void>((resolve, reject) => {
      const timer = setTimeout(() => reject(new Error("Private diagnostics socket timed out")), 10_000)
      socket.addEventListener(
        "open",
        () => {
          clearTimeout(timer)
          resolve()
        },
        { once: true },
      )
      socket.addEventListener(
        "error",
        () => {
          clearTimeout(timer)
          reject(new Error("Private diagnostics socket refused"))
        },
        { once: true },
      )
    })
    strict.equal(await page.evaluate("performance.timeOrigin"), marker)
    await call("Network.enable")
  }
  await begin().catch(async (error: unknown) => {
    await close()
    throw error
  })
  const counters = async () => {
    await call("Performance.enable")
    const response = decodeRecord(await call("Performance.getMetrics"))
    const values = new Map(
      decodeArray(decodeRecord)(response.metrics).map(
        (row) => [decodeString(row.name), decodeNumber(row.value)] as const,
      ),
    )
    return {
      time: decodeNumber(values.get("Timestamp")),
      processTime: decodeNumber(values.get("ProcessTime")),
      memory: decodeNumber(values.get("JSHeapUsedSize")),
      nodes: decodeNumber(values.get("Nodes")),
      listeners: decodeNumber(values.get("JSEventListeners")),
      documents: decodeNumber(values.get("Documents")),
    }
  }
  const selected = (sessionID: string) => {
    const keys = active()
    return network.sockets() === 1 && keys.length === 2 && keys[0] === "index" && keys[1] === `session/${sessionID}/live`
  }
  return {
    trace: network.trace,
    active,
    flush: () => call("Runtime.evaluate", { expression: "document.readyState", returnByValue: true }),
    close,
    counters,
    selected,
    contacts: (type: "touchStart" | "touchCancel", touchPoints: readonly { x: number; y: number; id: number }[]) =>
      call("Input.dispatchTouchEvent", { type, touchPoints }),
    delivered: network.delivered,
    duplicates: network.duplicates,
    generation: network.generation,
  }
}

async function inputLatency(page: Page, onTyped: () => Promise<void>) {
  await tap(page, element(editor))
  const initial = await page.evaluate(`${element(editor)}.value`, decodeString)
  const input = async (key: string, code: string, virtual: number, expected: string, text?: string) => {
    await page.evaluate(`(() => {
      const field=${element(editor)}
      if(document.activeElement!==field)throw Error('Composer did not focus')
      window.__phonePaint = new Promise((resolve,reject)=>{
        const start=event=>{
          if(!event.isTrusted)return
          const origin=event.timeStamp
          const changed=()=>requestAnimationFrame(()=>requestAnimationFrame(()=>{
            if(field.value!==${JSON.stringify(expected)} || !field.isConnected)reject(Error('Draft did not survive paint'))
            else resolve({origin,paint:performance.now()})
          }))
          field.addEventListener('input', changed, {once:true})
        }
        field.addEventListener('keydown',start,{once:true})
      })
    })()`)
    await page.pressKey(key, code, virtual, text)
    const result = await page.evaluate(`window.__phonePaint.finally(()=>{delete window.__phonePaint})`, decodeRecord)
    const origin = decodeNumber(result.origin)
    const paint = decodeNumber(result.paint)
    strict(paint >= origin)
    return { origin, paint }
  }
  const typed = await input("x", "KeyX", 88, initial + "x", "x")
  await onTyped()
  const erased = await input("Backspace", "Backspace", 8, initial)
  await page.pressEscape()
  await idle(page)
  strict.equal(await page.evaluate(`${element(editor)}.value`), initial)
  return [typed, erased]
}

async function visualState(page: Page) {
  const state = await page.evaluate(
    `(() => {
    const scroller=document.querySelector('.phone__scroll')
    const rect=scroller.getBoundingClientRect()
    const rows=[...scroller.querySelectorAll('[data-message-id]')].map(n=>{
      const r=n.getBoundingClientRect()
      return {id:n.dataset.messageId,top:r.top-rect.top,bottom:r.bottom-rect.top}
    })
    return {visible:rows.filter(row=>row.top<rect.height && row.bottom>0),messages:rows.map(r=>r.id),
      sessionID:new URLSearchParams(location.search).get('session_id'),top:scroller.scrollTop,
      gap:scroller.scrollHeight-scroller.scrollTop-scroller.clientHeight,
      height:rect.height, screen:document.querySelector('.phone')?.dataset.phoneScreen,
      standalone:matchMedia('(display-mode: standalone)').matches,
      draft:${element(editor)}.value,online:navigator.onLine}
  })()`,
    decodeRecord,
  )
  return { state, atMs: tick(), png: digest(await page.screenshot()) }
}

export async function measurePhone(
  page: Page,
  observer: PhoneObserver,
  scenario: string,
  sessionID: string,
  saved: string[],
  work: () => Promise<void>,
  trace: Record<string, unknown>,
) {
  const origin = tick()
  const samples: {
    phase: Phase
    mode: Mode
    atMs: number
    memoryBytes: number
    idleCpuPct: number | null
    activeCpuPct: number | null
    frames: number
    changedFrames: number
    subscriptions: number
    inputMs: number[]
  }[] = []
  const details: Log = []
  const rounds = { before: 3, during: 4, after: 3 }
  Object.assign(trace, { origin, rounds, details, cycles: 0, samples, windowMs: 1000, scenario })
  const sample = async (phase: Phase, mode: Mode) => {
    const first = await visualState(page)
    const pixelFrames = [first]
    const start = await observer.counters()
    if (mode === "idle") await page.evaluate(`new Promise(done=>setTimeout(()=>done(performance.now()),1000))`)
    if (mode === "active" && phase === "during") {
      await work()
      trace.cycles = decodeNumber(trace.cycles) + 1
      pixelFrames.push(await visualState(page))
    }
    const quiet = mode === "idle" ? await observer.counters() : null
    if (quiet) pixelFrames.push(await visualState(page))
    const strokes = await inputLatency(page, async () => {
      if (!quiet) pixelFrames.push(await visualState(page))
    })
    const end = quiet ?? (await observer.counters())
    if (!quiet) pixelFrames.push(await visualState(page))
    const wall = end.time - start.time
    const cpu = end.processTime - start.processTime
    strict(wall > 0 && cpu >= 0, "Invalid renderer counters")
    const tracks = observer.active()
    const atMs = tick() - origin
    const cpuPct = (100 * cpu) / wall
    const sample = {
      atMs,
      phase,
      mode,
      memoryBytes: end.memory,
      idleCpuPct: quiet ? cpuPct : null,
      activeCpuPct: quiet ? null : cpuPct,
      inputMs: strokes.map((s) => s.paint - s.origin),
      frames: pixelFrames.length - 1,
      changedFrames: pixelFrames.slice(1).filter((frame, index) => frame.png !== pixelFrames[index]?.png).length,
      subscriptions: tracks.length,
    }
    details.push({ atMs, mode, phase, start, end, wall, cpu, tracks, strokes, pixelFrames })
    samples.push(sample)
    strict(observer.selected(sessionID), `Expected index and selected Session, observed ${JSON.stringify(tracks)}`)
    for (const [index, frame] of pixelFrames.entries()) {
      const rows = decodeArray(decodeString)(frame.state.messages)
      strict.equal(frame.state.sessionID, sessionID)
      strict.equal(frame.state.screen, "focus")
      strict.equal(frame.state.online, true)
      const typing = !quiet && index === pixelFrames.length - 2
      strict.equal(frame.state.draft, typing ? decodeString(first.state.draft) + "x" : first.state.draft)
      strict.equal(new Set(rows).size, rows.length, "Duplicated visible message IDs")
      const stored = rows.filter((id) => saved.includes(id))
      strict(stored.length > 0 && stored.length <= 300, "Expected a bounded resident history window")
      strict(decodeArray(decodeRecord)(frame.state.visible).length > 0, "No visible transcript row")
    }
    if (phase !== "during" || mode === "idle")
      strict.deepEqual(pixelFrames.at(-1)?.state.visible, first.state.visible, "Reader moved at rest")
    if (scenario === "resize" && phase === "during" && mode === "active")
      strict.deepEqual(pixelFrames[1]?.state.visible, first.state.visible, "Reader changed after rotation")
  }
  for (const phase of ["before", "during", "after"] as const) {
    for (let i = 0; i < rounds[phase]; i++) {
      await sample(phase, "idle")
      await sample(phase, "active")
    }
  }
  return samples
}
