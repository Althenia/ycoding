import { writeSync } from "node:fs"
import { make } from "../../../../../../packages/client/src/v5/index.js"
import { watchSession } from "../../../../../../packages/cli/src/commands/handlers/decision/watch.js"

const SESSION = "ses_interrupt"
const STALL_MS = 8_000
const url = process.argv[2]
const GAP = process.argv[3]!
const CURSOR_INPUT = `${GAP}_cursor`
if (!url) throw new Error("usage: decision-watch.ts <http://host:port>")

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
type Yield = { call: number; seq?: number; synced?: number; inputID?: string }
const calls: Call[] = []
const yielded: Yield[] = []
const rejections: { stream: number; status: string; callsBefore: number }[] = []
const connected: number[] = []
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
                inner.next().then(
                  (result: any) => {
                    if (!result.done && result.value.type === "server.connected") connected.push(stream)
                    return result
                  },
                  (error: any) => {
                    rejections.push({ stream, status: String(error?.status), callsBefore: calls.length })
                    throw error
                  },
                ),
              return: (arg?: unknown) => inner.return?.(arg) ?? Promise.resolve({ done: true, value: undefined }),
            }),
          }
        }
      if (name === "session.log")
        return (input: any, options: any) => {
          const call = calls.length
          calls.push({ path: name, input })
          const inner = value.call(owner, input, options)[Symbol.asyncIterator]()
          return {
            [Symbol.asyncIterator]: () => ({
              next: () =>
                inner.next().then((result: any) => {
                  if (!result.done) {
                    const item = result.value
                    yielded.push(
                      item.type === "log.synced"
                        ? { call, synced: item.seq }
                        : { call, seq: item.durable?.seq, inputID: item.type === "session.input.admitted" ? item.data?.inputID : undefined },
                    )
                  }
                  return result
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
const controller = new AbortController()
let outcome: any
let watchError: any

try {
  const base = (await client.session.snapshot({ sessionID: SESSION, limit: 1 })).watermark.seq ?? -1
  const epoch = client.transport.connectionEpoch
  const running = watchSession(
    watched,
    { sessionID: SESSION, family: false, timeout: 120, standalone: false, json: true },
    controller.signal,
  ).then(
    (result) => {
      outcome = result
    },
    (error: any) => {
      watchError = error
    },
  )

  await until("subscribed and evaluated", () => connected.length >= 1 && calls.some((call) => call.path === "decision.list"))
  await sleep(1_000)
  await client.session.prompt({ sessionID: SESSION, id: CURSOR_INPUT, text: "event probe", delivery: "queue", resume: false } as any)
  await until("durable event read from the log", () => yielded.some((item) => item.inputID === CURSOR_INPUT) || watchError !== undefined)
  await sleep(500)
  check(watchError === undefined, `watch failed before the stall: ${watchError?.message}`)
  emit({ phase: "subscribed", epoch, state: client.transport.state, base })
  emit({ phase: "ready", survivors: 0 })
  emit({ phase: "stalling", stallMs: STALL_MS })
  Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, STALL_MS)

  await until("loss signal observed", () => rejections.length > 0 || watchError !== undefined)
  check(rejections.length === 1 && rejections[0].status === "resync", `event.subscribe rejections: ${JSON.stringify(rejections)}`)
  const mark = rejections[0]?.callsBefore ?? calls.length
  await until("resubscribed", () => connected.length >= 2 || watchError !== undefined, 30_000)
  check(watchError === undefined, `watch failed after the loss signal: ${watchError?.message}`)
  await sleep(1_000)

  const resumes = calls.slice(mark).filter((call) => call.path === "session.log")
  check(resumes.length === 1, `expected one session.log resume after the loss signal, saw ${resumes.length}: ${JSON.stringify(resumes)}`)
  const resumeIndex = calls.slice(mark).findIndex((call) => call.path === "session.log") + mark
  const seen = yielded.filter((item) => item.call < resumeIndex)
  const cursor = Math.max(base, ...seen.map((item) => item.seq ?? item.synced ?? -1))
  check(
    resumes[0]?.input.sessionID === SESSION && resumes[0]?.input.after === cursor && resumes[0]?.input.follow === false,
    `resume did not start from the consumer cursor ${cursor}: ${JSON.stringify(resumes[0]?.input)}`,
  )
  check(streams === 2, `expected two event.subscribe streams, saw ${streams}`)

  const durable = yielded.filter((item) => item.seq !== undefined).map((item) => item.seq!)
  check(new Set(durable).size === durable.length, `a durable event was read twice: ${durable}`)
  check(durable.every((seq, index) => index === 0 || seq === durable[index - 1] + 1), `durable reads are not contiguous: ${durable}`)
  check(yielded.filter((item) => item.inputID === GAP).length === 1, `the gap prompt was read ${yielded.filter((item) => item.inputID === GAP).length} times`)
  check(yielded.filter((item) => item.inputID === CURSOR_INPUT).length === 1, "the cursor prompt was read more than once")

  const settled = calls.length
  await sleep(2_000)
  const idle = calls.slice(settled)
  check(idle.length === 0, `reads while views were current: ${JSON.stringify(idle.map((call) => call.path))}`)

  check(client.transport.state === "established", `transport state was ${client.transport.state}`)
  check(client.transport.connectionEpoch === epoch, `connection epoch changed from ${epoch} to ${client.transport.connectionEpoch}`)
  check((await client.health.get()).healthy === true, "health.get after the loss was not healthy")
  emit({ phase: "resumed", rejections, resumes, cursor, durable, streams, idleCalls: idle.length })

  controller.abort()
  await running
  emit({ phase: "done", ok: failures.length === 0, failures })
} catch (error: any) {
  failures.push(String(error?.stack ?? error))
  emit({ phase: "done", ok: false, failures })
} finally {
  controller.abort()
  client.transport.close()
  process.exit(0)
}
