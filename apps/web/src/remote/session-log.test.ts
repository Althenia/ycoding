import { expect, test } from "bun:test"
import { storeTracksFixture } from "../../test/tracks-store"
import { recallReading } from "./presentation/cue-recall"
import { applyLogEvents, applyRecallEvent, createSessionView } from "./projection"

const limit = 20_000
const pageSize = 512

const recorded = (index: number) => ({
  type: "session.recall.recorded",
  data: {
    sessionID: "ses_a",
    key: `row_${index}`,
    trigger: "prompt",
    methods: ["bm25"],
    outcome: "injected",
    items: [{ kind: "memory", id: `facts/${index}`, stage: "injected", method: "bm25", reason: "seeded", source: { id: "seed", revision: "1" } }],
    elapsedMs: 3,
    injectedTokens: 12,
  },
})

const step = (index: number) => ({
  type: "session.lifecycle.recorded",
  data: { sessionID: "ses_a", step: index, decision: "recover", basis: "silent", recovery: false, recalled: true },
})

const cueDetected = (index: number) => ({
  type: "session.cue.detected",
  data: { sessionID: "ses_a", cueID: `cue_${index}`, kind: "tool_error", subject: `subject ${index}` },
})

const abstained = (index: number, cue: number) => ({
  type: "session.recall.recorded",
  data: { ...recorded(index).data, cueID: `cue_${cue}`, outcome: "abstained", items: [], injectedTokens: 0 },
})

const stamped = (row: { readonly type: string; readonly data: object }, created: number) => ({ ...row, id: `evt_${created}`, created })

async function open(rows: readonly { readonly type: string; readonly data: object }[], failAfter?: number, failBefore = Number.POSITIVE_INFINITY, failing: { on: boolean; silent?: boolean } = { on: true }) {
  const events = rows.map((row, seq) => ({ ...row, id: `evt_${seq}`, created: seq + 1, sourceEpoch: "fixture-source", durable: { aggregateID: "ses_a", seq, version: 1 } }))
  const reads: unknown[] = []
  const f = storeTracksFixture({ respond(request, dispatch, peer) {
    if (request.operation !== "session.log.read" || request.input?.recall !== true) return false
    const after = request.input.after
    reads.push(after)
    if (failing.on && failAfter !== undefined && typeof after === "number" && after >= failAfter && after < failBefore) {
      if (!failing.silent) peer.error(dispatch, "ycoding.v5.InvalidRequestError", { _tag: "InvalidRequestError", kind: "unavailable", ref: "fixture", message: "Log temporarily unavailable" })
      return true
    }
    const from = typeof after === "number" ? after + 1 : 0
    const items = events.slice(from, from + pageSize)
    peer.result(dispatch, { data: { items, watermark: events.length - 1, ...(from + pageSize < events.length ? { next: from + pageSize - 1 } : {}) } })
    return true
  } })
  const settled = async (done: () => boolean) => {
    for (let index = 0; index < 400 && !done(); index += 1) await f.advance(10)
  }
  return { ...f, reads, settled }
}

test("a Session above the log limit keeps its newest recall and lifecycle rows", async () => {
  const f = await open([...Array.from({ length: 5 }, (_, index) => step(index)), ...Array.from({ length: limit + 1 }, (_, index) => recorded(index))])
  try {
    await f.store.selectSession("ses_a")
    await f.settled(() => f.store.state().view?.recall?.entries.length === limit)
    const view = f.store.state().view
    expect(f.store.state().notice).toBeUndefined()
    expect(view?.recall?.entries).toHaveLength(limit)
    expect(view?.recall?.entries[0]?.key).toBe("row_1")
    expect(view?.recall?.entries.at(-1)?.key).toBe(`row_${limit}`)
    expect(view?.lifecycle?.entries).toHaveLength(5)
    expect(view?.messages.filter((message) => message.kind === "recall")).toHaveLength(limit)
    expect(view?.messages.filter((message) => message.kind === "lifecycle")).toHaveLength(5)
    expect(view?.recall?.leftOut).toBe(true)
  } finally { f.cleanup() }
}, 120_000)

