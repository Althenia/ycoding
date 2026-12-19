import { afterAll, beforeEach, expect, mock, test } from "bun:test"

const MAIN = "ycoding.remote.answer-state.v1"
const LEGACY = "ycoding.remote.answer-state.legacy-saved.v1"

class Disk {
  readonly map = new Map<string, string>()
  readonly refused = new Set<string>()
  getItem(key: string) { return this.map.get(key) ?? null }
  setItem(key: string, value: string) {
    if (this.refused.has(key)) throw new Error("QuotaExceededError")
    this.map.set(key, value)
  }
  json(key: string): Record<string, Record<string, unknown> | unknown[]> { return JSON.parse(this.map.get(key) ?? "{}") }
}
const disk = new Disk()
const network = { calls: 0 }
const original = { localStorage: globalThis.localStorage, fetch: globalThis.fetch, WebSocket: globalThis.WebSocket, XMLHttpRequest: globalThis.XMLHttpRequest }
const listeners = new Set<(deviceID: string, sessionID: string) => void>()
const purgeAnswers = (deviceID: string, sessionID: string) => { for (const listener of listeners) listener(deviceID, sessionID) }
mock.module("../../answer-purge", () => ({ onAnswerPurge: (listener: (deviceID: string, sessionID: string) => void) => listeners.add(listener), purgeAnswers }))
afterAll(() => Object.assign(globalThis, original))
Object.assign(globalThis, {
  localStorage: disk,
  fetch: () => { network.calls++; throw new Error("network write") },
  WebSocket: class { constructor() { network.calls++; throw new Error("network write") } },
  XMLHttpRequest: class { open() { network.calls++; throw new Error("network write") } },
})

const load = (tag: string): Promise<typeof import("./block-state")> => import(`./block-state.ts?${tag}`)
const scopeA = "acct/dev/ses_a/msg_old/0/cooler"
const scopeB = "acct/dev/ses_b/msg_old/0/cooler"
const snapshots = (power: number) => [{ id: "cooler#1", label: "Scenario 1", values: { power }, revision: 1, inputs: [] }]
const seed = () => disk.map.set(MAIN, JSON.stringify({
  [scopeA]: { values: { power: 80 }, selected: "plate", saved: snapshots(80) },
  [scopeB]: { values: { power: 60 }, saved: snapshots(60) },
}))

beforeEach(() => {
  listeners.clear()
  disk.map.clear()
  disk.refused.clear()
  network.calls = 0
})

test("deleting Session A removes it from both keys for good, across a reload, while Session B and its recoverable snapshots survive", async () => {
  seed()
  const before = await load("purge-before")
  expect(before.legacySaved(scopeA)).toEqual(snapshots(80))
  expect(before.commitBlock(scopeA, { values: { power: 81 } })).toBe(true)
  expect(before.commitBlock(scopeB, { values: { power: 61 } })).toBe(true)
  expect(Object.keys(disk.json(MAIN)[scopeA]!).sort()).toEqual(["selected", "values"])

  purgeAnswers("dev", "ses_a")

  expect(Object.keys(disk.json(MAIN))).toEqual([scopeB])
  expect(Object.keys(disk.json(LEGACY))).toEqual([scopeB])
  const after = await load("purge-after")
  expect(after.blockState(scopeA).values).toEqual({})
  expect(after.legacySaved(scopeA)).toEqual([])
  expect(after.blockState(scopeB).values).toEqual({ power: 61 })
  expect(after.legacySaved(scopeB)).toEqual(snapshots(60))
  expect(network.calls).toBe(0)
})

test("a full browser during migration loses nothing: the old arrays stay stored, a refused edit changes nothing, and the next successful write recovers them", async () => {
  seed()
  const original = disk.map.get(MAIN)!
  disk.refused.add(MAIN).add(LEGACY)
  const state = await load("full-storage")
  expect(disk.map.get(MAIN)).toBe(original)
  expect(disk.map.has(LEGACY)).toBe(false)
  expect(state.commitBlock(scopeA, { values: { power: 99 } })).toBe(false)
  expect(state.blockState(scopeA).values).toEqual({ power: 80 })
  expect(disk.map.get(MAIN)).toBe(original)

  disk.refused.clear()
  expect(state.commitBlock(scopeA, { values: { power: 99 } })).toBe(true)
  expect(disk.json(LEGACY)[scopeA]).toEqual(snapshots(80))
  expect(disk.json(LEGACY)[scopeB]).toEqual(snapshots(60))
  expect(Object.keys(disk.json(MAIN)[scopeA]!)).not.toContain("saved")
  expect((await load("full-storage-reload")).legacySaved(scopeA)).toEqual(snapshots(80))
  expect(network.calls).toBe(0)
})

test("when only the recovery key is refused, edits keep the old arrays in the main entry until the recovery copy lands", async () => {
  seed()
  disk.refused.add(LEGACY)
  const state = await load("recovery-refused")
  expect(state.commitBlock(scopeA, { values: { power: 82 } })).toBe(true)
  expect(disk.json(MAIN)[scopeA]).toMatchObject({ values: { power: 82 }, saved: snapshots(80) })
  expect(disk.json(MAIN)[scopeB]).toMatchObject({ saved: snapshots(60) })

  disk.refused.clear()
  expect(state.commitBlock(scopeA, { values: { power: 83 } })).toBe(true)
  expect(disk.json(LEGACY)[scopeA]).toEqual(snapshots(80))
  expect(Object.keys(disk.json(MAIN)[scopeA]!)).not.toContain("saved")
  expect(network.calls).toBe(0)
})

test("past 48 edited Sessions a refused recovery key never costs a legacy scope: only live values are capped", async () => {
  seed()
  disk.refused.add(LEGACY)
  const state = await load("pressure")
  for (let index = 0; index < 60; index++) expect(state.commitBlock(`acct/dev/ses_${index}/msg/0/cooler`, { values: { power: index } })).toBe(true)
  const written = disk.json(MAIN)
  expect(written[scopeA]).toMatchObject({ saved: snapshots(80) })
  expect(written[scopeB]).toMatchObject({ saved: snapshots(60) })
  expect(Object.keys(written).filter(scope => !("saved" in written[scope]!))).toHaveLength(48)

  disk.refused.clear()
  expect(state.commitBlock("acct/dev/ses_last/msg/0/cooler", { values: { power: 1 } })).toBe(true)
  expect(Object.keys(disk.json(LEGACY)).sort()).toEqual([scopeA, scopeB].sort())
  expect(Object.keys(disk.json(MAIN)).length).toBeLessThanOrEqual(48)
  expect(network.calls).toBe(0)
})
