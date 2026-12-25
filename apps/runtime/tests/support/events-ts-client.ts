import { writeSync } from "node:fs"
import {
  LedgerClass,
  PeerRole,
  operations,
  ScopeSchema,
  event_subscribe_RequestSchema,
  event_subscribe_ResultSchema,
  session_log_ResultSchema,
  create,
  encodeStrict,
  decodeCompatible,
  decodeLossless,
  PublicEventSchema,
  SessionLogItemSchema,
} from "../../../shared/src/protocol/v5/index"
import { Connection } from "../../../shared/src/protocol/v5/connection/index"
import { MOQ_SUBPROTOCOL, MoqCarrier } from "../../../shared/src/protocol/v5/moq"
import { handoffBinary, receiveBinary } from "../../../shared/src/remote/binary"
import { decodeRemoteEvent } from "../../../shared/src/remote/client"
import { prepareRemoteRequest, readWireMessage } from "../../../shared/src/remote/wire"

const SESSION = "ses_interrupt"
const url = process.argv[2]
if (!url) throw new Error("Missing runtime URL")
const emit = (value: Record<string, unknown>) => writeSync(1, JSON.stringify(value) + "\n")
const now = () => performance.now()
const connection = new Connection({
  role: PeerRole.LOCAL_CLIENT,
  peer: PeerRole.SERVER,
  operations,
  eventTypes: [PublicEventSchema.typeName, SessionLogItemSchema.typeName],
  now: now(),
  budgets: { eventWindowBytes: 64 * 1024 },
})
const carrier = MoqCarrier.create({ side: "initiator", maxIncomingFrameBytes: 16 * 1024 * 1024, mode: "legacy" })
const socket = new WebSocket(url.replace(/^http/, "ws") + "/moq/v5/local", [MOQ_SUBPROTOCOL])
socket.binaryType = "arraybuffer"
const global = create(ScopeSchema, { target: { case: "global", value: {} } })
const scope = create(ScopeSchema, { target: { case: "session", value: SESSION } })
const pending = new Map<
  string,
  { operation: string; scope: typeof scope; resolve: (value: string) => void; reject: (error: Error) => void }
>()
const events = new Map<string, Array<{ id: string; type: string; seq?: number; inputID?: string }>>()
const ended = new Set<string>()
const listeners = new Set<() => void>()
let sourceEpoch = ""
let ready = false
let failure: Error | undefined
const wake = () => {
  if (failure) {
    for (const entry of pending.values()) entry.reject(failure)
    pending.clear()
  }
  for (const listener of listeners) listener()
}
const wait = (condition: () => boolean, label: string) =>
  new Promise<void>((resolve, reject) => {
    const timer = setTimeout(() => {
      listeners.delete(check)
      reject(new Error(`Timed out: ${label}`))
    }, 30_000)
    const check = () => {
      if (!failure && !condition()) return
      clearTimeout(timer)
      listeners.delete(check)
      if (failure) reject(failure)
      else resolve()
    }
    listeners.add(check)
    check()
  })
