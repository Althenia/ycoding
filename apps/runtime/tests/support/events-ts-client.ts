import { writeSync } from "node:fs"
import { make } from "../../../../../packages/client/src/v5/index.js"

const SESSION = "ses_interrupt"
const STALL_MS = 8_000
const url = process.argv[2]
if (!url) throw new Error("usage: events-ts-client.ts <http://host:port>")

const failures: string[] = []
const check = (condition: boolean, message: string) => {
  if (!condition) failures.push(message)
}
const emit = (value: Record<string, unknown>) => writeSync(1, JSON.stringify(value) + "\n")
const sleep = (ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms))
const until = async (label: string, done: () => boolean, ms = 15_000) => {
  const deadline = Date.now() + ms
  while (!done()) {
    if (Date.now() > deadline) throw new Error(`timed out: ${label}`)
    await sleep(10)
  }
}

type Seen = { id: string; type: string; seq?: number; inputID?: string }
type Stream = {
  seen: Seen[]
  ended: boolean
  error?: { name: string; status?: string; message: string }
  close: () => Promise<unknown>
}

const consume = (source: AsyncIterable<any>): Stream => {
  const iterator = source[Symbol.asyncIterator]()
  const stream: Stream = { seen: [], ended: false, close: async () => iterator.return?.() }
  void (async () => {
    try {
      for (;;) {
        const next = await iterator.next()
        if (next.done) break
        const event = next.value
        stream.seen.push({
          id: event.id,
          type: event.type,
          seq: event.durable?.seq,
          inputID: event.type === "session.input.admitted" ? event.data?.inputID : undefined,
        })
      }
    } catch (error: any) {
      stream.error = { name: error?.name ?? "", status: error?.status, message: String(error?.message ?? error) }
    }
    stream.ended = true
  })()
  return stream
}

const admitted = (stream: Stream, inputID: string) =>
  stream.seen.filter((event) => event.inputID === inputID && event.seq !== undefined)
const ephemerals = (stream: Stream) => stream.seen.filter((event) => event.type === "session.interaction.changed")
const index = (event: Seen) => Number(event.id.slice(`evt_overflow_${SESSION}_`.length))

const client = make({ endpoint: { url }, budgets: { eventWindowBytes: 64 * 1024 } })
const prompt = (id: string) =>
  client.session.prompt({ sessionID: SESSION, id, text: "event probe", delivery: "queue", resume: false } as any)