test("a failed later log page keeps the rows already read and the Session stays usable", async () => {
  const f = await open(Array.from({ length: 1_100 }, (_, index) => recorded(index)), pageSize - 1)
  try {
    await f.store.selectSession("ses_a")
    await f.settled(() => (f.store.state().view?.recall?.entries.length ?? 0) > 0)
    expect(f.store.state().view?.recall?.entries).toHaveLength(pageSize)
    expect(f.store.state().live).toMatchObject({ sessionID: "ses_a", status: "live" })
    expect((await f.store.link.request({ deviceID: f.store.state().activeDeviceID!, generation: f.store.state().generation }, "session.interrupt", { sessionID: "ses_a" })).status).toBe("ok")
  } finally { f.cleanup() }
}, 60_000)

test("receipts that arrive while the log is loading are kept once", async () => {
  const f = await open([])
  try {
    await f.store.selectSession("ses_a")
    await f.settled(() => f.store.state().view !== undefined)
    const rows = Array.from({ length: 1_100 }, (_, seq) => ({ ...recorded(seq), id: `evt_${seq}`, created: seq + 1 }))
    const live = { ...recorded(9_999), id: "evt_live", created: 9_999 }
    const early = applyRecallEvent(applyRecallEvent(f.store.state().view!, rows.at(-1)), live)
    const loaded = applyLogEvents(early, rows)
    const keys = loaded.messages.flatMap((message) => (message.kind === "recall" ? [message.entry.key] : []))
    expect(keys).toHaveLength(1_101)
    expect(new Set(keys).size).toBe(1_101)
    expect(keys.at(-1)).toBe("row_9999")
    expect(loaded.recall?.leftOut).toBeUndefined()
  } finally { f.cleanup() }
}, 60_000)

test("the newest receipts arrive first and survive a failed older page", async () => {
  const count = 12_000
  const f = await open(Array.from({ length: count }, (_, index) => recorded(index)), 2_000, 6_000)
  try {
    await f.store.selectSession("ses_a")
    const keys = () => new Set(f.store.state().view?.recall?.entries.map((entry) => entry.key))
    await f.settled(() => keys().has(`row_${count - 1}`))
    expect(keys().size).toBeLessThan(3 * pageSize)
    await f.settled(() => keys().has("row_9000"))
    await f.advance(1_000)
    expect(keys().has("row_9000")).toBe(true)
    expect(keys().has(`row_${count - 1}`)).toBe(true)
    expect(keys().has("row_0")).toBe(true)
    expect(keys().has("row_3000")).toBe(false)
  } finally { f.cleanup() }
}, 60_000)

const cost = async (run: () => Promise<void> | void) => {
  const started = process.cpuUsage()
  await run()
  const spent = process.cpuUsage(started)
  return spent.user + spent.system
}

const growth = async (measure: (count: number) => Promise<number>) => {
  const quarter = Math.min(await measure(limit / 4), await measure(limit / 4), await measure(limit / 4))
  return Math.min(await measure(limit), await measure(limit)) / quarter
}

test("reading a full log stays linear", async () => {
  const folded = await growth(async (count) => {
    const rows = Array.from({ length: count }, (_, index) => ({ ...recorded(index), id: `evt_${index}`, created: index + 1 }))
    let entries = 0
    const spent = await cost(() => { entries = applyLogEvents(createSessionView("ses_a"), rows).recall?.entries.length ?? 0 })
    expect(entries).toBe(count)
    return spent
  })
  const read = await growth(async (count) => {
    const f = await open(Array.from({ length: count }, (_, index) => recorded(index)))
    try {
      const spent = await cost(async () => {
        await f.store.selectSession("ses_a")
        await f.settled(() => f.store.state().view?.recall?.entries.length === count)
      })
      expect(f.store.state().view?.recall?.entries).toHaveLength(count)
      return spent
    } finally { f.cleanup() }
  })
  expect(folded).toBeLessThan(9)
  expect(read).toBeLessThan(9)
}, 600_000)

