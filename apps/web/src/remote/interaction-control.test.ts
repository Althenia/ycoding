import { expect, test } from "bun:test"
import { createInteractionControl, stopNotSent, interactionControlVisible, createSteerDraft, createSteerField, InteractionRejected, interactionMachineLabel, interactionTaskLabel, interactionViewLabel, readInteractionStatus, type InteractionStatus, type InteractionView } from "./interaction-control"

const generation = "cf3aa01e-85ca-42fd-af3a-dd706075cb34"
const attended = {
  state: "active", platform: "macos", generation, label: "Selected macOS window", control: "attended", machine: "Studio Mac",
  task: { intent: 3, step: "highlight", outcome: "verified", summary: "Parallel jobs slider highlighted", anchor: { messageID: "msg_live", agent: "zeus" }, pendingDecisions: 1 },
} as const

test("a background window pause never claims a takeover or asks for window focus", () => {
  const status = readInteractionStatus({ ...attended, state: "paused", reason: "foreground_required", control: "background" })
  if (!status) throw new Error("paused")
  expect(interactionViewLabel(status)).toBe("macOS control paused · Selected macOS window · Work in background · Window needs attention")
})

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
  const gates: Array<{ resolve: () => void; reject: () => void }> = []
  let status = initial
  let view: InteractionView | undefined
  const trace: string[] = []
  const held = (operation: string, input: unknown) => {
    calls.push({ operation, input })
    return new Promise<void>((resolve, reject) => gates.push({ resolve, reject: () => reject(new Error("refused")) }))
  }
  const control = createInteractionControl((next) => { view = next; if (next) trace.push(`${next.busy ?? "idle"}|${interactionViewLabel(next.status)}`) })
  control.setSource({
    status: async () => readInteractionStatus(status) ?? "error",
    preview: async () => undefined,
    stop: (generation) => held("stop", { generation }),
    resume: (generation) => held("resume", { generation }),
    control: (generation, action, text, requestID) => held("control", { generation, action, ...(text === undefined ? {} : { text, source: "typed", requestID }) }),
  })
  return { control, calls, trace, view: () => view, setStatus: (next: unknown) => { status = next }, release: () => gates.splice(0).forEach((gate) => gate.resolve()), releaseFirst: () => gates.shift()?.resolve(), failFirst: () => gates.shift()?.reject() }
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

test("Pause and Stop action reach the runtime while a steer is held and a repeated one is not sent twice", async () => {
  const live = harness(attended)
  await settled()
  const steer = live.control.steer(generation, "Set parallel jobs to 8")
  live.control.pause(generation)
  live.control.pause(generation)
  live.control.stopAction(generation)
  expect(live.calls.map((call) => Reflect.get(Object(call.input), "action") ?? call.operation)).toEqual(["steer", "pause", "stop_action"])
  live.release()
  expect(await steer).toBe(true)
  await settled()
  expect(live.view()?.busy).toBeUndefined()
})

test("a steer that fails after Stop control is ignored and Stop stays pending until its own reply", async () => {
  const live = harness(attended)
  await settled()
  const steer = live.control.steer(generation, "Set parallel jobs to 8")
  live.control.stop(generation)
  live.control.stopAction(generation)
  live.control.pause(generation)
  live.failFirst()
  expect(await steer).toBe(false)
  await settled()
  expect(live.view()?.busy).toBe("stop")
  expect(live.view()?.notice).toBe("Correction interrupted. Whether it arrived is unknown and it will not be resent automatically.")
  expect(live.calls.map((call) => call.operation)).toEqual(["control", "stop"])
})

test("a steer that succeeds after Stop action cannot clear the Stop action still in flight", async () => {
  const live = harness(attended)
  await settled()
  const steer = live.control.steer(generation, "Set parallel jobs to 8")
  live.control.stopAction(generation)
  const [first] = [live.calls.length]
  expect(first).toBe(2)
  live.release()
  expect(await steer).toBe(true)
  await settled()
  expect(live.view()?.busy).toBeUndefined()
  expect(live.view()?.notice).toBe("Correction interrupted. Whether it arrived is unknown and it will not be resent automatically.")
})

