import { beforeEach, expect, test } from "bun:test"
import { applyScenarioEntry, encodeScenarioContent, scenarioEntries, type ScenarioEntry, type ScenarioIndex, type ScenarioKey } from "../../scenario-sync"

const stored = new Map<string, string>()
Object.assign(globalThis, { localStorage: { getItem: (key: string) => stored.get(key) ?? null, setItem: (key: string, value: string) => void stored.set(key, value) } })
const state = await import("./block-state")
const saved = await import("./scenario-saved")

const key: ScenarioKey = { messageID: "msg_lens", part: 0, blockID: "lens" }
const scope = "acct/dev/ses/msg_lens/0/lens"
const entry = (id: string, stop: number, extra: Partial<ScenarioEntry> = {}): ScenarioEntry => ({
  id, action: "save", label: `Scenario ${id}`, revision: 1, created: 1,
  content: encodeScenarioContent({ values: { stop }, inputs: [], result: { id: "light", label: "Light intake", value: "x" } }), ...extra,
})

beforeEach(() => state.updateBlock(scope, { values: { stop: 4 }, history: [], selected: "iris" }))

test("a saved entry keeps the Session's id and the revision it was saved at, whatever revision the block has now", () => {
  const index = applyScenarioEntry(undefined, key, entry("scn_a", 13, { revision: 1 }), 1, "scn_a")
  const [first] = saved.savedList(scenarioEntries(index, key))
  expect(first).toMatchObject({ id: "scn_a", revision: 1, values: { stop: 13 } })
})

test("a restore from another client appears once beside its source, labelled from it and keeping the source revision", () => {
  const first = applyScenarioEntry(undefined, key, entry("scn_a", 13), 1, "scn_a")
  const restored = applyScenarioEntry(first, key, entry("scn_b", 13, { action: "restore", from: "scn_a", label: "Restored" }), 2, "scn_b")
  const again = applyScenarioEntry(restored, key, entry("scn_b", 13, { action: "restore", from: "scn_a", label: "Restored" }), 2, "scn_b")
  const list = saved.savedList(scenarioEntries(again, key))
  expect(list.map(item => item.id)).toEqual(["scn_a", "scn_b"])
  expect(list[1]).toMatchObject({ label: "Restored Scenario scn_a", from: "scn_a", revision: 1 })
})

test("an entry whose content cannot be read is left out instead of shown with invented values", () => {
  const broken: ScenarioIndex = applyScenarioEntry(undefined, key, { ...entry("scn_x", 1), content: "{" }, 1)
  expect(saved.savedList(scenarioEntries(broken, key))).toEqual([])
})

test("a restore the Session confirms makes the snapshot's values live on this Session", async () => {
  const [snapshot] = saved.savedList([entry("scn_a", 13)])
  expect(await saved.restoreInto(scope, snapshot!, async () => "saved")).toBe("saved")
  expect(state.blockState(scope)).toMatchObject({ values: { stop: 13 }, selected: "iris" })
  expect(state.blockState(scope).history.at(-1)).toMatchObject({ stop: 4 })
})

test("a late reply after the Session or connection changed adopts nothing, and neither do conflicts or failures", async () => {
  const [snapshot] = saved.savedList([entry("scn_a", 13)])
  for (const outcome of ["stale", "conflict", "offline", "unknown", "failed", "count"] as const) {
    state.updateBlock(scope, { values: { stop: 4 }, history: [] })
    expect(await saved.restoreInto(scope, snapshot!, async () => outcome)).toBe(outcome)
    expect(state.blockState(scope)).toMatchObject({ values: { stop: 4 } })
    expect(state.blockState(scope).history).toEqual([])
  }
})

test("restoreInto returns failed and leaves live state intact when scene snapshot is malformed", async () => {
  state.updateBlock(scope, { values: { stop: 4 }, selected: "iris", hidden: ["rim"], isolated: true, explode: 0.6, history: [] })
  const malformed = { id: "scn_bad", label: "Bad", revision: 1, values: { stop: 11 }, explode: 2, inputs: [] }
  expect(await saved.restoreInto(scope, malformed, async () => "saved")).toBe("failed")
  expect(state.blockState(scope)).toMatchObject({ values: { stop: 4 }, selected: "iris", hidden: ["rim"], isolated: true, explode: 0.6, history: [] })
})
