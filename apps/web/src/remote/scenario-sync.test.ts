import { describe, expect, test } from "bun:test"
import { createSessionView, applySessionEvent } from "./projection"
import {
  applyScenarioEntry, decodeScenarioContent, encodeScenarioContent, readScenarioAck, readScenarioBlocks, readScenarioEntry, replaceScenarios, scenarioEntries,
  scenarioKey, scenarioOutcome, type ScenarioEntry,
} from "./scenario-sync"

const key = { messageID: "msg_reply", part: 0, blockID: "lens" }
const entry = (id: string, extra: Partial<ScenarioEntry> = {}): ScenarioEntry =>
  ({ id, action: "save", label: id, revision: 1, content: encodeScenarioContent({ values: { aperture: 4 }, inputs: [] }), created: 1, ...extra })
const event = (id: string, head: number) => ({
  type: "session.scenario.saved",
  data: { sessionID: "ses_a", messageID: key.messageID, part: key.part, blockID: key.blockID, entry: entry(id), head, current: id },
})

describe("saved scenario projection", () => {
  test("a durable saved event appears once however often it is delivered", () => {
    const first = applySessionEvent(createSessionView("ses_a"), event("scn_a", 1), 1)
    const again = applySessionEvent(first, event("scn_a", 1), 2)
    expect(scenarioEntries(again.scenarios, key).map((saved) => saved.id)).toEqual(["scn_a"])
    expect(again.scenarios?.[scenarioKey(key)]?.head).toBe(1)
    expect(again.scenarios?.[scenarioKey(key)]?.current).toBe("scn_a")
  })

  test("a result and the event for the same entry converge on one entry", () => {
    const acknowledged = applyScenarioEntry(undefined, key, entry("scn_a"), 1, "scn_a")
    const view = applySessionEvent({ ...createSessionView("ses_a"), scenarios: acknowledged }, event("scn_a", 1), 1)
    expect(scenarioEntries(view.scenarios, key)).toHaveLength(1)
  })

  test("an older head never rolls the view back", () => {
    const ahead = applyScenarioEntry(applyScenarioEntry(undefined, key, entry("scn_a"), 1, "scn_a"), key, entry("scn_b"), 2, "scn_b")
    const stale = applyScenarioEntry(ahead, key, entry("scn_a"), 1, "scn_a")
    expect(stale[scenarioKey(key)]?.head).toBe(2)
    expect(stale[scenarioKey(key)]?.current).toBe("scn_b")
  })

  test("a list result replaces blocks and keeps a newer local head", () => {
    const wire = { blocks: [{ messageID: key.messageID, part: 0, blockID: "lens", head: 2, current: "scn_b", entries: [entry("scn_a"), entry("scn_b")] }], truncated: false }
    const blocks = readScenarioBlocks(wire)
    expect(blocks).toHaveLength(1)
    expect(blocks[0]?.entries.map((saved) => saved.id)).toEqual(["scn_a", "scn_b"])
    expect(readScenarioBlocks({ blocks: [{ messageID: "m" }] })).toEqual([])
  })

  test("a late list that misses a newly saved block or is older never removes or rolls it back", () => {
    const local = applyScenarioEntry(undefined, key, entry("scn_a"), 1, "scn_a")
    const other = { messageID: "msg_other", part: 0, blockID: "lens", head: 1, current: "scn_z", entries: [entry("scn_z")] }
    const merged = replaceScenarios(local, [other])
    expect(Object.keys(merged).sort()).toEqual([scenarioKey(key), scenarioKey(other)].sort())
    const newer = applyScenarioEntry(local, key, entry("scn_b"), 2, "scn_b")
    expect(replaceScenarios(newer, [{ ...key, head: 1, current: "scn_a", entries: [entry("scn_a")] }])[scenarioKey(key)]?.entries).toHaveLength(2)
    expect(replaceScenarios(local, [{ ...key, head: 2, current: "scn_b", entries: [entry("scn_a"), entry("scn_b")] }])[scenarioKey(key)]?.head).toBe(2)
  })

  test("decoded content with a wrongly typed nested field is rejected", () => {
    expect(decodeScenarioContent(JSON.stringify({ values: { a: { nested: 1 } }, inputs: [] }))).toBeUndefined()
    expect(decodeScenarioContent(JSON.stringify({ values: {}, inputs: [{ id: "a" }] }))).toBeUndefined()
    expect(decodeScenarioContent(JSON.stringify({ values: {}, inputs: [], selected: 3 }))).toBeUndefined()
    expect(decodeScenarioContent(JSON.stringify({ values: {}, inputs: [], result: { id: "r", label: "L", value: 1 } }))).toBeUndefined()
    expect(readScenarioEntry({ ...entry("scn_a"), revision: -1 })).toBeUndefined()
    expect(readScenarioEntry({ ...entry("scn_a"), revision: 1.5 })).toBeUndefined()
  })

  test("an acknowledgement missing its entry or head is unreadable", () => {
    expect(readScenarioAck({ data: { entry: entry("scn_a"), head: 1, current: "scn_a" } })?.head).toBe(1)
    expect(readScenarioAck({ data: { entry: entry("scn_a") } })).toBeUndefined()
    expect(readScenarioAck({ data: { entry: { id: "x" }, head: 1 } })).toBeUndefined()
    expect(readScenarioAck({ data: { entry: entry("scn_a"), head: 0 } })).toBeUndefined()
    expect(readScenarioAck(null)).toBeUndefined()
    expect(readScenarioAck("ok")).toBeUndefined()
  })

  test("an equal-head list keeps its own order for entries created in the same millisecond", () => {
    const at = (id: string) => ({ ...entry(id), created: 5 })
    const partial = applyScenarioEntry(undefined, key, at("scn_c"), 3, "scn_c")
    const listed = { ...key, head: 3, current: "scn_c", entries: [at("scn_b"), at("scn_a"), at("scn_c")] }
    expect(replaceScenarios(partial, [listed])[scenarioKey(key)]?.entries.map((saved) => saved.id)).toEqual(["scn_b", "scn_a", "scn_c"])
  })

  test("content written by Desktop without inputs and with a null selection decodes and derives inputs from values", () => {
    const desktop = "{\"values\":{\"stop\":13,\"rays\":true},\"selected\":null}"
    expect(decodeScenarioContent(desktop)).toEqual({
      values: { stop: 13, rays: true },
      selected: null,
      inputs: [{ id: "stop", label: "stop", text: "13" }, { id: "rays", label: "rays", text: "true" }],
    })
    expect(decodeScenarioContent("{\"values\":{},\"inputs\":null,\"result\":null}")).toEqual({ values: {}, inputs: [] })
    expect(decodeScenarioContent("{\"inputs\":[]}")).toBeUndefined()
  })

  test("content written by Web keeps the shape Desktop reads: values object, optional selected, inputs and result", () => {
    const written = JSON.parse(encodeScenarioContent({ values: { stop: 13, rays: true }, selected: "iris", inputs: [{ id: "stop", label: "ƒ", text: "13" }] }))
    expect(Object.keys(written).sort()).toEqual(["inputs", "selected", "values"])
    expect(written.values).toEqual({ stop: 13, rays: true })
    expect(JSON.parse(encodeScenarioContent({ values: {}, inputs: [] }))).toEqual({ values: {}, inputs: [] })
  })

  test("an authoritative list at the same head fills missing earlier entries and orders them by creation", () => {
    const at = (id: string, created: number) => ({ ...entry(id), created })
    const partial = applyScenarioEntry(undefined, key, at("scn_c", 3), 3, "scn_c")
    const listed = { ...key, head: 3, current: "scn_c", entries: [at("scn_a", 1), at("scn_b", 2), at("scn_c", 3)] }
    const merged = replaceScenarios(partial, [listed])[scenarioKey(key)]
    expect(merged?.entries.map((saved) => saved.id)).toEqual(["scn_a", "scn_b", "scn_c"])
    expect(merged?.head).toBe(3)
    expect(merged?.current).toBe("scn_c")
    const older = replaceScenarios(partial, [{ ...key, head: 2, current: "scn_b", entries: [at("scn_a", 1), at("scn_b", 2)] }])[scenarioKey(key)]
    expect(older?.entries.map((saved) => saved.id)).toEqual(["scn_a", "scn_b", "scn_c"])
    expect(older?.head).toBe(3)
    expect(older?.current).toBe("scn_c")
  })

  test("entry content round-trips values, selection, inputs and result", () => {
    const saved = { values: { aperture: 4, rays: true, mode: "wide" }, selected: "iris", inputs: [{ id: "aperture", label: "Aperture", text: "ƒ/4" }], result: { id: "light", label: "Light", value: "1×", amount: 1 } }
    expect(decodeScenarioContent(encodeScenarioContent(saved))).toEqual(saved)
    expect(decodeScenarioContent("not json")).toBeUndefined()
    expect(readScenarioEntry({ id: "x" })).toBeUndefined()
  })

  test("scene fields round-trip hidden, isolated, explode and camera including explicit null camera", () => {
    const scene = {
      values: { gear: 4 },
      selected: "chain",
      inputs: [{ id: "gear", label: "Gear", text: "4" }],
      hidden: ["cover", "guard"],
      isolated: true,
      explode: 0.35,
      camera: { target: [1.5, -0.5, 2] as const, yaw: -0.6, pitch: 0.42, distance: 8.25 },
    }
    expect(decodeScenarioContent(encodeScenarioContent(scene))).toEqual(scene)
    const cleared = { values: {}, selected: null, inputs: [], hidden: [], isolated: false, explode: 0, camera: null }
    expect(decodeScenarioContent(encodeScenarioContent(cleared))).toEqual(cleared)
    const boundary = { values: {}, inputs: [], explode: 1 }
    expect(decodeScenarioContent(encodeScenarioContent(boundary))).toEqual(boundary)
  })

  test("malformed scene fields are rejected without partial decoding", () => {
    const base = { values: { gear: 4 }, inputs: [] }
    for (const bad of [
      { hidden: null },
      { hidden: "cover" },
      { hidden: ["cover", 2] },
      { isolated: null },
      { isolated: "true" },
      { isolated: 1 },
      { explode: null },
      { explode: -0.01 },
      { explode: 1.01 },
      { explode: "0.5" },
      { camera: {} },
      { camera: { target: [0, 0], yaw: 0, pitch: 0, distance: 4 } },
      { camera: { target: [0, 0, 0, 0], yaw: 0, pitch: 0, distance: 4 } },
      { camera: { target: [0, "x", 0], yaw: 0, pitch: 0, distance: 4 } },
      { camera: { target: [0, 0, 0], yaw: "0", pitch: 0, distance: 4 } },
      { camera: { target: [0, 0, 0], yaw: 0, pitch: null, distance: 4 } },
      { camera: { target: [0, 0, 0], yaw: 0, pitch: 0, distance: 0 } },
      { camera: { target: [0, 0, 0], yaw: 0, pitch: 0, distance: -3 } },
      { camera: { target: [0, 0, 0], yaw: 0, pitch: 0, distance: "4" } },
    ]) {
      expect(decodeScenarioContent(JSON.stringify({ ...base, ...bad }))).toBeUndefined()
    }
    expect(decodeScenarioContent('{"values":{},"inputs":[],"explode":NaN}')).toBeUndefined()
    expect(decodeScenarioContent('{"values":{},"inputs":[],"camera":{"target":[0,0,0],"yaw":0,"pitch":0,"distance":1e999}}')).toBeUndefined()
  })

  test("outcomes classify limits, conflicts and offline", () => {
    expect(scenarioOutcome({ status: "ok", value: {} })).toBe("saved")
    expect(scenarioOutcome({ status: "failed", error: { code: "invalid_message", message: "scenario limit: count" } })).toBe("count")
    expect(scenarioOutcome({ status: "failed", error: { code: "invalid_message", message: "scenario limit: bytes" } })).toBe("bytes")
    expect(scenarioOutcome({ status: "failed", error: { code: "internal_error", message: "Scenario head is 3" } })).toBe("conflict")
    expect(scenarioOutcome({ status: "failed", error: { code: "conflict", message: "Revision changed" } })).toBe("conflict")
    expect(scenarioOutcome({ status: "failed", error: { code: "unauthorized", message: "Revision changed" } })).toBe("failed")
    expect(scenarioOutcome({ status: "unavailable", reason: "not-connected" })).toBe("offline")
    expect(scenarioOutcome({ status: "unknown", error: { code: "outcome_unknown", message: "?" } })).toBe("unknown")
  })
})
