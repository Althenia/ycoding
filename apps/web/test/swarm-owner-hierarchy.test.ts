import { expect, test } from "bun:test"
import { applySwarmEvent, emptySwarmLedger, swarmExecution } from "../src/remote/coordination"
import { swarmIndex, swarmRoster } from "../src/remote/ui/team-model"

test("Project ownership places a member beneath its supervisor and keeps the member's subagent beneath the member", () => {
  const events = [
    { type: "session.created", data: { sessionID: "ses_master", title: "Master" } },
    { type: "session.created", data: { sessionID: "ses_member", title: "Member" } },
    { type: "coordination.group.created", data: { groupID: "cgrp_project", name: "Project", masterSessionID: "ses_master", memberSessionIDs: ["ses_member"] } },
    { type: "session.task.updated", data: { sessionID: "ses_supervisor", change: { type: "launched", parentID: "ses_master", description: "Supervisor" } } },
    { type: "session.task.updated", data: { sessionID: "ses_supervisor", change: { type: "supervising" } } },
    { type: "coordination.member.owner.changed", data: { groupID: "cgrp_project", sessionID: "ses_member", ownerSessionID: "ses_supervisor" } },
    { type: "session.task.updated", data: { sessionID: "ses_child", change: { type: "launched", parentID: "ses_member", description: "Child" } } },
  ]
  const ledger = events.reduce(applySwarmEvent, emptySwarmLedger)
  const result = swarmExecution(ledger, "ses_master")!
  const rows = swarmRoster(swarmIndex(result.members, result.blocked))
  expect(rows.map(({ member, depth }) => [member.id, member.parentID, member.role, depth])).toEqual([
    ["ses_master", undefined, "master", 0],
    ["ses_supervisor", "ses_master", "supervisor", 1],
    ["ses_member", "ses_supervisor", "member", 2],
    ["ses_child", "ses_member", "subagent", 3],
  ])
  const changed = applySwarmEvent(ledger, { type: "coordination.member.owner.changed", data: { groupID: "cgrp_project", sessionID: "ses_member" } })
  expect(swarmExecution(changed, "ses_master")!.members.find((member) => member.id === "ses_member")?.parentID).toBe("ses_master")
})

test("a Board snapshot supplies existing hierarchy and pushed states take precedence", () => {
  const board = { groupID: "cgrp_project", nodes: [
    { sessionID: "ses_master", role: "master", title: "Master", state: "running" },
    { sessionID: "ses_supervisor", parentSessionID: "ses_master", role: "supervisor", title: "Supervisor", state: "supervising" },
    { sessionID: "ses_member", parentSessionID: "ses_supervisor", role: "member", title: "Member", state: "running" },
    { sessionID: "ses_child", parentSessionID: "ses_member", role: "subagent", title: "Child", state: "idle" },
  ], tasks: [], handoffs: [], reviews: [] } as const
  const ledger = applySwarmEvent(emptySwarmLedger, { type: "session.execution.started", data: { sessionID: "ses_child" } })
  const result = swarmExecution(ledger, "ses_master", board)!
  expect(swarmRoster(swarmIndex(result.members, result.blocked)).map(({ member, depth }) => [member.title, member.state, depth])).toEqual([
    ["Master", "running", 0], ["Supervisor", "supervising", 1], ["Member", "running", 2], ["Child", "running", 3],
  ])
  const changed = [
    { type: "session.task.updated", data: { sessionID: "ses_supervisor", change: { type: "completed" } } },
    { type: "coordination.member.owner.changed", data: { groupID: "cgrp_project", sessionID: "ses_member" } },
    { type: "permission.asked", data: { sessionID: "ses_member", id: "req_test" } },
    { type: "permission.replied", data: { sessionID: "ses_member", requestID: "req_test" } },
  ].reduce(applySwarmEvent, ledger)
  const updated = swarmExecution(changed, "ses_master", board)!
  expect(updated.members.find((entry) => entry.id === "ses_supervisor")?.state).toBe("completed")
  expect(updated.members.find((entry) => entry.id === "ses_member")?.parentID).toBe("ses_master")
  expect(updated.members.find((entry) => entry.id === "ses_member")?.state).toBe("running")
})

test("review and form requests update the Board member's waiting state", () => {
  const board = { groupID: "cgrp_project", nodes: [
    { sessionID: "ses_master", role: "master", title: "Master", state: "running" },
    { sessionID: "ses_member", parentSessionID: "ses_master", role: "member", title: "Member", state: "running" },
  ], tasks: [], handoffs: [], reviews: [] } as const
  const state = (ledger: typeof emptySwarmLedger) => swarmExecution(ledger, "ses_master", board)!.members.find((member) => member.id === "ses_member")?.state
  const review = applySwarmEvent(emptySwarmLedger, { type: "guardrail.asked", data: { sessionID: "ses_member", id: "req_review" } })
  expect(state(review)).toBe("waiting")
  const form = applySwarmEvent(review, { type: "form.created", data: { form: { sessionID: "ses_member", id: "form_1" } } })
  expect(state(applySwarmEvent(form, { type: "guardrail.replied", data: { sessionID: "ses_member", requestID: "req_review" } }))).toBe("waiting")
  expect(state(applySwarmEvent(form, { type: "form.replied", data: { sessionID: "ses_member", id: "form_1" } }))).toBe("waiting")
  const settled = [
    { type: "guardrail.replied", data: { sessionID: "ses_member", requestID: "req_review" } },
    { type: "form.replied", data: { sessionID: "ses_member", id: "form_1" } },
  ].reduce(applySwarmEvent, form)
  expect(state(settled)).toBe("running")
})
