import { expect, test } from "bun:test"
import { foldRecallEvents, recallVisible } from "../presentation/cue-recall"
import { promptMapRows, recallPage } from "./session-tool-pages"

test("the prompt map lists delivered prompts as numbered turns", () => {
  const rows = promptMapRows([
    { kind: "user", id: "msg_1", text: "Release planning\nmore detail", state: "consumed", delivery: "steer", created: 1 },
    { kind: "assistant", id: "msg_2", created: 2, parts: [] },
    { kind: "user", id: "msg_3", text: "Queued", state: "pending", delivery: "queue", created: 3 },
    { kind: "user", id: "msg_4", text: "Voice previews", state: "consumed", delivery: "steer", created: 4 },
  ] as unknown as Parameters<typeof promptMapRows>[0])
  expect(rows).toEqual([
    { id: "msg_1", title: "Release planning", turn: 1 },
    { id: "msg_4", title: "Voice previews", turn: 2 },
  ])
})

test("the recall view says why nothing was shown", () => {
  const entry = foldRecallEvents([
    { type: "session.recall.recorded", id: "recall_none", created: 20, data: { sessionID: "ses_a", key: "none", trigger: "prompt", methods: [], outcome: "abstained", abstention: "below_threshold", items: [], elapsedMs: 2, injectedTokens: 0 } },
  ]).entries[0]!
  expect(recallPage([entry]).rows.map((row) => row.title)).toEqual(["Nothing shown: too little evidence"])
  expect(recallVisible(entry)).toBe(false)
})

test("the newest and older Cue & Recall pages keep recorded passage evidence on its original source after refolding", () => {
  const history = Array.from({ length: 201 }, (_, i) => ({
    type: "session.recall.recorded", id: `receipt_${i}`, created: i,
    data: { sessionID: "ses_a", key: `k_${i}`, trigger: "prompt", methods: ["bm25"], outcome: "injected", elapsedMs: 1, injectedTokens: 3,
      items: [{ kind: "memory", id: `facts/${i}`, stage: "injected", method: "bm25", source: { id: "seed", revision: "1" },
        scores: i === 0 ? { bm25: 0, bm25Rank: 19, startByte: 2, endByte: 13, chunk: "08".repeat(32), digest: "dc".repeat(32), decision: "skipped" } : { rank: 0 } }] },
  }))
  const newest = recallPage(foldRecallEvents(history).entries)
  expect(newest.rows).toHaveLength(200)
  expect(newest.rows.some(row => row.rows.some(field => field.label === "source ranks"))).toBe(false)
  const reopened = foldRecallEvents([...history, ...history]).entries
  expect(newest.older).toBeDefined()
  const older = recallPage(reopened, newest.older)
  expect(older.rows.map(row => row.title)).toEqual(["memory facts/0"])
  expect(older.rows[0]!.rows).toContainEqual({ label: "source ranks", value: "BM25 19" })
  expect(older.rows[0]!.rows).toContainEqual({ label: "UTF-8 bytes", value: "[2, 13)" })
  expect(older.rows[0]!.rows).toContainEqual({ label: "digest", value: "dc".repeat(32) })
  expect(older.rows[0]!.rows).toContainEqual({ label: "route", value: "skipped" })
  expect(older.newer).toBeDefined()
  expect(recallPage(reopened, older.newer)).toEqual(newest)
})

test("the recall view of a long Session reaches every source from either end, also after a reload", () => {
  const messages = (count: number) => Array.from({ length: count }, (_, index) => {
    const id = `recall_${String(index).padStart(4, "0")}`
    const entry = foldRecallEvents([
      { type: "session.recall.recorded", id, created: 100 + index, data: { sessionID: "ses_a", key: id, trigger: "prompt", methods: ["bm25"], outcome: "injected", items: ["a", "b", "c"].map((part) => ({ kind: "memory", id: `facts/${index}${part}`, stage: "injected", method: "bm25", source: { id: "seed", revision: "1" } })), elapsedMs: 1, injectedTokens: 1 } },
    ]).entries[0]!
    return entry
  })
  const long = messages(650)
  const titles = (page: ReturnType<typeof recallPage>) => page.rows.map((row) => row.title)
  const all = long.flatMap((message) => titles(recallPage([message])))
  expect(all).toHaveLength(1950)

  const newest = recallPage(long)
  expect(titles(newest)).toEqual(all.slice(-200))
  expect(newest.newer).toBeUndefined()

  const oldest = recallPage(long, "oldest")
  expect(titles(oldest)).toEqual(all.slice(0, 200))
  expect(oldest.older).toBeUndefined()

  const forward = [titles(oldest)]
  for (let next = oldest.newer; next; ) {
    const page = recallPage(long, next)
    forward.push(titles(page))
    next = page.newer
  }
  expect(forward.flat()).toEqual(all)

  const backward = [titles(newest)]
  for (let next = newest.older; next; ) {
    const page = recallPage(long, next)
    backward.unshift(titles(page))
    next = page.older
  }
  expect(backward.flat()).toEqual(all)

  const held = newest.older!
  expect(titles(recallPage(messages(650), held))).toEqual(all.slice(-400, -200))
  expect(titles(recallPage(messages(651), held))).toEqual(all.slice(-400, -200))
})

test("Side chats keeps paging and creation under More, leaving parent, replies and Send on the page", async () => {
  const source = await Bun.file(new URL("./session-tool-pages.tsx", import.meta.url)).text()
  const page = source.slice(source.indexOf("export function SideChatsPage"))
  const more = page.slice(page.indexOf('<details class="preferences__more"><summary>More</summary>'), page.indexOf("</details>"))
  expect(more).toContain("Load older")
  expect(more).toContain("New side chat")
})
