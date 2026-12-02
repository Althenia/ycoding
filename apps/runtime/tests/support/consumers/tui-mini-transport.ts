import { writeSync } from "node:fs"
import { make } from "../../../../../../packages/client/src/v5/index.js"
import { createSessionTransport } from "../../../../../../packages/tui/src/mini/stream.transport.js"
import { createFooterApiFixture } from "../../../../../../packages/tui/test/mini/fixture/footer-api.js"

const SESSION = "ses_interrupt"
const STALL_MS = 8_000
const url = process.argv[2]
const GAP = process.argv[3]!
if (!url) throw new Error("usage: tui-mini-transport.ts <http://host:port>")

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

type Read = { kind: "snapshot" | "log"; after?: number; watermark?: number; phase: string }
type Seen = { id: string; type: string; seq?: number; inputID?: string }

const raw = make({ endpoint: { url }, budgets: { eventWindowBytes: 64 * 1024 } })
const reads: Read[] = []
let phase = "boot"
const counted = {
  ...raw,
  session: new Proxy(raw.session, {
    get(target, key) {
      const value = (target as any)[key]
      if (key !== "snapshot") return value
      return (input: any, options: any) => {
        if (input?.sessionID !== SESSION) return value.call(target, input, options)
        const read: Read = { kind: "snapshot", phase }
        reads.push(read)
        return value.call(target, input, options).then((result: any) => {
          read.watermark = result.watermark.seq
          return result
        })
      }
    },
  }),
}

const seen: Seen[] = []
const trace = {
  write(type: string, data?: any) {
    if (type !== "recv.event" || !data) return
    seen.push({
      id: data.id,
      type: data.type,
      seq: data.durable?.seq,
      inputID: data.type === "session.input.admitted" ? data.data?.inputID : undefined,
    })
  },
}
const admitted = (inputID: string) => seen.filter((event) => event.inputID === inputID && event.seq !== undefined)
const prompt = (id: string) =>
  raw.session.prompt({ sessionID: SESSION, id, text: `mini ${id}`, delivery: "queue", resume: false } as any)

const ui = createFooterApiFixture()
let transport: Awaited<ReturnType<typeof createSessionTransport>> | undefined

try {
  transport = await createSessionTransport({
    sdk: counted as any,
    sessionID: SESSION,
    thinking: false,
    footer: ui.api,
    trace,
  })
  const epoch = raw.transport.connectionEpoch

  await prompt("msg_tsmini_1")
  await until("first durable event delivered", () => admitted("msg_tsmini_1").length === 1)
  const cursor = admitted("msg_tsmini_1")[0].seq!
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
      resume.kind === "log" ? resume.after === cursor : (resume.watermark ?? -1) >= gap.seq,
      `the resume read did not cover ${GAP} (seq ${gap.seq}) from cursor ${cursor}: ${JSON.stringify(resume)}`,
    )
  }

  const durable = seen.filter((event) => event.seq !== undefined)
  check(
    durable.every((event, position) => position === 0 || event.seq! > durable[position - 1].seq!),
    `delivered durable sequences are not strictly increasing: ${durable.map((event) => event.seq)}`,
  )
  check(new Set(seen.map((event) => event.id)).size === seen.length, "a live event was delivered twice")
  check(admitted(GAP).length <= 1, `${GAP} delivered ${admitted(GAP).length} times`)
  const userRows = ui.commits.filter((commit) => commit.kind === "user" && commit.messageID)
  check(
    new Set(userRows.map((commit) => commit.messageID)).size === userRows.length,
    `a user row was printed twice: ${userRows.map((commit) => commit.messageID)}`,
  )

  const settled = reads.length
  await sleep(1_500)
  check(reads.length === settled, `reads continued while the view was current: ${JSON.stringify(reads.slice(settled))}`)

  check(raw.transport.state === "established", `transport state was ${raw.transport.state}`)
  check(raw.transport.connectionEpoch === epoch, `connection epoch changed from ${epoch} to ${raw.transport.connectionEpoch}`)
  check((await raw.health.get()).healthy === true, "health.get was not healthy")
  emit({ phase: "resumed", cursor, gap: gap?.seq, reads, delivered: seen.map((event) => [event.type, event.seq]) })
  emit({ phase: "done", ok: failures.length === 0, failures })
} catch (error: any) {
  failures.push(String(error?.stack ?? error))
  emit({ phase: "done", ok: false, failures })
} finally {
  await transport?.close().catch(() => undefined)
  raw.transport.close()
  process.exit(0)
}
