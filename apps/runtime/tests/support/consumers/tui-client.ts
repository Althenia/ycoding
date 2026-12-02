import { writeSync } from "node:fs"
import { make } from "../../../../../../packages/client/src/v5/index.js"

const SESSION = "ses_interrupt"
const STALL_MS = 8_000
const url = process.argv[2]
const GAP = process.argv[3]!
if (!url) throw new Error("usage: tui-client.ts <http://host:port>")

const tui = new URL("../../../../../../packages/tui/", import.meta.url).pathname
await import(Bun.resolveSync("@opentui/solid/preload", tui))
const { testRender } = await import(Bun.resolveSync("@opentui/solid", tui))
const { createEffect, on } = await import(Bun.resolveSync("solid-js", tui))
const { LogProvider } = await import(`${tui}src/context/log.tsx`)
const { ClientProvider, useClient } = await import(`${tui}src/context/client.tsx`)
const { DataProvider, useData } = await import(`${tui}src/context/data.tsx`)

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

type Read = { kind: "snapshot" | "log" | "message.list"; after?: number; watermark?: number; phase: string }
type Seen = { id: string; type: string; seq?: number; inputID?: string }

const raw = make({ endpoint: { url }, budgets: { eventWindowBytes: 64 * 1024 } })
const reads: Read[] = []
let phase = "boot"
const record = (kind: Read["kind"], after?: number) => {
  const read: Read = { kind, after, phase }
  reads.push(read)
  return read
}
const session = new Proxy(raw.session, {
  get(target, key) {
    const value = (target as any)[key]
    if (key === "snapshot")
      return (input: any, options: any) => {
        if (input?.sessionID !== SESSION) return value.call(target, input, options)
        const read = record("snapshot")
        return value.call(target, input, options).then((result: any) => {
          read.watermark = result.watermark.seq
          return result
        })
      }
    if (key === "log")
      return (input: any, options: any) => {
        if (input?.sessionID === SESSION) record("log", input.after)
        return value.call(target, input, options)
      }
    return typeof value === "function" ? value.bind(target) : value
  },
})
const message = new Proxy(raw.message, {
  get(target, key) {
    const value = (target as any)[key]
    if (key === "list")
      return (input: any, options: any) => {
        if (input?.sessionID === SESSION) record("message.list")
        return value.call(target, input, options)
      }
    return typeof value === "function" ? value.bind(target) : value
  },
})
const counted = new Proxy(raw, {
  get(target, key) {
    if (key === "session") return session
    if (key === "message") return message
    return Reflect.get(target, key)
  },
})

const seen: Seen[] = []
const admitted = (inputID: string) => seen.filter((event) => event.inputID === inputID && event.seq !== undefined)
const prompt = (id: string) =>
  raw.session.prompt({ sessionID: SESSION, id, text: `tui ${id}`, delivery: "queue", resume: false } as any)

let consumer: { client: any; data: any } | undefined
const View = () => {
  const client = useClient()
  const data = useData()
  consumer = { client, data }
  client.event.listen(({ details }: any) => {
    seen.push({
      id: details.id,
      type: details.type,
      seq: details.durable?.seq,
      inputID: details.type === "session.input.admitted" ? details.data?.inputID : undefined,
    })
  })
  createEffect(
    on(
      () => client.connection.status(),
      (status: string) => {
        if (status === "connected") void data.session.message.sync(SESSION).catch(() => undefined)
      },
    ),
  )
  return undefined
}

const app = await testRender(
  () =>
    LogProvider({
      log: () => {},
      get children() {
        return ClientProvider({
          api: counted as any,
          get children() {
            return DataProvider({
              get children() {
                return View()
              },
            })
          },
        })
      },
    }),
  { width: 40, height: 6 },
)
app.renderer.start()

