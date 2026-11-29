import { writeSync } from "node:fs"
import { connectNative } from "../../../../../../packages/desktop/src/native-client.ts"

const SESSION = "ses_interrupt"
const SIBLING_SESSION = "ses_other"
const STALL_MS = 8_000
const url = process.argv[2]
const GAP = process.argv[3]!
if (!url) throw new Error("usage: desktop-native-client.ts <http://host:port>")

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

type Seen = { id: string; type: string; session?: string; seq?: number; inputID?: string }
const delivered: Seen[] = []
const statuses: string[] = []
let resyncs = 0

const shutdown = new AbortController()
const connection = await connectNative(
  { url },
  {
    signal: shutdown.signal,
    directory: process.cwd(),
    log: (line) => emit({ phase: "log", line }),
    onEvent: (event: any) => {
      delivered.push({
        id: event.id,
        type: event.type,
        session: event.durable?.aggregateID,
        seq: event.durable?.seq,
        inputID: event.type === "session.input.admitted" ? event.data?.inputID : undefined,
      })
    },
    onStatus: (status) => {
      statuses.push(status.status)
    },
    ...({
      onResync: () => {
        resyncs++
        void hydrate()
      },
    } as object),
  },
)

const api: any = connection.api
const reads = { log: 0, snapshot: 0 }
for (const name of ["log", "snapshot"] as const) {
  const original = api.session[name].bind(api.session)
  api.session[name] = (...args: unknown[]) => {
    reads[name]++
    return original(...args)
  }
}

const hydrated: { watermark?: number; messages: string[] }[] = []
const hydrate = async () => {
  const page = await api.session.snapshot({ sessionID: SESSION, limit: 100 })
  hydrated.push({ watermark: page.watermark?.seq, messages: page.messages.map((message: any) => message.id) })
}

const admitted = (inputID: string) =>
  delivered.filter((event) => event.inputID === inputID && event.seq !== undefined)
const prompt = (sessionID: string, id: string) =>
  api.session.prompt({ sessionID, id, text: "event probe", delivery: "queue", resume: false })

try {
  const epoch = api.transport.connectionEpoch
  const sibling: { seen: Seen[]; ended: boolean; error?: string } = { seen: [], ended: false }
  const iterator = api.session.log({ sessionID: SIBLING_SESSION, follow: true })[Symbol.asyncIterator]()
  void (async () => {
    try {
      for (;;) {
        const next = await iterator.next()
        if (next.done) break
        const event: any = next.value
        sibling.seen.push({
          id: event.id,
          type: event.type,
          seq: event.durable?.seq,
          inputID: event.type === "session.input.admitted" ? event.data?.inputID : undefined,
        })
      }
    } catch (error: any) {
      sibling.error = String(error?.message ?? error)
    }
    sibling.ended = true
  })()
  await until("sibling subscription connected", () => sibling.seen.length > 0 || sibling.ended)

  await prompt(SESSION, "msg_desktop_1")
  await until("first durable event delivered", () => admitted("msg_desktop_1").length === 1)
  const cursor = admitted("msg_desktop_1")[0].seq!
  const before = { log: reads.log, snapshot: reads.snapshot }
  emit({ phase: "ready", survivors: 1, cursor, epoch })
  emit({ phase: "stalling", stallMs: STALL_MS })
  Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, STALL_MS)

  const recovered = () => resyncs >= 1 || statuses.filter((status) => status === "connected").length >= 2
  await until("loss handled", recovered, 25_000).catch((error) => {
    failures.push(String(error.message))
  })
  await until("resume read", () => hydrated.length >= 1, 3_000).catch((error) => {
    failures.push(String(error.message))
  })

  check(resyncs === 1, `loss signalled to the renderer ${resyncs} times`)
  check(
    statuses.length === 1 && statuses[0] === "connected",
    `a whole-connection reconnect was reported: statuses ${JSON.stringify(statuses)}`,
  )
  check(api.transport.connectionEpoch === epoch, `connection epoch changed from ${epoch} to ${api.transport.connectionEpoch}`)
  check(api.transport.state === "established", `transport state was ${api.transport.state}`)
  check(!sibling.ended, `sibling subscription ended: ${sibling.error ?? "no error"}`)
  check(
    hydrated.length === 1,
    `expected exactly one resume read from the durable cursor, saw ${hydrated.length}`,
  )
  const resumed = hydrated[0]
  check(
    resumed !== undefined && resumed.watermark !== undefined && resumed.watermark > cursor,
    `resume read did not advance past cursor ${cursor}: ${JSON.stringify(resumed)}`,
  )
  check(
    resumed !== undefined && resumed.watermark === cursor + 1,
    `resume read watermark ${resumed?.watermark} is not the gap event right after cursor ${cursor}`,
  )
  check(admitted(GAP).length === 0, "the gap event was replayed through the live stream as well as the resume read")

  await prompt(SESSION, "msg_desktop_2")
  await prompt(SIBLING_SESSION, "msg_sibling_1")
  await until("live durable events after the resume", () => admitted("msg_desktop_2").length >= 1 && sibling.seen.some((event) => event.inputID === "msg_sibling_1"))
  await sleep(1_500)

  const durable = delivered.filter((event) => event.session === SESSION && event.seq !== undefined).map((event) => event.seq!)
  check(durable.every((value, position) => position === 0 || value > durable[position - 1]), `durable sequences not strictly increasing: ${durable}`)
  check(admitted("msg_desktop_1").length === 1, `msg_desktop_1 delivered ${admitted("msg_desktop_1").length} times`)
  check(admitted("msg_desktop_2").length === 1, `msg_desktop_2 delivered ${admitted("msg_desktop_2").length} times`)
  const ids = delivered.filter((event) => event.type !== "server.connected").map((event) => event.id)
  const repeated = ids.filter((id, position) => ids.indexOf(id) !== position)
  check(repeated.length === 0, `events delivered twice: ${repeated}`)
  check(sibling.seen.filter((event) => event.inputID === "msg_sibling_1").length === 1, "sibling did not receive its durable event exactly once")
  check(
    !sibling.ended && sibling.seen.every((event, position, all) => position === 0 || event.seq === undefined || all[position - 1].seq === undefined || event.seq > all[position - 1].seq!),
    "sibling sequence broke",
  )
  check(reads.log - before.log === 0, `unexpected session.log reads after the loss: ${reads.log - before.log}`)
  check(reads.snapshot - before.snapshot === 1, `expected one snapshot read after the loss, saw ${reads.snapshot - before.snapshot}`)
  check(resyncs === 1, `loss signalled ${resyncs} times by the end`)
  check(statuses.length === 1, `late status changes: ${JSON.stringify(statuses)}`)
  check(api.transport.connectionEpoch === epoch, "connection epoch changed by the end")
  check((await api.health.get()).healthy === true, "health.get after the loss was not healthy")
  check(connection.health.healthy === true, "native health was not healthy")
  emit({
    phase: "resumed",
    resyncs,
    statuses,
    reads,
    hydrated,
    epoch: api.transport.connectionEpoch,
    state: api.transport.state,
    durable,
  })
  await iterator.return?.()
  emit({ phase: "done", ok: failures.length === 0, failures })
} catch (error: any) {
  failures.push(String(error?.stack ?? error))
  emit({ phase: "done", ok: false, failures })
} finally {
  shutdown.abort()
  await connection.close().catch(() => undefined)
  process.exit(0)
}