try {
  const a = consume(client.event.subscribe())
  const b = consume(client.event.subscribe())
  await until("both subscriptions connected", () =>
    [a, b].every((stream) => stream.seen.some((event) => event.type === "server.connected")),
  )
  const epoch = client.transport.connectionEpoch
  emit({ phase: "subscribed", epoch, state: client.transport.state })

  await prompt("msg_tsgap_1")
  await until("first durable event on both subscriptions", () =>
    [a, b].every((stream) => admitted(stream, "msg_tsgap_1").length === 1),
  )
  const cursor = admitted(a, "msg_tsgap_1")[0].seq!
  emit({ phase: "cursor", cursor })

  emit({ phase: "stalling", stallMs: STALL_MS })
  Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, STALL_MS)

  await until("both subscriptions rejected", () => a.ended && b.ended, 20_000)
  const afterEpoch = client.transport.connectionEpoch
  const stateAfterEnd = client.transport.state
  check(stateAfterEnd === "established", `transport state after overflow was ${stateAfterEnd}`)
  check(afterEpoch === epoch, `connection epoch changed from ${epoch} to ${afterEpoch}`)
  const flooded: Record<string, unknown> = {}
  for (const [name, stream] of [["A", a], ["B", b]] as const) {
    const indexes = ephemerals(stream).map(index)
    check(stream.error?.name === "V5ClientError" && stream.error?.status === "resync", `${name} ended with ${JSON.stringify(stream.error)}`)
    check(indexes.every((value, position) => position === 0 || value === indexes[position - 1] + 1), `${name} ephemeral events out of order`)
    check(indexes.length > 0 && indexes.length < 14_000, `${name} delivered ${indexes.length} ephemeral events`)
    check(new Set(stream.seen.map((event) => event.id)).size === stream.seen.length, `${name} delivered a duplicate event`)
    flooded[name] = { delivered: indexes.length, first: indexes[0], last: indexes.at(-1), error: stream.error }
  }
  const health = await client.health.get()
  check(health.healthy === true, "health.get after overflow was not healthy")
  check(client.transport.connectionEpoch === epoch, "connection epoch changed after health.get")
  emit({ phase: "ended", state: stateAfterEnd, epoch: afterEpoch, flooded })

  const c = consume(client.event.subscribe())
  const d = consume(client.session.log({ sessionID: SESSION, after: cursor, follow: true }))
  await until("resubscribed", () => c.seen.some((event) => event.type === "server.connected"))
  await until("replay delivers the durable event admitted during the stall", () => admitted(d, "msg_tsgap_2").length >= 1)
  check(client.transport.connectionEpoch === epoch, "connection epoch changed after resubscribing")

  await prompt("msg_tsgap_3")
  await until("live durable event on replay and subscription", () => admitted(d, "msg_tsgap_3").length >= 1 && admitted(c, "msg_tsgap_3").length >= 1)
  await sleep(300)
  const durable = d.seen.filter((event) => event.seq !== undefined).map((event) => event.seq!)
  check(durable.every((value) => value > cursor), `replay delivered a sequence at or below the cursor ${cursor}: ${durable}`)
  check(durable.every((value, position) => position === 0 || value > durable[position - 1]), `replay not strictly increasing: ${durable}`)
  check(admitted(d, "msg_tsgap_1").length === 0, "replay repeated the event at the cursor")
  check(admitted(d, "msg_tsgap_2").length === 1, `replay delivered msg_tsgap_2 ${admitted(d, "msg_tsgap_2").length} times`)
  check(admitted(d, "msg_tsgap_3").length === 1, `replay delivered msg_tsgap_3 ${admitted(d, "msg_tsgap_3").length} times`)
  check(admitted(c, "msg_tsgap_3").length === 1, `subscription delivered msg_tsgap_3 ${admitted(c, "msg_tsgap_3").length} times`)
  check(admitted(c, "msg_tsgap_1").length === 0 && admitted(c, "msg_tsgap_2").length === 0, "new subscription replayed history")
  check(
    admitted(d, "msg_tsgap_2")[0].seq! > cursor && admitted(d, "msg_tsgap_3")[0].seq! > admitted(d, "msg_tsgap_2")[0].seq!,
    "durable sequences do not increase across prompts",
  )
  emit({
    phase: "resumed",
    replay: d.seen.filter((event) => event.inputID).map((event) => ({ input: event.inputID, seq: event.seq })),
    subscription: c.seen.filter((event) => event.inputID).map((event) => ({ input: event.inputID, seq: event.seq })),
  })

  await c.close()
  await d.close()
  await until("returned iterators finished", () => c.ended && d.ended)
  await sleep(300)
  const ownCancel = (error: any) =>
    error === undefined || (error.status === "unavailable" && error.message === "Subscription cancelled")
  check(ownCancel(c.error), `returned subscription errored: ${JSON.stringify(c.error)}`)
  check(ownCancel(d.error), `returned replay errored: ${JSON.stringify(d.error)}`)
  check(client.transport.state === "established", `transport state after close was ${client.transport.state}`)
  check((await client.health.get()).healthy === true, "health.get after close was not healthy")
  check(client.transport.connectionEpoch === epoch, "connection epoch changed after close")
  emit({ phase: "done", ok: failures.length === 0, failures, epoch: client.transport.connectionEpoch, state: client.transport.state })
} catch (error: any) {
  failures.push(String(error?.stack ?? error))
  emit({ phase: "done", ok: false, failures })
} finally {
  client.transport.close()
  process.exit(0)
}
