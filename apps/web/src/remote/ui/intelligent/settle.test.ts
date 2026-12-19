import { expect, test } from "bun:test"
import { ASSEMBLE_MS, MODEL_MS, motionAllowed, settle } from "./settle"

test("the assembly glide starts at the current pose, follows 1−(1−t)^3.5 and ends exactly on the target", () => {
  expect(settle(0.4, 1, 0, ASSEMBLE_MS)).toBe(0.4)
  expect(settle(0.4, 1, ASSEMBLE_MS / 2, ASSEMBLE_MS)).toBeCloseTo(0.4 + 0.6 * (1 - 0.5 ** 3.5), 10)
  expect(settle(0.4, 1, ASSEMBLE_MS, ASSEMBLE_MS)).toBe(1)
  expect(settle(0.4, 1, ASSEMBLE_MS * 3, ASSEMBLE_MS)).toBe(1)
})

test("a reversal retargets from where the model is, so the pose never jumps", () => {
  const midway = settle(0, 1, 200, ASSEMBLE_MS)
  expect(settle(midway, 0, 0, ASSEMBLE_MS)).toBe(midway)
  expect(settle(midway, 0, 100, ASSEMBLE_MS)).toBeLessThan(midway)
})

test("a preview settles the model in 450 ms, a distinct and shorter glide than the 740 ms assembly", () => {
  expect(MODEL_MS).toBe(450)
  expect(ASSEMBLE_MS).toBe(740)
  expect(settle(0, 1, MODEL_MS - 1, MODEL_MS)).toBeLessThan(1)
  expect(settle(0, 1, MODEL_MS, MODEL_MS)).toBe(1)
  expect(settle(0, 1, MODEL_MS, ASSEMBLE_MS)).toBeLessThan(1)
})

test("motion is allowed unless the app animations are off or the system asks for reduced motion", () => {
  const root = { dataset: {} as Record<string, string> }
  let reduced = false
  const globals = globalThis as Record<string, unknown>
  const saved = { document: globals.document, matchMedia: globals.matchMedia }
  Object.assign(globals, { document: { documentElement: root }, matchMedia: () => ({ matches: reduced }) })
  expect(motionAllowed()).toBe(true)
  reduced = true
  expect(motionAllowed()).toBe(false)
  reduced = false
  root.dataset.animations = "off"
  expect(motionAllowed()).toBe(false)
  root.dataset.animations = "on"
  expect(motionAllowed()).toBe(true)
  Object.assign(globals, saved)
  if (saved.document === undefined) delete globals.document
  if (saved.matchMedia === undefined) delete globals.matchMedia
})