try {
  await until("consumer connected", () => consumer?.client.connection.status() === "connected")
  await until("initial view read", () => reads.some((read) => read.kind === "snapshot"))
  await sleep(500)
  const epoch = raw.transport.connectionEpoch

  await prompt("msg_tstui_1")
  await until("first durable event delivered", () => admitted("msg_tstui_1").length === 1)
  const cursor = admitted("msg_tstui_1")[0].seq!
  await sleep(300)
  phase = "stalled"
  emit({ phase: "ready", survivors: 0, cursor, epoch, state: raw.transport.state })
  emit({ phase: "stalling", stallMs: STALL_MS })
  Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, STALL_MS)

  try {
    await until("a read after the subscription ended", () => reads.some((read) => read.phase === "stalled"), 20_000)
  } catch (error: any) {
    failures.push(String(error?.message ?? error))
  }
  await sleep(1_500)

  const log: Seen[] = []
  for await (const event of raw.session.log({ sessionID: SESSION, after: cursor, follow: false }) as AsyncIterable<any>) {
    if (event.type === "session.input.admitted")
      log.push({ id: event.id, type: event.type, seq: event.durable?.seq, inputID: event.data?.inputID })
  }
  const gap = log.find((event) => event.inputID === GAP)
  check(gap?.seq !== undefined && gap.seq > cursor, `the runtime log after ${cursor} did not hold ${GAP}`)

  const resumes = reads.filter((read) => read.phase === "stalled")
  check(resumes.length === 1, `expected exactly one resume read after the overflow, saw ${JSON.stringify(resumes)}`)
  const resume = resumes[0]
  if (resume && gap?.seq !== undefined) {
    check(
      resume.kind === "log" ? resume.after === cursor : resume.kind === "snapshot" && (resume.watermark ?? -1) >= gap.seq,
      `the resume read did not cover ${GAP} (seq ${gap.seq}) from cursor ${cursor}: ${JSON.stringify(resume)}`,
    )
  }
  const watermark = consumer!.data.session.message.history(SESSION)?.watermark
  check(
    gap?.seq !== undefined && watermark !== undefined && watermark >= gap.seq,
    `the resident history watermark ${watermark} does not cover ${GAP} (seq ${gap?.seq})`,
  )

  const durable = seen.filter((event) => event.seq !== undefined)
  check(
    durable.every((event, position) => position === 0 || event.seq! > durable[position - 1].seq!),
    `delivered durable sequences are not strictly increasing: ${durable.map((event) => event.seq)}`,
  )
  const live = seen.filter((event) => event.type !== "server.connected")
  check(new Set(live.map((event) => event.id)).size === live.length, "a live event was delivered twice")
  const connects = seen.filter((event) => event.type === "server.connected").length
  check(connects === 2, `expected one resubscription (2 server.connected), saw ${connects}`)
  check(admitted(GAP).length <= 1, `${GAP} delivered ${admitted(GAP).length} times`)

  const settled = reads.length
  await sleep(1_500)
  check(reads.length === settled, `reads continued while the view was current: ${JSON.stringify(reads.slice(settled))}`)

  check(raw.transport.state === "established", `transport state was ${raw.transport.state}`)
  check(raw.transport.connectionEpoch === epoch, `connection epoch changed from ${epoch} to ${raw.transport.connectionEpoch}`)
  check(consumer!.client.connection.status() === "connected", `connection status was ${consumer!.client.connection.status()}`)
  check((await raw.health.get()).healthy === true, "health.get was not healthy")
  emit({
    phase: "resumed",
    cursor,
    gap: gap?.seq,
    watermark,
    reads,
    delivered: seen.filter((event) => event.type !== "session.interaction.changed").map((event) => [event.type, event.seq]),
  })
  emit({ phase: "done", ok: failures.length === 0, failures })
} catch (error: any) {
  failures.push(String(error?.stack ?? error))
  emit({ phase: "done", ok: false, failures })
} finally {
  app.renderer.destroy()
  raw.transport.close()
  process.exit(0)
}
