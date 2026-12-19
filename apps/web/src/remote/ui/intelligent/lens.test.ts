import { expect, test } from "bun:test"
import { AtelierEval, AtelierStream } from "@ycoding-ai/remote/atelier"
import { stateFor, shown, type Spec } from "./engine"

const lens = AtelierStream.compile(await Bun.file(new URL("../../../../../schema/tests/fixtures/ui-v2/lens.md", import.meta.url)).text()).blocks[0]!.spec

const at = (spec: Spec, stop: number) => {
  const state = stateFor(spec, { stop })
  const evaluation = AtelierEval.evaluate(spec, state)
  return Object.fromEntries(["aperture", "opening", "light", "depth", "light-ratio"].map(id => [id, shown(spec, state, evaluation, id)]))
}

test("the lens fixture reproduces the reference readings at ƒ/2.8 and ƒ/8 with the 50 mm, 2000 mm and 0.03 mm constants", () => {
  expect(at(lens, 4)).toMatchObject({ opening: "17.9 mm", light: "41.3 %", depth: "26 cm" })
  expect(at(lens, 13)).toMatchObject({ light: "5.1 %", depth: "77 cm" })
  expect(at(lens, 13)["light-ratio"]).toContain("19.8")
})

test("the scene has five groups, nine iris blades bound to the aperture and rays hidden until enabled", () => {
  const scene = lens.scene!
  expect([...new Set(scene.parts.flatMap(part => part.group ? [part.group] : []))].sort()).toEqual(["focus-ring", "front-glass", "iris", "lens-mount", "rear-group"])
  expect(scene.parts.filter(part => part.id.startsWith("blade-"))).toHaveLength(9)
  expect(lens.bindings.filter(binding => binding.property === "rotation").every(binding => binding.node === "blade-angle")).toBe(true)
  const off = AtelierEval.evaluate(lens, stateFor(lens, { stop: 13, rays: false }))
  const on = AtelierEval.evaluate(lens, stateFor(lens, { stop: 13, rays: true }))
  expect(off.get("ray-0")).toMatchObject({ value: false })
  expect(on.get("ray-0")).toMatchObject({ value: true })
})
