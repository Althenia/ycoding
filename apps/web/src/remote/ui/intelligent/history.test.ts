import { beforeEach, expect, test } from "bun:test"
import { AtelierStream } from "@ycoding-ai/remote/atelier"

const stored = new Map<string, string>()
Object.assign(globalThis, { localStorage: { getItem: (key: string) => stored.get(key) ?? null, setItem: (key: string, value: string) => void stored.set(key, value) } })
const state = await import("./block-state")
const history = await import("./history")

const lens = AtelierStream.compile(await Bun.file(new URL("../../../../../schema/tests/fixtures/ui-v2/lens.md", import.meta.url)).text()).blocks[0]!.spec
const scope = "acct/dev/ses/msg_lens/0/lens"
const entry = (stop: number, index: number) => ({ id: `lens#${index}`, label: `Scenario ${index}`, values: { stop, distance: 2000, rays: false }, revision: 1, inputs: [] })

beforeEach(() => {
  stored.clear()
  state.updateBlock(scope, { values: {}, history: [], viewing: undefined, selected: undefined })
})

test("comparing f/1.8 with f/8 reports each reading and the 19.8× light ratio", () => {
  const rows = history.compareRows(lens, { stop: 0, distance: 2000, rays: false }, { stop: 13, distance: 2000, rays: false })
  const light = rows.find(row => row.id === "light")!
  expect([light.label, light.left, light.right, light.ratio]).toEqual(["Light intake", "100.0 %", "5.1 %", "19.8×"])
  expect(rows.find(row => row.id === "opening")).toMatchObject({ left: "27.8 mm", right: "6.3 mm" })
  expect(rows.find(row => row.id === "aperture")?.ratio).toBe("4.4×")
})

test("comparing identical inputs reports no ratio", () => {
  const rows = history.compareRows(lens, { stop: 4 }, { stop: 4 })
  expect(rows.every(row => row.ratio === undefined)).toBe(true)
})

test("adopting a snapshot makes its values live, keeps the selection and records the previous inputs for undo", () => {
  state.updateBlock(scope, { values: { stop: 4, distance: 2000, rays: false }, selected: "iris", viewing: "scn_a" }, true)
  history.adoptSnapshot(scope, { ...entry(0, 1), selected: "bayonet" })
  const after = state.blockState(scope)
  expect(after.values).toMatchObject({ stop: 0 })
  expect(after.selected).toBe("bayonet")
  expect(after.viewing).toBeUndefined()
  expect(after.history.at(-1)).toMatchObject({ stop: 4 })
})

test("adopting a snapshot without a selection keeps the live selection", () => {
  state.updateBlock(scope, { values: { stop: 4 }, selected: "iris" }, true)
  history.adoptSnapshot(scope, entry(13, 2))
  expect(state.blockState(scope).selected).toBe("iris")
})
