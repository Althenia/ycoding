import { afterAll, beforeEach, expect, test } from "bun:test"
import { encodeScenarioContent, type ScenarioEntry } from "../../scenario-sync"

const disk = new Map<string, string>()
let refuse = false
const original = { localStorage: globalThis.localStorage }
Object.assign(globalThis, {
  localStorage: {
    getItem: (key: string) => disk.get(key) ?? null,
    setItem: (key: string, value: string) => {
      if (refuse) throw new Error("QuotaExceededError")
      disk.set(key, value)
    },
  },
})
afterAll(() => Object.assign(globalThis, original))

const load = (tag: string): Promise<typeof import("./block-state")> => import(`./block-state.ts?${tag}`)
const state = await import("./block-state")
const history = await import("./history")
const saved = await import("./scenario-saved")

const scope = "acct/dev/ses_r07/msg_1/0/lens"

beforeEach(() => {
  disk.clear()
  refuse = false
  state.updateBlock(scope, { values: { stop: 4 }, selected: "iris", history: [], viewing: undefined })
})

test("explicit null selection clears the active selection on restore while omitted selection preserves it", () => {
  const nullEntry: ScenarioEntry = {
    id: "scn_empty",
    action: "save",
    label: "Empty selection",
    revision: 1,
    created: 1,
    content: JSON.stringify({ values: { stop: 13 }, selected: null, inputs: [] }),
  }
  const decodedNull = saved.toSaved(nullEntry)
  expect(decodedNull).toBeDefined()
  history.adoptSnapshot(scope, decodedNull!)
  expect(state.blockState(scope).values).toMatchObject({ stop: 13 })
  expect(state.blockState(scope).selected).toBeUndefined()

  state.updateBlock(scope, { values: { stop: 4 }, selected: "iris" })
  const omittedEntry: ScenarioEntry = {
    id: "scn_legacy",
    action: "save",
    label: "Legacy",
    revision: 1,
    created: 2,
    content: encodeScenarioContent({ values: { stop: 8 }, inputs: [] }),
  }
  const decodedOmitted = saved.toSaved(omittedEntry)
  expect(decodedOmitted).toBeDefined()
  history.adoptSnapshot(scope, decodedOmitted!)
  expect(state.blockState(scope).values).toMatchObject({ stop: 8 })
  expect(state.blockState(scope).selected).toBe("iris")
})

test("rejected persistence on restore preserves prior values, selection, and history", () => {
  expect(state.commitBlock(scope, { values: { stop: 4 }, selected: "iris", history: [] })).toBe(true)
  refuse = true
  const entry: ScenarioEntry = {
    id: "scn_reject",
    action: "save",
    label: "Rejected",
    revision: 1,
    created: 3,
    content: JSON.stringify({ values: { stop: 13 }, selected: null, inputs: [] }),
  }
  const snapshot = saved.toSaved(entry)!
  history.adoptSnapshot(scope, snapshot)
  expect(state.blockState(scope).values).toMatchObject({ stop: 4 })
  expect(state.blockState(scope).selected).toBe("iris")
  expect(state.blockState(scope).history).toEqual([])
})

