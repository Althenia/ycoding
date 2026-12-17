import { expect, test } from "bun:test"
import { cycleViolations, retained, violations, type Status } from "./live-control"

const generation = "6f1c2d6e-8a43-4f3a-9a52-0d3c1c1f0b10"
const active = (intent: number, outcome?: string): Status =>
  ({ state: "active", generation, control: "attended", task: { intent, pendingDecisions: 0, ...(outcome ? { outcome } : {}) } })

test("contract-conforming transitions report no violation", () => {
  expect(violations(active(1), "steer", active(2))).toEqual([])
  expect(violations(active(2), "pause", { state: "paused", generation, reason: "user_takeover", control: "attended", task: { intent: 3, pendingDecisions: 0 } })).toEqual([])
  expect(violations({ state: "paused", generation, reason: "user_takeover", task: { intent: 3, pendingDecisions: 0 } }, "resume", active(3))).toEqual([])
  expect(violations(active(3, "dispatched"), "stop_action", active(4, "dispatched"))).toEqual([])
  expect(violations(active(4), "stop", { state: "stopped", generation, reason: "stopped", cleanup: "pending" })).toEqual([])
})

test("a missing intent bump, a lost grant, a new generation and an unearned success are each reported", () => {
  expect(violations(active(1), "steer", active(1))).toEqual(["steer: intent 1 -> 1, expected 2"])
  expect(violations(active(3), "stop_action", { state: "stopped", generation, reason: "stopped", cleanup: "done" }))
    .toEqual(["stop_action: state stopped, expected active", "stop_action: intent 3 -> -, expected 4"])
  expect(violations(active(1), "steer", { ...active(2), generation: "0b0c9c1e-0000-4000-8000-000000000000" }))
    .toEqual(["steer: generation changed"])
  expect(violations(active(3, "dispatched"), "stop_action", active(4, "verified")))
    .toEqual(["stop_action: outcome dispatched -> verified without a new observation"])
  expect(violations(active(2), "pause", { ...active(3), state: "paused", reason: "planner_offline" }))
    .toEqual(["pause: reason planner_offline, expected user_takeover"])
})

test("each start-to-stop cycle needs a fresh attended generation that ends stopped", () => {
  const stopped = (id: string): Status => ({ state: "stopped", generation: id, reason: "stopped", cleanup: "pending" })
  expect(cycleViolations(2, "0b0c9c1e-0000-4000-8000-000000000000", active(1), stopped(generation))).toEqual([])
  expect(cycleViolations(2, generation, active(1), stopped(generation))).toEqual(["cycle 2 start: generation reused"])
  expect(cycleViolations(3, undefined, { state: "pending", generation }, { state: "active", generation }))
    .toEqual(["cycle 3 start: state pending, expected active", "cycle 3 stop: state active, expected stopped"])
  expect(cycleViolations(4, undefined, { ...active(1), control: undefined }, stopped(generation)))
    .toEqual(["cycle 4 start: control background, expected attended"])
})

test("resources that stay above idle after Stop are reported as retained", () => {
  const sample = (threads: number, fds: number, sockets: number, rssKiB: number) => ({ threads, fds, sockets, rssKiB })
  expect(retained(sample(30, 70, 10, 40_000), sample(31, 72, 10, 52_000))).toEqual([])
  expect(retained(sample(30, 70, 10, 40_000), sample(36, 90, 14, 40_000)))
    .toEqual(["threads 30 -> 36", "fds 70 -> 90", "sockets 10 -> 14"])
  expect(retained(sample(30, 70, 10, 40_000), sample(30, 70, 10, 120_000))).toEqual(["rssKiB 40000 -> 120000"])
})