test("a Resume whose reply is still pending never suppresses a newer Pause, and its late reply leaves the Pause pending", async () => {
  const live = harness({ ...attended, state: "paused", reason: "user_takeover" })
  await settled()
  live.control.resume(generation)
  expect(live.view()?.busy).toBe("resume")
  live.setStatus(attended)
  void live.control.refresh()
  await settled()
  expect(live.view()?.status).toMatchObject({ state: "active" })
  live.control.pause(generation)
  expect(live.calls.map((call) => call.operation === "control" ? Reflect.get(Object(call.input), "action") : call.operation)).toEqual(["resume", "pause"])
  expect(live.view()?.busy).toBe("pause")
  live.releaseFirst()
  await settled()
  expect(live.view()?.busy).toBe("pause")
  live.release()
  await settled()
  expect(live.view()?.busy).toBeUndefined()
})

test("Stop control is local until the backend reports it: requested, then checking, then the reported stopped state; a refused Stop never shows stopped", async () => {
  const live = harness(attended)
  await settled()
  live.control.stop(generation)
  live.setStatus({ state: "stopped", platform: "macos", generation, reason: "stopped", cleanup: "pending" })
  live.release()
  await settled()
  const active = "macOS control active · Selected macOS window · Work with me"
  const steps = live.trace.slice(live.trace.indexOf(`stop|${active}`))
  expect(steps[0]).toBe(`stop|${active}`)
  expect(steps).toContain("idle|Checking interaction…")
  expect(steps.at(-1)).toBe("idle|macOS control stopped · Cleanup pending")
  expect(steps.indexOf("idle|Checking interaction…")).toBeLessThan(steps.indexOf("idle|macOS control stopped · Cleanup pending"))

  const refused = harness(attended)
  await settled()
  refused.control.stop(generation)
  refused.failFirst()
  await settled()
  expect(refused.view()?.notice).toBe("Stop control was not confirmed. Check the reported status.")
  expect(refused.view()?.status).not.toBe("checking")
  expect(interactionViewLabel(refused.view()!.status)).not.toContain("stopped")
})

test("a pause keeps the step it interrupted and a resume or a stop leaves nothing timed behind", () => {
  const active = readInteractionStatus(attended)
  const paused = readInteractionStatus({ ...attended, state: "paused", reason: "user_takeover" })
  const resumed = readInteractionStatus({ ...attended, state: "active" })
  const stopped = readInteractionStatus({ state: "stopped", platform: "macos", generation, cleanup: "complete", reason: "stopped" })
  if (!active || !paused || !resumed || !stopped) throw new Error("status")
  expect(interactionTaskLabel(paused)).toBe(interactionTaskLabel(active))
  expect(interactionTaskLabel(resumed)).toBe(interactionTaskLabel(active))
  expect(interactionTaskLabel(stopped)).toBeUndefined()
  expect(interactionViewLabel(stopped)).toBe("macOS control stopped · Cleanup complete")
})

test("R01: Stop still reaches the active generation during refresh immediately after an action succeeds", async () => {
  const ops: string[] = []
  let view: InteractionView | undefined
  let statusResolve: ((next: InteractionStatus) => void) | undefined
  let pauseResolve: ((value?: unknown) => void) | undefined
  let stopResolve: ((value?: unknown) => void) | undefined
  let readCount = 0
  const control = createInteractionControl((next) => { view = next })
  control.setSource({
    status: () => {
      readCount++
      if (readCount === 1) return Promise.resolve(readInteractionStatus(attended)!)
      return new Promise((resolve) => { statusResolve = resolve })
    },
    preview: async () => undefined,
    stop: () => { ops.push("stop"); return new Promise((resolve) => { stopResolve = resolve }) },
    control: (_g, action) => { ops.push(action); return new Promise((resolve) => { pauseResolve = resolve }) },
  })
  await settled()
  control.pause(generation)
  expect(ops).toEqual(["pause"])
  pauseResolve?.()
  await settled()
  expect(view?.status).toBe("checking")
  control.stop(generation)
  expect(ops).toEqual(["pause", "stop"])
  statusResolve?.(readInteractionStatus(attended)!)
  stopResolve?.()
  await settled()
  statusResolve?.(readInteractionStatus({ state: "stopped", platform: "macos", generation, reason: "stopped", cleanup: "complete" })!)
  await settled()
  expect(view?.status).toMatchObject({ state: "stopped", generation })
})