test("scene save, restore, explicit null camera, omitted fields, and reload preserve full scene state", async () => {
  const camA = { target: [1, 2, 3] as const, yaw: 0.4, pitch: -0.2, distance: 6 }
  const camB = { target: [4, 5, 6] as const, yaw: -0.5, pitch: 0.3, distance: 12 }
  expect(state.commitBlock(scope, { values: { stop: 4 }, selected: "iris", hidden: ["old"], isolated: false, explode: 0.8, camera: camA, history: [], viewing: "scn_1" })).toBe(true)

  const entry: ScenarioEntry = {
    id: "scn_scene",
    action: "save",
    label: "Exploded detail",
    revision: 1,
    created: 10,
    content: encodeScenarioContent({
      values: { stop: 8 },
      selected: "shutter",
      inputs: [],
      hidden: ["cover", "screws"],
      isolated: true,
      explode: 0.25,
      camera: camB,
    }),
  }
  const decoded = saved.toSaved(entry)!
  expect(decoded).toMatchObject({ hidden: ["cover", "screws"], isolated: true, explode: 0.25, camera: camB, selected: "shutter" })
  expect(history.adoptSnapshot(scope, decoded)).toBe(true)
  expect(state.blockState(scope)).toMatchObject({
    values: { stop: 8 },
    selected: "shutter",
    hidden: ["cover", "screws"],
    isolated: true,
    explode: 0.25,
    camera: camB,
  })
  expect(state.blockState(scope).viewing).toBeUndefined()

  const reloaded = await load("r07-scene-reload")
  expect(reloaded.blockState(scope)).toMatchObject({
    values: { stop: 8 },
    selected: "shutter",
    hidden: ["cover", "screws"],
    isolated: true,
    explode: 0.25,
    camera: camB,
  })

  const clearEntry: ScenarioEntry = {
    id: "scn_clear",
    action: "save",
    label: "Cleared camera and selection",
    revision: 1,
    created: 11,
    content: encodeScenarioContent({ values: { stop: 11 }, selected: null, inputs: [], hidden: [], isolated: false, explode: 0, camera: null }),
  }
  expect(history.adoptSnapshot(scope, saved.toSaved(clearEntry)!)).toBe(true)
  expect(state.blockState(scope).selected).toBeUndefined()
  expect(state.blockState(scope).camera).toBeUndefined()
  expect(state.blockState(scope).hidden).toEqual([])
  expect(state.blockState(scope).isolated).toBe(false)
  expect(state.blockState(scope).explode).toBe(0)

  const reloadedCleared = await load("r07-scene-reload-cleared")
  expect(reloadedCleared.blockState(scope).explode).toBe(0)
  expect(reloadedCleared.blockState(scope).camera).toBeUndefined()

  state.commitBlock(scope, { selected: "iris", camera: camA, hidden: ["rim"], isolated: true, explode: 0.4 })
  const omitted = saved.toSaved({
    id: "scn_omit",
    action: "save",
    label: "Legacy",
    revision: 1,
    created: 12,
    content: encodeScenarioContent({ values: { stop: 2 }, inputs: [] }),
  })!
  expect(history.adoptSnapshot(scope, omitted)).toBe(true)
  expect(state.blockState(scope)).toMatchObject({ values: { stop: 2 }, selected: "iris", hidden: ["rim"], isolated: true, explode: 0.4, camera: camA })
})

test("malformed scene restore and storage refusal apply zero partial changes", () => {
  const cam = { target: [1, 0, -1] as const, yaw: 0.2, pitch: 0.1, distance: 7 }
  expect(state.commitBlock(scope, { values: { stop: 4 }, selected: "iris", hidden: ["rim"], isolated: true, explode: 0.5, camera: cam, history: [], viewing: "scn_1" })).toBe(true)

  for (const bad of [
    { hidden: [123] as unknown as readonly string[] },
    { isolated: "yes" as unknown as boolean },
    { explode: 1.5 },
    { explode: -0.1 },
    { camera: { target: [0, 0, 0] as const, yaw: 0, pitch: 0, distance: 0 } },
    { camera: { target: [0, Number.NaN, 0] as const, yaw: 0, pitch: 0, distance: 5 } },
    { selected: 42 as unknown as string },
    { values: { stop: Number.POSITIVE_INFINITY } },
  ]) {
    expect(history.adoptSnapshot(scope, { id: "scn_bad", label: "Bad", revision: 1, values: { stop: 16 }, inputs: [], ...bad })).toBe(false)
    expect(state.blockState(scope)).toMatchObject({
      values: { stop: 4 },
      selected: "iris",
      hidden: ["rim"],
      isolated: true,
      explode: 0.5,
      camera: cam,
      viewing: "scn_1",
      history: [],
    })
  }

  refuse = true
  expect(history.adoptSnapshot(scope, {
    id: "scn_quota",
    label: "Quota",
    revision: 1,
    values: { stop: 16 },
    selected: null,
    hidden: [],
    isolated: false,
    explode: 0,
    camera: null,
    inputs: [],
  })).toBe(false)
  expect(state.blockState(scope)).toMatchObject({
    values: { stop: 4 },
    selected: "iris",
    hidden: ["rim"],
    isolated: true,
    explode: 0.5,
    camera: cam,
    viewing: "scn_1",
    history: [],
  })
})