test("a receipt in the newest window shows once its cue arrives from an older window", async () => {
  const count = 3_000
  const rows = Array.from({ length: count }, (_, index) => (index === 1_600 ? cueDetected(1) : index === count - 1 ? abstained(index, 1) : recorded(index)))
  const f = await open(rows)
  try {
    await f.store.selectSession("ses_a")
    const shown = () => f.store.state().view?.messages.find((message) => message.kind === "recall" && message.entry.key === `row_${count - 1}`)
    await f.settled(() => f.store.state().view?.recall?.entries.length === count - 1)
    expect(shown()).toMatchObject({ entry: { cue: { id: "cue_1", kind: "tool_error", subject: "subject 1" } } })
  } finally { f.cleanup() }
}, 60_000)

test("a receipt that arrives before its cue gets it", async () => {
  const f = await open([])
  try {
    await f.store.selectSession("ses_a")
    await f.settled(() => f.store.state().view !== undefined)
    const early = applyRecallEvent(f.store.state().view!, stamped(abstained(1, 1), 20))
    const view = applyRecallEvent(early, stamped(cueDetected(1), 10))
    expect(view.recall?.entries[0]?.cue).toEqual({ id: "cue_1", kind: "tool_error", subject: "subject 1" })
    expect(view.messages.find((message) => message.kind === "recall")).toMatchObject({ entry: { cue: { id: "cue_1" } } })
  } finally { f.cleanup() }
})

test("older cues above the limit never push out newer ones or strip a receipt", async () => {
  const f = await open([])
  try {
    await f.store.selectSession("ses_a")
    await f.settled(() => f.store.state().view !== undefined)
    const newer = applyRecallEvent(f.store.state().view!, stamped(cueDetected(1_000), 10_000))
    const receipt = applyRecallEvent(newer, stamped(abstained(1, 1_000), 10_001))
    const older = applyLogEvents(receipt, Array.from({ length: 300 }, (_, index) => stamped(cueDetected(index), index + 1)))
    const later = applyRecallEvent(older, stamped(abstained(2, 1_000), 10_002))
    expect(later.recall?.entries.map((entry) => entry.cue?.id)).toEqual(["cue_1000", "cue_1000"])
    const flooded = applyLogEvents(older, Array.from({ length: 300 }, (_, index) => stamped(cueDetected(index + 2_000), index + 20_000)))
    const reread = applyRecallEvent(flooded, stamped(abstained(1, 1_000), 10_001))
    expect(reread.recall?.entries[0]?.cue?.id).toBe("cue_1000")
  } finally { f.cleanup() }
})

test("every receipt of one large read keeps its cue", async () => {
  const f = await open([])
  try {
    await f.store.selectSession("ses_a")
    await f.settled(() => f.store.state().view !== undefined)
    const rows = [
      ...Array.from({ length: 300 }, (_, index) => stamped(cueDetected(index), index + 1)),
      ...Array.from({ length: 300 }, (_, index) => stamped(abstained(index, index), index + 1_000)),
    ]
    const view = applyLogEvents(f.store.state().view!, rows)
    expect(view.recall?.entries.filter((entry) => entry.cue !== undefined)).toHaveLength(300)
  } finally { f.cleanup() }
})

test("a failed older window is noted until a later read succeeds", async () => {
  const count = 3_000
  const failing = { on: true }
  const f = await open(Array.from({ length: count }, (_, index) => recorded(index)), 1_000, 2_000, failing)
  try {
    await f.store.selectSession("ses_a")
    await f.settled(() => f.store.state().view?.recall?.olderMissing === true)
    expect(f.store.state().view?.recall?.olderMissing).toBe(true)
    expect(f.store.state().view?.recall?.entries.some((entry) => entry.key === `row_${count - 1}`)).toBe(true)
    failing.on = false
    await f.store.selectSession("ses_a")
    await f.settled(() => f.store.state().view?.recall?.entries.length === count && f.store.state().view?.recall?.olderMissing === undefined)
    expect(f.store.state().view?.recall?.entries).toHaveLength(count)
    expect(f.store.state().view?.recall?.olderMissing).toBeUndefined()
  } finally { f.cleanup() }
}, 60_000)