test("115: Mac setup filters capabilities strictly to the selected features", async () => {
  const logic = await import("./interaction-control")
  const rows = logic.macCapabilityRows(
    { accessibility: "granted", screenRecording: "missing", microphone: "missing", extensionAttended: "granted" },
    { macControl: true, voice: false, chrome: false },
  )
  expect(rows.map((row) => row.key)).toEqual(["accessibility", "screenRecording"])
  expect(rows.map((row) => row.statusLabel)).toEqual(["Available", "Off"])
  const voiceOnly = logic.macCapabilityRows(
    { accessibility: "missing", screenRecording: "missing", microphone: "missing" },
    { macControl: false, voice: true, chrome: false },
  )
  expect(voiceOnly.map((row) => row.key)).toEqual(["microphone"])
  const chromeOnly = logic.macCapabilityRows(
    { accessibility: "missing", screenRecording: "missing", extensionAttended: "granted" },
    { macControl: false, voice: false, chrome: true },
  )
  expect(chromeOnly.map((row) => row.key)).toEqual(["extensionAttended"])
  expect(chromeOnly[0]?.statusLabel).toBe("Available")
})

test("Stop control stays offered and sendable after Pause, Stop action, Resume and a correction until the status is read", async () => {
  const paused = { ...attended, state: "paused", reason: "user_takeover" }
  for (const [initial, act] of [
    [attended, (live: ReturnType<typeof harness>) => live.control.pause(generation)],
    [attended, (live: ReturnType<typeof harness>) => live.control.stopAction(generation)],
    [paused, (live: ReturnType<typeof harness>) => live.control.resume(generation)],
    [attended, (live: ReturnType<typeof harness>) => void live.control.steer(generation, "Show me only")],
  ] as const) {
    const live = harness(initial)
    await settled()
    live.setStatus(undefined)
    act(live)
    live.release()
    await settled()
    const view = live.view()
    if (!view) throw new Error("view")
    expect(view.status).toBe("error")
    expect(view.held).toBe(generation)
    expect(interactionControlVisible(view)).toBe(true)
    live.control.stop(generation)
    expect(live.calls.at(-1)).toEqual({ operation: "stop", input: { generation } })
  }
})

test("an accepted Stop control stays offered until a status read reports the end", async () => {
  const live = harness(attended)
  await settled()
  live.setStatus(undefined)
  live.control.stop(generation)
  live.release()
  await settled()
  expect(live.view()?.held).toBe(generation)
  live.setStatus({ state: "stopped", platform: "macos", generation, reason: "stopped", cleanup: "complete", control: "attended" })
  await live.control.refresh()
  await settled()
  expect(live.view()?.held).toBeUndefined()
  live.setStatus(undefined)
  live.control.change(generation)
  await settled()
  expect(live.view()?.held).toBeUndefined()
})

test("a grant that replaced the shown one, or was never read, can still be stopped when its status read fails", async () => {
  const replacement = "b6559809-6be6-4483-a5a1-5c6046cdfd7b"
  for (const initial of [attended, undefined]) {
    const live = harness(initial)
    await settled()
    live.setStatus(undefined)
    live.control.change(replacement)
    await settled()
    expect(live.view()?.held).toBe(replacement)
    live.control.stop(generation)
    expect(live.calls).toEqual([])
    live.control.stop(replacement)
    expect(live.calls).toEqual([{ operation: "stop", input: { generation: replacement } }])
  }
})

