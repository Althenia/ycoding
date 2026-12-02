import { writeSync } from "node:fs"
import { make } from "../../../../../../packages/client/src/v5/index.js"
import { followFamily } from "../../../../../../packages/cli/src/commands/handlers/decision/follow.js"

const SESSION = "ses_interrupt"
const STALL_MS = 8_000
const url = process.argv[2]
const GAP = process.argv[3]!
const CURSOR_INPUT = `${GAP}_cursor`
if (!url) throw new Error("usage: decision-follow.ts <http://host:port>")

const failures: string[] = []
const check = (condition: boolean, message: string) => {
  if (!condition) failures.push(message)
}
const emit = (value: Record<string, unknown>) => writeSync(1, JSON.stringify(value) + "\n")
const sleep = (ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms))
const until = async (label: string, done: () => boolean, ms = 20_000) => {
  const deadline = Date.now() + ms
  while (!done()) {
    if (Date.now() > deadline) throw new Error(`timed out: ${label}`)
    await sleep(10)
  }
}

const client = make({ endpoint: { url }, budgets: { eventWindowBytes: 64 * 1024 } })

type Call = { path: string; input: any }
const calls: Call[] = []
const rejections: { stream: number; status: string; callsBefore: number }[] = []
let streams = 0

const observed = (target: any, path: string[]): any =>
  new Proxy(target, {
    get(owner, key) {
      const value = owner[key]
      if (typeof key === "symbol") return value
      const next = [...path, key]
      const name = next.join(".")
      if (name === "event.subscribe")
        return (options: any) => {
          const inner = value.call(owner, options)[Symbol.asyncIterator]()
          const stream = ++streams
          return {
            [Symbol.asyncIterator]: () => ({
              next: () =>
                inner.next().catch((error: any) => {
                  rejections.push({ stream, status: String(error?.status), callsBefore: calls.length })
                  throw error
                }),
              return: (arg?: unknown) => inner.return?.(arg) ?? Promise.resolve({ done: true, value: undefined }),
            }),
          }
        }
      if (typeof value === "function")
        return (...args: any[]) => {
          calls.push({ path: name, input: args[0] })
          return value.apply(owner, args)
        }
      if (typeof value === "object" && value !== null) return observed(value, next)
      return value
    },
  })

const watched = observed(client, [])

type Receipt = { kind: string; sessionID: string; id?: string; seq?: number; type?: string }
const receipts: Receipt[] = []
const durable = () => receipts.filter((receipt) => receipt.kind === "durable" && receipt.sessionID === SESSION)
const readies = () => receipts.filter((receipt) => receipt.kind === "ready").length
let saved: any
const controller = new AbortController()
let followError: any

