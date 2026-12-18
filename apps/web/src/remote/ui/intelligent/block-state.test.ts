import { beforeEach, expect, test } from "bun:test"

const stored = new Map<string, string>()
const refusing = { value: false }
const writes = { count: 0 }
Object.assign(globalThis, {
  localStorage: {
    getItem: (key: string) => stored.get(key) ?? null,
    setItem: (key: string, value: string) => {
      if (refusing.value) throw new Error("QuotaExceededError")
      writes.count++
      stored.set(key, value)
    },
  },
})
const state = await import("./block-state")

beforeEach(() => {
  stored.clear()
  refusing.value = false
})

const entry = (index: number, size: number) => ({
  id: `cooler#${index}`, label: `Scenario ${index}`, values: { power: index }, revision: 1,
  inputs: [{ id: "note", label: "Note", text: "x".repeat(size) }], result: { id: "temp", label: "CPU temperature", value: `${index}.0 °C`, amount: index },
})

test("saves past the byte budget are refused and leave the stored list unchanged", () => {
  const scope = "acct/dev/ses/msg_bytes/0/cooler"
  const outcomes = Array.from({ length: 12 }, (_, index) => state.saveScenario(scope, entry(index + 1, 2_000)))
  expect(outcomes).toEqual(["saved", "saved", "saved", "saved", "saved", "saved", "saved", "bytes", "bytes", "bytes", "bytes", "bytes"])
  const persisted = JSON.parse(stored.get("ycoding.remote.answer-state.v1")!)[scope].saved
  expect(persisted.map((item: { id: string }) => item.id)).toEqual(["cooler#1", "cooler#2", "cooler#3", "cooler#4", "cooler#5", "cooler#6", "cooler#7"])
  expect(new TextEncoder().encode(JSON.stringify(persisted)).length).toBeLessThanOrEqual(16_384)
  expect(state.saveScenario(scope, entry(13, 10))).toBe("saved")
})

test("the count budget applies before the byte budget and a refused write keeps nothing", () => {
  const scope = "acct/dev/ses/msg_count/0/cooler"
  const outcomes = Array.from({ length: 25 }, (_, index) => state.saveScenario(scope, entry(index + 1, 0)))
  expect(outcomes.filter(outcome => outcome === "saved")).toHaveLength(24)
  expect(outcomes.at(-1)).toBe("count")

  const other = "acct/dev/ses/msg_refused/0/cooler"
  refusing.value = true
  expect(state.saveScenario(other, entry(1, 0))).toBe("storage")
  expect(state.blockState(other).saved).toEqual([])
})

test("a 60-tick slider drag stores nothing per tick and writes once after it settles", async () => {
  const scope = "acct/dev/ses/msg_drag/0/cooler"
  writes.count = 0
  for (let tick = 0; tick < 60; tick++) state.updateBlock(scope, { values: { power: tick } }, true)
  expect(writes.count).toBe(0)
  await Bun.sleep(300)
  expect(writes.count).toBe(1)
  expect(JSON.parse(stored.get("ycoding.remote.answer-state.v1")!)[scope].values).toEqual({ power: 59 })
})
