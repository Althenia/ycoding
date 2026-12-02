import { expect, test } from "bun:test"
import { isRetiredID, isRetiredRouteID } from "@ycoding-ai/schema/provider"

test("keeps the canonical native provider selectable and retires legacy IDs", () => {
  expect(isRetiredID("antigravity")).toBe(false)
  expect(isRetiredID("AntiGravity")).toBe(true)
  expect(isRetiredID("muse")).toBe(true)
  expect(isRetiredID("MuSe")).toBe(true)
  expect(isRetiredID("openai")).toBe(false)
  expect(isRetiredRouteID("antigravity")).toBe(true)
  expect(isRetiredRouteID("AntiGravity")).toBe(true)
  expect(isRetiredRouteID("muse")).toBe(true)
  expect(isRetiredRouteID("openai")).toBe(false)
})
