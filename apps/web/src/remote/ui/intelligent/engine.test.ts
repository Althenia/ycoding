import { expect, test } from "bun:test"
import { AtelierEval, AtelierStream } from "@ycoding-ai/remote/atelier"
import { assign, reading, shown, stateFor, type Spec, type State } from "./engine"

const fixture = await Bun.file(new URL("../../../../../schema/tests/fixtures/ui-v2/cooler.md", import.meta.url)).text()
const cooler = AtelierStream.compile(fixture).blocks[0]!.spec

const permutations = <T>(items: readonly T[]): T[][] => items.length <= 1 ? [[...items]] : items.flatMap((item, index) => permutations([...items.slice(0, index), ...items.slice(index + 1)]).map(rest => [item, ...rest]))
const temperature = (spec: Spec, state: State) => shown(spec, state, AtelierEval.evaluate(spec, state), "temp")
const reopened = (state: State, keys: readonly string[]): State => JSON.parse(JSON.stringify(Object.fromEntries(keys.map(key => [key, state[key]!]))))

test("input order never changes live edits, undo, saving or reopening", () => {
  for (const inputs of permutations(cooler.inputs)) {
    const spec: Spec = { ...cooler, inputs }
    const ids = inputs.map(input => input.id)
    const live = [["workload", 2], ["power", 80], ["fan", 75]] as const
    const history = live.reduce((states: State[], [id, value]) => [...states, assign(spec, states.at(-1)!, id, value)], [stateFor(spec, undefined)])
    const working = history.at(-1)!
    const order = ids.join(" → ")
    expect([order, temperature(spec, working)]).toEqual([order, "65.8 °C"])
    for (const keys of permutations(ids)) {
      const restored = stateFor(spec, reopened(working, keys))
      expect([order, keys.join(), temperature(spec, restored), restored.power, restored.fan]).toEqual([order, keys.join(), "65.8 °C", 80, 75])
      expect(reading(spec, reopened(working, keys))?.value).toBe("65.8 °C")
      const undone = stateFor(spec, reopened(history.at(-2)!, keys))
      expect([order, temperature(spec, undone), undone.power, undone.fan]).toEqual([order, "61.2 °C", 80, 85])
    }
  }
})

test("an explicit workload move after manual edits still applies its preset", () => {
  const spec: Spec = { ...cooler, inputs: [...cooler.inputs].reverse() }
  const manual = assign(spec, assign(spec, stateFor(spec, undefined), "power", 80), "fan", 75)
  const moved = assign(spec, manual, "workload", 2)
  expect([moved.power, moved.fan, temperature(spec, moved)]).toEqual([95, 85, "68.2 °C"])
  expect(temperature(spec, stateFor(spec, reopened(moved, Object.keys(moved))))).toBe("68.2 °C")
})