test("a late event naming a replaced grant leaves Stop control on the live one through a failed read", async () => {
  const replacement = "b6559809-6be6-4483-a5a1-5c6046cdfd7b"
  const live = harness(attended)
  await settled()
  live.setStatus({ ...attended, generation: replacement })
  live.control.change(replacement)
  await settled()
  live.setStatus(undefined)
  live.control.change(generation)
  await settled()
  expect(live.view()?.held).toBe(replacement)
  live.control.stop(replacement)
  expect(live.calls).toEqual([{ operation: "stop", input: { generation: replacement } }])
})

test("a late event naming a grant that ended before a reconnect offers no Stop control", async () => {
  const live = harness({ state: "stopped", platform: "macos", generation, reason: "stopped", cleanup: "complete", control: "attended" })
  await settled()
  live.control.setSource(undefined, { preserve: true })
  live.control.setSource({
    status: async () => "error",
    preview: async () => undefined,
    stop: async () => undefined,
  }, { preserve: true })
  live.control.change(generation)
  await settled()
  expect(live.view()?.held).toBeUndefined()
})

test("Stop control while disconnected says it was not sent and keeps the control shown", async () => {
  const live = harness(attended)
  await settled()
  live.control.setSource(undefined, { preserve: true })
  live.control.stop(generation)
  expect(live.calls).toEqual([])
  expect(live.view()?.notice).toBe(stopNotSent)
  expect(live.view()?.status).toMatchObject({ state: "active", generation })
})

test("a reconnect whose status read fails still offers Stop control for the same Session", async () => {
  const live = harness(attended)
  await settled()
  const sent: string[] = []
  live.control.setSource(undefined, { preserve: true })
  live.control.setSource({
    status: async () => "error",
    preview: async () => undefined,
    stop: async (value) => { sent.push(value) },
  }, { preserve: true })
  await settled()
  expect(live.view()?.held).toBe(generation)
  live.control.stop(generation)
  expect(sent).toEqual([generation])
})

function detailed(initial: unknown, answer: () => Promise<unknown>) {
  let status = initial
  let view: InteractionView | undefined
  let asked = 0
  const control = createInteractionControl((next) => { view = next })
  control.setSource({
    status: async () => readInteractionStatus(status) ?? "error",
    detail: () => { asked++; return answer() },
    preview: async () => undefined,
    stop: async () => {},
  })
  return { control, view: () => view, asked: () => asked, set: (next: unknown) => { status = next } }
}

const tab = { state: "active", platform: "chrome", generation, label: "Docs tab" } as const

test("the target kind is asked for when the status generation or state changes, and not otherwise", async () => {
  const live = detailed(tab, async () => ({ generation, target: "chrome-owned" }))
  await settled()
  expect([live.asked(), live.view()?.target]).toEqual([1, "chrome-owned"])
  live.control.change(generation)
  await settled()
  expect([live.asked(), live.view()?.target]).toEqual([1, "chrome-owned"])
  live.set({ state: "stopped", platform: "chrome", generation, reason: "target_lost", cleanup: "complete" })
  live.control.change(generation)
  await settled()
  expect([live.asked(), live.view()?.target]).toEqual([2, "chrome-owned"])
  live.set({ state: "unavailable" })
  void live.control.refresh()
  await settled()
  expect([live.asked(), live.view()?.target]).toEqual([2, undefined])
})

test("a detail for another generation, an unknown kind or an older runtime claims no kind", async () => {
  for (const reply of [{ generation: "cf3aa01e-85ca-42fd-af3a-dd706075cb35", target: "chrome-owned" }, { generation, target: "firefox-tab" }, { generation }, {}]) {
    const live = detailed(tab, async () => reply)
    await settled()
    expect(live.view()?.target).toBeUndefined()
    expect(live.view()?.status).toEqual(tab)
  }
})

test("a detail read that failed is asked again with the next status", async () => {
  let fail = true
  const live = detailed(tab, async () => fail ? undefined : { generation, target: "chrome-tab" })
  await settled()
  expect(live.view()?.target).toBeUndefined()
  fail = false
  void live.control.refresh()
  await settled()
  expect([live.asked(), live.view()?.target]).toEqual([2, "chrome-tab"])
})
