import { expect, test } from "bun:test"
import { emptySwarm, reduceSwarm, swarmNodes } from "../src/context/coordination"
import { swarmRows } from "../src/feature-plugins/sidebar/subagents"

test("Project ownership renders the supervisor between the Master and member", () => {
  const events = [
    { id: "evt_master", type: "session.created", data: { sessionID: "ses_master", title: "Master" } },
    { id: "evt_member", type: "session.created", data: { sessionID: "ses_member", title: "Member" } },
    { id: "evt_project", type: "coordination.group.created", data: { groupID: "cgrp_project", name: "Project", masterSessionID: "ses_master", memberSessionIDs: ["ses_member"] } },
    { id: "evt_supervisor", type: "session.task.updated", data: { sessionID: "ses_supervisor", change: { type: "launched", parentID: "ses_master", description: "Supervisor" } } },
    { id: "evt_supervising", type: "session.task.updated", data: { sessionID: "ses_supervisor", change: { type: "supervising" } } },
    { id: "evt_owner", type: "coordination.member.owner.changed", data: { groupID: "cgrp_project", sessionID: "ses_member", ownerSessionID: "ses_supervisor" } },
    { id: "evt_child", type: "session.task.updated", data: { sessionID: "ses_child", change: { type: "launched", parentID: "ses_member", description: "Child" } } },
  ]
  const state = events.reduce(reduceSwarm, emptySwarm)
  const rows = swarmRows(swarmNodes(state, "ses_master")!)
  expect(rows.map((row) => [row.sessionID, row.role, row.depth])).toEqual([
    ["ses_master", "master", 0],
    ["ses_supervisor", "supervisor", 1],
    ["ses_member", "member", 2],
    ["ses_child", "subagent", 3],
  ])
})