const receiptRows = (count: number) => Array.from({ length: count }, (_, index) => recorded(index))
const newestRun = (entries: readonly { readonly key: string }[], count: number) =>
  Array.from({ length: entries.length }, (_, index) => `row_${count - entries.length + index}`)

test("a Session still reading older receipts lists an unbroken newest run and says it is loading", async () => {
  const count = 3_000
  const f = await open(receiptRows(count), 1_000, 2_000, { on: true, silent: true })
  try {
    await f.store.selectSession("ses_a")
    await f.settled(() => f.store.state().view?.recall?.entries.some((entry) => entry.key === `row_${count - 1}`) === true)
    await f.advance(1_000)
    const entries = f.store.state().view!.recall!.entries
    expect(entries.map((entry) => entry.key)).toEqual(newestRun(entries, count))
    expect(recallReading(f.store.state().view!.recall!)).toBe(`Still loading recalls · ${entries.length} so far`)
  } finally { f.cleanup() }
}, 60_000)

test("after a reconnect the listed receipts stay and the page says it is reading again until it has", async () => {
  const count = 3_000
  const failing = { on: false, silent: true }
  const f = await open(receiptRows(count), 1_000, 2_000, failing)
  try {
    await f.store.selectSession("ses_a")
    await f.settled(() => f.store.state().view?.recall?.whole === true)
    const before = f.reads.length
    failing.on = true
    f.sockets.at(-1)!.drop(1012, "EPOCH")
    for (let waited = 0; f.sockets.length === 1 && waited < 30_000; waited += 50) await f.advance(50)
    f.sockets.at(-1)!.open()
    await f.advance(10)
    for (let signal = 0; signal < 5; signal++) f.sockets.at(-1)!.control({ case: "status", value: { running: [], attention: [] } })
    await f.settled(() => f.reads.length > before + 1)
    await f.advance(1_000)
    expect(f.reads.length).toBeGreaterThan(before + 1)
    expect(f.store.state().view?.recall?.entries).toHaveLength(count)
    expect(recallReading(f.store.state().view!.recall!)).toBe(`Still loading recalls · ${count} so far`)
  } finally { f.cleanup() }
}, 60_000)

test("the loading note counts each recall once and leaves out the abstentions no client counts", async () => {
  const f = await open([])
  try {
    await f.store.selectSession("ses_a")
    await f.settled(() => f.store.state().view !== undefined)
    const rows = Array.from({ length: 3 }, (_, index) => [stamped(recorded(index), index * 2 + 1), stamped(abstained(index + 10, index), index * 2 + 2), stamped({ ...recorded(index + 20), data: { ...recorded(index + 20).data, outcome: "abstained", items: [], injectedTokens: 0 } }, index * 2 + 100)]).flat()
    const view = applyLogEvents({ ...f.store.state().view!, recall: undefined, messages: [] }, [...rows, ...rows])
    expect(view.recall?.entries).toHaveLength(9)
    expect(recallReading(view.recall!)).toBe("Still loading recalls · 3 so far")
  } finally { f.cleanup() }
})

test("the loading note counts a restored recall, whose sources the page lists", async () => {
  const f = await open([])
  try {
    await f.store.selectSession("ses_a")
    await f.settled(() => f.store.state().view !== undefined)
    const restored = { ...recorded(3), data: { ...recorded(3).data, outcome: "restored" } }
    const rows = [recorded(0), recorded(1), recorded(2), restored].map((row, index) => stamped(row, index + 1))
    const view = applyLogEvents({ ...f.store.state().view!, recall: undefined, messages: [] }, rows)
    expect(recallReading(view.recall!)).toBe("Still loading recalls · 4 so far")
  } finally { f.cleanup() }
})
