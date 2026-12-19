import { expect, test } from "bun:test"
import { AtelierEval, AtelierStream } from "@ycoding-ai/remote/atelier"
import { dial, dialPart } from "./dial"
import { stateFor } from "./engine"
import { bound } from "./intelligent-block"
import { renderScene } from "./scene-adapter"

const lens = AtelierStream.compile(await Bun.file(new URL("../../../../../schema/tests/fixtures/ui-v2/lens.md", import.meta.url)).text()).blocks[0]!.spec

const at = (stop: number) => {
  const state = stateFor(lens, { stop })
  return renderScene(lens.scene!, bound(lens, AtelierEval.evaluate(lens, state), state))
}

test("a values group whose opening readout is bound to the iris leads with the iris dial, and a group nothing drives has none", () => {
  const reading = lens.views.find(view => view.id === "reading")!.body
  expect(reading.type === "values" && dialPart(lens, reading.items)).toBe("iris")
  const assumptions = lens.views.find(view => view.id === "assumptions")!.body
  expect(assumptions.type === "values" && dialPart(lens, assumptions.items)).toBeUndefined()
})

test("the iris dial draws every member of the driven group from the front and opens with the aperture", () => {
  const wide = dial(at(0), "iris")!
  const narrow = dial(at(19), "iris")!
  expect(wide.shapes.filter(shape => shape.id.startsWith("blade-"))).toHaveLength(9)
  expect(wide.shapes.map(shape => shape.id)).toEqual(narrow.shapes.map(shape => shape.id))
  expect(wide.shapes.map(shape => shape.d)).not.toEqual(narrow.shapes.map(shape => shape.d))
  expect(dial(at(0), "front-element")?.shapes.some(shape => shape.id.startsWith("blade-"))).toBeFalsy()
})