try {
  const base = (await client.session.snapshot({ sessionID: SESSION, limit: 1 })).watermark.seq
  const epoch = client.transport.connectionEpoch
  const state = { version: 1, rootSessionID: SESSION, server: "a".repeat(64), cursors: [], pending: [], seen: [], requestSeen: [], terminalSeen: [] }
  const running = followFamily(watched, {
    state: state as any,
    signal: controller.signal,
    heartbeatSeconds: 3600,
    save: async (next) => {
      saved = structuredClone(next)
    },
    emit: async (receipt) => {
      receipts.push(receipt as Receipt)
    },
  }).catch((error: any) => {
    followError = error
  })

  await until("first ready", () => readies() >= 1 || followError !== undefined)
  check(followError === undefined, `follow failed before the stall: ${followError?.message}`)
  await client.session.prompt({ sessionID: SESSION, id: CURSOR_INPUT, text: "event probe", delivery: "queue", resume: false } as any)
  await until("first durable receipt", () => durable().some((receipt) => receipt.type === "session.input.admitted"))
  await until("cursor saved", () => saved?.cursors?.some((cursor: any) => cursor.sessionID === SESSION && cursor.after !== undefined))
  await sleep(300)
  const cursor = durable().at(-1)!.seq!
  check(base === undefined || cursor > base, `cursor ${cursor} did not move past the baseline ${base}`)
  emit({ phase: "subscribed", epoch, state: client.transport.state, cursor })
  emit({ phase: "ready", survivors: 1 })
  emit({ phase: "stalling", stallMs: STALL_MS })
  Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, STALL_MS)

  await until("loss signal observed", () => rejections.length > 0 || followError !== undefined)
  check(rejections.length === 1 && rejections[0].status === "resync", `event.subscribe rejections: ${JSON.stringify(rejections)}`)
  const mark = rejections[0]?.callsBefore ?? calls.length
  await until("follow recovered", () => readies() >= 2 || followError !== undefined, 30_000)
  check(followError === undefined, `follow failed after the loss signal: ${followError?.message}`)
  await until("gap event delivered", () => durable().some((receipt) => receipt.type === "session.input.admitted" && receipt.seq! > cursor) || followError !== undefined)
  await sleep(500)

  const resumes = calls.slice(mark).filter((call) => call.path === "session.log")
  check(resumes.length === 1, `expected one session.log resume after the loss signal, saw ${resumes.length}: ${JSON.stringify(resumes)}`)
  const delivered = durable().map((receipt) => receipt.seq!)
  const resume = resumes[0]
  check(
    resume !== undefined && resume.input.sessionID === SESSION && resume.input.after !== undefined && delivered.includes(resume.input.after),
    `resume did not start from a delivered durable cursor: ${JSON.stringify(resume?.input)} delivered ${delivered}`,
  )
  check(streams === 2, `expected two event.subscribe streams, saw ${streams}`)

  const truth: any[] = []
  for await (const item of client.session.log({ sessionID: SESSION, after: cursor, follow: false })) if (item.type !== "log.synced") truth.push(item)
  const material = /^session\.(execution\.(started|succeeded|failed|interrupted)|step\.(started|ended|failed)|input\.(admitted|promoted|consumed|rejected)|work\.completed|task\.updated|shell\.(started|ended)|review\.(deferred|decided|withdrawn|consumed))$/
  const expected = truth.filter((item) => material.test(item.type)).map((item) => item.durable.seq)
  const after = durable().filter((receipt) => receipt.seq! > cursor).map((receipt) => receipt.seq!)
  check(JSON.stringify(after) === JSON.stringify(expected), `durable receipts after the cursor ${cursor} were ${after}, expected ${expected}`)
  check(new Set(delivered).size === delivered.length && delivered.every((seq, index) => index === 0 || seq > delivered[index - 1]), `durable receipts not strictly increasing: ${delivered}`)
  const gap = truth.filter((item) => item.type === "session.input.admitted" && item.data.inputID === GAP)
  check(gap.length === 1, `the gap prompt appears ${gap.length} times in the log`)
  check(durable().filter((receipt) => receipt.type === "session.input.admitted" && receipt.seq === gap[0]?.durable.seq).length === 1, "the gap prompt was not delivered exactly once")
  check(saved.cursors.find((entry: any) => entry.sessionID === SESSION)?.after === delivered.at(-1), `saved cursor ${JSON.stringify(saved.cursors)} is not the last delivered sequence ${delivered.at(-1)}`)

  const settled = calls.length
  await sleep(2_000)
  const idle = calls.slice(settled)
  check(idle.length === 0, `reads while views were current: ${JSON.stringify(idle.map((call) => call.path))}`)

  check(client.transport.state === "established", `transport state was ${client.transport.state}`)
  check(client.transport.connectionEpoch === epoch, `connection epoch changed from ${epoch} to ${client.transport.connectionEpoch}`)
  check((await client.health.get()).healthy === true, "health.get after the loss was not healthy")
  emit({ phase: "resumed", rejections, resumes, delivered, expected, streams, idleCalls: idle.length })

  controller.abort()
  await running
  check(followError === undefined, `follow failed on shutdown: ${followError?.message}`)
  emit({ phase: "done", ok: failures.length === 0, failures })
} catch (error: any) {
  failures.push(String(error?.stack ?? error))
  emit({ phase: "done", ok: false, failures })
} finally {
  controller.abort()
  client.transport.close()
  process.exit(0)
}
