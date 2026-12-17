import { expect, test } from "bun:test"
import { createInteractionControl, interactionMachineLabel, interactionTaskLabel, interactionViewLabel, readInteractionStatus, type InteractionView } from "./interaction-control"

const generation = "cf3aa01e-85ca-42fd-af3a-dd706075cb34"
const attended = {
  state: "active", platform: "macos", generation, label: "Selected macOS window", control: "attended", machine: "Studio Mac",
  task: { intent: 3, step: "highlight", outcome: "verified", summary: "Parallel jobs slider highlighted", anchor: { messageID: "msg_live", agent: "zeus" }, pendingDecisions: 1 },
} as const

test("live-control status reads mode, machine, step, outcome and pending decisions", () => {
  const status = readInteractionStatus(attended)
  expect(status).toEqual(attended)
  if (!status) throw new Error("status")
  expect(interactionViewLabel(status)).toBe("macOS control active · Selected macOS window · Work with me")
  expect(interactionMachineLabel(status, "Fallback device")).toBe("Controlling Studio Mac")
  expect(interactionTaskLabel(status)).toBe("Step highlight · Verified · Parallel jobs slider highlighted · 1 decision pending on the Mac")
  const paused = readInteractionStatus({ ...attended, state: "paused", reason: "user_takeover", task: { intent: 4, outcome: "uncertain", pendingDecisions: 0 } })
  if (!paused) throw new Error("paused")
  expect(interactionViewLabel(paused)).toBe("macOS control paused · Selected macOS window · Work with me · Stepped back")
  expect(interactionTaskLabel(paused)).toBe("Not verified whether the last step took effect")
  for (const [reason, label] of [["protected", "Protected app needs you"], ["planner_offline", "Planner offline"]] as const) {
    const status = readInteractionStatus({ ...attended, state: "paused", reason })
    if (!status) throw new Error(reason)
    expect(interactionViewLabel(status)).toEndWith(label)
  }
  const background = readInteractionStatus({ state: "active", platform: "chrome", generation, label: "Selected Chrome tab" })
  if (!background) throw new Error("background")
  expect(interactionViewLabel(background)).toBe("Chrome control active · Selected Chrome tab")
  expect(interactionMachineLabel(background, "Office Mac")).toBe("Controlling Office Mac")
  expect(interactionTaskLabel(background)).toBeUndefined()
  expect(readInteractionStatus({ state: "unavailable", reason: "unsupported" })).toEqual({ state: "unavailable" })
})

test("an unknown control mode or malformed task is never displayed as control", () => {
  expect(readInteractionStatus({ ...attended, control: "foreground" })).toBeUndefined()
  expect(readInteractionStatus({ ...attended, task: { intent: 0, pendingDecisions: 0 } })).toBeUndefined()
  expect(readInteractionStatus({ ...attended, task: { intent: 1, outcome: "done", pendingDecisions: 0 } })).toBeUndefined()
  expect(readInteractionStatus({ ...attended, machine: "bad\u0007name" })).toBeUndefined()
})

function harness(initial: unknown) {
  const calls: Array<{ readonly operation: string; readonly input: unknown }> = []
  const gates: Array<() => void> = []
  let status = initial
  let view: InteractionView | undefined
  const held = (operation: string, input: unknown) => {
    calls.push({ operation, input })
    return new Promise<void>((resolve) => gates.push(resolve))
  }
  const control = createInteractionControl((next) => { view = next })
  control.setSource({
    status: async () => readInteractionStatus(status) ?? "error",
    preview: async () => undefined,
    stop: (generation) => held("stop", { generation }),
    resume: (generation) => held("resume", { generation }),
    control: (generation, action, text, requestID) => held("control", { generation, action, ...(text === undefined ? {} : { text, source: "typed", requestID }) }),
  })
  return { control, calls, view: () => view, setStatus: (next: unknown) => { status = next }, release: () => gates.splice(0).forEach((resolve) => resolve()) }
}

const settled = () => new Promise((resolve) => setTimeout(resolve, 0))

test("a typed correction sends one steer for the shown generation and Stop control stays available", async () => {
  const live = harness(attended)
  await settled()
  const sent = live.control.steer(generation, "  Actually, just show me where it is  ")
  void live.control.steer(generation, "duplicate while sending")
  live.control.pause(generation)
  live.control.stop(generation)
  expect(live.calls).toEqual([
    { operation: "control", input: { generation, action: "steer", text: "Actually, just show me where it is", source: "typed", requestID: expect.stringMatching(/^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/) } },
    { operation: "stop", input: { generation } },
  ])
  live.release()
  expect(await sent).toBe(true)
  await settled()
  expect(live.view()?.busy).toBeUndefined()
})

test("each correction carries its own steer key so a reconnect retry can be reconciled without a resend", async () => {
  const live = harness(attended)
  await settled()
  const first = live.control.steer(generation, "Set parallel jobs to 8")
  live.release()
  expect(await first).toBe(true)
  await settled()
  const second = live.control.steer(generation, "Only show me, do not change it")
  live.release()
  expect(await second).toBe(true)
  const keys = live.calls.map((call) => Reflect.get(Object(call.input), "requestID"))
  expect(keys).toHaveLength(2)
  expect(keys.every((key) => typeof key === "string" && key.length === 36)).toBe(true)
  expect(new Set(keys).size).toBe(2)
})

test("Pause, Stop action and Resume apply only to the current generation and state", async () => {
  const live = harness(attended)
  await settled()
  void live.control.steer(generation, "   ")
  void live.control.steer("b6559809-6be6-4483-a5a1-5c6046cdfd7b", "other grant")
  live.control.resume(generation)
  live.control.pause(generation)
  live.release()
  await settled()
  live.setStatus({ ...attended, state: "paused", reason: "user_takeover" })
  live.control.refresh()
  await settled()
  live.control.pause(generation)
  live.control.stopAction(generation)
  live.release()
  await settled()
  live.control.resume(generation)
  live.release()
  await settled()
  expect(live.calls).toEqual([
    { operation: "control", input: { generation, action: "pause" } },
    { operation: "control", input: { generation, action: "stop_action" } },
    { operation: "resume", input: { generation } },
  ])
  live.setStatus({ state: "stopped", platform: "macos", generation, reason: "stopped", cleanup: "complete", control: "attended" })
  live.control.refresh()
  await settled()
  void live.control.steer(generation, "after stop")
  live.control.stopAction(generation)
  expect(live.calls).toHaveLength(3)
})
