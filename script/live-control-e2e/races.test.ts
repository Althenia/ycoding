import { expect, test } from "bun:test"
import { facts, judgeCorrection, judgeOffline } from "./races"

const generation = "6f1c2d6e-8a43-4f3a-9a52-0d3c1c1f0b10"
const fact = (kind: string, intent: number, extra: object = {}) =>
  ({ kind, generation, intent, time: 1, control: "attended", summary: kind, ...extra })
const log = (items: object[]) => [...items.map((item, index) => `data: ${JSON.stringify({
  id: `evt_${index}`, type: index % 2 ? "session.synthetic" : "session.next.text", durable: { seq: index },
  data: { sessionID: "ses_fixture", text: "Live control", metadata: index % 2 ? { liveControl: item } : {} },
})}`), `data: ${JSON.stringify({ type: "log.synced", seq: items.length })}`].join("\n\n")

test("timeline facts are read from the session.log journal of session.synthetic liveControl metadata only", () => {
  const text = log([fact("instruction", 2), fact("instruction", 2), fact("correction", 3), fact("outcome", 3)])
  expect(facts(text).map((item) => [item.kind, item.intent])).toEqual([["instruction", 2], ["outcome", 3]])
})

test("a correction during a delayed planner passes only when the stale intent produced no outcome and the planner request was cut", () => {
  const before = { state: "active", generation, task: { intent: 1, pendingDecisions: 0 } }
  const after = { state: "active", generation, task: { intent: 3, pendingDecisions: 0 } }
  const clean = [fact("instruction", 2), fact("correction", 3), fact("outcome", 3, { outcome: "verified" })]
  expect(judgeCorrection(before, after, clean, { requests: 2, completed: 1, aborted: 1, refused: 0 })).toEqual([])
  expect(judgeCorrection(before, after, [...clean, fact("outcome", 2, { outcome: "dispatched" })], { requests: 2, completed: 1, aborted: 1, refused: 0 }))
    .toEqual(["stale intent 2 produced outcome dispatched"])
  expect(judgeCorrection(before, after, clean, { requests: 2, completed: 2, aborted: 0, refused: 0 }))
    .toEqual(["planner request for intent 2 was not cancelled"])
  expect(judgeCorrection(before, { ...after, task: { intent: 2, pendingDecisions: 0 } }, clean, { requests: 2, completed: 1, aborted: 1, refused: 0 }))
    .toEqual(["intent 1 -> 2, expected 3"])
})

test("an offline planner must pause with planner_offline, dispatch nothing and still yield to takeover and Stop", () => {
  const paused = { state: "paused", generation, reason: "planner_offline", task: { intent: 2, pendingDecisions: 0 } }
  const takeover = { state: "paused", generation, reason: "user_takeover", task: { intent: 3, pendingDecisions: 0 } }
  const stopped = { state: "stopped", generation, reason: "stopped", cleanup: "pending" }
  expect(judgeOffline(paused, takeover, stopped, [fact("instruction", 2), fact("pause", 2, { reason: "planner_offline" })])).toEqual([])
  expect(judgeOffline({ ...paused, state: "active", reason: undefined }, takeover, stopped, [fact("outcome", 2, { outcome: "dispatched" })]))
    .toEqual(["offline planner left state active, expected paused planner_offline", "offline planner produced outcome dispatched"])
  expect(judgeOffline(paused, { ...takeover, reason: "planner_offline" }, { ...stopped, state: "paused" }, []))
    .toEqual(["takeover reason planner_offline, expected user_takeover", "Stop control left state paused"])
})
