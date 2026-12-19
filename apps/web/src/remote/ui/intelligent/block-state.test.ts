import { beforeEach, expect, test } from "bun:test"

const KEY = "ycoding.remote.answer-state.v1"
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
const legacy = "acct/dev/ses/msg_old/0/cooler"
stored.set(KEY, JSON.stringify({ [legacy]: { values: { power: 80 }, selected: "plate", saved: [{ id: "cooler#1", label: "Scenario 1", values: { power: 80 }, revision: 1, inputs: [] }] } }))
const load = (tag: string): Promise<typeof import("./block-state")> => import(`./block-state.ts?${tag}`)
const state = await load("block-state-test")

beforeEach(() => { refusing.value = false })

test("a stored legacy saved list stays out of the live state, is kept recoverably in its own entry after edits and is never part of what a view reads", () => {
  expect(state.blockState(legacy)).toMatchObject({ values: { power: 80 }, selected: "plate" })
  expect("saved" in state.blockState(legacy)).toBe(false)
  expect(state.commitBlock(legacy, { values: { power: 81 } })).toBe(true)
  expect(state.commitBlock("acct/dev/ses/msg_new/0/cooler", { values: { power: 10 } })).toBe(true)
  expect(Object.keys(JSON.parse(stored.get(KEY)!)[legacy]).sort()).toEqual(["selected", "values"])
  expect(JSON.parse(stored.get(state.LEGACY_SAVED_KEY)!)[legacy]).toEqual([{ id: "cooler#1", label: "Scenario 1", values: { power: 80 }, revision: 1, inputs: [] }])
  expect(state.legacySaved(legacy)).toHaveLength(1)
  expect(state.legacySaved("acct/dev/ses/msg_new/0/cooler")).toEqual([])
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

test("a scene view's initial selection is applied once to a block with no stored state, a later clear persists and a reload does not restore it", async () => {
  const scope = "acct/dev/ses/msg_seed/0/lens"
  state.seedSelection(scope, "iris")
  expect(state.blockState(scope).selected).toBe("iris")
  state.updateBlock(scope, { selected: undefined }, true)
  state.seedSelection(scope, "iris")
  expect(state.blockState(scope).selected).toBeUndefined()
  state.commitBlock(scope, {})
  const reloaded = await load("block-state-seed-reload")
  reloaded.seedSelection(scope, "iris")
  expect(reloaded.blockState(scope).selected).toBeUndefined()
  reloaded.seedSelection("acct/dev/ses/msg_seed/0/other", "iris")
  expect(reloaded.blockState("acct/dev/ses/msg_seed/0/other").selected).toBe("iris")
})

test("a block that already carries values still takes the scene's initial selection once", () => {
  const scope = "acct/dev/ses/msg_seed/0/carried"
  state.updateBlock(scope, { values: { stop: 7 } }, true)
  state.seedSelection(scope, "iris")
  expect(state.blockState(scope)).toMatchObject({ selected: "iris", values: { stop: 7 } })
})
