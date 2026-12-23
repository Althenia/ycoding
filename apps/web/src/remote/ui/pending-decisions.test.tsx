import { expect, test } from "bun:test"
import { renderToString } from "solid-js/web"
import { actionableDecisions, focusedDecision } from "../decision-dock"
import { createSessionView, type PendingRequestView } from "../projection"
import type { TeamPanelData, TeamSubagent } from "./team-model"

const now = 10_000_000
const task = { parentID: "ses_root", sessionID: "ses_child", agent: "explore", description: "Audit logs", state: "waiting", updatedAt: 40, question: { id: "q_1", text: "Which file?" } } as TeamSubagent
const team = { status: "ready", rootID: "ses_root", tasks: [task], sideChats: [] } as unknown as TeamPanelData
const guardrail = (id: string, sessionID: string, created?: number): PendingRequestView => ({
  kind: "guardrail", id, sessionID, rootSessionID: "ses_root", action: "shell", resources: ["ls"], reason: "outside", askedAt: now,
  ...(created === undefined ? {} : { created }),
})
const permission: PendingRequestView = { kind: "permission", id: "per_1", action: "edit", resources: ["a.ts"], askedAt: now }
const decisions = (requests: readonly PendingRequestView[]) => actionableDecisions({ view: { ...createSessionView("ses_root"), requests }, team, activeSessionID: "ses_root" })

test("a child guardrail names its subagent and waits from the request's created time", async () => {
  const { pendingDecisionRows } = await import("./pending-decisions")
  const rows = pendingDecisionRows({ decisions: decisions([
    guardrail("grq_new", "ses_child", now - 5 * 60_000),
    guardrail("grq_old", "ses_child", now - 20 * 60_000),
  ]), sessionID: "ses_root", team, sessions: [], now })
  expect(rows.find(row => row.key === "live:grq_new")).toEqual({ key: "live:grq_new", title: "Guardrail · shell", requester: "explore · Audit logs", scope: "ls", waiting: { label: "Waiting 5 min", stale: false } })
  expect(rows.find(row => row.key === "live:grq_old")?.waiting).toEqual({ label: "Waiting 20 min", stale: true })
})

test("a request without a created time shows no age, and child questions are listed with their subagent", async () => {
  const { pendingDecisionRows } = await import("./pending-decisions")
  const rows = pendingDecisionRows({ decisions: decisions([guardrail("grq_1", "ses_gone"), permission]), sessionID: "ses_root", team, sessions: [{ id: "ses_gone", title: "Release check" }], now })
  expect(rows.map(row => [row.key, row.title, row.requester, row.scope, row.waiting])).toEqual([
    ["live:grq_1", "Guardrail · shell", "Release check", "ls", undefined],
    ["live:per_1", "Permission · Edit", "This Session", "a.ts", undefined],
    ["child:ses_child:q_1", "Subagent question", "explore · Audit logs", "Which file?", undefined],
  ])
})

test("each pending row is a button that opens its own decision", async () => {
  const { PendingDecisions } = await import("./pending-decisions")
  const html = renderToString(() => <PendingDecisions decisions={decisions([guardrail("grq_1", "ses_child", 1)])} sessionID="ses_root" team={team} sessions={[]} onOpen={() => undefined} />)
  expect(html).toContain('aria-label="Pending decisions"')
  expect(html).toContain('data-decision-key="live:grq_1"')
  expect(html).toContain('data-decision-key="child:ses_child:q_1"')
  expect(html).toContain("explore · Audit logs")
  expect(html).not.toContain("Respond in the conversation.")
})

test("the chosen decision takes the dock, and a settled choice falls back to the first", () => {
  const list = decisions([guardrail("grq_1", "ses_child", 1), guardrail("grq_2", "ses_child", 2)])
  expect(focusedDecision(list, "live:grq_2")?.key).toBe("live:grq_2")
  expect(focusedDecision(list, "live:gone")?.key).toBe(list[0]!.key)
  expect(focusedDecision(list, undefined)?.key).toBe(list[0]!.key)
  expect(focusedDecision([], "live:grq_2")).toBeUndefined()
})
