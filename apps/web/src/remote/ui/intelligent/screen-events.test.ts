import { afterAll, beforeAll, expect, test } from "bun:test"
import { onScreenEvent } from "./screen-events"

const priorWindow = (globalThis as { window?: unknown }).window

beforeAll(() => {
  if (typeof globalThis.window !== "undefined") return
  const target = new EventTarget()
  Object.defineProperty(globalThis, "window", {
    configurable: true,
    value: {
      addEventListener: target.addEventListener.bind(target),
      removeEventListener: target.removeEventListener.bind(target),
      dispatchEvent: target.dispatchEvent.bind(target),
    },
  })
})

afterAll(() => {
  if (priorWindow === undefined) delete (globalThis as { window?: unknown }).window
})

test("onScreenEvent delivers valid 1-based screen numbers and ignores invalid payloads", () => {
  const seen: number[] = []
  const off = onScreenEvent(screen => seen.push(screen))
  for (const detail of [0, -1, 136, 18.5, Number.NaN, "18", null, undefined, { screen: 18 }]) {
    window.dispatchEvent(new CustomEvent("ycoding-screen", { detail }))
  }
  window.dispatchEvent(new Event("ycoding-screen"))
  expect(seen).toEqual([])

  window.dispatchEvent(new CustomEvent("ycoding-screen", { detail: 18 }))
  window.dispatchEvent(new CustomEvent("ycoding-screen", { detail: 1 }))
  window.dispatchEvent(new CustomEvent("ycoding-screen", { detail: 135 }))
  expect(seen).toEqual([18, 1, 135])

  off()
  window.dispatchEvent(new CustomEvent("ycoding-screen", { detail: 22 }))
  expect(seen).toEqual([18, 1, 135])
})
