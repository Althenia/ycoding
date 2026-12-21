import { afterAll, beforeAll, expect, test } from "bun:test"
import {
  claimSessionToolJump,
  isSessionToolScreen,
  onSessionToolScreen,
  resolveTranscriptScreenTarget,
  sessionGoalTerminalLabel,
  sessionToolPrerequisite,
  type SessionToolScreen,
} from "./session-tool-nav"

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

test("isSessionToolScreen matches only 73, 74, 75, 76, 78, 79 and 80", () => {
  for (const screen of [73, 74, 75, 76, 78, 79, 80]) {
    expect(isSessionToolScreen(screen)).toBe(true)
  }
  for (const bad of [77, 0, -1, 72, 81, 136, 75.5, Number.NaN, "75", null, undefined, { detail: 75 }]) {
    expect(isSessionToolScreen(bad)).toBe(false)
  }
})

test("onSessionToolScreen handles only matching 1-based screen events and cleans up", () => {
  const seen: number[] = []
  const off = onSessionToolScreen(75, () => seen.push(75))
  for (const detail of [0, -1, 74, 76, 77, 136, 75.5, "75", null, undefined]) {
    window.dispatchEvent(new CustomEvent("ycoding-screen", { detail }))
  }
  window.dispatchEvent(new Event("ycoding-screen"))
  expect(seen).toEqual([])
  window.dispatchEvent(new CustomEvent("ycoding-screen", { detail: 75 }))
  expect(seen).toEqual([75])
  off()
  window.dispatchEvent(new CustomEvent("ycoding-screen", { detail: 75 }))
  expect(seen).toEqual([75])
})

test("claimSessionToolJump claims each Event instance at most once", () => {
  const first = new Event("ycoding-screen")
  expect(claimSessionToolJump(first)).toBe(true)
  expect(claimSessionToolJump(first)).toBe(false)
  const second = new Event("ycoding-screen")
  expect(claimSessionToolJump(second)).toBe(true)
})

test("sessionToolPrerequisite returns honest copy for every screen 73-80 except 77", () => {
  const screens: readonly SessionToolScreen[] = [73, 74, 75, 76, 78, 79, 80]
  for (const screen of screens) {
    const message = sessionToolPrerequisite(screen)
    expect(message.length).toBeGreaterThan(10)
    expect(message).not.toMatch(/TODO|placeholder|fake/i)
  }
})

test("resolveTranscriptScreenTarget picks visible prompt tick, failed tool first, and recall toggle safely", () => {
  const makeTarget = (expanded: string) => ({
    attrs: new Map<string, string>([["aria-expanded", expanded]]),
    getAttribute(name: string) { return this.attrs.get(name) ?? null },
  })
  const visibleTick = makeTarget("false")
  const firstTick = makeTarget("false")
  const failedTool = makeTarget("false")
  const firstTool = makeTarget("true")
  const recall = makeTarget("false")
  const fakeRoot = (map: Readonly<Record<string, ReturnType<typeof makeTarget>>>) => ({
    querySelector: (selector: string) => map[selector] ?? null,
  })

  expect(resolveTranscriptScreenTarget(fakeRoot({
    ".transcript-navigation__tick--visible": visibleTick,
    ".transcript-navigation__tick": firstTick,
  }), 78)).toEqual({ element: visibleTick, shouldClick: false })

  expect(resolveTranscriptScreenTarget(fakeRoot({
    ".transcript-navigation__tick": firstTick,
  }), 78)).toEqual({ element: firstTick, shouldClick: false })

  expect(resolveTranscriptScreenTarget(fakeRoot({
    ".transcript-tool--error .transcript-tool__toggle": failedTool,
    ".transcript-tool__toggle": firstTool,
  }), 79)).toEqual({ element: failedTool, shouldClick: true })

  expect(resolveTranscriptScreenTarget(fakeRoot({
    ".transcript-tool__toggle": firstTool,
  }), 79)).toEqual({ element: firstTool, shouldClick: false })

  expect(resolveTranscriptScreenTarget(fakeRoot({
    ".transcript-recall[data-outcome] .transcript-notice__toggle": recall,
  }), 80)).toEqual({ element: recall, shouldClick: true })

  expect(resolveTranscriptScreenTarget(fakeRoot({}), 78)).toBeUndefined()
  expect(resolveTranscriptScreenTarget(fakeRoot({}), 79)).toBeUndefined()
  expect(resolveTranscriptScreenTarget(fakeRoot({}), 80)).toBeUndefined()
})

test("sessionGoalTerminalLabel reports completed, stopped and exhausted goals truthfully", () => {
  expect(sessionGoalTerminalLabel(undefined)).toBeUndefined()
  expect(sessionGoalTerminalLabel({ status: "active", text: "Ship it" })).toBeUndefined()
  expect(sessionGoalTerminalLabel({ status: "completed", text: "Ship it" })).toBe("Goal completed · Ship it")
  expect(sessionGoalTerminalLabel({ status: "stopped", text: "Ship it" })).toBe("Goal stopped · Ship it")
  expect(sessionGoalTerminalLabel({ status: "exhausted", text: "Ship it" })).toBe("Goal exhausted · Ship it")
})
