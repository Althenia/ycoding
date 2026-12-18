import { expect, test } from "bun:test"
import { createInteractionControl, createSteerDraft, createSteerField, InteractionRejected, interactionMachineLabel, interactionTaskLabel, interactionViewLabel, readInteractionStatus, type InteractionView } from "./interaction-control"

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
  expect(live.calls.map((call) => call.operation)).toEqual(["control", "control", "stop"])
  expect(live.calls).toEqual([
    { operation: "control", input: { generation, action: "steer", text: "Actually, just show me where it is", source: "typed", requestID: expect.stringMatching(/^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/) } },
    { operation: "control", input: { generation, action: "pause" } },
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

type Held = { readonly action: string; readonly text?: string; readonly requestID?: string; readonly signal?: AbortSignal; readonly resolve: () => void; readonly reject: (error: Error) => void }

function stalled(initial: unknown = attended) {
  const sent: Held[] = []
  const stops: Array<() => void> = []
  let status = initial
  let view: InteractionView | undefined
  const control = createInteractionControl((next) => { view = next })
  const connect = (preserve = false) => control.setSource({
    status: async () => readInteractionStatus(status) ?? "error",
    preview: async () => undefined,
    stop: () => new Promise<void>((resolve) => stops.push(resolve)),
    control: (_generation, action, text, requestID, signal) =>
      new Promise<void>((resolve, reject) => { sent.push({ action, text, requestID, signal, resolve, reject }) }),
  }, { preserve })
  connect()
  return { control, sent, stops, view: () => view, connect, setStatus: (next: unknown) => { status = next } }
}

for (const interrupt of ["pause", "stopAction"] as const) {
  test(`${interrupt} reaches the transport while a steer is stalled and the late steer ack cannot undo it`, async () => {
    const live = stalled()
    await settled()
    const steer = live.control.steer(generation, "Set parallel jobs to 8")
    expect(live.sent.map((call) => call.action)).toEqual(["steer"])
    live.control[interrupt](generation)
    expect(live.sent.map((call) => call.action)).toEqual(["steer", interrupt === "pause" ? "pause" : "stop_action"])
    expect(live.sent[0]?.signal?.aborted).toBe(true)
    expect(live.view()?.busy).toBe(interrupt === "pause" ? "pause" : "stop_action")
    expect(live.view()?.notice).toContain("Correction")
    live.sent[0]?.resolve()
    await steer
    await settled()
    expect(live.view()?.busy).toBe(interrupt === "pause" ? "pause" : "stop_action")
    live.sent[1]?.resolve()
    await settled()
    expect(live.view()?.busy).toBeUndefined()
  })
}

test("a late steer rejection after Stop action does not clear the interrupt or raise a second notice", async () => {
  const live = stalled()
  await settled()
  const steer = live.control.steer(generation, "go")
  live.control.stopAction(generation)
  const notice = live.view()?.notice
  live.sent[0]?.reject(new Error("late"))
  expect(await steer).toBe(false)
  await settled()
  expect(live.view()?.busy).toBe("stop_action")
  expect(live.view()?.notice).toBe(notice)
})

test("Stop control during a stalled steer retires the grant and the steer cannot be resent after it", async () => {
  const live = stalled()
  await settled()
  void live.control.steer(generation, "go")
  live.control.stop(generation)
  expect(live.stops).toHaveLength(1)
  expect(live.sent[0]?.signal?.aborted).toBe(true)
  live.sent[0]?.resolve()
  await settled()
  expect(live.view()?.busy).toBe("stop")
  void live.control.steer(generation, "again")
  expect(live.sent).toHaveLength(1)
})

test("a retry of an unconfirmed correction reuses its operation id and a confirmed or edited one gets a fresh id", async () => {
  const live = stalled()
  await settled()
  const first = live.control.steer(generation, "Set parallel jobs to 8")
  live.sent[0]?.reject(new Error("reply lost"))
  expect(await first).toBe(false)
  await settled()
  const retry = live.control.steer(generation, "  Set parallel jobs to 8  ")
  expect(live.sent[1]?.requestID).toBe(live.sent[0]?.requestID)
  live.sent[1]?.resolve()
  expect(await retry).toBe(true)
  await settled()
  const again = live.control.steer(generation, "Set parallel jobs to 8")
  expect(live.sent[2]?.requestID).not.toBe(live.sent[0]?.requestID)
  live.sent[2]?.reject(new Error("reply lost"))
  await again
  await settled()
  void live.control.steer(generation, "Set parallel jobs to 9")
  expect(live.sent[3]?.requestID).not.toBe(live.sent[2]?.requestID)
})

test("a definite rejection retires the operation id and a reconnect keeps an uncertain one", async () => {
  const live = stalled()
  await settled()
  const rejected = live.control.steer(generation, "x")
  live.sent[0]?.reject(new InteractionRejected())
  await rejected
  await settled()
  const next = live.control.steer(generation, "x")
  expect(live.sent[1]?.requestID).not.toBe(live.sent[0]?.requestID)
  live.sent[1]?.reject(new Error("reply lost"))
  await next
  await settled()
  live.connect(true)
  await settled()
  void live.control.steer(generation, "x")
  expect(live.sent[2]?.requestID).toBe(live.sent[1]?.requestID)
  live.sent[2]?.reject(new Error("reply lost"))
  await settled()
  live.control.setSource(undefined)
  live.connect(false)
  await settled()
  void live.control.steer(generation, "x")
  expect(live.sent[3]?.requestID).not.toBe(live.sent[2]?.requestID)
})

test("concurrent identical submissions coalesce into one dispatch", async () => {
  const live = stalled()
  await settled()
  const a = live.control.steer(generation, "same")
  const b = live.control.steer(generation, "same")
  expect(live.sent).toHaveLength(1)
  live.sent[0]?.resolve()
  expect([await a, await b]).toEqual([true, true])
})

function field(live: ReturnType<typeof stalled>, scope: { value: { generation: string; scope: string } | undefined }) {
  const shown: string[] = []
  const steer = createSteerField({ current: () => scope.value, send: live.control.steer, show: (text) => shown.push(text) })
  return { ...steer, shown: { get clears() { return shown.filter((text) => text === "").length }, last: () => shown.at(-1) } }
}

test("the correction field keeps text typed while the submission is in flight and clears an unchanged draft once", async () => {
  const live = stalled()
  await settled()
  const input = field(live, { value: { generation, scope: "Mac:1" } })
  input.input("A")
  const sent = input.submit()
  input.input("AB")
  live.sent[0]?.resolve()
  await sent
  expect(input.shown.clears).toBe(0)
  expect(input.text()).toBe("AB")
  const second = input.submit()
  live.sent[1]?.resolve()
  await second
  await settled()
  expect(input.shown.clears).toBe(1)
  expect(input.shown.last()).toBe("")
  expect(input.text()).toBe("")
})

test("a late ack for the old Session never clears the draft typed in the new Session", async () => {
  const live = stalled()
  await settled()
  const scope: { value: { generation: string; scope: string } | undefined } = { value: { generation, scope: "Mac:old" } }
  const input = field(live, scope)
  input.input("A")
  const sent = input.submit()
  scope.value = { generation: "b6559809-6be6-4483-a5a1-5c6046cdfd7b", scope: "Mac:new" }
  input.input("A")
  live.sent[0]?.resolve()
  await sent
  expect(input.shown.clears).toBe(0)
  expect(input.text()).toBe("A")
})

test("a rejected or unconfirmed submission leaves the draft untouched", async () => {
  const live = stalled()
  await settled()
  const input = field(live, { value: { generation, scope: "Mac:1" } })
  input.input("A")
  const sent = input.submit()
  live.sent[0]?.reject(new InteractionRejected())
  await sent
  expect(input.shown.clears).toBe(0)
  expect(input.text()).toBe("A")
})

test("a reconnect while editing keeps the controls mounted and the draft intact until the unchanged draft is acknowledged", async () => {
  const live = stalled()
  await settled()
  const input = field(live, { value: { generation, scope: "Mac:1" } })
  input.input("A")
  const sent = input.submit()
  input.input("AB")
  const statuses: string[] = []
  live.connect(true)
  statuses.push(typeof live.view()?.status === "string" ? String(live.view()?.status) : "live")
  await settled()
  statuses.push(typeof live.view()?.status === "string" ? String(live.view()?.status) : "live")
  expect(statuses).toEqual(["live", "live"])
  live.sent[0]?.resolve()
  await sent
  expect(input.shown.clears).toBe(0)
  expect(input.text()).toBe("AB")
})

test("a refreshed status drops the pending operation id when the grant changed, stopped or became unavailable", async () => {
  for (const next of [
    { ...attended, generation: "b6559809-6be6-4483-a5a1-5c6046cdfd7b" },
    { state: "stopped", platform: "macos", generation, reason: "stopped", cleanup: "complete" },
    { state: "unavailable" },
  ]) {
    const live = stalled()
    await settled()
    const first = live.control.steer(generation, "x")
    live.sent[0]?.reject(new Error("reply lost"))
    await first
    live.setStatus(next)
    live.connect(true)
    await settled()
    live.setStatus(attended)
    live.control.refresh()
    await settled()
    void live.control.steer(generation, "x")
    expect(live.sent[1]?.requestID).not.toBe(live.sent[0]?.requestID)
  }
})

test("a refreshed status for the same live grant keeps the pending operation id", async () => {
  const live = stalled()
  await settled()
  const first = live.control.steer(generation, "x")
  live.sent[0]?.reject(new Error("reply lost"))
  await first
  live.connect(true)
  await settled()
  void live.control.steer(generation, "x")
  expect(live.sent[1]?.requestID).toBe(live.sent[0]?.requestID)
})

for (const interrupt of ["pause", "stopAction", "stop"] as const) {
  for (const late of ["success", "rejection"] as const) {
    test(`a late steer ${late} cannot undo an active ${interrupt}`, async () => {
      const live = stalled()
      await settled()
      const steer = live.control.steer(generation, "go")
      live.control[interrupt](generation)
      const busy = live.view()?.busy
      const notice = live.view()?.notice
      expect(busy).toBe(interrupt === "stopAction" ? "stop_action" : interrupt)
      if (late === "success") live.sent[0]?.resolve()
      else live.sent[0]?.reject(new Error("late"))
      await steer
      await settled()
      expect(live.view()?.busy).toBe(busy)
      expect(live.view()?.notice).toBe(notice)
      expect(live.view()?.status).not.toBe("checking")
    })
  }
}

test("a draft acknowledges only the revision it submitted", () => {
  const draft = createSteerDraft()
  draft.edit("A")
  const ticket = draft.begin("s1")
  draft.edit("AB")
  expect(draft.settle(ticket, "s1", true)).toBe(false)
  expect(draft.text()).toBe("AB")
  const edited = draft.begin("s1")
  draft.edit("A")
  draft.edit("AB")
  expect(draft.settle(edited, "s1", true)).toBe(false)
  const unchanged = draft.begin("s1")
  expect(draft.settle(unchanged, "s1", false)).toBe(false)
  expect(draft.text()).toBe("AB")
  expect(draft.settle(unchanged, "s2", true)).toBe(false)
  expect(draft.settle(unchanged, "s1", true)).toBe(true)
  expect(draft.text()).toBe("")
  expect(draft.settle(unchanged, "s1", true)).toBe(false)
})