const write = (records: readonly Uint8Array<ArrayBuffer>[]) => {
  for (const record of records) socket.send(record)
}
const pump = () => handle(handoffBinary(connection, (bytes) => write(carrier.send(bytes)), now()))
const handle = (decisions: ReturnType<typeof receiveBinary>["decisions"]) => {
  for (const decision of decisions) {
    if (decision.type === "ready") {
      sourceEpoch = decision.sourceEpoch
      ready = true
    } else if (decision.type === "closed")
      failure = new Error(`Connection closed: ${decision.category} ${decision.reason ?? ""}`)
    else if (decision.type === "streamEnded") ended.add(decision.subscriptionID)
    else if (decision.type === "events") {
      const list = events.get(decision.subscriptionID)
      if (!list) throw new Error("Unknown subscription")
      for (const record of decision.batch.events) {
        const payload = record.event!
        const decoded = decodeRemoteEvent(payload)
        const value = readWireMessage(
          payload.typeName === PublicEventSchema.typeName ? PublicEventSchema : SessionLogItemSchema,
          decoded,
        ) as { type?: string; data?: { inputID?: string } }
        list.push({
          id: record.eventId,
          type: value.type ?? "",
          seq: record.durable ? Number(record.durable.sequence) : undefined,
          inputID: value.data?.inputID,
        })
      }
      if (decision.ordinal !== undefined) handle(connection.consume(LedgerClass.EVENT, decision.ordinal, now()))
    } else if (decision.type === "settled") {
      const entry = pending.get(decision.requestID)
      if (!entry) continue
      pending.delete(decision.requestID)
      if (decision.status !== "success" || !decision.payload) {
        entry.reject(new Error(`Request ${entry.operation}: ${decision.status}`))
        continue
      }
      if (entry.operation === "event.subscribe" || entry.operation === "session.log") {
        const schema = entry.operation === "event.subscribe" ? event_subscribe_ResultSchema : session_log_ResultSchema
        const result = decodeCompatible(schema, decision.payload.payload)
        const id = decodeLossless(result.subscriptionId!)
        events.set(id, [])
        handle(connection.acceptSubscription(decision.requestID, id, entry.scope, now()))
        connection.beginHydration(id)
        handle(connection.completeHydration(id, sourceEpoch, now()))
        entry.resolve(id)
      } else entry.resolve("")
    }
  }
  wake()
}
socket.addEventListener("open", () => write(carrier.start()))
socket.addEventListener("message", (event) => {
  try {
    const result = carrier.receive(new Uint8Array(event.data as ArrayBuffer))
    write(result.send)
    if (result.failure || result.close) throw new Error(`Carrier failed: ${result.failure ?? result.close?.reason}`)
    if (result.ready && connection.state === "ready") handle(connection.start(now()))
    for (const frame of result.frames) handle(receiveBinary(connection, frame, now()).decisions)
    pump()
  } catch (error) {
    failure = error instanceof Error ? error : new Error(String(error))
    wake()
  }
})
socket.addEventListener("close", () => {
  failure ??= new Error("Socket closed")
  wake()
})
function call(operation: string, requestScope: typeof scope, payload: Uint8Array, subscriptionScope = requestScope) {
  if (failure) throw failure
  const descriptor = operations.find((item) => item.diagnosticName === operation)!
  const admitted = connection.request(descriptor.operationId, requestScope, payload, payload.byteLength + 512, now())
  handle(admitted.decisions)
  if (!admitted.requestID) throw new Error(`Request rejected: ${operation}`)
  const result = new Promise<string>((resolve, reject) =>
    pending.set(admitted.requestID!, { operation, scope: subscriptionScope, resolve, reject }),
  )
  pump()
  return result
}
function subscribe() {
  const payload = encodeStrict(event_subscribe_RequestSchema, create(event_subscribe_RequestSchema, { scope }))
  return call("event.subscribe", global, payload, scope)
}
function request(operation: string, input: Record<string, unknown>) {
  const prepared = prepareRemoteRequest(operation, { sessionID: SESSION, input })
  return call(operation, prepared.scope, prepared.payload)
}
const seen = (id: string, input: string) =>
  (events.get(id) ?? []).filter((event) => event.inputID === input && event.seq !== undefined)
try {
  await wait(() => ready, "connection")
  const a = await subscribe()
  const b = await subscribe()
  const epoch = connection.connectionEpoch
  emit({ phase: "subscribed", epoch, state: connection.state })
  await request("session.prompt", { id: "msg_tsgap_1", text: "event probe", delivery: "queue", resume: false })
  await wait(() => seen(a, "msg_tsgap_1").length === 1 && seen(b, "msg_tsgap_1").length === 1, "first durable event")
  const cursor = seen(a, "msg_tsgap_1")[0]!.seq!
  emit({ phase: "cursor", cursor })
  emit({ phase: "stalling" })
  Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 2_000)
  await wait(() => ended.has(a) && ended.has(b), "overflow")
  if (connection.state !== "established" || connection.connectionEpoch !== epoch)
    throw new Error("Overflow closed the connection")
  for (const id of [a, b]) {
    const received = events.get(id)!
    const indexes = received
      .filter((event) => event.type === "session.interaction.changed")
      .map((event) => Number(event.id.slice(`evt_overflow_${SESSION}_`.length)))
    if (
      indexes.length === 0 ||
      indexes.length >= 14_000 ||
      indexes.some(
        (value, position) => !Number.isInteger(value) || (position > 0 && value !== indexes[position - 1]! + 1),
      ) ||
      new Set(received.map((event) => event.id)).size !== received.length
    )
      throw new Error(`Invalid overflow delivery for ${id}`)
  }
  emit({ phase: "ended", state: connection.state })
  const c = await subscribe()
  const d = await request("session.log", { after: cursor, follow: true })
  await wait(() => seen(d, "msg_tsgap_2").length === 1, "durable replay")
  await request("session.prompt", { id: "msg_tsgap_3", text: "event probe", delivery: "queue", resume: false })
  await wait(() => seen(c, "msg_tsgap_3").length === 1 && seen(d, "msg_tsgap_3").length === 1, "live continuation")
  const durable = events
    .get(d)!
    .filter((event) => event.seq !== undefined && event.type !== "log.synced")
    .map((event) => event.seq!)
  if (
    durable.some((seq, i) => seq <= cursor || (i > 0 && seq <= durable[i - 1]!)) ||
    seen(d, "msg_tsgap_1").length !== 0 ||
    seen(d, "msg_tsgap_2").length !== 1 ||
    seen(d, "msg_tsgap_3").length !== 1 ||
    seen(c, "msg_tsgap_1").length ||
    seen(c, "msg_tsgap_2").length ||
    connection.connectionEpoch !== epoch
  )
    throw new Error(
      `Invalid replay sequence: ${JSON.stringify({ cursor, durable, replay: events.get(d), live: events.get(c) })}`,
    )
  emit({ phase: "resumed" })
  emit({ phase: "done", ok: true, state: connection.state })
} catch (error) {
  emit({ phase: "done", ok: false, error: String(error instanceof Error ? error.stack : error) })
} finally {
  socket.close()
}
